use axum::{
    body::Body,
    http::{header, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
#[cfg(target_os = "linux")]
use directories::BaseDirs;
#[cfg(not(target_os = "linux"))]
use directories::ProjectDirs;
use rust_embed::RustEmbed;
use std::fs::File;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

mod card;
mod config;
mod db;
mod llm;
mod routes;
#[cfg(test)]
mod test_support;

use config::AppConfig;

#[derive(RustEmbed)]
#[folder = "static/"]
struct Asset;

pub struct AppState {
    pub config: AppConfig,
    pub generation: Arc<tokio::sync::RwLock<config::GenerationSettings>>,
    pub data_dir: PathBuf,
    pub runtime_download_lock: Arc<tokio::sync::Mutex<()>>,
    pub model_download: Arc<tokio::sync::Mutex<Option<routes::models::DownloadJob>>>,
    pub runtime_server: Arc<tokio::sync::Mutex<Option<tokio::process::Child>>>,
    pub active_model: Arc<tokio::sync::Mutex<Option<ActiveModel>>>,
    pub shutdown: Arc<Shutdown>,
}

/// Coordinates shutdown requests from the web UI and the operating system.
/// A shutdown can be claimed once by the UI, but signals may trigger it too.
pub struct Shutdown {
    requested: AtomicBool,
    claimed: AtomicBool,
    sender: tokio::sync::watch::Sender<bool>,
}

impl Default for Shutdown {
    fn default() -> Self {
        Self::new()
    }
}

impl Shutdown {
    pub fn new() -> Self {
        let (sender, _) = tokio::sync::watch::channel(false);
        Self {
            requested: AtomicBool::new(false),
            claimed: AtomicBool::new(false),
            sender,
        }
    }

    /// Claims the one UI-initiated shutdown request.
    pub fn claim(&self) -> bool {
        if self.requested.load(Ordering::SeqCst) {
            return false;
        }
        !self.claimed.swap(true, Ordering::SeqCst)
    }

    /// Signals every shutdown waiter and the watchdog.
    pub fn trigger(&self) {
        self.requested.store(true, Ordering::SeqCst);
        self.sender.send_replace(true);
    }

    pub async fn wait(&self) {
        let mut receiver = self.sender.subscribe();
        loop {
            if *receiver.borrow_and_update() {
                return;
            }
            if receiver.changed().await.is_err() {
                return;
            }
        }
    }
}

/// How long graceful shutdown may take before the process is forced to exit.
const SHUTDOWN_GRACE_PERIOD: Duration = Duration::from_secs(2);

#[derive(Clone, serde::Serialize)]
pub struct ActiveModel {
    pub repo_id: String,
    pub model_file: String,
    pub mmproj_file: Option<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Determine platform-standard data directory
    // Linux: ~/.local/share/strawberry-social
    // Windows: C:\Users\<User>\AppData\Local\StrawberrySocial
    #[cfg(target_os = "linux")]
    let (data_dir, legacy_data_dir) = {
        let base_dirs = BaseDirs::new().ok_or("Failed to determine home directory")?;
        let data_root = base_dirs.data_local_dir();
        (
            data_root.join("strawberry-social"),
            Some(data_root.join("strawberrysocial")),
        )
    };
    #[cfg(not(target_os = "linux"))]
    let (data_dir, legacy_data_dir) = {
        let proj_dirs = ProjectDirs::from("com", "StrawberrySocial", "StrawberrySocial")
            .ok_or("Failed to determine home directory")?;
        (proj_dirs.data_local_dir().to_path_buf(), None::<PathBuf>)
    };

    if let Some(legacy_dir) = legacy_data_dir.as_deref() {
        migrate_missing_data(legacy_dir, &data_dir)?;
    }
    std::fs::create_dir_all(&data_dir)?;
    routes::models::migrate_legacy_model(&data_dir)?;
    routes::models::cleanup_incomplete_downloads(&data_dir);

    // Define absolute paths for subdirectories and files
    let characters_dir = data_dir.join("characters");
    let avatars_dir = characters_dir.join("avatars");
    let lorebooks_dir = characters_dir.join("lorebooks");
    let sessions_dir = data_dir.join("sessions");
    let config_path = data_dir.join("config.yaml");
    let log_path = data_dir.join("strawberry.log");

    // Ensure platform directories exist
    for dir in &[&characters_dir, &avatars_dir, &lorebooks_dir, &sessions_dir] {
        if !dir.exists() {
            std::fs::create_dir_all(dir)?;
        }
    }

    // Initialize logging to file in the data directory
    let log_file = File::create(&log_path)?;
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()),
        ))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(log_file)
                .with_ansi(false),
        )
        .init();

    // Load or generate config.yaml in the standard directory
    let config = AppConfig::load_or_create(&config_path)?;
    let state = Arc::new(AppState {
        config: config.clone(),
        generation: Arc::new(tokio::sync::RwLock::new((&config.llm).into())),
        data_dir: data_dir.to_path_buf(),
        runtime_download_lock: Arc::new(tokio::sync::Mutex::new(())),
        model_download: Arc::new(tokio::sync::Mutex::new(None)),
        runtime_server: Arc::new(tokio::sync::Mutex::new(None)),
        active_model: Arc::new(tokio::sync::Mutex::new(None)),
        shutdown: Arc::new(Shutdown::new()),
    });

    // Build Axum router combining API routes, config, and static asset fallback
    let app = Router::new()
        .route("/api/health", get(|| async { "OK" }))
        .merge(routes::create_router(state.clone()))
        .fallback(static_handler)
        .with_state(state.clone());

    let addr: SocketAddr = format!("{}:{}", config.server.host, config.server.port).parse()?;
    tracing::info!("Strawberry Social starting on http://{}", addr);

    if config.server.open_browser_on_start && std::env::var_os("STRAWBERRY_NO_BROWSER").is_none() {
        let _ = open::that(format!("http://{}", addr));
    }

    spawn_signal_bridge(state.clone());
    spawn_shutdown_watchdog(state.clone());

    let listener = tokio::net::TcpListener::bind(addr).await?;
    let serve_state = state.clone();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        serve_state.shutdown.wait().await;
    })
    .await?;

    // The HTTP server has drained (or never started); make sure the managed
    // llama.cpp process is confirmed stopped before the process exits.
    tracing::info!("HTTP server stopped; stopping managed llama.cpp");
    routes::runtime_server::stop_managed_server(&state).await;
    tracing::info!("Strawberry Social shut down cleanly");

    Ok(())
}

fn spawn_signal_bridge(state: Arc<AppState>) {
    tokio::spawn(async move {
        wait_for_termination_signal().await;
        tracing::info!("Termination signal received; shutting down");
        state.shutdown.trigger();
    });
}

/// Forces the process to exit if a connection or handler prevents a graceful
/// shutdown from completing. This is what guarantees that `cargo run` returns
/// and that a launcher's terminal can close.
fn spawn_shutdown_watchdog(state: Arc<AppState>) {
    tokio::spawn(async move {
        state.shutdown.wait().await;
        tokio::time::sleep(SHUTDOWN_GRACE_PERIOD).await;
        tracing::warn!(
            "Graceful shutdown did not finish within {}s; forcing exit",
            SHUTDOWN_GRACE_PERIOD.as_secs()
        );
        routes::runtime_server::stop_managed_server(&state).await;
        std::process::exit(0);
    });
}

#[cfg(unix)]
async fn wait_for_termination_signal() {
    use tokio::signal::unix::{signal, SignalKind};

    let mut terminate = signal(SignalKind::terminate()).ok();
    let mut hangup = signal(SignalKind::hangup()).ok();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = recv_unix_signal(&mut terminate) => {}
        _ = recv_unix_signal(&mut hangup) => {}
    }
}

#[cfg(unix)]
async fn recv_unix_signal(signal: &mut Option<tokio::signal::unix::Signal>) {
    match signal {
        Some(signal) => {
            signal.recv().await;
        }
        None => std::future::pending::<()>().await,
    }
}

#[cfg(windows)]
async fn wait_for_termination_signal() {
    use tokio::signal::windows;

    let mut close = windows::ctrl_close().ok();
    let mut shutdown = windows::ctrl_shutdown().ok();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            match close.as_mut() {
                Some(signal) => { signal.recv().await; }
                None => std::future::pending::<()>().await,
            }
        } => {}
        _ = async {
            match shutdown.as_mut() {
                Some(signal) => { signal.recv().await; }
                None => std::future::pending::<()>().await,
            }
        } => {}
    }
}

#[cfg(not(any(unix, windows)))]
async fn wait_for_termination_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

fn migrate_missing_data(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> std::io::Result<()> {
    if !source.is_dir() || source == destination {
        return Ok(());
    }

    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        let file_type = entry.file_type()?;

        if file_type.is_dir() {
            migrate_missing_data(&source_path, &destination_path)?;
        } else if file_type.is_file() && !destination_path.exists() {
            if let Some(parent) = destination_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&source_path, &destination_path)?;
        }
    }
    Ok(())
}

// Handler for embedded static files (index.html, CSS, JS)
async fn static_handler(uri: Uri) -> impl IntoResponse {
    let mut path = uri.path().trim_start_matches('/');
    if path.is_empty() {
        path = "index.html";
    }

    match Asset::get(path) {
        Some(content) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            Response::builder()
                .header(
                    header::CONTENT_TYPE,
                    HeaderValue::from_str(mime.as_ref()).unwrap(),
                )
                .body(Body::from(content.data))
                .unwrap()
        }
        None => {
            if let Some(content) = Asset::get("index.html") {
                Response::builder()
                    .header(header::CONTENT_TYPE, HeaderValue::from_static("text/html"))
                    .body(Body::from(content.data))
                    .unwrap()
            } else {
                Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Body::from("404 Not Found"))
                    .unwrap()
            }
        }
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;

    #[tokio::test]
    async fn shutdown_is_single_use_and_wakes_waiters() {
        let shutdown = Arc::new(Shutdown::new());
        let waiter = {
            let shutdown = shutdown.clone();
            tokio::spawn(async move { shutdown.wait().await })
        };

        assert!(shutdown.claim());
        assert!(!shutdown.claim());

        shutdown.trigger();
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("shutdown waiter should be notified")
            .expect("shutdown waiter task");
        assert!(!shutdown.claim());
    }
}

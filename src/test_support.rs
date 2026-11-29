//! Test-only helpers. Nothing in this module is compiled into release builds.

use crate::{
    config::{AppConfig, LlmConfig, ServerConfig, UiConfig},
    AppState,
};
use axum::{
    body::{to_bytes, Body},
    http::{Method, Request, StatusCode},
    response::Response,
    Router,
};
use serde_json::Value;
use std::{net::SocketAddr, sync::Arc};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

pub(crate) fn test_config(api_base_url: &str) -> AppConfig {
    AppConfig {
        server: ServerConfig {
            host: "127.0.0.1".into(),
            port: 8080,
            open_browser_on_start: false,
        },
        llm: LlmConfig {
            api_base_url: api_base_url.into(),
            api_key: "not-needed".into(),
            default_model: "local-model".into(),
            context_window: 4096,
            temperature: 0.7,
            top_p: 0.9,
            max_tokens: 2048,
        },
        ui: UiConfig {
            theme: "dark".into(),
            stream_responses: false,
        },
    }
}

/// Builds an isolated data directory and an `AppState` that only points at it.
pub(crate) fn test_state(api_base_url: &str) -> (TempDir, Arc<AppState>) {
    let temp_dir = tempfile::tempdir().expect("create temp data dir");
    let root = temp_dir.path();
    for directory in ["characters", "sessions", "models", "llama.cpp"] {
        std::fs::create_dir_all(root.join(directory)).expect("create test data directory");
    }

    let config = test_config(api_base_url);
    let generation = (&config.llm).into();
    let (shutdown_tx, _) = tokio::sync::oneshot::channel();
    let state = Arc::new(AppState {
        config,
        generation: Arc::new(tokio::sync::RwLock::new(generation)),
        data_dir: root.to_path_buf(),
        runtime_download_lock: Arc::new(tokio::sync::Mutex::new(())),
        model_download: Arc::new(tokio::sync::Mutex::new(None)),
        runtime_server: Arc::new(tokio::sync::Mutex::new(None)),
        active_model: Arc::new(tokio::sync::Mutex::new(None)),
        shutdown: Arc::new(tokio::sync::Mutex::new(Some(shutdown_tx))),
    });
    (temp_dir, state)
}

pub(crate) fn test_app(state: Arc<AppState>) -> Router<()> {
    crate::routes::create_router(state.clone()).with_state(state)
}

pub(crate) fn json_request(method: Method, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("build JSON request")
}

pub(crate) async fn response_json(response: Response) -> Value {
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read response body");
    if bytes.is_empty() {
        return Value::Null;
    }
    let value: Value = serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        panic!(
            "expected JSON response ({status}), got {:?}: {error}",
            String::from_utf8_lossy(&bytes)
        )
    });
    value
}

pub(crate) async fn assert_status(response: Response, expected: StatusCode) -> Response {
    assert_eq!(response.status(), expected);
    response
}

/// A minimal PNG with a synthetic text chunk. The parser only reads chunks, so
/// the CRC bytes are not meaningful here.
pub(crate) fn png_with_text_chunk(keyword: &str, base64_payload: &str) -> Vec<u8> {
    png_with_text_chunks(&[(keyword, base64_payload)])
}

pub(crate) fn png_with_text_chunks(chunks: &[(&str, &str)]) -> Vec<u8> {
    let mut bytes = PNG_SIGNATURE.to_vec();
    bytes.extend_from_slice(&png_chunk(
        b"IHDR",
        &[
            0, 0, 0, 1, // width
            0, 0, 0, 1, // height
            8, // bit depth
            0, // colour type
            0, // compression
            0, // filter
            0, // interlace
        ],
    ));

    for (keyword, base64_payload) in chunks {
        let mut data = keyword.as_bytes().to_vec();
        data.push(0);
        data.extend_from_slice(base64_payload.as_bytes());
        bytes.extend_from_slice(&png_chunk(b"tEXt", &data));
    }
    bytes.extend_from_slice(&png_chunk(b"IEND", &[]));
    bytes
}

/// A minimal PNG with an uncompressed iTXt chunk.
pub(crate) fn png_with_itxt_chunk(keyword: &str, base64_payload: &str) -> Vec<u8> {
    let mut bytes = PNG_SIGNATURE.to_vec();
    bytes.extend_from_slice(&png_chunk(
        b"IHDR",
        &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0],
    ));

    let mut data = keyword.as_bytes().to_vec();
    data.push(0); // keyword terminator
    data.push(0); // compression flag: uncompressed
    data.push(0); // compression method
    data.extend_from_slice(b"en");
    data.push(0); // language tag terminator
    data.push(0); // translated keyword terminator
    data.extend_from_slice(base64_payload.as_bytes());
    bytes.extend_from_slice(&png_chunk(b"iTXt", &data));
    bytes.extend_from_slice(&png_chunk(b"IEND", &[]));
    bytes
}

fn png_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::with_capacity(12 + data.len());
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(chunk_type);
    chunk.extend_from_slice(data);
    chunk.extend_from_slice(&[0, 0, 0, 0]);
    chunk
}

/// Spawns a one-request loopback server that replies with an OpenAI-shaped body.
/// Returns the base URL and a handle containing the raw request for assertions.
pub(crate) async fn spawn_llm_stub(response_body: &'static str) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback stub");
    let address = listener.local_addr().expect("stub address");
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept stub request");
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            let read = socket.read(&mut chunk).await.expect("read stub request");
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(header_end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buffer[..header_end]).to_ascii_lowercase();
                let content_length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if buffer.len() >= header_end + 4 + content_length {
                    break;
                }
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response_body.len(),
            response_body
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write stub response");
        String::from_utf8_lossy(&buffer).into_owned()
    });
    (format!("http://{address}/v1"), handle)
}

pub(crate) fn request_body(request: &str) -> Value {
    let start = request
        .find("\r\n\r\n")
        .expect("request has header terminator")
        + 4;
    serde_json::from_str(&request[start..]).expect("request body is JSON")
}

pub(crate) fn loopback_connect_info(
    port: u16,
    ip: [u8; 4],
) -> axum::extract::ConnectInfo<SocketAddr> {
    axum::extract::ConnectInfo(SocketAddr::from((ip, port)))
}

/// Writes a data directory marker used by the runtime_info module.
pub(crate) fn write_runtime_marker(data_dir: &std::path::Path, tag: &str) {
    let runtime_dir = data_dir.join("llama.cpp");
    std::fs::create_dir_all(&runtime_dir).expect("create runtime dir");
    std::fs::write(
        runtime_dir.join("runtime.json"),
        serde_json::json!({ "runtime_tag": tag }).to_string(),
    )
    .expect("write runtime marker");
}

use crate::AppState;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use serde::Serialize;
use std::{sync::Arc, time::Duration};

/// The UI sends this header with its shutdown request. Requiring a non-simple
/// header keeps an unrelated website from triggering a cross-origin shutdown,
/// while still allowing the UI to be used over a trusted LAN address.
const SHUTDOWN_HEADER: &str = "x-strawberry-shutdown";

pub fn router() -> Router<Arc<AppState>> {
    Router::new().route("/shutdown", post(shutdown))
}

#[derive(Serialize)]
struct ShutdownResponse {
    detail: &'static str,
}

async fn shutdown(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<ShutdownResponse>), StatusCode> {
    let requested_by_ui = headers
        .get(SHUTDOWN_HEADER)
        .and_then(|value| value.to_str().ok())
        == Some("1");
    if !requested_by_ui {
        return Err(StatusCode::FORBIDDEN);
    }

    if !state.shutdown.claim() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }

    // Let the HTTP response reach the UI before graceful server shutdown begins.
    let shutdown = state.shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        shutdown.trigger();
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(ShutdownResponse {
            detail: "Strawberry Social is closing.",
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{assert_status, response_json, test_app, test_state};
    use axum::{
        body::Body,
        http::{Method, Request},
    };
    use tower::ServiceExt;

    fn shutdown_request(from_ui: bool) -> Request<Body> {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri("/api/application/shutdown");
        if from_ui {
            builder = builder.header(SHUTDOWN_HEADER, "1");
        }
        builder.body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn shutdown_is_single_use() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);

        let response = app.clone().oneshot(shutdown_request(true)).await.unwrap();
        let response = assert_status(response, StatusCode::ACCEPTED).await;
        let body = response_json(response).await;
        assert_eq!(body["detail"], "Strawberry Social is closing.");

        let response = app.oneshot(shutdown_request(true)).await.unwrap();
        assert_status(response, StatusCode::SERVICE_UNAVAILABLE).await;
    }

    #[tokio::test]
    async fn shutdown_requires_the_ui_header() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);

        let response = app.oneshot(shutdown_request(false)).await.unwrap();
        assert_status(response, StatusCode::FORBIDDEN).await;
    }
}

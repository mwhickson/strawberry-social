use crate::AppState;
use axum::{
    extract::{ConnectInfo, State},
    http::StatusCode,
    routing::post,
    Json, Router,
};
use serde::Serialize;
use std::{net::SocketAddr, sync::Arc, time::Duration};

pub fn router() -> Router<Arc<AppState>> {
    Router::new().route("/shutdown", post(shutdown))
}

#[derive(Serialize)]
struct ShutdownResponse {
    detail: &'static str,
}

async fn shutdown(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> Result<(StatusCode, Json<ShutdownResponse>), StatusCode> {
    if !peer.ip().is_loopback() {
        return Err(StatusCode::FORBIDDEN);
    }

    let sender = state
        .shutdown
        .lock()
        .await
        .take()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    // Let the HTTP response reach the UI before graceful server shutdown begins.
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = sender.send(());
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
    use crate::test_support::{
        assert_status, loopback_connect_info, response_json, test_app, test_state,
    };
    use axum::{
        body::Body,
        http::{Method, Request},
    };
    use tower::ServiceExt;

    fn shutdown_request(peer: axum::extract::ConnectInfo<SocketAddr>) -> Request<Body> {
        Request::builder()
            .method(Method::POST)
            .uri("/api/application/shutdown")
            .extension(peer)
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn shutdown_is_loopback_only_and_single_use() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);

        let response = app
            .clone()
            .oneshot(shutdown_request(loopback_connect_info(
                1234,
                [127, 0, 0, 1],
            )))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::ACCEPTED).await;
        let body = response_json(response).await;
        assert_eq!(body["detail"], "Strawberry Social is closing.");

        let response = app
            .clone()
            .oneshot(shutdown_request(loopback_connect_info(
                1234,
                [127, 0, 0, 1],
            )))
            .await
            .unwrap();
        assert_status(response, StatusCode::SERVICE_UNAVAILABLE).await;
    }

    #[tokio::test]
    async fn shutdown_rejects_non_loopback_peers() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);

        let response = app
            .oneshot(shutdown_request(loopback_connect_info(
                1234,
                [192, 0, 2, 1],
            )))
            .await
            .unwrap();
        assert_status(response, StatusCode::FORBIDDEN).await;
    }
}

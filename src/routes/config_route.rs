use crate::AppState;
use axum::{extract::State, http::StatusCode, routing::get, Json, Router};
use serde::Deserialize;
use std::{fs, sync::Arc};

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(get_config))
        .route("/generation", axum::routing::put(update_generation))
}

async fn get_config(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
) -> Json<serde_json::Value> {
    let generation = *state.generation.read().await;
    Json(serde_json::json!({
        "api_base_url": state.config.llm.api_base_url,
        "theme": state.config.ui.theme,
        "context_window": generation.context_window,
        "temperature": generation.temperature,
        "top_p": generation.top_p,
        "max_tokens": generation.max_tokens,
    }))
}

#[derive(Deserialize)]
struct GenerationPayload {
    context_window: usize,
    temperature: f32,
    top_p: f32,
    max_tokens: usize,
}

async fn update_generation(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<GenerationPayload>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if !(256..=262_144).contains(&payload.context_window)
        || payload.context_window % 256 != 0
        || !payload.temperature.is_finite()
        || !(0.0..=2.0).contains(&payload.temperature)
        || !payload.top_p.is_finite()
        || !(0.01..=1.0).contains(&payload.top_p)
        || !(1..=262_144).contains(&payload.max_tokens)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Choose a context window from 256 to 262144 in steps of 256, a temperature from 0 to 2, a top-p value from 0.01 to 1, and a maximum response length from 1 to 262144 tokens.".into(),
        ));
    }

    let mut generation = state.generation.write().await;
    let config_path = state.data_dir.join("config.yaml");
    let mut config = crate::config::AppConfig::load_or_create(&config_path)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    config.llm.context_window = payload.context_window;
    config.llm.temperature = payload.temperature;
    config.llm.top_p = payload.top_p;
    config.llm.max_tokens = payload.max_tokens;
    let yaml = serde_yaml::to_string(&config)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    fs::write(&config_path, yaml)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;

    *generation = crate::config::GenerationSettings {
        context_window: payload.context_window,
        temperature: payload.temperature,
        top_p: payload.top_p,
        max_tokens: payload.max_tokens,
    };
    Ok(Json(serde_json::json!({
        "context_window": generation.context_window,
        "temperature": generation.temperature,
        "top_p": generation.top_p,
        "max_tokens": generation.max_tokens,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{assert_status, json_request, response_json, test_app, test_state};
    use axum::{
        body::Body,
        http::{Method, Request},
    };
    use serde_json::json;
    use tower::ServiceExt;

    #[tokio::test]
    async fn get_config_returns_effective_settings() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/config")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = response_json(response).await;

        assert_eq!(body["api_base_url"], "http://127.0.0.1:1234/v1");
        assert_eq!(body["theme"], "dark");
        assert_eq!(body["context_window"], 4096);
        assert_eq!(body["max_tokens"], 2048);
    }

    #[tokio::test]
    async fn valid_generation_update_persists_and_updates_state() {
        let (temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state.clone());

        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                "/api/config/generation",
                json!({
                    "context_window": 8192,
                    "temperature": 0.4,
                    "top_p": 0.85,
                    "max_tokens": 1024
                }),
            ))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = response_json(response).await;
        assert_eq!(body["context_window"], 8192);
        assert_eq!(body["max_tokens"], 1024);

        {
            let generation = *state.generation.read().await;
            assert_eq!(generation.context_window, 8192);
            assert_eq!(generation.temperature, 0.4);
            assert_eq!(generation.top_p, 0.85);
            assert_eq!(generation.max_tokens, 1024);
        }

        let saved = crate::config::AppConfig::load_or_create(temp.path().join("config.yaml"))
            .expect("saved config");
        assert_eq!(saved.llm.context_window, 8192);
        assert_eq!(saved.llm.temperature, 0.4);
        assert_eq!(saved.llm.top_p, 0.85);
        assert_eq!(saved.llm.max_tokens, 1024);
    }

    #[tokio::test]
    async fn invalid_generation_updates_are_rejected_without_writing() {
        let (temp, state) = test_state("http://127.0.0.1:1234/v1");
        let config_path = temp.path().join("config.yaml");
        fs::write(&config_path, "unchanged sentinel").expect("write sentinel");
        let app = test_app(state.clone());

        let invalid_payloads = [
            json!({"context_window": 257, "temperature": 0.7, "top_p": 0.9, "max_tokens": 100}),
            json!({"context_window": 256, "temperature": 2.1, "top_p": 0.9, "max_tokens": 100}),
            json!({"context_window": 256, "temperature": 0.7, "top_p": 0.0, "max_tokens": 100}),
            json!({"context_window": 256, "temperature": 0.7, "top_p": 0.9, "max_tokens": 0}),
        ];

        for payload in invalid_payloads {
            let response = app
                .clone()
                .oneshot(json_request(Method::PUT, "/api/config/generation", payload))
                .await
                .unwrap();
            assert_status(response, StatusCode::BAD_REQUEST).await;
        }

        assert_eq!(
            fs::read_to_string(&config_path).expect("read sentinel"),
            "unchanged sentinel"
        );
        assert_eq!(state.generation.read().await.context_window, 4096);
    }
}

use crate::{
    db::{Database, UserProfile},
    AppState,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub fn profiles_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(list_profiles).post(save_profile))
        .route("/active", axum::routing::put(set_active_profile))
        .route("/:id", axum::routing::delete(delete_profile))
}

pub fn preferences_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/theme", axum::routing::put(set_theme))
        .route("/auto-download", axum::routing::put(set_auto_download))
}

#[derive(Serialize)]
struct ProfilesResponse {
    profiles: Vec<UserProfile>,
    active_profile_id: Option<String>,
    theme: String,
    auto_download_runtime: bool,
}

async fn list_profiles(
    State(state): State<Arc<AppState>>,
) -> Result<Json<ProfilesResponse>, ApiError> {
    let db = open_db(&state)?;
    Ok(Json(ProfilesResponse {
        profiles: db.get_profiles().map_err(ApiError::internal)?,
        active_profile_id: db
            .get_preference("active_profile_id")
            .map_err(ApiError::internal)?
            .filter(|id| !id.is_empty()),
        theme: db
            .get_preference("theme")
            .map_err(ApiError::internal)?
            .unwrap_or_else(|| state.config.ui.theme.clone()),
        auto_download_runtime: db
            .get_preference("auto_download_runtime")
            .map_err(ApiError::internal)?
            .as_deref()
            == Some("true"),
    }))
}

async fn save_profile(
    State(state): State<Arc<AppState>>,
    Json(profile): Json<UserProfile>,
) -> Result<Json<UserProfile>, ApiError> {
    if profile.id.trim().is_empty() || profile.name.trim().is_empty() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Profile id and name are required".into(),
        ));
    }
    open_db(&state)?
        .save_profile(&profile)
        .map_err(ApiError::internal)?;
    Ok(Json(profile))
}

#[derive(Deserialize)]
struct ActiveProfilePayload {
    active_profile_id: Option<String>,
}

async fn set_active_profile(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<ActiveProfilePayload>,
) -> Result<StatusCode, ApiError> {
    let db = open_db(&state)?;
    if let Some(id) = payload.active_profile_id {
        if !db
            .get_profiles()
            .map_err(ApiError::internal)?
            .iter()
            .any(|profile| profile.id == id)
        {
            return Err(ApiError(StatusCode::NOT_FOUND, "Profile not found".into()));
        }
        db.set_preference("active_profile_id", &id)
            .map_err(ApiError::internal)?;
    } else {
        db.set_preference("active_profile_id", "")
            .map_err(ApiError::internal)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_profile(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    open_db(&state)?
        .delete_profile(&id)
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ThemePayload {
    theme: String,
}

async fn set_theme(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<ThemePayload>,
) -> Result<StatusCode, ApiError> {
    if payload.theme != "dark" && payload.theme != "light" {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Theme must be 'dark' or 'light'".into(),
        ));
    }
    open_db(&state)?
        .set_preference("theme", &payload.theme)
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct AutoDownloadPayload {
    enabled: bool,
}

async fn set_auto_download(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<AutoDownloadPayload>,
) -> Result<StatusCode, ApiError> {
    open_db(&state)?
        .set_preference(
            "auto_download_runtime",
            if payload.enabled { "true" } else { "false" },
        )
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

fn open_db(state: &AppState) -> Result<Database, ApiError> {
    Database::init(state.data_dir.join("sessions/chats.db")).map_err(ApiError::internal)
}

struct ApiError(StatusCode, String);
impl ApiError {
    fn internal(error: impl std::fmt::Display) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
    }
}
impl axum::response::IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        (self.0, self.1).into_response()
    }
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

    async fn get_json(app: &axum::Router<()>, uri: &str) -> serde_json::Value {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        response_json(response).await
    }

    #[tokio::test]
    async fn profile_routes_validate_and_persist() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);

        let response = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/api/profiles",
                json!({
                    "id": "alice",
                    "name": "Alice",
                    "description": "Curious",
                    "instructions": "Ask questions"
                }),
            ))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = response_json(response).await;
        assert_eq!(body["id"], "alice");

        let body = get_json(&app, "/api/profiles").await;
        assert_eq!(body["profiles"].as_array().unwrap().len(), 1);
        assert_eq!(body["profiles"][0]["name"], "Alice");
        assert_eq!(body["active_profile_id"], json!(null));
        assert_eq!(body["theme"], "dark");
        assert_eq!(body["auto_download_runtime"], false);

        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                "/api/profiles/active",
                json!({"active_profile_id": "alice"}),
            ))
            .await
            .unwrap();
        assert_status(response, StatusCode::NO_CONTENT).await;
        let body = get_json(&app, "/api/profiles").await;
        assert_eq!(body["active_profile_id"], "alice");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/api/profiles/alice")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_status(response, StatusCode::NO_CONTENT).await;
        let body = get_json(&app, "/api/profiles").await;
        assert_eq!(body["profiles"].as_array().unwrap().len(), 0);
        assert_eq!(body["active_profile_id"], json!(null));
    }

    #[tokio::test]
    async fn profile_and_preference_validation_rejects_bad_input() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);

        for payload in [
            json!({"id": "", "name": "Alice", "description": "", "instructions": ""}),
            json!({"id": "alice", "name": "  ", "description": "", "instructions": ""}),
        ] {
            let response = app
                .clone()
                .oneshot(json_request(Method::POST, "/api/profiles", payload))
                .await
                .unwrap();
            assert_status(response, StatusCode::BAD_REQUEST).await;
        }

        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                "/api/profiles/active",
                json!({"active_profile_id": "missing"}),
            ))
            .await
            .unwrap();
        assert_status(response, StatusCode::NOT_FOUND).await;

        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                "/api/preferences/theme",
                json!({"theme": "neon"}),
            ))
            .await
            .unwrap();
        assert_status(response, StatusCode::BAD_REQUEST).await;
    }

    #[tokio::test]
    async fn preferences_routes_persist_theme_and_auto_download() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);

        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                "/api/preferences/theme",
                json!({"theme": "light"}),
            ))
            .await
            .unwrap();
        assert_status(response, StatusCode::NO_CONTENT).await;

        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                "/api/preferences/auto-download",
                json!({"enabled": true}),
            ))
            .await
            .unwrap();
        assert_status(response, StatusCode::NO_CONTENT).await;

        let body = get_json(&app, "/api/profiles").await;
        assert_eq!(body["theme"], "light");
        assert_eq!(body["auto_download_runtime"], true);

        let response = app
            .oneshot(json_request(
                Method::PUT,
                "/api/preferences/auto-download",
                json!({"enabled": false}),
            ))
            .await
            .unwrap();
        assert_status(response, StatusCode::NO_CONTENT).await;
    }
}

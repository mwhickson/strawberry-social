use crate::card::CharacterCard;
use axum::{
    extract::{Multipart, State},
    routing::get,
    Json, Router,
};
use base64::{engine::general_purpose, Engine as _};
use std::fs;
use std::path::Path;
use std::sync::Arc;

pub fn router() -> Router<Arc<crate::AppState>> {
    Router::new()
        .route("/", get(list_characters).post(upload_character))
        .route(
            "/:hash/speech-settings",
            get(get_speech_settings)
                .put(save_speech_settings)
                .delete(reset_speech_settings),
        )
}

#[derive(serde::Serialize)]
pub struct CharacterSummary {
    id: String,
    filename: String,
    name: String,
    description: String,
    creator: String,
    avatar_url: Option<String>,
}

async fn list_characters(State(state): State<Arc<crate::AppState>>) -> Json<Vec<CharacterSummary>> {
    let mut summaries = Vec::new();
    let root_dir = state.data_dir.join("characters");

    fn scan_directory(dir: &Path, summaries: &mut Vec<CharacterSummary>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    scan_directory(&path, summaries);
                } else if path.is_file() {
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_lowercase();

                    if ext == "json" || ext == "png" {
                        match CharacterCard::from_file(&path) {
                            Ok(card) => {
                                let id = fs::read(&path)
                                    .map(|bytes| crate::card::content_hash(&bytes))
                                    .unwrap_or_default();
                                let avatar_url = if ext == "png" {
                                    match fs::read(&path) {
                                        Ok(bytes) => Some(format!(
                                            "data:image/png;base64,{}",
                                            general_purpose::STANDARD.encode(&bytes)
                                        )),
                                        Err(_) => None,
                                    }
                                } else {
                                    let png_path = path.with_extension("png");
                                    if png_path.exists() {
                                        match fs::read(&png_path) {
                                            Ok(bytes) => Some(format!(
                                                "data:image/png;base64,{}",
                                                general_purpose::STANDARD.encode(&bytes)
                                            )),
                                            Err(_) => None,
                                        }
                                    } else {
                                        None
                                    }
                                };

                                summaries.push(CharacterSummary {
                                    id,
                                    filename: path
                                        .file_name()
                                        .unwrap()
                                        .to_string_lossy()
                                        .to_string(),
                                    name: card.data.name,
                                    description: card.data.description,
                                    creator: card.data.creator,
                                    avatar_url,
                                });
                            }
                            Err(e) => {
                                tracing::error!("Failed to parse card {}: {}", path.display(), e);
                            }
                        }
                    }
                }
            }
        }
    }

    scan_directory(&root_dir, &mut summaries);
    Json(summaries)
}

async fn upload_character(
    State(state): State<Arc<crate::AppState>>,
    mut multipart: Multipart,
) -> Result<Json<CharacterSummary>, StatusCodeResponse> {
    let characters_dir = state.data_dir.join("characters");
    fs::create_dir_all(&characters_dir).map_err(internal_error)?;

    if let Some(field) = multipart.next_field().await.map_err(internal_error)? {
        let filename = field.file_name().unwrap_or("card.json").to_string();
        let data = field.bytes().await.map_err(internal_error)?;

        let dest_path = characters_dir.join(&filename);
        fs::write(&dest_path, &data).map_err(internal_error)?;

        // Validate card
        let card = CharacterCard::from_file(&dest_path).map_err(|e| {
            let _ = fs::remove_file(&dest_path);
            StatusCodeResponse(
                axum::http::StatusCode::BAD_REQUEST,
                format!("Invalid character card: {}", e),
            )
        })?;
        let character_hash = crate::card::content_hash(&data);

        let avatar_url = if filename.to_lowercase().ends_with(".png") {
            Some(format!(
                "data:image/png;base64,{}",
                general_purpose::STANDARD.encode(&data)
            ))
        } else {
            None
        };

        return Ok(Json(CharacterSummary {
            id: character_hash,
            filename,
            name: card.data.name,
            description: card.data.description,
            creator: card.data.creator,
            avatar_url,
        }));
    }

    Err(StatusCodeResponse(
        axum::http::StatusCode::BAD_REQUEST,
        "No file uploaded".into(),
    ))
}

#[derive(serde::Deserialize)]
struct SpeechSettingsPayload {
    voice_uri: String,
    rate: f64,
    pitch: f64,
}

async fn get_speech_settings(
    State(state): State<Arc<crate::AppState>>,
    axum::extract::Path(hash): axum::extract::Path<String>,
) -> Result<Json<Option<crate::db::CharacterSpeechSettings>>, StatusCodeResponse> {
    validate_character_hash(&hash)?;
    let db = crate::db::Database::init(state.data_dir.join("sessions/chats.db"))
        .map_err(internal_error)?;
    Ok(Json(
        db.get_character_speech_settings(&hash)
            .map_err(internal_error)?,
    ))
}

async fn save_speech_settings(
    State(state): State<Arc<crate::AppState>>,
    axum::extract::Path(hash): axum::extract::Path<String>,
    Json(payload): Json<SpeechSettingsPayload>,
) -> Result<Json<crate::db::CharacterSpeechSettings>, StatusCodeResponse> {
    validate_character_hash(&hash)?;
    if payload.voice_uri.len() > 2048
        || !payload.rate.is_finite()
        || !(0.1..=2.0).contains(&payload.rate)
        || !payload.pitch.is_finite()
        || !(0.0..=2.0).contains(&payload.pitch)
    {
        return Err(StatusCodeResponse(
            axum::http::StatusCode::BAD_REQUEST,
            "Choose a voice URI up to 2048 characters, a rate from 0.1 to 2, and a pitch from 0 to 2.".into(),
        ));
    }
    let settings = crate::db::CharacterSpeechSettings {
        voice_uri: payload.voice_uri,
        rate: payload.rate,
        pitch: payload.pitch,
    };
    let db = crate::db::Database::init(state.data_dir.join("sessions/chats.db"))
        .map_err(internal_error)?;
    db.save_character_speech_settings(&hash, &settings)
        .map_err(internal_error)?;
    Ok(Json(settings))
}

async fn reset_speech_settings(
    State(state): State<Arc<crate::AppState>>,
    axum::extract::Path(hash): axum::extract::Path<String>,
) -> Result<axum::http::StatusCode, StatusCodeResponse> {
    validate_character_hash(&hash)?;
    let db = crate::db::Database::init(state.data_dir.join("sessions/chats.db"))
        .map_err(internal_error)?;
    db.delete_character_speech_settings(&hash)
        .map_err(internal_error)?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

fn validate_character_hash(hash: &str) -> Result<(), StatusCodeResponse> {
    if hash.len() != 64 || !hash.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(StatusCodeResponse(
            axum::http::StatusCode::BAD_REQUEST,
            "Invalid character card hash".into(),
        ));
    }
    Ok(())
}

struct StatusCodeResponse(axum::http::StatusCode, String);
impl axum::response::IntoResponse for StatusCodeResponse {
    fn into_response(self) -> axum::response::Response {
        (self.0, self.1).into_response()
    }
}

fn internal_error<E: std::fmt::Display>(err: E) -> StatusCodeResponse {
    StatusCodeResponse(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        err.to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        assert_status, json_request, png_with_text_chunk, response_json, test_app, test_state,
    };
    use axum::{
        body::Body,
        http::{Method, Request, StatusCode},
    };
    use serde_json::json;
    use tower::ServiceExt;

    const JSON_CARD: &str = r#"{
        "spec": "chara_card_v2",
        "spec_version": "2.0",
        "data": {"name": "Alice", "description": "A test card", "creator": "Tester"}
    }"#;

    async fn get_json(app: &axum::Router<()>, uri: &str) -> serde_json::Value {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        response_json(response).await
    }

    #[test]
    fn character_hash_must_be_sha256_hex() {
        let valid = "a".repeat(64);
        assert!(validate_character_hash(&valid).is_ok());
        assert!(validate_character_hash(&"A".repeat(64)).is_ok());
        assert!(validate_character_hash("short").is_err());
        assert!(validate_character_hash(&format!("{}z", "a".repeat(63))).is_err());
    }

    #[tokio::test]
    async fn list_characters_discovers_json_and_png_cards() {
        let (temp, state) = test_state("http://127.0.0.1:1234/v1");
        let characters_dir = temp.path().join("characters");
        fs::write(characters_dir.join("alice.json"), JSON_CARD).expect("write JSON card");

        let png_card = r#"{
            "spec": "chara_card_v2",
            "spec_version": "2.0",
            "data": {"name": "Bob", "description": "A PNG card"}
        }"#;
        let encoded = general_purpose::STANDARD.encode(png_card);
        fs::write(
            characters_dir.join("bob.png"),
            png_with_text_chunk("chara", &encoded),
        )
        .expect("write PNG card");

        let app = test_app(state);
        let body = get_json(&app, "/api/characters").await;
        let names: Vec<&str> = body
            .as_array()
            .unwrap()
            .iter()
            .map(|card| card["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Alice"));
        assert!(names.contains(&"Bob"));

        let bob = body
            .as_array()
            .unwrap()
            .iter()
            .find(|card| card["name"] == "Bob")
            .unwrap();
        assert!(bob["avatar_url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    #[tokio::test]
    async fn upload_character_writes_and_returns_summary() {
        let (temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);
        let boundary = "----strawberry-test-boundary";
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"card\"; filename=\"uploaded.json\"\r\nContent-Type: application/json\r\n\r\n{JSON_CARD}\r\n--{boundary}--\r\n"
        );

        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/characters")
                    .header(
                        "content-type",
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = response_json(response).await;
        assert_eq!(body["name"], "Alice");
        assert_eq!(body["filename"], "uploaded.json");
        assert!(temp.path().join("characters/uploaded.json").exists());
    }

    #[tokio::test]
    async fn speech_settings_round_trip_and_validation() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);
        let hash = "a".repeat(64);
        let uri = format!("/api/characters/{hash}/speech-settings");

        let body = get_json(&app, &uri).await;
        assert_eq!(body, json!(null));

        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                &uri,
                json!({"voice_uri": "voice://test", "rate": 1.5, "pitch": 0.75}),
            ))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = response_json(response).await;
        assert_eq!(body["voice_uri"], "voice://test");

        let body = get_json(&app, &uri).await;
        assert_eq!(body["rate"], json!(1.5));
        assert_eq!(body["pitch"], json!(0.75));

        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                &uri,
                json!({"voice_uri": "voice://bad", "rate": 3.0, "pitch": 1.0}),
            ))
            .await
            .unwrap();
        assert_status(response, StatusCode::BAD_REQUEST).await;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(&uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_status(response, StatusCode::NO_CONTENT).await;
        assert_eq!(get_json(&app, &uri).await, json!(null));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/characters/not-a-hash/speech-settings")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_status(response, StatusCode::BAD_REQUEST).await;
    }
}

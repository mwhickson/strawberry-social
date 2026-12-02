use crate::card::{self, CharacterCard};
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path as PathParam, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use base64::{engine::general_purpose, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;
const MAX_HYDRATE_BYTES: usize = 5 * 1024 * 1024;
/// Saved cards embed the avatar as base64, which grows the image by roughly a
/// third. Axum's 2 MiB default therefore rejects ordinary card art.
const MAX_CARD_BODY_BYTES: usize = 32 * 1024 * 1024;
const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

pub fn router() -> Router<Arc<crate::AppState>> {
    Router::new()
        .route("/", get(list_characters).post(upload_character))
        .route("/cards", post(create_character))
        .route("/export", post(export_character))
        .route("/hydrate", post(hydrate_character_json))
        .route("/:hash/card", get(get_character_card))
        .route("/:hash", put(save_character))
        .route(
            "/:hash/speech-settings",
            get(get_speech_settings)
                .put(save_speech_settings)
                .delete(reset_speech_settings),
        )
        .layer(DefaultBodyLimit::max(MAX_CARD_BODY_BYTES))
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

#[derive(Serialize)]
struct CharacterDetail {
    hash: String,
    filename: String,
    format: String,
    avatar_url: Option<String>,
    card: CharacterCard,
}

#[derive(Deserialize)]
struct CharacterSavePayload {
    card: Value,
    filename: Option<String>,
    #[serde(default)]
    image_png_base64: Option<String>,
}

#[derive(Deserialize)]
struct CharacterHydratePayload {
    json: String,
}

#[derive(Serialize)]
struct HydratedCharacter {
    card: CharacterCard,
    format: String,
}

#[derive(Deserialize)]
struct CharacterExportPayload {
    card: Value,
    format: String,
    filename: Option<String>,
    #[serde(default)]
    image_png_base64: Option<String>,
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase()
}

fn is_card_file(path: &Path) -> bool {
    matches!(extension(path).as_str(), "json" | "png")
}

/// All card files, with JSON/PNG companions collapsed to one entry (PNG wins).
fn card_paths(root: &Path) -> Vec<PathBuf> {
    fn walk(directory: &Path, paths: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                if name == "avatars" || name == "lorebooks" {
                    continue;
                }
                walk(&path, paths);
            } else if path.is_file() && is_card_file(&path) {
                paths.push(path);
            }
        }
    }

    let mut found = Vec::new();
    walk(root, &mut found);

    let mut chosen: BTreeMap<String, PathBuf> = BTreeMap::new();
    for path in found {
        let key = format!(
            "{}|{}",
            path.parent().unwrap_or(root).display(),
            path.file_stem().unwrap_or_default().to_string_lossy()
        );
        match chosen.get_mut(&key) {
            Some(existing) if extension(&path) == "png" && extension(existing) == "json" => {
                *existing = path;
            }
            None => {
                chosen.insert(key, path);
            }
            _ => {}
        }
    }
    chosen.into_values().collect()
}

fn data_url(bytes: &[u8]) -> String {
    format!(
        "data:image/png;base64,{}",
        general_purpose::STANDARD.encode(bytes)
    )
}

fn avatar_url_for(path: &Path) -> Option<String> {
    if extension(path) == "png" {
        fs::read(path).ok().map(|bytes| data_url(&bytes))
    } else {
        let companion = path.with_extension("png");
        if companion.exists() {
            fs::read(&companion).ok().map(|bytes| data_url(&bytes))
        } else {
            None
        }
    }
}

fn summary_from(path: &Path, card: &CharacterCard, hash: &str) -> CharacterSummary {
    CharacterSummary {
        id: hash.into(),
        filename: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        name: card.data.name.clone(),
        description: card.data.description.clone(),
        creator: card.data.creator.clone(),
        avatar_url: avatar_url_for(path),
    }
}

fn find_card_by_hash(
    root: &Path,
    hash: &str,
) -> Result<(PathBuf, Vec<u8>, CharacterCard), StatusCodeResponse> {
    for path in card_paths(root) {
        let bytes = fs::read(&path).map_err(internal_error)?;
        if card::content_hash(&bytes) != hash {
            continue;
        }
        let card = CharacterCard::from_file(&path)
            .map_err(|error| bad_request(format!("Invalid character card: {error}")))?;
        return Ok((path, bytes, card));
    }
    Err(StatusCodeResponse(
        StatusCode::NOT_FOUND,
        "Character card not found".into(),
    ))
}

fn sanitize_stem(input: &str, fallback: &str) -> String {
    let clean = |value: &str| -> String {
        value
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | ' ') {
                    character
                } else {
                    '_'
                }
            })
            .take(80)
            .collect::<String>()
            .trim()
            .to_string()
    };

    let stem = Path::new(input)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let cleaned = clean(stem);
    if cleaned.is_empty() {
        let fallback = clean(fallback);
        if fallback.is_empty() {
            "character".into()
        } else {
            fallback
        }
    } else {
        cleaned
    }
}

fn safe_card_filename(
    input: &str,
    fallback: &str,
    extension: &str,
) -> Result<String, StatusCodeResponse> {
    if input.contains(['/', '\\', '\0']) || input == "." || input == ".." {
        return Err(bad_request("Invalid character filename"));
    }
    Ok(format!("{}.{}", sanitize_stem(input, fallback), extension))
}

fn safe_upload_filename(input: &str) -> Result<String, StatusCodeResponse> {
    let extension = extension(Path::new(input));
    if !matches!(extension.as_str(), "json" | "png") {
        return Err(bad_request("Character cards must be .json or .png files"));
    }
    safe_card_filename(input, "character", &extension)
}

fn decode_image_base64(value: Option<String>) -> Result<Option<Vec<u8>>, StatusCodeResponse> {
    let Some(value) = value else {
        return Ok(None);
    };
    let encoded = value
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(&value);
    let cleaned: String = encoded
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    let bytes = general_purpose::STANDARD
        .decode(&cleaned)
        .map_err(|error| bad_request(format!("Invalid image data: {error}")))?;
    if bytes.len() < 8 || bytes[..8] != PNG_SIGNATURE {
        return Err(bad_request("The bound image must be a PNG file"));
    }
    Ok(Some(bytes))
}

fn parse_card_value(value: &Value) -> Result<(CharacterCard, String), StatusCodeResponse> {
    let format = match card::validate_card(value).map_err(bad_request)? {
        card::CardFormat::V1 => "V1",
        card::CardFormat::V2 => "V2",
        card::CardFormat::V3 => "V3",
    };
    let card: CharacterCard = serde_json::from_value(value.clone())
        .map_err(|error| bad_request(format!("Invalid character card: {error}")))?;
    if card.data.name.trim().is_empty() {
        return Err(bad_request("Character name is required"));
    }
    Ok((card::normalize_to_v2(card), format.to_string()))
}

fn parse_card_payload(value: &Value) -> Result<CharacterCard, StatusCodeResponse> {
    parse_card_value(value).map(|(card, _)| card)
}

/// Validates and normalizes pasted card JSON without writing it to disk, so the
/// editor can preview generated cards in its form before a PNG is chosen.
async fn hydrate_character_json(
    Json(payload): Json<CharacterHydratePayload>,
) -> Result<Json<HydratedCharacter>, StatusCodeResponse> {
    if payload.json.len() > MAX_HYDRATE_BYTES {
        return Err(bad_request("Character card JSON is too large"));
    }
    let value: Value = serde_json::from_str(&payload.json)
        .map_err(|error| bad_request(format!("Invalid JSON: {error}")))?;
    let (card, format) = parse_card_value(&value)?;
    Ok(Json(HydratedCharacter { card, format }))
}

fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), StatusCodeResponse> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = path.with_extension(format!("tmp-{nanos}-{}", std::process::id()));
    fs::write(&temporary, bytes).map_err(internal_error)?;
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(internal_error(error));
    }
    Ok(())
}

/// Writes the canonical PNG for a card and returns its path, bytes, and hash.
/// Existing card files are replaced; a JSON companion is removed so library
/// listings never show both representations of the same card.
fn persist_character(
    root: &Path,
    card: &CharacterCard,
    filename_hint: &str,
    image: Option<Vec<u8>>,
    previous: Option<(&Path, &[u8])>,
) -> Result<(PathBuf, Vec<u8>, String), StatusCodeResponse> {
    fs::create_dir_all(root).map_err(internal_error)?;
    let filename = safe_card_filename(filename_hint, &card.data.name, "png")?;
    let base_image = image
        .or_else(|| {
            previous.and_then(|(path, bytes)| {
                if extension(path) == "png" {
                    Some(bytes.to_vec())
                } else {
                    fs::read(path.with_extension("png")).ok()
                }
            })
        })
        .unwrap_or_else(card::placeholder_png);
    let png_bytes = card::write_card_to_png(&base_image, card)
        .map_err(|error| bad_request(error.to_string()))?;
    let destination = root.join(filename);
    write_atomically(&destination, &png_bytes)?;

    if let Some((old_path, _)) = previous {
        if old_path != destination {
            let _ = fs::remove_file(old_path);
        }
    }
    let companion = destination.with_extension("json");
    if companion != destination {
        let _ = fs::remove_file(companion);
    }

    let hash = card::content_hash(&png_bytes);
    Ok((destination, png_bytes, hash))
}

async fn list_characters(State(state): State<Arc<crate::AppState>>) -> Json<Vec<CharacterSummary>> {
    let root = state.data_dir.join("characters");
    let mut summaries = Vec::new();
    for path in card_paths(&root) {
        match CharacterCard::from_file(&path) {
            Ok(card) => {
                let hash = fs::read(&path)
                    .map(|bytes| card::content_hash(&bytes))
                    .unwrap_or_default();
                summaries.push(summary_from(&path, &card, &hash));
            }
            Err(error) => tracing::error!("Failed to parse card {}: {}", path.display(), error),
        }
    }
    Json(summaries)
}

async fn get_character_card(
    State(state): State<Arc<crate::AppState>>,
    PathParam(hash): PathParam<String>,
) -> Result<Json<CharacterDetail>, StatusCodeResponse> {
    validate_character_hash(&hash)?;
    let root = state.data_dir.join("characters");
    let (path, bytes, card) = find_card_by_hash(&root, &hash)?;
    Ok(Json(CharacterDetail {
        hash,
        filename: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        format: extension(&path),
        avatar_url: if extension(&path) == "png" {
            Some(data_url(&bytes))
        } else {
            avatar_url_for(&path)
        },
        card: card::normalize_to_v2(card),
    }))
}

async fn create_character(
    State(state): State<Arc<crate::AppState>>,
    Json(payload): Json<CharacterSavePayload>,
) -> Result<Json<CharacterSummary>, StatusCodeResponse> {
    let card = parse_card_payload(&payload.card)?;
    let root = state.data_dir.join("characters");
    let image = decode_image_base64(payload.image_png_base64)?;
    let (destination, _, hash) = persist_character(
        &root,
        &card,
        payload.filename.as_deref().unwrap_or(""),
        image,
        None,
    )?;
    Ok(Json(summary_from(&destination, &card, &hash)))
}

async fn save_character(
    State(state): State<Arc<crate::AppState>>,
    PathParam(hash): PathParam<String>,
    Json(payload): Json<CharacterSavePayload>,
) -> Result<Json<CharacterSummary>, StatusCodeResponse> {
    validate_character_hash(&hash)?;
    let card = parse_card_payload(&payload.card)?;
    let root = state.data_dir.join("characters");
    let (old_path, old_bytes, _) = find_card_by_hash(&root, &hash)?;
    let image = decode_image_base64(payload.image_png_base64)?;
    let (destination, _, new_hash) = persist_character(
        &root,
        &card,
        payload.filename.as_deref().unwrap_or(""),
        image,
        Some((&old_path, &old_bytes)),
    )?;

    if let Ok(database) = crate::db::Database::init(state.data_dir.join("sessions/chats.db")) {
        let _ = database.migrate_character_speech_settings(&hash, &new_hash);
    }

    Ok(Json(summary_from(&destination, &card, &new_hash)))
}

async fn export_character(
    Json(payload): Json<CharacterExportPayload>,
) -> Result<Response, StatusCodeResponse> {
    let card = parse_card_payload(&payload.card)?;
    let format = payload.format.to_lowercase();

    let (bytes, content_type, extension) = if format == "json" {
        (
            card::write_card_to_json(&card)
                .map_err(internal_error)?
                .into_bytes(),
            "application/json",
            "json",
        )
    } else if format == "png" {
        let base_image =
            decode_image_base64(payload.image_png_base64)?.unwrap_or_else(card::placeholder_png);
        (
            card::write_card_to_png(&base_image, &card)
                .map_err(|error| bad_request(error.to_string()))?,
            "image/png",
            "png",
        )
    } else {
        return Err(bad_request("Export format must be json or png"));
    };

    let filename = safe_card_filename(
        payload.filename.as_deref().unwrap_or(""),
        &card.data.name,
        &extension,
    )?;
    Response::builder()
        .header(header::CONTENT_TYPE, content_type)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .body(Body::from(bytes))
        .map_err(internal_error)
}

async fn upload_character(
    State(state): State<Arc<crate::AppState>>,
    mut multipart: Multipart,
) -> Result<Json<CharacterSummary>, StatusCodeResponse> {
    let characters_dir = state.data_dir.join("characters");
    fs::create_dir_all(&characters_dir).map_err(internal_error)?;

    if let Some(field) = multipart.next_field().await.map_err(internal_error)? {
        let filename = safe_upload_filename(field.file_name().unwrap_or("card.json"))?;
        let data = field.bytes().await.map_err(internal_error)?;
        if data.len() > MAX_UPLOAD_BYTES {
            return Err(bad_request("Character card is too large"));
        }

        // Validate before writing so a bad import never touches the library.
        let card = CharacterCard::from_bytes(&filename, &data)
            .map_err(|error| bad_request(format!("Invalid character card: {error}")))?;
        let destination = characters_dir.join(&filename);
        fs::write(&destination, &data).map_err(internal_error)?;
        let hash = card::content_hash(&data);
        return Ok(Json(summary_from(&destination, &card, &hash)));
    }

    Err(bad_request("No file uploaded"))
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

struct StatusCodeResponse(StatusCode, String);
impl IntoResponse for StatusCodeResponse {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

fn bad_request(message: impl Into<String>) -> StatusCodeResponse {
    StatusCodeResponse(StatusCode::BAD_REQUEST, message.into())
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
        body::{to_bytes, Body},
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

    #[tokio::test]
    async fn character_detail_returns_normalized_v2_card() {
        let (temp, state) = test_state("http://127.0.0.1:1234/v1");
        let path = temp.path().join("characters/alice.json");
        fs::write(&path, JSON_CARD).expect("write JSON card");
        let hash = crate::card::content_hash(&fs::read(&path).expect("read card"));
        let app = test_app(state);

        let body = get_json(&app, &format!("/api/characters/{hash}/card")).await;
        assert_eq!(body["filename"], "alice.json");
        assert_eq!(body["format"], "json");
        assert_eq!(body["card"]["spec"], "chara_card_v2");
        assert_eq!(body["card"]["data"]["name"], "Alice");
        assert_eq!(body["card"]["data"]["character_version"], "1.0");

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/characters/not-a-card-hash/card")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_status(response, StatusCode::BAD_REQUEST).await;
    }

    #[tokio::test]
    async fn save_character_writes_canonical_png_and_migrates_speech_settings() {
        let (temp, state) = test_state("http://127.0.0.1:1234/v1");
        let characters_dir = temp.path().join("characters");
        let source = characters_dir.join("alice.json");
        fs::write(&source, JSON_CARD).expect("write JSON card");
        let old_hash = crate::card::content_hash(&fs::read(&source).expect("read card"));

        let database = crate::db::Database::init(temp.path().join("sessions/chats.db"))
            .expect("open test database");
        database
            .save_character_speech_settings(
                &old_hash,
                &crate::db::CharacterSpeechSettings {
                    voice_uri: "voice://alice".into(),
                    rate: 1.2,
                    pitch: 0.9,
                },
            )
            .expect("save speech settings");

        let base_image = png_with_text_chunk("chara", &general_purpose::STANDARD.encode(JSON_CARD));
        let encoded_image = general_purpose::STANDARD.encode(base_image);
        let mut card: serde_json::Value = serde_json::from_str(JSON_CARD).expect("parse JSON card");
        card["data"]["name"] = json!("Alice Edited");
        let app = test_app(state);
        let uri = format!("/api/characters/{old_hash}");
        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                &uri,
                json!({
                    "card": card,
                    "filename": "Alice Edited",
                    "image_png_base64": encoded_image,
                }),
            ))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = response_json(response).await;
        assert_eq!(body["filename"], "Alice Edited.png");
        assert_eq!(body["name"], "Alice Edited");
        assert_ne!(body["id"], json!(old_hash));

        let saved_path = characters_dir.join("Alice Edited.png");
        let saved = CharacterCard::from_file(&saved_path).expect("parse saved PNG card");
        assert_eq!(saved.data.name, "Alice Edited");

        let listed = get_json(&app, "/api/characters").await;
        assert_eq!(listed.as_array().expect("list array").len(), 1);

        let new_hash = body["id"].as_str().expect("new hash");
        let settings = get_json(&app, &format!("/api/characters/{new_hash}/speech-settings")).await;
        assert_eq!(settings["voice_uri"], "voice://alice");
        assert_eq!(
            get_json(&app, &format!("/api/characters/{old_hash}/speech-settings")).await,
            json!(null)
        );
    }

    #[tokio::test]
    async fn card_saves_accept_base64_avatars_larger_than_two_mib() {
        let (temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);

        // A 1.8 MiB image encodes to roughly 2.4 MiB of base64, which used to
        // exceed Axum's 2 MiB default body limit before the JSON ever parsed.
        let base_image = png_with_text_chunk("comment", &"a".repeat(1_800_000));
        let encoded_image = general_purpose::STANDARD.encode(base_image);
        assert!(encoded_image.len() > 2 * 1024 * 1024);

        let mut card: serde_json::Value = serde_json::from_str(JSON_CARD).expect("parse JSON card");
        card["data"]["name"] = json!("Large Image");

        let response = app
            .oneshot(json_request(
                Method::POST,
                "/api/characters/cards",
                json!({
                    "card": card,
                    "filename": "Large Image",
                    "image_png_base64": encoded_image,
                }),
            ))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = response_json(response).await;
        assert_eq!(body["name"], "Large Image");
        assert!(temp.path().join("characters/Large Image.png").exists());
    }

    #[tokio::test]
    async fn export_character_returns_json_and_png_downloads() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);
        let mut card: serde_json::Value = serde_json::from_str(JSON_CARD).expect("parse JSON card");
        card["data"]["name"] = json!("Export Test");

        let response = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/api/characters/export",
                json!({"card": card, "format": "json", "filename": "export-test"}),
            ))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        assert!(response
            .headers()
            .get("content-disposition")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("export-test.json")));
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read JSON export");
        let text = String::from_utf8(body.to_vec()).expect("UTF-8 export");
        assert!(text.contains("Export Test"));

        let base_image = png_with_text_chunk("chara", &general_purpose::STANDARD.encode(JSON_CARD));
        let response = app
            .oneshot(json_request(
                Method::POST,
                "/api/characters/export",
                json!({
                    "card": card,
                    "format": "png",
                    "filename": "export-test",
                    "image_png_base64": general_purpose::STANDARD.encode(base_image),
                }),
            ))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read PNG export");
        let exported = CharacterCard::from_png_bytes(&body).expect("parse exported PNG card");
        assert_eq!(exported.data.name, "Export Test");
    }

    #[tokio::test]
    async fn save_and_export_reject_invalid_payloads() {
        let (temp, state) = test_state("http://127.0.0.1:1234/v1");
        let path = temp.path().join("characters/alice.json");
        fs::write(&path, JSON_CARD).expect("write JSON card");
        let hash = crate::card::content_hash(&fs::read(&path).expect("read card"));
        let app = test_app(state);

        let response = app
            .clone()
            .oneshot(json_request(
                Method::PUT,
                &format!("/api/characters/{hash}"),
                json!({"card": {"spec": "chara_card_v2"}}),
            ))
            .await
            .unwrap();
        assert_status(response, StatusCode::BAD_REQUEST).await;

        let response = app
            .oneshot(json_request(
                Method::POST,
                "/api/characters/export",
                json!({"card": serde_json::from_str::<Value>(JSON_CARD).unwrap(), "format": "png", "filename": "../escape"}),
            ))
            .await
            .unwrap();
        assert_status(response, StatusCode::BAD_REQUEST).await;
    }

    #[tokio::test]
    async fn create_character_writes_png_without_a_bound_image() {
        let (temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);
        let mut card: serde_json::Value = serde_json::from_str(JSON_CARD).expect("parse JSON card");
        card["data"]["name"] = json!("Fresh Character");

        let response = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/api/characters/cards",
                json!({"card": card, "filename": "Fresh Character"}),
            ))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = response_json(response).await;
        assert_eq!(body["filename"], "Fresh Character.png");

        let saved = CharacterCard::from_file(temp.path().join("characters/Fresh Character.png"))
            .expect("parse created card");
        assert_eq!(saved.data.name, "Fresh Character");
        let listed = get_json(&app, "/api/characters").await;
        assert_eq!(listed.as_array().expect("list array").len(), 1);
    }

    #[tokio::test]
    async fn hydrate_validates_and_normalizes_pasted_json() {
        let (_temp, state) = test_state("http://127.0.0.1:1234/v1");
        let app = test_app(state);
        let v3 = serde_json::json!({
            "spec": "chara_card_v3",
            "spec_version": "3.0",
            "data": {
                "name": "Gemini Draft",
                "first_mes": "Hello!",
                "generated_field": 42,
                "character_book": {"entries": [{"keys": ["draft"], "content": "Notes."}]}
            }
        })
        .to_string();

        let response = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/api/characters/hydrate",
                json!({"json": v3}),
            ))
            .await
            .unwrap();
        let response = assert_status(response, StatusCode::OK).await;
        let body = response_json(response).await;
        assert_eq!(body["format"], "V3");
        assert_eq!(body["card"]["spec"], "chara_card_v2");
        assert_eq!(body["card"]["data"]["name"], "Gemini Draft");
        assert_eq!(body["card"]["data"]["generated_field"], 42);

        for invalid in ["{not json}", r#"{"spec":"chara_card_v9","data":{}}"#] {
            let response = app
                .clone()
                .oneshot(json_request(
                    Method::POST,
                    "/api/characters/hydrate",
                    json!({"json": invalid}),
                ))
                .await
                .unwrap();
            assert_status(response, StatusCode::BAD_REQUEST).await;
        }
    }
}

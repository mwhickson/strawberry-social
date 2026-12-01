use base64::{engine::general_purpose, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CharacterCard {
    pub spec: Option<String>,
    pub spec_version: Option<String>,
    pub data: CardData,
    #[serde(default, flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CardData {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub personality: String,
    #[serde(default)]
    pub scenario: String,
    #[serde(default)]
    pub first_mes: String,
    #[serde(default)]
    pub mes_example: String,
    #[serde(default)]
    pub creator_notes: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub post_history_instructions: String,
    #[serde(default)]
    pub alternate_greetings: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub creator: String,
    #[serde(default = "default_character_version")]
    pub character_version: String,
    #[serde(default)]
    pub extensions: Value,
    pub character_book: Option<CharacterBook>,
    #[serde(default, flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CharacterBook {
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub scan_depth: Option<i64>,
    #[serde(default)]
    pub token_budget: Option<i64>,
    #[serde(default)]
    pub recursive_scanning: bool,
    #[serde(default)]
    pub extensions: Value,
    #[serde(default)]
    pub entries: Vec<BookEntry>,
    #[serde(default, flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BookEntry {
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub insertion_order: i32,
    #[serde(default)]
    pub constant: bool,
    #[serde(default)]
    pub selective: bool,
    #[serde(default)]
    pub secondary_keys: Vec<String>,
    #[serde(default)]
    pub extensions: Value,
    #[serde(default, flatten)]
    pub extra: Map<String, Value>,
}

fn default_character_version() -> String {
    "1.0".into()
}

pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The card specification an input file was written against. Editor inputs are
/// normalised to V2; V3 is recognised so it can be reported and downgraded on
/// save instead of silently accepted as an unknown format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardFormat {
    V1,
    V2,
    V3,
}

/// Lightweight structural validation for editor loads and saves.
///
/// Chat imports remain deliberately tolerant; this is stricter about types and
/// spec identifiers, but still lets serde fill in missing optional fields so
/// real-world cards are not rejected for omitting a field we can default.
pub fn validate_card(value: &Value) -> Result<CardFormat, String> {
    let object = value
        .as_object()
        .ok_or("Character card must be a JSON object")?;
    let spec = object.get("spec").and_then(Value::as_str);

    match spec {
        Some("chara_card_v3") => {
            let version = object
                .get("spec_version")
                .and_then(Value::as_str)
                .ok_or("spec_version")?;
            let version: f64 = version.parse().map_err(|_| "spec_version")?;
            if !(3.0..4.0).contains(&version) {
                return Err("spec_version".into());
            }
            let data = object
                .get("data")
                .and_then(Value::as_object)
                .ok_or("data")?;
            if !data.contains_key("name") {
                return Err("data.name".into());
            }
            Ok(CardFormat::V3)
        }
        Some("chara_card_v2") => {
            if object.get("spec_version").and_then(Value::as_str) != Some("2.0") {
                return Err("spec_version".into());
            }
            let data = object
                .get("data")
                .and_then(Value::as_object)
                .ok_or("data")?;
            if !data.contains_key("name") {
                return Err("data.name".into());
            }
            for field in ["alternate_greetings", "tags"] {
                if let Some(value) = data.get(field) {
                    if !value.is_array() {
                        return Err(format!("data.{field}"));
                    }
                }
            }
            if let Some(value) = data.get("extensions").filter(|value| !value.is_null()) {
                if !value.is_object() {
                    return Err("data.extensions".into());
                }
            }
            if let Some(book) = data.get("character_book").filter(|value| !value.is_null()) {
                let book = book.as_object().ok_or("data.character_book")?;
                if let Some(entries) = book.get("entries") {
                    if !entries.is_array() {
                        return Err("data.character_book.entries".into());
                    }
                }
            }
            Ok(CardFormat::V2)
        }
        Some(other) => Err(format!("Unsupported spec: {other}")),
        None => {
            for field in [
                "name",
                "description",
                "personality",
                "scenario",
                "first_mes",
                "mes_example",
            ] {
                if !object.contains_key(field) {
                    return Err(field.into());
                }
            }
            Ok(CardFormat::V1)
        }
    }
}

#[cfg(test)]
pub fn create_empty_v2_card() -> CharacterCard {
    CharacterCard {
        spec: Some("chara_card_v2".into()),
        spec_version: Some("2.0".into()),
        data: CardData {
            name: String::new(),
            description: String::new(),
            personality: String::new(),
            scenario: String::new(),
            first_mes: String::new(),
            mes_example: String::new(),
            creator_notes: String::new(),
            system_prompt: String::new(),
            post_history_instructions: String::new(),
            alternate_greetings: Vec::new(),
            tags: Vec::new(),
            creator: String::new(),
            character_version: "1.0".into(),
            extensions: json!({}),
            character_book: None,
            extra: Map::new(),
        },
        extra: Map::new(),
    }
}

/// A minimal valid 1×1 transparent PNG used when a card has no bound image.
/// Keeps the canonical on-disk format PNG even for text-only cards.
pub fn placeholder_png() -> Vec<u8> {
    const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&1u32.to_be_bytes());
    header.extend_from_slice(&1u32.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);

    let scanline = [0u8; 5];
    // zlib header followed by a single stored (uncompressed) deflate block.
    let mut compressed = vec![0x78, 0x01, 0x01, 0x05, 0x00, 0xfa, 0xff];
    compressed.extend_from_slice(&scanline);
    let (mut a, mut b) = (1u32, 0u32);
    for byte in scanline {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    compressed.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut png = SIGNATURE.to_vec();
    png.extend_from_slice(&make_png_chunk(b"IHDR", &header));
    png.extend_from_slice(&make_png_chunk(b"IDAT", &compressed));
    png.extend_from_slice(&make_png_chunk(b"IEND", &[]));
    png
}

/// Rewrites a parsed card into the single V2 shape the editor and exporter use.
/// Unknown fields are kept in the flattened `extra` maps rather than dropped.
pub fn normalize_to_v2(mut card: CharacterCard) -> CharacterCard {
    card.spec = Some("chara_card_v2".into());
    card.spec_version = Some("2.0".into());
    if !card.data.extensions.is_object() {
        card.data.extensions = json!({});
    }
    if let Some(book) = card.data.character_book.as_mut() {
        if !book.extensions.is_object() {
            book.extensions = json!({});
        }
        for entry in &mut book.entries {
            if !entry.extensions.is_object() {
                entry.extensions = json!({});
            }
        }
    }
    card
}

pub fn write_card_to_json(card: &CharacterCard) -> Result<String, Box<dyn std::error::Error>> {
    Ok(serde_json::to_string_pretty(card)?)
}

/// Embeds card JSON as a base64 `tEXt` chunk without touching pixel data.
/// Existing `chara` and `ccv3` chunks are removed so stale V3 metadata cannot
/// override the newly saved V2 card on the next read.
pub fn write_card_to_png(
    base: &[u8],
    card: &CharacterCard,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if base.len() < 8 || base[..8] != SIGNATURE {
        return Err("Not a valid PNG file".into());
    }

    let json_bytes = serde_json::to_vec(card)?;
    let encoded = general_purpose::STANDARD.encode(json_bytes);
    let mut text_data = b"chara".to_vec();
    text_data.push(0);
    text_data.extend_from_slice(encoded.as_bytes());
    let metadata_chunk = make_png_chunk(b"tEXt", &text_data);

    let mut output = Vec::with_capacity(base.len() + metadata_chunk.len());
    output.extend_from_slice(&base[..8]);

    let mut position = 8usize;
    let mut inserted = false;
    while position + 12 <= base.len() {
        let length = u32::from_be_bytes([
            base[position],
            base[position + 1],
            base[position + 2],
            base[position + 3],
        ]) as usize;
        let type_start = position + 4;
        let data_start = type_start + 4;
        let chunk_end = data_start
            .checked_add(length)
            .and_then(|end| end.checked_add(4))
            .ok_or("Invalid PNG chunk length")?;
        if chunk_end > base.len() {
            return Err("Truncated PNG chunk".into());
        }

        let chunk_type = [
            base[type_start],
            base[type_start + 1],
            base[type_start + 2],
            base[type_start + 3],
        ];
        let chunk_data = &base[data_start..data_start + length];

        if chunk_type == *b"IEND" {
            if !inserted {
                output.extend_from_slice(&metadata_chunk);
                inserted = true;
            }
            output.extend_from_slice(&base[position..chunk_end]);
            break;
        }

        let is_card_metadata =
            (chunk_type == *b"tEXt" || chunk_type == *b"iTXt" || chunk_type == *b"zTXt")
                && text_chunk_keyword(&chunk_type, chunk_data)
                    .is_some_and(|keyword| keyword == "chara" || keyword == "ccv3");
        if !is_card_metadata {
            output.extend_from_slice(&base[position..chunk_end]);
        }
        position = chunk_end;
    }

    if !inserted {
        return Err("PNG is missing its IEND chunk".into());
    }
    Ok(output)
}

fn text_chunk_keyword(chunk_type: &[u8; 4], data: &[u8]) -> Option<String> {
    let terminator = data.iter().position(|byte| *byte == 0)?;
    let _ = chunk_type;
    Some(
        String::from_utf8_lossy(&data[..terminator])
            .trim()
            .to_lowercase(),
    )
}

fn make_png_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::with_capacity(12 + data.len());
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(chunk_type);
    chunk.extend_from_slice(data);
    chunk.extend_from_slice(&crc32(&chunk[4..]));
    chunk
}

fn crc32(bytes: &[u8]) -> [u8; 4] {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    (!crc).to_be_bytes()
}

impl CharacterCard {
    pub fn from_json_str(json_str: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let value: serde_json::Value = serde_json::from_str(json_str)?;
        if value.get("data").is_some() {
            return Ok(serde_json::from_value(value)?);
        }

        // V1 cards are unwrapped. Normalise them into the same shape used by
        // V2/V3 so downstream code never has to branch on the card spec.
        let data: CardData = serde_json::from_value(value)?;
        Ok(Self {
            spec: Some("chara_card_v1".into()),
            spec_version: Some("1.0".into()),
            data,
            extra: Map::new(),
        })
    }

    pub fn from_bytes(filename: &str, bytes: &[u8]) -> Result<Self, Box<dyn std::error::Error>> {
        let extension = Path::new(filename)
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_lowercase();
        if extension == "json" {
            Self::from_json_str(std::str::from_utf8(bytes)?)
        } else if extension == "png" {
            Self::from_png_bytes(bytes)
        } else {
            Err("Unsupported file format. Expected .json or .png".into())
        }
    }

    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self, Box<dyn std::error::Error>> {
        let extension = path
            .as_ref()
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_lowercase();
        if extension == "png" {
            return Self::from_png(path);
        }
        let bytes = std::fs::read(&path)?;
        let filename = path
            .as_ref()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("card.json");
        Self::from_bytes(filename, &bytes)
    }

    pub fn from_png<P: AsRef<Path>>(path: P) -> Result<Self, Box<dyn std::error::Error>> {
        let bytes = std::fs::read(path)?;
        Self::from_png_bytes(&bytes)
    }

    pub fn from_png_bytes(bytes: &[u8]) -> Result<Self, Box<dyn std::error::Error>> {
        const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
        if bytes.len() < 8 || bytes[..8] != SIGNATURE {
            return Err("Not a valid PNG file".into());
        }

        let mut ccv3_data: Option<String> = None;
        let mut chara_data: Option<String> = None;
        let mut position = 8usize;

        while position + 12 <= bytes.len() {
            let length = u32::from_be_bytes([
                bytes[position],
                bytes[position + 1],
                bytes[position + 2],
                bytes[position + 3],
            ]) as usize;
            let type_start = position + 4;
            let data_start = type_start + 4;
            let chunk_end = data_start
                .checked_add(length)
                .and_then(|end| end.checked_add(4))
                .ok_or("Invalid PNG chunk length")?;
            if chunk_end > bytes.len() {
                return Err("Truncated PNG chunk".into());
            }

            let chunk_type = [
                bytes[type_start],
                bytes[type_start + 1],
                bytes[type_start + 2],
                bytes[type_start + 3],
            ];
            let chunk_data = &bytes[data_start..data_start + length];

            if chunk_type == *b"tEXt" || chunk_type == *b"iTXt" {
                if let Some((keyword, text)) = decode_text_chunk(&chunk_type, chunk_data) {
                    if keyword == "ccv3" {
                        ccv3_data = Some(text);
                    } else if keyword == "chara" {
                        chara_data = Some(text);
                    }
                }
            }

            if chunk_type == *b"IEND" {
                break;
            }
            position = chunk_end;
        }

        let raw_b64 = ccv3_data
            .or(chara_data)
            .ok_or("No character metadata ('ccv3' or 'chara') found in PNG image.")?;
        let cleaned_b64: String = raw_b64
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        let decoded_bytes = general_purpose::STANDARD.decode(&cleaned_b64)?;
        let json_str = String::from_utf8(decoded_bytes)?;
        Self::from_json_str(&json_str)
    }
}

fn decode_text_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Option<(String, String)> {
    let keyword_end = data.iter().position(|byte| *byte == 0)?;
    let keyword = String::from_utf8_lossy(&data[..keyword_end])
        .trim()
        .to_lowercase();

    if chunk_type == b"tEXt" {
        return Some((
            keyword,
            String::from_utf8_lossy(&data[keyword_end + 1..]).into_owned(),
        ));
    }

    // iTXt: keyword \0 compression flag compression method language \0
    // translated keyword \0 text. Compressed payloads are left unsupported,
    // matching the existing parser's behaviour.
    let remainder = &data[keyword_end + 1..];
    if remainder.len() < 4 || remainder[0] != 0 {
        return None;
    }
    let language_end = remainder[2..]
        .iter()
        .position(|byte| *byte == 0)
        .map(|offset| offset + 2)?;
    let text_start = remainder[language_end + 1..]
        .iter()
        .position(|byte| *byte == 0)
        .map(|offset| language_end + 1 + offset + 1)?;
    if text_start > remainder.len() {
        return None;
    }
    Some((
        keyword,
        String::from_utf8_lossy(&remainder[text_start..]).into_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{png_with_itxt_chunk, png_with_text_chunk, png_with_text_chunks};
    use std::io::Write;

    const SAMPLE_JSON_CARD: &str = r#"{
        "spec": "chara_card_v2",
        "spec_version": "2.0",
        "data": {
            "name": "Test Character",
            "description": "A brave test hero.",
            "personality": "Bold, curious, helpful.",
            "scenario": "Testing environment.",
            "first_mes": "Hello! Ready for testing?",
            "creator": "Developer"
        }
    }"#;

    const V3_CARD: &str = r#"{
        "spec": "chara_card_v3",
        "spec_version": "3.0",
        "data": {
            "name": "V3 Keeper",
            "description": "Guards the archive.",
            "first_mes": "The archive is open.",
            "alternate_greetings": ["Welcome back."],
            "tags": ["fantasy"],
            "character_book": {
                "name": "Archive lore",
                "entries": [{
                    "keys": ["archive"],
                    "content": "The archive contains old maps.",
                    "comment": "maps",
                    "enabled": true,
                    "insertion_order": 10,
                    "constant": false
                }]
            }
        }
    }"#;

    const V1_CARD: &str = r#"{
        "name": "Legacy Hero",
        "description": "An older, unwrapped card.",
        "personality": "Stoic",
        "scenario": "A quiet road.",
        "first_mes": "I have arrived.",
        "mes_example": "<START>Example"
    }"#;

    const V1_WITH_BOOK: &str = r#"{
        "name": "Legacy Keeper",
        "description": "An older card with lore.",
        "character_book": {
            "entries": [{
                "keys": ["legacy"],
                "content": "Legacy lore only.",
                "enabled": true
            }]
        }
    }"#;

    fn png_file(bytes: &[u8], suffix: &str) -> tempfile::NamedTempFile {
        let mut file = tempfile::Builder::new()
            .suffix(suffix)
            .tempfile()
            .expect("create temp card file");
        file.write_all(bytes).expect("write temp card file");
        file.flush().expect("flush temp card file");
        file
    }

    #[test]
    fn test_parse_valid_json_card() {
        let card = CharacterCard::from_json_str(SAMPLE_JSON_CARD).expect("valid V2 card");
        assert_eq!(card.spec.as_deref(), Some("chara_card_v2"));
        assert_eq!(card.spec_version.as_deref(), Some("2.0"));
        assert_eq!(card.data.name, "Test Character");
        assert_eq!(card.data.description, "A brave test hero.");
        assert_eq!(card.data.personality, "Bold, curious, helpful.");
        assert_eq!(card.data.scenario, "Testing environment.");
        assert_eq!(card.data.first_mes, "Hello! Ready for testing?");
        assert_eq!(card.data.creator, "Developer");
    }

    #[test]
    fn test_parse_invalid_json() {
        assert!(CharacterCard::from_json_str("{ invalid json data }").is_err());
        assert!(CharacterCard::from_json_str(r#"{"spec":"chara_card_v2"}"#).is_err());
    }

    #[test]
    fn test_parse_v3_card_with_character_book() {
        let card = CharacterCard::from_json_str(V3_CARD).expect("valid V3 card");
        assert_eq!(card.spec.as_deref(), Some("chara_card_v3"));
        assert_eq!(card.data.name, "V3 Keeper");
        assert_eq!(card.data.alternate_greetings, ["Welcome back."]);
        assert_eq!(card.data.tags, ["fantasy"]);

        let book = card.data.character_book.expect("character book");
        assert_eq!(book.name.as_deref(), Some("Archive lore"));
        assert_eq!(book.entries.len(), 1);
        let entry = &book.entries[0];
        assert_eq!(entry.keys, ["archive"]);
        assert_eq!(entry.content, "The archive contains old maps.");
        assert_eq!(entry.comment.as_deref(), Some("maps"));
        assert!(entry.enabled);
        assert_eq!(entry.insertion_order, 10);
    }

    #[test]
    fn test_parse_unwrapped_v1_card() {
        let card = CharacterCard::from_json_str(V1_CARD).expect("valid V1 card");
        assert_eq!(card.spec.as_deref(), Some("chara_card_v1"));
        assert_eq!(card.spec_version.as_deref(), Some("1.0"));
        assert_eq!(card.data.name, "Legacy Hero");
        assert_eq!(card.data.description, "An older, unwrapped card.");
        assert_eq!(card.data.first_mes, "I have arrived.");
        assert_eq!(card.data.mes_example, "<START>Example");
        assert!(card.data.character_book.is_none());
    }

    #[test]
    fn test_v1_cards_do_not_taint_v2_cards() {
        // A V1 card must not leak card data or lore book entries into a V2 card
        // parsed before or after it. Parsing is stateless, but this guards
        // against regressions if normalisation ever gains shared state.
        let v2 = CharacterCard::from_json_str(V3_CARD).expect("V2/V3 card");
        let v1 = CharacterCard::from_json_str(V1_CARD).expect("V1 card");
        let v1_with_book = CharacterCard::from_json_str(V1_WITH_BOOK).expect("V1 card with book");

        assert_eq!(v1.data.name, "Legacy Hero");
        assert_eq!(v1.data.description, "An older, unwrapped card.");
        assert!(v1.data.character_book.is_none());
        assert!(v1.data.tags.is_empty());
        assert!(v1.data.alternate_greetings.is_empty());

        let v1_entry = v1_with_book
            .data
            .character_book
            .as_ref()
            .and_then(|book| book.entries.first())
            .expect("V1 lore book entry");
        assert_eq!(v1_entry.keys, ["legacy"]);
        assert_eq!(v1_entry.content, "Legacy lore only.");

        let v2_again = CharacterCard::from_json_str(V3_CARD).expect("V2/V3 card again");
        assert_eq!(v2.data.name, "V3 Keeper");
        assert_eq!(v2_again.data.name, "V3 Keeper");
        assert_eq!(
            v2.data
                .character_book
                .as_ref()
                .and_then(|book| book.entries.first())
                .map(|entry| entry.content.as_str()),
            Some("The archive contains old maps.")
        );
        assert_eq!(
            v2_again
                .data
                .character_book
                .as_ref()
                .and_then(|book| book.entries.first())
                .map(|entry| entry.content.as_str()),
            Some("The archive contains old maps.")
        );
        assert_eq!(v2.data.name, v2_again.data.name);
        assert!(v2.data.character_book.as_ref().is_some_and(|book| book
            .entries
            .iter()
            .all(|entry| entry.content != "Legacy lore only.")));
    }

    #[test]
    fn test_parse_json_file() {
        let file = png_file(SAMPLE_JSON_CARD.as_bytes(), ".json");
        let card = CharacterCard::from_file(file.path()).expect("parse JSON file");
        assert_eq!(card.data.name, "Test Character");
    }

    #[test]
    fn test_reject_unsupported_file_extension() {
        let file = png_file(SAMPLE_JSON_CARD.as_bytes(), ".txt");
        let error = CharacterCard::from_file(file.path()).expect_err("unsupported extension");
        assert!(error.to_string().contains("Unsupported file format"));
    }

    #[test]
    fn test_parse_png_text_chunk() {
        let encoded = general_purpose::STANDARD.encode(SAMPLE_JSON_CARD);
        let file = png_file(&png_with_text_chunk("chara", &encoded), ".png");
        let card = CharacterCard::from_file(file.path()).expect("parse PNG card");
        assert_eq!(card.data.name, "Test Character");
    }

    #[test]
    fn test_parse_png_itxt_chunk() {
        let encoded = general_purpose::STANDARD.encode(V3_CARD);
        let file = png_file(&png_with_itxt_chunk("ccv3", &encoded), ".png");
        let card = CharacterCard::from_png(file.path()).expect("parse iTXt card");
        assert_eq!(card.data.name, "V3 Keeper");
        assert!(card.data.character_book.is_some());
    }

    #[test]
    fn test_ccv3_chunk_takes_precedence_over_chara() {
        let v1 = general_purpose::STANDARD.encode(V1_CARD);
        let v2 = general_purpose::STANDARD.encode(SAMPLE_JSON_CARD);
        let file = png_file(
            &png_with_text_chunks(&[("chara", &v1), ("ccv3", &v2)]),
            ".png",
        );
        let card = CharacterCard::from_png(file.path()).expect("parse PNG card");
        assert_eq!(card.data.name, "Test Character");
        assert_eq!(card.spec.as_deref(), Some("chara_card_v2"));
    }

    #[test]
    fn test_reject_png_without_character_metadata() {
        let encoded = general_purpose::STANDARD.encode(SAMPLE_JSON_CARD);
        let file = png_file(&png_with_text_chunk("comment", &encoded), ".png");
        let error = CharacterCard::from_png(file.path()).expect_err("missing metadata");
        assert!(error.to_string().contains("No character metadata"));
    }

    #[test]
    fn test_reject_invalid_png_and_bad_base64() {
        let invalid = png_file(b"not a png", ".png");
        assert!(CharacterCard::from_png(invalid.path()).is_err());

        let bad_base64 = png_file(&png_with_text_chunk("chara", "!!!not-base64!!!"), ".png");
        assert!(CharacterCard::from_png(bad_base64.path()).is_err());
    }

    #[test]
    fn test_content_hash_is_stable_and_content_sensitive() {
        let first = content_hash(b"card bytes");
        assert_eq!(first, content_hash(b"card bytes"));
        assert_ne!(first, content_hash(b"other bytes"));
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|ch| ch.is_ascii_hexdigit()));
    }

    #[test]
    fn test_validator_and_empty_v2_card() {
        let empty = create_empty_v2_card();
        let value = serde_json::to_value(&empty).expect("serialize empty card");
        assert_eq!(validate_card(&value), Ok(CardFormat::V2));

        let v1 = serde_json::from_str(V1_CARD).expect("parse V1 JSON");
        assert_eq!(validate_card(&v1), Ok(CardFormat::V1));
        let v3 = serde_json::from_str(V3_CARD).expect("parse V3 JSON");
        assert_eq!(validate_card(&v3), Ok(CardFormat::V3));

        let mut bad = value.clone();
        bad["spec"] = serde_json::json!("chara_card_v9");
        assert_eq!(
            validate_card(&bad),
            Err("Unsupported spec: chara_card_v9".into())
        );

        let mut bad_types = value;
        bad_types["data"]["tags"] = serde_json::json!("not a list");
        assert_eq!(validate_card(&bad_types), Err("data.tags".into()));
    }

    #[test]
    fn test_unknown_fields_survive_normalization() {
        let card = CharacterCard::from_json_str(
            r#"{
                "spec": "chara_card_v3",
                "spec_version": "3.0",
                "data": {
                    "name": "Keeper",
                    "future_field": 42,
                    "character_book": {
                        "entries": [{
                            "keys": ["archive"],
                            "content": "Maps.",
                            "selective": true,
                            "secondary_keys": ["map"],
                            "extensions": {},
                            "weird_entry_field": 7
                        }]
                    }
                }
            }"#,
        )
        .expect("parse V3 card");

        let normalized = normalize_to_v2(card);
        assert_eq!(normalized.spec.as_deref(), Some("chara_card_v2"));
        assert_eq!(normalized.spec_version.as_deref(), Some("2.0"));

        let value = serde_json::to_value(&normalized).expect("serialize normalized card");
        assert_eq!(value["data"]["future_field"], 42);
        let entry = &value["data"]["character_book"]["entries"][0];
        assert_eq!(entry["selective"], true);
        assert_eq!(entry["secondary_keys"][0], "map");
        assert_eq!(entry["weird_entry_field"], 7);
    }

    #[test]
    fn test_png_write_replaces_existing_metadata_without_touching_image_bytes() {
        let mut card = create_empty_v2_card();
        card.data.name = "Saved Character".into();

        let old = general_purpose::STANDARD.encode(V1_CARD);
        let stale = general_purpose::STANDARD.encode(V3_CARD);
        let base =
            png_with_text_chunks(&[("comment", "keep me"), ("chara", &old), ("ccv3", &stale)]);
        let written = write_card_to_png(&base, &card).expect("write PNG card");

        let file = png_file(&written, ".png");
        let loaded = CharacterCard::from_png(file.path()).expect("reload written card");
        assert_eq!(loaded.data.name, "Saved Character");
        assert_eq!(loaded.spec.as_deref(), Some("chara_card_v2"));
        assert!(String::from_utf8_lossy(&written).contains("keep me"));
        assert!(!String::from_utf8_lossy(&written).contains("ccv3"));

        let parsed = write_card_to_json(&loaded).expect("serialize card");
        assert!(parsed.contains("Saved Character"));
    }
}

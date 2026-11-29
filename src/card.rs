use base64::{engine::general_purpose, Engine as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CharacterCard {
    pub spec: Option<String>,
    pub spec_version: Option<String>,
    pub data: CardData,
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
    #[serde(default)]
    pub character_version: String,
    #[serde(default)]
    pub extensions: serde_json::Value,
    pub character_book: Option<CharacterBook>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CharacterBook {
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub entries: Vec<BookEntry>,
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
}

pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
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
        })
    }

    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self, Box<dyn std::error::Error>> {
        let path = path.as_ref();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();

        if ext == "json" {
            let content = std::fs::read_to_string(path)?;
            Self::from_json_str(&content)
        } else if ext == "png" {
            Self::from_png(path)
        } else {
            Err("Unsupported file format. Expected .json or .png".into())
        }
    }

    pub fn from_png<P: AsRef<Path>>(path: P) -> Result<Self, Box<dyn std::error::Error>> {
        let mut file = File::open(path)?;
        let mut signature = [0u8; 8];
        file.read_exact(&mut signature)?;
        if signature != [137, 80, 78, 71, 13, 10, 26, 10] {
            return Err("Not a valid PNG file".into());
        }

        let mut ccv3_data: Option<String> = None;
        let mut chara_data: Option<String> = None;

        loop {
            let mut length_buf = [0u8; 4];
            if file.read_exact(&mut length_buf).is_err() {
                break;
            }
            let length = u32::from_be_bytes(length_buf) as usize;

            let mut type_buf = [0u8; 4];
            file.read_exact(&mut type_buf)?;
            let chunk_type = String::from_utf8_lossy(&type_buf).to_string();

            let mut chunk_data = vec![0u8; length];
            file.read_exact(&mut chunk_data)?;

            let mut crc_buf = [0u8; 4];
            file.read_exact(&mut crc_buf)?;

            if chunk_type == "tEXt" || chunk_type == "iTXt" {
                // Log found text chunks to help debug metadata placement
                tracing::info!(
                    "🔍 Found PNG text chunk [{}] of length {} bytes",
                    chunk_type,
                    length
                );

                // tEXt format: keyword \0 text
                // iTXt format: keyword \0 compression_flag compression_method language_tag \0 translated_keyword \0 text
                if chunk_type == "tEXt" {
                    if let Some(pos) = chunk_data.iter().position(|&b| b == 0) {
                        let keyword = String::from_utf8_lossy(&chunk_data[..pos])
                            .trim()
                            .to_lowercase();
                        let text = String::from_utf8_lossy(&chunk_data[pos + 1..]).to_string();
                        tracing::info!("   -> tEXt keyword: '{}'", keyword);
                        if keyword == "ccv3" {
                            ccv3_data = Some(text);
                        } else if keyword == "chara" {
                            chara_data = Some(text);
                        }
                    }
                } else if chunk_type == "iTXt" {
                    // Find first null terminator for keyword
                    if let Some(pos1) = chunk_data.iter().position(|&b| b == 0) {
                        let keyword = String::from_utf8_lossy(&chunk_data[..pos1])
                            .trim()
                            .to_lowercase();
                        tracing::info!("   -> iTXt keyword: '{}'", keyword);

                        // After the keyword terminator come compression flag,
                        // compression method, language tag, and translated
                        // keyword; each of the last two is NUL-terminated.
                        let remainder = &chunk_data[pos1 + 1..];
                        if remainder.len() >= 4 {
                            let language_end = remainder[2..]
                                .iter()
                                .position(|&byte| byte == 0)
                                .map(|offset| offset + 2);
                            let text_start = language_end.and_then(|language_end| {
                                remainder[language_end + 1..]
                                    .iter()
                                    .position(|&byte| byte == 0)
                                    .map(|offset| language_end + 1 + offset + 1)
                            });
                            if let Some(text_start) = text_start {
                                if text_start < remainder.len() {
                                    let text = String::from_utf8_lossy(&remainder[text_start..])
                                        .to_string();
                                    if keyword == "ccv3" {
                                        ccv3_data = Some(text);
                                    } else if keyword == "chara" {
                                        chara_data = Some(text);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if chunk_type == "IEND" {
                break;
            }
        }

        let raw_b64 = ccv3_data
            .or(chara_data)
            .ok_or("No character metadata ('ccv3' or 'chara') found in PNG image.")?;

        // Clean up any extraneous whitespace or newlines in base64 string
        let cleaned_b64: String = raw_b64.chars().filter(|c| !c.is_whitespace()).collect();

        let decoded_bytes = general_purpose::STANDARD.decode(&cleaned_b64)?;
        let json_str = String::from_utf8(decoded_bytes)?;
        Self::from_json_str(&json_str)
    }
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
}

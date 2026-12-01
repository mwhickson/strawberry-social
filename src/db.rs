use rusqlite::{params, Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ChatSession {
    pub id: i64,
    pub character_name: String,
    pub character_hash: Option<String>,
    pub character_card_json: Option<String>,
    pub title: String,
    pub created_at: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ChatMessage {
    pub id: Option<i64>,
    pub session_id: i64,
    pub role: String, // "user", "assistant", "system"
    pub content: String,
    pub timestamp: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UserProfile {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CharacterSpeechSettings {
    pub voice_uri: String,
    pub rate: f64,
    pub pitch: f64,
}

pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn init<P: AsRef<Path>>(path: P) -> Result<Self> {
        let conn = Connection::open(path)?;

        conn.execute(
            "CREATE TABLE IF NOT EXISTS sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                character_name TEXT NOT NULL,
                character_card_json TEXT,
                title TEXT NOT NULL,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP
            )",
            [],
        )?;

        conn.execute(
            "CREATE TABLE IF NOT EXISTS user_profiles (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                instructions TEXT NOT NULL DEFAULT ''
            )",
            [],
        )?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS app_preferences (
                key TEXT PRIMARY KEY NOT NULL,
                value TEXT NOT NULL
            )",
            [],
        )?;

        conn.execute(
            "CREATE TABLE IF NOT EXISTS character_speech_settings (
                character_hash TEXT PRIMARY KEY NOT NULL,
                voice_uri TEXT NOT NULL DEFAULT '',
                rate REAL NOT NULL DEFAULT 1.0,
                pitch REAL NOT NULL DEFAULT 1.0
            )",
            [],
        )?;

        // Ensure legacy DBs get the column added if initialized prior to this change
        let _ = conn.execute(
            "ALTER TABLE sessions ADD COLUMN character_card_json TEXT",
            [],
        );
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN character_hash TEXT", []);

        conn.execute(
            "CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id INTEGER NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                timestamp DATETIME DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
            )",
            [],
        )?;

        Ok(Self { conn })
    }

    pub fn create_session(
        &mut self,
        character_name: &str,
        character_hash: Option<&str>,
        character_card_json: Option<&str>,
        title: &str,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO sessions (character_name, character_hash, character_card_json, title) VALUES (?1, ?2, ?3, ?4)",
            params![character_name, character_hash, character_card_json, title],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn get_sessions(&self) -> Result<Vec<ChatSession>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, character_name, character_hash, character_card_json, title, created_at FROM sessions ORDER BY id DESC"
        )?;
        let session_iter = stmt.query_map([], |row| {
            Ok(ChatSession {
                id: row.get(0)?,
                character_name: row.get(1)?,
                character_hash: row.get(2)?,
                character_card_json: row.get(3)?,
                title: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;

        let mut sessions = Vec::new();
        for session in session_iter {
            sessions.push(session?);
        }
        Ok(sessions)
    }

    pub fn delete_session(&mut self, session_id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )?;
        self.conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        Ok(())
    }

    pub fn add_message(&mut self, session_id: i64, role: &str, content: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO messages (session_id, role, content) VALUES (?1, ?2, ?3)",
            params![session_id, role, content],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn get_messages(&self, session_id: i64) -> Result<Vec<ChatMessage>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, role, content, timestamp FROM messages WHERE session_id = ?1 ORDER BY id ASC"
        )?;
        let msg_iter = stmt.query_map(params![session_id], |row| {
            Ok(ChatMessage {
                id: Some(row.get(0)?),
                session_id: row.get(1)?,
                role: row.get(2)?,
                content: row.get(3)?,
                timestamp: row.get(4)?,
            })
        })?;

        let mut messages = Vec::new();
        for msg in msg_iter {
            messages.push(msg?);
        }
        Ok(messages)
    }

    pub fn get_profiles(&self) -> Result<Vec<UserProfile>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, description, instructions FROM user_profiles ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(UserProfile {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                instructions: row.get(3)?,
            })
        })?;
        rows.collect()
    }

    pub fn save_profile(&self, profile: &UserProfile) -> Result<()> {
        self.conn.execute(
            "INSERT INTO user_profiles (id, name, description, instructions) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, description = excluded.description, instructions = excluded.instructions",
            params![profile.id, profile.name, profile.description, profile.instructions],
        )?;
        Ok(())
    }

    pub fn delete_profile(&self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM user_profiles WHERE id = ?1", params![id])?;
        self.conn.execute(
            "DELETE FROM app_preferences WHERE key = 'active_profile_id' AND value = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn get_preference(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM app_preferences WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_preference(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO app_preferences (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_character_speech_settings(
        &self,
        character_hash: &str,
    ) -> Result<Option<CharacterSpeechSettings>> {
        self.conn
            .query_row(
                "SELECT voice_uri, rate, pitch FROM character_speech_settings WHERE character_hash = ?1",
                params![character_hash],
                |row| Ok(CharacterSpeechSettings { voice_uri: row.get(0)?, rate: row.get(1)?, pitch: row.get(2)? }),
            )
            .optional()
    }

    pub fn save_character_speech_settings(
        &self,
        character_hash: &str,
        settings: &CharacterSpeechSettings,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO character_speech_settings (character_hash, voice_uri, rate, pitch) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(character_hash) DO UPDATE SET voice_uri = excluded.voice_uri, rate = excluded.rate, pitch = excluded.pitch",
            params![character_hash, settings.voice_uri, settings.rate, settings.pitch],
        )?;
        Ok(())
    }

    pub fn delete_character_speech_settings(&self, character_hash: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM character_speech_settings WHERE character_hash = ?1",
            params![character_hash],
        )?;
        Ok(())
    }

    /// Keeps a character's speech settings when editing changes the content
    /// hash that identifies the card on disk.
    pub fn migrate_character_speech_settings(&self, from_hash: &str, to_hash: &str) -> Result<()> {
        if from_hash == to_hash {
            return Ok(());
        }
        self.conn.execute(
            "UPDATE OR REPLACE character_speech_settings SET character_hash = ?2 WHERE character_hash = ?1",
            params![from_hash, to_hash],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_database_sessions_and_messages() {
        let mut db = Database::init(":memory:").expect("Failed to initialize in-memory DB");

        let session_id = db
            .create_session(
                "Test Character",
                None,
                Some(r#"{"name":"Test Character"}"#),
                "First Chat Session",
            )
            .expect("Failed to create session");
        assert!(session_id > 0);

        let sessions = db.get_sessions().expect("Failed to retrieve sessions");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].character_name, "Test Character");
        assert_eq!(
            sessions[0].character_card_json,
            Some(r#"{"name":"Test Character"}"#.to_string())
        );
        assert_eq!(sessions[0].title, "First Chat Session");

        let msg_id1 = db
            .add_message(session_id, "user", "Hello there!")
            .expect("Failed to add user message");
        let msg_id2 = db
            .add_message(session_id, "assistant", "Greetings!")
            .expect("Failed to add assistant message");

        assert!(msg_id1 > 0);
        assert!(msg_id2 > 0);
        assert!(msg_id2 > msg_id1);

        let messages = db
            .get_messages(session_id)
            .expect("Failed to retrieve messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[0].content, "Hello there!");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].content, "Greetings!");

        db.delete_session(session_id).expect("delete session");
        assert!(db.get_sessions().expect("sessions").is_empty());
        assert!(db
            .get_messages(session_id)
            .expect("messages after deletion")
            .is_empty());
    }

    #[test]
    fn test_profiles_and_preferences() {
        let db = Database::init(":memory:").expect("init db");
        let alice = UserProfile {
            id: "alice".into(),
            name: "Alice".into(),
            description: "Curious".into(),
            instructions: "Ask questions".into(),
        };
        let bob = UserProfile {
            id: "bob".into(),
            name: "bob".into(),
            description: "Quiet".into(),
            instructions: "Listen".into(),
        };

        db.save_profile(&bob).expect("save bob");
        db.save_profile(&alice).expect("save alice");
        let profiles = db.get_profiles().expect("profiles");
        assert_eq!(
            profiles.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["alice", "bob"]
        );

        let updated = UserProfile {
            description: "Very curious".into(),
            ..alice.clone()
        };
        db.save_profile(&updated).expect("upsert alice");
        let profiles = db.get_profiles().expect("profiles");
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].description, "Very curious");

        assert_eq!(db.get_preference("theme").expect("preference"), None);
        db.set_preference("theme", "light").expect("set theme");
        db.set_preference("theme", "dark").expect("update theme");
        assert_eq!(
            db.get_preference("theme").expect("theme"),
            Some("dark".into())
        );

        db.set_preference("active_profile_id", "alice")
            .expect("active");
        db.delete_profile("alice").expect("delete alice");
        assert_eq!(
            db.get_preference("active_profile_id").expect("preference"),
            None
        );
        assert_eq!(db.get_profiles().expect("profiles").len(), 1);
    }

    #[test]
    fn test_character_speech_settings_round_trip() {
        let db = Database::init(":memory:").expect("init db");
        assert!(db
            .get_character_speech_settings("hash")
            .expect("settings")
            .is_none());

        let settings = CharacterSpeechSettings {
            voice_uri: "voice://test".into(),
            rate: 1.25,
            pitch: 0.8,
        };
        db.save_character_speech_settings("hash", &settings)
            .expect("save settings");
        let saved = db
            .get_character_speech_settings("hash")
            .expect("settings")
            .expect("saved settings");
        assert_eq!(saved.voice_uri, "voice://test");
        assert_eq!(saved.rate, 1.25);
        assert_eq!(saved.pitch, 0.8);

        let replacement = CharacterSpeechSettings {
            voice_uri: "voice://other".into(),
            rate: 0.5,
            pitch: 1.5,
        };
        db.save_character_speech_settings("hash", &replacement)
            .expect("replace settings");
        let saved = db
            .get_character_speech_settings("hash")
            .expect("settings")
            .expect("replaced settings");
        assert_eq!(saved.voice_uri, "voice://other");
        assert_eq!(saved.rate, 0.5);
        assert_eq!(saved.pitch, 1.5);

        db.delete_character_speech_settings("hash")
            .expect("delete settings");
        assert!(db
            .get_character_speech_settings("hash")
            .expect("settings")
            .is_none());
    }

    #[test]
    fn test_legacy_sessions_schema_is_migrated() {
        let file = tempfile::NamedTempFile::new().expect("temp database");
        let connection = Connection::open(file.path()).expect("open legacy db");
        connection
            .execute(
                "CREATE TABLE sessions (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    character_name TEXT NOT NULL,
                    title TEXT NOT NULL,
                    created_at DATETIME DEFAULT CURRENT_TIMESTAMP
                )",
                [],
            )
            .expect("create legacy sessions table");
        drop(connection);

        let mut db = Database::init(file.path()).expect("migrate db");
        let session_id = db
            .create_session("Legacy", Some("hash-123"), Some("{}"), "Migrated chat")
            .expect("create session after migration");
        let sessions = db.get_sessions().expect("sessions");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, session_id);
        assert_eq!(sessions[0].character_hash.as_deref(), Some("hash-123"));
        assert_eq!(sessions[0].character_card_json.as_deref(), Some("{}"));
    }
}

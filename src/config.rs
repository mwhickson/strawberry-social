use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub llm: LlmConfig,
    pub ui: UiConfig,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub open_browser_on_start: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct LlmConfig {
    pub api_base_url: String,
    pub api_key: String,
    pub default_model: String,
    pub context_window: usize,
    pub temperature: f32,
    pub top_p: f32,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct GenerationSettings {
    pub context_window: usize,
    pub temperature: f32,
    pub top_p: f32,
    pub max_tokens: usize,
}

fn default_max_tokens() -> usize {
    2048
}

impl From<&LlmConfig> for GenerationSettings {
    fn from(config: &LlmConfig) -> Self {
        Self {
            context_window: config.context_window,
            temperature: config.temperature,
            top_p: config.top_p,
            max_tokens: config.max_tokens,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UiConfig {
    pub theme: String,
    pub stream_responses: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig {
                host: "127.0.0.1".to_string(),
                port: 8080,
                open_browser_on_start: true,
            },
            llm: LlmConfig {
                api_base_url: "http://127.0.0.1:5001/v1".to_string(),
                api_key: "not-needed".to_string(),
                default_model: "local-model".to_string(),
                context_window: 4096,
                temperature: 0.7,
                top_p: 0.9,
                max_tokens: default_max_tokens(),
            },
            ui: UiConfig {
                theme: "dark".to_string(),
                stream_responses: false, // set a friendlier default
            },
        }
    }
}

impl AppConfig {
    pub fn load_or_create<P: AsRef<Path>>(path: P) -> Result<Self, Box<dyn std::error::Error>> {
        let path = path.as_ref();
        if path.exists() {
            let content = fs::read_to_string(path)?;
            let config: AppConfig = serde_yaml::from_str(&content)?;
            Ok(config)
        } else {
            let default_config = AppConfig::default();
            let yaml_str = serde_yaml::to_string(&default_config)?;
            fs::write(path, yaml_str)?;
            Ok(default_config)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_local_and_usable() {
        let config = AppConfig::default();
        assert_eq!(config.server.host, "127.0.0.1");
        assert_eq!(config.server.port, 8080);
        assert!(config.server.open_browser_on_start);
        assert_eq!(config.llm.api_base_url, "http://127.0.0.1:5001/v1");
        assert_eq!(config.llm.context_window, 4096);
        assert_eq!(config.llm.max_tokens, 2048);
        assert_eq!(config.ui.theme, "dark");
        assert!(!config.ui.stream_responses);
    }

    #[test]
    fn generation_settings_come_from_llm_config() {
        let mut llm = AppConfig::default().llm;
        llm.context_window = 8192;
        llm.temperature = 0.25;
        llm.top_p = 0.8;
        llm.max_tokens = 1024;

        let generation: GenerationSettings = (&llm).into();
        assert_eq!(generation.context_window, 8192);
        assert_eq!(generation.temperature, 0.25);
        assert_eq!(generation.top_p, 0.8);
        assert_eq!(generation.max_tokens, 1024);
    }

    #[test]
    fn load_or_create_writes_parseable_defaults() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.yaml");
        assert!(!path.exists());

        let created = AppConfig::load_or_create(&path).expect("create config");
        assert!(path.exists());
        let written = fs::read_to_string(&path).expect("read config");
        let reparsed: AppConfig = serde_yaml::from_str(&written).expect("parse written config");
        assert_eq!(created.server.port, reparsed.server.port);
        assert_eq!(created.llm.api_base_url, reparsed.llm.api_base_url);
        assert_eq!(created.ui.theme, reparsed.ui.theme);
    }

    #[test]
    fn load_or_create_reads_existing_values_and_defaults_max_tokens() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.yaml");
        fs::write(
            &path,
            r#"server:
  host: 0.0.0.0
  port: 9000
  open_browser_on_start: false
llm:
  api_base_url: http://example.test/v1
  api_key: secret
  default_model: test-model
  context_window: 8192
  temperature: 0.2
  top_p: 0.5
ui:
  theme: light
  stream_responses: true
"#,
        )
        .expect("write config");

        let config = AppConfig::load_or_create(&path).expect("load config");
        assert_eq!(config.server.host, "0.0.0.0");
        assert_eq!(config.server.port, 9000);
        assert!(!config.server.open_browser_on_start);
        assert_eq!(config.llm.api_base_url, "http://example.test/v1");
        assert_eq!(config.llm.api_key, "secret");
        assert_eq!(config.llm.default_model, "test-model");
        assert_eq!(config.llm.context_window, 8192);
        assert_eq!(config.llm.max_tokens, 2048);
        assert_eq!(config.ui.theme, "light");
        assert!(config.ui.stream_responses);
    }

    #[test]
    fn load_or_create_rejects_malformed_yaml() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.yaml");
        fs::write(&path, "server: [not valid").expect("write bad config");
        assert!(AppConfig::load_or_create(&path).is_err());
    }
}

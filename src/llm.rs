use reqwest::Client;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ChatMessagePayload {
    pub role: String,
    pub content: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessagePayload>,
    pub temperature: f32,
    pub top_p: f32,
    pub max_tokens: usize,
    pub stream: bool,
}

pub struct LlmClient {
    client: Client,
    base_url: String,
    api_key: String,
}

impl LlmClient {
    pub fn new(base_url: String, api_key: String) -> Self {
        Self {
            client: Client::new(),
            base_url,
            api_key,
        }
    }

    pub async fn send_chat_completion(
        &self,
        request: &ChatCompletionRequest,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));

        let mut req_builder = self.client.post(&url).json(request);
        if !self.api_key.is_empty() && self.api_key != "not-needed" {
            req_builder = req_builder.header("Authorization", format!("Bearer {}", self.api_key));
        }

        req_builder.send().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{request_body, spawn_llm_stub};
    use serde_json::json;

    fn request() -> ChatCompletionRequest {
        ChatCompletionRequest {
            model: "local-model".into(),
            messages: vec![
                ChatMessagePayload {
                    role: "system".into(),
                    content: "Stay in character".into(),
                },
                ChatMessagePayload {
                    role: "user".into(),
                    content: "Hello".into(),
                },
            ],
            temperature: 0.6,
            top_p: 0.9,
            max_tokens: 128,
            stream: false,
        }
    }

    #[tokio::test]
    async fn posts_completion_to_configured_base_url() {
        let (base_url, server) = spawn_llm_stub(
            r#"{"choices":[{"message":{"role":"assistant","content":"Hi there"}}]}"#,
        )
        .await;
        let client = LlmClient::new(base_url, "not-needed".into());

        let response = client
            .send_chat_completion(&request())
            .await
            .expect("send completion")
            .json::<serde_json::Value>()
            .await
            .expect("parse response");
        assert_eq!(response["choices"][0]["message"]["content"], "Hi there");

        let raw_request = server.await.expect("stub task");
        assert!(raw_request.starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(!raw_request.to_ascii_lowercase().contains("authorization:"));

        let body = request_body(&raw_request);
        assert_eq!(body["model"], "local-model");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "Hello");
        assert_eq!(body["temperature"], json!(0.6));
        assert_eq!(body["top_p"], json!(0.9));
        assert_eq!(body["max_tokens"], 128);
        assert_eq!(body["stream"], false);
    }

    #[tokio::test]
    async fn sends_bearer_token_when_api_key_is_configured() {
        let (base_url, server) =
            spawn_llm_stub(r#"{"choices":[{"message":{"role":"assistant","content":"OK"}}]}"#)
                .await;
        let client = LlmClient::new(base_url, "secret-key".into());

        client
            .send_chat_completion(&request())
            .await
            .expect("send completion");

        let raw_request = server.await.expect("stub task");
        assert!(raw_request
            .to_ascii_lowercase()
            .contains("authorization: bearer secret-key"));
    }
}

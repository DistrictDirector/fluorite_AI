//! Minimal blocking OpenAI chat-completions client.
//!
//! Cargo.toml dependencies:
//!
//!   [dependencies]
//!   ureq       = { version = "3", features = ["json"] }
//!   serde_json = "1"
//!
//! The `json` feature is required for `send_json` and `read_json`.

use serde_json::{json, Value};

const API_URL: &str = "https://api.openai.com/v1/chat/completions";

/// A single turn in the conversation sent to the API.
#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub role:    String,
    pub content: String,
}

pub struct OpenAiClient {
    api_key: String,
    model:   String,
}

impl OpenAiClient {
    pub fn with_key(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            model:   "gpt-4o-mini".into(),
        }
    }

    pub fn from_env() -> Result<Self, String> {
        let key = std::env::var("OPENAI_API_KEY")
            .map_err(|_| "OPENAI_API_KEY environment variable not set".to_string())?;
        Ok(Self::with_key(key))
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// Send `messages` to the completions endpoint. Blocks until done.
    /// Call this only from a background thread.
    pub fn complete(&self, messages: Vec<ChatMessage>) -> Result<String, String> {
        let body = json!({
            "model": self.model,
            "messages": messages.iter().map(|m| json!({
                "role":    m.role,
                "content": m.content,
            })).collect::<Vec<_>>(),
        });

        let mut response = ureq::post(API_URL)
            .header("Authorization", &format!("Bearer {}", self.api_key))
            .send_json(&body)
            .map_err(|e| format!("HTTP error: {}", e))?;

        let json: Value = response
            .body_mut()
            .read_json()
            .map_err(|e| format!("JSON parse error: {}", e))?;

        json["choices"][0]["message"]["content"]
            .as_str()
            .map(|s| s.trim().to_string())
            .ok_or_else(|| {
                let api_err = json["error"]["message"]
                    .as_str()
                    .unwrap_or("unexpected response shape");
                format!("API error: {}", api_err)
            })
    }
}
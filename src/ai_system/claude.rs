//! Claude (Anthropic) client — used for new-file generation and as the
//! escalation target when GPT can't complete an edit.

use serde_json::{json, Value};

const API_URL: &str = "https://api.anthropic.com/v1/messages";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_MODEL: &str = "claude-sonnet-4-5";
const MAX_TOKENS: u32 = 8192;

#[derive(Clone, Debug)]
pub struct ClaudeMessage {
    pub role:    String, // "user" or "assistant"
    pub content: String,
}

pub struct ClaudeClient {
    api_key: String,
    model:   String,
}

impl ClaudeClient {
    pub fn with_key(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            model:   DEFAULT_MODEL.into(),
        }
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    pub fn complete(
        &self,
        system: &str,
        messages: Vec<ClaudeMessage>,
    ) -> Result<String, String> {
        let body = json!({
            "model": self.model,
            "max_tokens": MAX_TOKENS,
            "system": system,
            "messages": messages.iter().map(|m| json!({
                "role":    m.role,
                "content": m.content,
            })).collect::<Vec<_>>(),
        });

        let mut response = ureq::post(API_URL)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("content-type", "application/json")
            .send_json(&body)
            .map_err(|e| format!("Claude HTTP error: {}", e))?;

        let json: Value = response
            .body_mut()
            .read_json()
            .map_err(|e| format!("Claude JSON parse error: {}", e))?;

        json["content"][0]["text"]
            .as_str()
            .map(|s| s.trim().to_string())
            .ok_or_else(|| {
                let api_err = json["error"]["message"]
                    .as_str()
                    .unwrap_or("unexpected response shape");
                format!("Claude API error: {}", api_err)
            })
    }
}

/// Pull the first fenced code block out of a Claude reply.
/// Returns the raw text if no fence is found.
pub fn extract_code(reply: &str) -> &str {
    if let Some(start) = reply.find("```") {
        let after_fence = &reply[start + 3..];
        let code_start = after_fence.find('\n').map(|i| i + 1).unwrap_or(0);
        let code = &after_fence[code_start..];
        if let Some(end) = code.find("```") {
            return code[..end].trim();
        }
    }
    reply.trim()
}
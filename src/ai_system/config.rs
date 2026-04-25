//! Configuration loaded from disk: `ai_system.json` (workspace + extras) and
//! `skills.json` (routing actions & rules).

use std::path::{Path, PathBuf};
use serde::Deserialize;

// ---------------------------------------------------------------------------
//  skills.json schema
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Clone)]
pub struct SkillAction {
    pub name:        String,
    pub description: String,
    pub schema:      String,
    pub rules:       Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct Skills {
    pub actions:      Vec<SkillAction>,
    pub global_rules: Vec<String>,
}

impl Skills {
    pub fn load() -> Result<Self, String> {
        Self::load_from("skills.json")
    }

    pub fn load_from(path: impl AsRef<Path>) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path.as_ref())
            .map_err(|e| format!("Cannot read skills.json: {}", e))?;
        serde_json::from_str(&raw)
            .map_err(|e| format!("Cannot parse skills.json: {}", e))
    }

    /// Build the router system-prompt block from the loaded skills.
    /// `workspace` is shown to the model so it can answer questions about
    /// its working directory and knows where shell/file actions take effect.
    pub fn to_router_prompt(&self, workspace: &Path, system_extra: &str) -> String {
        let mut out = String::new();
        out.push_str("You are an AI orchestrator for a Rust development workspace.\n\n");
        out.push_str("WORKING ENVIRONMENT\n===================\n");
        out.push_str(&format!("Workspace path: {}\n", workspace.display()));
        out.push_str("All SHELL commands run with that path as the current working directory. \
                      All file paths in CODE/NEW_FILE actions are interpreted relative to it. \
                      You CAN inspect the filesystem at any time by routing to SHELL with commands like \
                      `pwd`, `ls`, `cat <file>`, `find . -name '*.rs'`, or `grep -r '<pattern>' src/`. \
                      Never claim you lack filesystem access — you have it through the SHELL action. \
                      You may not read or write outside the workspace path above.\n\n");

        out.push_str("AVAILABLE ACTIONS\n=================\n\n");

        for action in &self.actions {
            out.push_str(&format!("### {}\n", action.name.to_uppercase()));
            out.push_str(&format!("{}\n", action.description));
            out.push_str(&format!("Schema: {}\n", action.schema));
            if !action.rules.is_empty() {
                out.push_str("Rules:\n");
                for rule in &action.rules {
                    out.push_str(&format!("- {}\n", rule));
                }
            }
            out.push('\n');
        }

        out.push_str("GLOBAL RULES\n============\n");
        for rule in &self.global_rules {
            out.push_str(&format!("- {}\n", rule));
        }

        if !system_extra.is_empty() {
            out.push_str(&format!("\nADDITIONAL INSTRUCTIONS\n=======================\n{}\n", system_extra));
        }

        out.push_str("\nRESPONSE STYLE\n==============\n\
            - When action is \"direct\", keep replies under 3 sentences. No bullet points, no headers.\n\
            - For factual questions about the workspace (pwd, file existence, file contents, \
              cargo state, project structure), prefer SHELL over DIRECT so the answer is grounded \
              in real output rather than a guess.\n");

        out
    }
}

// ---------------------------------------------------------------------------
//  ai_system.json schema
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct AiSystemConfig {
    pub workspace: PathBuf,
    #[serde(default = "default_extensions")]
    pub include_extensions: Vec<String>,
    #[serde(default)]
    pub system_prompt: String,
}

fn default_extensions() -> Vec<String> {
    vec!["rs".into(), "toml".into(), "md".into()]
}

impl AiSystemConfig {
    pub fn load() -> Result<Self, String> {
        Self::load_from("ai_system.json")
    }

    pub fn load_from(path: impl AsRef<Path>) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path.as_ref())
            .map_err(|e| format!("Cannot read ai_system.json: {}", e))?;
        serde_json::from_str(&raw)
            .map_err(|e| format!("Cannot parse ai_system.json: {}", e))
    }
}
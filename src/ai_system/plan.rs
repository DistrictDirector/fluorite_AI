//! Multi-step plans returned by the router. The orchestrator (in mod.rs)
//! executes these one step at a time with cargo-check verification between
//! file-touching steps.

use serde_json::Value;

#[derive(Debug, Clone)]
pub enum PlanStep {
    Shell    { description: String, commands: Vec<String> },
    Code     { description: String, task: String, files: Vec<String> },
    NewFile  { description: String, path: String, task: String, context_files: Vec<String> },
    Analyzer { description: String },
}

impl PlanStep {
    pub fn label(&self) -> &str {
        match self {
            PlanStep::Shell    { description, .. } => description,
            PlanStep::Code     { description, .. } => description,
            PlanStep::NewFile  { description, .. } => description,
            PlanStep::Analyzer { description }     => description,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            PlanStep::Shell    { .. } => "shell",
            PlanStep::Code     { .. } => "code",
            PlanStep::NewFile  { .. } => "new_file",
            PlanStep::Analyzer { .. } => "analyzer",
        }
    }
}

pub fn parse_plan_steps(arr: &Value) -> Vec<PlanStep> {
    let Some(items) = arr.as_array() else { return Vec::new(); };
    let mut out = Vec::new();
    for item in items {
        let kind = item["kind"].as_str().unwrap_or("");
        let desc = item["description"].as_str().unwrap_or("(step)").to_string();
        let p    = &item["params"];
        match kind {
            "shell" => {
                let commands = p["commands"].as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                out.push(PlanStep::Shell { description: desc, commands });
            }
            "code" => {
                let task  = p["task"].as_str().unwrap_or("").to_string();
                let files = p["files"].as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                out.push(PlanStep::Code { description: desc, task, files });
            }
            "new_file" => {
                let path = p["path"].as_str().unwrap_or("").to_string();
                let task = p["task"].as_str().unwrap_or("").to_string();
                let context_files = p["context_files"].as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                out.push(PlanStep::NewFile { description: desc, path, task, context_files });
            }
            "analyzer" => out.push(PlanStep::Analyzer { description: desc }),
            other => println!("[ai_system] Unknown plan step kind: {}", other),
        }
    }
    out
}
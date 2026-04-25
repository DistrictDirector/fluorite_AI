//! The router. Asks GPT to pick an action and parses the JSON reply.

use std::path::Path;
use serde_json::{json, Value};

use crate::ai_system::config::Skills;
use crate::ai_system::context;
use crate::ai_system::openai::{ChatMessage, OpenAiClient};
use crate::ai_system::plan::{PlanStep, parse_plan_steps};

#[derive(Debug)]
pub enum Routing {
    DirectAnswer(String),
    NeedsAnalyzer,
    NeedsShell    { commands: Vec<String> },
    NeedsGptCode  { coding_task: String, relevant_files: Vec<String> },
    NeedsNewFile  { path: String, task: String, context_files: Vec<String> },
    NeedsPlan     { summary: String, steps: Vec<PlanStep> },
    Stuck         { explanation: String, proposed_task: String, relevant_files: Vec<String> },
}

pub fn route(
    gpt:         &OpenAiClient,
    history:     &[ChatMessage],
    skills:      &Skills,
    workspace:   &Path,
    system_extra: &str,
) -> Result<Routing, String> {
    let mut system_prompt = skills.to_router_prompt(workspace, system_extra);

    // Load cached workspace context (file tree, modules, deps) and append.
    if let Ok(ctx) = context::load_context(workspace) {
        if !ctx.is_empty() {
            system_prompt.push_str("\n\n");
            system_prompt.push_str(&ctx);
        }
    }

    let mut msgs = vec![ChatMessage { role: "system".into(), content: system_prompt }];
    msgs.extend_from_slice(history);

    println!("[ai_system] Routing...");
    let response_text = gpt.complete(msgs)?;
    println!("[ai_system] Route response: {}", response_text.trim());

    let v: Value = serde_json::from_str(response_text.trim())
        .unwrap_or_else(|_| json!({"action":"direct","reply": response_text}));

    let action = v["action"].as_str().unwrap_or("direct");
    println!("[ai_system] Action: {}", action);

    match action {
        "analyzer" => Ok(Routing::NeedsAnalyzer),

        "shell" => Ok(Routing::NeedsShell {
            commands: v["commands"].as_array()
                .map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect())
                .unwrap_or_default(),
        }),

        "code" | "write_file" => Ok(Routing::NeedsGptCode {
            coding_task: v["task"].as_str().unwrap_or("").to_string(),
            relevant_files: v["files"].as_array()
                .map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect())
                .unwrap_or_default(),
        }),

        "new_file" => Ok(Routing::NeedsNewFile {
            path: v["path"].as_str().unwrap_or("").to_string(),
            task: v["task"].as_str().unwrap_or("").to_string(),
            context_files: v["context_files"].as_array()
                .map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect())
                .unwrap_or_default(),
        }),

        "plan" => {
            let summary = v["summary"].as_str().unwrap_or("Multi-step plan").to_string();
            let steps   = parse_plan_steps(&v["steps"]);
            Ok(Routing::NeedsPlan { summary, steps })
        }

        "stuck" => Ok(Routing::Stuck {
            explanation:    v["explanation"].as_str().unwrap_or("").to_string(),
            proposed_task:  v["task"].as_str().unwrap_or("").to_string(),
            relevant_files: v["files"].as_array()
                .map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect())
                .unwrap_or_default(),
        }),

        _ => Ok(Routing::DirectAnswer(
            v["reply"].as_str().unwrap_or(&response_text).to_string(),
        )),
    }
}
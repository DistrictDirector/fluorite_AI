//! `cargo check` wrapper. Filters diagnostics to those inside the workspace
//! so warnings from sibling crates in a parent workspace don't leak into
//! prompts or auto-fix loops.

use std::path::Path;
use std::process::Command;
use serde_json::Value;

pub fn run_rust_analyzer(workspace: &Path) -> String {
    println!("[ai_system] Running cargo check...");
    let output = match Command::new("cargo")
        .args(["check", "--message-format=json", "--quiet"])
        .current_dir(workspace)
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            let msg = format!("[rust-analyzer] cargo not found: {}", e);
            println!("[ai_system] {}", msg);
            return msg;
        }
    };

    // Resolve the workspace once so we can decide which file paths belong to
    // the user's project. cargo check at the workspace root will surface
    // diagnostics from sibling crates if a parent Cargo.toml virtually
    // includes them — we drop those here so they never reach GPT.
    let workspace_canon = workspace.canonicalize().ok();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut diagnostics: Vec<String> = Vec::new();
    let mut dropped_outside: usize = 0;

    for line in stdout.lines() {
        let Ok(msg): Result<Value, _> = serde_json::from_str(line) else { continue; };
        if msg["reason"] != "compiler-message" { continue; }
        let level   = msg["message"]["level"].as_str().unwrap_or("note");
        if !matches!(level, "error" | "warning") { continue; }
        let message = msg["message"]["message"].as_str().unwrap_or("");
        let spans   = &msg["message"]["spans"];
        let raw_file = spans[0]["file_name"].as_str().unwrap_or("");
        let line_no  = spans[0]["line_start"].as_u64().unwrap_or(0);

        if let Some(ws_canon) = &workspace_canon {
            if !raw_file.is_empty() {
                let p = Path::new(raw_file);
                let resolved = if p.is_absolute() {
                    p.canonicalize().ok()
                } else {
                    workspace.join(p).canonicalize().ok()
                };
                let in_ws = resolved
                    .as_ref()
                    .map(|r| r.starts_with(ws_canon))
                    .unwrap_or(false);
                if !in_ws {
                    dropped_outside += 1;
                    continue;
                }
            }
        }

        let display_file = if let (Some(ws_canon), Ok(abs)) = (&workspace_canon, Path::new(raw_file).canonicalize()) {
            abs.strip_prefix(ws_canon).map(|p| p.display().to_string()).unwrap_or_else(|_| raw_file.to_string())
        } else {
            raw_file.to_string()
        };
        let location = if display_file.is_empty() {
            String::new()
        } else {
            format!("{}:{}", display_file, line_no)
        };
        diagnostics.push(format!("[{}] {} — {}", level, location, message));
    }

    if dropped_outside > 0 {
        println!("[ai_system] dropped {} diagnostic(s) from outside the workspace.", dropped_outside);
    }

    if diagnostics.is_empty() {
        println!("[ai_system] cargo check: clean.");
        "[rust-analyzer] No errors or warnings.".into()
    } else {
        println!("[ai_system] cargo check: {} diagnostic(s).", diagnostics.len());
        for d in &diagnostics { println!("[ai_system]   {}", d); }
        format!("[rust-analyzer] {} diagnostic(s):\n{}", diagnostics.len(), diagnostics.join("\n"))
    }
}

/// Returns (had_errors, summary). Warnings alone do NOT count as errors.
pub fn run_rust_analyzer_split(workspace: &Path) -> (bool, String) {
    let summary = run_rust_analyzer(workspace);
    let had_errors = summary.contains("[error]");
    (had_errors, summary)
}
//! Workspace context caching.
//!
//! On first use, scans the entire codebase and builds a structured summary
//! (file tree, dependencies, public types, key functions). Stores it as JSON
//! in `<workspace>/.ai_context/summary.json`. Subsequent runs load the cached
//! summary and inject it into the router's system prompt so the model can
//! answer questions like "how does this app work" with real data instead of
//! hallucinations.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};

const CONTEXT_DIR: &str = ".ai_context";
const SUMMARY_FILE: &str = "summary.json";

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkspaceContext {
    pub project_name:   String,
    pub dependencies:   Vec<String>,
    pub file_tree:      Vec<String>,
    pub modules:        Vec<ModuleSummary>,
    pub key_types:      Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ModuleSummary {
    pub name:        String,
    pub file_path:   String,
    pub doc_comment: String,
    pub pub_items:   Vec<String>,
}

/// Ensure context is cached. If `.ai_context/summary.json` doesn't exist,
/// scan the workspace and build it. Otherwise do nothing.
pub fn ensure_context_cached(workspace: &Path, extensions: &[String]) -> Result<(), String> {
    let context_dir = workspace.join(CONTEXT_DIR);
    let summary_path = context_dir.join(SUMMARY_FILE);

    if summary_path.exists() {
        println!("[ai_system] context cache exists: {}", summary_path.display());
        return Ok(());
    }

    println!("[ai_system] building workspace context cache...");
    let ctx = scan_workspace(workspace, extensions)?;

    std::fs::create_dir_all(&context_dir)
        .map_err(|e| format!("Cannot create {}: {}", context_dir.display(), e))?;

    let json = serde_json::to_string_pretty(&ctx)
        .map_err(|e| format!("Cannot serialize context: {}", e))?;

    std::fs::write(&summary_path, json)
        .map_err(|e| format!("Cannot write {}: {}", summary_path.display(), e))?;

    println!("[ai_system] cached workspace context ({} modules, {} files)",
             ctx.modules.len(), ctx.file_tree.len());
    Ok(())
}

/// Load cached context and format it as a markdown block suitable for
/// injection into the router's system prompt.
pub fn load_context(workspace: &Path) -> Result<String, String> {
    let summary_path = workspace.join(CONTEXT_DIR).join(SUMMARY_FILE);
    if !summary_path.exists() {
        return Ok(String::new());
    }

    let json = std::fs::read_to_string(&summary_path)
        .map_err(|e| format!("Cannot read {}: {}", summary_path.display(), e))?;

    let ctx: WorkspaceContext = serde_json::from_str(&json)
        .map_err(|e| format!("Cannot parse context JSON: {}", e))?;

    let mut out = String::new();
    out.push_str("# WORKSPACE CONTEXT\n\n");
    out.push_str(&format!("**Project:** {}\n\n", ctx.project_name));

    if !ctx.dependencies.is_empty() {
        out.push_str("**Dependencies:**\n");
        for dep in &ctx.dependencies {
            out.push_str(&format!("- {}\n", dep));
        }
        out.push('\n');
    }

    out.push_str("**File Tree:**\n```\n");
    for f in &ctx.file_tree {
        out.push_str(&format!("{}\n", f));
    }
    out.push_str("```\n\n");

    if !ctx.modules.is_empty() {
        out.push_str("**Modules:**\n");
        for m in &ctx.modules {
            out.push_str(&format!("\n### {}\n", m.name));
            out.push_str(&format!("File: `{}`\n", m.file_path));
            if !m.doc_comment.is_empty() {
                out.push_str(&format!("{}\n", m.doc_comment));
            }
            if !m.pub_items.is_empty() {
                out.push_str("Public items:\n");
                for item in &m.pub_items {
                    out.push_str(&format!("- `{}`\n", item));
                }
            }
        }
        out.push('\n');
    }

    if !ctx.key_types.is_empty() {
        out.push_str("**Key Types:**\n");
        for t in &ctx.key_types {
            out.push_str(&format!("- `{}`\n", t));
        }
        out.push('\n');
    }

    Ok(out)
}

// ---------------------------------------------------------------------------
//  Workspace scanner
// ---------------------------------------------------------------------------

fn scan_workspace(workspace: &Path, extensions: &[String]) -> Result<WorkspaceContext, String> {
    let project_name = workspace.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .to_string();

    let cargo_toml_path = workspace.join("Cargo.toml");
    let dependencies = if cargo_toml_path.exists() {
        parse_cargo_deps(&cargo_toml_path)
    } else {
        Vec::new()
    };

    let all_files = collect_files(workspace, extensions);
    let file_tree = build_tree_view(workspace, &all_files);

    let modules = all_files.iter()
        .filter_map(|p| parse_module_summary(workspace, p))
        .collect();

    let key_types = all_files.iter()
        .flat_map(|p| extract_pub_types(p))
        .collect();

    Ok(WorkspaceContext {
        project_name,
        dependencies,
        file_tree,
        modules,
        key_types,
    })
}

fn collect_files(workspace: &Path, extensions: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(workspace) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if matches!(name, "target" | ".git" | "node_modules" | ".ai_context") {
                    continue;
                }
                out.extend(collect_files_recursive(&path, extensions));
            } else if path.is_file() {
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if extensions.iter().any(|e| e == ext) {
                    out.push(path);
                }
            }
        }
    }
    out.sort();
    out
}

fn collect_files_recursive(dir: &Path, extensions: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if matches!(name, "target" | ".git" | "node_modules" | ".ai_context") {
                    continue;
                }
                out.extend(collect_files_recursive(&path, extensions));
            } else if path.is_file() {
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if extensions.iter().any(|e| e == ext) {
                    out.push(path);
                }
            }
        }
    }
    out
}

fn build_tree_view(workspace: &Path, files: &[PathBuf]) -> Vec<String> {
    let mut tree: HashMap<String, Vec<String>> = HashMap::new();
    for f in files {
        if let Ok(rel) = f.strip_prefix(workspace) {
            let rel_str = rel.display().to_string();
            let parts: Vec<&str> = rel_str.split('/').collect();
            if parts.len() == 1 {
                tree.entry(".".into()).or_default().push(rel_str.clone());
            } else {
                let dir = parts[..parts.len() - 1].join("/");
                tree.entry(dir).or_default().push(rel_str);
            }
        }
    }
    let mut keys: Vec<String> = tree.keys().cloned().collect();
    keys.sort();
    let mut lines = Vec::new();
    for k in keys {
        if let Some(files) = tree.get(&k) {
            if k == "." {
                for f in files {
                    lines.push(f.clone());
                }
            } else {
                lines.push(format!("{}/", k));
                for f in files {
                    lines.push(format!("  {}", f));
                }
            }
        }
    }
    lines
}

fn parse_cargo_deps(path: &Path) -> Vec<String> {
    let Ok(content) = std::fs::read_to_string(path) else { return Vec::new(); };
    let mut deps = Vec::new();
    let mut in_deps = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "[dependencies]" {
            in_deps = true;
            continue;
        }
        if trimmed.starts_with('[') {
            in_deps = false;
        }
        if in_deps && !trimmed.is_empty() && !trimmed.starts_with('#') {
            if let Some(name) = trimmed.split('=').next() {
                deps.push(name.trim().to_string());
            }
        }
    }
    deps
}

fn parse_module_summary(workspace: &Path, path: &Path) -> Option<ModuleSummary> {
    let rel = path.strip_prefix(workspace).ok()?;
    let name = rel.to_string_lossy().replace('/', "::").replace(".rs", "");
    let content = std::fs::read_to_string(path).ok()?;

    let doc_comment = extract_module_doc(&content);
    let pub_items = extract_pub_items(&content);

    Some(ModuleSummary {
        name,
        file_path: rel.display().to_string(),
        doc_comment,
        pub_items,
    })
}

fn extract_module_doc(src: &str) -> String {
    let mut lines = Vec::new();
    for line in src.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("//!") {
            lines.push(trimmed.trim_start_matches("//!").trim().to_string());
        } else if !trimmed.is_empty() && !trimmed.starts_with("//") {
            break;
        }
    }
    lines.join(" ")
}

fn extract_pub_items(src: &str) -> Vec<String> {
    let mut items = Vec::new();
    for line in src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("pub ") {
            if let Some(kind_end) = rest.find(|c: char| c.is_whitespace()) {
                let kind = &rest[..kind_end];
                if matches!(kind, "fn" | "struct" | "enum" | "trait" | "type" | "const" | "static") {
                    let rest = rest[kind_end..].trim();
                    if let Some(name_end) = rest.find(|c: char| matches!(c, '<' | '(' | '{' | ':' | ';')) {
                        let name = &rest[..name_end].trim();
                        items.push(format!("{} {}", kind, name));
                    }
                }
            }
        }
    }
    items
}

fn extract_pub_types(path: &Path) -> Vec<String> {
    let Ok(content) = std::fs::read_to_string(path) else { return Vec::new(); };
    let mut types = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("pub struct ") {
            if let Some(name_end) = rest.find(|c: char| matches!(c, '<' | '{' | '(' | ';')) {
                types.push(rest[..name_end].trim().to_string());
            }
        }
        if let Some(rest) = trimmed.strip_prefix("pub enum ") {
            if let Some(name_end) = rest.find(|c: char| matches!(c, '<' | '{')) {
                types.push(rest[..name_end].trim().to_string());
            }
        }
    }
    types
}
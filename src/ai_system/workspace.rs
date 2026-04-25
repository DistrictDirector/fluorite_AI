//! Workspace-relative file IO with strict path validation, plus the
//! @-reference parser that pulls referenced files into the user message.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Resolve a workspace-relative path safely. Rejects:
/// - absolute paths
/// - any path containing `..` components (no traversal allowed)
/// - paths that, after canonicalization, escape the workspace
///
/// Returns the absolute path inside the workspace if all checks pass.
pub fn safe_workspace_path(workspace: &Path, rel: &str) -> Result<PathBuf, String> {
    let trimmed = rel.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return Err("empty path".to_string());
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return Err(format!("absolute paths not allowed: {}", rel));
    }
    for comp in candidate.components() {
        use std::path::Component;
        match comp {
            Component::ParentDir => {
                return Err(format!("'..' not allowed in path: {}", rel));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("absolute components not allowed: {}", rel));
            }
            _ => {}
        }
    }
    let joined = workspace.join(candidate);

    // Canonicalize what we can. The file may not exist yet (for writes), so
    // we canonicalize the *deepest existing ancestor* and append the rest.
    let workspace_canon = workspace.canonicalize()
        .map_err(|e| format!("workspace not accessible: {}", e))?;

    let mut existing = joined.as_path();
    let mut tail = PathBuf::new();
    let canon_existing = loop {
        match existing.canonicalize() {
            Ok(c) => break c,
            Err(_) => match existing.parent() {
                Some(parent) => {
                    if let Some(name) = existing.file_name() {
                        let mut new_tail = PathBuf::from(name);
                        new_tail.push(&tail);
                        tail = new_tail;
                    }
                    existing = parent;
                }
                None => return Err(format!("cannot resolve path: {}", rel)),
            },
        }
    };

    let canon_full = if tail.as_os_str().is_empty() {
        canon_existing
    } else {
        canon_existing.join(tail)
    };

    if !canon_full.starts_with(&workspace_canon) {
        return Err(format!("path escapes workspace: {}", rel));
    }
    Ok(canon_full)
}

pub fn read_workspace_file(workspace: &Path, rel: &str) -> Result<String, String> {
    let full = safe_workspace_path(workspace, rel)?;
    let bytes = std::fs::read(&full)
        .map_err(|e| format!("Cannot read {}: {}", full.display(), e))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn write_workspace_file(workspace: &Path, rel: &str, content: &str) -> Result<(), String> {
    let full = safe_workspace_path(workspace, rel)?;
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create dirs for {}: {}", rel, e))?;
    }
    std::fs::write(&full, content)
        .map_err(|e| format!("Cannot write {}: {}", full.display(), e))
}

pub fn read_workspace_folder(
    workspace: &Path,
    rel_folder: &str,
    extensions: &[String],
) -> Vec<(String, String)> {
    let full = workspace.join(rel_folder.trim_start_matches('/'));
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(&full) else { return out; };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() { continue; }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !extensions.iter().any(|e| e == ext) { continue; }
        let rel = p.strip_prefix(workspace).unwrap_or(&p);
        let rel_str = rel.to_string_lossy().into_owned();
        if let Ok(content) = read_workspace_file(workspace, &rel_str) {
            out.push((rel_str, content));
        }
    }
    out
}

// ---------------------------------------------------------------------------
//  @-reference parser
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct RefContext {
    pub files: HashMap<String, String>,
    pub cleaned_message: String,
}

pub fn resolve_refs(message: &str, workspace: &Path, extensions: &[String]) -> RefContext {
    let mut ctx = RefContext::default();
    let mut cleaned = String::new();
    let mut rest = message;

    while let Some(at) = rest.find('@') {
        cleaned.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let end = rest.find(|c: char| c.is_ascii_whitespace()).unwrap_or(rest.len());
        let token = &rest[..end];
        rest = &rest[end..];

        if token.ends_with('/') || !token.contains('.') {
            let files = read_workspace_folder(workspace, token, extensions);
            let count = files.len();
            for (path, content) in files {
                ctx.files.insert(path.clone(), content);
            }
            cleaned.push_str(&format!("[folder @{} ({} files loaded)]", token, count));
        } else {
            match read_workspace_file(workspace, token) {
                Ok(content) => {
                    ctx.files.insert(token.to_string(), content);
                    cleaned.push_str(&format!("[file @{} loaded]", token));
                }
                Err(e) => {
                    cleaned.push_str(&format!("[file @{} ERROR: {}]", token, e));
                }
            }
        }
    }
    cleaned.push_str(rest);
    ctx.cleaned_message = cleaned;
    ctx
}
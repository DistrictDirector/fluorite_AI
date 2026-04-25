//! Parsing and application of patches returned by GPT, plus the Claude
//! response parser that pulls multi-file fenced blocks out of escalation
//! replies and writes them to disk.

use std::path::Path;
use crate::ai_system::workspace::{read_workspace_file, write_workspace_file};

#[derive(Debug)]
pub struct Patch {
    pub path:    String,
    pub find:    String,
    pub replace: String,
}

/// Parse GPT's patch response.
///
/// Expected format (one or more blocks):
///
/// ```text
/// @@file: src/foo.rs
/// @@find
/// <exact lines to replace>
/// @@replace
/// <new lines>
/// @@end
/// ```
pub fn parse_patches(text: &str) -> Vec<Patch> {
    let mut patches = Vec::new();
    let mut rest = text;

    while let Some(file_pos) = rest.find("@@file:") {
        rest = &rest[file_pos + "@@file:".len()..];
        let nl = rest.find('\n').unwrap_or(rest.len());
        let path = rest[..nl].trim().to_string();
        rest = &rest[nl..];

        let Some(find_pos) = rest.find("@@find") else { break; };
        rest = &rest[find_pos + "@@find".len()..];
        if rest.starts_with('\n') { rest = &rest[1..]; }

        let Some(replace_pos) = rest.find("@@replace") else { break; };
        let find = rest[..replace_pos].to_string();
        rest = &rest[replace_pos + "@@replace".len()..];
        if rest.starts_with('\n') { rest = &rest[1..]; }

        let end_pos = rest.find("@@end").unwrap_or(rest.len());
        let replace = rest[..end_pos].to_string();
        if end_pos < rest.len() {
            rest = &rest[end_pos + "@@end".len()..];
        } else {
            rest = "";
        }

        let find    = find.trim_end_matches('\n').to_string();
        let replace = replace.trim_end_matches('\n').to_string();

        patches.push(Patch { path, find, replace });
    }

    patches
}

/// Apply patches to disk. Returns (all_succeeded, summary).
pub fn apply_patches(workspace: &Path, patches: &[Patch]) -> (bool, String) {
    if patches.is_empty() {
        return (true, "No patches found in GPT reply.".into());
    }

    let mut results: Vec<String> = Vec::new();
    let mut any_failed = false;

    for patch in patches {
        let current = match read_workspace_file(workspace, &patch.path) {
            Ok(s)  => s,
            Err(e) => {
                results.push(format!("✗ {} — could not read: {}", patch.path, e));
                any_failed = true;
                continue;
            }
        };

        if patch.find.is_empty() {
            results.push(format!("✗ {} — empty @@find block", patch.path));
            any_failed = true;
            continue;
        }

        if !current.contains(&patch.find) {
            let normalised = current.replace("\r\n", "\n");
            let find_norm  = patch.find.replace("\r\n", "\n");
            if !normalised.contains(&find_norm) {
                results.push(format!("✗ {} — find block not found in file (may be stale)", patch.path));
                any_failed = true;
                continue;
            }
            let patched = normalised.replacen(&find_norm, &patch.replace, 1);
            match write_workspace_file(workspace, &patch.path, &patched) {
                Ok(())  => results.push(format!("✓ {} — patched", patch.path)),
                Err(e)  => { any_failed = true; results.push(format!("✗ {} — write failed: {}", patch.path, e)); }
            }
        } else {
            let patched = current.replacen(&patch.find, &patch.replace, 1);
            match write_workspace_file(workspace, &patch.path, &patched) {
                Ok(())  => results.push(format!("✓ {} — patched", patch.path)),
                Err(e)  => { any_failed = true; results.push(format!("✗ {} — write failed: {}", patch.path, e)); }
            }
        }
    }

    (!any_failed, results.join("\n"))
}

/// Parse Claude's reply into (path, code) pairs by scanning for fenced
/// code blocks whose first line is a `// file: <path>` marker. Save each
/// to disk; return the list of paths actually written.
///
/// If no file markers are found and `fallback_targets` has exactly one entry,
/// the first fenced block is written there.
pub fn save_claude_blocks(
    workspace: &Path,
    reply: &str,
    fallback_targets: &[String],
) -> Vec<String> {
    let mut saved = Vec::new();
    let mut rest = reply;

    while let Some(open) = rest.find("```") {
        rest = &rest[open + 3..];
        let lang_end = rest.find('\n').unwrap_or(rest.len());
        rest = &rest[lang_end.min(rest.len())..];
        if rest.starts_with('\n') { rest = &rest[1..]; }

        let close = match rest.find("```") {
            Some(p) => p,
            None => break,
        };
        let block = &rest[..close];
        rest = &rest[close + 3..];

        let path = block.lines()
            .find(|l| !l.trim().is_empty())
            .and_then(|l| {
                let t = l.trim_start_matches("//").trim();
                t.strip_prefix("file:").map(|p| p.trim().to_string())
                    .or_else(|| t.strip_prefix("File:").map(|p| p.trim().to_string()))
            });

        let (target, body) = match path {
            Some(p) => {
                let body_start = block.find('\n').map(|i| i + 1).unwrap_or(0);
                (p, block[body_start..].to_string())
            }
            None if fallback_targets.len() == 1 => {
                (fallback_targets[0].clone(), block.to_string())
            }
            None => continue,
        };

        if write_workspace_file(workspace, &target, body.trim_end()).is_ok() {
            saved.push(target);
        }
    }

    saved
}
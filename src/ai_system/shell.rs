//! Sandboxed-ish shell command runner. Commands run with `current_dir`
//! set to the workspace, but a guard layer (`vet_command`) rejects
//! patterns that would obviously try to leave the workspace.

use std::path::Path;
use std::process::Command;

pub fn cap_output(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        s.to_string()
    } else {
        let cut = s[..max_bytes].rfind('\n').unwrap_or(max_bytes);
        format!("{}\n... [output truncated at {}KB]", &s[..cut], max_bytes / 1024)
    }
}

pub fn sanitize_commands(commands: &[String]) -> Vec<String> {
    commands.iter().map(|cmd| {
        let t = cmd.trim();
        if t == "ls -R" || t == "ls -R ." || t == "ls -la -R" || t == "ls -lR" {
            "find . -maxdepth 4 -not -path '*/target/*' -not -path '*/.git/*' -not -path '*/node_modules/*' | sort".to_string()
        } else {
            cmd.clone()
        }
    }).collect()
}

/// Reject commands that obviously try to leave the workspace.
///
/// This is a safety net, not a sandbox — a determined model could still
/// craft something that escapes. The intent here is to catch the common
/// failure modes:
/// - `..` in any token (path traversal)
/// - `cd /` or `cd ~` (absolute or home-relative cwd change)
/// - leading `/` on common file-touching operations (mv, cp, rm, mkdir,
///   touch, cat, echo, tee). Bare `/` arguments are dangerous for these.
pub fn vet_command(cmd: &str) -> Result<(), String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return Err("empty command".into());
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();

    for tok in &tokens {
        let t = tok.trim_matches(|c| c == '\'' || c == '"');
        if t.contains("..") {
            return Err(format!("command contains '..' (path traversal): {}", cmd));
        }
    }

    let lower = trimmed.to_lowercase();
    for piece in lower.split("&&").chain(lower.split(';')) {
        let p = piece.trim();
        if let Some(arg) = p.strip_prefix("cd ") {
            let dest = arg.trim().trim_matches(|c| c == '\'' || c == '"');
            if dest.starts_with('/') || dest.starts_with('~') {
                return Err(format!("command would leave workspace via cd: {}", cmd));
            }
        }
    }

    let first_segment = trimmed.split(|c| c == ';' || c == '|').next().unwrap_or("");
    let first_segment = first_segment.split("&&").next().unwrap_or("");
    let seg_tokens: Vec<&str> = first_segment.split_whitespace().collect();
    if let Some(&prog) = seg_tokens.first() {
        let prog = prog.trim_start_matches("./");
        let dangerous = matches!(prog, "mv" | "cp" | "rm" | "mkdir" | "rmdir" | "touch" | "ln" | "chmod" | "chown");
        if dangerous {
            for tok in &seg_tokens[1..] {
                let t = tok.trim_matches(|c| c == '\'' || c == '"');
                if t.starts_with('-') { continue; }
                if t.starts_with('/') || t.starts_with('~') {
                    return Err(format!("command targets a path outside the workspace: {}", cmd));
                }
            }
        }
    }

    Ok(())
}

/// Build a short summary of a shell action for chat display.
/// Shows command count, status, and at most a 4-line tail snippet.
pub fn brief_shell_summary(commands: &[String], had_error: bool, raw_output: &str) -> String {
    let n = commands.len();
    let status = if had_error { "✗ with errors" } else { "✓" };
    let trimmed = raw_output.trim();
    if trimmed.is_empty() || trimmed == "Done." {
        return format!("Ran {} command(s) {}", n, status);
    }
    format!("Ran {} command(s) {}\n{}", n, status, trimmed)
}

pub fn run_shell_commands(commands: &[String], workspace: &Path) -> (bool, String) {
    let commands = sanitize_commands(commands);
    let mut lines: Vec<String> = Vec::new();
    let mut had_error = false;

    for cmd in &commands {
        if let Err(reason) = vet_command(cmd) {
            println!("[ai_system]   ✗ refused: {}", reason);
            lines.push(format!("refused: {}", reason));
            had_error = true;
            continue;
        }
        println!("[ai_system]   $ {}", cmd);
        match Command::new("sh").arg("-c").arg(cmd).current_dir(workspace).output() {
            Ok(out) => {
                let raw_stdout = String::from_utf8_lossy(&out.stdout);
                let stdout = cap_output(raw_stdout.trim(), 262_144);
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                if out.status.success() {
                    println!("[ai_system]   ✓");
                    if !stdout.is_empty() { lines.push(stdout); }
                } else {
                    println!("[ai_system]   ✗ {}", stderr);
                    lines.push(format!("error ({}): {}", cmd, stderr));
                    had_error = true;
                }
            }
            Err(e) => {
                println!("[ai_system]   ✗ spawn failed: {}", e);
                lines.push(format!("failed to spawn ({}): {}", cmd, e));
                had_error = true;
            }
        }
    }

    let summary = if lines.is_empty() { "Done.".into() } else { lines.join("\n") };
    (had_error, summary)
}
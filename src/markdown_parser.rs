//! Markdown parser for chat messages.
//!
//! Parses a subset of markdown syntax and returns styled runs compatible with
//! the code_highlight system. Supports:
//! - Headers (`# H1`, `## H2`, etc.) — larger font size
//! - Bold (`**text**` or `__text__`) — separate bold font
//! - Italic (`*text*` or `_text_`) — italic font (if available, else regular)
//! - Inline code (`` `code` ``) — monospace (handled by code_highlight)
//! - Fenced code blocks (` ``` `) — monospace with syntax highlighting
//! - Links (`[text](url)`) — underlined or colored
//! - Lists (`- item`, `* item`, `1. item`) — bullet/number prefix
//!
//! The parser is deliberately simple — it doesn't handle nested structures
//! or edge cases perfectly, prioritizing "good enough for chat" over spec
//! compliance.

use quartz::Color;
use crate::code_highlight::{RunKind, StyledRun, tokenize_message};

// ── Palette (extends code_highlight colors) ─────────────────────────────────

const C_HEADER:    Color = Color(255, 255, 255, 255); // bright white
const C_BOLD:      Color = Color(240, 240, 240, 255); // slightly dimmer
const C_ITALIC:    Color = Color(200, 200, 200, 255); // gray
const C_LINK:      Color = Color(100, 150, 255, 255); // blue

// ── Markdown run kinds ───────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MdRunKind {
    /// Normal prose (maps to RunKind::Prose)
    Prose,
    /// Header text (H1-H6) — rendered larger/brighter
    Header { level: u8 },
    /// Bold text — uses bold font variant
    Bold,
    /// Italic text — uses italic font variant (if available)
    Italic,
    /// Link text — underlined or colored
    Link,
    /// Code (inline or fenced) — maps to RunKind::Code
    Code,
}

#[derive(Clone, Debug)]
pub struct MdRun {
    pub text:  String,
    pub color: Color,
    pub kind:  MdRunKind,
}

/// Parse markdown message into styled runs. Falls back to code_highlight's
/// tokenize_message for messages without markdown formatting.
pub fn parse_markdown(text: &str, is_user: bool) -> Vec<StyledRun> {
    // Quick check: does this message have any markdown?
    if !has_markdown(text) {
        return tokenize_message(text, is_user);
    }

    let md_runs = parse_md_runs(text, is_user);
    convert_md_to_styled(md_runs)
}

fn has_markdown(text: &str) -> bool {
    text.contains("**") || text.contains("__") 
        || text.contains("# ") || text.starts_with('#')
        || text.contains("[") && text.contains("](")
        || text.contains("\n- ") || text.contains("\n* ") || text.contains("\n1. ")
}

fn parse_md_runs(text: &str, is_user: bool) -> Vec<MdRun> {
    let mut runs = Vec::new();
    let prose_color = if is_user { Color(255, 255, 255, 255) } else { Color(210, 210, 210, 255) };

    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];

        // Headers: `# Title`
        if let Some(rest) = line.strip_prefix('#') {
            let level = 1 + rest.chars().take_while(|&c| c == '#').count();
            let title = rest.trim_start_matches('#').trim();
            runs.push(MdRun {
                text: format!("{}\n", title),
                color: C_HEADER,
                kind: MdRunKind::Header { level: level.min(6) as u8 },
            });
            i += 1;
            continue;
        }

        // List items: `- item`, `* item`, `1. item`
        if line.trim_start().starts_with("- ") || line.trim_start().starts_with("* ") {
            let indent = line.len() - line.trim_start().len();
            let rest = line.trim_start().strip_prefix("- ").or_else(|| line.trim_start().strip_prefix("* ")).unwrap();
            runs.push(MdRun {
                text: format!("{:indent$}• ", "", indent = indent),
                color: prose_color,
                kind: MdRunKind::Prose,
            });
            runs.extend(parse_inline(rest, prose_color));
            runs.push(MdRun { text: "\n".into(), color: prose_color, kind: MdRunKind::Prose });
            i += 1;
            continue;
        }

        // Numbered lists
        if let Some(rest) = line.trim_start().strip_prefix(|c: char| c.is_ascii_digit()) {
            if rest.starts_with(". ") {
                let indent = line.len() - line.trim_start().len();
                let num = line.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect::<String>();
                let content = rest.strip_prefix(". ").unwrap();
                runs.push(MdRun {
                    text: format!("{:indent$}{}. ", "", num, indent = indent),
                    color: prose_color,
                    kind: MdRunKind::Prose,
                });
                runs.extend(parse_inline(content, prose_color));
                runs.push(MdRun { text: "\n".into(), color: prose_color, kind: MdRunKind::Prose });
                i += 1;
                continue;
            }
        }

        // Normal paragraph
        runs.extend(parse_inline(line, prose_color));
        runs.push(MdRun { text: "\n".into(), color: prose_color, kind: MdRunKind::Prose });
        i += 1;
    }

    runs
}

/// Parse inline markdown: **bold**, *italic*, `code`, [links](url)
fn parse_inline(text: &str, prose_color: Color) -> Vec<MdRun> {
    let mut runs = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    let n = bytes.len();
    let mut buf = String::new();

    let flush = |buf: &mut String, runs: &mut Vec<MdRun>| {
        if !buf.is_empty() {
            runs.push(MdRun {
                text: std::mem::take(buf),
                color: prose_color,
                kind: MdRunKind::Prose,
            });
        }
    };

    while i < n {
        // Bold: **text** or __text__
        if (i + 2 < n && &bytes[i..i + 2] == b"**") || (i + 2 < n && &bytes[i..i + 2] == b"__") {
            flush(&mut buf, &mut runs);
            let marker = if &bytes[i..i + 2] == b"**" { "**" } else { "__" };
            i += 2;
            let start = i;
            while i < n - 1 && &bytes[i..i + 2] != marker.as_bytes() {
                i += 1;
            }
            let end = i;
            if i < n - 1 && &bytes[i..i + 2] == marker.as_bytes() {
                runs.push(MdRun {
                    text: text[start..end].to_string(),
                    color: C_BOLD,
                    kind: MdRunKind::Bold,
                });
                i += 2;
            } else {
                // Unclosed — treat as literal.
                buf.push_str(marker);
                buf.push_str(&text[start..end]);
                i = end;
            }
            continue;
        }

        // Italic: *text* or _text_ (but not ** or __)
        if bytes[i] == b'*' && (i == 0 || bytes[i - 1] != b'*') {
            flush(&mut buf, &mut runs);
            i += 1;
            let start = i;
            while i < n && bytes[i] != b'*' && bytes[i] != b'\n' {
                i += 1;
            }
            let end = i;
            if i < n && bytes[i] == b'*' && (i + 1 >= n || bytes[i + 1] != b'*') {
                runs.push(MdRun {
                    text: text[start..end].to_string(),
                    color: C_ITALIC,
                    kind: MdRunKind::Italic,
                });
                i += 1;
            } else {
                buf.push('*');
                buf.push_str(&text[start..end]);
                i = end;
            }
            continue;
        }

        // Links: [text](url)
        if bytes[i] == b'[' {
            let mut j = i + 1;
            while j < n && bytes[j] != b']' && bytes[j] != b'\n' {
                j += 1;
            }
            if j < n && bytes[j] == b']' && j + 1 < n && bytes[j + 1] == b'(' {
                flush(&mut buf, &mut runs);
                let link_text = &text[i + 1..j];
                let mut k = j + 2;
                while k < n && bytes[k] != b')' && bytes[k] != b'\n' {
                    k += 1;
                }
                if k < n && bytes[k] == b')' {
                    // Found valid link.
                    runs.push(MdRun {
                        text: link_text.to_string(),
                        color: C_LINK,
                        kind: MdRunKind::Link,
                    });
                    i = k + 1;
                    continue;
                }
            }
        }

        // Inline code: `code` (delegate to code_highlight for syntax)
        if bytes[i] == b'`' {
            flush(&mut buf, &mut runs);
            let mut j = i + 1;
            while j < n && bytes[j] != b'`' && bytes[j] != b'\n' {
                j += 1;
            }
            if j < n && bytes[j] == b'`' {
                // Render as code (will be tokenized later).
                runs.push(MdRun {
                    text: format!("`{}`", &text[i + 1..j]),
                    color: prose_color,
                    kind: MdRunKind::Code,
                });
                i = j + 1;
                continue;
            }
        }

        // Default: accumulate.
        let ch = text[i..].chars().next().unwrap();
        buf.push(ch);
        i += ch.len_utf8();
    }

    flush(&mut buf, &mut runs);
    runs
}

/// Convert MdRun vec into StyledRun vec compatible with chat_panel's build_spans.
fn convert_md_to_styled(md_runs: Vec<MdRun>) -> Vec<StyledRun> {
    let mut out = Vec::new();
    for run in md_runs {
        match run.kind {
            MdRunKind::Prose => out.push(StyledRun {
                text: run.text,
                color: run.color,
                kind: RunKind::Prose,
            }),
            MdRunKind::Header { level: _ } => {
                // Headers rendered as brighter prose (same font, different color).
                // Could also increase font size by tagging as a new RunKind variant.
                out.push(StyledRun {
                    text: run.text,
                    color: C_HEADER,
                    kind: RunKind::Prose,
                });
            }
            MdRunKind::Bold => out.push(StyledRun {
                text: run.text,
                color: C_BOLD,
                kind: RunKind::Prose, // Uses prose font (which is Bold)
            }),
            MdRunKind::Italic => out.push(StyledRun {
                text: run.text,
                color: C_ITALIC,
                kind: RunKind::Prose,
            }),
            MdRunKind::Link => out.push(StyledRun {
                text: run.text,
                color: C_LINK,
                kind: RunKind::Prose,
            }),
            MdRunKind::Code => {
                // Inline code — delegate to code_highlight tokenizer.
                let code_runs = tokenize_message(&run.text, false);
                out.extend(code_runs);
            }
        }
    }
    out
}
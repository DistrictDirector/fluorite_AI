//! Lightweight syntax-aware tokenizer for chat messages.
//!
//! Splits a message into a sequence of styled runs. Prose runs use the
//! prose font (JetBrainsMono-Bold). Code runs — fenced ``` blocks and
//! inline `` `code` `` spans — use the code font (JetBrainsMono-Regular)
//! and are tokenized for Rust-flavored syntax: keywords, types, strings,
//! numbers, comments, and punctuation each get their own color.
//!
//! This is not a full lexer — it deliberately errs on the side of
//! "good-enough" for chat preview, not strict correctness.

use quartz::Color;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RunKind {
    /// Plain prose. Rendered with the panel's prose font.
    Prose,
    /// Inline code span (`` `foo` ``) or fenced code text. Rendered with
    /// the panel's code font.
    Code,
}

#[derive(Clone, Debug)]
pub struct StyledRun {
    pub text:  String,
    pub color: Color,
    pub kind:  RunKind,
}

// ── Palette ──────────────────────────────────────────────────────────────────

const C_PROSE_USER:    Color = Color(255, 255, 255, 255);
const C_PROSE_ASST:    Color = Color(210, 210, 210, 255);

const C_CODE_PLAIN:    Color = Color(220, 220, 220, 255);
const C_CODE_KEYWORD:  Color = Color(198, 120, 221, 255); // purple
const C_CODE_TYPE:     Color = Color( 86, 182, 194, 255); // teal
const C_CODE_STRING:   Color = Color(152, 195, 121, 255); // green
const C_CODE_NUMBER:   Color = Color(209, 154,  99, 255); // amber
const C_CODE_COMMENT:  Color = Color(120, 130, 140, 255); // gray
const C_CODE_PUNCT:    Color = Color(170, 170, 170, 255);
const C_CODE_FENCE:    Color = Color(110, 110, 110, 255); // ``` and ` markers

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn",
    "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in",
    "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return",
    "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "box",
];

const RUST_PRIMITIVE_TYPES: &[&str] = &[
    "bool", "char", "str", "String",
    "i8", "i16", "i32", "i64", "i128", "isize",
    "u8", "u16", "u32", "u64", "u128", "usize",
    "f32", "f64",
    "Vec", "Option", "Result", "Box", "Rc", "Arc", "Mutex", "RefCell",
    "HashMap", "BTreeMap", "HashSet", "BTreeSet",
];

// ── Public API ───────────────────────────────────────────────────────────────

/// Pick the prose color based on whether the message is from the user.
pub fn prose_color(is_user: bool) -> Color {
    if is_user { C_PROSE_USER } else { C_PROSE_ASST }
}

/// Tokenize a message into styled runs.
///
/// `is_user` only affects the prose color (user bubbles are pure white,
/// assistant text is dimmer).
pub fn tokenize_message(text: &str, is_user: bool) -> Vec<StyledRun> {
    let mut runs: Vec<StyledRun> = Vec::new();
    let prose_col = prose_color(is_user);

    let bytes = text.as_bytes();
    let mut i = 0;
    let n = bytes.len();
    let mut prose_buf = String::new();

    fn flush(buf: &mut String, runs: &mut Vec<StyledRun>, color: Color) {
        if buf.is_empty() { return; }
        runs.push(StyledRun {
            text: std::mem::take(buf),
            color,
            kind: RunKind::Prose,
        });
    }

    while i < n {
        // Fenced block: ``` (optionally followed by lang tag and newline)
        if i + 3 <= n && &bytes[i..i + 3] == b"```" {
            flush(&mut prose_buf, &mut runs, prose_col);
            i += 3;
            // Skip optional language tag up to newline.
            let mut lang_end = i;
            while lang_end < n && bytes[lang_end] != b'\n' {
                lang_end += 1;
            }
            let lang_tag = &text[i..lang_end];
            let body_start = if lang_end < n { lang_end + 1 } else { lang_end };

            // Find closing ```
            let mut j = body_start;
            while j + 3 <= n && &bytes[j..j + 3] != b"```" {
                j += 1;
            }
            let body_end = j;
            let closed = j + 3 <= n;

            // Opening fence + lang tag, faint.
            let opener = format!("```{}\n", lang_tag);
            runs.push(StyledRun { text: opener, color: C_CODE_FENCE, kind: RunKind::Code });

            // Code body.
            tokenize_rust_into(&text[body_start..body_end], &mut runs);

            // Closing fence (or end of input).
            if closed {
                runs.push(StyledRun { text: "```".into(), color: C_CODE_FENCE, kind: RunKind::Code });
                i = j + 3;
            } else {
                i = n;
            }
            continue;
        }

        // Inline code: `…` (single backtick)
        if bytes[i] == b'`' {
            let mut j = i + 1;
            while j < n && bytes[j] != b'`' && bytes[j] != b'\n' {
                j += 1;
            }
            if j < n && bytes[j] == b'`' {
                flush(&mut prose_buf, &mut runs, prose_col);
                let inner = &text[i + 1..j];
                runs.push(StyledRun { text: "`".into(), color: C_CODE_FENCE, kind: RunKind::Code });
                tokenize_rust_into(inner, &mut runs);
                runs.push(StyledRun { text: "`".into(), color: C_CODE_FENCE, kind: RunKind::Code });
                i = j + 1;
                continue;
            }
            // No matching backtick — fall through and treat as prose.
        }

        // Default: accumulate prose.
        let ch = text[i..].chars().next().unwrap();
        prose_buf.push(ch);
        i += ch.len_utf8();
    }

    flush(&mut prose_buf, &mut runs, prose_col);
    runs
}

// ── Rust tokenizer ───────────────────────────────────────────────────────────

fn is_ident_start(c: char) -> bool { c.is_ascii_alphabetic() || c == '_' }
fn is_ident_cont(c: char)  -> bool { c.is_ascii_alphanumeric() || c == '_' }

/// Append tokenized `code` to `runs` as Code-kind runs with appropriate colors.
fn tokenize_rust_into(code: &str, runs: &mut Vec<StyledRun>) {
    let chars: Vec<char> = code.chars().collect();
    let n = chars.len();
    let mut i = 0;

    fn push(runs: &mut Vec<StyledRun>, s: &str, color: Color) {
        if s.is_empty() { return; }
        if let Some(last) = runs.last_mut() {
            if last.kind == RunKind::Code && last.color == color {
                last.text.push_str(s);
                return;
            }
        }
        runs.push(StyledRun { text: s.to_string(), color, kind: RunKind::Code });
    }

    while i < n {
        let c = chars[i];

        // Whitespace
        if c.is_whitespace() {
            let start = i;
            while i < n && chars[i].is_whitespace() { i += 1; }
            let s: String = chars[start..i].iter().collect();
            push(runs, &s, C_CODE_PLAIN);
            continue;
        }

        // Line comment // ...
        if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            let start = i;
            while i < n && chars[i] != '\n' { i += 1; }
            let s: String = chars[start..i].iter().collect();
            push(runs, &s, C_CODE_COMMENT);
            continue;
        }

        // Block comment /* ... */
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            let start = i;
            i += 2;
            while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            if i + 1 < n { i += 2; } else { i = n; }
            let s: String = chars[start..i].iter().collect();
            push(runs, &s, C_CODE_COMMENT);
            continue;
        }

        // String literal
        if c == '"' {
            let start = i;
            i += 1;
            while i < n {
                if chars[i] == '\\' && i + 1 < n { i += 2; continue; }
                if chars[i] == '"' { i += 1; break; }
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            push(runs, &s, C_CODE_STRING);
            continue;
        }

        // Char literal or lifetime
        if c == '\'' {
            let start = i;
            i += 1;
            if i < n && is_ident_start(chars[i]) {
                let mut j = i;
                while j < n && is_ident_cont(chars[j]) { j += 1; }
                if j < n && chars[j] == '\'' {
                    i = j + 1; // 'a' char literal
                } else {
                    i = j;     // lifetime 'a
                }
            } else {
                while i < n && chars[i] != '\'' && chars[i] != '\n' {
                    if chars[i] == '\\' && i + 1 < n { i += 2; } else { i += 1; }
                }
                if i < n && chars[i] == '\'' { i += 1; }
            }
            let s: String = chars[start..i].iter().collect();
            push(runs, &s, C_CODE_STRING);
            continue;
        }

        // Numbers
        if c.is_ascii_digit() {
            let start = i;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '.') {
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            push(runs, &s, C_CODE_NUMBER);
            continue;
        }

        // Identifiers / keywords / types
        if is_ident_start(c) {
            let start = i;
            while i < n && is_ident_cont(chars[i]) { i += 1; }
            let s: String = chars[start..i].iter().collect();
            let color = if RUST_KEYWORDS.contains(&s.as_str()) {
                C_CODE_KEYWORD
            } else if RUST_PRIMITIVE_TYPES.contains(&s.as_str()) {
                C_CODE_TYPE
            } else if s.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false) {
                // Heuristic: PascalCase identifiers are most often types.
                C_CODE_TYPE
            } else {
                C_CODE_PLAIN
            };
            push(runs, &s, color);
            continue;
        }

        // Punctuation
        let s = c.to_string();
        let is_punct = matches!(c, '{'|'}'|'('|')'|'['|']'|','|';'|':'|'.'|'='|'+'|'-'|'*'|'/'|'<'|'>'|'!'|'&'|'|'|'?'|'#'|'@');
        push(runs, &s, if is_punct { C_CODE_PUNCT } else { C_CODE_PLAIN });
        i += 1;
    }
}
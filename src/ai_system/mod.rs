//! AiSystem — multi-model orchestrator.
//!
//! ┌─────────────────────────────────────────────────────────────────┐
//! │  ai_system.json                                                 │
//! │  {                                                              │
//! │    "workspace": "/absolute/path/to/your/project/folder",        │
//! │    "include_extensions": ["rs", "toml", "md"],                  │
//! │    "system_prompt": "Optional extra instructions for all models" │
//! │  }                                                              │
//! │                                                                 │
//! │  skills.json  (routing rules — edit without recompiling)        │
//! │  {                                                              │
//! │    "actions": [ { "name", "description", "schema", "rules" } ], │
//! │    "global_rules": [ "..." ]                                    │
//! │  }                                                              │
//! └─────────────────────────────────────────────────────────────────┘
//!
//! USER MESSAGE SYNTAX
//! ===================
//!
//!   Normal text:
//!     "explain what the render loop does"
//!
//!   Reference a file in the workspace with @:
//!     "refactor @src/chat_panel.rs so the sync() method is smaller"
//!
//!   Reference a folder (all matching files loaded):
//!     "review all files in @src/ for unused imports"
//!
//! ESCALATION & PLAN FLOW
//! ======================
//!
//!   poll_reply() can return one of these special strings:
//!
//!     __CLAUDE_ESCALATE__:<explanation>
//!         Router said `stuck`. Show user yes/no, then call
//!         escalate_to_claude() or dismiss_escalation().
//!
//!     __CLAUDE_CONFIRM__:<reason>
//!         GPT tried a `code` edit and gave up with STUCK. Ask the
//!         user whether to retry with Claude. Calls into the same
//!         escalate_to_claude() / dismiss_escalation() pair.
//!
//!     __PLAN_CONFIRM__:<plan summary>
//!         Router produced a multi-step plan. Show user yes/no, then
//!         call execute_plan() or dismiss_plan().

// ── Submodules ──────────────────────────────────────────────────────────────
pub mod analyzer;
pub mod claude;
pub mod config;
pub mod context;
pub mod openai;
pub mod patches;
pub mod plan;
pub mod routing;
pub mod shell;
pub mod workspace;

// ── Public re-exports (so call sites import from `crate::ai_system::…`) ─────
pub use config::{AiSystemConfig, Skills, SkillAction};
pub use claude::{ClaudeClient, ClaudeMessage};
pub use openai::{OpenAiClient, ChatMessage};

// ── Internal imports for the orchestrator ───────────────────────────────────
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::ai_system::analyzer::{run_rust_analyzer, run_rust_analyzer_split};
use crate::ai_system::claude::extract_code;
use crate::ai_system::patches::{apply_patches, parse_patches, save_claude_blocks};
use crate::ai_system::plan::PlanStep;
use crate::ai_system::routing::{route, Routing};
use crate::ai_system::shell::{brief_shell_summary, run_shell_commands};
use crate::ai_system::workspace::{read_workspace_file, resolve_refs, write_workspace_file};

// ---------------------------------------------------------------------------
//  Special sentinels (chat panel watches for these prefixes)
// ---------------------------------------------------------------------------

pub const ESCALATE_PREFIX:        &str = "__CLAUDE_ESCALATE__:";
pub const CLAUDE_CONFIRM_PREFIX:  &str = "__CLAUDE_CONFIRM__:";
pub const PLAN_CONFIRM_PREFIX:    &str = "__PLAN_CONFIRM__:";

/// Max number of auto-fix iterations after a step produces cargo errors.
const MAX_VERIFY_RETRIES: usize = 2;

// ---------------------------------------------------------------------------
//  Cancel & status helpers
// ---------------------------------------------------------------------------

fn set_status(status: &Mutex<String>, msg: &str) {
    *status.lock().unwrap() = msg.to_string();
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::SeqCst) {
        println!("[ai_system] Cancelled.");
        Err("cancelled".into())
    } else {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
//  Pending escalation / plan
// ---------------------------------------------------------------------------

struct PendingEscalation {
    snapshot:       Vec<ChatMessage>,
    proposed_task:  String,
    relevant_files: Vec<String>,
    file_index:     Vec<String>,
}

struct PendingPlan {
    summary:    String,
    steps:      Vec<PlanStep>,
    file_index: Vec<String>,
}

// ---------------------------------------------------------------------------
//  AiSystem
// ---------------------------------------------------------------------------

pub struct AiSystem {
    config:     AiSystemConfig,
    skills:     Skills,
    gpt:        Arc<OpenAiClient>,
    claude:     Arc<ClaudeClient>,
    history:    Arc<Mutex<Vec<ChatMessage>>>,
    pending:    Arc<Mutex<Option<Result<String, String>>>>,
    pub busy:   bool,
    cancelled:  Arc<AtomicBool>,
    escalation: Arc<Mutex<Option<PendingEscalation>>>,
    plan:       Arc<Mutex<Option<PendingPlan>>>,
    status:     Arc<Mutex<String>>,
}

impl AiSystem {
    pub fn new(
        config: AiSystemConfig,
        skills: Skills,
        gpt:    Arc<OpenAiClient>,
        claude: Arc<ClaudeClient>,
    ) -> Self {
        // Build context cache on first run.
        if let Err(e) = context::ensure_context_cached(&config.workspace, &config.include_extensions) {
            eprintln!("[ai_system] WARNING: failed to build context cache: {}", e);
        }

        Self {
            config,
            skills,
            gpt,
            claude,
            history:    Arc::new(Mutex::new(Vec::new())),
            pending:    Arc::new(Mutex::new(None)),
            busy:       false,
            cancelled:  Arc::new(AtomicBool::new(false)),
            escalation: Arc::new(Mutex::new(None)),
            plan:       Arc::new(Mutex::new(None)),
            status:     Arc::new(Mutex::new(String::new())),
        }
    }

    // -----------------------------------------------------------------------
    //  Public API
    // -----------------------------------------------------------------------

    pub fn cancel(&mut self) {
        println!("[ai_system] cancel()");
        self.cancelled.store(true, Ordering::SeqCst);
        self.busy = false;
    }

    pub fn submit(&mut self, user_message: String) {
        if self.busy {
            println!("[ai_system] submit() while busy — ignoring.");
            return;
        }
        self.busy = true;
        self.cancelled.store(false, Ordering::SeqCst);

        println!("[ai_system] --- New turn ---");

        let ref_ctx = resolve_refs(
            &user_message,
            &self.config.workspace,
            &self.config.include_extensions,
        );

        let mut content = ref_ctx.cleaned_message.clone();
        if !ref_ctx.files.is_empty() {
            content.push_str("\n\n--- Referenced files ---\n");
            for (path, text) in &ref_ctx.files {
                content.push_str(&format!("\n### {}\n```\n{}\n```\n", path, text));
            }
        }

        {
            let mut h = self.history.lock().unwrap();
            h.push(ChatMessage { role: "user".into(), content });
        }

        let history      = self.history.clone();
        let pending      = self.pending.clone();
        let escalation   = self.escalation.clone();
        let plan_slot    = self.plan.clone();
        let gpt          = self.gpt.clone();
        let claude       = self.claude.clone();
        let skills       = self.skills.clone();
        let workspace    = self.config.workspace.clone();
        let system_extra = self.config.system_prompt.clone();
        let file_index: Vec<String> = ref_ctx.files.keys().cloned().collect();
        let cancelled    = self.cancelled.clone();
        let status       = self.status.clone();

        std::thread::spawn(move || {
            let result = Self::run_turn(
                &gpt, &claude, &history, &workspace, &skills, &system_extra,
                &file_index, &cancelled, &escalation, &plan_slot, &status,
            );

            {
                let mut h = history.lock().unwrap();
                match &result {
                    Ok(text) if text.starts_with(ESCALATE_PREFIX)
                             || text.starts_with(CLAUDE_CONFIRM_PREFIX)
                             || text.starts_with(PLAN_CONFIRM_PREFIX) => {
                        println!("[ai_system] Awaiting user decision.");
                    }
                    Ok(text) => {
                        h.push(ChatMessage { role: "assistant".into(), content: text.clone() });
                    }
                    Err(e) if e == "cancelled" => {
                        if h.last().map(|m| m.role == "user").unwrap_or(false) {
                            h.pop();
                        }
                    }
                    Err(e) => {
                        h.push(ChatMessage {
                            role: "assistant".into(),
                            content: format!("⚠ System error: {}", e),
                        });
                    }
                }
            }

            *pending.lock().unwrap() = Some(result);
        });
    }

    pub fn poll_reply(&mut self) -> Option<Result<String, String>> {
        let result = self.pending.lock().unwrap().take();
        if result.is_some() {
            self.busy = false;
        }
        result
    }

    pub fn poll_status(&self) -> Option<String> {
        let s = self.status.lock().unwrap().clone();
        if s.is_empty() { None } else { Some(s) }
    }

    pub fn clear_status(&self) {
        *self.status.lock().unwrap() = String::new();
    }

    /// User agreed to escalate (either from `stuck` or GPT-code STUCK).
    pub fn escalate_to_claude(&mut self) {
        let esc = match self.escalation.lock().unwrap().take() {
            Some(e) => e,
            None => return,
        };
        if self.busy { return; }
        self.busy = true;
        self.cancelled.store(false, Ordering::SeqCst);

        let history   = self.history.clone();
        let pending   = self.pending.clone();
        let claude    = self.claude.clone();
        let workspace = self.config.workspace.clone();
        let cancelled = self.cancelled.clone();
        let status    = self.status.clone();

        std::thread::spawn(move || {
            let result = Self::run_claude_coding(
                &claude, &workspace,
                &esc.proposed_task, &esc.relevant_files, &esc.file_index,
                &cancelled, &status,
            );

            {
                let mut h = history.lock().unwrap();
                match &result {
                    Ok(text) => h.push(ChatMessage { role: "assistant".into(), content: text.clone() }),
                    Err(e) if e == "cancelled" => {
                        if h.last().map(|m| m.role == "user").unwrap_or(false) { h.pop(); }
                    }
                    Err(e) => h.push(ChatMessage {
                        role: "assistant".into(),
                        content: format!("⚠ Claude escalation error: {}", e),
                    }),
                }
            }

            *pending.lock().unwrap() = Some(result);
        });
    }

    pub fn dismiss_escalation(&mut self) {
        *self.escalation.lock().unwrap() = None;
        let mut h = self.history.lock().unwrap();
        if h.last().map(|m| m.role == "user").unwrap_or(false) { h.pop(); }
    }

    /// User approved a plan — execute it in the background.
    pub fn execute_plan(&mut self) {
        let plan = match self.plan.lock().unwrap().take() {
            Some(p) => p,
            None => return,
        };
        if self.busy { return; }
        self.busy = true;
        self.cancelled.store(false, Ordering::SeqCst);

        let history   = self.history.clone();
        let pending   = self.pending.clone();
        let gpt       = self.gpt.clone();
        let claude    = self.claude.clone();
        let workspace = self.config.workspace.clone();
        let cancelled = self.cancelled.clone();
        let status    = self.status.clone();

        std::thread::spawn(move || {
            let result = Self::run_plan(
                &gpt, &claude, &workspace,
                &plan.steps, &plan.file_index,
                &cancelled, &status,
            );

            {
                let mut h = history.lock().unwrap();
                match &result {
                    Ok(text) => h.push(ChatMessage { role: "assistant".into(), content: text.clone() }),
                    Err(e) if e == "cancelled" => {
                        if h.last().map(|m| m.role == "user").unwrap_or(false) { h.pop(); }
                    }
                    Err(e) => h.push(ChatMessage {
                        role: "assistant".into(),
                        content: format!("⚠ Plan execution error: {}", e),
                    }),
                }
            }

            *pending.lock().unwrap() = Some(result);
        });
    }

    pub fn dismiss_plan(&mut self) {
        *self.plan.lock().unwrap() = None;
        let mut h = self.history.lock().unwrap();
        if h.last().map(|m| m.role == "user").unwrap_or(false) { h.pop(); }
    }

    // -----------------------------------------------------------------------
    //  Background turn
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn run_turn(
        gpt:          &OpenAiClient,
        claude:       &ClaudeClient,
        history:      &Mutex<Vec<ChatMessage>>,
        workspace:    &Path,
        skills:       &Skills,
        system_extra: &str,
        file_index:   &[String],
        cancelled:    &AtomicBool,
        escalation:   &Mutex<Option<PendingEscalation>>,
        plan_slot:    &Mutex<Option<PendingPlan>>,
        status:       &Mutex<String>,
    ) -> Result<String, String> {
        check_cancelled(cancelled)?;

        set_status(status, "thinking…");
        let snapshot: Vec<ChatMessage> = history.lock().unwrap().clone();
        let routing = route(gpt, &snapshot, skills, workspace, system_extra)?;

        check_cancelled(cancelled)?;

        match routing {
            Routing::DirectAnswer(reply) => Ok(reply),

            Routing::NeedsAnalyzer => {
                set_status(status, "running cargo check…");
                let (had_err, diagnostics) = run_rust_analyzer_split(workspace);
                println!("[ai_system] cargo check:\n{}", diagnostics);
                check_cancelled(cancelled)?;
                set_status(status, "analysing diagnostics…");
                let mut msgs = snapshot.clone();
                msgs.push(ChatMessage {
                    role: "system".into(),
                    content: format!(
                        "cargo check results:\n{}\n\nGive the user a SHORT summary (one or two sentences) \
                         of what's wrong and what to fix. Do NOT paste the raw diagnostic text. \
                         Do NOT include code blocks. If there are no errors, just say so.",
                        diagnostics
                    ),
                });
                let _ = had_err;
                gpt.complete(msgs)
            }

            Routing::NeedsShell { commands } => {
                set_status(status, &format!("running {} command(s)…", commands.len()));
                check_cancelled(cancelled)?;
                let (had_error, shell_result) = run_shell_commands(&commands, workspace);
                println!("[ai_system] shell output:\n{}", shell_result);
                Ok(brief_shell_summary(&commands, had_error, &shell_result))
            }

            Routing::NeedsGptCode { coding_task, relevant_files } => {
                Self::run_gpt_coding(
                    gpt, &snapshot, workspace,
                    &coding_task, &relevant_files, file_index,
                    cancelled, status,
                )
            }

            Routing::NeedsNewFile { path, task, context_files } => {
                set_status(status, &format!("Claude writing {}…", path));
                let summary = Self::run_claude_new_file(
                    claude, workspace, &path, &task, &context_files, cancelled, status,
                )?;
                Ok(summary)
            }

            Routing::NeedsPlan { summary, steps } => {
                if steps.is_empty() {
                    return Ok("(empty plan — nothing to do)".into());
                }
                let mut display = format!("Plan: {}\n", summary);
                for (i, step) in steps.iter().enumerate() {
                    display.push_str(&format!("  {}. [{}] {}\n", i + 1, step.kind(), step.label()));
                }
                display.push_str("\nProceed?  (yes / no)");

                *plan_slot.lock().unwrap() = Some(PendingPlan {
                    summary,
                    steps,
                    file_index: file_index.to_vec(),
                });
                set_status(status, "plan ready — waiting for confirmation…");
                Ok(format!("{}{}", PLAN_CONFIRM_PREFIX, display))
            }

            Routing::Stuck { explanation, proposed_task, relevant_files } => {
                set_status(status, "stuck — waiting for your decision…");
                *escalation.lock().unwrap() = Some(PendingEscalation {
                    snapshot:       snapshot.clone(),
                    proposed_task,
                    relevant_files,
                    file_index:     file_index.to_vec(),
                });
                Ok(format!("{}{}", ESCALATE_PREFIX, explanation))
            }
        }
    }

    // -----------------------------------------------------------------------
    //  Plan executor
    // -----------------------------------------------------------------------

    fn run_plan(
        gpt:        &OpenAiClient,
        claude:     &ClaudeClient,
        workspace:  &Path,
        steps:      &[PlanStep],
        file_index: &[String],
        cancelled:  &AtomicBool,
        status:     &Mutex<String>,
    ) -> Result<String, String> {
        let mut lines: Vec<String> = Vec::new();
        let mut any_failed = false;

        for (i, step) in steps.iter().enumerate() {
            check_cancelled(cancelled)?;
            let label = format!("Step {}/{} [{}] {}", i + 1, steps.len(), step.kind(), step.label());
            println!("[ai_system] {}", label);
            set_status(status, &label);

            let outcome = match step {
                PlanStep::Shell { commands, .. } => {
                    let (had_err, out) = run_shell_commands(commands, workspace);
                    println!("[ai_system]   shell output:\n{}", out);
                    if had_err {
                        any_failed = true;
                        format!("✗ {}", step.label())
                    } else {
                        format!("✓ {}", step.label())
                    }
                }
                PlanStep::Code { task, files, .. } => {
                    let result = Self::run_gpt_coding(
                        gpt, &[], workspace,
                        task, files, file_index,
                        cancelled, status,
                    ).unwrap_or_else(|e| format!("(error: {})", e));
                    println!("[ai_system]   code result:\n{}", result);
                    if result.contains(CLAUDE_CONFIRM_PREFIX) {
                        any_failed = true;
                        format!("✗ {} — GPT stuck", step.label())
                    } else if result.starts_with("✗") || result.contains("not found") {
                        any_failed = true;
                        format!("✗ {}", step.label())
                    } else {
                        format!("✓ {}", step.label())
                    }
                }
                PlanStep::NewFile { path, task, context_files, .. } => {
                    let result = Self::run_claude_new_file(
                        claude, workspace, path, task, context_files, cancelled, status,
                    );
                    match result {
                        Ok(s) => {
                            println!("[ai_system]   {}", s);
                            format!("✓ created {}", path)
                        }
                        Err(e) => {
                            println!("[ai_system]   new_file error: {}", e);
                            any_failed = true;
                            format!("✗ {} — {}", path, e)
                        }
                    }
                }
                PlanStep::Analyzer { .. } => {
                    let (had_err, diag) = run_rust_analyzer_split(workspace);
                    println!("[ai_system]   {}", diag);
                    if had_err {
                        let n = diag.matches("[error]").count();
                        format!("⚠ cargo: {} error(s)", n)
                    } else {
                        "✓ cargo check clean".to_string()
                    }
                }
            };
            lines.push(outcome);

            // Auto-verify after any step that touched code or files.
            let should_verify = matches!(step, PlanStep::Shell { .. } | PlanStep::Code { .. } | PlanStep::NewFile { .. });
            if !should_verify { continue; }

            for attempt in 0..MAX_VERIFY_RETRIES {
                check_cancelled(cancelled)?;
                set_status(status, &format!("verifying (attempt {})…", attempt + 1));
                let (had_errors, diag) = run_rust_analyzer_split(workspace);
                if !had_errors {
                    if attempt > 0 {
                        lines.push(format!("  ✓ fixed after {} retry(s)", attempt));
                    }
                    break;
                }
                // Only feed [error] lines to the fixer — warnings from the
                // existing codebase aren't this step's job.
                let errors_only: String = diag.lines()
                    .filter(|l| l.contains("[error]"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let n_errs = diag.matches("[error]").count();
                println!("[ai_system]   {} cargo error(s) — auto-fixing\n{}", n_errs, errors_only);

                set_status(status, "GPT attempting auto-fix…");
                let fix_task = format!(
                    "The previous step caused these cargo errors. Patch the relevant files to fix them. \
                     Only modify files inside the current workspace; never use absolute paths or `..`.\n\n{}",
                    errors_only
                );
                let fix_result = Self::run_gpt_coding(
                    gpt, &[], workspace,
                    &fix_task, &[], file_index,
                    cancelled, status,
                ).unwrap_or_else(|e| format!("(auto-fix error: {})", e));
                println!("[ai_system]   auto-fix result:\n{}", fix_result);

                if attempt + 1 == MAX_VERIFY_RETRIES {
                    lines.push(format!("  ⚠ {} cargo error(s) remain after auto-fix", n_errs));
                    any_failed = true;
                }
            }
        }

        set_status(status, "plan done.");
        let header = if any_failed {
            format!("Plan completed with issues ({} step(s)):", steps.len())
        } else {
            format!("Plan completed ({} step(s)):", steps.len())
        };
        Ok(format!("{}\n{}", header, lines.join("\n")))
    }

    // -----------------------------------------------------------------------
    //  GPT coding path (patches existing files)
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn run_gpt_coding(
        gpt:            &OpenAiClient,
        snapshot:       &[ChatMessage],
        workspace:      &Path,
        coding_task:    &str,
        relevant_files: &[String],
        file_index:     &[String],
        cancelled:      &AtomicBool,
        status:         &Mutex<String>,
    ) -> Result<String, String> {
        set_status(status, "loading files for GPT…");
        let mut file_context = String::new();
        let mut loaded: Vec<String> = Vec::new();
        for rel in relevant_files {
            if let Ok(text) = read_workspace_file(workspace, rel) {
                set_status(status, &format!("loading {}…", rel));
                file_context.push_str(&format!("\n### {}\n```rust\n{}\n```\n", rel, text));
                loaded.push(rel.clone());
            }
        }
        for rel in file_index {
            if !loaded.contains(rel) {
                if let Ok(text) = read_workspace_file(workspace, rel) {
                    file_context.push_str(&format!("\n### {}\n```rust\n{}\n```\n", rel, text));
                }
            }
        }

        check_cancelled(cancelled)?;

        let system = "You are an expert Rust programmer. Make ONLY the minimal changes needed to complete the task. NEVER rewrite an entire file. Return ONLY patch blocks in this exact format — no prose, no fenced code around the blocks:

@@file: src/relative/path.rs
@@find
<exact lines from the file to replace — must match character-for-character>
@@replace
<new lines>
@@end

Rules:
- One @@file..@@end block per logical change. Use multiple blocks for multiple files.
- @@find must be a unique, contiguous excerpt from the current file.
- If you need to insert code with no replacement, use the line immediately before the insertion as @@find and repeat it at the start of @@replace.
- If you genuinely cannot complete the task, respond with exactly: STUCK:<one sentence why>
- Do not include any text outside the patch blocks (or the STUCK line).";

        let prompt = if file_context.is_empty() {
            coding_task.to_string()
        } else {
            format!("{}\n\nCurrent file contents:\n{}", coding_task, file_context)
        };

        set_status(status, "GPT writing patches…");

        let mut msgs = snapshot.to_vec();
        msgs.push(ChatMessage { role: "system".into(), content: system.to_string() });
        msgs.push(ChatMessage { role: "user".into(),   content: prompt });

        let reply = gpt.complete(msgs)?;

        check_cancelled(cancelled)?;

        if reply.trim_start().starts_with("STUCK:") {
            let reason = reply.trim_start()
                .strip_prefix("STUCK:").unwrap_or("").trim().to_string();
            return Ok(format!("{}{}", CLAUDE_CONFIRM_PREFIX, reason));
        }

        let patches = parse_patches(&reply);
        set_status(status, &format!("applying {} patch(es)…", patches.len()));
        let (_ok, summary) = apply_patches(workspace, &patches);
        Ok(summary)
    }

    // -----------------------------------------------------------------------
    //  Claude path — escalation (existing files, full rewrite)
    // -----------------------------------------------------------------------

    fn run_claude_coding(
        claude:         &ClaudeClient,
        workspace:      &Path,
        coding_task:    &str,
        relevant_files: &[String],
        file_index:     &[String],
        cancelled:      &AtomicBool,
        status:         &Mutex<String>,
    ) -> Result<String, String> {
        set_status(status, "loading files…");
        let mut file_context = String::new();
        for rel in relevant_files {
            if let Ok(text) = read_workspace_file(workspace, rel) {
                file_context.push_str(&format!("\n### {}\n```rust\n{}\n```\n", rel, text));
            }
        }
        for rel in file_index {
            if !relevant_files.contains(rel) {
                if let Ok(text) = read_workspace_file(workspace, rel) {
                    file_context.push_str(&format!("\n### {}\n```rust\n{}\n```\n", rel, text));
                }
            }
        }

        check_cancelled(cancelled)?;

        let claude_system = "You are an expert Rust programmer. \
            Write clean, idiomatic, production-quality Rust. \
            Return ONLY the complete code file(s) in fenced code blocks, one block per file. \
            Each block MUST start with a comment line: // file: <relative-path> \
            Do not add explanations outside the code blocks.";

        let claude_prompt = if file_context.is_empty() {
            coding_task.to_string()
        } else {
            format!("{}\n\nRelevant files:\n{}", coding_task, file_context)
        };

        set_status(status, "asking Claude…");
        let code_reply = claude.complete(
            claude_system,
            vec![ClaudeMessage { role: "user".into(), content: claude_prompt }],
        )?;
        println!("[ai_system] Claude reply ({} chars):\n{}", code_reply.len(), code_reply);

        let saved = save_claude_blocks(workspace, &code_reply, relevant_files);
        if saved.is_empty() {
            Ok(format!(
                "Claude returned a {}-char reply but no file headers were detected. \
                 Check the console log for the raw output.",
                code_reply.len()
            ))
        } else {
            Ok(format!("Claude updated {} file(s):\n{}",
                saved.len(),
                saved.iter().map(|p| format!("  ✓ {}", p)).collect::<Vec<_>>().join("\n"),
            ))
        }
    }

    // -----------------------------------------------------------------------
    //  Claude path — new file from scratch
    // -----------------------------------------------------------------------

    fn run_claude_new_file(
        claude:        &ClaudeClient,
        workspace:     &Path,
        path:          &str,
        task:          &str,
        context_files: &[String],
        cancelled:     &AtomicBool,
        status:        &Mutex<String>,
    ) -> Result<String, String> {
        check_cancelled(cancelled)?;
        if path.trim().is_empty() {
            return Err("new_file: path is empty".into());
        }

        set_status(status, "loading context for Claude…");
        let mut ctx = String::new();
        for rel in context_files {
            if let Ok(text) = read_workspace_file(workspace, rel) {
                ctx.push_str(&format!("\n### {}\n```rust\n{}\n```\n", rel, text));
            }
        }

        let claude_system = "You are an expert Rust programmer. \
            Produce the COMPLETE contents of a brand-new source file. \
            Return ONLY a single fenced code block. No prose, no headings.";

        let prompt = if ctx.is_empty() {
            format!("Create a new file at `{}`.\n\n{}", path, task)
        } else {
            format!(
                "Create a new file at `{}`.\n\n{}\n\nContext from existing files (style and types to match):\n{}",
                path, task, ctx
            )
        };

        set_status(status, &format!("Claude writing {}…", path));
        let reply = claude.complete(
            claude_system,
            vec![ClaudeMessage { role: "user".into(), content: prompt }],
        )?;
        let code = extract_code(&reply);

        check_cancelled(cancelled)?;
        write_workspace_file(workspace, path, code)?;

        Ok(format!("✓ created {}  ({} bytes)", path, code.len()))
    }
}
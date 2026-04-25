//! Copilot-style chat panel with rounded boxes.
//!
//! Perf model
//! ==========
//!
//!   Event              | What runs                             | Allocates?
//!   -------------------|---------------------------------------|-----------
//!   scroll tick        | sync()                                | No
//!   window resize      | sync()                                | No (cache hit)
//!   add message        | rebuild_messages() then sync()        | Yes (once)
//!   first-ever build   | rebuild_messages() + rebuild_chrome() | Yes (once)
//!
//! Layout
//! ======
//!
//!   ┌─ outer container (x, y, w, h) ─────────────────────┐
//!   │  CONTAINER_PADDING                                  │
//!   │  ┌─ inner area ──────────────────────────────────┐  │
//!   │  │  message list (scrollable)                     │  │
//!   │  │  height = inner_h - INPUT_AREA_HEIGHT          │  │
//!   │  │          - MESSAGE_INPUT_GAP                   │  │
//!   │  ├─ MESSAGE_INPUT_GAP ───────────────────────────┤  │
//!   │  │  ┌─ input wrapper ──────────────────────────┐ │  │
//!   │  │  │  input field          [send/stop button]  │ │  │
//!   │  │  └─────────────────────────────────────────-─┘ │  │
//!   │  └────────────────────────────────────────────────┘  │
//!   │  CONTAINER_PADDING                                  │
//!   └─────────────────────────────────────────────────────┘

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc as StdArc, Mutex};

use quartz::{
    Align, Arc, Canvas, Color, Font, GameObject, Image, ScrollConfig, ScrollState,
    Shared, Text, Span,
    rounded_box, rounded_box_outline, load_image,
};

use crate::input_field::{InputField, InputFieldConfig, InputFieldHandle};
use crate::ai_system::{AiSystem, CLAUDE_CONFIRM_PREFIX, PLAN_CONFIRM_PREFIX};
use crate::theme::Theme;
use crate::code_highlight::{StyledRun, RunKind};
use crate::markdown_parser::parse_markdown;

// ---------------------------------------------------------------------------
//  Layout constants
// ---------------------------------------------------------------------------

const CONTAINER_PADDING:    f32 = 16.0;
const INPUT_AREA_HEIGHT:    f32 = 80.0;
const MESSAGE_INPUT_GAP:    f32 = 12.0;
const MESSAGE_SIDE_PAD:     f32 = 12.0;
const MESSAGE_TOP_PAD:      f32 = 12.0;
const MESSAGE_GAP:          f32 = 12.0;
const BUBBLE_PAD_X:         f32 = 14.0;
const BUBBLE_PAD_Y:         f32 = 10.0;
const BUBBLE_MAX_FRAC:      f32 = 0.82;
const MESSAGE_FONT_SIZE:    f32 = 15.0;
const BUBBLE_RADIUS:        f32 = 12.0;
const BUBBLE_BORDER_W:      f32 = 2.0;
const CONTAINER_RADIUS:     f32 = 12.0;
const CONTAINER_BORDER_W:   f32 = 2.0;
const INPUT_WRAPPER_PAD:    f32 = 6.0;
const SEND_BTN_SIZE:        f32 = 25.0;
const SEND_BTN_GAP:         f32 = 6.0;
const INPUT_WRAPPER_RADIUS: f32 = 10.0;
const INPUT_WRAPPER_BORDER: f32 = 2.0;
const WRAP_RELAYOUT_THRESHOLD: f32 = 32.0;

// ---------------------------------------------------------------------------
//  Pending confirmation kind
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingConfirm {
    None,
    /// `stuck` from the router OR `STUCK:` from GPT-code — both call escalate_to_claude().
    Claude,
    /// `plan` from the router — calls execute_plan() / dismiss_plan().
    Plan,
}

// ---------------------------------------------------------------------------
//  Message model
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum Role { User, Assistant }

#[derive(Clone, Debug)]
pub struct Message {
    pub role: Role,
    pub text: String,
}

// ---------------------------------------------------------------------------
//  Outline image cache
// ---------------------------------------------------------------------------

#[derive(Default)]
struct OutlineCache {
    entries: Vec<((u32, u32, u32, u32, u32), Image)>,
}

impl OutlineCache {
    fn get_or_make(
        &mut self,
        w: f32, h: f32, radius: f32, thickness: f32, color: Color,
    ) -> Image {
        let key = (
            w.round() as u32,
            h.round() as u32,
            (radius * 10.0).round() as u32,
            (thickness * 10.0).round() as u32,
            ((color.0 as u32) << 24)
                | ((color.1 as u32) << 16)
                | ((color.2 as u32) << 8)
                |  (color.3 as u32),
        );
        if let Some((_, img)) = self.entries.iter().find(|(k, _)| *k == key) {
            return img.clone();
        }
        let img = rounded_box_outline(w, h, radius, thickness, color);
        self.entries.push((key, img.clone()));
        if self.entries.len() > 128 {
            let drop_n = self.entries.len() - 128;
            self.entries.drain(0..drop_n);
        }
        img
    }
}

// ---------------------------------------------------------------------------
//  Per-message record
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct MsgSlot {
    is_user:         bool,
    bubble_y:        f32,
    bubble_dx:       f32,
    bubble_w:        f32,
    bubble_h:        f32,
    measured_wrap_w: f32,
}

// ---------------------------------------------------------------------------
//  Panel
// ---------------------------------------------------------------------------

pub struct ChatPanel {
    theme:       Theme,
    font_prose:  Arc<Font>,
    font_mono:   Arc<Font>,

    state:  Shared<PanelState>,
    scroll: Shared<ScrollState>,

    input:        Rc<RefCell<InputField>>,
    input_handle: InputFieldHandle,

    system: StdArc<Mutex<AiSystem>>,

    awaiting_reply:  bool,
    pending_confirm: PendingConfirm,

    outline_cache: RefCell<OutlineCache>,

    bubble_names:       Vec<String>,
    text_names:         Vec<String>,
    slots:              Vec<MsgSlot>,
    bg_name:            String,
    container_name:     String,
    input_wrapper_name: String,
    send_btn_name:      String,
    bg_built:           bool,

    last_layout_width: f32,

    img_send:     Option<Image>,
    img_not_send: Option<Image>,
    img_stop:     Option<Image>,

    /// Set by the input field's Enter callback. Drained in tick() so that
    /// Enter-key submits go through the same dispatch path as the Send
    /// button click — including pending-confirm handling. Without this,
    /// Enter would call AiSystem::submit() directly and bypass the
    /// yes/no confirmation flow.
    pending_submit: StdArc<Mutex<Option<String>>>,
}

struct PanelState {
    messages:       Vec<Message>,
    x: f32, y: f32, w: f32, h: f32,
    messages_dirty: bool,
    content_h:      f32,
    input_focused:  bool,
}

impl ChatPanel {
    pub fn new(
        theme:       Theme,
        font_prose:  Arc<Font>,
        font_mono:   Arc<Font>,
        system:      AiSystem,
        cv:          &mut Canvas,
    ) -> Self {
        let mut input = InputField::from_theme(
            "chat_input",
            InputFieldConfig {
                placeholder: "Ask a question... (Shift+Enter for newline)".into(),
                max_length:  4096,
                min_rows:    1,
                max_rows:    4,
                mono:        true,
                ..InputFieldConfig::default()
            },
            theme.clone(),
        );
        input.set_bounds(cv, 0.0, 0.0, 100.0, 60.0);
        let input_handle = input.handle();

        let seed = vec![Message {
            role: Role::Assistant,
            text: "Hi — I'm your AI assistant. Ask me anything.".into(),
        }];

        let state = Shared::new(PanelState {
            messages: seed,
            x: 0.0, y: 0.0, w: 0.0, h: 0.0,
            messages_dirty: true,
            content_h: 0.0,
            input_focused: true,
        });

        let scroll  = Shared::new(ScrollState::new(ScrollConfig::default()));
        let system  = StdArc::new(Mutex::new(system));
        let pending_submit: StdArc<Mutex<Option<String>>> = StdArc::new(Mutex::new(None));

        let img_send     = Some(load_image("./resources/ready_send.png"));
        let img_not_send = Some(load_image("./resources/not_send.png"));
        let img_stop     = Some(load_image("./resources/stop.png"));

        let panel = Self {
            theme,
            font_prose,
            font_mono,
            state: state.clone(),
            scroll: scroll.clone(),
            input: Rc::new(RefCell::new(input)),
            input_handle: input_handle.clone(),
            system: system.clone(),
            awaiting_reply:  false,
            pending_confirm: PendingConfirm::None,
            outline_cache: RefCell::new(OutlineCache::default()),
            bubble_names: Vec::new(),
            text_names:   Vec::new(),
            slots:        Vec::new(),
            bg_name:            "cp_bg".to_string(),
            container_name:     "cp_container".to_string(),
            input_wrapper_name: "cp_input_wrapper".to_string(),
            send_btn_name:      "cp_send_btn".to_string(),
            bg_built:           false,
            last_layout_width:  -1.0,
            img_send,
            img_not_send,
            img_stop,
            pending_submit: pending_submit.clone(),
        };

        // Wire up Enter-key submit. We DON'T submit directly here — instead
        // we queue the value and let tick() route it through the same path
        // as the Send button click (which knows about pending-confirms).
        {
            let handle_cb = input_handle.clone();
            let queue_cb  = pending_submit.clone();

            input_handle.on_submit(move |_cv, value| {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() { return; }
                handle_cb.set_value("");
                *queue_cb.lock().unwrap() = Some(trimmed);
            });
        }

        input_handle.focus();
        panel
    }

    pub fn input_handle(&self) -> InputFieldHandle { self.input_handle.clone() }

    // -----------------------------------------------------------------------
    //  Layout helpers
    // -----------------------------------------------------------------------

    fn inner_rect(x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let ix = x + CONTAINER_PADDING;
        let iy = y + CONTAINER_PADDING;
        let iw = (w - CONTAINER_PADDING * 2.0).max(0.0);
        let ih = (h - CONTAINER_PADDING * 2.0).max(0.0);
        (ix, iy, iw, ih)
    }

    fn message_rect(x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let (ix, iy, iw, ih) = Self::inner_rect(x, y, w, h);
        let msg_h = (ih - INPUT_AREA_HEIGHT - MESSAGE_INPUT_GAP).max(0.0);
        (ix, iy, iw, msg_h)
    }

    fn input_field_rect(x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let (ix, iy, iw, ih) = Self::inner_rect(x, y, w, h);
        let field_x = ix + INPUT_WRAPPER_PAD;
        let field_y = iy + ih - INPUT_AREA_HEIGHT + INPUT_WRAPPER_PAD;
        let field_w = (iw - INPUT_WRAPPER_PAD * 2.0 - SEND_BTN_SIZE - SEND_BTN_GAP).max(0.0);
        let field_h = (INPUT_AREA_HEIGHT - INPUT_WRAPPER_PAD * 2.0).max(0.0);
        (field_x, field_y, field_w, field_h)
    }

    fn live_wrapper_rect(&self) -> (f32, f32, f32, f32) {
        let (fx, fy, fw, fh) = self.input_handle.current_bounds();
        let wx = fx - INPUT_WRAPPER_PAD;
        let wy = fy - INPUT_WRAPPER_PAD;
        let ww = fw + INPUT_WRAPPER_PAD * 2.0 + SEND_BTN_SIZE + SEND_BTN_GAP;
        let wh = fh + INPUT_WRAPPER_PAD * 2.0;
        (wx, wy, ww, wh)
    }

    fn live_send_btn_rect(&self) -> (f32, f32, f32, f32) {
        let (wx, wy, ww, wh) = self.live_wrapper_rect();
        let btn_x = wx + ww - INPUT_WRAPPER_PAD - SEND_BTN_SIZE;
        let btn_y = wy + (wh - SEND_BTN_SIZE) * 0.5;
        (btn_x, btn_y, SEND_BTN_SIZE, SEND_BTN_SIZE)
    }

    fn wrap_width(mw: f32) -> f32 {
        let usable_w    = (mw - MESSAGE_SIDE_PAD * 2.0).max(0.0);
        let bubble_max_w = (usable_w * BUBBLE_MAX_FRAC).max(120.0);
        (bubble_max_w - BUBBLE_PAD_X * 2.0).max(1.0)
    }

    // -----------------------------------------------------------------------
    //  Public driver methods
    // -----------------------------------------------------------------------

    pub fn set_bounds(&mut self, cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32) {
        let bounds_changed = {
            let s = self.state.get();
            s.x != x || s.y != y || s.w != w || s.h != h
        };
        if !bounds_changed { return; }

        { let mut s = self.state.get_mut(); s.x = x; s.y = y; s.w = w; s.h = h; }

        let (ix, iy, iw, ih) = Self::input_field_rect(x, y, w, h);
        self.input.borrow_mut().set_bounds(cv, ix, iy, iw, ih);

        if !self.bg_built { self.build_chrome(cv); }

        if self.slots.is_empty() || self.state.get().messages_dirty {
            self.rebuild_messages(cv);
        } else {
            self.maybe_rebuild_text_for_width(cv);
        }

        self.sync(cv);
    }

    pub fn tick(&mut self, cv: &mut Canvas) {
        // Drain any Enter-key submission. Routed through the same dispatch
        // as the Send button so pending confirms are honoured.
        let queued = self.pending_submit.lock().unwrap().take();
        if let Some(text) = queued {
            if self.awaiting_reply {
                // Mid-flight — ignore the submit; the user can press Stop.
            } else {
                self.dispatch_user_text(text);
            }
        }

        // Live status updates
        if self.awaiting_reply {
            let status_opt = self.system.lock().unwrap().poll_status();
            if let Some(status_text) = status_opt {
                let mut s = self.state.get_mut();
                if let Some(last) = s.messages.last_mut() {
                    if matches!(last.role, Role::Assistant) {
                        last.text = status_text;
                        s.messages_dirty = true;
                    }
                }
            }
        }

        // Poll for completed reply
        let completed = self.system.lock().unwrap().poll_reply();

        if let Some(result) = completed {
            self.awaiting_reply = false;
            self.system.lock().unwrap().clear_status();

            match result {
                Ok(text) if text.starts_with(CLAUDE_CONFIRM_PREFIX) => {
                    let reason = text.strip_prefix(CLAUDE_CONFIRM_PREFIX).unwrap_or("").trim().to_string();
                    let prompt = if reason.is_empty() {
                        "GPT couldn't complete this. Use Claude instead? (yes/no)".to_string()
                    } else {
                        format!("GPT got stuck: {}\nUse Claude instead? (yes/no)", reason)
                    };
                    self.replace_last_assistant(prompt);
                    self.pending_confirm = PendingConfirm::Claude;
                }
                Ok(text) if text.starts_with(PLAN_CONFIRM_PREFIX) => {
                    let body = text.strip_prefix(PLAN_CONFIRM_PREFIX).unwrap_or("").to_string();
                    self.replace_last_assistant(body);
                    self.pending_confirm = PendingConfirm::Plan;
                }
                Ok(text) => {
                    self.replace_last_assistant(text);
                }
                Err(e) => {
                    self.replace_last_assistant(format!("⚠ Error: {}", e));
                }
            }
        }

        // Sync awaiting_reply with system busy
        {
            let busy = self.system.lock().unwrap().busy;
            self.awaiting_reply = busy;
        }

        let input_now_focused = self.input_handle.is_focused();
        {
            let mut s = self.state.get_mut();
            if s.input_focused != input_now_focused {
                s.input_focused = input_now_focused;
            }
        }

        let scroll_moved = {
            let before = self.scroll.get().offset_y();
            self.scroll.get_mut().tick();
            let after  = self.scroll.get().offset_y();
            (after - before).abs() > 0.01
        };

        let messages_dirty = self.state.get().messages_dirty;
        if messages_dirty { self.rebuild_messages(cv); }
        if scroll_moved || messages_dirty { self.sync(cv); }

        self.sync_input_chrome(cv);
        self.input.borrow_mut().tick(cv);
    }

    /// Split a long message into chunks if it exceeds MAX_MESSAGE_CHARS.
    /// Each chunk becomes a separate Message bubble. This works around
    /// Quartz Text renderer limits on very long content.
    fn chunk_message(text: String, role: Role) -> Vec<Message> {
        const MAX_MESSAGE_CHARS: usize = 3000;
        if text.len() <= MAX_MESSAGE_CHARS {
            return vec![Message { role, text }];
        }

        let mut chunks = Vec::new();
        let mut rest = text.as_str();

        while !rest.is_empty() {
            let end = if rest.len() <= MAX_MESSAGE_CHARS {
                rest.len()
            } else {
                // Try to break at a newline near the limit.
                let cut = rest[..MAX_MESSAGE_CHARS]
                    .rfind('\n')
                    .unwrap_or(MAX_MESSAGE_CHARS);
                cut
            };
            chunks.push(Message {
                role: role.clone(),
                text: rest[..end].to_string(),
            });
            rest = &rest[end..].trim_start();
        }

        chunks
    }

    fn replace_last_assistant(&mut self, new_text: String) {
        let mut s = self.state.get_mut();
        // Remove last message if it's an assistant placeholder.
        if let Some(last) = s.messages.last() {
            if matches!(last.role, Role::Assistant) {
                s.messages.pop();
            }
        }
        // Push chunked messages.
        let chunks = Self::chunk_message(new_text, Role::Assistant);
        s.messages.extend(chunks);
        s.messages_dirty = true;
    }

    /// Convert tokenized runs into a Vec<Span>, picking the right font
    /// per run (prose uses JetBrainsMono-Bold, code uses JetBrainsMono-Regular).
    fn build_spans(&self, runs: &[StyledRun], line_h: f32) -> Vec<Span> {
        let mut spans: Vec<Span> = Vec::with_capacity(runs.len());
        for run in runs {
            let font = match run.kind {
                RunKind::Prose => self.font_prose.clone(),
                RunKind::Code  => self.font_mono.clone(),
            };
            spans.push(Span::new(
                run.text.clone(),
                MESSAGE_FONT_SIZE,
                Some(line_h),
                font,
                run.color,
                0.0,
            ));
        }
        spans
    }

    pub fn on_mouse_move(&mut self, cv: &mut Canvas, pos: (f32, f32)) {
        self.input.borrow_mut().on_mouse_move(cv, pos);
    }

    pub fn on_mouse_down(&mut self, cv: &mut Canvas, pos: (f32, f32)) {
        let (bx, by, bw, bh) = self.live_send_btn_rect();
        let (px, py) = pos;
        if px >= bx && px <= bx + bw && py >= by && py <= by + bh {
            self.on_send_btn_clicked(cv);
            return;
        }
        self.input.borrow_mut().on_mouse_down(cv, pos);
    }

    pub fn on_scroll(&mut self, cv: &mut Canvas, delta: (f32, f32), pos: (f32, f32)) {
        let (x, y, w, h) = { let s = self.state.get(); (s.x, s.y, s.w, s.h) };
        let (mx, my, mw, mh) = Self::message_rect(x, y, w, h);
        let (wx, wy, ww, wh) = self.live_wrapper_rect();

        if pos.0 >= wx && pos.0 <= wx + ww && pos.1 >= wy && pos.1 <= wy + wh {
            self.input.borrow_mut().on_scroll(cv, delta, pos);
            return;
        }
        if pos.0 >= mx && pos.0 <= mx + mw && pos.1 >= my && pos.1 <= my + mh {
            self.scroll.get_mut().push_y(delta.1);
        }
    }

    pub fn on_key(&mut self, cv: &mut Canvas, key: &str) {
        self.input.borrow_mut().on_key(cv, key);
    }

    // -----------------------------------------------------------------------
    //  Send / stop button
    // -----------------------------------------------------------------------

    fn on_send_btn_clicked(&mut self, _cv: &mut Canvas) {
        if self.awaiting_reply {
            // ── STOP ──────────────────────────────────────────────────────
            self.system.lock().unwrap().cancel();
            self.system.lock().unwrap().clear_status();
            self.awaiting_reply = false;

            {
                let mut s = self.state.get_mut();
                if let Some(last) = s.messages.last_mut() {
                    if matches!(last.role, Role::Assistant) {
                        let is_placeholder = !last.text.starts_with("```")
                            && last.text.len() < 120;
                        if is_placeholder {
                            last.text = "*(request cancelled)*".into();
                        }
                    }
                }
                s.messages_dirty = true;
            }
            return;
        }

        // Read the field, clear it, and dispatch.
        let value = self.input_handle.value();
        let trimmed = value.trim().to_string();
        if trimmed.is_empty() { return; }
        self.input_handle.set_value("");
        self.dispatch_user_text(trimmed);
    }

    /// Single dispatch path for any user-submitted string. Routes through
    /// pending-confirm handling first, then falls through to a normal submit.
    /// Called by both the Send button and the Enter-key queue drain.
    fn dispatch_user_text(&mut self, trimmed: String) {
        if trimmed.is_empty() { return; }

        // ── Pending confirm (Claude or Plan) ──────────────────────────────
        if self.pending_confirm != PendingConfirm::None {
            let kind   = self.pending_confirm;
            let answer = trimmed.to_lowercase();
            self.pending_confirm = PendingConfirm::None;

            {
                let mut s = self.state.get_mut();
                s.messages.push(Message { role: Role::User, text: trimmed.clone() });
                s.messages_dirty = true;
            }

            let said_yes = answer.starts_with('y');

            match (kind, said_yes) {
                (PendingConfirm::Claude, true) => {
                    {
                        let mut s = self.state.get_mut();
                        s.messages.push(Message { role: Role::Assistant, text: "asking Claude…".into() });
                        s.messages_dirty = true;
                    }
                    self.scroll.get_mut().push_y(-100_000.0);
                    self.awaiting_reply = true;
                    self.system.lock().unwrap().escalate_to_claude();
                }
                (PendingConfirm::Claude, false) => {
                    self.system.lock().unwrap().dismiss_escalation();
                    let mut s = self.state.get_mut();
                    s.messages.push(Message { role: Role::Assistant, text: "OK, cancelled.".into() });
                    s.messages_dirty = true;
                }
                (PendingConfirm::Plan, true) => {
                    {
                        let mut s = self.state.get_mut();
                        s.messages.push(Message { role: Role::Assistant, text: "executing plan…".into() });
                        s.messages_dirty = true;
                    }
                    self.scroll.get_mut().push_y(-100_000.0);
                    self.awaiting_reply = true;
                    self.system.lock().unwrap().execute_plan();
                }
                (PendingConfirm::Plan, false) => {
                    self.system.lock().unwrap().dismiss_plan();
                    let mut s = self.state.get_mut();
                    s.messages.push(Message { role: Role::Assistant, text: "Plan dismissed.".into() });
                    s.messages_dirty = true;
                }
                (PendingConfirm::None, _) => unreachable!(),
            }
            return;
        }

        // ── Normal submit ─────────────────────────────────────────────────
        {
            let mut s = self.state.get_mut();
            s.messages.push(Message { role: Role::User,      text: trimmed.clone() });
            s.messages.push(Message { role: Role::Assistant, text: "thinking…".into() });
            s.messages_dirty = true;
        }
        self.scroll.get_mut().push_y(-100_000.0);

        self.awaiting_reply = true;
        self.system.lock().unwrap().submit(trimmed);
    }

    // -----------------------------------------------------------------------
    //  Build ONCE: chrome
    // -----------------------------------------------------------------------

    fn build_chrome(&mut self, cv: &mut Canvas) {
        let theme = self.theme.clone();

        {
            let bg = rounded_box(1.0, 1.0, CONTAINER_RADIUS, theme.colors.surface);
            let mut obj = GameObject::build(&self.bg_name)
                .position(-10000.0, -10000.0).size(1.0, 1.0).layer(5).finish();
            obj.set_drawable(Box::new(bg));
            cv.add_game_object(self.bg_name.clone(), obj);
        }
        {
            let outline = self.outline_cache.borrow_mut().get_or_make(
                1.0, 1.0, CONTAINER_RADIUS, CONTAINER_BORDER_W, Color(80, 80, 80, 255),
            );
            let mut obj = GameObject::build(&self.container_name)
                .position(-10000.0, -10000.0).size(1.0, 1.0).layer(6).finish();
            obj.set_drawable(Box::new(outline));
            cv.add_game_object(self.container_name.clone(), obj);
        }
        {
            let outline = self.outline_cache.borrow_mut().get_or_make(
                1.0, 1.0, INPUT_WRAPPER_RADIUS, INPUT_WRAPPER_BORDER, Color(100, 100, 100, 255),
            );
            let mut obj = GameObject::build(&self.input_wrapper_name)
                .position(-10000.0, -10000.0).size(1.0, 1.0).layer(7).finish();
            obj.set_drawable(Box::new(outline));
            cv.add_game_object(self.input_wrapper_name.clone(), obj);
        }
        {
            let mut obj = GameObject::build(&self.send_btn_name)
                .position(-10000.0, -10000.0)
                .size(SEND_BTN_SIZE, SEND_BTN_SIZE)
                .layer(10)
                .finish();
            if let Some(img) = &self.img_send {
                obj.set_drawable(Box::new(img.clone()));
            } else {
                obj.set_tint(Color(220, 220, 220, 200));
            }
            cv.add_game_object(self.send_btn_name.clone(), obj);
        }

        self.bg_built = true;
    }

    fn sync_input_chrome(&mut self, cv: &mut Canvas) {
        if !self.bg_built { return; }

        let input_focused = self.state.get().input_focused;
        let awaiting      = self.awaiting_reply;

        let (wx, wy, ww, wh) = self.live_wrapper_rect();

        let border_color = if input_focused {
            Color(255, 255, 255, 255)
        } else {
            Color(100, 100, 100, 255)
        };

        let wrapper_outline = self.outline_cache.borrow_mut().get_or_make(
            ww, wh, INPUT_WRAPPER_RADIUS, INPUT_WRAPPER_BORDER, border_color,
        );
        if let Some(obj) = cv.get_game_object_mut(&self.input_wrapper_name) {
            obj.position = (wx, wy);
            obj.size     = (ww, wh);
            obj.set_drawable(Box::new(wrapper_outline));
        }

        let (bx, by, bw, bh) = self.live_send_btn_rect();
        if let Some(obj) = cv.get_game_object_mut(&self.send_btn_name) {
            obj.position = (bx, by);
            obj.size     = (bw, bh);

            let has_text = !self.input_handle.value().trim().is_empty();

            let img_opt = if awaiting {
                &self.img_stop
            } else if has_text {
                &self.img_send
            } else {
                &self.img_not_send
            };

            match img_opt {
                Some(img) => obj.set_drawable(Box::new(img.clone())),
                None => {
                    let c = if awaiting {
                        Color(255, 120, 50, 220)
                    } else if has_text {
                        Color(220, 220, 220, 200)
                    } else {
                        Color(120, 120, 120, 160)
                    };
                    obj.set_tint(c);
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    //  Rebuild messages
    // -----------------------------------------------------------------------

    fn rebuild_messages(&mut self, cv: &mut Canvas) {
        for n in self.bubble_names.drain(..) { cv.remove_game_object(&n); }
        for n in self.text_names.drain(..)   { cv.remove_game_object(&n); }
        self.slots.clear();

        let (x, y, w, h) = { let s = self.state.get(); (s.x, s.y, s.w, s.h) };
        let (mx, my, mw, mh) = Self::message_rect(x, y, w, h);
        if mw <= 0.0 || mh <= 0.0 {
            let mut s = self.state.get_mut();
            s.messages_dirty = false;
            s.content_h = 0.0;
            return;
        }

        let text_max_w = Self::wrap_width(mw);
        let line_h     = (MESSAGE_FONT_SIZE * 1.45).round();
        let messages: Vec<Message> = self.state.get().messages.clone();

        self.bubble_names.reserve(messages.len());
        self.text_names.reserve(messages.len());
        self.slots.reserve(messages.len());

        let mut cursor_y = MESSAGE_TOP_PAD;
        for (idx, m) in messages.iter().enumerate() {
            let is_user = matches!(m.role, Role::User);

            // Tokenize the message into styled runs once, then build a Vec<Span>
            // from those runs. Each run picks its font (prose / bold / mono)
            // based on its kind. We reuse the same spans for the measurement
            // pass and the final render.
            let runs = parse_markdown(&m.text, is_user);
            let spans = self.build_spans(&runs, line_h);

            let measured = Text::new(
                spans.clone(),
                Some(text_max_w), Align::Left, None,
            );
            let (tw, th) = measured.size();
            let text_w = tw.min(text_max_w);
            let text_h = th;

            let (bubble_w, bubble_h) = if is_user {
                (text_w + BUBBLE_PAD_X * 2.0, text_h + BUBBLE_PAD_Y * 2.0)
            } else {
                (text_w, text_h)
            };

            let bubble_dx = if is_user {
                mw - MESSAGE_SIDE_PAD - bubble_w
            } else {
                MESSAGE_SIDE_PAD
            };

            let bname = format!("cp_msg_{}_b", idx);
            let tname = format!("cp_msg_{}_t", idx);

            if is_user {
                let bubble_img = self.outline_cache.borrow_mut().get_or_make(
                    bubble_w, bubble_h, BUBBLE_RADIUS, BUBBLE_BORDER_W, Color(255,255,255,255),
                );
                let mut bobj = GameObject::build(&bname)
                    .position(-10000.0, -10000.0)
                    .size(bubble_w, bubble_h)
                    .layer(8)
                    .clip().clip_origin(mx, my).clip_size(mw, mh)
                    .finish();
                bobj.set_drawable(Box::new(bubble_img));
                cv.add_game_object(bname.clone(), bobj);
            }

            let text = Text::new(
                spans,
                Some(text_w), Align::Left, None,
            );
            let mut tobj = GameObject::build(&tname)
                .position(-10000.0, -10000.0)
                .size(text_w, text_h)
                .layer(9)
                .clip().clip_origin(mx, my).clip_size(mw, mh)
                .finish();
            tobj.set_drawable(Box::new(text));
            cv.add_game_object(tname.clone(), tobj);

            self.bubble_names.push(bname);
            self.text_names.push(tname);
            self.slots.push(MsgSlot {
                is_user, bubble_y: cursor_y, bubble_dx, bubble_w, bubble_h,
                measured_wrap_w: text_max_w,
            });

            cursor_y += bubble_h + MESSAGE_GAP;
        }

        let content_h = if self.slots.is_empty() {
            MESSAGE_TOP_PAD * 2.0
        } else {
            cursor_y - MESSAGE_GAP + MESSAGE_TOP_PAD
        };

        self.last_layout_width = mw;
        {
            let mut s = self.state.get_mut();
            s.content_h      = content_h;
            s.messages_dirty = false;
        }
    }

    fn maybe_rebuild_text_for_width(&mut self, cv: &mut Canvas) {
        let (x, y, w, h) = { let s = self.state.get(); (s.x, s.y, s.w, s.h) };
        let (_mx, _my, mw, _mh) = Self::message_rect(x, y, w, h);
        if mw <= 0.0 { return; }
        if (mw - self.last_layout_width).abs() >= WRAP_RELAYOUT_THRESHOLD {
            self.state.get_mut().messages_dirty = true;
            self.rebuild_messages(cv);
        }
    }

    // -----------------------------------------------------------------------
    //  Hot path
    // -----------------------------------------------------------------------

    fn sync(&mut self, cv: &mut Canvas) {
        let (x, y, w, h) = { let s = self.state.get(); (s.x, s.y, s.w, s.h) };
        let (mx, my, mw, mh) = Self::message_rect(x, y, w, h);
        if w <= 0.0 || h <= 0.0 { return; }

        if self.bg_built {
            {
                let bg_img = rounded_box(w, h, CONTAINER_RADIUS, self.theme.colors.surface);
                if let Some(obj) = cv.get_game_object_mut(&self.bg_name) {
                    obj.position = (x, y);
                    obj.size     = (w, h);
                    obj.set_drawable(Box::new(bg_img));
                }
            }
            {
                let outline = self.outline_cache.borrow_mut().get_or_make(
                    w, h, CONTAINER_RADIUS, CONTAINER_BORDER_W, Color(80, 80, 80, 255),
                );
                if let Some(obj) = cv.get_game_object_mut(&self.container_name) {
                    obj.position = (x, y);
                    obj.size     = (w, h);
                    obj.set_drawable(Box::new(outline));
                }
            }
        }

        if mw <= 0.0 || mh <= 0.0 { return; }

        {
            let content_h = self.state.get().content_h;
            let mut ss = self.scroll.get_mut();
            ss.set_content_size(mw, content_h);
            ss.set_viewport_size(mw, mh);
            let ox = ss.offset_x();
            let oy = ss.offset_y();
            ss.jump_to(ox, oy);
        }
        let scroll_y = self.scroll.get().offset_y();

        for i in 0..self.slots.len() {
            let mut slot = self.slots[i];
            if slot.is_user {
                slot.bubble_dx = mw - MESSAGE_SIDE_PAD - slot.bubble_w;
                self.slots[i].bubble_dx = slot.bubble_dx;
            }

            let screen_x = mx + slot.bubble_dx;
            let screen_y = my + slot.bubble_y - scroll_y;

            if slot.is_user {
                if let Some(obj) = cv.get_game_object_mut(&self.bubble_names[i]) {
                    obj.position = (screen_x, screen_y);
                    obj.set_clip_origin(Some((mx, my)));
                    obj.set_clip_size(Some((mw, mh)));
                }
            }

            let (tx, ty) = if slot.is_user {
                (screen_x + BUBBLE_PAD_X, screen_y + BUBBLE_PAD_Y)
            } else {
                (screen_x, screen_y)
            };
            if let Some(obj) = cv.get_game_object_mut(&self.text_names[i]) {
                obj.position = (tx, ty);
                obj.set_clip_origin(Some((mx, my)));
                obj.set_clip_size(Some((mw, mh)));
            }
        }
    }
}
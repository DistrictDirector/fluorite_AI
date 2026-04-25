//! Standalone themed multi-line text input field.
//!
//! Drop into any quartz/ramp app. Depends only on quartz + the local
//! `theme` module — no fluorite, no window manager.
//!
//! ```ignore
//! mod theme;
//! mod input_field;
//!
//! use theme::Theme;
//! use input_field::{InputField, InputFieldConfig, key_to_string};
//!
//! let mut field = InputField::from_theme(
//!     "chat",
//!     InputFieldConfig { min_rows: 1, max_rows: 5, ..Default::default() },
//!     theme.clone(),
//! );
//! field.set_bounds(cv, 200.0, 200.0, 560.0, 260.0);
//!
//! // Wire canvas callbacks:
//! //   cv.on_mouse_press(|cv, _b, p| field.on_mouse_down(cv, p))
//! //   cv.on_mouse_move (|cv, p|     field.on_mouse_move(cv, p))
//! //   cv.on_mouse_scroll(|cv, d|    field.on_scroll(cv, d, cv.mouse_position().unwrap_or_default()))
//! //   cv.on_key_press  (|cv, k|     if let Some(n) = key_to_string(k) { field.on_key(cv, &n) })
//! //   cv.on_update     (|cv|        field.tick(cv))
//! ```
//!
//! Features:
//! - Blinking cursor, horizontal + vertical scroll, placeholder, password mode.
//! - `on_change` and `on_submit` callbacks.
//! - Home/End/arrow keys, PageUp/PageDown.
//! - Multi-line auto-grow from `min_rows` to `max_rows`; beyond that, scrolls.
//! - **Shift+Enter** inserts a newline, plain **Enter** submits.
//! - Wheel scroll inside the field scrolls the visible rows.

use std::cell::RefCell;
use std::rc::Rc;

use quartz::{
    Align, Arc, Canvas, Color, Font, GameObject, ScrollConfig, ScrollState, Shared,
};
use quartz::{Key, NamedKey};

use crate::theme::Theme;

// ---------------------------------------------------------------------------
//  Local helpers
// ---------------------------------------------------------------------------

fn point_in_rect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32) -> bool {
    px >= x && px <= x + w && py >= y && py <= y + h
}

fn with_alpha(c: Color, alpha: f32) -> Color {
    let a = (c.3 as f32 * alpha.clamp(0.0, 1.0)).round() as u8;
    Color(c.0, c.1, c.2, a)
}

// ---------------------------------------------------------------------------
//  Configuration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct InputFieldConfig {
    pub placeholder:    String,
    pub initial:        String,
    pub password:       bool,
    pub mask_char:      char,
    /// Max total characters across all lines. 0 = unlimited. Newlines count as 1.
    pub max_length:     usize,
    pub font_size:      Option<f32>,
    pub mono:           bool,
    pub focusable:      bool,
    /// Minimum visible rows (field height floor). Default 1.
    pub min_rows:       usize,
    /// Maximum visible rows before scrolling kicks in. Default 1 = single-line.
    /// Set e.g. 5 to allow auto-grow up to 5 rows.
    pub max_rows:       usize,
}

impl Default for InputFieldConfig {
    fn default() -> Self {
        Self {
            placeholder: String::new(),
            initial:     String::new(),
            password:    false,
            mask_char:   '•',
            max_length:  0,
            font_size:   None,
            mono:        false,
            focusable:   true,
            min_rows:    1,
            max_rows:    1,
        }
    }
}

// ---------------------------------------------------------------------------
//  Handle
// ---------------------------------------------------------------------------

type ChangeCb = Rc<RefCell<dyn FnMut(&mut Canvas, &str)>>;
type SubmitCb = Rc<RefCell<dyn FnMut(&mut Canvas, &str)>>;

#[derive(Clone)]
pub struct InputFieldHandle {
    state:     Shared<InputState>,
    on_change: Rc<RefCell<Option<ChangeCb>>>,
    on_submit: Rc<RefCell<Option<SubmitCb>>>,
}

impl InputFieldHandle {
    /// Full value with `\n` between lines.
    pub fn value(&self) -> String {
        let s = self.state.get();
        s.lines.iter()
            .map(|l| l.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn set_value(&self, v: &str) {
        let mut s = self.state.get_mut();
        s.lines = v.split('\n').map(|line| line.chars().collect()).collect();
        if s.lines.is_empty() { s.lines.push(Vec::new()); }
        s.cursor_row = s.lines.len() - 1;
        s.cursor_col = s.lines[s.cursor_row].len();
        s.selection_anchor = None;
        s.scroll_x = 0.0;
        s.dirty = true;
    }

    /// Returns the current drawn bounds of the field: (x, y, w, h).
    /// These are the inner content-box coordinates set by `set_bounds`.
    pub fn current_bounds(&self) -> (f32, f32, f32, f32) {
        let s = self.state.get();
        (s.bx, s.by, s.bw, s.bh)
    }

    pub fn focus(&self) { self.state.get_mut().focused = true; }
    pub fn blur(&self) {
        let mut s = self.state.get_mut();
        s.focused = false;
        s.selection_anchor = None;
    }
    pub fn is_focused(&self) -> bool { self.state.get().focused }

    pub fn on_change<F: FnMut(&mut Canvas, &str) + 'static>(&self, f: F) {
        *self.on_change.borrow_mut() = Some(Rc::new(RefCell::new(f)));
    }
    pub fn on_submit<F: FnMut(&mut Canvas, &str) + 'static>(&self, f: F) {
        *self.on_submit.borrow_mut() = Some(Rc::new(RefCell::new(f)));
    }
}

// ---------------------------------------------------------------------------
//  Internal state
// ---------------------------------------------------------------------------

struct InputState {
    lines:             Vec<Vec<char>>,
    cursor_row:        usize,
    cursor_col:        usize,
    selection_anchor:  Option<(usize, usize)>,
    scroll_x:          f32,
    focused:           bool,
    blink_phase:       f32,
    dirty:             bool,
    hover:             bool,
    /// Outer box bounds on the canvas.
    bx: f32, by: f32, bw: f32, bh: f32,
    /// Cached from the last `set_bounds` call so the field can grow into
    /// new rows without needing a fresh rect passed in.
    avail_h:           f32,
}

impl InputState {
    fn total_char_count(&self) -> usize {
        let line_chars: usize = self.lines.iter().map(|l| l.len()).sum();
        let newlines = self.lines.len().saturating_sub(1);
        line_chars + newlines
    }
}

// ---------------------------------------------------------------------------
//  InputField
// ---------------------------------------------------------------------------

pub struct InputField {
    id:            String,
    config:        InputFieldConfig,
    theme:         Theme,
    font:          Option<Arc<Font>>,
    state:         Shared<InputState>,
    scroll:        Shared<ScrollState>,
    on_change:     Rc<RefCell<Option<ChangeCb>>>,
    on_submit:     Rc<RefCell<Option<SubmitCb>>>,

    n_fill:    Option<String>,
    n_lines:   Vec<String>,
    n_cursor:  Option<String>,
}

impl InputField {
    pub fn new(id: &str, config: InputFieldConfig, theme: Theme, font: Arc<Font>) -> Self {
        let initial_lines: Vec<Vec<char>> = {
            let mut v: Vec<Vec<char>> = config.initial.split('\n').map(|l| l.chars().collect()).collect();
            if v.is_empty() { v.push(Vec::new()); }
            v
        };
        let cursor_row = initial_lines.len() - 1;
        let cursor_col = initial_lines[cursor_row].len();
        Self {
            id: id.to_string(),
            config,
            theme,
            font: Some(font),
            state: Shared::new(InputState {
                lines: initial_lines,
                cursor_row,
                cursor_col,
                selection_anchor: None,
                scroll_x: 0.0,
                focused: false,
                blink_phase: 0.0,
                dirty: true,
                hover: false,
                bx: 0.0, by: 0.0, bw: 0.0, bh: 0.0,
                avail_h: 0.0,
            }),
            scroll: Shared::new(ScrollState::new(ScrollConfig::default())),
            on_change: Rc::new(RefCell::new(None)),
            on_submit: Rc::new(RefCell::new(None)),
            n_fill: None, n_lines: Vec::new(), n_cursor: None,
        }
    }

    /// Construct using the font already installed on the theme.
    pub fn from_theme(id: &str, config: InputFieldConfig, theme: Theme) -> Self {
        let font = if config.mono {
            theme.fonts.mono().expect("Theme has no mono font set")
        } else {
            theme.fonts.ui().expect("Theme has no ui font set")
        };
        Self::new(id, config, theme, font)
    }

    pub fn handle(&self) -> InputFieldHandle {
        InputFieldHandle {
            state: self.state.clone(),
            on_change: self.on_change.clone(),
            on_submit: self.on_submit.clone(),
        }
    }

    pub fn set_theme(&mut self, cv: &mut Canvas, theme: Theme) {
        self.theme = theme;
        self.state.get_mut().dirty = true;
        self.repaint(cv);
    }

    // -----------------------------------------------------------------------
    //  Public driver methods
    // -----------------------------------------------------------------------

    /// Set the rectangle the field is allowed to draw within. The field
    /// chooses its own height inside that rectangle based on row count
    /// and the `min_rows` / `max_rows` settings, clamped to `h`.
    pub fn set_bounds(&mut self, cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32) {
        let theme = self.theme.clone();
        let pad_y = theme.metrics.pad_y;
        let pad_x = theme.metrics.pad_x;

        let desired_h = self.compute_desired_h(&theme);
        let floor_h = theme.metrics.input_height;
        let avail_h = (h - pad_y * 2.0).max(floor_h);
        let bh = desired_h.min(avail_h);

        let bx = x + pad_x;
        let by = y + pad_y;
        let bw = (w - pad_x * 2.0).max(0.0);

        {
            let mut s = self.state.get_mut();
            s.bx = bx; s.by = by; s.bw = bw; s.bh = bh;
            s.avail_h = h;
            s.dirty = true;
        }

        self.sync_scroll_bookkeeping();
        self.ensure_cursor_visible();
        self.repaint(cv);
    }

    pub fn tick(&mut self, cv: &mut Canvas) {
        let scroll_moved = {
            let before = self.scroll.get().offset_y();
            self.scroll.get_mut().tick();
            let after = self.scroll.get().offset_y();
            (after - before).abs() > 0.001
        };

        let blink_step = 1.0 / 60.0 * self.theme.metrics.cursor_blink_hz;
        let dirty = {
            let mut s = self.state.get_mut();
            let was_visible = s.blink_phase < 0.5;
            s.blink_phase = (s.blink_phase + blink_step) % 1.0;
            let is_visible = s.blink_phase < 0.5;
            let blink_changed = was_visible != is_visible;
            s.dirty || scroll_moved || (blink_changed && s.focused)
        };
        if dirty {
            self.state.get_mut().dirty = false;
            self.repaint(cv);
        }
    }

    /// Returns `true` when the press was inside the field.
    pub fn on_mouse_down(&mut self, _cv: &mut Canvas, pos: (f32, f32)) -> bool {
        let (bx, by, bw, bh) = { let s = self.state.get(); (s.bx, s.by, s.bw, s.bh) };
        if !point_in_rect(pos.0, pos.1, bx, by, bw, bh) {
            if self.config.focusable {
                self.state.get_mut().focused = false;
            }
            return false;
        }
        if !self.config.focusable { return false; }

        let pad_x = self.theme.metrics.pad_x;
        let pad_y = self.theme.metrics.pad_y;
        let cx = bx + pad_x;
        let cy = by + pad_y;
        let adv = self.char_adv();
        let lh = self.line_height();

        let scroll_x = { self.state.get().scroll_x };
        let scroll_y = { self.scroll.get().offset_y() };

        let rel_y = (pos.1 - cy) + scroll_y;
        let target_row = (rel_y / lh).floor() as isize;
        let total = self.total_rows() as isize;
        let row = target_row.clamp(0, (total - 1).max(0)) as usize;

        let rel_x = (pos.0 - cx) + scroll_x;
        let line_len = { self.state.get().lines[row].len() };
        let col_f = rel_x / adv;
        let col = (col_f.round() as isize).clamp(0, line_len as isize) as usize;

        {
            let mut s = self.state.get_mut();
            s.cursor_row = row;
            s.cursor_col = col;
            s.selection_anchor = None;
            s.focused = true;
            s.blink_phase = 0.0;
            s.dirty = true;
        }
        self.ensure_cursor_visible();
        true
    }

    pub fn on_mouse_move(&mut self, _cv: &mut Canvas, pos: (f32, f32)) {
        let (bx, by, bw, bh) = { let s = self.state.get(); (s.bx, s.by, s.bw, s.bh) };
        let hover = point_in_rect(pos.0, pos.1, bx, by, bw, bh);
        let mut s = self.state.get_mut();
        if s.hover != hover { s.hover = hover; s.dirty = true; }
    }

    pub fn on_scroll(&mut self, _cv: &mut Canvas, delta: (f32, f32), pos: (f32, f32)) {
        let (bx, by, bw, bh) = { let s = self.state.get(); (s.bx, s.by, s.bw, s.bh) };
        if !point_in_rect(pos.0, pos.1, bx, by, bw, bh) { return; }
        // Natural scrolling.
        self.scroll.get_mut().push_y(delta.1);
        self.state.get_mut().dirty = true;
    }

    pub fn on_key(&mut self, cv: &mut Canvas, key: &str) -> bool {
        if !{ self.state.get().focused } { return false; }

        let shift = cv.is_key_held(&Key::Named(NamedKey::Shift));
        let ctrl  = cv.is_key_held(&Key::Named(NamedKey::Control));
        if ctrl { return false; }

        let mut consumed = true;
        let mut changed = false;
        let mut submit = false;
        let multi_line = self.config.max_rows > 1;

        match key {
            "enter" => {
                if shift && multi_line {
                    if self.insert_newline() { changed = true; }
                } else {
                    submit = true;
                }
            }
            "backspace" => {
                // Inverted: deletes forward.
                let did = {
                    let mut s = self.state.get_mut();
                    let r = s.cursor_row;
                    let c = s.cursor_col;
                    if c < s.lines[r].len() {
                        s.lines[r].remove(c);
                        true
                    } else if r + 1 < s.lines.len() {
                        let next = s.lines.remove(r + 1);
                        s.lines[r].extend(next);
                        true
                    } else {
                        false
                    }
                };
                if did { changed = true; self.state.get_mut().dirty = true; }
            }
            "delete" => {
                // Inverted: deletes backward.
                let did = {
                    let mut s = self.state.get_mut();
                    if s.cursor_col > 0 {
                        let r = s.cursor_row;
                        let c = s.cursor_col - 1;
                        s.lines[r].remove(c);
                        s.cursor_col = c;
                        true
                    } else if s.cursor_row > 0 {
                        let r = s.cursor_row;
                        let merged = s.lines.remove(r);
                        let prev = &mut s.lines[r - 1];
                        let new_col = prev.len();
                        prev.extend(merged);
                        s.cursor_row = r - 1;
                        s.cursor_col = new_col;
                        true
                    } else {
                        false
                    }
                };
                if did { changed = true; self.state.get_mut().dirty = true; }
            }
            "left" => {
                let mut s = self.state.get_mut();
                s.selection_anchor = None;
                if s.cursor_col > 0 {
                    s.cursor_col -= 1;
                } else if s.cursor_row > 0 {
                    s.cursor_row -= 1;
                    s.cursor_col = s.lines[s.cursor_row].len();
                }
                s.dirty = true;
            }
            "right" => {
                let mut s = self.state.get_mut();
                s.selection_anchor = None;
                let line_len = s.lines[s.cursor_row].len();
                if s.cursor_col < line_len {
                    s.cursor_col += 1;
                } else if s.cursor_row + 1 < s.lines.len() {
                    s.cursor_row += 1;
                    s.cursor_col = 0;
                }
                s.dirty = true;
            }
            "up" => {
                let mut s = self.state.get_mut();
                s.selection_anchor = None;
                if s.cursor_row > 0 {
                    s.cursor_row -= 1;
                    s.cursor_col = s.cursor_col.min(s.lines[s.cursor_row].len());
                } else {
                    s.cursor_col = 0;
                }
                s.dirty = true;
            }
            "down" => {
                let mut s = self.state.get_mut();
                s.selection_anchor = None;
                if s.cursor_row + 1 < s.lines.len() {
                    s.cursor_row += 1;
                    s.cursor_col = s.cursor_col.min(s.lines[s.cursor_row].len());
                } else {
                    s.cursor_col = s.lines[s.cursor_row].len();
                }
                s.dirty = true;
            }
            "home" => {
                let mut s = self.state.get_mut();
                s.selection_anchor = None;
                s.cursor_col = 0;
                s.dirty = true;
            }
            "end" => {
                let mut s = self.state.get_mut();
                s.selection_anchor = None;
                s.cursor_col = s.lines[s.cursor_row].len();
                s.dirty = true;
            }
            "pageup" => {
                let rows = self.visible_rows().max(1);
                let mut s = self.state.get_mut();
                s.selection_anchor = None;
                s.cursor_row = s.cursor_row.saturating_sub(rows);
                s.cursor_col = s.cursor_col.min(s.lines[s.cursor_row].len());
                s.dirty = true;
            }
            "pagedown" => {
                let rows = self.visible_rows().max(1);
                let mut s = self.state.get_mut();
                s.selection_anchor = None;
                s.cursor_row = (s.cursor_row + rows).min(s.lines.len() - 1);
                s.cursor_col = s.cursor_col.min(s.lines[s.cursor_row].len());
                s.dirty = true;
            }
            "space" => {
                if self.insert_char(' ') { changed = true; }
            }
            other => {
                let mut chars = other.chars();
                let first = chars.next();
                let rest  = chars.next();
                if let (Some(c), None) = (first, rest) {
                    if !c.is_control() {
                        if self.insert_char(c) { changed = true; }
                    } else {
                        consumed = false;
                    }
                } else {
                    consumed = false;
                }
            }
        }

        if consumed {
            self.state.get_mut().blink_phase = 0.0;

            if changed {
                self.refit_height();
            }

            self.ensure_cursor_visible();
            self.repaint(cv);
            if changed { self.notify_change(cv); }
            if submit {
                if let Some(cb) = self.on_submit.borrow().as_ref().cloned() {
                    let value = self.value_snapshot();
                    (cb.borrow_mut())(cv, &value);
                }
            }
        }
        consumed
    }

    pub fn unmount(&mut self, cv: &mut Canvas) {
        if let Some(n) = &self.n_fill   { cv.remove_game_object(n); }
        if let Some(n) = &self.n_cursor { cv.remove_game_object(n); }
        for n in self.n_lines.drain(..) { cv.remove_game_object(&n); }
    }

    // -----------------------------------------------------------------------
    //  Internals
    // -----------------------------------------------------------------------

    fn font_size(&self) -> f32 {
        self.config.font_size.unwrap_or(self.theme.metrics.font_size)
    }

    fn line_height(&self) -> f32 {
        (self.font_size() * self.theme.metrics.line_height_mul).round()
    }

    fn char_adv(&self) -> f32 { self.font_size() * 0.6 }

    fn displayed_line(&self, row: usize) -> Vec<char> {
        let s = self.state.get();
        if self.config.password {
            std::iter::repeat(self.config.mask_char).take(s.lines[row].len()).collect()
        } else {
            s.lines[row].clone()
        }
    }

    fn total_rows(&self) -> usize { self.state.get().lines.len() }

    fn visible_rows(&self) -> usize {
        let s = self.state.get();
        let pad_y = self.theme.metrics.pad_y;
        let inner_h = (s.bh - pad_y * 2.0).max(0.0);
        let lh = self.line_height();
        if lh <= 0.0 { return 1; }
        ((inner_h / lh).floor() as usize).max(1)
    }

    fn compute_desired_h(&self, theme: &Theme) -> f32 {
        let pad_y = theme.metrics.pad_y;
        let lh = self.line_height();
        let min_rows = self.config.min_rows.max(1);
        let max_rows = self.config.max_rows.max(min_rows);
        let want_rows = self.total_rows().clamp(min_rows, max_rows);
        let natural_h = (want_rows as f32) * lh + pad_y * 2.0;
        natural_h.max(theme.metrics.input_height)
    }

    fn refit_height(&mut self) {
        let theme = self.theme.clone();
        let pad_y = theme.metrics.pad_y;
        let floor_h = theme.metrics.input_height;

        let desired_h = self.compute_desired_h(&theme);

        let avail_h = { self.state.get().avail_h };
        let cap = if avail_h > 0.0 { (avail_h - pad_y * 2.0).max(floor_h) } else { desired_h };
        let bh = desired_h.min(cap);

        {
            let mut s = self.state.get_mut();
            s.bh = bh;
            s.dirty = true;
        }
        self.sync_scroll_bookkeeping();
    }

    fn sync_scroll_bookkeeping(&self) {
        let pad_y = self.theme.metrics.pad_y;
        let (bw, bh) = { let s = self.state.get(); (s.bw, s.bh) };
        let total_content_h = (self.total_rows() as f32) * self.line_height();
        let viewport_h = (bh - pad_y * 2.0).max(0.0);
        let mut ss = self.scroll.get_mut();
        ss.set_content_size(bw, total_content_h);
        ss.set_viewport_size(bw, viewport_h);
        let ox = ss.offset_x();
        let oy = ss.offset_y();
        ss.jump_to(ox, oy);
    }

    fn ensure_cursor_visible(&self) {
        let pad_x = self.theme.metrics.pad_x;
        let pad_y = self.theme.metrics.pad_y;
        let (inner_w, inner_h, cur_row, cur_col) = {
            let s = self.state.get();
            let iw = (s.bw - pad_x * 2.0).max(0.0);
            let ih = (s.bh - pad_y * 2.0).max(0.0);
            (iw, ih, s.cursor_row, s.cursor_col)
        };
        let adv = self.char_adv();
        let lh = self.line_height();

        {
            let mut s = self.state.get_mut();
            let cursor_px = (cur_col as f32) * adv;
            if cursor_px - s.scroll_x < 0.0 {
                s.scroll_x = cursor_px;
            } else if cursor_px - s.scroll_x > inner_w - adv {
                s.scroll_x = (cursor_px - inner_w + adv).max(0.0);
            }
        }

        let cursor_top = (cur_row as f32) * lh;
        let cursor_bot = cursor_top + lh;
        let mut ss = self.scroll.get_mut();
        let mut off = ss.offset_y();
        if cursor_top < off {
            off = cursor_top;
        } else if cursor_bot > off + inner_h {
            off = cursor_bot - inner_h;
        }
        let ox = ss.offset_x();
        ss.jump_to(ox, off);
    }

    fn notify_change(&self, cv: &mut Canvas) {
        let value = self.value_snapshot();
        if let Some(cb) = self.on_change.borrow().as_ref().cloned() {
            (cb.borrow_mut())(cv, &value);
        }
    }

    fn value_snapshot(&self) -> String {
        let s = self.state.get();
        s.lines.iter()
            .map(|l| l.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn insert_char(&self, c: char) -> bool {
        let mut s = self.state.get_mut();
        let total = s.total_char_count();
        if self.config.max_length != 0 && total >= self.config.max_length { return false; }
        let row = s.cursor_row;
        let col = s.cursor_col;
        s.lines[row].insert(col, c);
        s.cursor_col = col + 1;
        s.dirty = true;
        true
    }

    fn insert_newline(&self) -> bool {
        let mut s = self.state.get_mut();
        let total = s.total_char_count();
        if self.config.max_length != 0 && total >= self.config.max_length { return false; }
        let row = s.cursor_row;
        let col = s.cursor_col;
        let tail: Vec<char> = s.lines[row].drain(col..).collect();
        s.lines.insert(row + 1, tail);
        s.cursor_row = row + 1;
        s.cursor_col = 0;
        s.dirty = true;
        true
    }

    fn repaint(&mut self, cv: &mut Canvas) {
        let (bx, by, bw, bh) = { let s = self.state.get(); (s.bx, s.by, s.bw, s.bh) };
        let theme = self.theme.clone();
        let focused = { self.state.get().focused };
        let any_text = { self.state.get().lines.iter().any(|l| !l.is_empty()) };

        // Fill — plain tinted rectangle, no border.
        let fill_name = self.n_fill.get_or_insert_with(|| format!("if_{}_fill", self.id)).clone();
        cv.remove_game_object(&fill_name);
        let fill_obj = GameObject::build(&fill_name)
            .position(bx, by)
            .size(bw, bh)
            .layer(1000)
            .tint(theme.colors.surface_alt)
            .finish();
        cv.add_game_object(fill_name.clone(), fill_obj);

        // Content inset.
        let pad_x = theme.metrics.pad_x;
        let pad_y = theme.metrics.pad_y;
        let cx = bx + pad_x;
        let cy = by + pad_y;
        let cw = (bw - pad_x * 2.0).max(0.0);
        let ch = (bh - pad_y * 2.0).max(0.0);

        let lh = self.line_height();
        let fs = self.font_size();
        let scroll_x = { self.state.get().scroll_x };
        let scroll_y = { self.scroll.get().offset_y() };

        // Remove old line objects.
        for name in self.n_lines.drain(..) {
            cv.remove_game_object(&name);
        }

        let font = self.font.clone().or_else(|| {
            if self.config.mono { theme.fonts.mono() } else { theme.fonts.ui() }
        });
        let total_rows = self.total_rows();

        if let Some(f) = font.clone() {
            if !any_text && !self.config.placeholder.is_empty() && !focused {
                let name = format!("if_{}_line_ph", self.id);
                let t = cv.make_text(
                    self.config.placeholder.clone(),
                    fs, theme.colors.text_muted, Align::Left, f,
                );
                let y = cy - scroll_y;
                let mut o = GameObject::build(&name)
                    .position(cx - scroll_x, y).size(cw + scroll_x + 1.0, lh)
                    .layer(1002)
                    .clip().clip_origin(cx, cy).clip_size(cw, ch)
                    .finish();
                o.set_drawable(Box::new(t));
                cv.add_game_object(name.clone(), o);
                self.n_lines.push(name);
            } else {
                for row in 0..total_rows {
                    let row_top = cy + (row as f32) * lh - scroll_y;
                    if row_top + lh < cy || row_top > cy + ch { continue; }

                    let chars = self.displayed_line(row);
                    if chars.is_empty() { continue; }
                    let s: String = chars.iter().collect();

                    let name = format!("if_{}_line_{}", self.id, row);
                    let t = cv.make_text(s, fs, theme.colors.text, Align::Left, f.clone());
                    let mut o = GameObject::build(&name)
                        .position(cx - scroll_x, row_top).size(cw + scroll_x + 1.0, lh)
                        .layer(1002)
                        .clip().clip_origin(cx, cy).clip_size(cw, ch)
                        .finish();
                    o.set_drawable(Box::new(t));
                    cv.add_game_object(name.clone(), o);
                    self.n_lines.push(name);
                }
            }
        }

        // Cursor.
        let cursor_name = self.n_cursor.get_or_insert_with(|| format!("if_{}_cursor", self.id)).clone();
        cv.remove_game_object(&cursor_name);
        if focused {
            let adv = self.char_adv();
            let (cur_row, cur_col) = {
                let s = self.state.get();
                (s.cursor_row, s.cursor_col)
            };
            let cursor_x = cx + (cur_col as f32) * adv - scroll_x;
            let cursor_y = cy + (cur_row as f32) * lh - scroll_y;
            let visible = { self.state.get().blink_phase < 0.5 };
            let alpha = if visible { 1.0 } else { 0.0 };
            let col = with_alpha(theme.colors.cursor, alpha);
            if cursor_x >= cx && cursor_x <= cx + cw
                && cursor_y + lh > cy && cursor_y < cy + ch
            {
                let c = GameObject::build(&cursor_name)
                    .position(cursor_x, cursor_y + 2.0).size(2.0, (lh - 4.0).max(4.0))
                    .layer(1003).tint(col).finish();
                cv.add_game_object(cursor_name.clone(), c);
            }
        }
    }
}

// ---------------------------------------------------------------------------
//  Key name normalisation
// ---------------------------------------------------------------------------

pub fn key_to_string<K: std::fmt::Debug>(key: &K) -> Option<String> {
    let raw = format!("{:?}", key);

    if let Some(inner) = raw.strip_prefix("Named(").and_then(|s| s.strip_suffix(")")) {
        return Some(match inner {
            "Enter"      => "enter".into(),
            "Tab"        => "tab".into(),
            "Space"      => "space".into(),
            "Backspace"  => "backspace".into(),
            "Escape"     => "escape".into(),
            "ArrowDown"  => "down".into(),
            "ArrowUp"    => "up".into(),
            "ArrowLeft"  => "left".into(),
            "ArrowRight" => "right".into(),
            "Home"       => "home".into(),
            "End"        => "end".into(),
            "PageUp"     => "pageup".into(),
            "PageDown"   => "pagedown".into(),
            "Delete"     => "delete".into(),
            "Insert"     => "insert".into(),
            other        => other.to_lowercase(),
        });
    }
    if let Some(inner) = raw.strip_prefix("Character(").and_then(|s| s.strip_suffix(")")) {
        let trimmed = inner.trim_matches('"');
        if trimmed.chars().count() == 1 {
            return Some(trimmed.to_string());
        }
        return None;
    }
    None
}
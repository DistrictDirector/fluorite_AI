//! Custom theme.
//!
//! A minimal palette + metrics + font bundle. Cheap to clone (colors and
//! metrics are `Copy`, fonts are `Arc`). Swap colors with `apply_hex` if
//! you want to hot-reload at runtime.

use quartz::{Arc, Color, Font};

// ---------------------------------------------------------------------------
//  Theme
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct Theme {
    pub colors:  ThemeColors,
    pub metrics: ThemeMetrics,
    pub fonts:   ThemeFonts,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            colors:  ThemeColors::dark(),
            metrics: ThemeMetrics::default(),
            fonts:   ThemeFonts::default(),
        }
    }

    pub fn light() -> Self {
        Self {
            colors:  ThemeColors::light(),
            metrics: ThemeMetrics::default(),
            fonts:   ThemeFonts::default(),
        }
    }

    pub fn with_font(mut self, font: Arc<Font>) -> Self {
        self.fonts.ui = Some(font);
        self
    }

    pub fn with_mono_font(mut self, font: Arc<Font>) -> Self {
        self.fonts.mono = Some(font);
        self
    }

    /// Replace a palette slot from a hex string (`#rrggbb` or `#rrggbbaa`).
    /// Unknown slot names are silently ignored.
    pub fn apply_hex(&mut self, slot: &str, hex: &str) {
        let c = parse_hex(hex);
        match slot {
            "bg"                => self.colors.bg = c,
            "surface"           => self.colors.surface = c,
            "surface_alt"       => self.colors.surface_alt = c,
            "border"            => self.colors.border = c,
            "text"              => self.colors.text = c,
            "text_muted"        => self.colors.text_muted = c,
            "text_disabled"     => self.colors.text_disabled = c,
            "text_on_accent"    => self.colors.text_on_accent = c,
            "accent"            => self.colors.accent = c,
            "accent_hover"      => self.colors.accent_hover = c,
            "accent_active"     => self.colors.accent_active = c,
            "danger"            => self.colors.danger = c,
            "success"           => self.colors.success = c,
            "warning"           => self.colors.warning = c,
            "selection"         => self.colors.selection = c,
            "cursor"            => self.colors.cursor = c,
            _ => {}
        }
    }
}

impl Default for Theme {
    fn default() -> Self { Self::dark() }
}

// ---------------------------------------------------------------------------
//  Colors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct ThemeColors {
    pub bg:             Color,
    pub surface:        Color,
    pub surface_alt:    Color,
    pub border:         Color,
    pub text:           Color,
    pub text_muted:     Color,
    pub text_disabled:  Color,
    pub text_on_accent: Color,
    pub accent:         Color,
    pub accent_hover:   Color,
    pub accent_active:  Color,
    pub danger:         Color,
    pub success:        Color,
    pub warning:        Color,
    pub selection:      Color,
    pub cursor:         Color,
}

impl ThemeColors {
    /// Pure black and white theme - dark variant
    pub fn dark() -> Self {
        Self {
            bg:             Color(  0,   0,   0, 255),  // pure black background
            surface:        Color(  0,   0,   0, 255),  // pure black surface
            surface_alt:    Color(  0,   0,   0, 255),  // pure black alt surface
            border:         Color( 50,  50,  50, 255),  // dark gray border
            text:           Color(255, 255, 255, 255),  // pure white text
            text_muted:     Color(160, 160, 160, 255),  // medium gray for muted text
            text_disabled:  Color( 90,  90,  90, 255),  // dark gray for disabled
            text_on_accent: Color(  0,   0,   0, 255),  // black text on white accent
            accent:         Color(255, 255, 255, 255),  // white accent (inverted)
            accent_hover:   Color(235, 235, 235, 255),  // slightly gray on hover
            accent_active:  Color(200, 200, 200, 255),  // more gray when active
            danger:         Color(220,  60,  60, 255),  // red for errors
            success:        Color( 80, 200,  80, 255),  // green for success
            warning:        Color(220, 180,  40, 255),  // yellow/orange for warnings
            selection:      Color(255, 255, 255, 100),  // translucent white
            cursor:         Color(255, 255, 255, 255),  // white cursor
        }
    }

    /// Pure black and white theme - light variant
    pub fn light() -> Self {
        Self {
            bg:             Color(255, 255, 255, 255),  // pure white background
            surface:        Color(250, 250, 250, 255),  // very light gray surface
            surface_alt:    Color(240, 240, 240, 255),  // slightly darker gray
            border:         Color(220, 220, 220, 255),  // light gray border
            text:           Color(  0,   0,   0, 255),  // pure black text
            text_muted:     Color(100, 100, 100, 255),  // medium gray for muted
            text_disabled:  Color(180, 180, 180, 255),  // light gray for disabled
            text_on_accent: Color(255, 255, 255, 255),  // white text on black accent
            accent:         Color(  0,   0,   0, 255),  // black accent
            accent_hover:   Color( 30,  30,  30, 255),  // slightly lighter on hover
            accent_active:  Color( 60,  60,  60, 255),  // more gray when active
            danger:         Color(200,  40,  40, 255),  // red for errors
            success:        Color( 60, 180,  60, 255),  // green for success
            warning:        Color(200, 160,  20, 255),  // yellow/orange for warnings
            selection:      Color(  0,   0,   0, 100),  // translucent black
            cursor:         Color(  0,   0,   0, 255),  // black cursor
        }
    }
}

// ---------------------------------------------------------------------------
//  Metrics
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct ThemeMetrics {
    pub font_size:        f32,
    pub line_height_mul:  f32,
    pub pad_x:            f32,
    pub pad_y:            f32,
    pub border_width:     f32,
    pub input_height:     f32,
    pub cursor_blink_hz:  f32,
}

impl Default for ThemeMetrics {
    fn default() -> Self {
        Self {
            font_size:       14.0,
            line_height_mul: 1.40,
            pad_x:           10.0,
            pad_y:           6.0,
            border_width:    1.0,
            input_height:    32.0,
            cursor_blink_hz: 1.2,
        }
    }
}

// ---------------------------------------------------------------------------
//  Fonts
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct ThemeFonts {
    pub ui:   Option<Arc<Font>>,
    pub mono: Option<Arc<Font>>,
}

impl ThemeFonts {
    pub fn ui(&self)   -> Option<Arc<Font>> { self.ui.clone() }
    pub fn mono(&self) -> Option<Arc<Font>> { self.mono.clone().or_else(|| self.ui.clone()) }
}

// ---------------------------------------------------------------------------
//  Hex parser
// ---------------------------------------------------------------------------

fn parse_hex(s: &str) -> Color {
    fn inner(s: &str) -> Option<Color> {
        let s = s.trim().trim_start_matches('#');
        let h = |s: &str| u8::from_str_radix(s, 16).ok();
        match s.len() {
            3 => Some(Color(
                h(&s[0..1].repeat(2))?,
                h(&s[1..2].repeat(2))?,
                h(&s[2..3].repeat(2))?,
                255,
            )),
            6 => Some(Color(h(&s[0..2])?, h(&s[2..4])?, h(&s[4..6])?, 255)),
            8 => Some(Color(h(&s[0..2])?, h(&s[2..4])?, h(&s[4..6])?, h(&s[6..8])?)),
            _ => None,
        }
    }
    // Magenta fallback so mistakes are obvious instead of invisible.
    inner(s).unwrap_or(Color(255, 0, 255, 255))
}
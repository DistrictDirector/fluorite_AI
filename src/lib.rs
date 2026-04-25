use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc as StdArc;

use flowmango::LayerId;
use flowmango::Scene;
use quartz::CanvasMode;
use quartz::{Arc, Font, GameObject};

use ramp::prism;
use ramp::prism::Context;

mod theme;
mod input_field;
mod chat_panel;
mod code_highlight;
mod markdown_parser;
mod config;
mod ai_system;

use theme::Theme;
use chat_panel::ChatPanel;
use input_field::key_to_string;
use ai_system::{AiSystem, AiSystemConfig, Skills, OpenAiClient, ClaudeClient};

pub struct App;

impl App {
    pub fn new(context: &mut Context, assets: Assets) -> Scene {

        let mut scene = Scene::new(context, CanvasMode::Fullscreen, 1);
        let layer_id = LayerId(0);

        let prose_font = Arc::new(
            Font::from_bytes(&assets.get_font("JetBrainsMono-Bold.ttf").expect("JetBrainsMono-Bold.ttf in resources"))
                .expect("parse JetBrainsMono-Bold"),
        );
        let code_font = Arc::new(
            Font::from_bytes(&assets.get_font("JetBrainsMono-Regular.ttf").expect("JetBrainsMono-Regular.ttf in resources"))
                .expect("parse JetBrainsMono-Regular"),
        );

        // JetBrainsMono-Bold for prose, JetBrainsMono-Regular for code.
        let theme = Theme::dark()
            .with_font(prose_font.clone())
            .with_mono_font(code_font.clone());

        let cv = scene.get_layer_mut(layer_id).expect("layer").canvas_mut();

        // Background fill under everything.
        {
            let (cw, ch) = cv.canvas_size();
            let bg = theme.colors.bg;
            let obj = GameObject::build("app_bg")
                .position(0.0, 0.0)
                .size(cw.max(1.0), ch.max(1.0))
                .layer(0)
                .tint(bg)
                .finish();
            cv.add_game_object("app_bg".into(), obj);
        }

        // Build the OpenAI client.
        let openai: StdArc<OpenAiClient> = StdArc::new(
            OpenAiClient::with_key(config::OPENAI_API_KEY),
        );

        // Build the Claude client and wire up the AI system.
        let ai_config = AiSystemConfig::load().expect("ai_system.json not found");
        let claude: StdArc<ClaudeClient> = StdArc::new(
            ClaudeClient::with_key(config::ANTHROPIC_API_KEY),
        );
        let skills = Skills::load().expect("skills.json not found");
        let system = AiSystem::new(ai_config, skills, openai.clone(), claude);

        // Container constraints
        const MAX_CHAT_WIDTH:  f32 = 800.0;
        const MAX_CHAT_HEIGHT: f32 = 900.0;
        const SCREEN_MARGIN:   f32 = 40.0;

        let (cw, ch) = cv.canvas_size();

        let available_w  = cw - SCREEN_MARGIN * 2.0;
        let available_h  = ch - SCREEN_MARGIN * 2.0;
        let container_w  = available_w.min(MAX_CHAT_WIDTH);
        let container_h  = available_h.min(MAX_CHAT_HEIGHT);
        let container_x  = (cw - container_w) * 0.5;
        let container_y  = (ch - container_h) * 0.5;

        let mut panel = ChatPanel::new(
            theme.clone(),
            prose_font.clone(),
            code_font.clone(),
            system,
            cv,
        );
        panel.set_bounds(cv, container_x, container_y, container_w, container_h);

        let panel      = Rc::new(RefCell::new(panel));
        let last_size  = Rc::new(RefCell::new((cw, ch)));
        let theme_for_bg = theme.clone();

        {
            let p = panel.clone();
            cv.on_mouse_move(move |cv, pos| { p.borrow_mut().on_mouse_move(cv, pos); });
        }
        {
            let p = panel.clone();
            cv.on_mouse_press(move |cv, _btn, pos| { p.borrow_mut().on_mouse_down(cv, pos); });
        }
        {
            let p = panel.clone();
            cv.on_mouse_scroll(move |cv, delta| {
                let pos = cv.mouse_position().unwrap_or((0.0, 0.0));
                p.borrow_mut().on_scroll(cv, delta, pos);
            });
        }
        {
            let p = panel.clone();
            cv.on_key_press(move |cv, key| {
                if let Some(name) = key_to_string(key) {
                    p.borrow_mut().on_key(cv, &name);
                }
            });
        }
        {
            let p         = panel.clone();
            let last_size = last_size.clone();
            cv.on_update(move |cv| {
                let now  = cv.canvas_size();
                let prev = *last_size.borrow();
                if now != prev && now.0 > 0.0 && now.1 > 0.0 {
                    let available_w = now.0 - SCREEN_MARGIN * 2.0;
                    let available_h = now.1 - SCREEN_MARGIN * 2.0;
                    let container_w = available_w.min(MAX_CHAT_WIDTH);
                    let container_h = available_h.min(MAX_CHAT_HEIGHT);
                    let container_x = (now.0 - container_w) * 0.5;
                    let container_y = (now.1 - container_h) * 0.5;

                    p.borrow_mut().set_bounds(cv, container_x, container_y, container_w, container_h);

                    cv.remove_game_object("app_bg");
                    let obj = GameObject::build("app_bg")
                        .position(0.0, 0.0).size(now.0, now.1).layer(0)
                        .tint(theme_for_bg.colors.bg)
                        .finish();
                    cv.add_game_object("app_bg".into(), obj);
                    *last_size.borrow_mut() = now;
                }

                p.borrow_mut().tick(cv);
            });
        }

        scene
    }
}

ramp::run! { |context: &mut Context, assets: Assets| {
    App::new(context, assets)
}}
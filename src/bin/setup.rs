//! The setup page: which model does the work, its key, and a few settings. Shown on the first start, and by
//! `dive setup`.
#![cfg_attr(windows, windows_subsystem = "windows")]
use eframe::egui::{self, Color32, RichText};
use serde_json::{json, Value};
use std::sync::mpsc::*;
use updraft::provider::{self, Model};
use updraft::{brain, config, ipc};

const CLAY: Color32 = Color32::from_rgb(0xd9, 0x57, 0x22);

enum Msg {
    Claude(String),
    Models(Result<Vec<Model>, String>),
    Test(Result<String, String>),
}

struct App {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    api: bool,
    base: String,
    /// What was typed. Empty keeps the saved key.
    key: String,
    model: String,
    vision: bool,
    thinking: bool,
    models: Vec<Model>,
    claude_model: String,
    claude: String,
    note: Option<Result<String, String>>,
    busy: bool,
    hotkey: String,
    cursor: String,
    keep_listening: bool,
    voice_model: String,
    saved: Option<String>,
}

/// Is Claude Code here and signed in?
fn claude_state() -> String {
    let Some(p) = brain::find_claude() else { return "Claude Code is not installed.".into() };
    let mut c = std::process::Command::new(p);
    c.args(["auth", "status"]);
    for (k, _) in std::env::vars() {
        if k.starts_with("CLAUDE") || k.starts_with("ANTHROPIC") {
            c.env_remove(&k);
        }
    }
    let v: Option<Value> = c.output().ok().and_then(|o| serde_json::from_slice(&o.stdout).ok());
    match v.and_then(|v| v["loggedIn"].as_bool()) {
        Some(true) => "Claude Code is installed and signed in.".into(),
        Some(false) => "Claude Code is installed but signed out. Run  claude auth login  in a terminal.".into(),
        None => "Claude Code is installed.".into(),
    }
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let mut v = egui::Visuals::light();
        v.selection.bg_fill = CLAY;
        v.selection.stroke.color = Color32::WHITE;
        v.panel_fill = Color32::from_rgb(0xfa, 0xf9, 0xf5);
        cc.egui_ctx.set_visuals(v);
        cc.egui_ctx.set_zoom_factor(1.15);
        let (tx, rx) = channel();
        let (t, ctx) = (tx.clone(), cc.egui_ctx.clone());
        std::thread::spawn(move || {
            let _ = t.send(Msg::Claude(claude_state()));
            ctx.request_repaint();
        });
        let or = |k: &str, d: &str| Some(config::text(k)).filter(|s| !s.is_empty()).unwrap_or_else(|| d.into());
        Self {
            tx,
            rx,
            api: provider::other(),
            base: or("api_base", provider::PRESETS[0].1),
            key: String::new(),
            model: config::text("api_model"),
            vision: config::get("api_vision").as_bool() != Some(false),
            thinking: config::get("api_thinking").as_bool() != Some(false),
            models: vec![],
            claude_model: or("model", "claude-sonnet-5-6"),
            claude: "Looking for Claude Code…".into(),
            note: None,
            busy: false,
            hotkey: or("hotkey", "ctrl+space"),
            cursor: or("cursor", "clay"),
            keep_listening: config::get("keep_listening").as_bool() != Some(false),
            voice_model: or("voice_model", "small.en"),
            saved: None,
        }
    }

    /// The typed key, or the saved one. A saved key is only ever sent to the address it was saved for.
    fn key_for_base(&self) -> String {
        let typed = self.key.trim();
        if !typed.is_empty() {
            return typed.to_string();
        }
        // Before anything is saved, a key file named by hand is taken to be for the first service listed.
        if provider::key_owner().is_empty() && self.base != provider::PRESETS[0].1 {
            return String::new();
        }
        provider::key_for(&self.base)
    }

    fn work(&mut self, ctx: &egui::Context, f: impl FnOnce() -> Msg + Send + 'static) {
        self.busy = true;
        self.note = None;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }

    fn save(&mut self) -> Result<String, String> {
        if self.api && !self.base.contains("://") {
            return Err("The address should start with https:// or http://".into());
        }
        if self.api && self.model.trim().is_empty() {
            return Err("Choose a model first.".into());
        }
        let mut values = json!({
            "setup_done": true,
            "provider": if self.api { "api" } else { "claude" },
            "model": self.claude_model,
            "api_base": self.base.trim(),
            "api_model": self.model.trim(),
            "api_vision": self.vision,
            "api_thinking": self.thinking,
            "hotkey": self.hotkey.trim(),
            "cursor": self.cursor,
            "keep_listening": self.keep_listening,
            "voice_model": self.voice_model,
        });
        if !self.key.trim().is_empty() {
            provider::save_key(&self.key).map_err(|e| format!("the key could not be saved: {e}"))?;
            values["api_key_file"] = json!("");
            values["api_key_for"] = json!(self.base.trim());
            self.key.clear();
        } else if config::text("api_key_for").is_empty() {
            // The key already there stays with the service it had.
            let owner = provider::key_owner();
            values["api_key_for"] = json!(if owner.is_empty() { provider::PRESETS[0].1.to_string() } else { owner });
        }
        match ipc::Client::connect() {
            // The running app takes them over at once.
            Ok(mut c) => {
                c.call(&json!({ "op": "settings", "values": values })).map_err(|e| e.to_string())?;
                Ok("Saved. A new shortcut or voice model counts after Updraft restarts.".into())
            }
            Err(_) => {
                for (k, v) in values.as_object().into_iter().flatten() {
                    config::set(k, v.clone());
                }
                Ok("Saved. Start Updraft to use it.".into())
            }
        }
    }

    fn model_part(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.label("Service");
            let name = provider::PRESETS.iter().find(|p| p.1 == self.base).map_or("Custom", |p| p.0);
            egui::ComboBox::from_id_salt("service").selected_text(name).width(240.0).show_ui(ui, |ui| {
                for (n, url) in provider::PRESETS {
                    if ui.selectable_label(self.base == *url, *n).clicked() {
                        self.base = url.to_string();
                        self.models.clear();
                        self.note = None;
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label("Address");
            ui.add(egui::TextEdit::singleline(&mut self.base).desired_width(380.0));
        });
        ui.horizontal(|ui| {
            ui.label("API key");
            let hint = if self.key_for_base().is_empty() { "paste your key" } else { "a key is saved; leave empty to keep it" };
            ui.add(egui::TextEdit::singleline(&mut self.key).password(true).hint_text(hint).desired_width(380.0));
        });
        ui.horizontal(|ui| {
            ui.label("Model");
            ui.add(egui::TextEdit::singleline(&mut self.model).hint_text("model id").desired_width(250.0));
            if ui.add_enabled(!self.busy, egui::Button::new("Load list")).clicked() {
                let (b, k) = (self.base.clone(), self.key_for_base());
                self.work(ctx, move || Msg::Models(provider::models(&b, &k)));
            }
        });
        if !self.models.is_empty() {
            egui::ScrollArea::vertical().id_salt("models").max_height(130.0).show(ui, |ui| {
                for m in &self.models {
                    let eyes = if m.vision == Some(false) { "   (cannot see pictures)" } else { "" };
                    if ui.selectable_label(self.model == m.id, format!("{}{eyes}", m.id)).clicked() {
                        self.model = m.id.clone();
                        self.vision = m.vision != Some(false);
                    }
                }
            });
        }
        ui.checkbox(&mut self.vision, "This model can see pictures (needed for games and anything without labels)");
        ui.checkbox(&mut self.thinking, "Let it think before acting (slower, may do better on hard tasks)");
        if ui.add_enabled(!self.busy && !self.model.is_empty(), egui::Button::new("Test")).clicked() {
            let (b, k, m) = (self.base.clone(), self.key_for_base(), self.model.clone());
            self.work(ctx, move || Msg::Test(provider::test(&b, &k, &m)));
        }
        ui.label(RichText::new("What is on your screen is sent to this service. Check its terms: some plans are meant for coding tools only.").weak().small());
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Claude(s) => self.claude = s,
                Msg::Models(r) => {
                    self.busy = false;
                    match r {
                        Ok(m) => self.models = m,
                        Err(e) => self.note = Some(Err(e)),
                    }
                }
                Msg::Test(r) => {
                    self.busy = false;
                    self.note = Some(r);
                }
            }
        }
        egui::TopBottomPanel::bottom("save").show(ctx, |ui| {
            ui.add_space(8.0);
            if self.busy {
                ui.spinner();
            }
            match &self.note {
                Some(Ok(s)) => drop(ui.colored_label(Color32::from_rgb(0x2e, 0x7d, 0x32), s)),
                Some(Err(s)) => drop(ui.colored_label(Color32::from_rgb(0xb0, 0x20, 0x20), s)),
                None => {}
            }
            if let Some(s) = &self.saved {
                ui.label(s);
            }
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Save").color(Color32::WHITE).strong()).fill(CLAY).min_size(egui::vec2(110.0, 30.0))).clicked() {
                    match self.save() {
                        Ok(s) => (self.saved, self.note) = (Some(s), None),
                        Err(e) => (self.saved, self.note) = (None, Some(Err(e))),
                    }
                }
                if ui.button("Close").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.add_space(8.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("Set up Updraft");
                ui.label("Choose who does the work. You can come back with  dive setup.");
                ui.add_space(10.0);
                ui.radio_value(&mut self.api, false, RichText::new("Claude, on your Claude Code sign-in (no API key)").strong());
                if !self.api {
                    ui.label(&self.claude);
                    ui.horizontal(|ui| {
                        ui.label("Model");
                        ui.selectable_value(&mut self.claude_model, "claude-sonnet-5-6".into(), "Sonnet");
                        ui.selectable_value(&mut self.claude_model, "claude-haiku-5-5".into(), "Haiku (uses less)");
                    });
                }
                ui.add_space(6.0);
                ui.radio_value(&mut self.api, true, RichText::new("Another model, with an API key").strong());
                if self.api {
                    self.model_part(ui, ctx);
                }
                ui.add_space(10.0);
                ui.separator();
                ui.label(RichText::new("Settings").strong());
                ui.horizontal(|ui| {
                    ui.label("Shortcut to type a request");
                    ui.add(egui::TextEdit::singleline(&mut self.hotkey).desired_width(130.0));
                });
                ui.horizontal(|ui| {
                    ui.label("Cursor");
                    for c in ["clay", "rust", "cocoa", "ivory"] {
                        ui.selectable_value(&mut self.cursor, c.into(), c);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Voice model");
                    for c in ["base.en", "small.en"] {
                        ui.selectable_value(&mut self.voice_model, c.into(), c);
                    }
                });
                ui.checkbox(&mut self.keep_listening, "Keep the microphone on between requests");
            });
        });
    }
}

fn main() -> eframe::Result {
    let o = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_title("Updraft setup").with_app_id("updraft-setup").with_inner_size([640.0, 720.0]), ..Default::default() };
    eframe::run_native("Updraft setup", o, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

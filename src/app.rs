//! The window.
use crate::config::{
    forget_token, initial_token, load_mirrors, parse_src, save_mirrors, save_token, validate_dst, Mirror,
};
use crate::sync::{self, Cmd, Event};
use eframe::egui::{self, Color32, RichText};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

const MAX_LOG_LINES: usize = 5000;

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Mirrors,
    Log,
    Settings,
}

/// Results coming back from short background jobs (creating a repo, ...).
enum Note {
    Msg(String),
    AddMirror(Mirror, String),
}

pub struct App {
    dir: PathBuf,
    token: Arc<Mutex<String>>,
    cmd_tx: Sender<Cmd>,
    ev_rx: Receiver<Event>,
    note_tx: Sender<Note>,
    note_rx: Receiver<Note>,

    tab: Tab,
    mirrors: Vec<Mirror>,
    status: HashMap<String, String>,
    log: Vec<String>,
    busy: bool,
    progress: Option<(String, Option<f32>)>,
    next_check: Option<chrono::DateTime<chrono::Local>>,

    new_src: String,
    new_dst: String,
    new_private: bool,
    creating: bool,
    notice: String,
    pending_remove: Option<usize>,

    token_input: String,
    remember_token: bool,

    confirm_quit: bool,
    allow_close: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, dir: PathBuf) -> Self {
        let token = Arc::new(Mutex::new(initial_token()));
        let (cmd_tx, cmd_rx) = channel();
        let (ev_tx, ev_rx) = channel();
        let (note_tx, note_rx) = channel();
        let egui_ctx = cc.egui_ctx.clone();
        sync::spawn_worker(dir.clone(), token.clone(), cmd_rx, ev_tx, Box::new(move || egui_ctx.request_repaint()));

        let (mirrors, notice) = match load_mirrors(&dir) {
            Ok(m) => (m, String::new()),
            Err(e) => (Vec::new(), format!("Could not read mirrors.json: {e:#}")),
        };
        Self {
            dir,
            token,
            cmd_tx,
            ev_rx,
            note_tx,
            note_rx,
            tab: Tab::Mirrors,
            mirrors,
            status: HashMap::new(),
            log: Vec::new(),
            busy: false,
            progress: None,
            next_check: None,
            new_src: String::new(),
            new_dst: String::new(),
            new_private: false,
            creating: false,
            notice,
            pending_remove: None,
            token_input: String::new(),
            remember_token: false,
            confirm_quit: false,
            allow_close: false,
        }
    }

    fn token_set(&self) -> bool {
        self.token.lock().map(|t| !t.is_empty()).unwrap_or(false)
    }

    fn drain_events(&mut self) {
        while let Ok(e) = self.ev_rx.try_recv() {
            match e {
                Event::Log(s) => {
                    self.log.extend(s.split('\n').map(str::to_string));
                    if self.log.len() > MAX_LOG_LINES {
                        let extra = self.log.len() - MAX_LOG_LINES;
                        self.log.drain(..extra);
                    }
                }
                Event::Busy(b) => self.busy = b,
                Event::Progress { label, frac } => self.progress = Some((label, frac)),
                Event::ProgressClear => self.progress = None,
                Event::Status { dst, text } => {
                    self.status.insert(dst, text);
                }
                Event::NextCheck(t) => self.next_check = t,
            }
        }
        while let Ok(n) = self.note_rx.try_recv() {
            match n {
                Note::Msg(s) => {
                    self.creating = false;
                    self.notice = s;
                }
                Note::AddMirror(m, msg) => {
                    self.creating = false;
                    self.notice = msg;
                    self.mirrors.push(m);
                    self.persist();
                    self.new_src.clear();
                    self.new_dst.clear();
                }
            }
        }
    }

    fn persist(&mut self) {
        if let Err(e) = save_mirrors(&self.dir, &self.mirrors) {
            self.notice = format!("Could not save mirrors.json: {e:#}");
        }
    }

    /// Checks the add form. Returns the cleaned mirror.
    fn validated_new(&self) -> Result<Mirror, String> {
        let src = self.new_src.trim().to_string();
        let dst = self.new_dst.trim().to_string();
        parse_src(&src).map_err(|e| format!("{e:#}"))?;
        validate_dst(&dst).map_err(|e| format!("{e:#}"))?;
        if self.mirrors.iter().any(|m| m.dst.eq_ignore_ascii_case(&dst)) {
            return Err(format!("{dst} is already the destination of another mirror. Each mirror needs its own repo."));
        }
        Ok(Mirror { src, dst, enabled: true })
    }

    fn top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Mirrors, "Mirrors");
                ui.selectable_value(&mut self.tab, Tab::Log, "Log");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.busy {
                        if ui.button("Stop after this file").clicked() {
                            sync::request_stop();
                        }
                        ui.spinner();
                        ui.label("Syncing...");
                    } else {
                        if ui.add_enabled(self.token_set(), egui::Button::new("Check now")).clicked() {
                            self.cmd_tx.send(Cmd::CheckNow).ok();
                        }
                        match (&self.next_check, self.token_set()) {
                            (_, false) => ui.label("No token set"),
                            (Some(t), _) => ui.label(format!("Next check at {}", t.format("%H:%M"))),
                            (None, _) => ui.label("Idle"),
                        };
                    }
                });
            });
            ui.add_space(4.0);
        });
    }

    fn progress_bar(&mut self, ctx: &egui::Context) {
        let Some((label, frac)) = self.progress.clone() else { return };
        egui::TopBottomPanel::bottom("progress").show(ctx, |ui| {
            ui.add_space(4.0);
            match frac {
                Some(f) => {
                    ui.add(egui::ProgressBar::new(f).text(label));
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(label);
                    });
                }
            }
            ui.add_space(4.0);
        });
    }

    fn mirrors_tab(&mut self, ui: &mut egui::Ui) {
        if !self.notice.is_empty() {
            ui.horizontal(|ui| {
                ui.colored_label(Color32::from_rgb(230, 190, 90), &self.notice);
                if ui.small_button("dismiss").clicked() {
                    self.notice.clear();
                }
            });
            ui.separator();
        }

        if self.mirrors.is_empty() {
            ui.label("No mirrors yet. Add one below.");
        }
        let mut changed = false;
        let mut remove = None;
        egui::ScrollArea::vertical().max_height(ui.available_height() - 190.0).show(ui, |ui| {
            egui::Grid::new("mirrors").striped(true).num_columns(5).spacing([14.0, 8.0]).show(ui, |ui| {
                ui.strong("On");
                ui.strong("Source");
                ui.strong("Destination");
                ui.strong("Status");
                ui.label("");
                ui.end_row();
                for (i, m) in self.mirrors.iter_mut().enumerate() {
                    changed |= ui.checkbox(&mut m.enabled, "").changed();
                    ui.label(&m.src);
                    ui.label(&m.dst);
                    let text = self.status.get(&m.dst).cloned().unwrap_or_else(|| {
                        if m.enabled { "Waiting for next check".into() } else { "Disabled".into() }
                    });
                    let color = if text.starts_with("Failed") { Color32::LIGHT_RED } else { ui.visuals().text_color() };
                    let shown: String = text.chars().take(70).collect();
                    ui.label(RichText::new(shown).color(color)).on_hover_text(text);
                    if ui.button("Remove").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
        });
        if changed {
            self.persist();
        }
        if let Some(i) = remove {
            self.pending_remove = Some(i);
        }

        ui.add_space(10.0);
        ui.separator();
        ui.strong("Add a mirror");
        ui.horizontal(|ui| {
            ui.label("Source");
            ui.add(
                egui::TextEdit::singleline(&mut self.new_src)
                    .hint_text("owner/name  or  https://codeberg.org/owner/name")
                    .desired_width(380.0),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Destination");
            ui.add(
                egui::TextEdit::singleline(&mut self.new_dst)
                    .hint_text("your-account/new-mirror-name")
                    .desired_width(380.0),
            );
            ui.checkbox(&mut self.new_private, "private repo");
        });
        ui.horizontal(|ui| {
            if ui.button("Add (destination already exists)").clicked() {
                match self.validated_new() {
                    Ok(m) => {
                        self.mirrors.push(m);
                        self.persist();
                        self.new_src.clear();
                        self.new_dst.clear();
                        self.notice.clear();
                    }
                    Err(e) => self.notice = e,
                }
            }
            let can_create = self.token_set() && !self.creating;
            if ui
                .add_enabled(can_create, egui::Button::new("Create destination on GitHub and add"))
                .on_disabled_hover_text("Needs a token (Settings tab)")
                .clicked()
            {
                match self.validated_new() {
                    Err(e) => self.notice = e,
                    Ok(m) => self.start_create(m),
                }
            }
            if self.creating {
                ui.spinner();
            }
        });
        ui.label(
            RichText::new("Changes are saved immediately and picked up on the next check. Removing a mirror never deletes anything on GitHub.")
                .small()
                .weak(),
        );
    }

    fn start_create(&mut self, m: Mirror) {
        let token = self.token.lock().map(|t| t.clone()).unwrap_or_default();
        let private = self.new_private;
        let tx = self.note_tx.clone();
        self.creating = true;
        self.notice = format!("Creating {}...", m.dst);
        std::thread::spawn(move || {
            let note = match sync::repo_exists(&token, &m.dst) {
                Ok(true) => Note::AddMirror(m.clone(), format!("{} already exists, mirror added.", m.dst)),
                Ok(false) => match sync::create_repo(&token, &m.dst, private) {
                    Ok(url) => Note::AddMirror(m.clone(), format!("Created {url} and added the mirror.")),
                    Err(e) => Note::Msg(format!(
                        "Could not create {}: {e:#}. The token needs permission to create repositories.",
                        m.dst
                    )),
                },
                Err(e) => Note::Msg(format!("Could not check {}: {e:#}", m.dst)),
            };
            let (Note::AddMirror(_, msg) | Note::Msg(msg)) = &note;
            sync::log(msg.clone());
            tx.send(note).ok();
        });
    }

    fn log_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Clear").clicked() {
                self.log.clear();
            }
            if ui.button("Copy all").clicked() {
                ui.ctx().copy_text(self.log.join("\n"));
            }
            ui.label(format!("{} lines", self.log.len()));
        });
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            for line in &self.log {
                ui.label(RichText::new(line).monospace());
            }
        });
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("GitHub token");
        ui.label(if self.token_set() { "A token is loaded." } else { "No token loaded." });
        ui.label("It needs the 'repo' and 'workflow' scopes (classic), or Contents + Workflows read/write on the mirror repos (fine-grained).");
        ui.label("To create repos from this app it also needs permission to create repositories.");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.token_input).password(true).hint_text("paste token").desired_width(380.0));
            if ui.add_enabled(!self.token_input.trim().is_empty(), egui::Button::new("Use this token")).clicked() {
                let t = self.token_input.trim().to_string();
                if let Ok(mut g) = self.token.lock() {
                    *g = t.clone();
                }
                self.token_input.clear();
                self.notice = if self.remember_token {
                    match save_token(&t) {
                        Ok(()) => "Token saved to Windows Credential Manager.".into(),
                        Err(e) => format!("Token is in use, but could not be saved: {e}"),
                    }
                } else {
                    "Token is in use until you close the app.".into()
                };
                sync::log(self.notice.clone());
                self.cmd_tx.send(Cmd::CheckNow).ok();
            }
        });
        ui.checkbox(&mut self.remember_token, "Remember it in Windows Credential Manager");
        if ui.button("Forget saved token").clicked() {
            self.notice = match forget_token() {
                Ok(()) => "Saved token removed. The token in use stays until you close the app.".into(),
                Err(e) => format!("Could not remove it: {e}"),
            };
        }
        if !self.notice.is_empty() {
            ui.colored_label(Color32::from_rgb(230, 190, 90), &self.notice);
        }
        ui.add_space(14.0);
        ui.separator();
        ui.heading("Files");
        ui.label(format!("Everything lives in: {}", self.dir.display()));
        ui.label("mirrors.json, state/ (what's already synced), cache/ (local git clones)");
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }

        self.top_bar(ctx);
        self.progress_bar(ctx);
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Mirrors => self.mirrors_tab(ui),
            Tab::Log => self.log_tab(ui),
            Tab::Settings => self.settings_tab(ui),
        });

        if let Some(i) = self.pending_remove {
            let name = self.mirrors.get(i).map(|m| format!("{} -> {}", m.src, m.dst)).unwrap_or_default();
            egui::Window::new("Remove mirror?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(name);
                ui.label("It is only removed from the list. The destination repo and its releases stay on GitHub.");
                ui.horizontal(|ui| {
                    if ui.button("Remove").clicked() {
                        if i < self.mirrors.len() {
                            self.mirrors.remove(i);
                            self.persist();
                        }
                        self.pending_remove = None;
                    }
                    if ui.button("Cancel").clicked() {
                        self.pending_remove = None;
                    }
                });
            });
        }

        if self.confirm_quit {
            egui::Window::new("A transfer is in progress").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label("Quit now? A half-finished upload is detected and redone on the next run.");
                ui.horizontal(|ui| {
                    if ui.button("Quit anyway").clicked() {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.button("Keep running").clicked() {
                        self.confirm_quit = false;
                    }
                });
            });
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }
}
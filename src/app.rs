//! The desktop window (Windows, macOS, Linux).
use crate::account::{self, DeviceCode, TOKEN_PAGE};
use crate::config::{forget_token, initial_token, parse_src, save_token, validate_dst, Mirror, CRED_STORE_NAME, HAS_CRED_STORE};
use crate::stats::{self, fmt_bytes, fmt_duration, Snapshot};
use crate::store::{Scope, parse_backup, Export, Run, Settings, Store, Totals, Usage};
use crate::sync::{self, Cmd, CmdSender, Event};
use crate::update::{self, Release};
use crate::timefmt::{local_datetime, stored_datetime};
use crate::{battery, bigfiles, cache, gitops, lan, live, metered, pair, platform, selfquit, tray};
use anyhow::{Context as _, Result};
use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_LOG_LINES: usize = 5000;
const AMBER: Color32 = Color32::from_rgb(214, 160, 40);
/// True where the system provides native file and folder dialogs.
const DESKTOP_DIALOGS: bool = cfg!(any(windows, target_os = "macos", target_os = "linux"));
/// Screens narrower than this (in points) get the phone layout.
const NARROW_BELOW: f32 = 700.0;
const GREEN: Color32 = Color32::from_rgb(90, 190, 110);

/// The sections of the Settings tab, in the order they are shown. The list on the left jumps between them.
const SETTINGS_SECTIONS: [&str; 8] =
    ["GitHub connection", "Checking", "Appearance", "Files and data", "Backup", "Updates", "This session", "Troubleshooting"];

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Mirrors,
    Log,
    Stats,
    Devices,
    Settings,
}

/// Results coming back from background jobs (creating a repo, file dialogs, token check).
enum Note {
    /// A network job with the connected device ended: what a click on this page led to (None for the regular
    /// refresh), and that device's mirrors when they are listed on their own.
    Lan { action: Option<std::result::Result<(), String>>, state: Option<serde_json::Value> },
    /// The shared devices on this network.
    LanFound(Vec<lan::Found>),
    Msg(String),
    CacheCleared(String),
    /// Something another device refused.
    Refused(String),
    AddMirror(Mirror, String),
    /// A mirror got a new destination repo, or why not.
    NewDestination(std::result::Result<String, String>),
    ImportReady { export: Export, skipped: usize },
    Token(std::result::Result<(String, String), String>), // Ok((login, message))
    SignInCode(DeviceCode),
    SignedIn(String),
    SignInFailed(String),
    Folder(PathBuf),
    Moved(std::result::Result<String, String>),
    /// Ok(None) means this is the newest version. `manual` checks always report back.
    Update { result: std::result::Result<Option<Release>, String>, manual: bool },
    /// The update file is being downloaded: bytes so far, and the size when the server said.
    UpdateProgress { done: u64, total: Option<u64> },
    /// The update was installed (and the app should restart), or why it could not be.
    UpdateInstalled(std::result::Result<update::Installed, String>),
}

/// The question what to do with a destination that holds different code.
struct Resolve {
    dst: String,
    /// The user picked "replace" and is asked once more.
    replacing: bool,
    new_dst: String,
    private: bool,
    /// The new repo is being created.
    working: bool,
    error: String,
}

enum Change {
    Move(String, i32),
    CheckOne(String),
    CheckPart(String, Scope),
    EditSource(String, String),
    Resolve(String),
    Enabled(String, bool),
    KeepFiles(String, bool),
    Issues(String, bool),
    /// Ticks or unticks a mirror while picking several to remove.
    Select(String, bool),
}

const SOURCE_ONLY: Scope = Scope { code: true, releases: false, issues: false };
const RELEASES_ONLY: Scope = Scope { code: false, releases: true, issues: false };

struct PendingRemove {
    /// What to remove (one or several mirrors, by destination), in list order.
    dsts: Vec<String>,
    label: String,
    /// Why removing it is recommended, when the app brought it up itself.
    reason: Option<String>,
    forget: bool,
}

pub struct App {
    exe_dir: PathBuf,
    data_dir: PathBuf,
    store: Store,
    settings: Settings,
    applied_theme: Option<String>,
    token: Arc<Mutex<String>>,
    cmd_tx: CmdSender,
    ev_rx: Receiver<Event>,
    note_tx: Sender<Note>,
    note_rx: Receiver<Note>,

    tab: Tab,
    mirrors: Vec<Mirror>,
    status: HashMap<String, String>,
    log: Vec<String>,
    /// Jump to the newest line whenever one arrives.
    auto_scroll: bool,
    /// Lines in the log the last time the Activity tab was drawn, to notice new ones.
    log_drawn: usize,
    busy: bool,
    current: Option<String>,
    copied: Option<(String, Instant)>,
    applied_amoled: Option<bool>,
    progress: Option<(String, Option<f32>)>,
    next_check: Option<chrono::DateTime<chrono::Local>>,

    new_src: String,
    new_dst: String,
    /// The owner picked in the list; empty means "Custom": the box holds owner/name.
    new_owner: String,
    new_create: bool,
    new_private: bool,
    new_keep: bool,
    new_issues: bool,
    show_add: bool,
    reorder: bool,
    /// Picking several mirrors to remove together.
    select_mode: bool,
    selected: HashSet<String>,
    /// Size of the local git cache, measured when the Settings tab first needs it and after every check.
    cache_size: Option<cache::Sizes>,
    confirm_clear_cache: Option<cache::Which>,
    /// How the last clearing went. None while it runs or when there was none.
    cache_message: Option<String>,
    cache_clearing: bool,
    metered: bool,
    pending_metered: Option<Cmd>,
    /// A check that waits for the choice of the device to run it on.
    pending_where: Option<Cmd>,
    /// The devices connected right now, and what they are doing.
    linked: Vec<live::Side>,
    /// Why the check waits for an answer: true for battery saver, false for a metered connection.
    pending_for_battery: bool,
    totals: Totals,
    base: Snapshot,
    usage: HashMap<String, Usage>,
    last_run: Option<Run>,
    confirm_reset: bool,
    narrow: bool,
    gh_ok: Option<bool>,
    gh_login: Option<String>,
    gh_collapse: Option<bool>,
    settings_active: usize,
    settings_jump: Option<usize>,
    creating: bool,
    notice: String,
    pending_remove: Option<PendingRemove>,
    /// A mirror whose source is being changed: (destination, text in the box, why it was refused).
    edit_source: Option<(String, String, String)>,
    resolve: Option<Resolve>,
    /// The mirrors this was already asked about by itself; the button in the list asks again.
    resolve_asked: std::collections::HashSet<String>,
    /// The mirrors whose removal was already recommended.
    removal_advised: HashSet<String>,
    pending_import: Option<(Export, usize)>,

    token_input: String,
    remember_token: bool,
    token_msg: Option<std::result::Result<String, String>>,
    /// Some while "Sign in with GitHub" is running; the code shows once GitHub sent it.
    sign_in: Option<Option<DeviceCode>>,
    sign_in_cancel: Arc<AtomicBool>,
    sign_in_error: Option<String>,

    pending_move: Option<bool>, // Some(true) = to the program folder, Some(false) = back to local app data
    restart_needed: Option<String>,
    confirm_quit: bool,
    allow_close: bool,

    /// A newer Git-Mirror, once a check found one.
    update: Option<Release>,
    update_checking: bool,
    /// The result of the last check, in words ("Checked at 14:05", or what went wrong).
    update_status: Option<String>,
    /// The version whose banner was closed with "Later".
    update_dismissed: Option<String>,
    /// Some while an update is being downloaded and installed: bytes so far and the total.
    update_progress: Option<(u64, Option<u64>)>,
    /// The new version is in place and started: close this copy so it can take over.
    restart_for_update: bool,

    #[cfg(windows)]
    hwnd: isize,

    lan_code: String,
    lan_address: String,
    /// The mirrors of the connected device, as it last reported them.
    lan_state: Option<serde_json::Value>,
    /// Why the last click on the Devices tab failed.
    lan_message: String,
    /// A click is being carried out. The regular refresh waits for it, and never holds up a click.
    lan_waiting: bool,
    lan_polled: Option<Instant>,
    lan_found: Vec<lan::Found>,
    lan_searched: Option<Instant>,
    /// The Devices tab is the open one.
    devices_shown: bool,
    lan_searching: bool,
    /// A device wants to connect and its code is on screen.
    lan_asked: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, exe_dir: PathBuf, data_dir: PathBuf) -> Result<Self> {
        let store = Store::open(data_dir.join("git-mirror.db")).context("could not open the database")?;
        let settings = store.load_settings();
        let mut notice = store.import_legacy(&exe_dir).unwrap_or_default();

        let (ev_tx, ev_rx) = channel();
        let (note_tx, note_rx) = channel();
        let egui_ctx = cc.egui_ctx.clone();
        if settings.log_to_file {
            sync::set_log_file(Some(data_dir.join("logs").join("git-mirror.log")));
        }
        sync::attach_ui(ev_tx, Box::new(move || egui_ctx.request_repaint()));
        let engine = sync::start_engine(data_dir.clone(), store.clone(), initial_token());
        let (token, cmd_tx) = (engine.token.clone(), engine.cmd_tx.clone());

        let mirrors = store.list_mirrors().unwrap_or_else(|e| {
            notice = format!("Could not read the mirror list: {e:#}");
            Vec::new()
        });
        let mut app = Self {
            exe_dir,
            data_dir,
            store,
            settings,
            applied_theme: None,
            token,
            cmd_tx,
            ev_rx,
            note_tx,
            note_rx,
            tab: Tab::Mirrors,
            mirrors,
            status: HashMap::new(),
            log: Vec::new(),
            auto_scroll: true,
            log_drawn: 0,
            busy: sync::is_busy(),
            current: None,
            copied: None,
            applied_amoled: None,
            progress: None,
            next_check: None,
            new_src: String::new(),
            new_dst: String::new(),
            new_owner: String::new(),
            new_create: true,
            new_private: false,
            new_keep: false,
            new_issues: false,
            show_add: false,
            reorder: false,
            select_mode: false,
            selected: HashSet::new(),
            cache_size: None,
            confirm_clear_cache: None,
            cache_message: None,
            cache_clearing: false,
            metered: sync::is_metered_now(),
            pending_metered: None,
            pending_where: None,
            linked: Vec::new(),
            pending_for_battery: false,
            totals: Totals::default(),
            base: Snapshot::default(),
            usage: HashMap::new(),
            last_run: None,
            confirm_reset: false,
            narrow: false,
            gh_ok: None,
            gh_login: None,
            gh_collapse: None,
            settings_active: 0,
            settings_jump: None,
            creating: false,
            notice,
            pending_remove: None,
            edit_source: None,
            resolve: None,
            resolve_asked: Default::default(),
            removal_advised: Default::default(),
            pending_import: None,
            token_input: String::new(),
            remember_token: HAS_CRED_STORE,
            token_msg: None,
            sign_in: None,
            sign_in_cancel: Arc::new(AtomicBool::new(false)),
            sign_in_error: None,
            pending_move: None,
            restart_needed: None,
            confirm_quit: false,
            allow_close: false,
            update: None,
            update_checking: false,
            update_status: None,
            update_dismissed: None,
            update_progress: None,
            restart_for_update: false,
            #[cfg(windows)]
            hwnd: 0,
            lan_code: String::new(),
            lan_address: String::new(),
            lan_state: None,
            lan_message: String::new(),
            lan_waiting: false,
            lan_polled: None,
            lan_found: Vec::new(),
            lan_searched: None,
            devices_shown: false,
            lan_searching: false,
            lan_asked: false,
        };
        app.refresh_stats();
        let t = app.token_value();
        if !t.is_empty() {
            app.spawn_token_check(t); // so the connection badge reflects reality from the start
        }
        #[cfg(windows)]
        if let Some(h) = tray::hwnd_of(cc) {
            app.hwnd = h;
            if crate::window::restore(&app.store, h) {
                cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            }
        }
        tray::init(tray::hwnd_of(cc), app.cmd_tx.clone(), cc.egui_ctx.clone(), app.store.clone());
        crate::single::attach(cc.egui_ctx.clone());
        watch_self_quit(cc.egui_ctx.clone());
        watch_updates(app.store.clone(), app.note_tx.clone(), cc.egui_ctx.clone());
        lan::start(app.store.clone(), engine);
        metered::watch();
        Ok(app)
    }

    fn refresh_stats(&mut self) {
        self.totals = self.store.totals().unwrap_or_default();
        self.base = stats::snapshot();
        self.usage = self.store.mirror_usage().unwrap_or_default();
        self.last_run = self.store.last_run();
    }

    /// The connected device that runs a check while this one doesn't.
    fn busy_there(&self) -> Option<&live::Side> {
        self.linked.iter().find(|s| s.busy).filter(|_| !self.busy)
    }

    fn busy_anywhere(&self) -> bool {
        self.busy || self.busy_there().is_some()
    }

    /// The mirror being checked, on whichever device that is.
    fn current_anywhere(&self) -> Option<String> {
        self.busy_there().map_or(&self.current, |s| &s.current).clone()
    }

    /// Whether a check can run somewhere: here with a token, or on a connected device.
    fn can_check(&self) -> bool {
        self.token_set() || !self.linked.is_empty()
    }

    /// A check was asked for. While other devices are connected this asks where it should run, except when a
    /// check is already running: then the new one joins it there, so that two devices never work on the same repo.
    fn request_check(&mut self, cmd: Cmd) {
        if self.linked.is_empty() || self.busy {
            self.check_here(cmd);
        } else if let Some(id) = self.busy_there().map(|s| s.id.clone()) {
            self.check_there(id, cmd);
        } else {
            self.pending_where = Some(cmd);
        }
    }

    fn check_there(&mut self, id: String, cmd: Cmd) {
        let tx = self.note_tx.clone();
        std::thread::spawn(move || {
            let (dst, scope) = match cmd {
                Cmd::CheckNow => (None, Scope::ALL),
                Cmd::CheckOne(d) => (Some(d), Scope::ALL),
                Cmd::CheckParts(d, s) => (d, s),
                Cmd::Replace(_) | Cmd::Wake => return, // only for the worker here
            };
            if let Err(e) = live::check_on(&id, dst.as_deref(), scope) {
                tx.send(Note::Refused(format!("The check did not start: {e:#}"))).ok();
            }
        });
    }

    /// Starts a check on this device, asking first when the connection is metered or battery saver is on and the user asked to avoid that.
    fn check_here(&mut self, cmd: Cmd) {
        if self.settings.skip_metered && metered::is_metered() {
            self.metered = true;
            self.pending_for_battery = false;
            self.pending_metered = Some(cmd);
        } else if self.settings.respect_battery_saver && battery::is_saving() {
            self.pending_for_battery = true;
            self.pending_metered = Some(cmd);
        } else {
            self.cmd_tx.send(cmd).ok();
        }
    }

    fn token_value(&self) -> String {
        self.token.lock().map(|t| t.clone()).unwrap_or_default()
    }

    fn token_set(&self) -> bool {
        !self.token_value().is_empty()
    }

    fn reload(&mut self) {
        match self.store.list_mirrors() {
            Ok(m) => self.mirrors = m,
            Err(e) => self.notice = format!("Could not read the mirror list: {e:#}"),
        }
        self.cache_size = None; // what was removed or turned off changes how it is split up
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.store.save_settings(&self.settings) {
            self.notice = format!("Could not save settings: {e:#}");
        }
    }

    fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    fn log_path(&self) -> PathBuf {
        self.logs_dir().join("git-mirror.log")
    }

    /// Called when "Keep logs" is switched, from either the Console or the Settings page.
    fn log_toggled(&mut self) {
        self.save_settings();
        self.apply_settings_side_effects();
        if self.settings.log_to_file {
            sync::log(format!("Keeping logs in {}", self.log_path().display()));
        } else {
            sync::log("Stopped keeping logs.".into());
        }
    }

    fn apply_settings_side_effects(&mut self) {
        sync::set_log_file(self.settings.log_to_file.then(|| self.log_path()));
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
                Event::Current(c) => self.current = c,
                Event::RunFinished => {
                    self.refresh_stats();
                    self.cache_size = None;
                }
                Event::Metered(m) => self.metered = m,
                Event::Progress { label, frac } => self.progress = Some((label, frac)),
                Event::ProgressClear => self.progress = None,
                Event::Status { dst, text } => {
                    self.status.insert(dst, text);
                }
                Event::NextCheck(t) => self.next_check = t,
                Event::MirrorsChanged => {
                    self.reload();
                    self.settings = self.store.load_settings();
                }
                Event::TokenReceived(t) => {
                    self.gh_ok = None;
                    self.token_msg = None;
                    self.spawn_token_check(t);
                }
                Event::Failed(..) => {} // the engine shows the system notification itself
            }
        }
        while let Ok(n) = self.note_rx.try_recv() {
            match n {
                Note::Lan { action, state } => {
                    if let Some(done) = action {
                        self.lan_waiting = false;
                        self.lan_message = done.err().unwrap_or_default();
                    }
                    self.lan_state = state;
                    if lan::info().entering.is_none() {
                        self.lan_code.clear();
                    }
                }
                Note::LanFound(found) => {
                    self.lan_searching = false;
                    self.lan_found = found;
                }
                Note::CacheCleared(text) => {
                    self.cache_clearing = false;
                    self.cache_message = Some(text);
                    self.cache_size = None;
                }
                Note::Refused(s) => {
                    sync::log(s.clone());
                    self.notice = s;
                }
                Note::Msg(s) => {
                    self.creating = false;
                    self.notice = s;
                }
                Note::NewDestination(result) => match result {
                    Ok(msg) => {
                        self.resolve = None;
                        self.notice = msg;
                        self.reload();
                    }
                    Err(e) => match &mut self.resolve {
                        Some(r) => (r.working, r.error) = (false, e),
                        None => self.notice = e,
                    },
                },
                Note::AddMirror(m, msg) => {
                    self.creating = false;
                    match self.store.add_mirror(&m) {
                        Ok(()) => {
                            self.notice = msg;
                            self.new_src.clear();
                            self.new_dst.clear();
                            self.show_add = false;
                        }
                        Err(e) => self.notice = format!("{e:#}"),
                    }
                    self.reload();
                }
                Note::ImportReady { export, skipped } => self.pending_import = Some((export, skipped)),
                Note::Token(r) => {
                    match &r {
                        Ok((login, _)) => {
                            self.gh_ok = Some(true);
                            self.gh_login = Some(login.clone());
                            self.gh_collapse = Some(false); // all good: fold the section away
                        }
                        Err(_) => {
                            self.gh_ok = Some(false);
                            self.gh_collapse = Some(true);
                        }
                    }
                    self.token_msg = Some(r.map(|(_, m)| m));
                }
                Note::SignInCode(code) => {
                    if self.sign_in.is_some() {
                        self.sign_in = Some(Some(code));
                    }
                }
                Note::SignedIn(token) => {
                    self.sign_in = None;
                    self.apply_token(token);
                }
                Note::SignInFailed(e) => {
                    self.sign_in = None;
                    self.sign_in_error = Some(e);
                }
                Note::Folder(p) => {
                    self.settings.downloads_dir = p.display().to_string();
                    self.save_settings();
                }
                Note::Moved(r) => match r {
                    Ok(msg) => self.restart_needed = Some(msg),
                    Err(e) => self.notice = format!("Could not move the data: {e}"),
                },
                Note::Update { result, manual } => {
                    self.update_checking = false;
                    let at = chrono::Local::now().format("%H:%M");
                    match result {
                        Ok(found) => {
                            self.update_status = Some(match &found {
                                Some(r) => format!("Git-Mirror {} is available (checked at {at}).", r.version),
                                None => format!("You have the newest version (checked at {at})."),
                            });
                            if manual {
                                self.update_dismissed = None; // asked on purpose: show the banner again
                            }
                            self.update = found;
                        }
                        Err(e) => self.update_status = Some(format!("Could not check at {at}: {e}")),
                    }
                }
                Note::UpdateProgress { done, total } => {
                    if self.update_progress.is_some() {
                        self.update_progress = Some((done, total));
                    }
                }
                Note::UpdateInstalled(result) => {
                    self.update_progress = None;
                    match result {
                        Ok(update::Installed::Restart) => self.restart_for_update = true,
                        Ok(update::Installed::Opened(path)) => {
                            self.notice = format!(
                                "Downloaded {} and opened it. Finish the installation, then start Git-Mirror again.",
                                path.display()
                            );
                        }
                        Err(e) => {
                            self.notice = format!("Could not update: {e} You can also download it from {}", update::RELEASES_PAGE);
                        }
                    }
                }
            }
        }
    }

    /// Looks for a newer Git-Mirror in the background, for "Check for updates". The automatic checks are
    /// in `watch_updates`.
    fn start_update_check(&mut self, manual: bool) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        let (tx, include_pre) = (self.note_tx.clone(), self.settings.update_prerelease);
        std::thread::spawn(move || {
            let result = update::check(include_pre).map_err(|e| format!("{e:#}"));
            tx.send(Note::Update { result, manual }).ok();
        });
    }

    /// "A new version is available" at the top of the Mirrors tab, until it is closed with "Later".
    fn update_banner(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.update.clone() else { return };
        if self.update_dismissed.as_deref() == Some(r.version.as_str()) {
            return;
        }
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let kind = if r.prerelease { " (pre-release)" } else { "" };
            ui.strong(format!("Git-Mirror {}{kind} is available", r.version));
            ui.label(RichText::new(format!("You have {}.", update::CURRENT)).weak());
            ui.horizontal_wrapped(|ui| {
                self.update_buttons(ui, &r);
                if ui.button("Later").clicked() {
                    self.update_dismissed = Some(r.version.clone());
                }
            });
        });
        ui.add_space(6.0);
    }

    /// Downloads the update in the background and replaces this program with it.
    fn start_install(&mut self, r: Release) {
        if self.update_progress.is_some() {
            return;
        }
        self.update_progress = Some((0, None));
        let tx = self.note_tx.clone();
        std::thread::spawn(move || {
            let report = |done, total| {
                tx.send(Note::UpdateProgress { done, total }).ok();
            };
            let result = update::install(&r, &report).map_err(|e| format!("{e:#}"));
            tx.send(Note::UpdateInstalled(result)).ok();
        });
    }

    fn update_buttons(&mut self, ui: &mut egui::Ui, r: &Release) {
        if let Some((done, total)) = self.update_progress {
            ui.spinner();
            ui.label(match total {
                Some(t) if t > 0 => format!("Downloading {} ({} of {})", r.version, fmt_bytes(done), fmt_bytes(t)),
                _ => format!("Downloading {} ({})", r.version, fmt_bytes(done)),
            });
        } else if r.download.is_some() {
            let hover = if cfg!(any(windows, target_os = "linux")) && !r.file.as_deref().unwrap_or("").ends_with(".deb") {
                "Downloads the new version, replaces this program with it and restarts. Your mirrors and settings are kept."
            } else {
                "Downloads the new version and opens it so your system can install it. Your mirrors and settings are kept."
            };
            let button = ui.add_enabled(!self.busy, egui::Button::new(format!("Update to {}", r.version)));
            if button
                .on_hover_text(hover)
                .on_disabled_hover_text("A check is running. Update when it has finished.")
                .clicked()
            {
                self.start_install(r.clone());
            }
        }
        if ui.button("What's new").clicked() && platform::open_url(&r.page).is_err() {
            self.notice = format!("Could not open your browser. The release is at {}", r.page);
        }
    }

    fn validated_new(&self) -> std::result::Result<Mirror, String> {
        let src = self.new_src.trim().to_string();
        let mut dst = self.new_dst.trim().to_string();
        if !dst.is_empty() && !dst.contains('/') && !self.new_owner.is_empty() {
            dst = format!("{}/{dst}", self.new_owner);
        }
        if src.is_empty() || dst.is_empty() {
            return Err("Fill in both boxes: where to copy from, and which repo to copy into.".into());
        }
        parse_src(&src).map_err(|e| format!("{e:#}"))?;
        validate_dst(&dst).map_err(|e| format!("{e:#}"))?;
        if self.mirrors.iter().any(|m| m.dst.eq_ignore_ascii_case(&dst)) {
            return Err(format!("{dst} is already the destination of another mirror. Each mirror needs its own repo."));
        }
        Ok(Mirror { src, dst, enabled: true, keep_files: self.new_keep, issues: self.new_issues })
    }

    // ---------- top bar ----------

    /// Phone layout: a slim header with the title and the main action.
    fn top_bar_narrow(&mut self, ctx: &egui::Context) {
        let mut ask: Option<Cmd> = None;
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Git Mirror").strong().size(19.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.busy_anywhere() {
                        if ui.button("Stop").clicked() {
                            live::stop_everywhere();
                        }
                        ui.spinner();
                    } else {
                        let ready = self.can_check() && !self.mirrors.is_empty();
                        let issues = self.mirrors.iter().any(|m| m.issues);
                        split_check(ui, ready, issues, &mut ask);
                    }
                    if self.metered {
                        ui.colored_label(AMBER, "Metered");
                    }
                });
            });
            let status = if self.busy {
                "Syncing...".to_string()
            } else if let Some(s) = self.busy_there() {
                format!("Syncing on {}...", s.name)
            } else if !self.token_set() {
                "Not connected to GitHub yet".to_string()
            } else if let Some(t) = &self.next_check {
                format!("Next check {}", t.format("%H:%M"))
            } else {
                "Idle".to_string()
            };
            ui.label(RichText::new(status).small().weak());
            ui.add_space(4.0);
        });
        if let Some(c) = ask {
            self.request_check(c);
        }
    }

    /// Phone layout: big tabs along the bottom, within thumb reach.
    fn bottom_nav(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("nav").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.columns(5, |cols| {
                for (i, (tab, label)) in [(Tab::Mirrors, "Mirrors"), (Tab::Log, "Console"), (Tab::Stats, "Stats"), (Tab::Devices, "Devices"), (Tab::Settings, "Settings")].into_iter().enumerate() {
                    let width = cols[i].available_width();
                    let button = egui::Button::selectable(self.tab == tab, RichText::new(label).size(15.0));
                    if cols[i].add_sized([width, 46.0], button).clicked() {
                        self.tab = tab;
                    }
                }
            });
            ui.add_space(4.0);
        });
    }

    fn top_bar(&mut self, ctx: &egui::Context) {
        if self.narrow {
            return self.top_bar_narrow(ctx);
        }
        let mut ask: Option<Cmd> = None;
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Git Mirror").strong().size(17.0));
                ui.hyperlink_to(RichText::new("built with <3 by Saad1430").weak(), "https://github.com/saad1430");
                ui.separator();
                ui.selectable_value(&mut self.tab, Tab::Mirrors, "Mirrors");
                ui.selectable_value(&mut self.tab, Tab::Log, "Console");
                ui.selectable_value(&mut self.tab, Tab::Stats, "Stats");
                ui.selectable_value(&mut self.tab, Tab::Devices, "Devices");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (hide_label, hide_tip) = if tray::AVAILABLE {
                        ("Hide to tray", "Keeps Git-Mirror running in the system tray. Right-click the tray icon for the menu.")
                    } else {
                        ("Minimize", "Minimizes the window. Checks keep running in the background.")
                    };
                    if ui.button(hide_label).on_hover_text(hide_tip).clicked() {
                        tray::hide_window(ui.ctx());
                    }
                    ui.separator();
                    if self.busy_anywhere() {
                        if ui.button("Stop").on_hover_text("Stops the check. A half-finished upload is cleaned up next time.").clicked() {
                            live::stop_everywhere();
                        }
                        ui.spinner();
                        ui.label(self.busy_there().map_or("Syncing...".into(), |s| format!("Syncing on {}...", s.name)));
                    } else {
                        let ready = self.can_check() && !self.mirrors.is_empty();
                        let issues = self.mirrors.iter().any(|m| m.issues);
                        split_check(ui, ready, issues, &mut ask);
                        match (&self.next_check, self.token_set()) {
                            (_, false) => ui.label("Not connected"),
                            (Some(t), _) => ui.label(format!("Next check {}", t.format("%H:%M"))),
                            (None, _) => ui.label("Idle"),
                        };
                    }
                    if self.metered {
                        ui.colored_label(AMBER, "Metered").on_hover_text("Windows says this connection has a data limit or cost");
                    }
                });
            });
            ui.add_space(4.0);
        });
        if let Some(c) = ask {
            self.request_check(c);
        }
    }

    /// "Quit after the next check" is counting down: shown on every tab, with the chance to cancel.
    fn self_quit_banner(&mut self, ctx: &egui::Context) {
        let Some(left) = selfquit::status().seconds_left else { return };
        egui::TopBottomPanel::bottom("self_quit").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(AMBER, format!("Git-Mirror closes in {left} s, as you asked."));
                if ui.button("Cancel").clicked() {
                    selfquit::cancel();
                }
            });
            ui.add_space(4.0);
        });
    }

    fn progress_bar(&mut self, ctx: &egui::Context) {
        let there = self.busy_there().and_then(|s| s.progress.clone().map(|(label, frac)| (format!("{}: {label}", s.name), frac)));
        let Some((label, frac)) = there.or_else(|| self.progress.clone()) else { return };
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

    // ---------- mirrors tab ----------

    fn mirrors_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.style_mut().interaction.selectable_labels = false; // the home screen is for clicking, not selecting text
            if !self.notice.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(AMBER, &self.notice);
                    if ui.small_button("dismiss").clicked() {
                        self.notice.clear();
                    }
                });
                ui.add_space(6.0);
            }
            self.update_banner(ui);

            if !self.token_set() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.strong("Step 1: connect your GitHub account");
                    ui.label("Git-Mirror needs an access token to copy things into your repositories. It takes about a minute.");
                    if ui.button("Set up my token").clicked() {
                        self.tab = Tab::Settings;
                    }
                });
                ui.add_space(8.0);
            }

            ui.horizontal(|ui| {
                ui.heading("Your mirrors");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.mirrors.len() > 1 {
                        let label = if self.reorder { "Done" } else { "Change order" };
                        if ui.button(label).on_hover_text("Mirrors are checked from top to bottom. Turn this on to move them.").clicked() {
                            self.reorder = !self.reorder;
                            if self.reorder {
                                self.select_mode = false;
                                self.selected.clear();
                            }
                        }
                        let label = if self.select_mode { "Cancel" } else { "Select" };
                        if ui.button(label).on_hover_text("Pick several mirrors to remove them together").clicked() {
                            self.select_mode = !self.select_mode;
                            self.selected.clear();
                            if self.select_mode {
                                self.reorder = false;
                            }
                        }
                    }
                });
            });
            ui.label(
                RichText::new("A mirror copies every release of a repository (files, notes, tags and code) into a repo of yours, and keeps it up to date.")
                    .weak(),
            );
            ui.add_space(6.0);
            self.selection_bar(ui);

            if self.mirrors.is_empty() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label("Nothing is being mirrored yet. Press \"Add a mirror\" below to start.");
                });
            } else if self.narrow {
                self.mirror_cards(ui);
            } else {
                self.mirror_table(ui);
            }

            ui.add_space(14.0);
            self.add_section(ui);
            ui.add_space(10.0);
        });
    }

    /// Shown while picking several mirrors: select all or none, and remove what is ticked.
    fn selection_bar(&mut self, ui: &mut egui::Ui) {
        if !self.select_mode {
            return;
        }
        // Mirrors that were removed elsewhere (for example by an import) can't stay ticked
        let present: HashSet<String> = self.mirrors.iter().map(|m| m.dst.clone()).collect();
        self.selected.retain(|d| present.contains(d));
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let all = !self.mirrors.is_empty() && self.selected.len() == self.mirrors.len();
                if ui.button(if all { "Select none" } else { "Select all" }).clicked() {
                    self.selected = if all { HashSet::new() } else { present };
                }
                let n = self.selected.len();
                if ui.add_enabled(n > 0, egui::Button::new(format!("Remove selected ({n})"))).clicked() {
                    let dsts: Vec<String> = self.mirrors.iter().filter(|m| self.selected.contains(&m.dst)).map(|m| m.dst.clone()).collect();
                    self.pending_remove = Some(PendingRemove { label: String::new(), dsts, reason: None, forget: false });
                }
                ui.label(RichText::new(if n == 0 { "Tick the mirrors to remove.".to_string() } else { format!("{n} selected") }).weak());
            });
        });
        ui.add_space(6.0);
    }

    fn link_for(src: &str) -> String {
        parse_src(src).map(|s| s.link()).unwrap_or_else(|_| src.to_string())
    }

    /// A repo name that shrinks to fit its column, with a copy icon next to it.
    fn repo_cell(&mut self, ui: &mut egui::Ui, key: &str, name: &str, link: String) {
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 36.0).max(24.0);
            ui.scope(|ui| {
                ui.set_max_width(w);
                ui.add(egui::Label::new(name).truncate()); // shows the full text on hover when cut off
            });
            let fresh = matches!(&self.copied, Some((k, t)) if k == key && t.elapsed() < Duration::from_millis(1500));
            let tip = if fresh { "Copied!".to_string() } else { format!("Copy {link}") };
            if copy_icon_button(ui, fresh).on_hover_text(tip).clicked() {
                ui.ctx().copy_text(link);
                self.copied = Some((key.to_string(), Instant::now()));
            }
        });
    }

    fn mirror_table(&mut self, ui: &mut egui::Ui) {
        let mut change: Option<Change> = None;
        let mut remove: Option<PendingRemove> = None;
        let mirrors = self.mirrors.clone();
        let count = mirrors.len();
        let token_ok = self.can_check();
        let busy = self.busy_anywhere();
        let reorder = self.reorder;
        let select = self.select_mode;
        let selected = self.selected.clone();
        let current = self.current_anywhere();

        egui::ScrollArea::horizontal().show(ui, |ui| {
            let mut table = TableBuilder::new(ui)
                .id_salt("mirror_table")
                .striped(true)
                .resizable(true)
                .vscroll(false)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
            if select {
                table = table.column(Column::exact(28.0));
            }
            table = table.column(Column::initial(34.0).at_least(30.0).resizable(false));
            if reorder {
                table = table.column(Column::exact(76.0));
            }
            table
                .column(Column::initial(230.0).at_least(90.0).clip(true))
                .column(Column::initial(230.0).at_least(90.0).clip(true))
                .column(Column::initial(80.0).at_least(60.0).clip(true))
                .column(Column::initial(100.0).at_least(70.0).clip(true))
                // Takes whatever width is left, so the last column stays pinned to the right edge
                .column(Column::remainder().at_least(110.0).resizable(false).clip(true))
                .column(Column::exact(100.0))
                .header(26.0, |mut h| {
                    if select {
                        h.col(|_| {});
                    }
                    h.col(|ui| {
                        ui.strong("On");
                    });
                    if reorder {
                        h.col(|ui| {
                            ui.strong("Order");
                        });
                    }
                    h.col(|ui| {
                        ui.strong("Copy from");
                    });
                    h.col(|ui| {
                        ui.strong("Into");
                    });
                    h.col(|ui| {
                        ui.add(egui::Label::new(RichText::new("Keep files").strong()).show_tooltip_when_elided(false)).on_hover_text("Keep the downloaded release files on this PC after uploading them");
                    });
                    h.col(|ui| {
                        ui.add(egui::Label::new(RichText::new("Issues & PRs").strong()).show_tooltip_when_elided(false)).on_hover_text("Also copy issues and pull requests (GitHub sources only)");
                    });
                    h.col(|ui| {
                        ui.strong("Status");
                    });
                    h.col(|_| {});
                })
                .body(|body| {
                    body.rows(32.0, count, |mut row| {
                        let idx = row.index();
                        let m = &mirrors[idx];
                        if select {
                            row.col(|ui| {
                                let mut picked = selected.contains(&m.dst);
                                if ui.checkbox(&mut picked, "").on_hover_text("Pick this mirror").changed() {
                                    change = Some(Change::Select(m.dst.clone(), picked));
                                }
                            });
                        }
                        row.col(|ui| {
                            let mut on = m.enabled;
                            if ui.checkbox(&mut on, "").on_hover_text("Turn this mirror on or off").changed() {
                                change = Some(Change::Enabled(m.dst.clone(), on));
                            }
                        });
                        if reorder {
                            row.col(|ui| {
                                if icon_btn(ui, "\u{2B06}", "Check this earlier", idx > 0) {
                                    change = Some(Change::Move(m.dst.clone(), -1));
                                }
                                if icon_btn(ui, "\u{2B07}", "Check this later", idx + 1 < count) {
                                    change = Some(Change::Move(m.dst.clone(), 1));
                                }
                            });
                        }
                        row.col(|ui| self.repo_cell(ui, &format!("src:{}", m.dst), &m.src, Self::link_for(&m.src)));
                        row.col(|ui| self.repo_cell(ui, &format!("dst:{}", m.dst), &m.dst, format!("https://github.com/{}", m.dst)));
                        row.col(|ui| {
                            let mut keep = m.keep_files;
                            if ui.checkbox(&mut keep, "").on_hover_text("Applies to releases copied from now on").changed() {
                                change = Some(Change::KeepFiles(m.dst.clone(), keep));
                            }
                        });
                        row.col(|ui| {
                            let mut iss = m.issues;
                            if ui.checkbox(&mut iss, "").on_hover_text("Slow: about one item per second").changed() {
                                change = Some(Change::Issues(m.dst.clone(), iss));
                            }
                        });
                        let text = sync::shown_status(&m.dst, m.enabled, self.status.get(&m.dst).map(String::as_str));
                        let too_big = m.enabled && bigfiles::is_too_big(&text);
                        row.col(|ui| {
                            let color = if text.starts_with("Failed") { Color32::LIGHT_RED } else { ui.visuals().text_color() };
                            if m.enabled && gitops::is_conflict(&text) && ui.button("Resolve").on_hover_text("Choose what to do with the different code there").clicked() {
                                change = Some(Change::Resolve(m.dst.clone()));
                            }
                            if too_big && ui.button("Remove...").on_hover_text("GitHub can't hold this repo, so removing the mirror is recommended").clicked() {
                                remove = Some(PendingRemove { dsts: vec![m.dst.clone()], label: format!("{} into {}", m.src, m.dst), reason: Some(text.clone()), forget: false });
                            }
                            ui.add(egui::Label::new(RichText::new(&text).color(color)).truncate());
                        });
                        row.col(|ui| {
                            let running_this = current.as_deref() == Some(m.dst.as_str());
                            let tip = if running_this {
                                "Running now"
                            } else if busy {
                                "Check this one next: choose what"
                            } else {
                                "Check now: choose what"
                            };
                            let check = action_icon(ui, Icon::Check, tip, token_ok && !running_this);
                            egui::Popup::menu(&check).show(|ui| {
                                if let Some(scope) = check_menu(ui, m.issues) {
                                    change = Some(check_change(&m.dst, scope));
                                }
                            });
                            if action_icon(ui, Icon::Edit, "Change the source", !running_this).clicked() {
                                change = Some(Change::EditSource(m.dst.clone(), m.src.clone()));
                            }
                            if action_icon(ui, Icon::Remove, "Remove this mirror", true).clicked() {
                                remove = Some(PendingRemove { dsts: vec![m.dst.clone()], label: format!("{} into {}", m.src, m.dst), reason: too_big.then(|| text.clone()), forget: false });
                            }
                        });
                    });
                });
        });
        ui.label(RichText::new("Drag the lines between column titles to change their width.").small().weak());

        self.apply_mirror_change(change, remove);
    }

    /// Phone layout: one card per mirror instead of a wide table.
    fn mirror_cards(&mut self, ui: &mut egui::Ui) {
        let mut change: Option<Change> = None;
        let mut remove: Option<PendingRemove> = None;
        let mirrors = self.mirrors.clone();
        let count = mirrors.len();
        let token_ok = self.can_check();
        let busy = self.busy_anywhere();
        let reorder = self.reorder;
        let select = self.select_mode;
        let selected = self.selected.clone();
        let current = self.current_anywhere();

        for (idx, m) in mirrors.iter().enumerate() {
            egui::Frame::group(ui.style()).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if select {
                        let mut picked = selected.contains(&m.dst);
                        if ui.checkbox(&mut picked, "Pick").on_hover_text("Pick this mirror to remove it with others").changed() {
                            change = Some(Change::Select(m.dst.clone(), picked));
                        }
                    }
                    let mut on = m.enabled;
                    if ui.checkbox(&mut on, "").on_hover_text("Turn this mirror on or off").changed() {
                        change = Some(Change::Enabled(m.dst.clone(), on));
                    }
                    ui.add(egui::Label::new(RichText::new(&m.dst).strong().size(15.0)).truncate());
                });
                ui.label(RichText::new(format!("copied from {}", m.src)).small().weak());
                let text = sync::shown_status(&m.dst, m.enabled, self.status.get(&m.dst).map(String::as_str));
                let color = if text.starts_with("Failed") { Color32::LIGHT_RED } else { ui.visuals().text_color() };
                let conflict = m.enabled && gitops::is_conflict(&text);
                let too_big = m.enabled && bigfiles::is_too_big(&text);
                ui.label(RichText::new(&text).color(color));
                if conflict && ui.button("Resolve").clicked() {
                    change = Some(Change::Resolve(m.dst.clone()));
                }

                ui.horizontal_wrapped(|ui| {
                    let mut keep = m.keep_files;
                    if ui.checkbox(&mut keep, "Keep files").changed() {
                        change = Some(Change::KeepFiles(m.dst.clone(), keep));
                    }
                    let mut iss = m.issues;
                    if ui.checkbox(&mut iss, "Issues and PRs").changed() {
                        change = Some(Change::Issues(m.dst.clone(), iss));
                    }
                });

                ui.horizontal(|ui| {
                    let running_this = current.as_deref() == Some(m.dst.as_str());
                    let label = if running_this { "Running..." } else if busy { "Check next" } else { "Check now" };
                    let check = ui.add_enabled(token_ok && !running_this, egui::Button::new(label).min_size(egui::vec2(120.0, 40.0)));
                    egui::Popup::menu(&check).show(|ui| {
                        if let Some(scope) = check_menu(ui, m.issues) {
                            change = Some(check_change(&m.dst, scope));
                        }
                    });
                    if reorder {
                        if icon_btn(ui, "\u{2B06}", "Check this earlier", idx > 0) {
                            change = Some(Change::Move(m.dst.clone(), -1));
                        }
                        if icon_btn(ui, "\u{2B07}", "Check this later", idx + 1 < count) {
                            change = Some(Change::Move(m.dst.clone(), 1));
                        }
                    }
                    if action_icon(ui, Icon::Edit, "Change the source", !running_this).clicked() {
                        change = Some(Change::EditSource(m.dst.clone(), m.src.clone()));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if action_icon(ui, Icon::Remove, "Remove this mirror", true).clicked() {
                            remove = Some(PendingRemove { dsts: vec![m.dst.clone()], label: format!("{} into {}", m.src, m.dst), reason: too_big.then(|| text.clone()), forget: false });
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
        self.apply_mirror_change(change, remove);
    }

    fn ask_resolve(&mut self, dst: String) {
        self.resolve_asked.insert(dst.clone());
        let new_dst = sync::other_name(&dst, &self.mirrors);
        self.resolve = Some(Resolve { dst, replacing: false, new_dst, private: self.new_private, working: false, error: String::new() });
    }

    /// A destination that turned out to hold different code: asks what to do, once by itself and then from the list.
    fn resolve_dialog(&mut self, ctx: &egui::Context) {
        let free = self.edit_source.is_none() && self.pending_where.is_none() && self.pending_metered.is_none() && self.pending_remove.is_none() && self.pending_import.is_none();
        if self.resolve.is_none() && free && self.token_set() {
            let conflict = |m: &&Mirror| m.enabled && self.status.get(&m.dst).is_some_and(|s| gitops::is_conflict(s));
            let next = self.mirrors.iter().filter(conflict).map(|m| m.dst.clone()).find(|d| !self.resolve_asked.contains(d));
            if let Some(dst) = next {
                self.ask_resolve(dst);
            }
        }
        enum Pick {
            Replace,
            New,
            Off,
            Close,
        }
        let ready = self.token_set();
        let running = self.current_anywhere().filter(|_| self.busy_anywhere());
        let Some(r) = &mut self.resolve else { return };
        let Some(m) = self.mirrors.iter().find(|m| m.dst == r.dst) else {
            self.resolve = None; // removed meanwhile, here or on a connected device
            return;
        };
        let running = running.as_deref() == Some(r.dst.as_str());
        let mut pick = None;
        let title = if r.replacing { "Delete what is there?" } else { "The destination has different code" };
        egui::Window::new(title).id(egui::Id::new("resolve")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_max_width(400.0);
            let wide = egui::vec2(ui.available_width(), 32.0);
            if r.replacing {
                ui.label(format!("This deletes all code, branches, tags and releases that are only in {}, and copies {} into it.", r.dst, m.src));
                ui.label("Its issues, pull requests, stars and settings stay.");
                ui.colored_label(AMBER, "This can't be undone.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let delete = egui::Button::new(RichText::new("Delete and replace").color(Color32::LIGHT_RED));
                    if ui.add_enabled(ready && !running, delete).clicked() {
                        pick = Some(Pick::Replace);
                    }
                    if ui.button("Back").clicked() {
                        r.replacing = false;
                    }
                });
                return;
            }
            ui.label(format!("{} holds code that is not in {}. Nothing was overwritten. What should happen?", r.dst, m.src));
            if !ready {
                ui.colored_label(AMBER, "Connect your GitHub account in Settings to change repos from this device.");
            }
            ui.add_space(6.0);
            ui.add_enabled_ui(ready && !r.working && !running, |ui| {
                ui.strong("Copy into a new repo");
                ui.label(RichText::new(format!("{} stays as it is.", r.dst)).small().weak());
                ui.add(egui::TextEdit::singleline(&mut r.new_dst).desired_width(f32::INFINITY));
                ui.checkbox(&mut r.private, "Make the new repo private");
                if ui.add(egui::Button::new("Create and use it").min_size(wide)).clicked() {
                    pick = Some(Pick::New);
                }
                ui.separator();
                ui.strong("Replace what is there");
                if ui.add(egui::Button::new("Delete the old content...").min_size(wide)).clicked() {
                    r.replacing = true;
                }
            });
            ui.separator();
            ui.add_enabled_ui(!r.working, |ui| {
                ui.strong("Stop copying");
                if ui.add(egui::Button::new("Turn this mirror off").min_size(wide)).clicked() {
                    pick = Some(Pick::Off);
                }
            });
            ui.add_space(4.0);
            if running {
                ui.label("This mirror is being checked right now.");
            }
            if !r.error.is_empty() {
                ui.colored_label(AMBER, r.error.as_str());
            }
            ui.horizontal(|ui| {
                if ui.button("Decide later").clicked() {
                    pick = Some(Pick::Close);
                }
                if r.working {
                    ui.spinner();
                }
            });
        });
        let dst = r.dst.clone();
        match pick {
            None => {}
            Some(Pick::New) => {
                (r.working, r.error) = (true, String::new());
                let (new, private) = (r.new_dst.trim().to_string(), r.private);
                let (store, token, tx) = (self.store.clone(), self.token_value(), self.note_tx.clone());
                std::thread::spawn(move || {
                    let done = sync::use_new_destination(&store, &token, &dst, &new, private);
                    if let Ok(msg) = &done {
                        sync::log(msg.clone());
                    }
                    tx.send(Note::NewDestination(done.map_err(|e| format!("{e:#}")))).ok();
                });
            }
            Some(Pick::Replace) => {
                self.resolve = None;
                self.check_here(Cmd::Replace(dst));
            }
            Some(Pick::Off) => {
                self.resolve = None;
                self.apply_mirror_change(Some(Change::Enabled(dst, false)), None);
            }
            Some(Pick::Close) => self.resolve = None,
        }
    }

    fn apply_mirror_change(&mut self, change: Option<Change>, remove: Option<PendingRemove>) {
        if let Some(c) = change {
            let r = match c {
                Change::CheckOne(d) => {
                    self.request_check(Cmd::CheckOne(d));
                    Ok(())
                }
                Change::CheckPart(d, scope) => {
                    self.request_check(Cmd::CheckParts(Some(d), scope));
                    Ok(())
                }
                Change::Resolve(d) => {
                    self.ask_resolve(d);
                    Ok(())
                }
                Change::EditSource(d, src) => {
                    self.edit_source = Some((d, src, String::new()));
                    Ok(())
                }
                Change::Move(d, delta) => self.store.move_mirror(&d, delta),
                Change::Enabled(d, v) => self.store.set_enabled(&d, v),
                Change::KeepFiles(d, v) => self.store.set_keep_files(&d, v),
                Change::Select(d, on) => {
                    if on {
                        self.selected.insert(d);
                    } else {
                        self.selected.remove(&d);
                    }
                    Ok(())
                }
                Change::Issues(d, v) => {
                    if v {
                        self.notice = "Issues and pull requests are copied slowly (at most 20 a minute and 300 an hour, comments included) so GitHub doesn't block your account. Big repos take several checks; each one carries on where the last stopped.".into();
                    }
                    self.store.set_issues(&d, v)
                }
            };
            if let Err(e) = r {
                self.notice = format!("{e:#}");
            }
            self.reload();
        }
        if remove.is_some() {
            self.pending_remove = remove;
        }
    }

    fn add_section(&mut self, ui: &mut egui::Ui) {
        if !self.show_add {
            ui.separator();
            ui.add_space(6.0);
            if ui.add(egui::Button::new(RichText::new("+   Add a mirror").size(17.0)).min_size(egui::vec2(250.0, 44.0))).clicked() {
                self.show_add = true;
                self.new_private = self.settings.new_private;
                self.new_owner = self.default_owner();
            }
            return;
        }
        let field_margin = egui::Margin::symmetric(10, 8);
        egui::Frame::group(ui.style()).inner_margin(egui::Margin::same(20)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Add a mirror").heading().size(22.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        self.show_add = false;
                    }
                });
            });
            ui.add_space(4.0);

            ui.label(RichText::new("Copy from").strong().size(15.0));
            ui.add(
                egui::TextEdit::singleline(&mut self.new_src)
                    .hint_text("owner/repo   or a full link (GitHub, Codeberg, Radicle...)")
                    .margin(field_margin)
                    .desired_width(f32::INFINITY),
            );
            ui.label(
                RichText::new("The repository whose releases you want to copy. GitHub repos can be written as owner/repo. Radicle repositories work too: paste their radicle.network link (only the code and tags are copied, since Radicle has no releases).")
                    .small()
                    .weak(),
            );
            ui.add_space(4.0);

            ui.label(RichText::new("Into").strong().size(15.0));
            let choices = self.owner_choices();
            let shown = |o: &str| if o.is_empty() { "Custom (type owner/name)".to_string() } else { o.to_string() };
            egui::ComboBox::from_id_salt("add_owner").selected_text(shown(&self.new_owner)).show_ui(ui, |ui| {
                for o in choices.iter().map(String::as_str).chain(std::iter::once("")) {
                    ui.selectable_value(&mut self.new_owner, o.to_string(), shown(o));
                }
            });
            ui.add(
                egui::TextEdit::singleline(&mut self.new_dst)
                    .hint_text(if self.new_owner.is_empty() { "owner/new-repo-name" } else { "new-repo-name" })
                    .margin(field_margin)
                    .desired_width(f32::INFINITY),
            );
            ui.label(RichText::new("The GitHub repo that receives the copy, under you or an organization.").small().weak());
            ui.add_space(4.0);

            ui.label(RichText::new("Options").strong().size(15.0));
            ui.checkbox(&mut self.new_keep, "Keep the downloaded files on this PC");
            ui.checkbox(&mut self.new_issues, "Also copy issues and pull requests (slow, GitHub sources only)");
            ui.checkbox(&mut self.new_create, "Create the repo for me if it doesn't exist");
            ui.add_enabled(self.new_create, egui::Checkbox::new(&mut self.new_private, "Make the new repo private"));
            ui.add_space(8.0);

            let narrow = self.narrow;
            let layout = if narrow { egui::Layout::top_down(egui::Align::Min) } else { egui::Layout::left_to_right(egui::Align::Center) };
            ui.with_layout(layout, |ui| {
                let width = if narrow { ui.available_width() } else { 250.0 };
                let button = egui::Button::new(RichText::new("Add").size(15.0)).min_size(egui::vec2(width, 42.0));
                if ui.add_enabled(!self.creating, button).clicked() {
                    match self.validated_new() {
                        Err(e) => self.notice = e,
                        Ok(_) if self.new_create && !self.token_set() => {
                            self.notice = "Connect your GitHub account in Settings first, or untick \"Create the repo for me\".".into();
                        }
                        Ok(m) if self.new_create => self.start_create(m),
                        Ok(m) => match self.store.add_mirror(&m) {
                            Ok(()) => {
                                self.new_src.clear();
                                self.new_dst.clear();
                                self.notice.clear();
                                self.show_add = false;
                                self.reload();
                            }
                            Err(e) => self.notice = format!("{e:#}"),
                        },
                    }
                }
                if self.creating {
                    ui.spinner();
                }
            });
            if !self.notice.is_empty() {
                ui.colored_label(AMBER, &self.notice);
            }
        });
    }

    /// The signed-in account and the saved owners, the default one first.
    fn owner_choices(&self) -> Vec<String> {
        let mut list: Vec<String> = Vec::new();
        let preferred = self.settings.default_owner.trim().to_string();
        for o in std::iter::once(preferred).chain(self.gh_login.clone()).chain(self.settings.owners()) {
            if !o.is_empty() && !list.iter().any(|x| x.eq_ignore_ascii_case(&o)) {
                list.push(o);
            }
        }
        list
    }

    fn default_owner(&self) -> String {
        self.owner_choices().into_iter().next().unwrap_or_default()
    }

    fn start_create(&mut self, m: Mirror) {
        let token = self.token_value();
        let private = self.new_private;
        let tx = self.note_tx.clone();
        self.creating = true;
        self.notice = format!("Creating {}...", m.dst);
        std::thread::spawn(move || {
            let note = match sync::repo_exists(&token, &m.dst) {
                Ok(true) => Note::AddMirror(m.clone(), format!("{} already exists, so the mirror was added.", m.dst)),
                Ok(false) => match sync::create_repo(&token, &m.dst, private) {
                    Ok(url) => Note::AddMirror(m.clone(), format!("Created {url} and added the mirror.")),
                    Err(e) => Note::Msg(format!(
                        "Could not create {}: {e:#}. Your token needs permission to create repositories.",
                        m.dst
                    )),
                },
                Err(e) => Note::Msg(format!("Could not check {}: {e:#}", m.dst)),
            };
            let (Note::AddMirror(_, msg) | Note::Msg(msg)) = &note else { unreachable!() };
            sync::log(msg.clone());
            tx.send(note).ok();
        });
    }

    // ---------- stats tab ----------

    fn stats_tab(&mut self, ui: &mut egui::Ui) {
        let now = stats::snapshot();
        let live = now.since(&self.base); // work done since the totals were last read from the database
        let t = &self.totals;
        let all_down = t.down as u64 + live.down;
        let all_up = t.up as u64 + live.up;
        let narrow = self.narrow;
        let cols = if narrow { 2 } else { 4 };
        let row = move |ui: &mut egui::Ui, a: &str, av: String, b: &str, bv: String| {
            ui.label(a);
            ui.strong(av);
            if narrow {
                ui.end_row();
            }
            ui.label(b);
            ui.strong(bv);
            ui.end_row();
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.style_mut().interaction.selectable_labels = false;
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.heading("Since you opened Git-Mirror");
                egui::Grid::new("s_session").num_columns(cols).spacing([30.0, 6.0]).show(ui, |ui| {
                    row(ui, "Started at", local_datetime(&stats::started_at()), "Actual time working", fmt_duration(stats::working_secs()));
                    row(ui, "Checks run", now.runs.to_string(), "Releases copied", now.releases.to_string());
                    row(ui, "Files copied", now.assets.to_string(), "Issues and PRs copied", now.issues.to_string());
                    row(ui, "Downloaded", fmt_bytes(now.down), "Uploaded", fmt_bytes(now.up));
                    row(ui, "Internet used (total)", fmt_bytes(now.total()), "Errors", now.errors.to_string());
                });
            });
            ui.add_space(10.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.heading("All time");
                egui::Grid::new("s_all").num_columns(cols).spacing([30.0, 6.0]).show(ui, |ui| {
                    row(ui, "Checks run", (t.runs as u64 + live.runs).to_string(), "Checks skipped (metered, battery saver)", t.skipped.to_string());
                    row(ui, "Releases copied", (t.releases as u64 + live.releases).to_string(), "Files copied", (t.assets as u64 + live.assets).to_string());
                    row(ui, "Issues and PRs copied", (t.issues as u64 + live.issues).to_string(), "Errors", (t.errors as u64 + live.errors).to_string());
                    row(ui, "Downloaded", fmt_bytes(all_down), "Uploaded", fmt_bytes(all_up));
                    row(ui, "Internet used (total)", fmt_bytes(all_down + all_up), "Counting since", t.first.as_deref().map(stored_datetime).unwrap_or_else(|| "-".into()));
                });
            });
            ui.add_space(10.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.heading("Mirrors");
                let on = self.mirrors.iter().filter(|m| m.enabled).count();
                let keep = self.mirrors.iter().filter(|m| m.keep_files).count();
                let iss = self.mirrors.iter().filter(|m| m.issues).count();
                ui.label(format!("{} mirrors in total: {} on, {} keeping files, {} copying issues and PRs", self.mirrors.len(), on, keep, iss));
                if let Some(r) = &self.last_run {
                    ui.label(format!(
                        "Last check: {} ({}), took {}, {} mirrors, {} used",
                        stored_datetime(&r.started),
                        r.kind,
                        fmt_duration(r.seconds.max(0) as u64),
                        r.mirrors,
                        fmt_bytes((r.down + r.up) as u64)
                    ));
                }
                if !self.mirrors.is_empty() {
                    ui.add_space(6.0);
                    if narrow {
                        for m in &self.mirrors {
                            let u = self.usage.get(&m.dst.to_lowercase()).cloned().unwrap_or_default();
                            ui.label(RichText::new(&m.dst).strong());
                            ui.label(
                                RichText::new(format!(
                                    "{} releases, {} down, {} up, last success {}",
                                    u.releases,
                                    fmt_bytes(u.down as u64),
                                    fmt_bytes(u.up as u64),
                                    u.last_ok.as_deref().map(stored_datetime).unwrap_or_else(|| "-".into())
                                ))
                                .small()
                                .weak(),
                            );
                        }
                    } else {
                        egui::Grid::new("s_mirrors").striped(true).num_columns(5).spacing([24.0, 6.0]).show(ui, |ui| {
                            for h in ["Mirror", "Releases copied", "Downloaded", "Uploaded", "Last success"] {
                                ui.strong(h);
                            }
                            ui.end_row();
                            for m in &self.mirrors {
                                let u = self.usage.get(&m.dst.to_lowercase()).cloned().unwrap_or_default();
                                ui.label(&m.dst);
                                ui.label(u.releases.to_string());
                                ui.label(fmt_bytes(u.down as u64));
                                ui.label(fmt_bytes(u.up as u64));
                                ui.label(u.last_ok.as_deref().map(stored_datetime).unwrap_or_else(|| "-".into()));
                                ui.end_row();
                            }
                        });
                    }
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Open the stats folder").clicked() {
                    let dir = self.data_dir.join("stats");
                    std::fs::create_dir_all(&dir).ok();
                    stats::write_summary(&dir, &self.store);
                    platform::open_path(&dir).ok();
                }
                if ui.button("Reset statistics").clicked() {
                    self.confirm_reset = true;
                }
            });
            ui.label(
                RichText::new("Every check is also saved in the stats folder (runs.csv and summary.json). Numbers are close estimates of what Git-Mirror sent and received; your provider may count a little more.")
                    .small()
                    .weak(),
            );
            ui.add_space(10.0);
        });
    }

    // ---------- activity tab ----------

    fn log_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Clear").clicked() {
                self.log.clear();
            }
            if ui.button("Copy all").clicked() {
                ui.ctx().copy_text(self.log.join("\n"));
            }
            if ui
                .checkbox(&mut self.auto_scroll, "Auto-scroll")
                .on_hover_text("Jump to the newest line as it arrives. Turn off to read older lines in peace.")
                .changed()
                && self.auto_scroll
            {
                self.log_drawn = usize::MAX; // jump down right away
            }
            if ui
                .checkbox(&mut self.settings.log_to_file, "Keep logs")
                .on_hover_text("Saves everything shown here to a file in the logs folder, for debugging. Off by default.")
                .changed()
            {
                self.log_toggled();
            }
            if self.settings.log_to_file && ui.button("Open logs folder").clicked() {
                std::fs::create_dir_all(self.logs_dir()).ok();
                platform::open_path(&self.logs_dir()).ok();
            }
            ui.label(format!("{} lines", self.log.len()));
        });
        ui.separator();
        if self.log.is_empty() {
            ui.label(RichText::new("Nothing has happened yet. What Git-Mirror is doing shows up here while mirrors sync.").weak());
        }
        let jump = self.auto_scroll && self.log.len() != self.log_drawn;
        self.log_drawn = self.log.len();
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(self.auto_scroll).show(ui, |ui| {
            for line in &self.log {
                ui.label(RichText::new(line).monospace());
            }
            if jump {
                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
            }
        });
    }

    // ---------- settings tab ----------

    /// Runs what was clicked away from the window, then reads the connected device again.
    fn lan_job(&mut self, ctx: &egui::Context, job: impl FnOnce() -> Result<()> + Send + 'static) {
        if self.lan_waiting {
            return;
        }
        self.lan_waiting = true;
        self.lan_message.clear();
        self.lan_read(ctx, Some(job));
    }

    fn lan_read<F: FnOnce() -> Result<()> + Send + 'static>(&mut self, ctx: &egui::Context, job: Option<F>) {
        self.lan_polled = Some(Instant::now());
        let (tx, ctx) = (self.note_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let action = job.map(|j| j().map_err(|e| format!("{e:#}")));
            let info = lan::info();
            // With one common list, the Mirrors tab already shows everything
            let state = (info.paired && !info.what.mirrors).then(|| lan::remote("state", serde_json::json!({})).ok()).flatten();
            tx.send(Note::Lan { action, state }).ok();
            ctx.request_repaint();
        });
    }

    fn lan_command(&mut self, ctx: &egui::Context, method: &'static str, args: serde_json::Value) {
        self.lan_job(ctx, move || lan::remote(method, args).map(drop));
    }

    /// Asks a shared device to show its code.
    fn lan_ask(&mut self, ctx: &egui::Context, address: String) {
        self.lan_code.clear();
        self.lan_job(ctx, move || pair::ask(&address));
    }

    fn devices_tab(&mut self, ui: &mut egui::Ui) {
        if !std::mem::replace(&mut self.devices_shown, true) {
            lan::scan(true);
        }
        // A window left open in the background, or hidden in the tray, doesn't keep a scan going
        if ui.input(|i| i.focused) {
            lan::devices_open();
        }
        let info = lan::info();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if info.paired {
                self.connected_cards(ui, &info);
                self.share_card(ui, &info);
                return;
            }
            self.share_card(ui, &info);
            if info.sharing {
                self.sharing_cards(ui, &info);
            } else if let Some(name) = &info.entering {
                self.code_card(ui, name);
            } else {
                self.search_cards(ui);
            }
        });
    }

    fn share_card(&mut self, ui: &mut egui::Ui, info: &lan::Info) {
        lan_card(ui, |ui| {
            let mut on = info.sharing;
            let hint = if info.paired {
                format!("Turning this on disconnects from {}, and lets other devices connect to this one instead.", info.paired_name)
            } else if info.sharing {
                "Other devices on this network can connect to this one.".into()
            } else {
                "Off: this device connects to another one that is shared. Turn it on to let others connect to this one.".into()
            };
            let label = RichText::new("Share this device");
            if ui.checkbox(&mut on, if info.paired { label } else { label.heading() }).changed() {
                self.lan_message = lan::set_sharing(on).err().map(|e| format!("{e:#}")).unwrap_or_default();
                self.lan_state = None;
                self.lan_found.clear();
                self.lan_searched = None;
            }
            ui.label(RichText::new(hint).weak());
        });
        self.lan_problem(ui);
    }

    /// Why the last click did not work.
    fn lan_problem(&self, ui: &mut egui::Ui) {
        if !self.lan_message.is_empty() {
            ui.colored_label(AMBER, &self.lan_message);
            ui.add_space(6.0);
        }
    }

    /// Shared: how others get in, and who did.
    fn sharing_cards(&mut self, ui: &mut egui::Ui, info: &lan::Info) {
        ui.ctx().request_repaint_after(Duration::from_secs(2)); // devices come and go
        lan_card(ui, |ui| {
            ui.heading("Connect another device");
            if let Some(e) = &info.error {
                ui.colored_label(AMBER, e);
            }
            ui.horizontal_wrapped(|ui| {
                draw_qr(ui, &info.qr);
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.label("1. Open Devices in Git-Mirror on the other device.");
                    ui.label(format!("2. Press Connect next to \"{}\".", info.name));
                    ui.label("3. A 6-digit code appears here. Type it there.");
                    ui.add_space(6.0);
                    ui.label(RichText::new("Or scan the picture with a phone: Devices, then \"Scan a QR code\".").weak());
                    ui.add_space(6.0);
                    if let Some(a) = &info.address {
                        ui.label(RichText::new(format!("Address: {a}")).small().weak());
                    }
                });
            });
            let mut give = info.give_account;
            if ui
                .checkbox(&mut give, "Let connected devices share the GitHub sign-in")
                .on_hover_text("A connected device that asks for it gets this sign-in, or gives its own if there is none here.")
                .changed()
            {
                lan::set_give_account(give).ok();
            }
        });
        lan_card(ui, |ui| {
            ui.heading("Paired devices");
            if info.clients.is_empty() {
                ui.label(RichText::new("None yet.").weak());
            } else {
                ui.label(RichText::new("They connect by themselves while both are on this network. Mirrors and Console then show both live.").weak());
            }
            for d in &info.clients {
                self.device_line(ui, d);
                if ui.small_button("Remove").on_hover_text("Disconnects it. To connect again it needs a new code.").clicked() {
                    lan::remove_client(&d.id).ok();
                }
            }
        });
    }

    /// A device's name, version and whether it is there; when the versions differ, what to do about it.
    fn device_line(&mut self, ui: &mut egui::Ui, d: &lan::Device) {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(if d.online { GREEN } else { Color32::GRAY }, if d.online { "Online" } else { "Offline" });
            ui.strong(&d.name);
            ui.label(RichText::new(version_text(d.version.as_deref())).weak());
        });
        let Some(advice) = &d.advice else { return };
        ui.colored_label(AMBER, advice);
        if d.versions == lan::Versions::UpdateThis && ui.button("Update this device").clicked() {
            self.tab = Tab::Settings;
            self.settings_jump = SETTINGS_SECTIONS.iter().position(|s| *s == "Updates");
            self.start_update_check(true);
        }
    }

    /// Starts a scan of the network, or stops the one that is going on.
    fn scan_button(&mut self, ui: &mut egui::Ui, scanning: bool) {
        if ui.button(if scanning { "Stop scanning" } else { "Scan devices" }).clicked() {
            lan::scan(!scanning);
            self.lan_searched = None;
        }
        if scanning {
            ui.spinner();
        }
    }

    /// Not shared and not connected: the shared devices around, and a way in with their code.
    fn search_cards(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let scanning = lan::scanning();
        if scanning && !self.lan_searching && self.lan_searched.is_none_or(|t| t.elapsed() >= Duration::from_secs(4)) {
            self.lan_searching = true;
            self.lan_searched = Some(Instant::now());
            let (tx, ctx) = (self.note_tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                tx.send(Note::LanFound(lan::search())).ok();
                ctx.request_repaint();
            });
        }
        ctx.request_repaint_after(Duration::from_secs(4));
        lan_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Shared devices on this network");
                self.scan_button(ui, scanning);
            });
            if !scanning && self.lan_found.is_empty() {
                ui.label(RichText::new("Not scanning. Turn on \"Share this device\" on the other one, then press Scan devices.").weak());
            } else if self.lan_found.is_empty() {
                ui.label(RichText::new("Looking... Turn on \"Share this device\" on the other one, and it shows up here.").weak());
            }
            for f in self.lan_found.clone() {
                ui.horizontal(|ui| {
                    ui.strong(&f.name);
                    ui.label(RichText::new(version_text(f.version.as_deref())).weak());
                    let ready = !self.lan_waiting && f.versions == lan::Versions::Same;
                    if ui.add_enabled(ready, egui::Button::new("Connect")).on_disabled_hover_text("Both need the same version").clicked() {
                        self.lan_ask(&ctx, f.address.clone());
                    }
                });
                match f.versions {
                    lan::Versions::Same => {}
                    lan::Versions::UpdateThis => {
                        ui.colored_label(AMBER, format!("This device has the older version {}. Update it to sync with {}.", update::CURRENT, f.name));
                    }
                    lan::Versions::UpdateOther => {
                        ui.colored_label(AMBER, format!("{} is behind this device ({}). Update it to sync with it.", f.name, update::CURRENT));
                    }
                }
            }
        });
        lan_card(ui, |ui| {
            egui::CollapsingHeader::new("The other device is not listed").show(ui, |ui| {
                ui.label(
                    RichText::new("Both have to be on the same network, and a firewall may ask whether Git-Mirror can use it. You can also type the address shown on the other device.")
                        .weak(),
                );
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.lan_address).hint_text("Address, such as 192.168.1.20"));
                    let ready = !self.lan_waiting && !self.lan_address.trim().is_empty();
                    if ui.add_enabled(ready, egui::Button::new("Connect")).clicked() {
                        self.lan_ask(&ctx, self.lan_address.clone());
                    }
                });
            });
        });
    }

    /// The shared device shows a code: here it is typed.
    fn code_card(&mut self, ui: &mut egui::Ui, name: &str) {
        let ctx = ui.ctx().clone();
        lan_card(ui, |ui| {
            ui.heading(format!("Connect to {name}"));
            ui.label(format!("{name} now shows a 6-digit code. Type it here:"));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let box_ = egui::TextEdit::singleline(&mut self.lan_code).hint_text("000 000").font(egui::FontId::monospace(24.0)).desired_width(130.0);
                let field = ui.add(box_);
                if self.lan_code.is_empty() && !field.has_focus() && !self.lan_waiting {
                    field.request_focus();
                }
                let digits = self.lan_code.chars().filter(char::is_ascii_digit).count();
                let ready = !self.lan_waiting && digits == 6;
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.add_enabled(ready, egui::Button::new("Connect").min_size(egui::vec2(90.0, 34.0))).clicked() || (enter && ready) {
                    let code = self.lan_code.clone();
                    self.lan_job(&ctx, move || pair::enter(&code));
                }
                if self.lan_waiting {
                    ui.spinner();
                } else if ui.button("Cancel").clicked() {
                    pair::cancel();
                    self.lan_message.clear();
                }
            });
        });
    }

    /// Another device wants to connect to this one: its code, whichever tab is open.
    fn asking_dialog(&mut self, ctx: &egui::Context) {
        let Some((name, code)) = pair::asking() else {
            self.lan_asked = false;
            return;
        };
        if !std::mem::replace(&mut self.lan_asked, true) {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        egui::Window::new(format!("{name} wants to connect")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_max_width(320.0);
            ui.label(format!("Type this code on {name}:"));
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new(code).monospace().size(40.0).strong());
                ui.add_space(8.0);
            });
            ui.label(RichText::new("Connected devices can start checks here and change the mirror list.").weak());
            ui.add_space(6.0);
            if ui.button("Refuse").clicked() {
                pair::refuse();
            }
        });
    }

    /// Connected to a shared device, or trying to reach it again.
    fn connected_cards(&mut self, ui: &mut egui::Ui, info: &lan::Info) {
        let ctx = ui.ctx().clone();
        if !info.what.mirrors && !self.lan_waiting && self.lan_polled.is_none_or(|t| t.elapsed() >= Duration::from_secs(4)) {
            self.lan_read(&ctx, None::<fn() -> Result<()>>);
        }
        ctx.request_repaint_after(Duration::from_secs(1));
        let online = info.peer.as_ref().is_some_and(|p| p.online);
        let same = info.peer.as_ref().is_none_or(|p| p.versions == lan::Versions::Same);
        let name = &info.paired_name;
        lan_card(ui, |ui| {
            if online {
                ui.heading(format!("Connected to {name}"));
            } else if info.problem.is_some() {
                ui.heading(format!("{name} can't be reached"));
                ui.label("That device has to be on, shared and on this network. A scan finds it again.");
            } else if info.scanning {
                ui.heading(format!("Looking for {name}..."));
            } else {
                ui.heading(format!("Not connected to {name}"));
            }
            if online {
                if let Some(p) = &info.peer {
                    self.device_line(ui, p);
                }
                if same {
                    let doing = match self.linked.iter().find(|s| s.busy) {
                        _ if self.busy => "A check is running on this device.".to_string(),
                        Some(s) => format!("A check is running on {}.", s.name),
                        None => "No check is running.".into(),
                    };
                    ui.label(format!("{doing} Mirrors and Console show both devices live. Check now asks which one should do it."));
                }
            } else if let Some(p) = &info.problem {
                ui.colored_label(AMBER, p);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let leave = if online { "Disconnect" } else { "Forget this device" };
                if ui.button(leave).clicked() {
                    lan::unpair().ok();
                    self.lan_state = None;
                    self.lan_message.clear();
                    self.lan_searched = None;
                }
                if !online {
                    self.scan_button(ui, info.scanning);
                }
                if self.lan_waiting {
                    ui.spinner();
                }
            });
        });
        self.lan_problem(ui);
        lan_card(ui, |ui| {
            let mut what = info.what;
            let mut auto = info.auto;
            ui.heading("Keep the same on both");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut what.mirrors, "Mirror list");
                ui.checkbox(&mut what.settings, "Settings");
                ui.checkbox(&mut what.history, "Stats and history");
                ui.checkbox(&mut what.account, "GitHub sign-in").on_hover_text("The shared device has to allow this too.");
            });
            if what != info.what {
                lan::set_what(what).ok();
            }
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut auto, "Automatically").changed() {
                    lan::set_auto(auto).ok();
                }
                if ui.add_enabled(online && same && !self.lan_waiting, egui::Button::new("Copy changes now")).clicked() {
                    self.lan_job(&ctx, || {
                        lan::sync_now().ok(); // the outcome is shown next to the button
                        Ok(())
                    });
                }
                if online && same {
                    ui.label(RichText::new(&info.last).weak());
                }
            });
        });
        if online && same && !info.what.mirrors {
            self.remote_mirrors(ui, name);
        }
    }

    fn remote_mirrors(&mut self, ui: &mut egui::Ui, name: &str) {
        let Some(state) = self.lan_state.clone() else { return };
        let ctx = ui.ctx().clone();
        lan_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(format!("Mirrors on {name}"));
                if state["busy"] == true {
                    ui.spinner();
                    if ui.button("Stop").clicked() {
                        self.lan_command(&ctx, "stop", serde_json::json!({}));
                    }
                } else if ui.button("Check all").clicked() {
                    self.lan_command(&ctx, "check", serde_json::json!({}));
                }
            });
            let mirrors = state["mirrors"].as_array().cloned().unwrap_or_default();
            if mirrors.is_empty() {
                ui.label(RichText::new("None yet.").weak());
            }
            for m in &mirrors {
                let dst = m["dst"].as_str().unwrap_or("").to_string();
                ui.horizontal(|ui| {
                    let mut on = m["enabled"] == true;
                    if ui.checkbox(&mut on, "").on_hover_text("On or off on that device").changed() {
                        self.lan_command(&ctx, "set_enabled", serde_json::json!({ "dst": dst, "on": on }));
                    }
                    if action_icon(ui, Icon::Check, "Check this one on that device", true).clicked() {
                        self.lan_command(&ctx, "check", serde_json::json!({ "dst": dst }));
                    }
                    ui.label(RichText::new(&dst).strong());
                    ui.add(egui::Label::new(m["status"].as_str().unwrap_or("")).truncate());
                });
            }
        });
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        const N: usize = SETTINGS_SECTIONS.len();

        // Quick jump list on the left: shows where you are and lets you hop between sections
        if !self.narrow {
        egui::SidePanel::left("settings_nav").resizable(false).exact_width(200.0).show_inside(ui, |ui| {
            ui.add_space(10.0);
            ui.label(RichText::new("JUMP TO").small().weak());
            ui.add_space(6.0);
            for (i, name) in SETTINGS_SECTIONS.iter().enumerate() {
                ui.horizontal(|ui| {
                    let active = self.settings_active == i;
                    if ui.selectable_label(active, RichText::new(*name).size(15.0)).clicked() {
                        self.settings_jump = Some(i);
                    }
                    if i == 0 {
                        if let Some(ok) = self.gh_ok {
                            paint_status(ui, ok);
                        }
                    }
                    if i == 6 && selfquit::status().armed {
                        ui.colored_label(AMBER, "on"); // the quit switch is easy to forget about
                    }
                });
                ui.add_space(2.0);
            }
        });
        }

        egui::CentralPanel::default().show_inside(ui, |ui| {
            let mut tops = [0f32; N];
            let out = egui::ScrollArea::vertical().id_salt("settings_scroll").auto_shrink([false, false]).show(ui, |ui| {
                if !self.notice.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(AMBER, &self.notice);
                        if ui.small_button("dismiss").clicked() {
                            self.notice.clear();
                        }
                    });
                    ui.add_space(6.0);
                }
                for (i, top) in tops.iter_mut().enumerate() {
                    *top = ui.cursor().top();
                    if self.settings_jump == Some(i) {
                        ui.scroll_to_rect(egui::Rect::from_min_size(ui.cursor().min, egui::vec2(1.0, 1.0)), Some(egui::Align::TOP));
                        self.settings_jump = None;
                    }
                    match i {
                        0 => self.token_section(ui),
                        1 => self.checking_section(ui),
                        2 => self.appearance_section(ui),
                        3 => self.files_section(ui),
                        4 => self.backup_section(ui),
                        5 => self.updates_section(ui),
                        6 => self.session_section(ui),
                        _ => self.troubleshooting_section(ui),
                    }
                    ui.add_space(10.0);
                }
                ui.add_space(ui.clip_rect().height() * 0.6); // lets the last sections scroll up to the top
            });
            let visible_top = out.inner_rect.top();
            self.settings_active = (0..N).rev().find(|&i| tops[i] <= visible_top + 14.0).unwrap_or(0);
        });
    }

    fn spawn_token_check(&self, t: String) {
        let tx = self.note_tx.clone();
        std::thread::spawn(move || {
            tx.send(Note::Token(account::verify_token(&t))).ok();
        });
    }

    /// Starts "Sign in with GitHub": asks for a code, then waits in the background for the user to enter it.
    fn start_sign_in(&mut self) {
        self.sign_in = Some(None);
        self.sign_in_error = None;
        self.sign_in_cancel.store(false, Ordering::SeqCst);
        let (tx, cancel) = (self.note_tx.clone(), self.sign_in_cancel.clone());
        std::thread::spawn(move || {
            let result = account::start_sign_in().and_then(|code| {
                tx.send(Note::SignInCode(code.clone())).ok();
                account::finish_sign_in(&code, &cancel)
            });
            let note = match result {
                Ok(token) => Note::SignedIn(token),
                Err(_) if cancel.load(Ordering::SeqCst) => return,
                Err(e) => Note::SignInFailed(format!("{e:#}")),
            };
            tx.send(note).ok();
        });
    }

    fn cancel_sign_in(&mut self) {
        self.sign_in_cancel.store(true, Ordering::SeqCst);
        self.sign_in = None;
    }

    fn token_section(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Open while not connected, folded away once GitHub accepted the token
            let id = ui.make_persistent_id("github_section");
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, !self.token_set());
            if let Some(open) = self.gh_collapse.take() {
                state.set_open(open);
            }
            state
                .show_header(ui, |ui| {
                    ui.heading("GitHub connection");
                    match self.gh_ok {
                        Some(ok) => paint_status(ui, ok),
                        None if self.token_set() => {
                            ui.spinner();
                        }
                        None => {}
                    }
                    if let (Some(true), Some(login)) = (self.gh_ok, &self.gh_login) {
                        ui.label(RichText::new(format!("signed in as {login}")).weak());
                    }
                })
                .body(|ui| self.token_body(ui));
        });
    }

    fn token_body(&mut self, ui: &mut egui::Ui) {
        ui.label(if self.token_set() {
            "Connected. You can sign in again or switch accounts at any time."
        } else {
            "Connect your GitHub account so Git-Mirror can copy into your repositories."
        });
        ui.add_space(6.0);
        if account::sign_in_available() {
            self.sign_in_ui(ui);
            ui.add_space(8.0);
            egui::CollapsingHeader::new("Or use a personal access token instead").id_salt("pat_fallback").show(ui, |ui| self.token_paste_ui(ui));
        } else {
            self.token_paste_ui(ui);
        }
        if HAS_CRED_STORE {
            ui.checkbox(&mut self.remember_token, format!("Remember the sign-in on this computer ({CRED_STORE_NAME})"));
        }
        match &self.token_msg {
            Some(Ok(m)) => {
                ui.colored_label(GREEN, m);
            }
            Some(Err(m)) => {
                ui.colored_label(Color32::LIGHT_RED, m);
            }
            None => {}
        }
        if HAS_CRED_STORE && ui.small_button("Forget the saved token").clicked() {
            self.notice = match forget_token() {
                Ok(()) => "Saved token removed. The one in use stays until you close the app.".into(),
                Err(e) => format!("Could not remove it: {e}"),
            };
        }
        ui.label(RichText::new("The token is never written to the database, the log or backups.").small().weak());
    }

    fn sign_in_ui(&mut self, ui: &mut egui::Ui) {
        match self.sign_in.clone() {
            None => {
                let button = egui::Button::new(RichText::new("Sign in with GitHub").size(15.0)).min_size(egui::vec2(220.0, 36.0));
                if ui.add(button).clicked() {
                    self.start_sign_in();
                }
                ui.label(RichText::new("Your browser opens github.com. Enter the short code shown here and approve. No copying or pasting of tokens.").small().weak());
                if let Some(e) = &self.sign_in_error {
                    ui.colored_label(Color32::LIGHT_RED, e);
                }
            }
            Some(None) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Asking GitHub for a sign-in code...");
                    if ui.button("Cancel").clicked() {
                        self.cancel_sign_in();
                    }
                });
            }
            Some(Some(code)) => {
                ui.label("Enter this code on GitHub:");
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&code.user_code).monospace().size(26.0).strong());
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(code.user_code.clone());
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Copy code and open GitHub").clicked() {
                        ui.ctx().copy_text(code.user_code.clone());
                        if platform::open_url(&code.verification_uri).is_err() {
                            self.notice = format!("Could not open your browser. Go to {} yourself.", code.verification_uri);
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.cancel_sign_in();
                    }
                });
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(format!("Waiting for you to approve at {}", code.verification_uri)).weak());
                });
            }
        }
    }

    fn token_paste_ui(&mut self, ui: &mut egui::Ui) {
        ui.label("1.  Press the button below. GitHub opens in your browser (log in if it asks).");
        ui.label("2.  The form is already filled in, with the \"repo\" and \"workflow\" boxes ticked. Leave them.");
        ui.label("3.  Pick how long the token should last, then press the green \"Generate token\" button at the bottom.");
        ui.label("4.  Copy the token that appears (it starts with ghp_). GitHub only shows it once.");
        ui.label("5.  Paste it into the box here and press \"Use this token\".");
        ui.add_space(6.0);
        if ui.button("Open GitHub to create my token").clicked() && platform::open_url(TOKEN_PAGE).is_err() {
            self.notice = format!("Could not open your browser. Open this link yourself: {TOKEN_PAGE}");
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.token_input).password(true).hint_text("paste your token here").desired_width(360.0));
            if ui.add_enabled(!self.token_input.trim().is_empty(), egui::Button::new("Use this token")).clicked() {
                let t = self.token_input.trim().to_string();
                self.token_input.clear();
                self.apply_token(t);
            }
        });
    }

    fn apply_token(&mut self, t: String) {
        if let Ok(mut g) = self.token.lock() {
            *g = t.clone();
        }
        if self.remember_token && HAS_CRED_STORE {
            if let Err(e) = save_token(&t) {
                self.notice = format!("The token works for now but could not be saved: {e}");
            }
        }
        self.token_msg = None;
        self.gh_ok = None;
        self.spawn_token_check(t);
        self.cmd_tx.send(Cmd::CheckNow).ok();
    }

    fn appearance_section(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading("Appearance");
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label("Theme");
                for (value, label) in [("system", "Match my computer"), ("light", "Light"), ("dark", "Dark")] {
                    changed |= ui.radio_value(&mut self.settings.theme, value.to_string(), label).changed();
                }
            });
            changed |= ui
                .checkbox(&mut self.settings.amoled, "Pure black background in dark mode (AMOLED)")
                .on_hover_text("Saves battery on OLED screens. Only has an effect while dark mode is on.")
                .changed();
            if changed {
                self.save_settings();
            }
        });
    }

    fn checking_section(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading("Checking for new releases");
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label("Check every");
                changed |= ui
                    .add(egui::DragValue::new(&mut self.settings.check_minutes).range(1..=1440).suffix(" min"))
                    .on_hover_text("Drag, or double-click and type a number from 1 to 1440 minutes (24 hours)")
                    .changed();
                ui.label(RichText::new(format!("= {}", fmt_minutes(self.settings.check_minutes))).weak());
            });
            ui.horizontal(|ui| {
                ui.label("Quick pick:");
                for (label, mins) in [("1 min", 1), ("5 min", 5), ("30 min", 30), ("1 hour", 60), ("6 hours", 360), ("24 hours", 1440)] {
                    if ui.selectable_label(self.settings.check_minutes == mins, label).clicked() {
                        self.settings.check_minutes = mins;
                        changed = true;
                    }
                }
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(2.0);
            ui.strong("When to hold back");
            changed |= ui
                .checkbox(&mut self.settings.skip_metered, "Skip scheduled checks on a metered connection")
                .on_hover_text("For a phone hotspot or a limited data plan. Checks you start yourself ask first.")
                .changed();
            if self.settings.skip_metered {
                ui.indent("metered_parts", |ui| {
                    ui.label("Still update these on a metered connection (none ticked: skip the check):");
                    changed |= ui.checkbox(&mut self.settings.metered_code, "Source code").changed();
                    changed |= ui.checkbox(&mut self.settings.metered_releases, "Releases (includes the source code)").changed();
                    changed |= ui.checkbox(&mut self.settings.metered_issues, "Issues and pull requests").changed();
                });
            }
            ui.label(
                RichText::new(format!(
                    "Right now Windows reports your connection as {}.",
                    if self.metered { "metered" } else { "not metered" }
                ))
                .small()
                .weak(),
            );
            changed |= ui
                .checkbox(&mut self.settings.respect_battery_saver, "Skip scheduled checks while battery saver is on")
                .on_hover_text("Checks you start yourself ask first.")
                .changed();
            ui.label(
                RichText::new(if battery::is_saving() {
                    "Battery saver is on right now."
                } else {
                    "Battery saver is off right now."
                })
                .small()
                .weak(),
            );
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(2.0);
            ui.strong("Starting and closing");
            changed |= ui
                .checkbox(&mut self.settings.skip_startup_check, "Don't check when Git-Mirror starts")
                .on_hover_text("Opens the program without running a check. The first check happens on schedule, or when you press Check now.")
                .changed();
            if tray::AVAILABLE {
                changed |= ui
                    .checkbox(&mut self.settings.close_to_tray, "The close button hides Git-Mirror to the tray instead of quitting")
                    .changed();
            }
            changed |= ui.checkbox(&mut self.settings.notify_failures, "Notify me when a mirror fails").changed();
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(2.0);
            ui.strong("Adding mirrors");
            ui.label("Your users and organizations, separated by commas");
            changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.dst_owners).hint_text("my-org, other-user")).changed();
            let owners = self.settings.owners();
            let mine = |o: &str| if o.is_empty() { "My account".to_string() } else { o.to_string() };
            ui.horizontal(|ui| {
                ui.label("Default owner");
                egui::ComboBox::from_id_salt("default_owner").selected_text(mine(&self.settings.default_owner)).show_ui(ui, |ui| {
                    for o in std::iter::once("").chain(owners.iter().map(String::as_str)) {
                        changed |= ui.selectable_value(&mut self.settings.default_owner, o.to_string(), mine(o)).changed();
                    }
                });
            });
            changed |= ui.checkbox(&mut self.settings.new_private, "Make new repos private by default").changed();
            if changed {
                self.save_settings();
            }
        });
    }

    fn updates_section(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading("Updates");
            ui.label(format!("This is version {}.", update::CURRENT));
            let mut changed = ui
                .checkbox(&mut self.settings.update_check, "Check for a new Git-Mirror on start and while running")
                .on_hover_text("Asks GitHub for the latest release. Nothing is downloaded or installed until you press Update.")
                .changed();
            ui.horizontal(|ui| {
                ui.label("Check every");
                changed |= ui.add(egui::DragValue::new(&mut self.settings.update_hours).range(1..=720).suffix(" h")).changed();
            });
            let pre_changed = ui
                .checkbox(&mut self.settings.update_prerelease, "Include pre-releases (release candidates such as 0.7.0-rc1)")
                .on_hover_text("Earlier access to new features, but they may still have bugs.")
                .changed();
            changed |= pre_changed;
            ui.horizontal_wrapped(|ui| {
                if self.update_checking {
                    ui.spinner();
                    ui.label("Checking...");
                } else if ui.button("Check for updates").clicked() {
                    self.start_update_check(true);
                }
                if let Some(r) = self.update.clone() {
                    self.update_buttons(ui, &r);
                }
            });
            if let Some(s) = &self.update_status {
                ui.label(RichText::new(s).small().weak());
            }
            if changed {
                self.save_settings();
            }
            if pre_changed {
                self.start_update_check(true);
            }
        });
    }

    /// Things that only last until Git-Mirror is closed: none of this is saved.
    fn session_section(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading("This session");
            let mut quit_after = selfquit::status().armed;
            if ui
                .checkbox(&mut quit_after, "Quit Git-Mirror after the next check")
                .on_hover_text("Closes the program by itself once a check has finished. Off every time Git-Mirror starts.")
                .changed()
            {
                selfquit::set_armed(quit_after);
            }
            ui.label(
                RichText::new(format!(
                    "Only for this session; it is off whenever Git-Mirror starts. When a check finishes (or, if none is running, the next one does), you get {} seconds to cancel. After that Git-Mirror closes without asking.",
                    selfquit::GRACE_SECS
                ))
                .small()
                .weak(),
            );
        });
    }

    fn files_section(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading("Files and data");
            ui.label("Downloaded release files are deleted after they are uploaded, unless you tick \"Keep files\" for a mirror.");
            ui.add_space(4.0);
            let default_dir = sync::downloads_root(&self.data_dir, &Settings::default());
            ui.horizontal(|ui| {
                ui.label("Folder for kept files");
                let hint = default_dir.display().to_string();
                if ui.add(egui::TextEdit::singleline(&mut self.settings.downloads_dir).hint_text(hint).desired_width(340.0)).lost_focus() {
                    self.save_settings();
                }
                if DESKTOP_DIALOGS && ui.button("Browse...").clicked() {
                    let tx = self.note_tx.clone();
                    std::thread::spawn(move || {
                        if let Some(p) = pick_folder() {
                            tx.send(Note::Folder(p)).ok();
                        }
                    });
                }
                if ui.button("Open").clicked() {
                    let dir = sync::downloads_root(&self.data_dir, &self.settings);
                    std::fs::create_dir_all(&dir).ok();
                    platform::open_path(&dir).ok();
                }
            });
            ui.label(RichText::new("Leave it empty to use the default shown in grey. Files are sorted into one folder per mirror and release.").small().weak());
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            let portable = self.data_dir == self.exe_dir;
            ui.label(format!(
                "Git-Mirror keeps its database here ({}): {}",
                if portable { "next to the program" } else { "in your local app data" },
                self.data_dir.display()
            ));
            ui.horizontal(|ui| {
                let idle = !self.busy;
                if portable {
                    if ui.add_enabled(idle, egui::Button::new("Move data back to local app data")).clicked() {
                        self.pending_move = Some(false);
                    }
                } else if ui.add_enabled(idle, egui::Button::new("Keep data next to the program instead")).clicked() {
                    self.pending_move = Some(true);
                }
            });
            ui.label(RichText::new("Next to the program is handy for a USB stick or a portable setup. You will need to restart once after moving.").small().weak());
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            if self.cache_size.is_none() {
                self.cache_size = Some(cache::sizes(&self.data_dir, &self.store).unwrap_or_default());
            }
            let size = self.cache_size.unwrap_or_default();
            ui.strong(format!("Local copies: {}", fmt_bytes(size.all)));
            ui.label(RichText::new("Git-Mirror keeps a copy of each source repository, so a check only downloads what changed. Deleting them frees space and loses nothing: a mirror downloads its code again on its next check.").small().weak());
            ui.horizontal_wrapped(|ui| {
                let parts = [
                    (cache::Which::All, "Clear all", size.all, "Every local copy"),
                    (cache::Which::Removed, "Clear removed mirrors", size.removed, "Copies that no mirror on your list uses, and leftovers of interrupted checks"),
                    (cache::Which::Off, "Clear turned-off mirrors", size.off, "Copies that only mirrors that are off use"),
                ];
                for (which, label, bytes, tip) in parts {
                    let button = egui::Button::new(format!("{label} ({})", fmt_bytes(bytes)));
                    if ui.add_enabled(bytes > 0 && !self.cache_clearing, button).on_hover_text(tip).on_disabled_hover_text("Nothing to clear").clicked() {
                        self.cache_message = None;
                        self.confirm_clear_cache = Some(which);
                    }
                }
                if self.cache_clearing {
                    ui.spinner();
                }
            });
            if let Some(m) = &self.cache_message {
                ui.colored_label(AMBER, m);
            }
        });
    }

    fn backup_section(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading("Backup and move to another PC");
            ui.label("Save all your mirrors and settings to one file, or load them from one. Your token is not included.");
            ui.horizontal(|ui| {
                if ui.button("Export to file...").clicked() {
                    self.export_backup();
                }
                if ui.button("Import from file...").clicked() {
                    self.import_backup();
                }
            });
        });
    }

    fn troubleshooting_section(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading("Troubleshooting");
            if ui.checkbox(&mut self.settings.log_to_file, "Keep a log file for debugging").changed() {
                self.log_toggled();
            }
            ui.label(RichText::new("Off by default. Logs are saved in the logs folder. They list repo names and errors, never your token.").small().weak());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Open the logs folder").clicked() {
                    std::fs::create_dir_all(self.logs_dir()).ok();
                    platform::open_path(&self.logs_dir()).ok();
                }
                if ui.button("Open the data folder").clicked() {
                    platform::open_path(&self.data_dir).ok();
                }
            });
            ui.label(RichText::new(format!("Logs folder: {}", self.logs_dir().display())).small().weak());
        });
    }

    // ---------- backup ----------

    fn export_backup(&mut self) {
        let json = match self.store.export().and_then(|e| Ok(serde_json::to_string_pretty(&e)?)) {
            Ok(j) => j,
            Err(e) => {
                self.notice = format!("Could not prepare the backup: {e:#}");
                return;
            }
        };
        let (tx, dir) = (self.note_tx.clone(), self.data_dir.clone());
        std::thread::spawn(move || {
            let msg = match pick_save(&dir) {
                None => return,
                Some(path) => match std::fs::write(&path, json) {
                    Ok(()) => format!("Saved your mirrors and settings to {}", path.display()),
                    Err(e) => format!("Could not save the backup: {e}"),
                },
            };
            tx.send(Note::Msg(msg)).ok();
        });
    }

    fn import_backup(&mut self) {
        let (tx, dir) = (self.note_tx.clone(), self.data_dir.clone());
        std::thread::spawn(move || {
            let Some(path) = pick_open(&dir) else { return };
            let note = match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| parse_backup(&t)) {
                Err(e) => Note::Msg(format!("Could not import: {e}")),
                Ok((export, skipped)) => Note::ImportReady { export, skipped },
            };
            tx.send(note).ok();
        });
    }

    fn apply_import(&mut self, export: Export, replace: bool) {
        let result = if replace {
            self.store.replace_mirrors(&export.mirrors).map(|()| export.mirrors.len())
        } else {
            self.store.merge_mirrors(&export.mirrors)
        };
        self.settings = export.settings.imported_over(&self.settings);
        self.save_settings();
        self.apply_settings_side_effects();
        self.notice = match result {
            Ok(n) if replace => format!("Imported: your list now has {n} mirrors."),
            Ok(n) => format!("Imported: {n} new mirrors added."),
            Err(e) => format!("Import failed: {e:#}"),
        };
        self.reload();
    }

    /// Recommends removing a mirror that GitHub can't hold, once per mirror; the list keeps a button for it.
    fn recommend_removal(&mut self) {
        let free = self.resolve.is_none() && self.edit_source.is_none() && self.pending_where.is_none() && self.pending_metered.is_none() && self.pending_remove.is_none() && self.pending_import.is_none();
        if !free {
            return;
        }
        let found = self.mirrors.iter().filter(|m| m.enabled && !self.removal_advised.contains(&m.dst)).find_map(|m| {
            let why = self.status.get(&m.dst).filter(|s| bigfiles::is_too_big(s))?;
            Some(PendingRemove { dsts: vec![m.dst.clone()], label: format!("{} into {}", m.src, m.dst), reason: Some(why.clone()), forget: false })
        });
        if let Some(p) = found {
            self.removal_advised.insert(p.dsts[0].clone());
            self.pending_remove = Some(p);
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.recommend_removal();
        if let Some(p) = &mut self.pending_remove {
            let mut action = None;
            let many = p.dsts.len() > 1;
            let title = if many { format!("Remove {} mirrors?", p.dsts.len()) } else { "Remove this mirror?".to_string() };
            egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                if many {
                    for d in p.dsts.iter().take(8) {
                        ui.label(d);
                    }
                    if p.dsts.len() > 8 {
                        ui.label(RichText::new(format!("and {} more", p.dsts.len() - 8)).weak());
                    }
                    ui.add_space(4.0);
                    ui.label("They are only taken off this list. The repos and their releases stay on GitHub.");
                } else {
                    ui.label(&p.label);
                    if let Some(why) = &p.reason {
                        ui.set_max_width(440.0);
                        ui.colored_label(AMBER, why);
                        ui.add_space(4.0);
                    }
                    ui.label("It is only taken off this list. The repo and its releases stay on GitHub.");
                }
                ui.checkbox(&mut p.forget, "Also forget what was already copied (everything is checked again if you add it back)");
                ui.horizontal(|ui| {
                    if ui.button("Remove").clicked() {
                        action = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        action = Some(false);
                    }
                });
            });
            if let Some(go) = action {
                let (dsts, forget) = (p.dsts.clone(), p.forget);
                self.pending_remove = None;
                if go {
                    match self.store.remove_mirrors(&dsts, forget) {
                        Ok(n) => {
                            if n > 1 {
                                self.notice = format!("Removed {n} mirrors.");
                            }
                        }
                        Err(e) => self.notice = format!("{e:#}"),
                    }
                    for d in &dsts {
                        self.status.remove(d);
                        self.selected.remove(d);
                    }
                    if self.selected.is_empty() {
                        self.select_mode = false;
                    }
                    self.reload();
                }
            }
        }

        if let Some(which) = self.confirm_clear_cache {
            let (title, text) = match which {
                cache::Which::All => ("Clear all local copies?", "Every mirror downloads its code again on its next check, which uses some data and time."),
                cache::Which::Removed => ("Clear what removed mirrors left?", "These copies are not used any more."),
                cache::Which::Off => ("Clear turned-off mirrors?", "If you turn one on again, it downloads its code again."),
            };
            egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(text);
                ui.label("Nothing is deleted on GitHub, and files you chose to keep stay.");
                ui.horizontal(|ui| {
                    if ui.button("Clear").clicked() {
                        self.confirm_clear_cache = None;
                        self.cache_clearing = true;
                        let (dir, store, tx, ctx) = (self.data_dir.clone(), self.store.clone(), self.note_tx.clone(), ui.ctx().clone());
                        std::thread::spawn(move || {
                            let text = cache::clear(&dir, &store, which).map_or_else(|e| format!("{e:#}"), |done| done.message());
                            tx.send(Note::CacheCleared(text)).ok();
                            ctx.request_repaint();
                        });
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_clear_cache = None;
                    }
                });
            });
        }

        if let Some((export, skipped)) = &self.pending_import {
            let mut choice: Option<Option<bool>> = None;
            egui::Window::new("Import backup").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(format!("{} mirrors found, plus settings (theme: {}, check every {} min).", export.mirrors.len(), export.settings.theme, export.settings.check_minutes));
                if *skipped > 0 {
                    ui.colored_label(AMBER, format!("{skipped} entries were skipped because they were not valid."));
                }
                ui.label("Merge keeps what you have and adds the new ones. Replace swaps your whole list for the backup.");
                ui.horizontal(|ui| {
                    if ui.button("Merge").clicked() {
                        choice = Some(Some(false));
                    }
                    if ui.button("Replace everything").clicked() {
                        choice = Some(Some(true));
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(None);
                    }
                });
            });
            if let Some(c) = choice {
                if let Some((export, _)) = self.pending_import.take() {
                    if let Some(replace) = c {
                        self.apply_import(export, replace);
                    }
                }
            }
        }

        if let Some(to_portable) = self.pending_move {
            let (from, to) = if to_portable {
                (self.data_dir.clone(), self.exe_dir.clone())
            } else {
                (self.data_dir.clone(), local_data_dir())
            };
            let mut go = None;
            egui::Window::new("Move your data?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(format!("From: {}", from.display()));
                ui.label(format!("To:   {}", to.display()));
                ui.label("Your mirrors, settings and sync history are copied. Anything already stored at the destination is replaced. Git copies are rebuilt on the next sync, and kept files stay where they are.");
                ui.horizontal(|ui| {
                    if ui.button("Move").clicked() {
                        go = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        go = Some(false);
                    }
                });
            });
            if let Some(yes) = go {
                self.pending_move = None;
                if yes {
                    let (store, tx) = (self.store.clone(), self.note_tx.clone());
                    let dest = to.clone();
                    std::thread::spawn(move || {
                        let r = move_data(&store, &from, &to, !to_portable).map(|()| format!("Your data is now in {}", dest.display()));
                        tx.send(Note::Moved(r.map_err(|e| format!("{e:#}")))).ok();
                    });
                }
            }
        }

        if self.pending_where.is_some() {
            // None: cancelled. Some(None): this device. Some(Some(id)): a connected one.
            let mut choice: Option<Option<Option<String>>> = None;
            egui::Window::new("Where should this check run?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_max_width(340.0);
                ui.label("The device you pick does the downloading and uploading. Mirrors and Console show it live on both.");
                ui.add_space(6.0);
                let wide = egui::vec2(ui.available_width(), 32.0);
                let here = egui::Button::new(format!("This device ({})", lan::device_name())).min_size(wide);
                if ui.add_enabled(self.token_set(), here).on_disabled_hover_text("This device is not connected to GitHub").clicked() {
                    choice = Some(Some(None));
                }
                for s in &self.linked {
                    if ui.add(egui::Button::new(&s.name).min_size(wide)).clicked() {
                        choice = Some(Some(Some(s.id.clone())));
                    }
                }
                ui.add_space(4.0);
                if ui.button("Cancel").clicked() {
                    choice = Some(None);
                }
            });
            if let Some(picked) = choice {
                match (self.pending_where.take(), picked) {
                    (Some(cmd), Some(None)) => self.check_here(cmd),
                    (Some(cmd), Some(Some(id))) => self.check_there(id, cmd),
                    _ => {}
                }
            }
        }

        if self.pending_metered.is_some() {
            let mut choice = None;
            let mut limited = false;
            let chosen = matches!(self.pending_metered, Some(Cmd::CheckParts(..) | Cmd::Replace(_)));
            let allowed = self.settings.metered_scope();
            let can_limit = !self.pending_for_battery && !chosen && allowed.any();
            let for_battery = self.pending_for_battery;
            let title = if for_battery { "Battery saver is on" } else { "Metered connection" };
            egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                if for_battery {
                    ui.label("Battery saver is on, and you asked Git-Mirror to hold back while it is.");
                    ui.label("A check uses the network and the processor for a while. Check anyway?");
                } else {
                    ui.label("Your connection is metered (it may have a data limit or cost).");
                    ui.label("A check can download and upload a lot of data. Check anyway?");
                }
                ui.horizontal(|ui| {
                    if can_limit && ui.button("Only the allowed parts").clicked() {
                        choice = Some(true);
                        limited = true;
                    }
                    if ui.button("Check anyway").clicked() {
                        choice = Some(true);
                    }
                    if ui.button("Not now").clicked() {
                        choice = Some(false);
                    }
                });
            });
            if let Some(yes) = choice {
                if let Some(cmd) = self.pending_metered.take() {
                    if yes {
                        let cmd = match cmd {
                            Cmd::CheckOne(d) if limited => Cmd::CheckParts(Some(d), allowed),
                            _ if limited => Cmd::CheckParts(None, allowed),
                            other => other,
                        };
                        self.cmd_tx.send(cmd).ok();
                    }
                }
            }
        }

        let running = self.current_anywhere().filter(|_| self.busy_anywhere());
        if let Some((dst, src, error)) = &mut self.edit_source {
            let mut save = None;
            egui::Window::new("Change the source").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(format!("Where should {dst} be copied from?"));
                ui.add(egui::TextEdit::singleline(src).desired_width(360.0));
                if !error.is_empty() {
                    ui.colored_label(AMBER, error.as_str());
                }
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        save = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        save = Some(false);
                    }
                });
            });
            if save == Some(true) {
                if running.as_deref() == Some(dst.as_str()) {
                    *error = "This mirror is being checked right now. Try again when it has finished.".into();
                } else {
                    match self.store.set_source(dst, src) {
                        Ok(()) => {
                            self.status.remove(dst.as_str());
                            self.edit_source = None;
                            self.reload();
                        }
                        Err(e) => *error = format!("{e:#}"),
                    }
                }
            } else if save == Some(false) {
                self.edit_source = None;
            }
        }

        self.resolve_dialog(ctx);

        if self.confirm_reset {
            egui::Window::new("Reset statistics?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label("This clears the saved totals. Your mirrors and what was already copied are not touched. The stats folder files stay as they are.");
                ui.horizontal(|ui| {
                    if ui.button("Reset").clicked() {
                        self.store.reset_stats().ok();
                        self.confirm_reset = false;
                        self.refresh_stats();
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_reset = false;
                    }
                });
            });
        }

        if let Some(msg) = self.restart_needed.clone() {
            egui::Window::new("Restart needed").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(msg);
                ui.label("Close Git-Mirror and open it again to use the new location.");
                if ui.button("Close Git-Mirror").clicked() {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        }

        if self.confirm_quit {
            egui::Window::new("A transfer is in progress").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label("Quit now? A half-finished upload is detected and redone next time.");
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
    }
}

/// One block of the Devices tab.
fn lan_card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        content(ui);
    });
    ui.add_space(8.0);
}

fn version_text(version: Option<&str>) -> String {
    version.map_or("older version".into(), |v| format!("version {v}"))
}

/// Black squares on white, with the margin scanners need, in either theme.
fn draw_qr(ui: &mut egui::Ui, rows: &[String]) {
    let dot = 4.0;
    let side = (rows.len() as f32 + 8.0) * dot;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, egui::Color32::WHITE);
    for (y, row) in rows.iter().enumerate() {
        for (x, _) in row.bytes().enumerate().filter(|(_, b)| *b == b'1') {
            let at = rect.min + egui::vec2((x as f32 + 4.0) * dot, (y as f32 + 4.0) * dot);
            p.rect_filled(egui::Rect::from_min_size(at, egui::vec2(dot, dot)), 0.0, egui::Color32::BLACK);
        }
    }
}

/// What to check. `issues` says whether there are issues and pull requests to copy.
fn check_menu(ui: &mut egui::Ui, issues: bool) -> Option<Scope> {
    let mut picked = None;
    let choices = [
        ("Everything", Scope::ALL, true),
        ("Source and releases", Scope { code: true, releases: true, issues: false }, true),
        ("Source only", SOURCE_ONLY, true),
        ("Releases only", RELEASES_ONLY, true),
        ("Issues and PRs only", Scope { code: false, releases: false, issues: true }, issues),
    ];
    for (label, scope, enabled) in choices {
        if ui.add_enabled(enabled, egui::Button::new(label)).on_disabled_hover_text("Turn on Issues & PRs first").clicked() {
            picked = Some(scope);
            ui.close();
        }
    }
    picked
}

fn check_change(dst: &str, scope: Scope) -> Change {
    if scope == Scope::ALL {
        Change::CheckOne(dst.to_string())
    } else {
        Change::CheckPart(dst.to_string(), scope)
    }
}

/// One split button: "Check now" and, joined to it, the arrow that asks what to check. For right-to-left rows.
fn split_check(ui: &mut egui::Ui, ready: bool, issues: bool, ask: &mut Option<Cmd>) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 1.0;
        let arrow = action_icon(ui, Icon::Down, "Choose what to check", ready);
        egui::Popup::menu(&arrow).show(|ui| {
            if let Some(scope) = check_menu(ui, issues) {
                *ask = Some(if scope == Scope::ALL { Cmd::CheckNow } else { Cmd::CheckParts(None, scope) });
            }
        });
        if ui
            .add_enabled(ready, egui::Button::new("Check now").min_size(egui::vec2(0.0, ICON_SIZE)))
            .on_disabled_hover_text("Needs a token and at least one mirror")
            .clicked()
        {
            *ask = Some(Cmd::CheckNow);
        }
    });
}

const ICON_SIZE: f32 = 26.0;

#[derive(Clone, Copy)]
enum Icon {
    Check,
    Edit,
    Remove,
    Down,
}

/// A square button with its icon drawn by hand: every icon has the same size on every system, whatever
/// fonts it has.
fn action_icon(ui: &mut egui::Ui, icon: Icon, tip: &str, enabled: bool) -> egui::Response {
    let width = if matches!(icon, Icon::Down) { 20.0 } else { ICON_SIZE };
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, ICON_SIZE), sense);
    if ui.is_rect_visible(rect) {
        let look = if enabled { ui.style().interact(&resp) } else { &ui.visuals().widgets.noninteractive };
        let ink = if enabled { look.fg_stroke.color } else { ui.visuals().weak_text_color().gamma_multiply(0.6) };
        let p = ui.painter();
        p.rect_filled(rect, egui::CornerRadius::same(4), look.weak_bg_fill);
        let c = rect.center();
        let at = |x: f32, y: f32| c + egui::vec2(x, y);
        let stroke = egui::Stroke::new(1.6_f32, ink);
        let line = |points: Vec<egui::Pos2>| {
            p.add(egui::Shape::line(points, stroke));
        };
        match icon {
            Icon::Check => {
                // Two arcs with an arrow head each
                for turn in [0.0, std::f32::consts::PI] {
                    let arc: Vec<egui::Pos2> = (0..=10).map(|i| turn + 0.35 + i as f32 * 0.23).map(|a| at(6.0 * a.cos(), 6.0 * a.sin())).collect();
                    let end = turn + 0.35 + 2.3;
                    let tip = at(6.0 * end.cos(), 6.0 * end.sin());
                    let ahead = egui::vec2(-end.sin(), end.cos());
                    let side = egui::vec2(end.cos(), end.sin());
                    line(arc);
                    line(vec![tip - ahead * 3.0 + side * 2.5, tip, tip - ahead * 3.0 - side * 2.5]);
                }
            }
            Icon::Edit => {
                line(vec![at(-6.0, 6.0), at(-5.0, 2.0), at(3.0, -6.0), at(6.0, -3.0), at(-2.0, 5.0), at(-6.0, 6.0)]);
                line(vec![at(1.0, -4.0), at(4.0, -1.0)]);
            }
            Icon::Remove => {
                line(vec![at(-6.0, -4.0), at(6.0, -4.0)]);
                line(vec![at(-2.0, -4.0), at(-2.0, -6.0), at(2.0, -6.0), at(2.0, -4.0)]);
                line(vec![at(-4.5, -4.0), at(-3.5, 6.0), at(3.5, 6.0), at(4.5, -4.0)]);
            }
            Icon::Down => line(vec![at(-4.0, -2.0), at(0.0, 2.0), at(4.0, -2.0)]),
        }
    }
    resp.on_hover_text(tip).on_disabled_hover_text(tip)
}

/// Automatic update checks. They run off the window, which may not be drawn while hidden in the tray, and a
/// system notification announces each new version once.
fn watch_updates(store: Store, tx: Sender<Note>, ctx: egui::Context) {
    let hours = store.clone();
    update::watch(move || hours.load_settings().update_hours, move || {
        let settings = store.load_settings();
        if !settings.update_check {
            return update::Looked::Off;
        }
        let result = update::check(settings.update_prerelease).map_err(|e| format!("{e:#}"));
        if let Ok(Some(r)) = &result {
            if store.get("update_notified").as_deref() != Some(r.version.as_str()) {
                crate::notify::show(format!("Git-Mirror {} is available", r.version), "Open Git-Mirror to update.".into());
                store.set("update_notified", &r.version).ok();
            }
        }
        let looked = if result.is_ok() { update::Looked::Done } else { update::Looked::Failed };
        tx.send(Note::Update { result, manual: false }).ok();
        ctx.request_repaint();
        looked
    });
}

/// Wakes the window when "quit after the next check" runs out, so it can close itself. A window hidden in the tray
/// may not get to draw at all; if the program is still there ten seconds later, it ends here instead of staying
/// behind with nobody able to see it.
fn watch_self_quit(ctx: egui::Context) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        if selfquit::status().due {
            ctx.request_repaint();
            std::thread::sleep(Duration::from_secs(10));
            std::process::exit(0);
        }
    });
}

/// A green tick (ok) or a red cross, drawn by hand so it never depends on a font.
fn paint_status(ui: &mut egui::Ui, ok: bool) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
    let c = rect.center();
    let stroke = egui::Stroke::new(2.6_f32, if ok { GREEN } else { Color32::LIGHT_RED });
    let p = ui.painter();
    let v = egui::vec2;
    if ok {
        p.line_segment([c + v(-6.0, 0.5), c + v(-2.0, 5.0)], stroke);
        p.line_segment([c + v(-2.0, 5.0), c + v(6.5, -5.5)], stroke);
    } else {
        p.line_segment([c + v(-5.0, -5.0), c + v(5.0, 5.0)], stroke);
        p.line_segment([c + v(-5.0, 5.0), c + v(5.0, -5.0)], stroke);
    }
    resp.on_hover_text(if ok { "Connected" } else { "GitHub did not accept the token" });
}

/// A small icon-only button with a tooltip.
/// A copy icon (two overlapping pages) drawn directly, so it looks the same on every system and does not
/// depend on the emoji font. Turns into a green tick for a moment after a copy.
fn copy_icon_button(ui: &mut egui::Ui, copied: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if resp.hovered() {
            painter.rect_filled(rect, egui::CornerRadius::same(4), ui.visuals().widgets.hovered.weak_bg_fill);
        }
        let ink = if copied {
            GREEN
        } else if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        let stroke = egui::Stroke::new(1.5_f32, ink);
        let o = rect.min;
        if copied {
            let pts = [egui::pos2(o.x + 6.0, o.y + 12.5), egui::pos2(o.x + 10.5, o.y + 17.0), egui::pos2(o.x + 18.0, o.y + 7.5)];
            painter.line_segment([pts[0], pts[1]], egui::Stroke::new(2.2_f32, ink));
            painter.line_segment([pts[1], pts[2]], egui::Stroke::new(2.2_f32, ink));
        } else {
            let radius = egui::CornerRadius::same(2);
            let back = egui::Rect::from_min_size(o + egui::vec2(8.0, 4.0), egui::vec2(10.0, 12.0));
            let front = egui::Rect::from_min_size(o + egui::vec2(5.0, 8.0), egui::vec2(10.0, 12.0));
            painter.rect_stroke(back, radius, stroke, egui::StrokeKind::Inside);
            // The front page is filled so it hides the part of the back page behind it
            painter.rect(front, radius, ui.visuals().panel_fill, stroke, egui::StrokeKind::Inside);
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn icon_btn(ui: &mut egui::Ui, glyph: &str, tip: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, egui::Button::new(RichText::new(glyph).size(16.0)).min_size(egui::vec2(30.0, 26.0)))
        .on_hover_text(tip)
        .on_disabled_hover_text(tip)
        .clicked()
}

fn fmt_minutes(m: u32) -> String {
    match (m / 60, m % 60) {
        (0, mm) => format!("{mm} min"),
        (h, 0) => format!("{h} h"),
        (h, mm) => format!("{h} h {mm} min"),
    }
}

pub fn local_data_dir() -> PathBuf {
    dirs::data_local_dir().map(|d| d.join("Git-Mirror")).unwrap_or_else(|| PathBuf::from("."))
}

/// Copies the database (and log) to the new folder. When moving out of the program folder the
/// old database is renamed, so it is not picked up again.
fn move_data(store: &Store, from: &Path, to: &Path, retire_source: bool) -> Result<()> {
    use std::fs;
    store.checkpoint()?;
    fs::create_dir_all(to)?;
    for ext in ["-wal", "-shm"] {
        fs::remove_file(to.join(format!("git-mirror.db{ext}"))).ok(); // stale leftovers would corrupt the copy
    }
    fs::copy(from.join("git-mirror.db"), to.join("git-mirror.db")).context("copying the database")?;
    let old_log = from.join("logs").join("git-mirror.log");
    if old_log.exists() {
        fs::create_dir_all(to.join("logs")).ok();
        fs::copy(old_log, to.join("logs").join("git-mirror.log")).ok();
    }
    if retire_source {
        fs::rename(from.join("git-mirror.db"), from.join("git-mirror.db.moved")).context("retiring the old database")?;
        for ext in ["-wal", "-shm"] {
            fs::remove_file(from.join(format!("git-mirror.db{ext}"))).ok();
        }
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn pick_folder() -> Option<PathBuf> {
    rfd::FileDialog::new().pick_folder()
}
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn pick_folder() -> Option<PathBuf> {
    None
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn pick_save(_dir: &Path) -> Option<PathBuf> {
    rfd::FileDialog::new().set_file_name("git-mirror-backup.json").add_filter("git-mirror backup", &["json"]).save_file()
}
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn pick_open(_dir: &Path) -> Option<PathBuf> {
    rfd::FileDialog::new().add_filter("git-mirror backup", &["json"]).pick_file()
}
// No native dialog on other systems: use a fixed file in the data folder.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn pick_save(dir: &Path) -> Option<PathBuf> {
    Some(dir.join("git-mirror-backup.json"))
}
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn pick_open(dir: &Path) -> Option<PathBuf> {
    Some(dir.join("git-mirror-backup.json"))
}

impl eframe::App for App {
    /// Called every few seconds and when the window closes.
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        #[cfg(windows)]
        crate::window::save(&self.store, self.hwnd);
    }

    fn auto_save_interval(&self) -> Duration {
        Duration::from_secs(5)
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();
        self.linked = live::linked();
        if ctx.input(|i| i.focused) {
            live::watching(); // connected devices keep up with each other closely only while somebody looks
        }

        if selfquit::status().due {
            // The countdown ran out with no answer: close, without asking anything
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if self.restart_for_update {
            // The new version is already starting; it takes over as soon as this copy has closed
            self.restart_for_update = false;
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if self.applied_theme.as_deref() != Some(self.settings.theme.as_str()) {
            ctx.set_theme(match self.settings.theme.as_str() {
                "dark" => egui::ThemePreference::Dark,
                "light" => egui::ThemePreference::Light,
                _ => egui::ThemePreference::System,
            });
            self.applied_theme = Some(self.settings.theme.clone());
        }

        if self.applied_amoled != Some(self.settings.amoled) {
            let amoled = self.settings.amoled;
            ctx.style_mut_of(egui::Theme::Dark, |style| {
                style.visuals = egui::Visuals::dark(); // start from the normal dark look
                if amoled {
                    let v = &mut style.visuals;
                    v.panel_fill = Color32::BLACK;
                    v.window_fill = Color32::from_gray(8);
                    v.extreme_bg_color = Color32::BLACK;
                    v.faint_bg_color = Color32::from_gray(14);
                    v.widgets.noninteractive.bg_fill = Color32::BLACK;
                    v.widgets.noninteractive.weak_bg_fill = Color32::BLACK;
                }
            });
            self.applied_amoled = Some(amoled);
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.settings.close_to_tray && tray::AVAILABLE {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                tray::hide_window(ctx);
            } else if self.busy {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.confirm_quit = true;
            }
        }

        self.narrow = ctx.content_rect().width() < NARROW_BELOW;
        self.top_bar(ctx);
        if self.narrow {
            self.bottom_nav(ctx);
        }
        self.progress_bar(ctx);
        self.self_quit_banner(ctx);
        if self.tab != Tab::Devices && std::mem::take(&mut self.devices_shown) {
            lan::scan(false);
        }
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Mirrors => self.mirrors_tab(ui),
            Tab::Log => self.log_tab(ui),
            Tab::Stats => self.stats_tab(ui),
            Tab::Devices => self.devices_tab(ui),
            Tab::Settings => self.settings_tab(ui),
        });
        self.dialogs(ctx);
        self.asking_dialog(ctx);

        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }
}

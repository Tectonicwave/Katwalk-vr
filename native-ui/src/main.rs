mod community_art;
mod kat_community;
mod library_art;
mod notification_state;
mod profile_chart;

use katwalk_backend::{
    activity, backend, battery, calibration, fitness_journal, haptics, output_status, runtime,
    session, steam, store, vr_config,
};
mod ui_calibration;
#[path = "ui/pages/ui_community.rs"]
mod ui_community;
#[path = "ui/pages/ui_community_games.rs"]
mod ui_community_games;
mod ui_dashboard;
mod ui_device;
#[path = "ui/pages/ui_identity.rs"]
mod ui_identity;
#[path = "ui/pages/ui_journal.rs"]
mod ui_journal;
#[path = "ui/pages/ui_library.rs"]
mod ui_library;
mod ui_profile;
mod ui_settings;
#[path = "ui/pages/ui_shell.rs"]
mod ui_shell;
#[path = "ui/pages/ui_status.rs"]
mod ui_status;
#[path = "ui/pages/ui_vr.rs"]
mod ui_vr;
mod ui_widgets;
mod updates;

use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use runtime::{LiveState, start};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, RwLock};
use std::time::SystemTime;
use store::Store;
use ui_calibration::CalibrationUi;
use ui_widgets::*;

/// Spacing scale. Everything in the UI snaps to these.
const SP_XS: f32 = 4.0;
const SP_S: f32 = 8.0;
const SP_M: f32 = 12.0;
const SP_L: f32 = 16.0;
const SP_XL: f32 = 24.0;

/// Raw foot sensor counts that map to the edge of a foot pad. Tune to your hardware.
const FOOT_RANGE: f32 = 6000.0;
/// Speed history samples (one every 100 ms = 15 s).
const HISTORY_LEN: usize = 150;
const TUNING_PACE: usize = 0;
const TUNING_DIRECTION: usize = 1;
const TUNING_RESPONSE: usize = 2;
const TUNING_CRUISE: usize = 3;
#[cfg(test)]
const TUNING_VIBRATION: usize = 4;
/// Settings tab names (Q / E cycle through them).
const TUNING_TABS: [&str; 5] = [
    "Pace",
    "Direction",
    "Sensor response",
    "Cruise",
    "Vibration",
];
/// Library tile size.
const TILE_W: f32 = 204.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Live,
    Settings,
    Games,
    Device,
    Profile,
    Community,
    Vr,
}

struct Setting {
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    unit: &'static str,
    min: f32,
    max: f32,
    step: f64,
    precision: usize,
}

const SETTINGS: &[Setting] = &[
    Setting {
        key: "speed_multiplier",
        label: "Speed multiplier",
        hint: "Scales every movement speed. 1.00× keeps the normal pace.",
        unit: "×",
        min: 0.2,
        max: 3.0,
        step: 0.05,
        precision: 2,
    },
    Setting {
        key: "speed_scale",
        label: "Calibrated pace scale",
        hint: "Converts foot-slip magnitude to game pace. Auto calibration fits this value.",
        unit: "×",
        min: 0.05,
        max: 20.0,
        step: 0.05,
        precision: 2,
    },
    Setting {
        key: "speed_headroom",
        label: "High-speed headroom",
        hint: "Keeps slow steps linear while reserving analog range for faster running. 1× uses the original linear mapping.",
        unit: "×",
        min: 1.0,
        max: 1.4,
        step: 0.05,
        precision: 2,
    },
    Setting {
        key: "turn_slowdown",
        label: "Tight-turn slowdown",
        hint: "Reduce pace during sustained sharp body rotation. Zero leaves pace unchanged; gaze does not steer.",
        unit: "",
        min: 0.0,
        max: 0.5,
        step: 0.05,
        precision: 2,
    },
    Setting {
        key: "accel_up",
        label: "Acceleration",
        hint: "How quickly movement builds when your pace increases.",
        unit: "",
        min: 0.05,
        max: 0.6,
        step: 0.05,
        precision: 2,
    },
    Setting {
        key: "accel_down",
        label: "Deceleration",
        hint: "How quickly movement slows when your feet stop.",
        unit: "",
        min: 0.05,
        max: 0.9,
        step: 0.05,
        precision: 2,
    },
    Setting {
        key: "output_refresh_hz",
        label: "Target output refresh rate",
        hint: "Software refresh between real sensor reports. Higher rates do not create new measurements.",
        unit: "Hz",
        min: store::MIN_OUTPUT_REFRESH_HZ as f32,
        max: store::MAX_OUTPUT_REFRESH_HZ as f32,
        step: 50.0,
        precision: 0,
    },
    Setting {
        key: "deadzone",
        label: "Foot movement threshold",
        hint: "Ignore smaller sensor readings to reduce drift and jitter.",
        unit: "counts",
        min: 0.0,
        max: 300.0,
        step: 5.0,
        precision: 0,
    },
    Setting {
        key: "accuracy",
        label: "Responsiveness",
        hint: "Higher reacts faster; lower smooths out noisy foot readings.",
        unit: "",
        min: 0.0,
        max: 1.0,
        step: 0.02,
        precision: 2,
    },
    Setting {
        key: "sprint_threshold",
        label: "Sprint threshold",
        hint: "Sprint activation threshold in movement-output units, not measured km/h.",
        unit: "units",
        min: 1.0,
        max: 8.0,
        step: 0.1,
        precision: 1,
    },
    Setting {
        key: "forward_sens",
        label: "Forward sensitivity",
        hint: "Forward gain. 1.00× preserves the measured speed.",
        unit: "×",
        min: 0.2,
        max: 2.0,
        step: 0.05,
        precision: 2,
    },
    Setting {
        key: "lateral_sens",
        label: "Lateral sensitivity",
        hint: "Sideways gain. Lower it to make strafing less strong.",
        unit: "×",
        min: 0.2,
        max: 2.0,
        step: 0.05,
        precision: 2,
    },
    Setting {
        key: "back_sens",
        label: "Backward sensitivity",
        hint: "Backward gain. Lower it to make back-stepping less strong.",
        unit: "×",
        min: 0.2,
        max: 2.0,
        step: 0.05,
        precision: 2,
    },
    Setting {
        key: "constant_speed",
        label: "Constant pace",
        hint: "Pace used while stepping when the speed model is Constant pace.",
        unit: "km/h",
        min: 1.0,
        max: 8.0,
        step: 0.25,
        precision: 2,
    },
    Setting {
        key: "cruise_speed",
        label: "Cruise pace",
        hint: "Pace held after cruise engages. A backward step releases it.",
        unit: "km/h",
        min: 1.0,
        max: 8.0,
        step: 0.25,
        precision: 2,
    },
    Setting {
        key: "cruise_engage_s",
        label: "Cruise delay",
        hint: "How long you must keep walking forward before cruise starts.",
        unit: "s",
        min: 0.25,
        max: 5.0,
        step: 0.25,
        precision: 2,
    },
];

/// A game the user added by hand (not from Steam). Settings are keyed by `id`
/// ("custom:<slug>") in the same per-game override table as Steam games.
#[derive(Clone)]
struct CustomGame {
    id: String,
    name: String,
    exe: String,
}

/// Steam + custom games in one list for the UI.
#[derive(Clone)]
struct LibraryEntry {
    appid: String,
    name: String,
    custom: bool,
}

fn custom_games_path() -> PathBuf {
    Store::path().with_file_name("custom_games.tsv")
}

fn load_custom_games() -> Vec<CustomGame> {
    let Ok(text) = std::fs::read_to_string(custom_games_path()) else {
        return Vec::new();
    };

    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let id = parts.next()?.trim();
            let name = parts.next()?.trim();
            let exe = parts.next()?.trim();

            if id.is_empty() || name.is_empty() {
                return None;
            }

            Some(CustomGame {
                id: id.to_owned(),
                name: name.to_owned(),
                exe: exe.to_owned(),
            })
        })
        .collect()
}

fn save_custom_games(games: &[CustomGame]) {
    let path = custom_games_path();

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let text: String = games
        .iter()
        .map(|g| format!("{}\t{}\t{}\n", g.id, g.name, g.exe))
        .collect();
    let _ = std::fs::write(path, text);
}

fn slugify(name: &str) -> String {
    let mut out = String::new();

    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }

    let out = out.trim_matches('-').to_owned();

    if out.is_empty() {
        "game".to_owned()
    } else {
        out
    }
}

fn clean_field(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ").trim().to_owned()
}

fn file_name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Pretty name from an executable path: "/x/half_life_alyx.exe" -> "Half Life Alyx".
fn name_from_exe(path: &str) -> String {
    let file = file_name_of(path);
    let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);

    stem.replace(['_', '-', '.'], " ")
        .split_whitespace()
        .map(|w| {
            let mut c = w.chars();

            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn custom_process_score(process_exe: Option<&Path>, args: &[PathBuf], target: &Path) -> u32 {
    backend::custom_executable_score(process_exe, args, target)
}

/// Match a custom game only against the process executable or argv[0], never
/// arbitrary command-line arguments such as documents containing the name.
fn find_running_custom(custom: &[CustomGame]) -> Option<backend::ActiveCustom> {
    let targets: Vec<(&CustomGame, PathBuf)> = custom
        .iter()
        .filter(|c| !c.exe.is_empty())
        .map(|c| (c, PathBuf::from(&c.exe)))
        .collect();
    if targets.is_empty() {
        return None;
    }
    let mut scores: HashMap<String, (u32, usize)> = HashMap::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str() else { continue };
        if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let process_exe = std::fs::read_link(entry.path().join("exe")).ok();
        let args = std::fs::read(entry.path().join("cmdline"))
            .map(|raw| {
                raw.split(|byte| *byte == 0)
                    .filter(|part| !part.is_empty())
                    .map(|part| PathBuf::from(String::from_utf8_lossy(part).into_owned()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for (index, (_, target)) in targets.iter().enumerate() {
            let score = custom_process_score(process_exe.as_deref(), &args, target);
            if score == 0 {
                continue;
            }
            let entry = scores
                .entry(targets[index].0.id.clone())
                .or_insert((0, index));
            if score > entry.0 {
                *entry = (score, index);
            }
        }
    }
    let highest = scores.values().map(|(score, _)| *score).max()?;
    let mut leaders = scores
        .iter()
        .filter(|(_, (score, _))| *score == highest)
        .map(|(_, (_, index))| *index);
    let index = leaders.next()?;
    if leaders.next().is_some() {
        return None;
    }
    let game = targets[index].0;
    Some(backend::ActiveCustom {
        id: game.id.clone(),
        name: game.name.clone(),
        executable: PathBuf::from(&game.exe),
    })
}

/// Opens the system file dialog (zenity or kdialog) without blocking the UI.
fn spawn_file_picker() -> Receiver<Option<String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let attempts: [(&str, &[&str]); 2] = [
            (
                "zenity",
                &["--file-selection", "--title=Choose the game executable"],
            ),
            ("kdialog", &["--getopenfilename", ".", "*"]),
        ];
        let mut picked = None;

        for (cmd, args) in attempts {
            if let Ok(out) = std::process::Command::new(cmd).args(args).output() {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();

                    if !s.is_empty() {
                        picked = Some(s);
                    }

                    break;
                } else if out.status.code() == Some(1) {
                    break; // dialog opened, user cancelled
                }
            }
        }

        let _ = tx.send(picked);
    });

    rx
}

struct KatwalkApp {
    state: Arc<RwLock<LiveState>>,
    store: Arc<RwLock<Store>>,
    recenter: Arc<AtomicBool>,
    recenter_pending: Option<(u32, f64)>,
    last_recenter_seen: u32,
    stop: Arc<AtomicBool>,
    restart: Arc<AtomicBool>,
    page: Page,
    games: Vec<steam::Game>,
    settings_game: Option<String>,
    filter: String,
    new_profile: String,
    notice: String,
    notice_until: f64,
    config_stamp: Option<SystemTime>,
    tuning_tab: usize,
    settings_mode: usize,
    manage_profiles: bool,
    library_list: bool,
    identity: ui_identity::Identity,
    tracker: Option<egui::TextureHandle>,
    panorama: Option<egui::TextureHandle>,
    artwork: library_art::LibraryArt,
    speed_history: VecDeque<f32>,
    last_sample: f64,
    last_activity_sample: f64,
    // custom games
    custom_games: Vec<CustomGame>,
    custom_running: Option<String>,
    active_custom_game: Arc<RwLock<Option<backend::ActiveCustom>>>,
    last_proc_scan: f64,
    last_steam_scan: f64,
    add_open: bool,
    add_name: String,
    add_exe: String,
    picker: Option<Receiver<Option<String>>>,
    activity: fitness_journal::ActivityView,
    fitness_journal: Arc<fitness_journal::FitnessJournal>,
    profile_draft: activity::Profile,
    selected_day: Option<String>,
    profile_mode: usize,
    profile_error: Option<String>,
    profile_ui: ui_profile::ProfileUi,
    vr_ui: ui_vr::VrUi,
    profile_chart: profile_chart::ProfileChart,
    calibration: CalibrationUi,
    updates: updates::Updates,
}

struct AppDependencies {
    store: Arc<RwLock<Store>>,
    games: Vec<steam::Game>,
    state: Arc<RwLock<LiveState>>,
    active_custom_game: Arc<RwLock<Option<backend::ActiveCustom>>>,
    recenter: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    restart: Arc<AtomicBool>,
    calibration: Arc<Mutex<calibration::Capture>>,
    fitness_journal: Arc<fitness_journal::FitnessJournal>,
}

impl KatwalkApp {
    fn new(ctx: &egui::Context, dependencies: AppDependencies) -> Self {
        let AppDependencies {
            store,
            games,
            state,
            active_custom_game,
            recenter,
            stop,
            restart,
            calibration,
            fitness_journal,
        } = dependencies;
        let activity = fitness_journal.view();
        set_theme(ctx);
        let profile_draft = activity.profile.clone();

        Self {
            state,
            store,
            recenter,
            recenter_pending: None,
            last_recenter_seen: 0,
            stop,
            restart,
            page: Page::Live,
            games,
            settings_game: None,
            filter: String::new(),
            new_profile: String::new(),
            notice: String::new(),
            notice_until: 0.0,
            config_stamp: std::fs::metadata(Store::path())
                .and_then(|m| m.modified())
                .ok(),
            speed_history: VecDeque::with_capacity(HISTORY_LEN + 1),
            last_sample: 0.0,
            last_activity_sample: 0.0,
            tuning_tab: TUNING_PACE,
            settings_mode: 1,
            manage_profiles: false,
            library_list: false,
            identity: ui_identity::Identity::load(),
            tracker: None,
            panorama: None,
            artwork: Default::default(),
            custom_games: load_custom_games(),
            custom_running: None,
            active_custom_game,
            last_proc_scan: -10.0,
            last_steam_scan: -10.0,
            add_open: false,
            add_name: String::new(),
            add_exe: String::new(),
            picker: None,
            activity,
            fitness_journal,
            profile_draft,
            selected_day: None,
            profile_mode: 0,
            profile_error: None,
            profile_ui: ui_profile::ProfileUi::default(),
            vr_ui: ui_vr::VrUi::default(),
            profile_chart: profile_chart::ProfileChart::default(),
            calibration: CalibrationUi::new(calibration),
            updates: updates::Updates::default(),
        }
    }

    fn live(&self) -> LiveState {
        self.state.read().map(|s| s.clone()).unwrap_or_default()
    }

    fn with_store<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        let guard = self.store.read().expect("settings lock");

        f(&guard)
    }

    fn save_store_change(
        store: &mut Store,
        change: impl FnOnce(&mut Store),
    ) -> std::io::Result<()> {
        let mut transaction = Store::transaction()?;
        let mut next = transaction.load()?;
        change(&mut next);
        transaction.save(&next)?;
        *store = next;
        Ok(())
    }

    fn mutate_store(&self, change: impl FnOnce(&mut Store)) {
        if let Ok(mut store) = self.store.write()
            && let Err(error) = Self::save_store_change(&mut store, change)
        {
            eprintln!("Unable to save settings: {error}; settings unchanged");
        }
    }

    fn reload_external_settings(&mut self) {
        let stamp = std::fs::metadata(Store::path())
            .and_then(|m| m.modified())
            .ok();

        if stamp.is_some()
            && stamp != self.config_stamp
            && let Ok(mut current) = self.store.write()
        {
            match Store::load_checked() {
                Ok(next) => *current = next,
                Err(error) => {
                    eprintln!("Unable to reload settings: {error}; keeping current settings")
                }
            }
        }
        self.config_stamp = stamp;
    }

    fn request_recenter(&mut self, live: &LiveState, now: f64) {
        if !live.connected || self.calibration.active() || self.recenter_pending.is_some() {
            return;
        }

        self.recenter_pending = Some((live.recenter_seq, now));
        self.recenter.store(true, Ordering::Release);
    }

    fn check_recenter(&mut self, live: &LiveState, now: f64) {
        if live.recenter_seq != self.last_recenter_seen {
            self.last_recenter_seen = live.recenter_seq;
            self.recenter_pending = None;
            self.notify(
                if live.cal_hmd_offset.is_some() {
                    "Direction recentered"
                } else {
                    "Body recentered · headset not tracked"
                },
                now,
            );
        } else if let Some((_, started)) = self.recenter_pending
            && (!live.connected || now - started > 2.0)
        {
            self.recenter.store(false, Ordering::Release);
            self.recenter_pending = None;
            self.notify("Recenter unavailable · no fresh direction sample", now);
        }
    }

    fn notify(&mut self, message: impl Into<String>, now: f64) {
        self.notice = message.into();
        self.notice_until = now + 3.0;
    }

    fn library(&self) -> Vec<LibraryEntry> {
        let mut out: Vec<LibraryEntry> = self
            .games
            .iter()
            .map(|g| LibraryEntry {
                appid: g.appid.clone(),
                name: g.name.clone(),
                custom: false,
            })
            .collect();
        out.extend(self.custom_games.iter().map(|c| LibraryEntry {
            appid: c.id.clone(),
            name: c.name.clone(),
            custom: true,
        }));

        out
    }

    fn game_name(&self, appid: &str) -> String {
        if let Some(c) = self.custom_games.iter().find(|c| c.id == appid) {
            return c.name.clone();
        }

        self.games
            .iter()
            .find(|game| game.appid == appid)
            .map(|game| game.name.clone())
            .unwrap_or_else(|| format!("Steam game {appid}"))
    }

    fn is_custom(&self, appid: &str) -> bool {
        self.custom_games.iter().any(|c| c.id == appid)
    }

    /// appid of the game that's running, Steam first, then custom.
    fn running_id(&self, live: &LiveState) -> Option<String> {
        live.game_appid
            .clone()
            .or_else(|| self.custom_running.clone())
    }

    fn running_name(&self, live: &LiveState) -> Option<String> {
        live.game_name
            .clone()
            .or_else(|| self.custom_running.as_deref().map(|id| self.game_name(id)))
    }

    fn add_custom_game(&mut self, now: f64) {
        let name = clean_field(&self.add_name);
        let exe = clean_field(&self.add_exe);

        if name.is_empty() || exe.is_empty() {
            return;
        }

        let base = format!("custom:{}", slugify(&name));
        let mut id = base.clone();
        let mut n = 2;

        while self.custom_games.iter().any(|c| c.id == id) {
            id = format!("{base}-{n}");
            n += 1;
        }

        self.custom_games.push(CustomGame {
            id,
            name: name.clone(),
            exe,
        });
        save_custom_games(&self.custom_games);
        self.add_name.clear();
        self.add_exe.clear();
        self.add_open = false;
        self.last_proc_scan = -10.0;
        self.notify(format!("Added {name}"), now);
    }

    fn remove_custom_game(&mut self, id: &str, now: f64) {
        self.custom_games.retain(|c| c.id != id);
        save_custom_games(&self.custom_games);
        self.mutate_store(|s| {
            s.game_overrides.remove(id);
        });

        if self.settings_game.as_deref() == Some(id) {
            self.settings_game = None;
        }

        self.notify("Game removed from library", now);
    }

    fn sample_speed_history(&mut self, live: &LiveState, now: f64) {
        if now - self.last_sample >= 0.1 {
            self.last_sample = now;
            self.speed_history.push_back(if live.connected {
                live.stick[0].hypot(live.stick[1]) * 100.0
            } else {
                0.0
            });

            while self.speed_history.len() > HISTORY_LEN {
                self.speed_history.pop_front();
            }
        }
    }

    fn poll_steam_games(&mut self, now: f64) {
        if now - self.last_steam_scan < 10.0 {
            return;
        }
        self.last_steam_scan = now;
        let fresh = steam::scan();
        let changed = fresh.len() != self.games.len()
            || fresh.iter().zip(&self.games).any(|(new, old)| {
                new.appid != old.appid
                    || new.name != old.name
                    || new.install_dir != old.install_dir
                    || new.library != old.library
                    || new.revision != old.revision
            });
        if changed {
            self.games = fresh;
        }
    }

    fn poll_custom_game(&mut self, now: f64) {
        // Scan for non-Steam games every two seconds.
        if now - self.last_proc_scan > 2.0 {
            self.last_proc_scan = now;
            let running = find_running_custom(&self.custom_games);
            self.custom_running = running.as_ref().map(|game| game.id.clone());

            if let Ok(mut active) = self.active_custom_game.write() {
                *active = running;
            }
        }
    }

    fn refresh_activity(&mut self, now: f64) {
        // UI refresh only; the receiver and journal worker own fitness accounting.
        if now - self.last_activity_sample >= 0.1 {
            self.last_activity_sample = now;
            self.fitness_journal.refresh(&mut self.activity);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context, live: &LiveState, now: f64) {
        // Keep recenter and settings-tab shortcuts without numeric navigation.
        if self.add_open
            || self.updates.open
            || ctx.memory(|m| m.top_modal_layer().is_some())
            || egui::Popup::is_any_open(ctx)
        {
            return;
        }
        if !self.calibration.active() && !ctx.egui_wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.page = Page::Live;
            }
            if ctx.input(|i| i.key_pressed(egui::Key::R)) {
                self.request_recenter(live, now);
            }
            if self.page == Page::Settings && self.settings_mode == 1 {
                let n = TUNING_TABS.len();

                if ctx.input(|i| i.key_pressed(egui::Key::Q)) {
                    self.tuning_tab = (self.tuning_tab + n - 1) % n;
                }
                if ctx.input(|i| i.key_pressed(egui::Key::E)) {
                    self.tuning_tab = (self.tuning_tab + 1) % n;
                }
            }
        }
    }

    fn poll_file_picker(&mut self) {
        let picked = self.picker.as_ref().map(|rx| rx.try_recv());

        match picked {
            Some(Ok(result)) => {
                self.picker = None;

                if let Some(path) = result {
                    if self.add_name.trim().is_empty() {
                        self.add_name = name_from_exe(&path);
                    }

                    self.add_exe = path;
                }
            }
            Some(Err(TryRecvError::Disconnected)) => self.picker = None,
            _ => {}
        }
    }
}

impl eframe::App for KatwalkApp {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();

        if self.stop.load(Ordering::Acquire) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        self.reload_external_settings();
        self.calibration.tick(&self.store);

        if self.calibration.active() {
            self.page = Page::Settings;
        }

        let live = self.live();

        let now = ctx.input(|i| i.time);
        self.check_recenter(&live, now);

        self.sample_speed_history(&live, now);

        self.poll_file_picker();

        self.poll_steam_games(now);
        self.poll_custom_game(now);
        self.refresh_activity(now);
        self.handle_shortcuts(&ctx, &live, now);

        self.updates.poll(&ctx);
        self.profile_ui.update(self.page);
        self.render_shell(root, &live, now);
        let can_install = !self.stop.load(Ordering::Acquire)
            && !self.calibration.active()
            && !live.moving
            && !live.sprinting
            && self.running_id(&live).is_none();
        self.updates.dialog(&ctx, can_install);
        if self.updates.take_restart_request() {
            self.restart.store(true, Ordering::Release);
            self.stop.store(true, Ordering::Release);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if self.page == Page::Games {
            self.add_game_dialog(&ctx, now);
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(if live.connected {
            8
        } else {
            33
        }));
    }
}

impl Drop for KatwalkApp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn main() -> eframe::Result {
    let args: Vec<_> = std::env::args_os().collect();

    if args.get(1).is_some_and(|v| v == "--replay") {
        std::process::exit(runtime::replay::cli(std::env::args_os().skip(2)));
    }

    if args.get(1).is_some_and(|v| v == "--simulate") {
        std::process::exit(runtime::replay::simulate_cli(std::env::args_os().skip(2)));
    }

    if args.get(1).is_some_and(|v| v == "--replay-calibration") {
        if args.len() != 3 {
            eprintln!("Usage: katwalk-ui --replay-calibration <capture.json>");
            std::process::exit(2);
        }
        match calibration::replay_file(std::path::Path::new(&args[2])) {
            Ok(fit) => {
                println!("{fit:#?}");

                return Ok(());
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }

    let lock_path = Store::path().with_file_name("ui.lock");

    if let Some(parent) = lock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .expect("open single-instance guard");

    // SAFETY: flock operates on the lock file descriptor owned by this scope.
    if unsafe {
        libc::flock(
            std::os::fd::AsRawFd::as_raw_fd(&lock),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    } != 0
    {
        eprintln!("katwalk-ui is already running");

        return Ok(());
    }

    let store = Arc::new(RwLock::new(Store::load()));
    let games = Arc::new(RwLock::new(steam::scan()));
    let active_custom_game = Arc::new(RwLock::new(None));
    let calibration = Arc::new(Mutex::new(calibration::Capture::default()));
    let fitness_journal = Arc::new(session::api::FitnessJournal::new(activity::Activity::load(
        Store::path().with_file_name("activity"),
    )));
    fitness_journal.recover();
    let (state, recenter, stop, reader_thread) = start(
        store.clone(),
        games.clone(),
        active_custom_game.clone(),
        calibration.clone(),
        fitness_journal.sink(),
    );
    let stop_on_signal = stop.clone();
    ctrlc::set_handler(move || {
        stop_on_signal.store(true, Ordering::Release);
    })
    .expect("install shutdown handler");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("KAT Walk for Linux")
            .with_icon(ui_shell::window_icon())
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    let restart = Arc::new(AtomicBool::new(false));
    let app_restart = restart.clone();
    let app_stop = stop.clone();
    let app_fitness = fitness_journal.clone();
    let result = eframe::run_native(
        "katwalk-linux",
        options,
        Box::new(move |cc| {
            Ok(Box::new(KatwalkApp::new(
                &cc.egui_ctx,
                AppDependencies {
                    store,
                    games: games.read().unwrap_or_else(|p| p.into_inner()).clone(),
                    state,
                    active_custom_game,
                    recenter,
                    stop: app_stop,
                    restart: app_restart,
                    calibration,
                    fitness_journal: app_fitness,
                },
            )))
        }),
    );
    stop.store(true, Ordering::Release);
    let _ = reader_thread.join();
    fitness_journal.shutdown();
    if result.is_ok() && restart.load(Ordering::Acquire) {
        // The launcher restarts the verified image only after every child exits.
        drop(lock);
        std::process::exit(76);
    }

    result
}

#[cfg(test)]
#[path = "ui/page_tests.rs"]
mod page_tests;

#[cfg(test)]
mod custom_process_tests {
    use super::*;

    #[test]
    fn custom_identity_uses_executable_or_loader_arguments_only() {
        let target = Path::new("/opt/Games/FlatGame.exe");
        assert_eq!(
            custom_process_score(Some(Path::new("/opt/Games/FlatGame.exe")), &[], target),
            100
        );
        assert_eq!(
            custom_process_score(
                Some(Path::new("/usr/bin/wine64")),
                &[
                    PathBuf::from("wine64"),
                    PathBuf::from(r"Z:\opt\Games\FlatGame.exe")
                ],
                target
            ),
            45
        );
        assert_eq!(
            custom_process_score(
                Some(Path::new("/usr/bin/python3")),
                &[
                    PathBuf::from("python3"),
                    PathBuf::from("/opt/Games/FlatGame.exe")
                ],
                target
            ),
            55
        );
        assert_eq!(
            custom_process_score(
                Some(Path::new("/usr/bin/firefox")),
                &[
                    PathBuf::from("firefox"),
                    PathBuf::from("/opt/Games/FlatGame.exe")
                ],
                target
            ),
            0
        );
        assert_eq!(
            custom_process_score(None, &[PathBuf::from("/usr/bin/other")], target),
            0
        );
    }
}

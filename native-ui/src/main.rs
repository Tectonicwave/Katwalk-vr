mod activity;
mod battery;
mod calibration;
mod haptics;
mod library_art;
mod output_status;
mod runtime;
mod sensors;
mod steam;
mod store;
mod ui_calibration;
mod ui_dashboard;
mod ui_device;
mod ui_library;
mod ui_settings;
mod ui_status;
mod ui_widgets;
mod updates;

use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use runtime::{LiveState, start};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, RwLock};
use std::time::SystemTime;
use store::Store;
use ui_calibration::CalibrationUi;
use ui_widgets::*;

// ───────────────────────────── design tokens ─────────────────────────────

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
/// Desktop navigation width, including its inner margins.
const NAV_W: f32 = 172.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Live,
    Settings,
    Games,
    Device,
    Profile,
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

// ───────────────────────────── library model ─────────────────────────────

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

/// Which custom game (if any) has a process whose command line mentions its executable name.
fn find_running_custom(custom: &[CustomGame]) -> Option<String> {
    let targets: Vec<(String, String)> = custom
        .iter()
        .filter(|c| !c.exe.is_empty())
        .map(|c| (c.id.clone(), file_name_of(&c.exe).to_lowercase()))
        .filter(|(_, exe)| !exe.is_empty())
        .collect();

    if targets.is_empty() {
        return None;
    }
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let name = entry.file_name();

        let Some(pid) = name.to_str() else { continue };
        if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };

        let line = String::from_utf8_lossy(&raw)
            .replace('\0', " ")
            .to_lowercase();

        for (id, exe) in &targets {
            if line.contains(exe.as_str()) {
                return Some(id.clone());
            }
        }
    }

    None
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

// ───────────────────────────── app ─────────────────────────────

struct KatwalkApp {
    state: Arc<RwLock<LiveState>>,
    store: Arc<RwLock<Store>>,
    recenter: Arc<AtomicBool>,
    recenter_pending: Option<(u32, f64)>,
    last_recenter_seen: u32,
    stop: Arc<AtomicBool>,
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
    artwork: library_art::LibraryArt,
    speed_history: VecDeque<f32>,
    last_sample: f64,
    last_activity_sample: f64,
    // custom games
    custom_games: Vec<CustomGame>,
    custom_running: Option<String>,
    active_custom_game: Arc<RwLock<Option<String>>>,
    last_proc_scan: f64,
    add_open: bool,
    add_name: String,
    add_exe: String,
    picker: Option<Receiver<Option<String>>>,
    activity: activity::Activity,
    profile_draft: activity::Profile,
    selected_day: Option<String>,
    profile_mode: usize,
    profile_error: Option<String>,
    activity_metric: usize,
    calibration: CalibrationUi,
    updates: updates::Updates,
}

struct AppDependencies {
    store: Arc<RwLock<Store>>,
    games: Vec<steam::Game>,
    state: Arc<RwLock<LiveState>>,
    active_custom_game: Arc<RwLock<Option<String>>>,
    recenter: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    calibration: Arc<Mutex<calibration::Capture>>,
    activity: activity::Activity,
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
            calibration,
            activity,
        } = dependencies;
        set_theme(ctx);
        let profile_draft = activity.profile.clone();

        Self {
            state,
            store,
            recenter,
            recenter_pending: None,
            last_recenter_seen: 0,
            stop,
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
            artwork: Default::default(),
            custom_games: load_custom_games(),
            custom_running: None,
            active_custom_game,
            last_proc_scan: -10.0,
            add_open: false,
            add_name: String::new(),
            add_exe: String::new(),
            picker: None,
            activity,
            profile_draft,
            selected_day: None,
            profile_mode: 0,
            profile_error: None,
            activity_metric: 0,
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
        let transaction = Store::transaction()?;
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

    /// Effective value of a setting for the game that's running right now.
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

    // ───────────────────────────── chrome ─────────────────────────────

    /// Fixed desktop sidebar: one navigation entry per destination.
    fn navigation(&mut self, ui: &mut egui::Ui, _live: &LiveState) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::hover());
            let painter = ui.painter();
            let center = rect.center();
            let stroke = Stroke::new(1.6, accent());
            painter.circle_stroke(center, 12.0, stroke);
            painter.circle_stroke(center, 5.0, stroke);
            painter.line_segment(
                [
                    center + Vec2::new(0.0, -10.0),
                    center + Vec2::new(0.0, -3.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    center + Vec2::new(-3.0, -7.0),
                    center + Vec2::new(0.0, -10.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    center + Vec2::new(3.0, -7.0),
                    center + Vec2::new(0.0, -10.0),
                ],
                stroke,
            );
            ui.vertical(|ui| {
                ui.label(emphasis("KAT Walk", 16.0));
                ui.label(RichText::new("Linux").size(11.0).color(muted()));
            });
        });
        ui.add_space(18.0);

        for (page, label) in [
            (Page::Live, "Dashboard"),
            (Page::Device, "Device"),
            (Page::Games, "Games"),
            (Page::Settings, "Settings"),
            (Page::Profile, "Profile"),
        ] {
            let selected = self.page == page;
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), egui::Sense::click());
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            let painter = ui.painter();

            if selected || response.hovered() {
                painter.rect_filled(
                    rect,
                    7.0,
                    if selected {
                        mix(surface_hi(), accent(), 0.06)
                    } else {
                        surface()
                    },
                );
            }
            if selected {
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        rect.left_top() + Vec2::new(0.0, 9.0),
                        Vec2::new(1.0, 22.0),
                    ),
                    0.0,
                    accent(),
                );
            }
            if response.has_focus() {
                painter.rect_stroke(
                    rect,
                    6.0,
                    Stroke::new(1.0, accent()),
                    egui::StrokeKind::Inside,
                );
            }

            let color = if selected {
                accent()
            } else if response.hovered() {
                text_main()
            } else {
                muted()
            };
            paint_nav_icon(
                painter,
                page,
                egui::pos2(rect.left() + 18.0, rect.center().y),
                color,
            );
            painter.text(
                egui::pos2(rect.left() + 37.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                if selected {
                    semibold_font(14.0)
                } else {
                    egui::FontId::proportional(14.0)
                },
                color,
            );

            if response.clicked()
                || (response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                self.page = page;
            }
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.label(
                RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                    .size(11.0)
                    .color(muted()),
            );
            self.updates.navigation(ui);
            ui.separator();
        });
    }

    fn heading(&self, ui: &mut egui::Ui, _live: &LiveState) {
        let title = match self.page {
            Page::Live => "Dashboard",
            Page::Settings => "Movement settings",
            Page::Games => "Game library",
            Page::Device => "Device",
            Page::Profile => "My profile",
        };
        ui.label(emphasis(
            title,
            if ui_height(ui) >= 720.0 { 27.0 } else { 24.0 },
        ));
        ui.add_space(if ui_height(ui) >= 720.0 { 12.0 } else { 6.0 });
    }
}

impl KatwalkApp {
    fn render_shell(&mut self, root: &mut egui::Ui, live: &LiveState, now: f64) {
        let ctx = root.ctx().clone();
        #[cfg(test)]
        let full = root.max_rect();
        // Flat surfaces keep the desktop chrome quiet and the instruments legible.
        root.painter().rect_filled(root.max_rect(), 0.0, bg_top());
        let footer = egui::Panel::bottom("status")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(bg_deep())
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(root, |ui| self.status_bar(ui, live, now));
        let footer_rect = footer.response.rect;
        #[cfg(test)]
        if full.width() >= 899.0 {
            assert!(
                footer_rect.width() >= full.width() - 2.0,
                "footer not full width: {footer_rect:?} {full:?}"
            );
            assert!(
                footer_rect.height() <= 55.0,
                "footer wrapped or grew: {footer_rect:?}"
            );
        }

        root.painter().hline(
            footer_rect.x_range(),
            footer_rect.top(),
            Stroke::new(1.0, border()),
        );
        egui::Panel::left("navigation")
            .resizable(false)
            .exact_size(NAV_W)
            .frame(
                egui::Frame::new()
                    .fill(bg_deep())
                    .inner_margin(egui::Margin::symmetric(10, 14)),
            )
            .show(root, |ui| {
                ui.add_enabled_ui(!self.calibration.active(), |ui| self.navigation(ui, live));
                let rect = ui.max_rect();
                ui.painter().vline(
                    rect.right() + 10.0,
                    rect.y_range(),
                    Stroke::new(1.0, border()),
                );
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(20, 12)),
            )
            .show(root, |ui| {
                self.heading(ui, live);
                let _scroll = egui::ScrollArea::vertical()
                    .id_salt((
                        "page",
                        self.page as u8,
                        self.settings_mode,
                        self.tuning_tab,
                        self.profile_mode,
                    ))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());

                        match self.page {
                            Page::Live => self.dashboard_page(ui, live, &ctx),
                            Page::Device => self.device_page(ui, live),
                            Page::Profile => self.user_profile_page(ui),
                            Page::Settings => self.settings_page(ui, live, ctx.input(|i| i.time)),
                            Page::Games => self.games_page(ui, live),
                        }
                    });
                #[cfg(test)]
                if full.width() >= 899.0 {
                    assert!(
                        _scroll.content_size.x <= _scroll.inner_rect.width() + 2.0,
                        "page exceeds horizontal viewport: {:?} {:?}",
                        _scroll.content_size,
                        _scroll.inner_rect
                    );

                    if self.page == Page::Live {
                        assert!(
                            _scroll.content_size.y <= _scroll.inner_rect.height() + 2.0,
                            "dashboard below fold: {:?} {:?}",
                            _scroll.content_size,
                            _scroll.inner_rect
                        );
                    }
                }
            });

        if now < self.notice_until {
            egui::Area::new(egui::Id::unique("katwalk-notice"))
                .anchor(
                    egui::Align2::RIGHT_BOTTOM,
                    Vec2::new(-18.0, -(footer_rect.height() + 10.0)),
                )
                .order(egui::Order::Foreground)
                .show(&ctx, |ui| {
                    egui::Frame::new()
                        .fill(surface_hi())
                        .stroke(Stroke::new(1.0, border()))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(360.0);
                            ui.label(RichText::new(&self.notice).size(13.0));
                        });
                });
        }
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

    fn poll_custom_game(&mut self, now: f64) {
        // Scan for non-Steam games every two seconds.
        if now - self.last_proc_scan > 2.0 {
            self.last_proc_scan = now;
            self.custom_running = find_running_custom(&self.custom_games);

            if let Ok(mut active) = self.active_custom_game.write() {
                *active = self.custom_running.clone();
            }
        }
    }

    fn sample_activity(&mut self, live: &LiveState, now: f64) {
        // Keep activity accounting at 10 Hz independently of the live render cadence.
        if now - self.last_activity_sample >= 0.1 {
            self.last_activity_sample = now;
            self.activity
                .sample(live.connected, live.cadence_spm as f64);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context, live: &LiveState, now: f64) {
        // Keep recenter and settings-tab shortcuts without numeric navigation.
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

        self.poll_custom_game(now);
        self.sample_activity(&live, now);
        self.handle_shortcuts(&ctx, &live, now);

        self.updates.poll(&ctx);
        self.render_shell(root, &live, now);
        self.updates.dialog(&ctx);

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
        self.activity.flush();
        self.stop.store(true, Ordering::Release);
    }
}

fn main() -> eframe::Result {
    let args: Vec<_> = std::env::args_os().collect();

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
    let games = Arc::new(steam::scan());
    let active_custom_game = Arc::new(RwLock::new(None));
    let calibration = Arc::new(Mutex::new(calibration::Capture::default()));
    let (state, recenter, stop, reader_thread) = start(
        store.clone(),
        games.clone(),
        active_custom_game.clone(),
        calibration.clone(),
    );
    let stop_on_signal = stop.clone();
    ctrlc::set_handler(move || {
        stop_on_signal.store(true, Ordering::Release);
    })
    .expect("install shutdown handler");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    let app_stop = stop.clone();
    let result = eframe::run_native(
        "katwalk-linux",
        options,
        Box::new(move |cc| {
            Ok(Box::new(KatwalkApp::new(
                &cc.egui_ctx,
                AppDependencies {
                    store,
                    games: (*games).clone(),
                    state,
                    active_custom_game,
                    recenter,
                    stop: app_stop,
                    calibration,
                    activity: activity::Activity::load(Store::path().with_file_name("activity")),
                },
            )))
        }),
    );
    stop.store(true, Ordering::Release);
    let _ = reader_thread.join();

    result
}

#[cfg(test)]
mod page_tests {
    use super::*;

    #[test]
    fn render_all_pages_across_window_sizes() {
        let ctx = egui::Context::default();
        let path = std::env::temp_dir().join(format!("katwalk-page-test-{}", std::process::id()));

        assert!(!path.exists());

        let mut activity = activity::Activity::load(path.clone());
        activity.profile.name = "Test walker".into();
        activity.sessions.push(activity::Session {
            start: 1796653910,
            end: 1796654012,
            day: activity::today(),
            game: "A VR game".into(),
            seconds: 35.0,
            steps: 40.0,
            distance_km: None,
            calories_kcal: None,
        });

        let mut app = KatwalkApp::new(
            &ctx,
            AppDependencies {
                store: Arc::new(RwLock::new(Store::default())),
                games: Vec::new(),
                state: Arc::new(RwLock::new(LiveState::default())),
                active_custom_game: Arc::new(RwLock::new(None)),
                recenter: Arc::new(AtomicBool::new(false)),
                stop: Arc::new(AtomicBool::new(false)),
                calibration: Arc::new(Mutex::new(calibration::Capture::default())),
                activity,
            },
        );
        assert_recenter_acknowledgement(&mut app);

        app.custom_games = vec![
            CustomGame {
                id: "custom:example".into(),
                name: "A VR game with an unusually long name to verify clipping".into(),
                exe: "/test/game".into(),
            },
            CustomGame {
                id: "custom:second".into(),
                name: "Another game".into(),
                exe: "/test/second".into(),
            },
        ];
        let offline = LiveState::default();
        let connected = LiveState {
            connected: true,
            left_ready: true,
            right_ready: true,
            heading: 45.0,
            hmd_yaw: Some(30.0),
            battery: Some(92),
            left_battery: Some(81),
            right_battery: Some(12),
            cadence_spm: 110,
            moving: true,
            stick: [0.25, 0.6],
            game_appid: Some("custom:example".into()),
            game_name: Some(app.custom_games[0].name.clone()),
            ..LiveState::default()
        };

        #[derive(Clone, Copy, Debug)]
        enum LayoutScenario {
            Dashboard,
            Profile(usize),
            Device,
            Calibration,
            Tuning(usize),
            Games,
        }

        let scenarios = [
            (LayoutScenario::Dashboard, &connected),
            (LayoutScenario::Profile(0), &offline),
            (LayoutScenario::Profile(1), &offline),
            (LayoutScenario::Device, &connected),
            (LayoutScenario::Calibration, &offline),
            (LayoutScenario::Tuning(TUNING_PACE), &connected),
            (LayoutScenario::Tuning(TUNING_DIRECTION), &connected),
            (LayoutScenario::Tuning(TUNING_RESPONSE), &connected),
            (LayoutScenario::Tuning(TUNING_CRUISE), &connected),
            (LayoutScenario::Tuning(TUNING_VIBRATION), &connected),
            (LayoutScenario::Games, &connected),
        ];

        for width in [640.0_f32, 930.0, 1400.0] {
            for (mode, (scenario, live)) in scenarios.iter().copied().enumerate() {
                for _ in 0..4 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(width, 650.0),
                        )),
                        ..Default::default()
                    };
                    let output = ctx.run_ui(input, |root| {
                        egui::CentralPanel::default().show(root, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt((mode, width as u32))
                                .show(ui, |ui| {
                                    let available = ui.available_width();
                                    ui.set_min_width(available);

                                    match scenario {
                                        LayoutScenario::Dashboard => {
                                            app.dashboard_page(ui, live, &ctx)
                                        }
                                        LayoutScenario::Profile(profile_mode) => {
                                            app.profile_mode = profile_mode;
                                            app.user_profile_page(ui);
                                        }
                                        LayoutScenario::Device => app.device_page(ui, live),
                                        LayoutScenario::Calibration => {
                                            app.settings_mode = 0;
                                            app.settings_page(ui, live, 0.0);
                                        }
                                        LayoutScenario::Tuning(tab) => {
                                            app.settings_mode = 1;
                                            app.tuning_tab = tab;
                                            app.settings_game = Some("custom:example".into());
                                            app.settings_page(ui, live, 0.0);
                                        }
                                        LayoutScenario::Games => app.games_page(ui, live),
                                    }

                                    assert!(
                                        ui.min_rect().width() <= available + 2.0,
                                        "page {scenario:?}, available {available}, actual {}",
                                        ui.min_rect().width()
                                    );
                                });
                        });
                    });
                    output.drop_without_applying_deltas();
                }
            }
        }

        app.notice_until = 0.0;
        for (w, h) in [(900.0, 600.0), (1180.0, 780.0), (1400.0, 900.0)] {
            for live in [&offline, &connected] {
                for page in [
                    Page::Live,
                    Page::Device,
                    Page::Games,
                    Page::Settings,
                    Page::Profile,
                ] {
                    app.page = page;
                    app.settings_mode = 1;
                    app.tuning_tab = TUNING_PACE;
                    app.profile_mode = 0;
                    for _ in 0..3 {
                        let input = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                Vec2::new(w, h),
                            )),
                            ..Default::default()
                        };
                        let output = ctx.run_ui(input, |root| app.render_shell(root, live, 10.0));
                        output.drop_without_applying_deltas();
                    }
                }
            }
        }

        assert!(!path.exists());
    }

    fn assert_recenter_acknowledgement(app: &mut KatwalkApp) {
        // The UI must wait for runtime acknowledgement, not optimistically zero.
        let mut acknowledged = LiveState {
            connected: true,
            heading: -73.0,
            ..Default::default()
        };
        app.request_recenter(&acknowledged, 0.0);

        assert!(app.recenter.load(Ordering::Acquire));

        app.check_recenter(&acknowledged, 0.1);

        assert!(app.recenter_pending.is_some());
        assert_eq!(acknowledged.body_relative(), Some(-73.0));

        app.recenter.store(false, Ordering::Release);
        acknowledged.recenter_seq = 1;
        acknowledged.cal_offset = -73.0;
        app.check_recenter(&acknowledged, 0.2);

        assert!(app.recenter_pending.is_none());
        assert_eq!(acknowledged.body_relative(), Some(0.0));
        assert_eq!(app.notice, "Body recentered · headset not tracked");
    }
}

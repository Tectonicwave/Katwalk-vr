use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::secure_fs::{atomic_replace, lock_exclusive, open_lock_file};

pub const MIN_OUTPUT_REFRESH_HZ: u16 = 250;
pub const MAX_OUTPUT_REFRESH_HZ: u16 = 1000;

// Cross-process settings transaction, shared with cpp-native/config.hpp.
// A separate inode remains locked across atomic config.json replacement.
pub struct SettingsTransaction {
    _lock: fs::File,
    path: PathBuf,
    root: serde_json::Value,
}

fn read_settings(path: &Path) -> io::Result<serde_json::Value> {
    match fs::read(path) {
        Ok(data) => {
            let root: serde_json::Value = serde_json::from_slice(&data)?;

            if !root.is_object() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "settings must be an object",
                ));
            }

            Ok(root)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(serde_json::json!({})),
        Err(e) => Err(e),
    }
}

impl SettingsTransaction {
    fn acquire(path: PathBuf) -> io::Result<Self> {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("settings path has no parent"))?;
        fs::create_dir_all(parent)?;
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let lock = open_lock_file(Path::new(&lock_path), true)?;
        lock_exclusive(&lock)?;

        let root = read_settings(&path)?;
        // Refuse malformed settings before permitting any write.
        Store::from_root(&root)?;

        Ok(Self {
            _lock: lock,
            path,
            root,
        })
    }

    pub fn load(&self) -> io::Result<Store> {
        Store::from_root(&self.root)
    }

    pub fn save(&mut self, store: &Store) -> io::Result<()> {
        let mut root = self.root.clone();
        let mut profiles = serde_json::Map::new();

        for (name, params) in &store.profiles {
            // Preserve fields from newer versions that this UI does not know.
            let mut fields = self
                .root
                .get("profiles")
                .and_then(|p| p.get(name))
                .and_then(|p| p.as_object())
                .cloned()
                .or_else(|| {
                    (name == "default" && self.root.get("profiles").is_none())
                        .then(|| self.root.get("params").and_then(|p| p.as_object()).cloned())
                        .flatten()
                })
                .unwrap_or_default();
            let known = serde_json::to_value(params)?;

            for (key, value) in known
                .as_object()
                .ok_or_else(|| io::Error::other("invalid profile"))?
            {
                if !value.is_number() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "non-finite parameter",
                    ));
                }

                fields.insert(key.clone(), value.clone());
            }
            profiles.insert(name.clone(), serde_json::Value::Object(fields));
        }

        root["active"] = serde_json::to_value(&store.active)?;
        root["profiles"] = serde_json::Value::Object(profiles);
        root["game_overrides"] = serde_json::to_value(&store.game_overrides)?;
        root.as_object_mut().unwrap().remove("params");
        Store::from_root(&root)?;
        let encoded = serde_json::to_vec_pretty(&root)?;
        atomic_replace(&self.path, &encoded, 0o600, true)?;
        self.root = root;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub speed_multiplier: f32,
    pub deadzone: f32,
    pub accuracy: f32,
    pub player_height: f32,
    pub forward_sens: f32,
    pub lateral_sens: f32,
    pub back_sens: f32,
    pub walk_speed_type: f32,
    pub constant_speed: f32,
    pub cruise_enabled: f32,
    pub cruise_speed: f32,
    pub cruise_engage_s: f32,
    pub sprint_threshold: f32,
    pub speed_scale: f32,
    // Raw pace fraction reaching full stick; 1.0 preserves linear mapping.
    pub speed_headroom: f32,
    // Opt-in bilateral direction estimator and turning pace adjustment.
    pub paired_steering: f32,
    // Per-shoe directional bias measured in the prompted forward-gait calibration.
    pub left_gait_yaw: f32,
    pub right_gait_yaw: f32,
    pub left_gait_yaw_fast: f32,
    pub right_gait_yaw_fast: f32,
    pub gait_yaw_fade_start: f32,
    pub gait_yaw_fade_end: f32,
    pub turn_slowdown: f32,
    // 0: legacy, 1: calibrated gait energy, 2: measured responsive movement.
    pub pace_model: f32,
    // 0: body tracking relative to headset, 1: headset-guided local shoe movement.
    pub heading_mode: f32,
    // Software refresh cadence; real sensor observations always publish immediately.
    pub high_rate_output: f32,
    pub output_refresh_hz: f32,
    pub base_scale: f32,
    pub accel_up: f32,
    pub accel_down: f32,
    // Optional calibrated pace and sprint model. Old profiles use legacy behavior.
    pub pace_cadence_weight: f32,
    pub pace_cadence_floor: f32,
    pub pace_cadence_gate: f32,
    pub sprint_classifier_enabled: f32,
    pub sprint_reference_scale: f32,
    pub sprint_classifier_cut: f32,
    pub sprint_classifier_release: f32,
    pub sprint_classifier_delay: f32,
    pub sprint_classifier_floor: f32,
    pub sprint_speed_mid: f32,
    pub sprint_speed_scale: f32,
    pub sprint_speed_direction: f32,
    pub sprint_speed_weight: f32,
    pub sprint_cadence_mid: f32,
    pub sprint_cadence_scale: f32,
    pub sprint_cadence_direction: f32,
    pub sprint_cadence_weight: f32,
    pub sprint_contact_mid: f32,
    pub sprint_contact_scale: f32,
    pub sprint_contact_direction: f32,
    pub sprint_contact_weight: f32,
    pub sprint_stride_mid: f32,
    pub sprint_stride_scale: f32,
    pub sprint_stride_direction: f32,
    pub sprint_stride_weight: f32,
    pub cadence_gain: f32,
    pub min_cadence: f32,
    // Hardware feedback is independent of the calibrated movement model.
    pub walking_vibration: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            speed_multiplier: 1.0,
            deadzone: 60.0,
            accuracy: 0.35,
            player_height: 1.78,
            forward_sens: 1.0,
            lateral_sens: 1.0,
            back_sens: 1.0,
            walk_speed_type: 0.0,
            constant_speed: 4.0,
            cruise_enabled: 0.0,
            cruise_speed: 3.5,
            cruise_engage_s: 1.0,
            sprint_threshold: 3.8,
            speed_scale: 1.0,
            speed_headroom: 1.0,
            paired_steering: 0.0,
            left_gait_yaw: 0.0,
            right_gait_yaw: 0.0,
            left_gait_yaw_fast: 0.0,
            right_gait_yaw_fast: 0.0,
            gait_yaw_fade_start: 0.0,
            gait_yaw_fade_end: 0.0,
            turn_slowdown: 0.0,
            pace_model: 0.0,
            heading_mode: 0.0,
            high_rate_output: 0.0,
            output_refresh_hz: f32::from(MAX_OUTPUT_REFRESH_HZ),
            base_scale: 1.0 / 350.0,
            accel_up: 0.15,
            accel_down: 0.30,
            pace_cadence_weight: 0.0,
            pace_cadence_floor: 0.0,
            pace_cadence_gate: 1.0,
            sprint_classifier_enabled: 0.0,
            sprint_reference_scale: 0.0,
            sprint_classifier_cut: 0.0,
            sprint_classifier_release: 0.0,
            sprint_classifier_delay: 0.0,
            sprint_classifier_floor: 0.0,
            sprint_speed_mid: 0.0,
            sprint_speed_scale: 1.0,
            sprint_speed_direction: 1.0,
            sprint_speed_weight: 0.0,
            sprint_cadence_mid: 0.0,
            sprint_cadence_scale: 1.0,
            sprint_cadence_direction: 1.0,
            sprint_cadence_weight: 0.0,
            sprint_contact_mid: 0.0,
            sprint_contact_scale: 1.0,
            sprint_contact_direction: 1.0,
            sprint_contact_weight: 0.0,
            sprint_stride_mid: 0.0,
            sprint_stride_scale: 1.0,
            sprint_stride_direction: 1.0,
            sprint_stride_weight: 0.0,
            cadence_gain: 1.5,
            min_cadence: 1.4,
            walking_vibration: 0.0,
        }
    }
}

// Accept finite numeric configuration strings and reject invalid known values.
fn profile_number(value: &serde_json::Value) -> io::Result<f32> {
    let number = value
        .as_f64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        .filter(|n| n.is_finite() && n.abs() <= f32::MAX as f64)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid numeric parameter"))?;

    Ok(number as f32)
}

fn decode_profile(values: &serde_json::Value) -> io::Result<Params> {
    let fields = values
        .as_object()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "profile must be an object"))?;
    let known = serde_json::to_value(Params::default())?;
    let mut normalized = fields.clone();

    for (key, value) in &mut normalized {
        if known.get(key).is_some() {
            *value = serde_json::to_value(profile_number(value)?)?;
        }
    }

    let params: Params = serde_json::from_value(serde_json::Value::Object(normalized))?;
    if !params.valid_calibration_model() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid calibrated model parameters",
        ));
    }
    Ok(params)
}

impl Params {
    // Validate every fitted coefficient, even when disabled.
    pub fn valid_calibration_model(&self) -> bool {
        let range = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
        if !range(self.pace_cadence_weight, 0.0, 3.0)
            || !range(self.pace_cadence_floor, 0.0, 4.0)
            || !range(self.pace_cadence_gate, 0.25, 256.0)
            || !matches!(self.sprint_classifier_enabled, 0.0 | 1.0)
            || !range(self.sprint_reference_scale, 0.0, 20.0)
            || !range(self.sprint_classifier_cut, -2.0, 2.0)
            || !range(self.sprint_classifier_release, 0.0, 0.05)
            || !range(self.sprint_classifier_delay, 0.0, 0.1)
            || !range(self.sprint_classifier_floor, 0.0, 10000.0)
        {
            return false;
        }
        let features = [
            (
                self.sprint_speed_mid,
                self.sprint_speed_scale,
                self.sprint_speed_direction,
                self.sprint_speed_weight,
            ),
            (
                self.sprint_cadence_mid,
                self.sprint_cadence_scale,
                self.sprint_cadence_direction,
                self.sprint_cadence_weight,
            ),
            (
                self.sprint_contact_mid,
                self.sprint_contact_scale,
                self.sprint_contact_direction,
                self.sprint_contact_weight,
            ),
            (
                self.sprint_stride_mid,
                self.sprint_stride_scale,
                self.sprint_stride_direction,
                self.sprint_stride_weight,
            ),
        ];
        features.iter().all(|&(mid, scale, direction, weight)| {
            range(mid, 0.0, 1000000.0)
                && range(scale, 0.000001, 1000000.0)
                && matches!(direction, -1.0 | 1.0)
                && range(weight, 0.0, 2.0)
        }) && (self.sprint_classifier_enabled == 0.0
            || (self.sprint_speed_weight > 0.0
                && (self.sprint_reference_scale > 0.0 || self.pace_cadence_weight == 0.0)))
    }

    /// Compare only the parameters that feed the locomotion model.
    /// Output cadence, vibration and profile metadata stay live without resetting gait state.
    pub fn movement_equivalent(&self, other: &Self) -> bool {
        let Self {
            speed_multiplier,
            deadzone,
            accuracy,
            player_height: _,
            forward_sens,
            lateral_sens,
            back_sens,
            walk_speed_type,
            constant_speed,
            cruise_enabled,
            cruise_speed,
            cruise_engage_s,
            sprint_threshold,
            speed_scale,
            speed_headroom,
            paired_steering,
            left_gait_yaw,
            right_gait_yaw,
            left_gait_yaw_fast,
            right_gait_yaw_fast,
            gait_yaw_fade_start,
            gait_yaw_fade_end,
            turn_slowdown,
            pace_model,
            heading_mode: _,
            high_rate_output: _,
            output_refresh_hz: _,
            base_scale,
            accel_up,
            accel_down,
            pace_cadence_weight,
            pace_cadence_floor,
            pace_cadence_gate,
            sprint_classifier_enabled,
            sprint_reference_scale,
            sprint_classifier_cut,
            sprint_classifier_release,
            sprint_classifier_delay,
            sprint_classifier_floor,
            sprint_speed_mid,
            sprint_speed_scale,
            sprint_speed_direction,
            sprint_speed_weight,
            sprint_cadence_mid,
            sprint_cadence_scale,
            sprint_cadence_direction,
            sprint_cadence_weight,
            sprint_contact_mid,
            sprint_contact_scale,
            sprint_contact_direction,
            sprint_contact_weight,
            sprint_stride_mid,
            sprint_stride_scale,
            sprint_stride_direction,
            sprint_stride_weight,
            cadence_gain: _,
            min_cadence: _,
            walking_vibration: _,
        } = self;
        *speed_multiplier == other.speed_multiplier
            && *deadzone == other.deadzone
            && *accuracy == other.accuracy
            && *forward_sens == other.forward_sens
            && *lateral_sens == other.lateral_sens
            && *back_sens == other.back_sens
            && *walk_speed_type == other.walk_speed_type
            && *constant_speed == other.constant_speed
            && *cruise_enabled == other.cruise_enabled
            && *cruise_speed == other.cruise_speed
            && *cruise_engage_s == other.cruise_engage_s
            && *sprint_threshold == other.sprint_threshold
            && *speed_scale == other.speed_scale
            && *speed_headroom == other.speed_headroom
            && *paired_steering == other.paired_steering
            && *left_gait_yaw == other.left_gait_yaw
            && *right_gait_yaw == other.right_gait_yaw
            && *left_gait_yaw_fast == other.left_gait_yaw_fast
            && *right_gait_yaw_fast == other.right_gait_yaw_fast
            && *gait_yaw_fade_start == other.gait_yaw_fade_start
            && *gait_yaw_fade_end == other.gait_yaw_fade_end
            && *turn_slowdown == other.turn_slowdown
            && *pace_model == other.pace_model
            && *base_scale == other.base_scale
            && *accel_up == other.accel_up
            && *accel_down == other.accel_down
            && *pace_cadence_weight == other.pace_cadence_weight
            && *pace_cadence_floor == other.pace_cadence_floor
            && *pace_cadence_gate == other.pace_cadence_gate
            && *sprint_classifier_enabled == other.sprint_classifier_enabled
            && *sprint_reference_scale == other.sprint_reference_scale
            && *sprint_classifier_cut == other.sprint_classifier_cut
            && *sprint_classifier_release == other.sprint_classifier_release
            && *sprint_classifier_delay == other.sprint_classifier_delay
            && *sprint_classifier_floor == other.sprint_classifier_floor
            && *sprint_speed_mid == other.sprint_speed_mid
            && *sprint_speed_scale == other.sprint_speed_scale
            && *sprint_speed_direction == other.sprint_speed_direction
            && *sprint_speed_weight == other.sprint_speed_weight
            && *sprint_cadence_mid == other.sprint_cadence_mid
            && *sprint_cadence_scale == other.sprint_cadence_scale
            && *sprint_cadence_direction == other.sprint_cadence_direction
            && *sprint_cadence_weight == other.sprint_cadence_weight
            && *sprint_contact_mid == other.sprint_contact_mid
            && *sprint_contact_scale == other.sprint_contact_scale
            && *sprint_contact_direction == other.sprint_contact_direction
            && *sprint_contact_weight == other.sprint_contact_weight
            && *sprint_stride_mid == other.sprint_stride_mid
            && *sprint_stride_scale == other.sprint_stride_scale
            && *sprint_stride_direction == other.sprint_stride_direction
            && *sprint_stride_weight == other.sprint_stride_weight
    }

    pub fn refresh_hz(&self) -> Option<u16> {
        // Explicitly enabled, bounded software refresh only. This is not a
        // request to change the USB endpoint or physical sampling rate.
        (self.high_rate_output.is_finite()
            && self.high_rate_output >= 0.5
            && self.output_refresh_hz.is_finite()
            && (f32::from(MIN_OUTPUT_REFRESH_HZ)..=f32::from(MAX_OUTPUT_REFRESH_HZ))
                .contains(&self.output_refresh_hz))
        .then(|| self.output_refresh_hz.round() as u16)
    }

    pub fn get(&self, key: &str) -> f32 {
        match key {
            "speed_multiplier" => self.speed_multiplier,
            "deadzone" => self.deadzone,
            "accuracy" => self.accuracy,
            "player_height" => self.player_height,
            "forward_sens" => self.forward_sens,
            "lateral_sens" => self.lateral_sens,
            "back_sens" => self.back_sens,
            "walk_speed_type" => self.walk_speed_type,
            "constant_speed" => self.constant_speed,
            "cruise_enabled" => self.cruise_enabled,
            "cruise_speed" => self.cruise_speed,
            "cruise_engage_s" => self.cruise_engage_s,
            "sprint_threshold" => self.sprint_threshold,
            "speed_scale" => self.speed_scale,
            "speed_headroom" => self.speed_headroom,
            "paired_steering" => self.paired_steering,
            "left_gait_yaw" => self.left_gait_yaw,
            "right_gait_yaw" => self.right_gait_yaw,
            "left_gait_yaw_fast" => self.left_gait_yaw_fast,
            "right_gait_yaw_fast" => self.right_gait_yaw_fast,
            "gait_yaw_fade_start" => self.gait_yaw_fade_start,
            "gait_yaw_fade_end" => self.gait_yaw_fade_end,
            "turn_slowdown" => self.turn_slowdown,
            "pace_model" => self.pace_model,
            "heading_mode" => self.heading_mode,
            "high_rate_output" => self.high_rate_output,
            "output_refresh_hz" => self.output_refresh_hz,
            "base_scale" => self.base_scale,
            "accel_up" => self.accel_up,
            "accel_down" => self.accel_down,
            "pace_cadence_weight" => self.pace_cadence_weight,
            "pace_cadence_floor" => self.pace_cadence_floor,
            "pace_cadence_gate" => self.pace_cadence_gate,
            "sprint_classifier_enabled" => self.sprint_classifier_enabled,
            "sprint_reference_scale" => self.sprint_reference_scale,
            "sprint_classifier_cut" => self.sprint_classifier_cut,
            "sprint_classifier_release" => self.sprint_classifier_release,
            "sprint_classifier_delay" => self.sprint_classifier_delay,
            "sprint_classifier_floor" => self.sprint_classifier_floor,
            "sprint_speed_mid" => self.sprint_speed_mid,
            "sprint_speed_scale" => self.sprint_speed_scale,
            "sprint_speed_direction" => self.sprint_speed_direction,
            "sprint_speed_weight" => self.sprint_speed_weight,
            "sprint_cadence_mid" => self.sprint_cadence_mid,
            "sprint_cadence_scale" => self.sprint_cadence_scale,
            "sprint_cadence_direction" => self.sprint_cadence_direction,
            "sprint_cadence_weight" => self.sprint_cadence_weight,
            "sprint_contact_mid" => self.sprint_contact_mid,
            "sprint_contact_scale" => self.sprint_contact_scale,
            "sprint_contact_direction" => self.sprint_contact_direction,
            "sprint_contact_weight" => self.sprint_contact_weight,
            "sprint_stride_mid" => self.sprint_stride_mid,
            "sprint_stride_scale" => self.sprint_stride_scale,
            "sprint_stride_direction" => self.sprint_stride_direction,
            "sprint_stride_weight" => self.sprint_stride_weight,
            "cadence_gain" => self.cadence_gain,
            "min_cadence" => self.min_cadence,
            "walking_vibration" => self.walking_vibration,
            _ => 0.0,
        }
    }

    pub fn set(&mut self, key: &str, value: f32) {
        match key {
            "speed_multiplier" => self.speed_multiplier = value,
            "deadzone" => self.deadzone = value,
            "accuracy" => self.accuracy = value,
            "player_height" => self.player_height = value,
            "forward_sens" => self.forward_sens = value,
            "lateral_sens" => self.lateral_sens = value,
            "back_sens" => self.back_sens = value,
            "walk_speed_type" => self.walk_speed_type = value,
            "constant_speed" => self.constant_speed = value,
            "cruise_enabled" => self.cruise_enabled = value,
            "cruise_speed" => self.cruise_speed = value,
            "cruise_engage_s" => self.cruise_engage_s = value,
            "sprint_threshold" => self.sprint_threshold = value,
            "speed_scale" => self.speed_scale = value,
            "speed_headroom" => self.speed_headroom = value,
            "paired_steering" => self.paired_steering = value,
            "left_gait_yaw" => self.left_gait_yaw = value,
            "right_gait_yaw" => self.right_gait_yaw = value,
            "left_gait_yaw_fast" => self.left_gait_yaw_fast = value,
            "right_gait_yaw_fast" => self.right_gait_yaw_fast = value,
            "gait_yaw_fade_start" => self.gait_yaw_fade_start = value,
            "gait_yaw_fade_end" => self.gait_yaw_fade_end = value,
            "turn_slowdown" => self.turn_slowdown = value,
            "pace_model" => self.pace_model = value,
            "heading_mode" => self.heading_mode = value,
            "high_rate_output" => self.high_rate_output = value,
            "output_refresh_hz" => self.output_refresh_hz = value,
            "base_scale" => self.base_scale = value,
            "accel_up" => self.accel_up = value,
            "accel_down" => self.accel_down = value,
            "pace_cadence_weight" => self.pace_cadence_weight = value,
            "pace_cadence_floor" => self.pace_cadence_floor = value,
            "pace_cadence_gate" => self.pace_cadence_gate = value,
            "sprint_classifier_enabled" => self.sprint_classifier_enabled = value,
            "sprint_reference_scale" => self.sprint_reference_scale = value,
            "sprint_classifier_cut" => self.sprint_classifier_cut = value,
            "sprint_classifier_release" => self.sprint_classifier_release = value,
            "sprint_classifier_delay" => self.sprint_classifier_delay = value,
            "sprint_classifier_floor" => self.sprint_classifier_floor = value,
            "sprint_speed_mid" => self.sprint_speed_mid = value,
            "sprint_speed_scale" => self.sprint_speed_scale = value,
            "sprint_speed_direction" => self.sprint_speed_direction = value,
            "sprint_speed_weight" => self.sprint_speed_weight = value,
            "sprint_cadence_mid" => self.sprint_cadence_mid = value,
            "sprint_cadence_scale" => self.sprint_cadence_scale = value,
            "sprint_cadence_direction" => self.sprint_cadence_direction = value,
            "sprint_cadence_weight" => self.sprint_cadence_weight = value,
            "sprint_contact_mid" => self.sprint_contact_mid = value,
            "sprint_contact_scale" => self.sprint_contact_scale = value,
            "sprint_contact_direction" => self.sprint_contact_direction = value,
            "sprint_contact_weight" => self.sprint_contact_weight = value,
            "sprint_stride_mid" => self.sprint_stride_mid = value,
            "sprint_stride_scale" => self.sprint_stride_scale = value,
            "sprint_stride_direction" => self.sprint_stride_direction = value,
            "sprint_stride_weight" => self.sprint_stride_weight = value,
            "cadence_gain" => self.cadence_gain = value,
            "min_cadence" => self.min_cadence = value,
            "walking_vibration" => self.walking_vibration = value,
            _ => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Store {
    pub active: String,
    pub profiles: BTreeMap<String, Params>,
    pub game_overrides: BTreeMap<String, BTreeMap<String, f32>>,
}

impl Default for Store {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert("default".to_owned(), Params::default());

        Self {
            active: "default".into(),
            profiles,
            game_overrides: BTreeMap::new(),
        }
    }
}

impl Store {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("/tmp"));

        base.join("katwalk/config.json")
    }

    pub fn load() -> Self {
        match Self::load_checked() {
            Ok(store) => store,
            Err(error) => {
                eprintln!("Unable to load settings: {error}; file left unchanged");

                Self::default()
            }
        }
    }

    pub fn load_checked() -> io::Result<Self> {
        Self::from_root(&read_settings(&Self::path())?)
    }

    pub fn transaction() -> io::Result<SettingsTransaction> {
        SettingsTransaction::acquire(Self::path())
    }

    fn from_root(root: &serde_json::Value) -> io::Result<Self> {
        let invalid = |field: &str| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid settings {field}"),
            )
        };
        let mut store = Self::default();

        if let Some(active) = root.get("active") {
            store.active = active.as_str().ok_or_else(|| invalid("active"))?.to_owned();
        }
        if let Some(profiles) = root.get("profiles") {
            let profiles = profiles.as_object().ok_or_else(|| invalid("profiles"))?;
            store.profiles.clear();

            for (name, values) in profiles {
                let params = decode_profile(values)?;
                store.profiles.insert(name.clone(), params);
            }
        } else if let Some(values) = root.get("params") {
            let params = decode_profile(values)?;
            store.profiles.insert("default".into(), params);
        }
        if store.profiles.is_empty() {
            store.profiles.insert("default".into(), Params::default());
        }
        if !store.profiles.contains_key(&store.active) {
            store.active = store
                .profiles
                .keys()
                .next()
                .cloned()
                .unwrap_or_else(|| "default".into());
        }
        if let Some(overrides) = root.get("game_overrides") {
            let overrides = overrides
                .as_object()
                .ok_or_else(|| invalid("game_overrides"))?;

            for (appid, values) in overrides {
                let mut map = BTreeMap::new();

                for (key, value) in values.as_object().ok_or_else(|| invalid("game override"))? {
                    let value = profile_number(value)?;
                    map.insert(key.clone(), value);
                }

                store.game_overrides.insert(appid.clone(), map);
            }
        }
        for params in store.profiles.values() {
            if serde_json::to_value(params)?
                .as_object()
                .is_none_or(|p| p.values().any(|v| !v.is_number()))
            {
                return Err(invalid("non-finite profile value"));
            }
        }

        for (appid, overrides) in &store.game_overrides {
            if !store.effective(Some(appid)).valid_calibration_model() {
                return Err(invalid("calibrated game override"));
            }
            let mut single = Params::default();
            for (key, value) in overrides {
                single.set(key, *value);
            }
            single.sprint_classifier_enabled = 0.0;
            if !single.valid_calibration_model()
                || overrides
                    .get("sprint_classifier_enabled")
                    .is_some_and(|v| !matches!(*v, 0.0 | 1.0))
            {
                return Err(invalid("calibrated game override value"));
            }
        }
        Ok(store)
    }

    pub fn defaults(&self) -> Params {
        self.profiles.get(&self.active).cloned().unwrap_or_default()
    }

    pub fn effective(&self, appid: Option<&str>) -> Params {
        let mut params = self.defaults();

        if let Some(overrides) = appid.and_then(|id| self.game_overrides.get(id)) {
            for (key, value) in overrides {
                params.set(key, *value);
            }
        }

        params
    }

    // These controls change the learned classifier's input distribution or
    // its intended movement mode. Manual adjustments retain the fitted pace
    // mapping, but return sprint to the manual threshold on actual output.
    fn invalidates_sprint_classifier(key: &str) -> bool {
        matches!(
            key,
            "speed_multiplier"
                | "deadzone"
                | "accuracy"
                | "forward_sens"
                | "lateral_sens"
                | "back_sens"
                | "walk_speed_type"
                | "constant_speed"
                | "cruise_enabled"
                | "cruise_speed"
                | "cruise_engage_s"
                | "sprint_threshold"
                | "speed_scale"
                | "paired_steering"
                | "left_gait_yaw"
                | "right_gait_yaw"
                | "left_gait_yaw_fast"
                | "right_gait_yaw_fast"
                | "gait_yaw_fade_start"
                | "gait_yaw_fade_end"
                | "turn_slowdown"
                | "pace_model"
                | "base_scale"
                | "accel_up"
                | "accel_down"
        )
    }

    fn has_learned_sprint(p: &Params) -> bool {
        p.sprint_classifier_enabled != 0.0 || p.sprint_reference_scale != 0.0
    }

    fn invalidate_sprint_classifier(&mut self, appid: Option<&str>) {
        self.write_value(appid, "sprint_classifier_enabled", 0.0);
        self.write_value(appid, "sprint_reference_scale", 0.0);
    }

    fn write_value(&mut self, appid: Option<&str>, key: &str, value: f32) {
        if let Some(id) = appid {
            self.game_overrides
                .entry(id.to_owned())
                .or_default()
                .insert(key.to_owned(), value);
        } else {
            self.profiles
                .entry(self.active.clone())
                .or_default()
                .set(key, value);
        }
    }

    /// Manual control setter. Calibration uses its separate atomic writeback.
    pub fn set_value(&mut self, appid: Option<&str>, key: &str, value: f32) {
        let before = self.effective(appid);
        if !Self::invalidates_sprint_classifier(key) || before.get(key) == value {
            self.write_value(appid, key, value);
            return;
        }
        if appid.is_some() {
            self.write_value(appid, key, value);
            if Self::has_learned_sprint(&before) {
                self.invalidate_sprint_classifier(appid);
            }
            return;
        }

        // A default edit may change the feature stream of a game-specific
        // learned classifier if that game inherits this key. Do not invalidate
        // independent calibrated games whose effective inputs remain unchanged.
        let invalidate_default = Self::has_learned_sprint(&before);
        let affected: Vec<_> = self
            .game_overrides
            .iter()
            .filter_map(|(id, overrides)| {
                let effective = self.effective(Some(id));
                let inherits_edited = !overrides.contains_key(key);
                let inherits_cleared_reference = invalidate_default
                    && before.sprint_reference_scale != 0.0
                    && !overrides.contains_key("sprint_reference_scale");
                (Self::has_learned_sprint(&effective)
                    && (inherits_edited || inherits_cleared_reference))
                    .then(|| id.clone())
            })
            .collect();
        self.write_value(None, key, value);
        if invalidate_default {
            self.invalidate_sprint_classifier(None);
        }
        for id in affected {
            self.invalidate_sprint_classifier(Some(&id));
        }
    }

    /// Reset one manual game override. Full override removal instead inherits
    /// the complete default profile, including its internally consistent fit.
    pub fn reset_game_override(&mut self, appid: &str, key: &str) {
        let before = self.effective(Some(appid));
        let Some(overrides) = self.game_overrides.get_mut(appid) else {
            return;
        };
        if overrides.remove(key).is_none() {
            return;
        }
        if overrides.is_empty() {
            self.game_overrides.remove(appid);
        }
        let after = self.effective(Some(appid));
        if Self::invalidates_sprint_classifier(key)
            && before.get(key) != after.get(key)
            && (Self::has_learned_sprint(&before) || Self::has_learned_sprint(&after))
        {
            self.invalidate_sprint_classifier(Some(appid));
        }
    }
}

#[cfg(test)]
mod transaction_tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn legacy_numeric_strings_preserve_values() {
        let root = serde_json::json!({"params":{"speed_multiplier":" +1.25 ","future_key":"ignored"},
            "game_overrides":{"123":{"deadzone":"85"}}});
        let store = Store::from_root(&root).unwrap();

        assert_eq!(store.defaults().speed_multiplier, 1.25);
        assert_eq!(store.effective(Some("123")).deadzone, 85.0);
    }

    #[test]
    fn rejects_invalid_legacy_numeric_parameters() {
        for bad in [
            serde_json::json!("nan"),
            serde_json::json!("inf"),
            serde_json::json!("1.2junk"),
            serde_json::json!("1e100"),
            serde_json::json!(""),
            serde_json::Value::Null,
            serde_json::json!(true),
        ] {
            assert!(
                Store::from_root(&serde_json::json!({"params":{"speed_multiplier":bad}})).is_err()
            );
        }
    }

    #[test]
    fn saved_transaction_loads_its_new_root() {
        let dir =
            std::env::temp_dir().join(format!("katwalk-settings-reload-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        let mut transaction = SettingsTransaction::acquire(path.clone()).unwrap();
        let mut store = transaction.load().unwrap();
        store.set_value(None, "deadzone", 77.0);
        transaction.save(&store).unwrap();
        assert_eq!(transaction.load().unwrap(), store);
        drop(transaction);
        assert_eq!(
            SettingsTransaction::acquire(path).unwrap().load().unwrap(),
            store
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn concurrent_transactions_preserve_external_edits_and_unknown_fields() {
        let dir = std::env::temp_dir().join(format!(
            "katwalk-settings-transaction-{}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(
            &path,
            r#"{"params":{"speed_multiplier":1.2,"future_key":123},"metadata":"preserve"}"#,
        )
        .unwrap();
        let start = Arc::new(Barrier::new(2));
        let threads: Vec<_> = [("a", "deadzone", 85.0), ("b", "speed_multiplier", 1.5)]
            .into_iter()
            .map(|(id, key, value)| {
                let path = path.clone();
                let start = start.clone();

                std::thread::spawn(move || {
                    start.wait();

                    for _ in 0..8 {
                        let mut transaction = SettingsTransaction::acquire(path.clone()).unwrap();
                        let mut latest = transaction.load().unwrap();
                        latest.set_value(Some(id), key, value);
                        transaction.save(&latest).unwrap();
                    }
                })
            })
            .collect();

        for thread in threads {
            thread.join().unwrap();
        }

        let root = read_settings(&path).unwrap();

        assert_eq!(root["metadata"], "preserve");
        assert_eq!(root["profiles"]["default"]["future_key"], 123);

        let store = Store::from_root(&root).unwrap();

        assert_eq!(store.effective(Some("a")).deadzone, 85.0);
        assert_eq!(store.effective(Some("b")).speed_multiplier, 1.5);

        fs::write(&path, b"{ broken").unwrap();

        assert!(SettingsTransaction::acquire(path.clone()).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{ broken");

        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod calibrated_model_tests {
    use super::*;

    fn fitted() -> Params {
        Params {
            pace_model: 1.0,
            pace_cadence_weight: 1.0,
            pace_cadence_floor: 2.1,
            pace_cadence_gate: 0.8,
            sprint_classifier_enabled: 1.0,
            sprint_reference_scale: 0.66,
            sprint_classifier_cut: -0.2,
            sprint_classifier_release: 0.05,
            sprint_classifier_delay: 0.1,
            sprint_classifier_floor: 1.4,
            sprint_speed_mid: 3.0,
            sprint_speed_scale: 1.2,
            sprint_speed_weight: 1.0,
            sprint_cadence_mid: 2.5,
            sprint_cadence_scale: 0.5,
            sprint_cadence_weight: 1.0,
            sprint_contact_mid: 1.2,
            sprint_contact_scale: 0.4,
            sprint_contact_direction: -1.0,
            sprint_contact_weight: 2.0,
            sprint_stride_mid: 750.0,
            sprint_stride_scale: 220.0,
            sprint_stride_weight: 1.0,
            ..Params::default()
        }
    }

    #[test]
    fn legacy_profile_migrates_with_models_disabled() {
        let store = Store::from_root(&serde_json::json!({
            "params":{"speed_scale":"0.66","pace_model":1.0},
            "game_overrides":{"game":{"sprint_threshold":4.2}}
        }))
        .unwrap();
        for p in [store.defaults(), store.effective(Some("game"))] {
            assert_eq!(p.sprint_classifier_enabled, 0.0);
            assert_eq!(p.pace_cadence_weight, 0.0);
            assert_eq!(p.sprint_reference_scale, 0.0);
            assert_eq!(p.sprint_speed_scale, 1.0);
            assert_eq!(p.speed_scale, 0.66);
            assert!(p.valid_calibration_model());
        }
    }

    #[test]
    fn calibrated_model_flat_profile_and_overrides_round_trip() {
        let p = fitted();
        assert!(p.valid_calibration_model());
        let v = serde_json::to_value(&p).unwrap();
        let store = Store::from_root(&serde_json::json!({
            "profiles":{"default":v.clone()},
            "game_overrides":{"game":v}
        }))
        .unwrap();
        assert_eq!(store.defaults(), p);
        assert_eq!(store.effective(Some("game")), p);
    }

    #[test]
    fn invalid_fitted_model_values_rejected_in_profiles_and_overrides() {
        for (key, value) in [
            ("pace_cadence_weight", serde_json::json!(-1.0)),
            ("pace_cadence_gate", serde_json::json!(0.0)),
            ("pace_cadence_floor", serde_json::json!(4.01)),
            ("sprint_classifier_enabled", serde_json::json!(0.5)),
            ("sprint_classifier_delay", serde_json::json!(1.0)),
            ("sprint_speed_scale", serde_json::json!(0.0)),
            ("sprint_contact_direction", serde_json::json!(0.0)),
            ("sprint_stride_weight", serde_json::json!(3.0)),
            ("sprint_stride_mid", serde_json::json!("NaN")),
        ] {
            let mut p = serde_json::to_value(fitted()).unwrap();
            p[key] = value.clone();
            assert!(
                Store::from_root(&serde_json::json!({"params":p})).is_err(),
                "{key}"
            );
            let mut overrides = serde_json::Map::new();
            overrides.insert(key.into(), value);
            assert!(
                Store::from_root(&serde_json::json!({
                    "params":fitted(),
                    "game_overrides":{"game":overrides}
                }))
                .is_err(),
                "{key}"
            );
        }
        let mut p = fitted();
        p.sprint_speed_weight = 0.0;
        assert!(!p.valid_calibration_model());
        p = fitted();
        p.sprint_reference_scale = 0.0;
        assert!(!p.valid_calibration_model());
    }

    #[test]
    fn changing_manual_sprint_threshold_disables_only_target_classifier() {
        let mut store = Store::from_root(&serde_json::json!({"params":fitted()})).unwrap();
        let previous = store.defaults();
        store.set_value(Some("game"), "sprint_threshold", 4.25);
        assert_eq!(store.defaults(), previous);
        let effective = store.effective(Some("game"));
        assert_eq!(effective.sprint_threshold, 4.25);
        assert_eq!(effective.sprint_classifier_enabled, 0.0);
        assert_eq!(effective.sprint_reference_scale, 0.0);
        assert_eq!(effective.pace_cadence_weight, previous.pace_cadence_weight);
        store.set_value(None, "sprint_threshold", 4.5);
        assert_eq!(store.defaults().sprint_threshold, 4.5);
        assert_eq!(store.defaults().sprint_classifier_enabled, 0.0);
    }

    #[test]
    fn manual_motion_edits_and_game_reset_invalidate_affected_fits_only() {
        let mut independent = fitted();
        independent.deadzone = 90.0;
        independent.sprint_reference_scale = 0.75;
        let mut store = Store::from_root(&serde_json::json!({
            "params":fitted(),
            "game_overrides":{
                "independent":independent,
                "inheriting":{"sprint_classifier_enabled":1.0,"sprint_reference_scale":0.9}
            }
        }))
        .unwrap();
        // Reporting/heading output controls do not change classifier evidence.
        store.set_value(None, "output_refresh_hz", 500.0);
        store.set_value(Some("independent"), "heading_mode", 1.0);
        assert_eq!(store.defaults().sprint_classifier_enabled, 1.0);
        assert_eq!(
            store
                .effective(Some("independent"))
                .sprint_classifier_enabled,
            1.0
        );

        store.set_value(None, "deadzone", 120.0);
        assert_eq!(store.defaults().sprint_classifier_enabled, 0.0);
        assert_eq!(
            store
                .effective(Some("inheriting"))
                .sprint_classifier_enabled,
            0.0
        );
        assert_eq!(
            store.effective(Some("inheriting")).sprint_reference_scale,
            0.0
        );
        assert_eq!(
            store
                .effective(Some("independent"))
                .sprint_classifier_enabled,
            1.0
        );
        assert_eq!(store.effective(Some("independent")).deadzone, 90.0);

        // Resetting an input of a separately fitted game must also invalidate it.
        store.reset_game_override("independent", "deadzone");
        let p = store.effective(Some("independent"));
        assert_eq!(p.deadzone, 120.0);
        assert_eq!(p.sprint_classifier_enabled, 0.0);
        assert_eq!(p.sprint_reference_scale, 0.0);
        assert_eq!(p.pace_cadence_weight, 1.0);
        assert!(p.valid_calibration_model());
    }

    #[test]
    fn same_value_and_legacy_manual_changes_do_not_create_invalidation_overrides() {
        let mut store = Store::default();
        store.set_value(Some("legacy"), "deadzone", 80.0);
        assert_eq!(store.game_overrides["legacy"].len(), 1);
        store.reset_game_override("legacy", "deadzone");
        assert!(!store.game_overrides.contains_key("legacy"));

        let mut store = Store::from_root(&serde_json::json!({"params":fitted()})).unwrap();
        let threshold = store.defaults().sprint_threshold;
        store.set_value(Some("game"), "sprint_threshold", threshold);
        store.reset_game_override("game", "sprint_threshold");
        assert!(!store.game_overrides.contains_key("game"));
        assert_eq!(store.effective(Some("game")).sprint_classifier_enabled, 1.0);
    }
}

#[cfg(test)]
mod movement_params_tests {
    use super::*;

    #[test]
    fn movement_equivalence_ignores_ui_and_hardware_only_fields() {
        let base = Params::default();
        for changed in [
            Params {
                player_height: 1.99,
                ..base.clone()
            },
            Params {
                heading_mode: 1.0,
                ..base.clone()
            },
            Params {
                high_rate_output: 1.0,
                ..base.clone()
            },
            Params {
                output_refresh_hz: 500.0,
                ..base.clone()
            },
            Params {
                cadence_gain: 2.0,
                min_cadence: 2.0,
                ..base.clone()
            },
            Params {
                walking_vibration: 5.0,
                ..base.clone()
            },
        ] {
            assert!(base.movement_equivalent(&changed));
            assert!(changed.movement_equivalent(&base));
        }
        for changed in [
            Params {
                speed_multiplier: 2.0,
                ..base.clone()
            },
            Params {
                deadzone: 90.0,
                ..base.clone()
            },
            Params {
                pace_model: 1.0,
                ..base.clone()
            },
            Params {
                sprint_classifier_cut: 0.5,
                ..base.clone()
            },
        ] {
            assert!(!base.movement_equivalent(&changed));
        }
    }
}

#[cfg(test)]
mod config_properties {
    use super::*;
    use proptest::prelude::*;

    fn arbitrary_json(depth: u8) -> impl Strategy<Value = serde_json::Value> {
        let leaf = prop_oneof![
            Just(serde_json::Value::Null),
            any::<bool>().prop_map(serde_json::Value::Bool),
            any::<f64>()
                .prop_filter("finite", |v| v.is_finite())
                .prop_map(|v| serde_json::json!(v)),
            "[a-zA-Z0-9_ .:-]{0,32}".prop_map(serde_json::Value::String),
        ];
        leaf.prop_recursive(depth.min(3) as u32, 32, 8, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..6).prop_map(serde_json::Value::Array),
                prop::collection::btree_map("[a-zA-Z0-9_]{1,20}", inner, 0..6)
                    .prop_map(|m| serde_json::Value::Object(m.into_iter().collect())),
            ]
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]
        #[test]
        fn malformed_or_arbitrary_settings_never_panic(value in arbitrary_json(3)) {
            let result = Store::from_root(&value);
            if let Ok(store) = result {
                let effective = store.effective(Some("game"));
                prop_assert!(effective.deadzone.is_finite());
                prop_assert!(effective.speed_multiplier.is_finite());
                prop_assert!(serde_json::to_value(effective).is_ok());
            }
        }
    }
}

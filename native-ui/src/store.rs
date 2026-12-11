use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

pub(crate) const MIN_OUTPUT_REFRESH_HZ: u16 = 250;
pub(crate) const MAX_OUTPUT_REFRESH_HZ: u16 = 1000;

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
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)?;

        loop {
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } == 0 {
                break;
            }

            let error = io::Error::last_os_error();

            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }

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

    pub fn save(&self, store: &Store) -> io::Result<()> {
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
        let temp = self
            .path
            .with_extension(format!("json.tmp.{}", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let result = (|| {
            file.write_all(&encoded)?;
            file.sync_all()?;
            drop(file);

            fs::rename(&temp, &self.path)
        })();

        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }

        result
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

    Ok(serde_json::from_value(serde_json::Value::Object(
        normalized,
    ))?)
}

impl Params {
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

    pub fn set_value(&mut self, appid: Option<&str>, key: &str, value: f32) {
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
                        let transaction = SettingsTransaction::acquire(path.clone()).unwrap();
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

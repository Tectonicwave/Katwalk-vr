use super::compatibility::{self, CompatibilityTier, GamepadSupport, ResolvedBinding};
use crate::secure_fs;
use crate::steam::Game;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const PROFILE_FILE: &str = "katwalk_treadmill_profile.json";
const INPUT_DIR_ENV: &str = "KATWALK_OPENVR_INPUT_DIR";
const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROFILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SCAN_ENTRIES: usize = 24_000;
const MAX_SCAN_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MovementAxis {
    Vector2,
    Vector1,
}

impl MovementAxis {
    fn label(self) -> &'static str {
        match self {
            Self::Vector2 => "vector2",
            Self::Vector1 => "scalar",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredMovement {
    pub action_set: String,
    pub action: String,
    pub label: Option<String>,
    pub score: u32,
    pub axis: MovementAxis,
    pub minimum_manifest_version: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredScalarPair {
    pub action_set: String,
    pub x_action: String,
    pub y_action: String,
    pub x_label: Option<String>,
    pub y_label: Option<String>,
    pub score: u32,
    pub minimum_manifest_version: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MovementBinding {
    Vector2(DiscoveredMovement),
    Scalar(DiscoveredMovement),
    ScalarPair(DiscoveredScalarPair),
}

#[derive(Clone, Debug)]
pub struct BindingReport {
    input_dir: Option<PathBuf>,
    statuses: HashMap<String, Arc<str>>,
    tiers: HashMap<String, CompatibilityTier>,
    summary: Arc<str>,
    errors: Vec<String>,
    generation: u64,
}

impl BindingReport {
    fn next_generation() -> u64 {
        static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    pub fn disabled(summary: impl Into<String>) -> Self {
        Self {
            input_dir: None,
            statuses: HashMap::new(),
            tiers: HashMap::new(),
            summary: summary.into().into(),
            errors: Vec::new(),
            generation: Self::next_generation(),
        }
    }

    /// Changes whenever a new binding scan replaces this report.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Compatibility tier per appid for the Game Library badges.
    pub fn tiers(&self) -> HashMap<String, CompatibilityTier> {
        self.tiers.clone()
    }

    fn set_status(&mut self, appid: String, tier: CompatibilityTier, detail: String) {
        self.statuses
            .insert(appid.clone(), format!("{}: {detail}", tier.label()).into());
        self.tiers.insert(appid, tier);
    }

    pub fn status_for(&self, appid: Option<&str>) -> Arc<str> {
        match appid {
            Some(appid) => self.statuses.get(appid).cloned().unwrap_or_else(|| {
                "No catalogued binding match; unknown games remain neutral until a VR API or verified gamepad profile is detected."
                    .into()
            }),
            None => self.summary.clone(),
        }
    }

    pub fn tier_for(&self, appid: Option<&str>) -> Option<CompatibilityTier> {
        appid.and_then(|appid| self.tiers.get(appid).copied())
    }

    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    pub fn input_dir(&self) -> Option<&Path> {
        self.input_dir.as_deref()
    }
}

pub fn sync_installed(games: &[Game]) -> BindingReport {
    let Some(input_dir) = default_resource_dir() else {
        return BindingReport {
            input_dir: None,
            statuses: HashMap::new(),
            tiers: HashMap::new(),
            summary: "Automatic bindings unavailable: OpenVR input resource directory not found."
                .into(),
            errors: vec!["OpenVR input resource directory was not found".into()],
            generation: BindingReport::next_generation(),
        };
    };

    sync_in_dir(&input_dir, games)
}

pub fn default_resource_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(INPUT_DIR_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return Some(path);
    }

    let compiled = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("openvr-driver/katwalk/resources/input");
    if compiled.join(PROFILE_FILE).is_file() {
        return Some(compiled);
    }

    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.extend(
            cwd.ancestors()
                .map(|root| root.join("openvr-driver/katwalk/resources/input")),
        );
    }
    if let Ok(exe) = std::env::current_exe() {
        candidates.extend(
            exe.ancestors()
                .map(|root| root.join("openvr-driver/katwalk/resources/input")),
        );
    }
    // AppImage and other packaged builds may not contain the driver sources.
    // Use the input directory of the driver registered with SteamVR instead.
    candidates.extend(registered_driver_input_dirs());
    candidates
        .into_iter()
        .find(|directory| directory.join(PROFILE_FILE).is_file())
}

fn registered_driver_input_dirs() -> Vec<PathBuf> {
    let mut files = Vec::new();
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        });
    if let Some(config) = config {
        files.push(config.join("openvr/openvrpaths.vrpath"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        files.push(PathBuf::from(home).join(".steam/steam/config/openvrpaths.vrpath"));
    }
    resource_dirs_from_vrpaths(&files)
}

fn resource_dirs_from_vrpaths(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for file in files {
        let Ok(bytes) = fs::read(file) else {
            continue;
        };
        if bytes.len() > 64 * 1024 {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let Some(drivers) = value.get("external_drivers").and_then(Value::as_array) else {
            continue;
        };
        for driver in drivers.iter().filter_map(Value::as_str) {
            let driver = Path::new(driver);
            if !driver.is_absolute() {
                continue;
            }
            let directory = driver.join("resources/input");
            if directory.join(PROFILE_FILE).is_file() {
                dirs.push(directory);
            }
        }
    }
    dirs
}

pub fn sync_in_dir(input_dir: &Path, games: &[Game]) -> BindingReport {
    let mut report = BindingReport {
        input_dir: Some(input_dir.to_path_buf()),
        statuses: HashMap::new(),
        tiers: HashMap::new(),
        summary: Arc::from(""),
        errors: Vec::new(),
        generation: BindingReport::next_generation(),
    };
    let lock_path = std::env::temp_dir().join(format!(
        "katwalk-automatic-bindings-{}.lock",
        secure_fs::effective_uid()
    ));
    let lock = match secure_fs::open_lock_file(&lock_path, true) {
        Ok(lock) => lock,
        Err(error) => {
            report
                .errors
                .push(format!("cannot open binding lock: {error}"));
            report.summary = "Automatic bindings not updated: binding lock unavailable.".into();
            return report;
        }
    };
    if let Err(error) = secure_fs::lock_exclusive(&lock) {
        report
            .errors
            .push(format!("cannot lock automatic bindings: {error}"));
        report.summary = "Automatic bindings not updated: binding lock failed.".into();
        return report;
    }

    if let Err(error) = synchronize_locked(input_dir, games, &mut report) {
        report.errors.push(error.to_string());
        report.summary = format!(
            "Automatic bindings were not changed: {}",
            report.errors.last().map_or("unknown error", String::as_str)
        )
        .into();
    }
    report
}

fn synchronize_locked(
    input_dir: &Path,
    games: &[Game],
    report: &mut BindingReport,
) -> io::Result<()> {
    let profile_path = input_dir.join(PROFILE_FILE);
    let profile_bytes = read_regular(&profile_path, MAX_PROFILE_BYTES)?;
    let mut profile: Value = serde_json::from_slice(&profile_bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("cannot parse {PROFILE_FILE}: {error}"),
        )
    })?;
    let default_bindings = profile
        .get_mut("default_bindings")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{PROFILE_FILE} has no default_bindings array"),
            )
        })?;

    let mut existing: HashMap<String, Vec<String>> = HashMap::new();
    for entry in default_bindings.iter() {
        let key = entry.get("app_key").and_then(Value::as_str);
        let url = entry.get("binding_url").and_then(Value::as_str);
        if let (Some(key), Some(url)) = (key, url) {
            existing
                .entry(key.to_owned())
                .or_default()
                .push(url.to_owned());
        }
    }

    let mut appended = Vec::new();
    let mut removable_entries: Vec<(String, String)> = Vec::new();
    let mut pending_file_removals: Vec<(String, String)> = Vec::new();
    let mut preserved = 0usize;
    let mut generated = 0usize;
    let mut removed = 0usize;
    let mut unsupported = 0usize;
    let mut seen = HashSet::new();

    for game in games {
        if !seen.insert(game.appid.as_str()) {
            continue;
        }
        let app_key = format!("steam.app.{}", game.appid);
        let generated_name = format!("auto_steam_app_{}.json", game.appid);
        let existing_urls = existing.get(&app_key).map(Vec::as_slice).unwrap_or(&[]);
        let has_generated_entry = existing_urls.iter().any(|url| url == &generated_name);
        let other_urls: Vec<&str> = existing_urls
            .iter()
            .filter(|url| *url != &generated_name)
            .map(String::as_str)
            .collect();
        let has_other_entry = !other_urls.is_empty();
        if let Some(user_url) = other_urls
            .iter()
            .find(|url| binding_is_treadmill(input_dir, url))
        {
            preserved += 1;
            if has_generated_entry {
                // A user treadmill binding wins; a leftover generated entry/file is stale.
                removable_entries.push((app_key.clone(), generated_name.clone()));
                pending_file_removals.push((game.appid.clone(), generated_name.clone()));
                removed += 1;
            }
            let detail = format!(
                "{}: existing treadmill binding preserved ({user_url}); user overrides still take priority.",
                game.name
            );
            report.set_status(game.appid.clone(), CompatibilityTier::Profile, detail);
            continue;
        }
        // Bindings for other controller types stay registered. The treadmill
        // binding is added alongside them. SteamVR chooses bindings per
        // controller type and uses the input with the greatest absolute value
        // when the treadmill and a hand controller drive the same action.
        if has_other_entry {
            preserved += 1;
        }

        let intent = binding_intent(game);
        let (target, action_set, sources, description, tier, manifest_version) = match intent {
            BindingIntent::Skip { status, tier } => {
                unsupported += 1;
                if has_generated_entry {
                    removable_entries.push((app_key.clone(), generated_name.clone()));
                    pending_file_removals.push((game.appid.clone(), generated_name.clone()));
                    removed += 1;
                    report.set_status(
                        game.appid.clone(),
                        tier,
                        format!("{status} Stale automatic entry scheduled for removal."),
                    );
                } else {
                    let status = match remove_generated_file(input_dir, &generated_name) {
                        GeneratedFile::Removed => {
                            format!("{status} Stale automatic binding removed.")
                        }
                        GeneratedFile::Absent => status,
                        GeneratedFile::Unsafe => format!(
                            "{status} Stale generated filename was not an owned regular file and was left untouched."
                        ),
                    };
                    report.set_status(game.appid.clone(), tier, status);
                }
                continue;
            }
            BindingIntent::Modern(binding) => match binding {
                MovementBinding::Vector2(movement) => (
                    "automatic SteamVR action binding",
                    movement.action_set,
                    vec![BindingSource::single("position", movement.action)],
                    format!(
                        "Automatic treadmill {} movement for {}",
                        movement.axis.label(),
                        game.name
                    ),
                    CompatibilityTier::Automatic,
                    movement.minimum_manifest_version,
                ),
                MovementBinding::Scalar(movement) => (
                    "automatic scalar SteamVR action binding",
                    movement.action_set,
                    vec![BindingSource::single("position", movement.action)],
                    format!(
                        "Automatic treadmill {} movement for {}",
                        movement.axis.label(),
                        game.name
                    ),
                    CompatibilityTier::Automatic,
                    movement.minimum_manifest_version,
                ),
                MovementBinding::ScalarPair(pair) => (
                    "automatic paired scalar SteamVR action binding",
                    pair.action_set,
                    vec![
                        BindingSource::single("position_x", pair.x_action),
                        BindingSource::single("position_y", pair.y_action),
                    ],
                    format!(
                        "Automatic treadmill paired scalar movement for {}",
                        game.name
                    ),
                    CompatibilityTier::Automatic,
                    pair.minimum_manifest_version,
                ),
            },
            BindingIntent::Explicit {
                action_set,
                action,
                label,
                minimum_manifest_version,
            } => (
                "catalogued SteamVR action binding",
                action_set,
                vec![BindingSource::single("position", action)],
                format!("Catalogued treadmill movement for {} ({label})", game.name),
                CompatibilityTier::Profile,
                minimum_manifest_version,
            ),
            BindingIntent::Legacy { catalogued } => {
                let action = if catalogued {
                    "catalogued legacy left-axis SteamVR binding"
                } else {
                    "legacy left-axis fallback (unverified)"
                };
                let description = if catalogued {
                    format!("Catalogued legacy treadmill movement for {}", game.name)
                } else {
                    format!("Legacy treadmill fallback for {}", game.name)
                };
                (
                    action,
                    "/actions/legacy".to_owned(),
                    vec![BindingSource {
                        inputs: vec![
                            (
                                "position".to_owned(),
                                "/actions/legacy/in/left_axis0_value".to_owned(),
                            ),
                            (
                                "touch".to_owned(),
                                "/actions/legacy/in/left_axis0_touch".to_owned(),
                            ),
                        ],
                    }],
                    description,
                    if catalogued {
                        CompatibilityTier::Profile
                    } else {
                        CompatibilityTier::LegacyFallback
                    },
                    0,
                )
            }
        };

        let binding_path = input_dir.join(&generated_name);
        let document = binding_document(
            &app_key,
            &action_set,
            &sources,
            &description,
            game.name.as_str(),
            manifest_version,
        );
        let written = validate_binding_document(&document, &action_set, &sources)
            .map_err(str::to_owned)
            .and_then(|()| serde_json::to_vec_pretty(&document).map_err(|error| error.to_string()))
            .and_then(|mut bytes| {
                bytes.push(b'\n');
                write_if_changed(&binding_path, &bytes)
                    .map_err(|error| error.to_string())
                    .map(|changed| (bytes, changed))
            });
        let changed = match written {
            Ok((_, changed)) => changed,
            Err(error) => {
                let status = format!(
                    "{}: automatic binding was not written ({error}); existing bindings were left intact.",
                    game.name
                );
                report.errors.push(status.clone());
                report.set_status(game.appid.clone(), tier, status);
                continue;
            }
        };
        if changed {
            generated += 1;
        }

        if !has_generated_entry {
            appended.push(json!({
                "app_key": app_key,
                "binding_url": generated_name,
            }));
        }
        let detail = if has_other_entry {
            format!(
                "{}: {} ({}) generated alongside existing binding(s) ({}); existing bindings were preserved.",
                game.name,
                target,
                generated_name,
                other_urls.join(", ")
            )
        } else {
            format!(
                "{}: {} ({}) generated; existing user bindings still take priority.",
                game.name, target, generated_name
            )
        };
        report.set_status(game.appid.clone(), tier, detail);
    }

    // Remove generator-owned registrations/files for games no longer present
    // in any discovered Steam library. A temporarily unmounted library is safe:
    // its binding is recreated when the game is discovered again.
    let installed: HashSet<&str> = games.iter().map(|game| game.appid.as_str()).collect();
    for entry in default_bindings.iter() {
        let key = entry.get("app_key").and_then(Value::as_str);
        let url = entry.get("binding_url").and_then(Value::as_str);
        let Some((appid, url)) = key.and_then(|key| key.strip_prefix("steam.app.")).zip(url) else {
            continue;
        };
        if url != format!("auto_steam_app_{appid}.json") || installed.contains(appid) {
            continue;
        }
        if !removable_entries
            .iter()
            .any(|(existing_key, existing_url)| {
                existing_key == &format!("steam.app.{appid}") && existing_url == url
            })
        {
            removable_entries.push((format!("steam.app.{appid}"), url.to_owned()));
            pending_file_removals.push((appid.to_owned(), url.to_owned()));
            removed += 1;
        }
    }
    if let Ok(entries) = fs::read_dir(input_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(appid) = name
                .strip_prefix("auto_steam_app_")
                .and_then(|name| name.strip_suffix(".json"))
            else {
                continue;
            };
            if appid.is_empty()
                || !appid.bytes().all(|byte| byte.is_ascii_digit())
                || installed.contains(appid)
            {
                continue;
            }
            let _ = remove_generated_file(input_dir, name);
        }
    }

    if !removable_entries.is_empty() {
        default_bindings.retain(|entry| {
            let key = entry.get("app_key").and_then(Value::as_str);
            let url = entry.get("binding_url").and_then(Value::as_str);
            !matches!((key, url), (Some(key), Some(url))
            if removable_entries.iter().any(|(removed_key, removed_url)| {
                removed_key == key && removed_url == url
            }))
        });
    }
    if !appended.is_empty() || !removable_entries.is_empty() {
        default_bindings.extend(appended);
        let mut bytes = serde_json::to_vec_pretty(&profile).map_err(io::Error::other)?;
        bytes.push(b'\n');
        // Validate the exact document that SteamVR will consume before replacing it.
        let _: Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        secure_fs::atomic_replace(&profile_path, &bytes, 0o644, true)?;
    }
    // Only delete generated files after the profile no longer references them.
    for (appid, name) in pending_file_removals {
        let suffix = match remove_generated_file(input_dir, &name) {
            GeneratedFile::Removed | GeneratedFile::Absent => " Stale automatic binding removed.",
            GeneratedFile::Unsafe => {
                " Stale entry removed; the non-owned generated filename was left untouched."
            }
        };
        if let Some(status) = report.statuses.get(&appid).cloned() {
            report
                .statuses
                .insert(appid, format!("{status}{suffix}").into());
        }
    }

    report.summary = format!(
        "Automatic bindings: {generated} generated/updated, {removed} stale automatic entries/files removed, {preserved} existing preserved, {unsupported} gamepad or without a verified movement action; user overrides take priority."
    )
    .into();
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BindingSource {
    inputs: Vec<(String, String)>,
}

impl BindingSource {
    fn single(input: &str, action: String) -> Self {
        Self {
            inputs: vec![(input.to_owned(), action)],
        }
    }
}

enum BindingIntent {
    Modern(MovementBinding),
    Explicit {
        action_set: String,
        action: String,
        label: String,
        minimum_manifest_version: u32,
    },
    Legacy {
        catalogued: bool,
    },
    Skip {
        status: String,
        tier: CompatibilityTier,
    },
}

fn manifest_minimum_version_for(game: &Game) -> u32 {
    match discover_manifest(game) {
        ManifestLookup::Found(path) => read_manifest_minimum_version(&path).unwrap_or(0),
        _ => 0,
    }
}

fn binding_intent(game: &Game) -> BindingIntent {
    let entry = compatibility::resolve(&game.appid);
    if let Some(entry) = &entry {
        match &entry.binding {
            ResolvedBinding::Explicit { action_set, action } => {
                return BindingIntent::Explicit {
                    action_set: action_set.clone(),
                    action: action.clone(),
                    label: entry.note.clone(),
                    minimum_manifest_version: manifest_minimum_version_for(game),
                };
            }
            ResolvedBinding::Legacy => return BindingIntent::Legacy { catalogued: true },
            ResolvedBinding::None => {
                if entry.gamepad == GamepadSupport::Supported {
                    return BindingIntent::Skip {
                        status: format!(
                            "{}: catalogued gamepad game; virtual gamepad output needs no VR binding.",
                            game.name
                        ),
                        tier: CompatibilityTier::Gamepad,
                    };
                }
                return BindingIntent::Skip {
                    status: format!(
                        "{}: {} No VR action binding generated.",
                        game.name, entry.note
                    ),
                    tier: CompatibilityTier::DetectedUnresolved,
                };
            }
            ResolvedBinding::Manifest => {}
        }
    }

    match discover_manifest(game) {
        ManifestLookup::Found(path) => match read_manifest_binding(&path) {
            Ok(Some(movement)) => BindingIntent::Modern(movement),
            Ok(None) => BindingIntent::Skip {
                status: format!(
                    "{}: action manifest has no unambiguous movement vector2, scalar pair or strong scalar action; no binding generated.",
                    game.name
                ),
                tier: CompatibilityTier::DetectedUnresolved,
            },
            Err(error) => BindingIntent::Skip {
                status: format!(
                    "{}: action manifest could not be analysed ({}); no binding generated.",
                    game.name, error
                ),
                tier: CompatibilityTier::DetectedUnresolved,
            },
        },
        ManifestLookup::Missing => {
            if entry
                .as_ref()
                .is_some_and(|entry| entry.gamepad == GamepadSupport::Supported)
            {
                BindingIntent::Skip {
                    status: format!(
                        "{}: catalogued gamepad game; virtual gamepad output needs no VR binding.",
                        game.name
                    ),
                    tier: CompatibilityTier::Gamepad,
                }
            } else {
                BindingIntent::Legacy { catalogued: false }
            }
        }
        ManifestLookup::Ambiguous(paths) => BindingIntent::Skip {
            status: format!(
                "{}: multiple action manifests found ({}); no binding generated.",
                game.name,
                paths
                    .first()
                    .map_or("unknown".into(), |path| path.display().to_string())
            ),
            tier: CompatibilityTier::DetectedUnresolved,
        },
    }
}

enum ManifestLookup {
    Found(PathBuf),
    Missing,
    Ambiguous(Vec<PathBuf>),
}

fn discover_manifest(game: &Game) -> ManifestLookup {
    let root = game.library.join(&game.install_dir);
    let mut stack = vec![(root, 0usize)];
    let mut scanned = 0usize;
    let mut candidates = Vec::new();
    let mut vrmanifests = Vec::new();

    while let Some((directory, depth)) = stack.pop() {
        if scanned >= MAX_SCAN_ENTRIES {
            break;
        }
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            scanned += 1;
            if scanned >= MAX_SCAN_ENTRIES {
                break;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                if depth < MAX_SCAN_DEPTH && !skip_directory(&entry.file_name().to_string_lossy()) {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let name = entry.file_name();
            let lower = name.to_string_lossy().to_ascii_lowercase();
            if lower == "actions.json" {
                candidates.push(path);
            } else if lower.ends_with(".vrmanifest") {
                vrmanifests.push(path);
            }
        }
    }

    candidates.sort_by_key(|path| manifest_priority(path));
    for vrmanifest in vrmanifests {
        if let Some(path) = manifest_from_vrmanifest(&vrmanifest) {
            candidates.push(path);
        }
    }
    candidates.sort_by_key(|path| manifest_priority(path));
    candidates.dedup();
    match candidates.len() {
        0 => ManifestLookup::Missing,
        1 => ManifestLookup::Found(candidates.remove(0)),
        _ => ManifestLookup::Ambiguous(candidates),
    }
}

fn skip_directory(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        ".git"
            | "node_modules"
            | "__pycache__"
            | "shaders"
            | "textures"
            | "sounds"
            | "audio"
            | "movies"
            | "paks"
            | "meshes"
    )
}

fn manifest_priority(path: &Path) -> (u8, usize, String) {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let priority = if lower.contains("/steamvr_input/") || lower.contains("/steamvrinput/") {
        0
    } else if lower.contains("/steamvr/") {
        1
    } else if lower.contains("/cfg/") || lower.contains("/config/") {
        2
    } else {
        3
    };
    (priority, path.components().count(), lower)
}

fn manifest_from_vrmanifest(path: &Path) -> Option<PathBuf> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() > 64 * 1024 {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let referenced = value
        .get("action_manifest_path")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())?;
    let referenced = Path::new(referenced);
    let candidate = if referenced.is_absolute() {
        referenced.to_path_buf()
    } else {
        path.parent()?.join(referenced)
    };
    candidate.is_file().then_some(candidate)
}

fn read_manifest_binding(path: &Path) -> Result<Option<MovementBinding>, String> {
    let bytes = read_regular(path, MAX_MANIFEST_BYTES).map_err(|error| error.to_string())?;
    let text = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    analyze_actions_binding(text).map_err(str::to_owned)
}

fn binding_is_treadmill(input_dir: &Path, url: &str) -> bool {
    let Ok(bytes) = read_regular(&input_dir.join(url), MAX_PROFILE_BYTES) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    value.get("controller_type").and_then(Value::as_str) == Some("katwalk_treadmill")
}

fn read_manifest_minimum_version(path: &Path) -> Result<u32, String> {
    let bytes = read_regular(path, MAX_MANIFEST_BYTES).map_err(|error| error.to_string())?;
    let text = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    let value: Value = serde_json::from_str(text).map_err(|_| "invalid actions.json".to_owned())?;
    Ok(parse_manifest_version(
        value.get("minimum_required_version"),
    ))
}

fn parse_manifest_version(value: Option<&Value>) -> u32 {
    match value {
        Some(Value::Number(number)) => number
            .as_u64()
            .map_or(0, |version| version.min(u32::MAX as u64) as u32),
        Some(Value::String(text)) => text.trim().parse::<u32>().unwrap_or(0),
        _ => 0,
    }
}

#[derive(Deserialize)]
struct ActionManifest {
    actions: Vec<ActionDefinition>,
    #[serde(default)]
    action_sets: Vec<ActionSetDefinition>,
    #[serde(default)]
    localization: Vec<Localization>,
    #[serde(default)]
    minimum_required_version: Option<Value>,
}

#[derive(Deserialize)]
struct ActionDefinition {
    name: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct ActionSetDefinition {
    name: String,
    #[serde(default)]
    usage: String,
}

#[derive(Deserialize)]
struct Localization {
    #[serde(flatten)]
    labels: HashMap<String, Value>,
}

pub fn analyze_actions_binding(text: &str) -> Result<Option<MovementBinding>, &'static str> {
    let manifest: ActionManifest =
        serde_json::from_str(text).map_err(|_| "invalid actions.json")?;
    let minimum_manifest_version =
        parse_manifest_version(manifest.minimum_required_version.as_ref());
    let hidden_sets: HashSet<&str> = manifest
        .action_sets
        .iter()
        .filter(|set| set.usage.eq_ignore_ascii_case("hidden"))
        .map(|set| set.name.as_str())
        .collect();
    let mut labels: HashMap<&str, Vec<&str>> = HashMap::new();
    for localization in &manifest.localization {
        for (action, label) in &localization.labels {
            // Localization blocks also contain language_tag and action-set labels.
            if !action.contains("/in/") {
                continue;
            }
            if let Some(label) = label.as_str().filter(|label| !label.trim().is_empty()) {
                labels.entry(action.as_str()).or_default().push(label);
            }
        }
    }

    let mut seen = HashSet::new();
    let mut vector2 = Vec::new();
    let mut vector1 = Vec::new();
    for action in &manifest.actions {
        let axis = if action.kind.eq_ignore_ascii_case("vector2") {
            MovementAxis::Vector2
        } else if action.kind.eq_ignore_ascii_case("vector1") {
            MovementAxis::Vector1
        } else {
            continue;
        };
        if !seen.insert(action.name.as_str()) {
            continue;
        }
        let Some((set, short_name)) = split_action_name(&action.name) else {
            continue;
        };
        if hidden_sets.contains(set) {
            continue;
        }
        let action_labels = labels
            .get(action.name.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let threshold = match axis {
            MovementAxis::Vector2 => 70,
            MovementAxis::Vector1 => 85,
        };
        let mut best_for_action: Option<DiscoveredMovement> = None;
        for label in std::iter::once(None).chain(action_labels.iter().copied().map(Some)) {
            let score = movement_score(set, short_name, label, axis);
            if score < threshold {
                continue;
            }
            let candidate = DiscoveredMovement {
                action_set: set.to_owned(),
                action: action.name.clone(),
                label: label.map(str::to_owned),
                score,
                axis,
                minimum_manifest_version,
            };
            if best_for_action
                .as_ref()
                .is_none_or(|previous| candidate.score > previous.score)
            {
                best_for_action = Some(candidate);
            }
        }
        if let Some(candidate) = best_for_action {
            match axis {
                MovementAxis::Vector2 => vector2.push(candidate),
                MovementAxis::Vector1 => vector1.push(candidate),
            }
        }
    }

    // Prefer a genuine 2D stick. Then use a complementary positive-X/positive-Y
    // scalar pair such as Unreal's MoveRight/MoveForward axes. Only fall back
    // to one scalar action when neither a vector2 action nor a pair exists.
    if let Some(movement) = select_movement(vector2, 70, 12) {
        return Ok(Some(MovementBinding::Vector2(movement)));
    }
    if let Some(pair) = select_scalar_pair(&vector1) {
        return Ok(Some(MovementBinding::ScalarPair(pair)));
    }
    Ok(select_movement(vector1, 85, 12).map(MovementBinding::Scalar))
}

/// Single-action view kept for callers that only handle one movement action.
pub fn analyze_actions_json(text: &str) -> Result<Option<DiscoveredMovement>, &'static str> {
    Ok(match analyze_actions_binding(text)? {
        Some(MovementBinding::Vector2(movement)) | Some(MovementBinding::Scalar(movement)) => {
            Some(movement)
        }
        _ => None,
    })
}

fn select_movement(
    candidates: Vec<DiscoveredMovement>,
    minimum: u32,
    margin: u32,
) -> Option<DiscoveredMovement> {
    let mut best: Option<DiscoveredMovement> = None;
    let mut runner_up = 0u32;
    for candidate in candidates
        .into_iter()
        .filter(|candidate| candidate.score >= minimum)
    {
        match &best {
            Some(previous) if candidate.score > previous.score => {
                runner_up = runner_up.max(previous.score);
                best = Some(candidate);
            }
            Some(_) => runner_up = runner_up.max(candidate.score),
            None => best = Some(candidate),
        }
    }
    let best = best?;
    // Similar-scoring alternatives are ambiguous even when one is nominally
    // highest; reject them instead of guessing.
    (runner_up == 0 || best.score - runner_up >= margin).then_some(best)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairAxis {
    Horizontal,
    Vertical,
}

fn pair_axis(candidate: &DiscoveredMovement) -> Option<PairAxis> {
    let mut words = tokens(
        candidate
            .action
            .rsplit('/')
            .next()
            .unwrap_or(&candidate.action),
    );
    if let Some(label) = candidate.label.as_deref() {
        words.extend(tokens(label));
    }
    // Left/backward names can invert positive stick axes, so do not pair them.
    if words
        .iter()
        .any(|token| matches!(token.as_str(), "left" | "back" | "backward" | "backwards"))
    {
        return None;
    }
    let horizontal = words
        .iter()
        .any(|token| matches!(token.as_str(), "x" | "right"));
    let vertical = words
        .iter()
        .any(|token| matches!(token.as_str(), "y" | "forward" | "fwd"));
    match (horizontal, vertical) {
        (true, false) => Some(PairAxis::Horizontal),
        (false, true) => Some(PairAxis::Vertical),
        _ => None,
    }
}

fn pair_verb(candidate: &DiscoveredMovement) -> Option<String> {
    let mut words = tokens(
        candidate
            .action
            .rsplit('/')
            .next()
            .unwrap_or(&candidate.action),
    );
    if let Some(label) = candidate.label.as_deref() {
        words.extend(tokens(label));
    }
    words
        .into_iter()
        .find(|token| movement_word(token) != (0, 0))
}

/// SteamVR supports scalar joystick inputs through `position_x` and `position_y`
/// (as used by SteamVR's own OpenXR legacy bindings). A pair is accepted only
/// when both names describe the same movement verb and positive X/Y directions
/// in one action set, with a clear confidence margin over other pairs.
fn select_scalar_pair(candidates: &[DiscoveredMovement]) -> Option<DiscoveredScalarPair> {
    let mut pairs: Vec<(u32, &DiscoveredMovement, &DiscoveredMovement)> = Vec::new();
    for x in candidates {
        if pair_axis(x) != Some(PairAxis::Horizontal) {
            continue;
        }
        let Some(x_verb) = pair_verb(x) else {
            continue;
        };
        for y in candidates {
            if x.action_set != y.action_set || x.action == y.action {
                continue;
            }
            if pair_axis(y) != Some(PairAxis::Vertical) {
                continue;
            }
            if pair_verb(y).as_deref() != Some(x_verb.as_str()) {
                continue;
            }
            pairs.push((x.score.min(y.score), x, y));
        }
    }
    let mut best: Option<(u32, &DiscoveredMovement, &DiscoveredMovement)> = None;
    let mut runner_up = 0u32;
    for pair in pairs {
        match best {
            Some(previous) if pair.0 > previous.0 => {
                runner_up = runner_up.max(previous.0);
                best = Some(pair);
            }
            Some(_) => runner_up = runner_up.max(pair.0),
            None => best = Some(pair),
        }
    }
    let (score, x, y) = best?;
    if runner_up != 0 && score - runner_up < 12 {
        return None;
    }
    Some(DiscoveredScalarPair {
        action_set: x.action_set.clone(),
        x_action: x.action.clone(),
        y_action: y.action.clone(),
        x_label: x.label.clone(),
        y_label: y.label.clone(),
        score,
        minimum_manifest_version: x.minimum_manifest_version.max(y.minimum_manifest_version),
    })
}

fn split_action_name(path: &str) -> Option<(&str, &str)> {
    let tail = path.strip_prefix("/actions/")?;
    let (set, action) = tail.split_once("/in/")?;
    if set.is_empty() || action.is_empty() || action.contains('/') {
        return None;
    }
    let action_set = &path[.."/actions/".len() + set.len()];
    Some((action_set, action))
}

fn movement_score(set: &str, action: &str, label: Option<&str>, axis: MovementAxis) -> u32 {
    let action_tokens = tokens(action);
    let set_tokens = tokens(set.rsplit('/').next().unwrap_or(set));
    let label_tokens = label.map(tokens).unwrap_or_default();
    let set_is_movement = set_tokens
        .iter()
        .any(|token| movement_word(token) != (0, 0));
    let negative = [
        "rotate",
        "rotation",
        "turn",
        "look",
        "camera",
        "scroll",
        "zoom",
        "wheel",
        "radial",
        "gesture",
        "cursor",
        "pointer",
        "mouse",
        "drone",
        "teleport",
        "menu",
        "ui",
        "hud",
        "mirror",
        "jump",
        "crouch",
        "raw",
        "debug",
        "steer",
        "steering",
        "drehen",
        "rotation",
        "tourner",
        "girar",
        "girare",
        "giro",
        "вращать",
        "поворот",
        "вращение",
        "回転",
        "向き",
        "회전",
        "旋转",
        "旋轉",
        "轉向",
        "döndür",
    ];
    if action_tokens
        .iter()
        .chain(set_tokens.iter())
        .chain(label_tokens.iter())
        .any(|token| negative.contains(&token.as_str()))
    {
        return 0;
    }

    let action_base = movement_base(&action_tokens);
    let label_base = movement_base(&label_tokens);
    let mut score = action_base;
    if axis == MovementAxis::Vector1 && action_base == 0 {
        // A generic scalar action may only inherit movement semantics from an
        // explicit movement label AND a movement-named action set.
        if set_is_movement && label_base >= 110 {
            score = 90;
        } else {
            return 0;
        }
    }
    if axis == MovementAxis::Vector2 {
        let generic = matches!(
            action_tokens.as_slice(),
            [token] if matches!(token.as_str(), "axis" | "value" | "position" | "stick" | "joystick" | "thumbstick")
        );
        if generic && set_is_movement {
            score = score.max(40);
        }
    }
    if set_is_movement {
        score += 35;
    }
    if label_base > 0 {
        score += label_base / 2;
    }
    if axis == MovementAxis::Vector2
        && action_tokens
            .iter()
            .any(|token| token.ends_with("stick") || token == "joystick")
    {
        score += 45 + u32::from(set_is_movement) * 10;
        // A left/primary stick is usually locomotion even when neither the
        // action name nor its action set says "move". A right stick keeps
        // only the base stick score so it stays below threshold or loses on
        // the confidence margin.
        let left_stick = action_tokens
            .iter()
            .any(|token| matches!(token.as_str(), "left" | "l" | "lstick" | "primary"));
        if left_stick {
            score = score.max(80);
        }
    }
    score
}

fn movement_base(action_tokens: &[String]) -> u32 {
    if action_tokens.is_empty() {
        return 0;
    }
    let joined = action_tokens.join("_");
    if let (exact, _) = movement_word(&joined)
        && exact > 0
    {
        return exact;
    }
    action_tokens
        .iter()
        .map(|token| movement_word(token).1)
        .max()
        .unwrap_or(0)
}

/// (exact standalone strength, strength when part of a compound action name)
fn movement_word(token: &str) -> (u32, u32) {
    match token {
        "move" | "moves" => (130, 100),
        "movement" | "locomotion" => (125, 95),
        "walk" | "walking" => (110, 85),
        "run" | "running" => (100, 75),
        "sprint" | "sprinting" => (110, 80),
        "travel" => (90, 70),
        "translate" | "translation" => (90, 70),
        "strafe" => (85, 65),
        "avancer" | "avanzar" | "avanti" | "vorwärts" => (110, 80),
        "bewegen" | "bewegung" | "bevægelse" | "bevegelse" | "beweging" => (125, 85),
        "bouger" | "déplacer" | "deplacer" | "déplacement" | "deplacement" => (125, 85),
        "mover" | "moverse" | "movimiento" | "movimento" | "muovere" | "muoversi" => (125, 85),
        "desplazar" | "desplazamiento" | "spostare" | "spostamento" | "deslocar"
        | "deslocamento" => (115, 80),
        "marcher" | "marche" | "caminar" | "camminare" | "andar" | "lopen" | "gehen" | "laufen"
        | "chodzić" | "chodzic" => (105, 80),
        "движение" | "перемещение" | "ходьба" | "переміщення" | "рух" => {
            (125, 85)
        }
        "двигаться" | "перемещаться" | "идти" | "рухатися" => {
            (115, 80)
        }
        "移動" | "移动" | "이동" | "움직임" => (130, 95),
        "動く" | "歩く" | "行走" | "位移" | "걷기" | "ムーブ" => (110, 80),
        "hareket" | "yürü" | "yürümek" => (125, 85),
        "pohyb" | "pohybovat" | "rörelse" | "flytta" | "poruszać" | "poruszac" | "ruch" => {
            (120, 80)
        }
        _ => (0, 0),
    }
}

fn tokens(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for character in value.chars() {
        if !character.is_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            previous_lower = false;
        } else if character.is_uppercase() && previous_lower && !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
            current.extend(character.to_lowercase());
            previous_lower = false;
        } else {
            current.extend(character.to_lowercase());
            previous_lower = character.is_lowercase() || character.is_numeric();
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn binding_document(
    app_key: &str,
    action_set: &str,
    sources: &[BindingSource],
    description: &str,
    game_name: &str,
    action_manifest_version: u32,
) -> Value {
    let sources: Vec<Value> = sources
        .iter()
        .map(|source| {
            let inputs: serde_json::Map<String, Value> = source
                .inputs
                .iter()
                .map(|(input, action)| (input.clone(), json!({ "output": action })))
                .collect();
            json!({
                "path": "/user/treadmill/input/joystick",
                "mode": "joystick",
                "inputs": inputs,
            })
        })
        .collect();
    let mut bindings = serde_json::Map::new();
    bindings.insert(
        action_set.to_owned(),
        json!({
            "chords": [],
            "eyetracking": [],
            "haptics": [],
            "poses": [],
            "skeleton": [],
            "sources": sources,
        }),
    );
    json!({
        "action_manifest_version": action_manifest_version,
        "alias_info": {},
        "app_key": app_key,
        "bindings": bindings,
        "category": "steamvr_input",
        "controller_type": "katwalk_treadmill",
        "description": description,
        "name": format!("KAT Walk automatic movement for {game_name}"),
        "options": { "returnBindingsWithLeftHand": true },
        "simulated_actions": [],
    })
}

/// Action names can contain spaces (Unreal emits names like `MoveForward axis`).
fn valid_action_output_path(path: &str) -> bool {
    !path.chars().any(char::is_control)
        && path.len() <= 512
        && path
            .strip_prefix("/actions/")
            .and_then(|tail| tail.split_once("/in/"))
            .is_some_and(|(set, action)| {
                !set.is_empty() && !set.contains(char::is_whitespace) && !action.trim().is_empty()
            })
}

fn validate_binding_document(
    document: &Value,
    action_set: &str,
    expected_sources: &[BindingSource],
) -> Result<(), &'static str> {
    if document
        .get("action_manifest_version")
        .and_then(Value::as_u64)
        .is_none()
    {
        return Err("missing action_manifest_version");
    }
    if document.get("controller_type").and_then(Value::as_str) != Some("katwalk_treadmill") {
        return Err("wrong controller_type");
    }
    if document.get("category").and_then(Value::as_str) != Some("steamvr_input") {
        return Err("wrong binding category");
    }
    if document
        .get("app_key")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Err("missing app_key");
    }
    if !action_set.starts_with("/actions/") || action_set.contains(char::is_whitespace) {
        return Err("invalid action set");
    }
    let sources = document
        .pointer(&format!(
            "/bindings/{}/sources",
            action_set.replace('~', "~0").replace('/', "~1")
        ))
        .and_then(Value::as_array)
        .ok_or("missing input source")?;
    if sources.is_empty() {
        return Err("missing input source");
    }
    let mut seen_inputs = HashSet::new();
    let mut actual: Vec<(&str, &str)> = Vec::new();
    for source in sources {
        if source.get("path").and_then(Value::as_str) != Some("/user/treadmill/input/joystick")
            || source.get("mode").and_then(Value::as_str) != Some("joystick")
        {
            return Err("wrong treadmill source path or mode");
        }
        let inputs = source
            .get("inputs")
            .and_then(Value::as_object)
            .ok_or("missing source inputs")?;
        if inputs.is_empty() {
            return Err("empty source inputs");
        }
        for (name, binding) in inputs {
            if !seen_inputs.insert(name.as_str()) {
                return Err("duplicate source input");
            }
            let output = binding.get("output").and_then(Value::as_str);
            if !output.is_some_and(valid_action_output_path) {
                return Err("invalid action output path");
            }
            actual.push((name.as_str(), output.unwrap_or_default()));
        }
    }
    let expected: Vec<(&str, &str)> = expected_sources
        .iter()
        .flat_map(|source| {
            source
                .inputs
                .iter()
                .map(|(input, action)| (input.as_str(), action.as_str()))
        })
        .collect();
    let mut expected_inputs = HashSet::new();
    if expected
        .iter()
        .any(|(input, _)| !expected_inputs.insert(*input))
    {
        return Err("duplicate expected input");
    }
    if actual.len() != expected.len() || !expected.iter().all(|pair| actual.contains(pair)) {
        return Err("source input mapping mismatch");
    }
    Ok(())
}

enum GeneratedFile {
    Removed,
    Absent,
    Unsafe,
}

fn remove_generated_file(input_dir: &Path, name: &str) -> GeneratedFile {
    let path = input_dir.join(name);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => GeneratedFile::Absent,
        Err(_) => GeneratedFile::Unsafe,
        Ok(metadata)
            if metadata.file_type().is_file() && secure_fs::owned_regular_file(&metadata) =>
        {
            match fs::remove_file(&path) {
                Ok(()) => GeneratedFile::Removed,
                Err(_) => GeneratedFile::Unsafe,
            }
        }
        Ok(_) => GeneratedFile::Unsafe,
    }
}

fn read_regular(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let metadata = file.metadata()?;
    if !secure_fs::owned_regular_file(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "file must be an owned regular file",
        ));
    }
    secure_fs::read_bounded(file, limit)
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    match read_regular(path, MAX_MANIFEST_BYTES) {
        Ok(existing) if existing == bytes => return Ok(false),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    secure_fs::atomic_replace(path, bytes, 0o644, true)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "katwalk-bindings-{name}-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn game(appid: &str, name: &str, install_dir: &str, library: &Path) -> Game {
        Game {
            appid: appid.into(),
            name: name.into(),
            install_dir: install_dir.into(),
            library: library.to_path_buf(),
            revision: "1:1".into(),
        }
    }

    fn write_profile(directory: &Path, default_bindings: Value) {
        fs::write(
            directory.join(PROFILE_FILE),
            serde_json::to_vec_pretty(&json!({
                "jsonid": "input_profile",
                "controller_type": "katwalk_treadmill",
                "legacy_binding": "katwalk_legacy_bindings.json",
                "default_bindings": default_bindings,
                "unknown_profile_field": { "keep": true },
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn write_binding(directory: &Path, name: &str, controller_type: &str) {
        fs::write(
            directory.join(name),
            serde_json::to_vec_pretty(&json!({
                "action_manifest_version": 0,
                "app_key": "steam.app.0",
                "bindings": {},
                "category": "steamvr_input",
                "controller_type": controller_type,
                "description": "test fixture",
                "name": name,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn vrchat_manifest() -> &'static str {
        r#"{
            "actions": [
                { "name": "/actions/Global/in/Rotate", "type": "vector2" },
                { "name": "/actions/Global/in/Move", "type": "vector2" },
                { "name": "/actions/Global/in/Jump", "type": "boolean" },
                { "name": "/actions/One_Hand/in/Move_Rotate", "type": "vector2" },
                { "name": "/actions/Drone/in/Move", "type": "vector2" }
            ],
            "action_sets": [
                { "name": "/actions/Global", "usage": "leftright" },
                { "name": "/actions/One_Hand", "usage": "single" },
                { "name": "/actions/Drone", "usage": "hidden" }
            ],
            "localization": [
                {
                    "language_tag": "en_US",
                    "/actions/Global/in/Move": "Move",
                    "/actions/Global/in/Rotate": "Rotate"
                }
            ]
        }"#
    }

    #[test]
    fn discovers_unambiguous_movement_action_from_manifest() {
        let movement = analyze_actions_json(vrchat_manifest())
            .unwrap()
            .expect("movement action");
        assert_eq!(movement.action_set, "/actions/Global");
        assert_eq!(movement.action, "/actions/Global/in/Move");
        assert_eq!(movement.label.as_deref(), Some("Move"));

        let hidden = r#"{
            "actions": [{ "name": "/actions/Drone/in/Move", "type": "vector2" }],
            "action_sets": [{ "name": "/actions/Drone", "usage": "hidden" }]
        }"#;
        assert_eq!(analyze_actions_json(hidden).unwrap(), None);

        let generic = r#"{
            "actions": [{ "name": "/actions/move/in/axis", "type": "vector2" }]
        }"#;
        let movement = analyze_actions_json(generic).unwrap().unwrap();
        assert_eq!(movement.action, "/actions/move/in/axis");
        assert_eq!(movement.action_set, "/actions/move");

        let no_context = r#"{
            "actions": [{ "name": "/actions/default/in/axis", "type": "vector2" }]
        }"#;
        assert_eq!(analyze_actions_json(no_context).unwrap(), None);
    }

    #[test]
    fn rejects_ambiguous_or_non_movement_actions() {
        let ambiguous = r#"{
            "actions": [
                { "name": "/actions/move/in/MoveA", "type": "vector2" },
                { "name": "/actions/move/in/MoveB", "type": "vector2" }
            ]
        }"#;
        assert_eq!(analyze_actions_json(ambiguous).unwrap(), None);

        let rotating = r#"{
            "actions": [
                { "name": "/actions/Global/in/Move_Rotate", "type": "vector2" },
                { "name": "/actions/Global/in/Teleport", "type": "vector2" }
            ]
        }"#;
        assert_eq!(analyze_actions_json(rotating).unwrap(), None);
        assert_eq!(
            analyze_actions_json("not json").unwrap_err(),
            "invalid actions.json"
        );
    }

    #[test]
    fn synchronizes_discovered_explicit_legacy_and_catalogued_games() {
        let root = temp_root("sync");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(
            &resources,
            json!([
                { "app_key": "steam.app.438100", "binding_url": "vrchat_bindings.json" },
                { "app_key": "steam.app.611670", "binding_url": "skyrimvr_bindings.json" },
                { "app_key": "steam.app.650000", "binding_url": "auto_steam_app_650000.json" },
                { "app_key": "steam.app.12345", "binding_url": "my_custom_binding.json" },
                { "app_key": "steam.app.777", "binding_url": "uninstalled_user_binding.json" }
            ]),
        );
        write_binding(&resources, "vrchat_bindings.json", "katwalk_treadmill");
        write_binding(&resources, "skyrimvr_bindings.json", "katwalk_treadmill");
        write_binding(&resources, "my_custom_binding.json", "katwalk_treadmill");
        write_binding(
            &resources,
            "uninstalled_user_binding.json",
            "katwalk_treadmill",
        );

        let vrchat_root = root.join("VRChat");
        fs::create_dir_all(vrchat_root.join("VRChat_Data/StreamingAssets/SteamVR")).unwrap();
        fs::write(
            vrchat_root.join("VRChat_Data/StreamingAssets/SteamVR/actions.json"),
            vrchat_manifest(),
        )
        .unwrap();
        let generated_root = root.join("NewVr");
        fs::create_dir_all(generated_root.join("cfg")).unwrap();
        fs::write(generated_root.join("cfg/actions.json"), vrchat_manifest()).unwrap();

        let games = vec![
            game("438100", "VRChat", "VRChat", &root),
            game("611670", "Skyrim VR", "Skyrim VR", &root),
            game("650000", "DOOM VFR", "DOOM VFR", &root),
            game("12345", "Custom Bound Game", "Custom Bound Game", &root),
            game("54321", "Unknown Game", "Unknown Game", &root),
            game("88888", "New VR Game", "NewVr", &root),
            game("99999", "Rotate Only VR", "RotateVR", &root),
            game("2357570", "Overwatch 2", "Overwatch", &root),
        ];
        let rotate_root = root.join("RotateVR/cfg");
        fs::create_dir_all(&rotate_root).unwrap();
        fs::write(
            rotate_root.join("actions.json"),
            r#"{ "actions": [{ "name": "/actions/Global/in/Rotate", "type": "vector2" }] }"#,
        )
        .unwrap();

        let report = sync_in_dir(&resources, &games);
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        assert!(report.status_for(Some("438100")).contains("existing"));
        assert!(report.status_for(Some("12345")).contains("existing"));
        assert!(report.status_for(Some("611670")).contains("existing"));
        assert!(
            report
                .status_for(Some("88888"))
                .contains("automatic SteamVR action")
        );
        assert!(report.status_for(Some("99999")).contains("no unambiguous"));
        assert!(report.status_for(Some("2357570")).contains("gamepad"));
        assert!(!resources.join("auto_steam_app_438100.json").exists());
        assert!(!resources.join("auto_steam_app_12345.json").exists());
        assert!(!resources.join("auto_steam_app_2357570.json").exists());
        assert!(!resources.join("auto_steam_app_99999.json").exists());

        let generated: Value =
            serde_json::from_slice(&fs::read(resources.join("auto_steam_app_88888.json")).unwrap())
                .unwrap();
        assert_eq!(
            generated["bindings"]["/actions/Global"]["sources"][0]["inputs"]["position"]["output"],
            "/actions/Global/in/Move"
        );
        assert_eq!(generated["controller_type"], "katwalk_treadmill");
        assert_eq!(generated["app_key"], "steam.app.88888");

        let legacy: Value =
            serde_json::from_slice(&fs::read(resources.join("auto_steam_app_54321.json")).unwrap())
                .unwrap();
        assert_eq!(
            legacy["bindings"]["/actions/legacy"]["sources"][0]["inputs"]["touch"]["output"],
            "/actions/legacy/in/left_axis0_touch"
        );

        let profile: Value =
            serde_json::from_slice(&fs::read(resources.join(PROFILE_FILE)).unwrap()).unwrap();
        assert_eq!(profile["unknown_profile_field"]["keep"], true);
        let default_bindings = profile["default_bindings"].as_array().unwrap();
        for app_key in [
            "steam.app.438100",
            "steam.app.611670",
            "steam.app.650000",
            "steam.app.12345",
            "steam.app.777",
            "steam.app.54321",
            "steam.app.88888",
        ] {
            let count = default_bindings
                .iter()
                .filter(|entry| entry["app_key"] == app_key)
                .count();
            assert_eq!(count, 1, "{app_key}");
        }
        assert_eq!(
            default_bindings
                .iter()
                .filter(|entry| entry["app_key"] == "steam.app.650000")
                .count(),
            1
        );
        let custom = default_bindings
            .iter()
            .find(|entry| entry["app_key"] == "steam.app.12345")
            .unwrap();
        assert_eq!(custom["binding_url"], "my_custom_binding.json");

        let second = sync_in_dir(&resources, &games);
        assert!(second.errors().is_empty());
        assert!(second.summary.contains("0 generated/updated"));
        let profile_again: Value =
            serde_json::from_slice(&fs::read(resources.join(PROFILE_FILE)).unwrap()).unwrap();
        assert_eq!(profile_again, profile);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn catalogued_hla_mapping_uses_move_set_and_preserves_user_override() {
        let root = temp_root("hla");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(&resources, json!([]));
        let games = vec![game("546560", "Half-Life: Alyx", "Half-Life Alyx", &root)];

        let report = sync_in_dir(&resources, &games);
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        let binding: Value = serde_json::from_slice(
            &fs::read(resources.join("auto_steam_app_546560.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            binding["bindings"]["/actions/move"]["sources"][0]["inputs"]["position"]["output"],
            "/actions/move/in/teleportturn"
        );
        assert!(report.status_for(Some("546560")).contains("catalogued"));

        write_profile(
            &resources,
            json!([{ "app_key": "steam.app.546560", "binding_url": "user_alyx.json" }]),
        );
        write_binding(&resources, "user_alyx.json", "katwalk_treadmill");
        fs::remove_file(resources.join("auto_steam_app_546560.json")).unwrap();
        let preserved = sync_in_dir(&resources, &games);
        assert!(preserved.status_for(Some("546560")).contains("existing"));
        assert!(!resources.join("auto_steam_app_546560.json").exists());
        let profile: Value =
            serde_json::from_slice(&fs::read(resources.join(PROFILE_FILE)).unwrap()).unwrap();
        assert_eq!(
            profile["default_bindings"][0]["binding_url"],
            "user_alyx.json"
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prefers_vector2_and_uses_only_strong_scalar_or_localized_evidence() {
        let mixed = r#"{
            "actions": [
                { "name": "/actions/default/in/Walk", "type": "vector2" },
                { "name": "/actions/default/in/Move", "type": "vector1" }
            ]
        }"#;
        let movement = analyze_actions_json(mixed).unwrap().unwrap();
        assert_eq!(movement.action, "/actions/default/in/Walk");
        assert_eq!(movement.axis, MovementAxis::Vector2);

        let scalar = r#"{
            "actions": [{ "name": "/actions/default/in/Move", "type": "vector1" }]
        }"#;
        let movement = analyze_actions_json(scalar).unwrap().unwrap();
        assert_eq!(movement.action, "/actions/default/in/Move");
        assert_eq!(movement.axis, MovementAxis::Vector1);

        let weak_scalar = r#"{
            "actions": [{ "name": "/actions/move/in/axis", "type": "vector1" }]
        }"#;
        assert_eq!(analyze_actions_json(weak_scalar).unwrap(), None);

        let localized = r#"{
            "actions": [{ "name": "/actions/standard/in/Stick", "type": "vector2" }],
            "localization": [{
                "language_tag": "ja_JP",
                "/actions/standard/in/Stick": "移動"
            }, {
                "language_tag": "de_DE",
                "/actions/standard/in/Stick": "Bewegen"
            }]
        }"#;
        let movement = analyze_actions_json(localized).unwrap().unwrap();
        assert_eq!(movement.action, "/actions/standard/in/Stick");
        assert!(movement.label.is_some());

        let near_tie = r#"{
            "actions": [
                { "name": "/actions/Global/in/Move", "type": "vector2" },
                { "name": "/actions/Global/in/Movement", "type": "vector2" }
            ]
        }"#;
        assert_eq!(analyze_actions_json(near_tie).unwrap(), None);
    }

    #[test]
    fn validates_generated_document_before_writing() {
        let sources = vec![BindingSource::single(
            "position",
            "/actions/Global/in/Move".to_owned(),
        )];
        let document = binding_document(
            "steam.app.1",
            "/actions/Global",
            &sources,
            "test",
            "Test",
            0,
        );
        assert!(validate_binding_document(&document, "/actions/Global", &sources).is_ok());
        let mut wrong = document.clone();
        wrong["controller_type"] = json!("vive_controller");
        assert!(validate_binding_document(&wrong, "/actions/Global", &sources).is_err());
        let mut wrong = document;
        wrong["bindings"]["/actions/Global"]["sources"][0]["path"] =
            json!("/user/hand/left/input/thumbstick");
        assert!(validate_binding_document(&wrong, "/actions/Global", &sources).is_err());
    }

    #[test]
    fn removes_stale_generated_entries_and_files_but_not_foreign_files() {
        let root = temp_root("stale");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(
            &resources,
            json!([
                { "app_key": "steam.app.2357570", "binding_url": "auto_steam_app_2357570.json" },
                { "app_key": "steam.app.555", "binding_url": "auto_steam_app_555.json" },
                { "app_key": "steam.app.999", "binding_url": "user_binding.json" }
            ]),
        );
        let stale = resources.join("auto_steam_app_2357570.json");
        fs::write(&stale, b"stale").unwrap();
        let uninstalled = resources.join("auto_steam_app_555.json");
        fs::write(&uninstalled, b"uninstalled").unwrap();
        let games = [game("2357570", "Overwatch 2", "Overwatch", &root)];
        let report = sync_in_dir(&resources, &games);
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        assert!(!stale.exists());
        assert!(!uninstalled.exists());
        let profile: Value =
            serde_json::from_slice(&fs::read(resources.join(PROFILE_FILE)).unwrap()).unwrap();
        let bindings = profile["default_bindings"].as_array().unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0]["binding_url"], "user_binding.json");
        assert!(report.status_for(Some("2357570")).contains("removed"));

        write_profile(
            &resources,
            json!([{ "app_key": "steam.app.2357570", "binding_url": "auto_steam_app_2357570.json" }]),
        );
        let target = root.join("outside.txt");
        fs::write(&target, b"outside").unwrap();
        std::os::unix::fs::symlink(&target, &stale).unwrap();
        let report = sync_in_dir(&resources, &games);
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        let profile: Value =
            serde_json::from_slice(&fs::read(resources.join(PROFILE_FILE)).unwrap()).unwrap();
        assert!(profile["default_bindings"].as_array().unwrap().is_empty());
        assert!(
            fs::symlink_metadata(&stale)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&target).unwrap(), b"outside");
        assert!(
            report
                .status_for(Some("2357570"))
                .contains("left untouched")
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installed_steam_games_synchronize_to_isolated_resources() {
        let games = crate::steam::scan();
        if games.is_empty() {
            return;
        }
        let root = temp_root("installed");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(&resources, json!([]));

        let report = sync_in_dir(&resources, &games);
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        if games.iter().any(|game| game.appid == "438100") {
            let binding: Value = serde_json::from_slice(
                &fs::read(resources.join("auto_steam_app_438100.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(
                binding["bindings"]["/actions/Global"]["sources"][0]["inputs"]["position"]["output"],
                "/actions/Global/in/Move"
            );
        }
        if games.iter().any(|game| game.appid == "611670") {
            let binding: Value = serde_json::from_slice(
                &fs::read(resources.join("auto_steam_app_611670.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(
                binding["bindings"]["/actions/legacy"]["sources"][0]["inputs"]["position"]["output"],
                "/actions/legacy/in/left_axis0_value"
            );
        }
        for appid in ["2357570", "996580"] {
            if games.iter().any(|game| game.appid == appid) {
                assert!(
                    !resources
                        .join(format!("auto_steam_app_{appid}.json"))
                        .exists()
                );
            }
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installed_vrchat_manifest_uses_global_move_when_present() {
        let Ok(home) = std::env::var("HOME") else {
            return;
        };
        let path = Path::new(&home).join(
            ".local/share/Steam/steamapps/common/VRChat/VRChat_Data/StreamingAssets/SteamVR/actions.json",
        );
        let Ok(bytes) = fs::read(path) else {
            return;
        };
        let text = std::str::from_utf8(&bytes).unwrap();
        let movement = analyze_actions_json(text).unwrap().unwrap();
        assert_eq!(movement.action_set, "/actions/Global");
        assert_eq!(movement.action, "/actions/Global/in/Move");
    }

    #[test]
    fn vrmanifest_can_point_to_an_action_manifest() {
        let root = temp_root("vrmanifest");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(&resources, json!([]));
        let install = root.join("ManifestGame");
        fs::create_dir_all(install.join("config")).unwrap();
        fs::write(install.join("config/actions.json"), vrchat_manifest()).unwrap();
        fs::write(
            install.join("game.vrmanifest"),
            r#"{ "action_manifest_path": "config/actions.json" }"#,
        )
        .unwrap();

        let report = sync_in_dir(
            &resources,
            &[game("22222", "Manifest Game", "ManifestGame", &root)],
        );
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        let binding: Value =
            serde_json::from_slice(&fs::read(resources.join("auto_steam_app_22222.json")).unwrap())
                .unwrap();
        assert_eq!(
            binding["bindings"]["/actions/Global"]["sources"][0]["inputs"]["position"]["output"],
            "/actions/Global/in/Move"
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn real_world_manifest_shapes_are_classified_correctly() {
        // Valve's SteamVR Unity example: platformer Move plus vehicle steering.
        let example = r#"{
            "actions": [
                { "name": "/actions/default/in/Teleport", "type": "boolean" },
                { "name": "/actions/platformer/in/Move", "type": "vector2" },
                { "name": "/actions/buggy/in/Steering", "type": "vector2" },
                { "name": "/actions/buggy/in/Throttle", "type": "vector1" }
            ],
            "action_sets": [
                { "name": "/actions/default", "usage": "single" },
                { "name": "/actions/platformer", "usage": "single" },
                { "name": "/actions/buggy", "usage": "single" }
            ]
        }"#;
        let movement = analyze_actions_json(example).unwrap().unwrap();
        assert_eq!(movement.action, "/actions/platformer/in/Move");

        // Kitware VTK: Elevation and Movement are both vector2; only Movement counts.
        let vtk = r#"{
            "actions": [
                { "name": "/actions/vtk/in/Elevation", "type": "vector2" },
                { "name": "/actions/vtk/in/Movement", "type": "vector2" }
            ]
        }"#;
        let movement = analyze_actions_json(vtk).unwrap().unwrap();
        assert_eq!(movement.action, "/actions/vtk/in/Movement");

        // A left stick without a "move" word or label is still locomotion.
        let left_stick = r#"{
            "actions": [
                { "name": "/actions/main/in/left_stick", "type": "vector2" },
                { "name": "/actions/main/in/left_trigger_value", "type": "vector1" },
                { "name": "/actions/main/in/left_grip_force", "type": "vector1" }
            ],
            "action_sets": [{ "name": "/actions/main", "usage": "leftright" }]
        }"#;
        let movement = analyze_actions_json(left_stick).unwrap().unwrap();
        assert_eq!(movement.action, "/actions/main/in/left_stick");

        // A right stick alone is not assumed to be locomotion.
        let right_stick = r#"{
            "actions": [{ "name": "/actions/main/in/right_stick", "type": "vector2" }],
            "action_sets": [{ "name": "/actions/main", "usage": "leftright" }]
        }"#;
        assert_eq!(analyze_actions_json(right_stick).unwrap(), None);

        // Raw input passthrough and vehicle steering stay unbound.
        let raw = r#"{
            "actions": [
                { "name": "/actions/raw/in/ThumbstickAxis", "type": "vector2" },
                { "name": "/actions/buggybuddy/in/Steer", "type": "vector2" }
            ],
            "action_sets": [
                { "name": "/actions/raw", "usage": "single" },
                { "name": "/actions/buggybuddy", "usage": "single" }
            ]
        }"#;
        assert_eq!(analyze_actions_json(raw).unwrap(), None);

        // Unreal Engine emits a complementary scalar pair (MoveForward + MoveRight).
        let unreal = r#"{
            "actions": [
                { "name": "/actions/main/in/MoveForward axis", "type": "vector1" },
                { "name": "/actions/main/in/MoveRight axis", "type": "vector1" },
                { "name": "/actions/main/in/Thumbstick_L_Y axis", "type": "vector1" }
            ],
            "action_sets": [{ "name": "/actions/main", "usage": "leftright" }]
        }"#;
        match analyze_actions_binding(unreal).unwrap() {
            Some(MovementBinding::ScalarPair(pair)) => {
                assert_eq!(pair.x_action, "/actions/main/in/MoveRight axis");
                assert_eq!(pair.y_action, "/actions/main/in/MoveForward axis");
            }
            other => panic!("expected Unreal scalar pair, got {other:?}"),
        }

        // Localization metadata (language_tag, action-set labels) is not an action.
        let localized = r#"{
            "actions": [{ "name": "/actions/standard/in/Stick", "type": "vector2" }],
            "localization": [
                {
                    "language_tag": "ja_JP",
                    "/actions/standard": "Standard",
                    "/actions/standard/in/Stick": "移動"
                }
            ]
        }"#;
        let movement = analyze_actions_json(localized).unwrap().unwrap();
        assert_eq!(movement.label.as_deref(), Some("移動"));
    }

    #[test]
    fn adversarial_manifest_candidates_are_rejected() {
        for manifest in [
            r#"{ "actions": [{ "name": "/actions/ui/in/Axis", "type": "vector2" }], "localization": [{ "language_tag": "en_US", "/actions/ui/in/Axis": "Move" }] }"#,
            r#"{ "actions": [{ "name": "/actions/default/in/SnapTurn", "type": "vector2" }, { "name": "/actions/default/in/TeleportMove", "type": "vector2" }] }"#,
            r#"{ "actions": [{ "name": "/actions/default/in/Scroll", "type": "vector2" }, { "name": "/actions/default/in/Camera", "type": "vector2" }] }"#,
            r#"{ "actions": [{ "name": "/actions/raw/in/LeftStick", "type": "vector2" }] }"#,
            r#"{ "actions": [{ "name": "/actions/default/out/Move", "type": "vector2" }] }"#,
            r#"{ "actions": [{ "name": "/actions/hidden/in/Move", "type": "vector2" }], "action_sets": [{ "name": "/actions/hidden", "usage": "hidden" }] }"#,
            r#"{ "actions": [{ "name": "/actions/default/in/MoveLeft", "type": "vector2" }, { "name": "/actions/default/in/MoveRight", "type": "vector2" }] }"#,
        ] {
            assert_eq!(analyze_actions_json(manifest).unwrap(), None, "{manifest}");
        }
    }

    #[test]
    fn registered_driver_input_directory_is_discovered_from_vrpath() {
        let root = temp_root("vrpath");
        let driver = root.join("katwalk-driver");
        let input = driver.join("resources/input");
        fs::create_dir_all(&input).unwrap();
        write_profile(&input, json!([]));
        let vrpath = root.join("openvrpaths.vrpath");
        fs::write(
            &vrpath,
            serde_json::to_vec(&json!({
                "external_drivers": [
                    "relative/driver",
                    driver.to_string_lossy(),
                    root.join("missing-driver").to_string_lossy()
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            resource_dirs_from_vrpaths(std::slice::from_ref(&vrpath)),
            vec![input]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn manifest_minimum_version_is_written_to_generated_binding() {
        let root = temp_root("version");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(&resources, json!([]));
        let install = root.join("VersionGame");
        fs::create_dir_all(install.join("cfg")).unwrap();
        fs::write(
            install.join("cfg/actions.json"),
            r#"{
                "minimum_required_version": 3,
                "actions": [{ "name": "/actions/Global/in/Move", "type": "vector2" }]
            }"#,
        )
        .unwrap();

        let report = sync_in_dir(
            &resources,
            &[game("33333", "Version Game", "VersionGame", &root)],
        );
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        let binding: Value =
            serde_json::from_slice(&fs::read(resources.join("auto_steam_app_33333.json")).unwrap())
                .unwrap();
        assert_eq!(binding["action_manifest_version"], 3);
        assert_eq!(
            report.tier_for(Some("33333")),
            Some(CompatibilityTier::Automatic)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn compatibility_tiers_are_reported_per_game() {
        let root = temp_root("tiers");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(&resources, json!([]));

        let auto = root.join("AutoGame/cfg");
        fs::create_dir_all(&auto).unwrap();
        fs::write(
            auto.join("actions.json"),
            r#"{ "actions": [{ "name": "/actions/Global/in/Move", "type": "vector2" }] }"#,
        )
        .unwrap();
        let unresolved = root.join("Unresolved/cfg");
        fs::create_dir_all(&unresolved).unwrap();
        fs::write(
            unresolved.join("actions.json"),
            r#"{ "actions": [{ "name": "/actions/Global/in/Rotate", "type": "vector2" }] }"#,
        )
        .unwrap();
        let broken = root.join("Broken/cfg");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("actions.json"), b"{ not json").unwrap();
        fs::create_dir_all(root.join("PlainGame")).unwrap();

        let games = vec![
            game("10000", "Auto Game", "AutoGame", &root),
            game("20000", "Unresolved Game", "Unresolved", &root),
            game("30000", "Broken Game", "Broken", &root),
            game("40000", "Plain Game", "PlainGame", &root),
            game("546560", "Half-Life: Alyx", "Half-Life Alyx", &root),
            game("2357570", "Overwatch 2", "Overwatch", &root),
        ];
        let report = sync_in_dir(&resources, &games);
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        assert_eq!(
            report.tier_for(Some("10000")),
            Some(CompatibilityTier::Automatic)
        );
        assert_eq!(
            report.tier_for(Some("20000")),
            Some(CompatibilityTier::DetectedUnresolved)
        );
        assert_eq!(
            report.tier_for(Some("30000")),
            Some(CompatibilityTier::DetectedUnresolved)
        );
        assert_eq!(
            report.tier_for(Some("40000")),
            Some(CompatibilityTier::LegacyFallback)
        );
        assert_eq!(
            report.tier_for(Some("546560")),
            Some(CompatibilityTier::Profile)
        );
        assert_eq!(
            report.tier_for(Some("2357570")),
            Some(CompatibilityTier::Gamepad)
        );
        // The broken manifest does not stop other games from being processed.
        assert!(resources.join("auto_steam_app_10000.json").exists());
        assert!(!resources.join("auto_steam_app_30000.json").exists());
        assert!(
            report
                .status_for(Some("30000"))
                .contains("could not be analysed")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preserved_user_binding_removes_stale_generated_entry() {
        let root = temp_root("user-wins");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(
            &resources,
            json!([
                { "app_key": "steam.app.12345", "binding_url": "auto_steam_app_12345.json" },
                { "app_key": "steam.app.12345", "binding_url": "my_binding.json" }
            ]),
        );
        let generated = resources.join("auto_steam_app_12345.json");
        fs::write(&generated, b"stale generated").unwrap();
        write_binding(&resources, "my_binding.json", "katwalk_treadmill");
        fs::create_dir_all(root.join("Game")).unwrap();

        let report = sync_in_dir(&resources, &[game("12345", "Game", "Game", &root)]);
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        assert!(!generated.exists());
        let profile: Value =
            serde_json::from_slice(&fs::read(resources.join(PROFILE_FILE)).unwrap()).unwrap();
        let bindings = profile["default_bindings"].as_array().unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0]["binding_url"], "my_binding.json");
        assert_eq!(
            report.tier_for(Some("12345")),
            Some(CompatibilityTier::Profile)
        );
        assert!(report.status_for(Some("12345")).contains("existing"));
        assert!(report.status_for(Some("12345")).contains("removed"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn coexisting_non_treadmill_binding_is_preserved_and_treadmill_binding_added() {
        let root = temp_root("coexist");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(
            &resources,
            json!([
                { "app_key": "steam.app.12345", "binding_url": "custom_oculus_touch.json" },
                { "app_key": "steam.app.12345", "binding_url": "custom_knuckles.json" },
                { "app_key": "steam.app.12345", "binding_url": "custom_vive.json" }
            ]),
        );
        let custom_files = [
            ("custom_oculus_touch.json", "oculus_touch"),
            ("custom_knuckles.json", "knuckles"),
            ("custom_vive.json", "vive_controller"),
        ];
        let mut original_bytes = Vec::new();
        for (name, controller_type) in custom_files {
            let bytes = serde_json::to_vec_pretty(&json!({
                "controller_type": controller_type,
                "name": name,
                "bindings": { "/actions/Global": { "sources": [] } },
            }))
            .unwrap();
            fs::write(resources.join(name), &bytes).unwrap();
            original_bytes.push(bytes);
        }
        fs::create_dir_all(root.join("Game/cfg")).unwrap();
        fs::write(root.join("Game/cfg/actions.json"), vrchat_manifest()).unwrap();
        let games = vec![game("12345", "Game", "Game", &root)];

        let report = sync_in_dir(&resources, &games);
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        assert_eq!(
            report.tier_for(Some("12345")),
            Some(CompatibilityTier::Automatic)
        );
        let status = report.status_for(Some("12345"));
        assert!(status.contains("existing"), "{status}");
        assert!(status.contains("preserved"), "{status}");
        for ((name, _), bytes) in custom_files.iter().zip(original_bytes.iter()) {
            assert_eq!(fs::read(resources.join(name)).unwrap(), *bytes);
        }
        let generated: Value =
            serde_json::from_slice(&fs::read(resources.join("auto_steam_app_12345.json")).unwrap())
                .unwrap();
        assert_eq!(generated["controller_type"], "katwalk_treadmill");
        assert_eq!(
            generated["bindings"]["/actions/Global"]["sources"][0]["inputs"]["position"]["output"],
            "/actions/Global/in/Move"
        );

        let profile: Value =
            serde_json::from_slice(&fs::read(resources.join(PROFILE_FILE)).unwrap()).unwrap();
        let urls: Vec<&str> = profile["default_bindings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["app_key"] == "steam.app.12345")
            .filter_map(|entry| entry["binding_url"].as_str())
            .collect();
        assert_eq!(
            urls,
            [
                "custom_oculus_touch.json",
                "custom_knuckles.json",
                "custom_vive.json",
                "auto_steam_app_12345.json"
            ]
        );

        let second = sync_in_dir(&resources, &games);
        assert!(second.errors().is_empty(), "{:?}", second.errors());
        assert!(second.summary.contains("0 generated/updated"));
        let profile_again: Value =
            serde_json::from_slice(&fs::read(resources.join(PROFILE_FILE)).unwrap()).unwrap();
        assert_eq!(profile_again, profile);
        for ((name, _), bytes) in custom_files.iter().zip(original_bytes.iter()) {
            assert_eq!(fs::read(resources.join(name)).unwrap(), *bytes);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paired_unreal_scalar_actions_generate_scalar_joystick_binding() {
        let root = temp_root("unreal-pair");
        let resources = root.join("input");
        fs::create_dir_all(&resources).unwrap();
        write_profile(&resources, json!([]));
        let manifest = r#"{
            "actions": [
                { "name": "/actions/main/in/MoveForward axis", "type": "vector1" },
                { "name": "/actions/main/in/MoveRight axis", "type": "vector1" },
                { "name": "/actions/main/in/WalkForward axis", "type": "vector1" },
                { "name": "/actions/main/in/WalkRight axis", "type": "vector1" },
                { "name": "/actions/main/in/Thumbstick_L_Y axis", "type": "vector1" },
                { "name": "/actions/main/in/Thumbstick_R_Y axis", "type": "vector1" },
                { "name": "/actions/main/in/pinch axis", "type": "vector1" },
                { "name": "/actions/main/in/Turn axis", "type": "vector1" }
            ],
            "action_sets": [{ "name": "/actions/main", "usage": "leftright" }]
        }"#;
        fs::create_dir_all(root.join("UnrealGame/cfg")).unwrap();
        fs::write(root.join("UnrealGame/cfg/actions.json"), manifest).unwrap();
        let games = vec![game("77777", "Unreal Game", "UnrealGame", &root)];

        let report = sync_in_dir(&resources, &games);
        assert!(report.errors().is_empty(), "{:?}", report.errors());
        assert_eq!(
            report.tier_for(Some("77777")),
            Some(CompatibilityTier::Automatic)
        );
        let status = report.status_for(Some("77777"));
        assert!(status.contains("paired scalar"), "{status}");
        let generated: Value =
            serde_json::from_slice(&fs::read(resources.join("auto_steam_app_77777.json")).unwrap())
                .unwrap();
        let sources = generated["bindings"]["/actions/main"]["sources"]
            .as_array()
            .unwrap();
        assert_eq!(sources.len(), 2);
        for source in sources {
            assert_eq!(source["path"], "/user/treadmill/input/joystick");
            assert_eq!(source["mode"], "joystick");
        }
        assert_eq!(
            sources[0]["inputs"]["position_x"]["output"],
            "/actions/main/in/MoveRight axis"
        );
        assert_eq!(
            sources[1]["inputs"]["position_y"]["output"],
            "/actions/main/in/MoveForward axis"
        );
        let expected = vec![
            BindingSource::single("position_x", "/actions/main/in/MoveRight axis".to_owned()),
            BindingSource::single("position_y", "/actions/main/in/MoveForward axis".to_owned()),
        ];
        assert!(validate_binding_document(&generated, "/actions/main", &expected).is_ok());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scalar_pairs_reject_inverting_or_ambiguous_actions() {
        let binding = |actions: &str| {
            analyze_actions_binding(&format!(
                r#"{{ "actions": [{actions}], "action_sets": [{{ "name": "/actions/main", "usage": "leftright" }}] }}"#
            ))
            .unwrap()
        };
        let vector1 = |path: &str| format!(r#"{{ "name": "{path}", "type": "vector1" }}"#);

        // Left/backward actions can invert positive stick axes and are never
        // chosen for a pair, even when a positive pair is also present.
        let accepted = binding(&format!(
            "{}, {}, {}",
            vector1("/actions/main/in/MoveRight axis"),
            vector1("/actions/main/in/MoveLeft axis"),
            vector1("/actions/main/in/MoveForward axis")
        ));
        match accepted {
            Some(MovementBinding::ScalarPair(pair)) => {
                assert_eq!(pair.x_action, "/actions/main/in/MoveRight axis");
                assert_eq!(pair.y_action, "/actions/main/in/MoveForward axis");
            }
            other => panic!("expected positive pair, got {other:?}"),
        }
        let accepted = binding(&format!(
            "{}, {}, {}",
            vector1("/actions/main/in/MoveRight axis"),
            vector1("/actions/main/in/MoveForward axis"),
            vector1("/actions/main/in/MoveBack axis")
        ));
        match accepted {
            Some(MovementBinding::ScalarPair(pair)) => {
                assert_eq!(pair.x_action, "/actions/main/in/MoveRight axis");
                assert_eq!(pair.y_action, "/actions/main/in/MoveForward axis");
            }
            other => panic!("expected positive pair, got {other:?}"),
        }
        // An inverting axis alone is not paired.
        let rejection = binding(&format!(
            "{}, {}",
            vector1("/actions/main/in/MoveLeft axis"),
            vector1("/actions/main/in/MoveForward axis")
        ));
        assert!(!matches!(rejection, Some(MovementBinding::ScalarPair(_))));

        // Different verbs (Move vs Walk) are not paired.
        let rejection = binding(&format!(
            "{}, {}",
            vector1("/actions/main/in/MoveRight axis"),
            vector1("/actions/main/in/WalkForward axis")
        ));
        assert!(!matches!(rejection, Some(MovementBinding::ScalarPair(_))));

        // Equal-confidence alternatives are ambiguous, not guessed.
        let rejection = binding(&format!(
            "{}, {}, {}, {}",
            vector1("/actions/main/in/MoveRight axis"),
            vector1("/actions/main/in/MoveRightAlt axis"),
            vector1("/actions/main/in/MoveForward axis"),
            vector1("/actions/main/in/MoveForwardAlt axis")
        ));
        assert!(!matches!(rejection, Some(MovementBinding::ScalarPair(_))));

        // A clear pair wins, and axis-suffix names work for scalar actions.
        let accepted = binding(&format!(
            "{}, {}",
            vector1("/actions/main/in/Move_X"),
            vector1("/actions/main/in/Move_Y")
        ));
        match accepted {
            Some(MovementBinding::ScalarPair(pair)) => {
                assert_eq!(pair.x_action, "/actions/main/in/Move_X");
                assert_eq!(pair.y_action, "/actions/main/in/Move_Y");
            }
            other => panic!("expected scalar pair, got {other:?}"),
        }
    }
}

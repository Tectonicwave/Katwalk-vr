use serde::Deserialize;
use std::fs::OpenOptions;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_PROFILE_FILE_BYTES: usize = 256 * 1024;
const PROFILE_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamepadSupport {
    Supported,
    Unsupported,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingStrategy {
    Manifest,
    Explicit {
        action_set: &'static str,
        action: &'static str,
    },
    Legacy,
    None,
}

/// What the compatibility layer can actually establish offline. Runtime
/// loading and in-game motion are separate checks that this tool never infers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompatibilityTier {
    /// Generic manifest analysis found a safe movement action and generated a binding.
    Automatic,
    /// A catalogue or external profile supplied the mapping.
    Profile,
    /// The game was identified but no safe movement action could be chosen.
    DetectedUnresolved,
    /// No manifest was found; an unverified legacy left-axis binding was generated.
    LegacyFallback,
    /// A catalogued flat-screen game that uses the virtual gamepad route.
    Gamepad,
}

impl CompatibilityTier {
    pub const ALL: [Self; 5] = [
        Self::Automatic,
        Self::Profile,
        Self::DetectedUnresolved,
        Self::LegacyFallback,
        Self::Gamepad,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatically compatible",
            Self::Profile => "Profile compatible",
            Self::DetectedUnresolved => "Detected, unresolved",
            Self::LegacyFallback => "Unverified legacy fallback",
            Self::Gamepad => "Gamepad compatible",
        }
    }

    /// Compact label for library rows. The full label is shown in tooltips
    /// and in the Movement output card.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Automatic => "Auto",
            Self::Profile => "Profile",
            Self::DetectedUnresolved => "Needs setup",
            Self::LegacyFallback => "Legacy fallback",
            Self::Gamepad => "Gamepad",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CompatibilityEntry {
    pub appid: &'static str,
    pub name: &'static str,
    pub gamepad: GamepadSupport,
    pub binding: BindingStrategy,
    pub note: &'static str,
}

const LEGACY: BindingStrategy = BindingStrategy::Legacy;
const NO_BINDING: BindingStrategy = BindingStrategy::None;

const ENTRIES: &[CompatibilityEntry] = &[
    CompatibilityEntry {
        appid: "438100",
        name: "VRChat",
        gamepad: GamepadSupport::Unsupported,
        binding: BindingStrategy::Explicit {
            action_set: "/actions/Global",
            action: "/actions/Global/in/Move",
        },
        note: "SteamVR action manifest exposes Global/Move; hand controllers keep their bindings.",
    },
    CompatibilityEntry {
        appid: "611670",
        name: "The Elder Scrolls V: Skyrim VR",
        gamepad: GamepadSupport::Unsupported,
        binding: LEGACY,
        note: "SteamVR locomotion uses the legacy left-axis action.",
    },
    CompatibilityEntry {
        appid: "546560",
        name: "Half-Life: Alyx",
        gamepad: GamepadSupport::Unsupported,
        binding: BindingStrategy::Explicit {
            action_set: "/actions/move",
            action: "/actions/move/in/teleportturn",
        },
        note: "Half-Life: Alyx exposes locomotion through its move action set.",
    },
    CompatibilityEntry {
        appid: "650000",
        name: "DOOM VFR",
        gamepad: GamepadSupport::Unsupported,
        binding: LEGACY,
        note: "Legacy left-axis movement binding.",
    },
    CompatibilityEntry {
        appid: "2357570",
        name: "Overwatch 2",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
    CompatibilityEntry {
        appid: "996580",
        name: "Spyro Reignited Trilogy",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
    CompatibilityEntry {
        appid: "620",
        name: "Portal 2",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
    CompatibilityEntry {
        appid: "413150",
        name: "Stardew Valley",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
    CompatibilityEntry {
        appid: "367520",
        name: "Hollow Knight",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
    CompatibilityEntry {
        appid: "504230",
        name: "Celeste",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
    CompatibilityEntry {
        appid: "1145360",
        name: "Hades",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
    CompatibilityEntry {
        appid: "632360",
        name: "Risk of Rain 2",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
    CompatibilityEntry {
        appid: "275850",
        name: "No Man's Sky",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
    CompatibilityEntry {
        appid: "105600",
        name: "Terraria",
        gamepad: GamepadSupport::Supported,
        binding: NO_BINDING,
        note: "Catalogued flat-screen game with gamepad input.",
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedBinding {
    Manifest,
    Explicit { action_set: String, action: String },
    Legacy,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedEntry {
    pub name: String,
    pub gamepad: GamepadSupport,
    pub binding: ResolvedBinding,
    pub note: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalProfile {
    appid: String,
    name: String,
    #[serde(default)]
    gamepad: GamepadSupport,
    #[serde(default)]
    binding: ExternalBinding,
    #[serde(default)]
    note: String,
    #[serde(default = "default_profile_revision")]
    profile_revision: String,
    #[serde(default)]
    tested_build: Option<String>,
}

fn default_profile_revision() -> String {
    "1".to_owned()
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ExternalBinding {
    #[default]
    Manifest,
    Legacy,
    #[serde(rename = "none")]
    NoBinding,
    Explicit {
        action_set: String,
        action: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalProfileFile {
    schema_version: u32,
    profiles: Vec<ExternalProfile>,
}

impl ExternalProfile {
    fn resolve(&self) -> ResolvedEntry {
        let binding = match &self.binding {
            ExternalBinding::Manifest => ResolvedBinding::Manifest,
            ExternalBinding::Legacy => ResolvedBinding::Legacy,
            ExternalBinding::NoBinding => ResolvedBinding::None,
            ExternalBinding::Explicit { action_set, action } => ResolvedBinding::Explicit {
                action_set: action_set.clone(),
                action: action.clone(),
            },
        };
        ResolvedEntry {
            name: self.name.clone(),
            gamepad: self.gamepad,
            binding,
            note: self.note.clone(),
        }
    }
}

fn load_profiles_from(directories: &[PathBuf]) -> Vec<ExternalProfile> {
    let mut profiles = Vec::new();
    for directory in directories {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        let mut files = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
            })
            .collect::<Vec<_>>();
        files.sort();
        for path in files {
            match load_profile_file(&path) {
                Ok(mut entries) => profiles.append(&mut entries),
                Err(error) => {
                    eprintln!("Ignoring compatibility profile {}: {error}", path.display())
                }
            }
        }
    }
    profiles
}

fn external_profiles() -> &'static [ExternalProfile] {
    static PROFILES: OnceLock<Vec<ExternalProfile>> = OnceLock::new();
    PROFILES
        .get_or_init(|| load_profiles_from(&profile_directories()))
        .as_slice()
}

fn profile_directories() -> Vec<PathBuf> {
    if let Some(directory) = std::env::var_os("KATWALK_COMPATIBILITY_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return vec![directory];
    }
    let mut directories = Vec::new();
    if let Some(resources) = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(|root| root.join("openvr-driver/katwalk/resources/input/compatibility"))
    {
        directories.push(resources);
    }
    if let Some(config) = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    {
        directories.push(config.join("katwalk/compatibility"));
    }
    directories
}

fn load_profile_file(path: &Path) -> Result<Vec<ExternalProfile>, String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|error| format!("cannot open: {error}"))?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    let trusted_owner = metadata.uid() == crate::secure_fs::effective_uid() || metadata.uid() == 0;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || !trusted_owner
        || metadata.mode() & 0o022 != 0
    {
        return Err("file must be a non-writable regular profile file".into());
    }
    let bytes = crate::secure_fs::read_bounded(file, MAX_PROFILE_FILE_BYTES)
        .map_err(|error| error.to_string())?;
    let text = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    parse_profile_file(text)
}

fn parse_profile_file(text: &str) -> Result<Vec<ExternalProfile>, String> {
    let file: ExternalProfileFile =
        serde_json::from_str(text).map_err(|error| format!("invalid JSON schema: {error}"))?;
    if file.schema_version != PROFILE_SCHEMA_VERSION {
        return Err(format!(
            "unsupported schema_version {} (expected {PROFILE_SCHEMA_VERSION})",
            file.schema_version
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for profile in &file.profiles {
        if profile.appid.is_empty()
            || profile.appid.len() > 64
            || !profile
                .appid
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':'))
        {
            return Err("appid must contain only letters, digits, '-', '_' or ':'".into());
        }
        if !seen.insert(profile.appid.as_str()) {
            return Err(format!("duplicate profile for appid {}", profile.appid));
        }
        if profile.name.trim().is_empty() || profile.name.len() > 128 {
            return Err(format!("invalid name for appid {}", profile.appid));
        }
        if profile.note.len() > 512 {
            return Err(format!("note is too long for appid {}", profile.appid));
        }
        if profile.profile_revision.trim().is_empty() || profile.profile_revision.len() > 64 {
            return Err(format!(
                "invalid profile_revision for appid {}",
                profile.appid
            ));
        }
        if profile
            .tested_build
            .as_ref()
            .is_some_and(|build| build.trim().is_empty() || build.len() > 128)
        {
            return Err(format!("invalid tested_build for appid {}", profile.appid));
        }
        if let ExternalBinding::Explicit { action_set, action } = &profile.binding {
            let valid_set = |path: &str| {
                path.starts_with("/actions/")
                    && path.len() <= 256
                    && !path.contains(char::is_whitespace)
            };
            // Action names can contain spaces (Unreal emits `MoveForward axis`).
            let valid_action = |path: &str| {
                path.starts_with("/actions/")
                    && path.len() <= 512
                    && !path.chars().any(char::is_control)
                    && path
                        .strip_prefix("/actions/")
                        .and_then(|tail| tail.split_once("/in/"))
                        .is_some_and(|(set, name)| {
                            !set.is_empty()
                                && !set.contains(char::is_whitespace)
                                && !name.trim().is_empty()
                        })
            };
            if !valid_set(action_set) || !valid_action(action) {
                return Err(format!(
                    "explicit binding needs valid /actions/.../in/... paths for appid {}",
                    profile.appid
                ));
            }
        }
    }
    Ok(file.profiles)
}

fn external_entry(appid: &str) -> Option<&'static ExternalProfile> {
    external_profiles()
        .iter()
        .rev()
        .find(|profile| profile.appid == appid)
}

pub fn resolve(appid: &str) -> Option<ResolvedEntry> {
    if let Some(profile) = external_entry(appid) {
        return Some(profile.resolve());
    }
    lookup(appid).map(|entry| {
        let binding = match entry.binding {
            BindingStrategy::Manifest => ResolvedBinding::Manifest,
            BindingStrategy::Explicit { action_set, action } => ResolvedBinding::Explicit {
                action_set: action_set.to_owned(),
                action: action.to_owned(),
            },
            BindingStrategy::Legacy => ResolvedBinding::Legacy,
            BindingStrategy::None => ResolvedBinding::None,
        };
        ResolvedEntry {
            name: entry.name.to_owned(),
            gamepad: entry.gamepad,
            binding,
            note: entry.note.to_owned(),
        }
    })
}

pub fn lookup(appid: &str) -> Option<&'static CompatibilityEntry> {
    ENTRIES.iter().find(|entry| entry.appid == appid)
}

pub fn gamepad_support(appid: Option<&str>) -> GamepadSupport {
    let Some(appid) = appid else {
        return GamepadSupport::Unknown;
    };
    if let Some(profile) = external_entry(appid) {
        return profile.gamepad;
    }
    lookup(appid).map_or(GamepadSupport::Unknown, |entry| entry.gamepad)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_file() -> &'static str {
        r#"{
            "schema_version": 1,
            "profiles": [{
                "appid": "12345",
                "name": "Community VR Game",
                "gamepad": "unsupported",
                "binding": { "type": "explicit", "action_set": "/actions/gameplay", "action": "/actions/gameplay/in/Move" },
                "note": "Community-verified manifest action.",
                "profile_revision": "2026-01",
                "tested_build": "build 42"
            }]
        }"#
    }

    #[test]
    fn compatibility_tiers_have_clear_short_and_full_labels() {
        for tier in CompatibilityTier::ALL {
            assert!(!tier.label().is_empty());
            assert!(!tier.short_label().is_empty());
        }
        assert!(
            !CompatibilityTier::DetectedUnresolved
                .label()
                .contains("compatible")
        );
        assert!(
            !CompatibilityTier::LegacyFallback
                .label()
                .contains("compatible")
        );
    }

    #[test]
    fn parses_versioned_community_profile() {
        let profiles = parse_profile_file(valid_file()).unwrap();
        assert_eq!(profiles.len(), 1);
        let resolved = profiles[0].resolve();
        assert_eq!(resolved.name, "Community VR Game");
        assert_eq!(resolved.gamepad, GamepadSupport::Unsupported);
        assert_eq!(
            resolved.binding,
            ResolvedBinding::Explicit {
                action_set: "/actions/gameplay".into(),
                action: "/actions/gameplay/in/Move".into(),
            }
        );
        let gamepad = r#"{
            "schema_version": 1,
            "profiles": [{ "appid": "999", "name": "Flat Game", "gamepad": "supported", "binding": { "type": "none" } }]
        }"#;
        let profile = parse_profile_file(gamepad).unwrap().remove(0);
        assert_eq!(profile.gamepad, GamepadSupport::Supported);
        assert_eq!(profile.resolve().binding, ResolvedBinding::None);
    }

    #[test]
    fn invalid_profile_file_does_not_block_valid_profiles() {
        let root = std::env::temp_dir().join(format!(
            "katwalk-compat-profiles-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a-broken.json"), b"{ not json").unwrap();
        std::fs::write(
            root.join("b-good.json"),
            r#"{ "schema_version": 1, "profiles": [
                { "appid": "12345", "name": "Community VR Game", "gamepad": "unsupported" }
            ] }"#,
        )
        .unwrap();

        let profiles = load_profiles_from(std::slice::from_ref(&root));
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].appid, "12345");

        // User directory loaded later overrides an earlier entry with the same appid.
        let user = root.join("user");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(
            user.join("override.json"),
            r#"{ "schema_version": 1, "profiles": [
                { "appid": "12345", "name": "Updated VR Game", "gamepad": "unsupported", "binding": { "type": "legacy" }, "profile_revision": "2" }
            ] }"#,
        )
        .unwrap();
        let combined = load_profiles_from(&[root.clone(), user]);
        assert_eq!(combined.len(), 2);
        assert_eq!(combined.last().unwrap().name, "Updated VR Game");
        assert_eq!(
            combined.last().unwrap().resolve().binding,
            ResolvedBinding::Legacy
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rejects_unsupported_or_unsafe_profiles() {
        for (text, expected) in [
            (
                r#"{ "schema_version": 2, "profiles": [] }"#,
                "unsupported schema_version",
            ),
            (
                r#"{ "schema_version": 1, "profiles": [{ "appid": "../bad", "name": "Bad" }] }"#,
                "appid must contain",
            ),
            (
                r#"{ "schema_version": 1, "profiles": [{ "appid": "1", "name": "A", "binding": { "type": "explicit", "action_set": "/wrong", "action": "/actions/a/in/Move" } }] }"#,
                "explicit binding needs",
            ),
            (
                r#"{ "schema_version": 1, "profiles": [{ "appid": "1", "name": "A", "binding": { "type": "command", "value": "x" } }] }"#,
                "invalid JSON schema",
            ),
            (
                r#"{ "schema_version": 1, "profiles": [{ "appid": "1", "name": "A", "unknown": true }] }"#,
                "invalid JSON schema",
            ),
            (
                r#"{ "schema_version": 1, "profiles": [{ "appid": "1", "name": "A" }, { "appid": "1", "name": "B" }] }"#,
                "duplicate profile",
            ),
        ] {
            let error = parse_profile_file(text).unwrap_err();
            assert!(
                error.contains(expected),
                "{error:?} did not contain {expected:?}"
            );
        }
    }
}

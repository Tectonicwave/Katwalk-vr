pub mod bindings;
pub mod compatibility;

use crate::steam::Game;
use compatibility::GamepadSupport;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

pub const GAMEPAD_ROUTE_FLAG: u32 = 1u32 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputMode {
    Vr,
    Gamepad,
}

impl OutputMode {
    pub fn route_flags(self) -> u32 {
        match self {
            Self::Vr => 0,
            Self::Gamepad => GAMEPAD_ROUTE_FLAG,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Vr => "VR",
            Self::Gamepad => "Gamepad",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputSelection {
    Automatic,
    Fixed(OutputMode),
}

impl OutputSelection {
    pub fn from_value(value: Option<&str>) -> Result<Self, &'static str> {
        match value {
            Some("auto") => Ok(Self::Automatic),
            Some("vr") => Ok(Self::Fixed(OutputMode::Vr)),
            Some("gamepad") => Ok(Self::Fixed(OutputMode::Gamepad)),
            _ => Err("invalid KATWALK_OUTPUT_MODE"),
        }
    }

    pub fn from_env() -> Result<Self, &'static str> {
        match std::env::var("KATWALK_OUTPUT_MODE") {
            Ok(value) => Self::from_value(Some(value.as_str())),
            Err(std::env::VarError::NotPresent) => Ok(Self::Automatic),
            Err(std::env::VarError::NotUnicode(_)) => Err("invalid KATWALK_OUTPUT_MODE"),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "auto",
            Self::Fixed(mode) => mode.label(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub game_active: bool,
    pub game_process: bool,
    pub vr_api: bool,
    pub vr_runtime: bool,
    pub gamepad: GamepadSupport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveCustom {
    pub id: String,
    pub name: String,
    pub executable: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendDecision {
    pub selection: OutputSelection,
    pub route: OutputMode,
    pub reason: &'static str,
}

impl BackendDecision {
    pub fn idle(selection: OutputSelection) -> Self {
        match selection {
            OutputSelection::Fixed(route) => Self {
                selection,
                route,
                reason: "Explicit launcher override",
            },
            OutputSelection::Automatic => Self {
                selection,
                route: OutputMode::Vr,
                reason: "No game running; VR output ready",
            },
        }
    }
}

pub fn decide(selection: OutputSelection, activity: Activity) -> BackendDecision {
    if let OutputSelection::Fixed(route) = selection {
        return BackendDecision {
            selection,
            route,
            reason: "Explicit launcher override",
        };
    }

    if !activity.game_active {
        return BackendDecision::idle(selection);
    }

    let (route, reason) = if activity.vr_api {
        (OutputMode::Vr, "Active VR input API detected")
    } else if activity.game_process {
        match activity.gamepad {
            GamepadSupport::Supported => (
                OutputMode::Gamepad,
                "Catalogued gamepad game; virtual gamepad fallback active",
            ),
            GamepadSupport::Unsupported => (
                OutputMode::Vr,
                "Catalogue marks this game VR-only; movement waits for VR API evidence",
            ),
            GamepadSupport::Unknown => (
                OutputMode::Vr,
                "Unverified game process; movement stays neutral until VR API evidence",
            ),
        }
    } else if activity.vr_runtime {
        (
            OutputMode::Vr,
            "VR runtime active; game process was not identifiable",
        )
    } else if activity.gamepad == GamepadSupport::Supported {
        (
            OutputMode::Gamepad,
            "Catalogued gamepad profile; virtual gamepad fallback active",
        )
    } else {
        (
            OutputMode::Vr,
            "No VR API, runtime or verified gamepad profile detected; movement stays neutral",
        )
    };

    BackendDecision {
        selection,
        route,
        reason,
    }
}

pub fn observe(appid: Option<&str>, custom: Option<&ActiveCustom>, games: &[Game]) -> Activity {
    // Custom ids ("custom:...") never carry Steam environment identity.
    let steam_appid = appid.filter(|id| !id.starts_with("custom:"));
    let mut activity = Activity {
        game_active: appid.is_some() || custom.is_some(),
        gamepad: compatibility::gamepad_support(steam_appid),
        ..Activity::default()
    };
    if appid.is_none() && custom.is_none() {
        return activity;
    }
    let install = steam_appid
        .and_then(|appid| games.iter().find(|game| game.appid == appid))
        .map(|game| game.library.join(&game.install_dir));

    let Ok(entries) = fs::read_dir("/proc") else {
        return activity;
    };
    let mut other_vr_api = false;

    for entry in entries.flatten() {
        let pid = entry.file_name();
        let Some(pid) = pid
            .to_str()
            .filter(|pid| !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()))
        else {
            continue;
        };

        let proc_dir = entry.path();
        let comm = fs::read_to_string(proc_dir.join("comm")).unwrap_or_default();
        let comm = comm.trim();
        if is_runtime_name(comm) {
            activity.vr_runtime = true;
            continue;
        }
        if is_katwalk_process(comm) || pid == std::process::id().to_string() {
            continue;
        }

        let matches_game = steam_appid
            .is_some_and(|appid| process_matches_game(&proc_dir, appid, install.as_deref()))
            || custom
                .is_some_and(|custom| process_matches_executable(&proc_dir, &custom.executable));
        if matches_game {
            activity.game_process = true;
            if process_loads_vr_api(&proc_dir) {
                activity.vr_api = true;
            }
        } else if !other_vr_api && process_loads_vr_api(&proc_dir) {
            other_vr_api = true;
        }
    }

    if !activity.game_process {
        activity.vr_api = other_vr_api;
    }
    activity
}

fn is_katwalk_process(name: &str) -> bool {
    matches!(
        name,
        "katwalk-ui" | "katwalk-overlay" | "katwalk-gamepad" | "katwalk-daemon"
    )
}

fn is_runtime_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("vrserver")
        || name == "vrmonitor"
        || name == "vrdashboard"
        || name == "vrcompositor"
        || name == "vrwebhelper"
        || name == "monado-service"
        || name == "wivrn-server"
        || name == "wivrn"
        || name == "xrservice"
        || name == "alvr_server"
        || name == "stardust-xr"
}

fn process_matches_game(proc_dir: &Path, appid: &str, install: Option<&Path>) -> bool {
    let environ = fs::read(proc_dir.join("environ")).unwrap_or_default();
    if environ.split(|byte| *byte == 0).any(|field| {
        let Some(separator) = field.iter().position(|byte| *byte == b'=') else {
            return false;
        };
        let (key, value) = (&field[..separator], &field[separator + 1..]);
        matches!(key, b"SteamAppId" | b"SteamGameId" | b"STEAM_COMPAT_APP_ID")
            && value == appid.as_bytes()
    }) {
        return true;
    }

    install.is_some_and(|root| {
        fs::read_link(proc_dir.join("exe"))
            .ok()
            .is_some_and(|exe| exe.starts_with(root))
    })
}

fn process_matches_executable(proc_dir: &Path, executable: &Path) -> bool {
    let exe = fs::read_link(proc_dir.join("exe")).ok();
    let args = fs::read(proc_dir.join("cmdline"))
        .map(|raw| {
            raw.split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(|part| PathBuf::from(String::from_utf8_lossy(part).into_owned()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    custom_executable_score(exe.as_deref(), &args, executable) > 0
}

/// True for executables that commonly launch another program passed as an
/// argument (interpreters, Wine and shells).
pub fn is_game_loader(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "wine"
        || name == "wine64"
        || name == "wine-preloader"
        || name == "wine64-preloader"
        || name == "mono"
        || name == "dotnet"
        || name == "java"
        || matches!(name.as_str(), "sh" | "bash")
        || name.starts_with("python")
}

/// Score how strongly a process identifies a configured custom executable.
/// Only the executable path or argv[0] counts, plus the script/Wine target
/// argument when the launcher is a known loader. Arbitrary command-line text
/// (for example a document path) never matches.
pub fn custom_executable_score(process_exe: Option<&Path>, args: &[PathBuf], target: &Path) -> u32 {
    let path_score = |candidate: &Path| -> u32 {
        if candidate == target {
            100
        } else if candidate
            .file_name()
            .is_some_and(|name| target.file_name().is_some_and(|wanted| name == wanted))
        {
            if candidate.components().count() > 1 {
                80
            } else {
                60
            }
        } else {
            0
        }
    };
    let mut score = process_exe
        .map_or(0, path_score)
        .max(args.first().map_or(0, |candidate| path_score(candidate)));
    let loader = process_exe
        .and_then(Path::file_name)
        .or_else(|| args.first().and_then(|arg| arg.file_name()))
        .and_then(|name| name.to_str())
        .is_some_and(is_game_loader);
    let target_name = target.file_name();
    for arg in args.iter().skip(1) {
        if !loader {
            continue;
        }
        if arg == target {
            score = score.max(55);
            continue;
        }
        // Wine commonly reports the Windows executable as Z:\\home\\...\\Game.exe.
        let normalized = if arg.to_string_lossy().contains('\\') {
            let text = arg.to_string_lossy();
            let bytes = text.as_bytes();
            if bytes.len() > 3
                && bytes[0].eq_ignore_ascii_case(&b'Z')
                && bytes[1] == b':'
                && matches!(bytes[2], b'\\' | b'/')
            {
                Some(PathBuf::from(format!("/{}", text[3..].replace('\\', "/"))))
            } else {
                None
            }
        } else {
            None
        };
        if normalized.as_deref() == Some(target)
            || arg
                .file_name()
                .is_some_and(|name| Some(name) == target_name)
            || normalized
                .as_deref()
                .and_then(Path::file_name)
                .is_some_and(|name| Some(name) == target_name)
        {
            score = score.max(45);
        }
    }
    score
}

fn process_loads_vr_api(proc_dir: &Path) -> bool {
    let Ok(maps) = fs::read_to_string(proc_dir.join("maps")) else {
        return false;
    };
    maps.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains("openvr_api") || lower.contains("openxr_loader")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_PROC: AtomicU64 = AtomicU64::new(0);

    fn proc_fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "katwalk-backend-{name}-{}-{}",
            std::process::id(),
            NEXT_PROC.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn process_matching_uses_steam_environment_install_path_or_custom_command() {
        let dir = proc_fixture("match");
        fs::write(
            dir.join("environ"),
            b"PATH=/usr/bin\0SteamAppId=438100\0SteamGameId=438100\0",
        )
        .unwrap();
        assert!(process_matches_game(&dir, "438100", None));
        assert!(!process_matches_game(&dir, "611670", None));

        fs::write(
            dir.join("cmdline"),
            b"/opt/Games/FlatGame.exe\0--fullscreen\0",
        )
        .unwrap();
        let custom = ActiveCustom {
            id: "custom:flatgame".into(),
            name: "Flat Game".into(),
            executable: PathBuf::from("/opt/Games/FlatGame.exe"),
        };
        assert!(process_matches_executable(&dir, &custom.executable));
        assert!(!process_matches_executable(
            &dir,
            Path::new("/opt/Games/Other.exe")
        ));

        std::os::unix::fs::symlink("/games/install/bin/game", dir.join("exe")).unwrap();
        assert!(process_matches_game(
            &dir,
            "1",
            Some(Path::new("/games/install"))
        ));
        assert!(!process_matches_game(
            &dir,
            "1",
            Some(Path::new("/games/other"))
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn custom_process_matching_only_uses_executable_or_loader_arguments() {
        let dir = proc_fixture("custom-strict");
        let target = Path::new("/opt/Games/FlatGame.exe");

        // A document or URL that merely mentions the executable must not match.
        fs::write(
            dir.join("cmdline"),
            b"/usr/bin/firefox\0/opt/Games/FlatGame.exe\0",
        )
        .unwrap();
        assert!(!process_matches_executable(&dir, target));

        // argv[0] is the executable itself.
        fs::write(
            dir.join("cmdline"),
            b"/opt/Games/FlatGame.exe\0--fullscreen\0",
        )
        .unwrap();
        assert!(process_matches_executable(&dir, target));

        // Known loaders may receive the target as a later argument.
        fs::write(
            dir.join("cmdline"),
            b"/usr/bin/python3\0/opt/Games/FlatGame.exe\0",
        )
        .unwrap();
        assert!(process_matches_executable(&dir, target));

        // A non-loader mentioning the path in a later argument must not match.
        fs::write(
            dir.join("cmdline"),
            b"/usr/bin/firefox\0--open\0/opt/Games/FlatGame.exe\0",
        )
        .unwrap();
        assert!(!process_matches_executable(&dir, target));

        // Wine process launched through the Z: drive path.
        std::os::unix::fs::symlink("/usr/bin/wine64", dir.join("exe")).unwrap();
        fs::write(
            dir.join("cmdline"),
            b"wine64\0Z:\\opt\\Games\\FlatGame.exe\0",
        )
        .unwrap();
        assert!(process_matches_executable(&dir, target));
        assert!(!process_matches_executable(
            &dir,
            Path::new("/opt/Games/Other.exe")
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn vr_api_detection_uses_mapped_libraries() {
        let dir = proc_fixture("maps");
        fs::write(
            dir.join("maps"),
            b"7f0000-7f1000 r-xp 00000000 08:01 1 /tmp/OpenVR_API.so\n",
        )
        .unwrap();
        assert!(process_loads_vr_api(&dir));
        fs::write(
            dir.join("maps"),
            b"7f0000-7f1000 r-xp 00000000 08:01 1 /tmp/libc.so\n",
        )
        .unwrap();
        assert!(!process_loads_vr_api(&dir));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn runtime_and_katwalk_process_names_are_classified_separately() {
        for name in [
            "vrserver",
            "vrserver.linu",
            "monado-service",
            "WiVRn-Server",
        ] {
            assert!(is_runtime_name(name), "{name}");
        }
        for name in [
            "katwalk-ui",
            "katwalk-overlay",
            "katwalk-gamepad",
            "flatgame",
        ] {
            assert!(!is_runtime_name(name), "{name}");
            if name != "flatgame" {
                assert!(is_katwalk_process(name), "{name}");
            }
        }
    }

    #[test]
    fn output_selection_accepts_auto_and_explicit_modes_only() {
        assert_eq!(
            OutputSelection::from_value(Some("auto")),
            Ok(OutputSelection::Automatic)
        );
        assert_eq!(
            OutputSelection::from_value(Some("vr")),
            Ok(OutputSelection::Fixed(OutputMode::Vr))
        );
        assert_eq!(
            OutputSelection::from_value(Some("gamepad")),
            Ok(OutputSelection::Fixed(OutputMode::Gamepad))
        );
        assert!(OutputSelection::from_value(None).is_err());
        assert!(OutputSelection::from_value(Some("")).is_err());
        assert!(OutputSelection::from_value(Some("gamepad ")).is_err());
    }

    #[test]
    fn explicit_modes_override_runtime_evidence() {
        let vr_evidence = Activity {
            game_active: true,
            game_process: true,
            vr_api: true,
            vr_runtime: true,
            ..Activity::default()
        };
        let gamepad = decide(OutputSelection::Fixed(OutputMode::Gamepad), vr_evidence);
        assert_eq!(gamepad.route, OutputMode::Gamepad);

        let flat_evidence = Activity {
            game_active: true,
            game_process: true,
            ..Activity::default()
        };
        let vr = decide(OutputSelection::Fixed(OutputMode::Vr), flat_evidence);
        assert_eq!(vr.route, OutputMode::Vr);
    }

    #[test]
    fn automatic_mode_uses_vr_api_evidence_first() {
        let decision = decide(
            OutputSelection::Automatic,
            Activity {
                game_active: true,
                game_process: true,
                vr_api: true,
                vr_runtime: true,
                ..Activity::default()
            },
        );
        assert_eq!(decision.route, OutputMode::Vr);
        assert!(decision.reason.contains("VR input API"));
    }

    #[test]
    fn automatic_mode_uses_gamepad_for_catalogued_flat_game() {
        let decision = decide(
            OutputSelection::Automatic,
            Activity {
                game_active: true,
                game_process: true,
                gamepad: GamepadSupport::Supported,
                ..Activity::default()
            },
        );
        assert_eq!(decision.route, OutputMode::Gamepad);
        assert!(decision.reason.contains("Catalogued gamepad"));
    }

    #[test]
    fn automatic_mode_keeps_unknown_games_neutral_by_default() {
        let decision = decide(
            OutputSelection::Automatic,
            Activity {
                game_active: true,
                game_process: true,
                ..Activity::default()
            },
        );
        assert_eq!(decision.route, OutputMode::Vr);
        assert!(decision.reason.contains("Unverified game"));
    }

    #[test]
    fn catalogue_separates_vr_and_gamepad_games() {
        assert_eq!(
            compatibility::gamepad_support(Some("438100")),
            GamepadSupport::Unsupported
        );
        assert_eq!(
            compatibility::gamepad_support(Some("2357570")),
            GamepadSupport::Supported
        );
        assert_eq!(
            compatibility::gamepad_support(Some("999999999")),
            GamepadSupport::Unknown
        );
    }

    #[test]
    fn automatic_mode_keeps_vr_when_only_runtime_is_visible() {
        let decision = decide(
            OutputSelection::Automatic,
            Activity {
                game_active: true,
                vr_runtime: true,
                ..Activity::default()
            },
        );
        assert_eq!(decision.route, OutputMode::Vr);
    }

    #[test]
    fn automatic_mode_keeps_unidentified_game_neutral() {
        let decision = decide(
            OutputSelection::Automatic,
            Activity {
                game_active: true,
                ..Activity::default()
            },
        );
        assert_eq!(decision.route, OutputMode::Vr);
        assert!(decision.reason.contains("neutral"));
    }

    #[test]
    fn no_game_publishes_neutral_vr_route() {
        for selection in [
            OutputSelection::Automatic,
            OutputSelection::Fixed(OutputMode::Vr),
        ] {
            assert_eq!(decide(selection, Activity::default()).route, OutputMode::Vr);
        }
        assert_eq!(
            decide(
                OutputSelection::Fixed(OutputMode::Gamepad),
                Activity::default()
            )
            .route,
            OutputMode::Gamepad
        );
    }

    #[test]
    fn katwalk_processes_are_not_classified_as_games() {
        for name in [
            "katwalk-ui",
            "katwalk-overlay",
            "katwalk-gamepad",
            "katwalk-daemon",
        ] {
            assert!(is_katwalk_process(name));
        }
        assert!(!is_katwalk_process("VRGame"));
    }

    #[test]
    fn runtime_names_cover_supported_linux_runtimes() {
        for name in [
            "vrserver",
            "vrserver.linu",
            "monado-service",
            "wivrn-server",
            "alvr_server",
        ] {
            assert!(is_runtime_name(name));
        }
        assert!(!is_runtime_name("VRChat"));
    }
}

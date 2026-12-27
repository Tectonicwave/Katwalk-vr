use keyvalues_serde::from_str;
use keyvalues_serde::parser::{Value as VdfValue, parse as parse_vdf};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Game {
    pub appid: String,
    pub name: String,
    pub install_dir: String,
    pub library: PathBuf,
    /// Steam manifest build/update token; changes when an installed game is updated.
    pub revision: String,
}

#[derive(Deserialize)]
struct Manifest {
    appid: String,
    name: String,
    installdir: String,
    #[serde(rename = "StateFlags")]
    state_flags: Option<String>,
    #[serde(default)]
    buildid: Option<String>,
    #[serde(rename = "LastUpdated", default)]
    last_updated: Option<String>,
}

pub fn scan() -> Vec<Game> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };

    let libraries = steam_libraries(&home);
    let mut games = Vec::new();

    for library in libraries {
        let steamapps = library.join("steamapps");

        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();

            if !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("appmanifest_") && n.ends_with(".acf"))
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(manifest) = from_str::<Manifest>(&text) else {
                continue;
            };
            if manifest
                .state_flags
                .as_deref()
                .is_some_and(|flags| flags.parse::<u32>().unwrap_or(0) & 4 == 0)
            {
                continue;
            }
            if is_steam_runtime(&manifest.name) {
                continue;
            }

            let revision = format!(
                "{}:{}",
                manifest.buildid.unwrap_or_default(),
                manifest.last_updated.unwrap_or_default()
            );
            games.push(Game {
                appid: manifest.appid,
                name: manifest.name,
                install_dir: manifest.installdir,
                library: steamapps.join("common"),
                revision,
            });
        }
    }

    games.sort_by(|a, b| {
        (a.name.to_lowercase(), &a.appid, &a.library).cmp(&(
            b.name.to_lowercase(),
            &b.appid,
            &b.library,
        ))
    });
    games.dedup_by(|a, b| a.appid == b.appid);

    games
}

fn steam_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![
        home.join(".local/share/Steam"),
        home.join(".steam/steam"),
        home.join(".steam/root"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        home.join(".var/app/com.valvesoftware.Steam/.steam/steam"),
    ];
    if let Some(data) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        roots.push(PathBuf::from(data).join("Steam"));
    }
    let mut resolved: Vec<PathBuf> = roots
        .into_iter()
        .map(|root| fs::canonicalize(&root).unwrap_or(root))
        .collect();
    resolved.sort();
    resolved.dedup();
    resolved
}

/// Parse `libraryfolders.vdf` entries. Both the legacy flat layout
/// (`"1" "/path"`) and the current nested layout (`"1" { "path" "/path" }`)
/// are supported. Metadata keys and unrelated sections are ignored.
fn parse_library_folders(text: &str) -> Vec<PathBuf> {
    let Ok(vdf) = parse_vdf(text) else {
        return Vec::new();
    };
    let vdf = vdf.into_vdf();
    if !vdf.key.eq_ignore_ascii_case("libraryfolders") {
        return Vec::new();
    }
    let Some(object) = vdf.value.get_obj() else {
        return Vec::new();
    };
    let mut libraries = Vec::new();
    for (key, values) in object.iter() {
        if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        for value in values {
            let path = match value {
                VdfValue::Str(path) => Some(path.as_ref()),
                VdfValue::Obj(entry) => entry
                    .get("path")
                    .and_then(|values| values.first())
                    .and_then(VdfValue::get_str),
            };
            if let Some(path) = path.filter(|path| !path.trim().is_empty()) {
                libraries.push(PathBuf::from(path));
            }
        }
    }
    libraries
}

fn steam_libraries(home: &Path) -> Vec<PathBuf> {
    let mut libraries = Vec::new();

    for root in steam_roots(home) {
        let steamapps = root.join("steamapps");
        if let Ok(text) = fs::read_to_string(steamapps.join("libraryfolders.vdf")) {
            libraries.extend(parse_library_folders(&text));
        }
        if steamapps.is_dir() {
            libraries.push(root);
        }
    }

    libraries.sort();
    libraries.dedup();
    libraries
}

fn is_steam_runtime(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "steamvr"
        || name == "legacy steam runtime"
        || name.starts_with("steam linux runtime")
        || name.starts_with("steamworks common redistributables")
        || name.starts_with("proton ")
}

pub fn detect_running(games: &[Game]) -> Option<String> {
    detect_running_from(games, &read_processes())
}

#[derive(Debug, Default)]
struct ProcessInfo {
    exe: Option<PathBuf>,
    cmdline: String,
    maps: String,
    steam_ids: HashSet<String>,
}

fn read_processes() -> Vec<ProcessInfo> {
    let proc = Path::new("/proc");
    let Ok(entries) = fs::read_dir(proc) else {
        return Vec::new();
    };
    let self_pid = std::process::id().to_string();
    let mut processes = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str() else {
            continue;
        };
        if pid.is_empty() || !pid.bytes().all(|byte| byte.is_ascii_digit()) || pid == self_pid {
            continue;
        }
        let path = entry.path();
        let environ = fs::read(path.join("environ")).unwrap_or_default();
        let steam_ids = environ
            .split(|byte| *byte == 0)
            .filter_map(|part| std::str::from_utf8(part).ok())
            .filter_map(|part| part.split_once('='))
            .filter(|(key, _)| matches!(*key, "SteamAppId" | "SteamGameId" | "STEAM_COMPAT_APP_ID"))
            .map(|(_, value)| value.to_owned())
            .filter(|value| !value.is_empty() && value != "0")
            .collect::<HashSet<_>>();
        let cmdline = fs::read(path.join("cmdline"))
            .unwrap_or_default()
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).to_string())
            .collect::<Vec<_>>()
            .join(" ");
        let exe = fs::read_link(path.join("exe")).ok();
        // Proton's game processes can live outside the install directory. Only
        // inspect their mappings when a Steam game identity is actually present.
        let maps =
            if steam_ids.is_empty() || exe.as_ref().is_some_and(|exe| is_wrapper(exe, &cmdline)) {
                String::new()
            } else {
                fs::read_to_string(path.join("maps")).unwrap_or_default()
            };
        processes.push(ProcessInfo {
            exe,
            cmdline,
            maps,
            steam_ids,
        });
    }
    processes
}

fn is_wrapper(exe: &Path, cmdline: &str) -> bool {
    let exe_name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let command_name = cmdline
        .split_whitespace()
        .next()
        .and_then(|arg| Path::new(arg).file_name())
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    [exe_name, command_name].iter().any(|name| {
        name == "steam"
            || name == "steamwebhelper"
            || name == "reaper"
            || name == "wineserver"
            || name == "winedevice.exe"
            || name == "services.exe"
            || name == "explorer.exe"
            || name == "conhost.exe"
            || name == "pressure-vessel"
            || name == "pressure-vessel-wrap"
            || name.starts_with("steam-runtime-")
            || name.starts_with("katwalk")
    })
}

fn process_game_score(game: &Game, process: &ProcessInfo) -> Option<(u32, usize)> {
    let root = game.library.join(&game.install_dir);
    let root_text = root.to_string_lossy();
    if let Some(exe) = &process.exe
        && exe.starts_with(&root)
    {
        return Some((100, root.components().count()));
    }
    if process.steam_ids.contains(&game.appid)
        && !is_wrapper(
            process.exe.as_deref().unwrap_or(Path::new("")),
            &process.cmdline,
        )
    {
        if !root_text.is_empty() && process.cmdline.contains(root_text.as_ref()) {
            return Some((80, root.components().count()));
        }
        if !root_text.is_empty() && process.maps.contains(root_text.as_ref()) {
            return Some((70, root.components().count()));
        }
    }
    None
}

/// Select one unambiguous game. A launcher inheriting a Steam game environment
/// loses to the game's own executable or mapped install files; equally strong
/// candidates from different games are deliberately reported as no detection.
fn detect_running_from(games: &[Game], processes: &[ProcessInfo]) -> Option<String> {
    if games.is_empty() {
        return None;
    }
    let mut scores: HashMap<&str, (u32, usize)> = HashMap::new();
    for process in processes {
        let mut best: Option<(&str, (u32, usize))> = None;
        for game in games {
            if let Some(score) = process_game_score(game, process) {
                let replace = best.is_none_or(|(_, current)| score > current);
                if replace {
                    best = Some((&game.appid, score));
                }
            }
        }
        if let Some((appid, score)) = best {
            let entry = scores.entry(appid).or_insert(score);
            if score > *entry {
                *entry = score;
            }
        }
    }
    let highest = scores.values().map(|(score, _)| *score).max()?;
    let leaders = scores
        .iter()
        .filter(|(_, (score, _))| *score == highest)
        .map(|(appid, _)| *appid)
        .collect::<Vec<_>>();
    if leaders.len() == 1 {
        Some(leaders[0].to_owned())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(appid: &str, install_dir: &str) -> Game {
        Game {
            appid: appid.into(),
            name: format!("Game {appid}"),
            install_dir: install_dir.into(),
            library: PathBuf::from("/steam/steamapps/common"),
            revision: "1:1".into(),
        }
    }

    fn process(exe: &str, cmdline: &str, steam_ids: &[&str], maps: &str) -> ProcessInfo {
        ProcessInfo {
            exe: Some(PathBuf::from(exe)),
            cmdline: cmdline.into(),
            maps: maps.into(),
            steam_ids: steam_ids.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    #[test]
    fn direct_executable_beats_inherited_environment_and_proton_uses_maps() {
        let games = [game("100", "GameA"), game("200", "GameB")];
        let processes = [
            process(
                "/usr/bin/python3",
                "python3 helper.py",
                &["200"],
                "/steam/steamapps/common/GameB/game.dll",
            ),
            process(
                "/steam/steamapps/common/GameA/bin/game",
                "game",
                &["100"],
                "",
            ),
        ];
        assert_eq!(
            detect_running_from(&games, &processes).as_deref(),
            Some("100")
        );

        let proton = [process(
            "/usr/bin/wine64-preloader",
            "wine64-preloader",
            &["200"],
            "/steam/steamapps/common/GameB/game.exe",
        )];
        assert_eq!(detect_running_from(&games, &proton).as_deref(), Some("200"));

        let command_root = [process(
            "/usr/bin/python3",
            "python3 /steam/steamapps/common/GameB/run.py",
            &["200"],
            "",
        )];
        assert_eq!(
            detect_running_from(&games, &command_root).as_deref(),
            Some("200")
        );

        let env_only = [process(
            "/usr/bin/python3",
            "python3 helper.py",
            &["200"],
            "",
        )];
        assert_eq!(detect_running_from(&games, &env_only), None);
    }

    #[test]
    fn library_folders_parses_legacy_and_modern_layouts() {
        let legacy = r#"
            "LibraryFolders"
            {
                "TimeNextStatsReport" "123456"
                "ContentStatsID" "-123"
                "1" "/games/steam-primary"
                "2" "/games/steam-secondary"
            }
        "#;
        assert_eq!(
            parse_library_folders(legacy),
            vec![
                PathBuf::from("/games/steam-primary"),
                PathBuf::from("/games/steam-secondary"),
            ]
        );

        let modern = r#"
            "libraryfolders"
            {
                "0"
                {
                    "path" "/home/user/.local/share/Steam"
                    "label" ""
                    "contentid" "123"
                    "apps" { "438100" "1196803457" }
                }
                "1"
                {
                    "path" "/mnt/games/SteamLibrary"
                    "label" ""
                    "apps" { "611670" "15116271240" }
                }
            }
        "#;
        assert_eq!(
            parse_library_folders(modern),
            vec![
                PathBuf::from("/home/user/.local/share/Steam"),
                PathBuf::from("/mnt/games/SteamLibrary"),
            ]
        );
        assert!(parse_library_folders("not vdf").is_empty());
        assert!(parse_library_folders(r#""other" { "0" { "path" "/x" } }"#).is_empty());
    }

    #[test]
    fn steam_libraries_discovers_secondary_library_from_vdf() {
        let home = std::env::temp_dir().join(format!(
            "katwalk-steam-home-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::remove_dir_all(&home);
        let primary = home.join(".local/share/Steam");
        let secondary = home.join("secondary-library");
        fs::create_dir_all(primary.join("steamapps")).unwrap();
        fs::create_dir_all(secondary.join("steamapps")).unwrap();
        fs::write(
            primary.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n  \"0\" {{ \"path\" \"{}\" }}\n  \"1\" {{ \"path\" \"{}\" }}\n}}\n",
                primary.display(),
                secondary.display()
            ),
        )
        .unwrap();

        let libraries = steam_libraries(&home);
        assert!(libraries.contains(&primary), "{libraries:?}");
        assert!(
            libraries.contains(&fs::canonicalize(&secondary).unwrap()),
            "{libraries:?}"
        );
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn wrappers_ties_and_nested_installs_are_handled_safely() {
        let games = [game("100", "GameA"), game("200", "GameB")];
        let wrapper = [process(
            "/steam/steamapps/common/SteamLinuxRuntime_sniper/pressure-vessel",
            "pressure-vessel",
            &["200"],
            "/steam/steamapps/common/GameB/game.exe",
        )];
        assert_eq!(detect_running_from(&games, &wrapper), None);

        let tie = [
            process("/steam/steamapps/common/GameA/game", "game", &["100"], ""),
            process("/steam/steamapps/common/GameB/game", "game", &["200"], ""),
        ];
        assert_eq!(detect_running_from(&games, &tie), None);

        let nested = [game("100", "GameA"), game("300", "GameA/DLC")];
        let dlc = [process(
            "/steam/steamapps/common/GameA/DLC/bin/game",
            "game",
            &["300"],
            "",
        )];
        assert_eq!(detect_running_from(&nested, &dlc).as_deref(), Some("300"));
    }
}

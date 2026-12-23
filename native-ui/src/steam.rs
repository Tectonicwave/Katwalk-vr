use keyvalues_serde::from_str;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Game {
    pub appid: String,
    pub name: String,
    pub install_dir: String,
    pub library: PathBuf,
}

#[derive(Deserialize)]
struct LibraryEntry {
    path: Option<String>,
}

#[derive(Deserialize)]
struct Manifest {
    appid: String,
    name: String,
    installdir: String,
    #[serde(rename = "StateFlags")]
    state_flags: Option<String>,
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

            games.push(Game {
                appid: manifest.appid,
                name: manifest.name,
                install_dir: manifest.installdir,
                library: steamapps.join("common"),
            });
        }
    }

    games.sort_by_key(|a| a.name.to_lowercase());
    games.dedup_by(|a, b| a.appid == b.appid);

    games
}

fn steam_libraries(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![home.join(".local/share/Steam"), home.join(".steam/steam")];
    roots.dedup();
    let mut libraries = Vec::new();

    for root in roots {
        let config = root.join("steamapps/libraryfolders.vdf");

        if !config.exists() {
            continue;
        }

        libraries.push(root.clone());

        if let Ok(text) = fs::read_to_string(config)
            && let Ok(parsed) = from_str::<HashMap<String, LibraryEntry>>(&text)
        {
            libraries.extend(
                parsed
                    .into_values()
                    .filter_map(|entry| entry.path.map(PathBuf::from)),
            );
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
    if games.is_empty() {
        return None;
    }
    let proc = Path::new("/proc");
    let entries = fs::read_dir(proc).ok()?;

    for entry in entries.flatten() {
        let name = entry.file_name();

        if !name.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }

        let environ = fs::read(entry.path().join("environ")).unwrap_or_default();
        let steam_ids: Vec<&str> = environ
            .split(|byte| *byte == 0)
            .filter_map(|part| std::str::from_utf8(part).ok())
            .filter_map(|part| part.split_once('='))
            .filter(|(key, _)| matches!(*key, "SteamAppId" | "SteamGameId" | "STEAM_COMPAT_APP_ID"))
            .map(|(_, value)| value)
            .collect();

        if let Some(game) = games
            .iter()
            .find(|game| steam_ids.iter().any(|steam_id| *steam_id == game.appid))
        {
            return Some(game.appid.clone());
        }
        let Ok(exe) = fs::read_link(entry.path().join("exe")) else {
            continue;
        };
        for game in games {
            let game_path = game.library.join(&game.install_dir);

            if exe.starts_with(&game_path) {
                return Some(game.appid.clone());
            }
        }
    }

    None
}

//! Installed games from every store on this computer: Steam, Epic Games,
//! EA app and Ubisoft Connect. Each store keeps a local list of what it
//! installed (manifest files or registry keys); Zazam only reads those.
//! Nothing is sent anywhere and no store is logged in to.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use zazam_core::steam;

use crate::{locate, win};

/// Where a game came from. The order is also the order of preference when
/// two stores point at the same folder: a Steam copy of an EA or Ubisoft
/// game shows up in their launchers too, but it was bought on Steam.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Store {
    Steam,
    Epic,
    Ea,
    Ubisoft,
}

/// One installed game, as its store lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreGame {
    pub store: Store,
    /// The Steam app ID; other stores have none.
    pub steam_app_id: Option<u32>,
    pub name: String,
    pub dir: PathBuf,
}

/// Every installed game from every store, each folder once. `read` hears
/// after each store how many games it listed, so the app can show the
/// stores being read one by one.
pub fn installed_games_with(read: &mut dyn FnMut(Store, usize)) -> Vec<StoreGame> {
    let mut all = Vec::new();
    let mut steam_games = Vec::new();
    for root in locate::steam_roots() {
        steam_games.extend(
            steam::installed_games(&root)
                .into_iter()
                .map(|g| StoreGame {
                    store: Store::Steam,
                    steam_app_id: Some(g.app_id),
                    name: g.name,
                    dir: g.dir,
                }),
        );
    }
    read(Store::Steam, steam_games.len());
    all.extend(steam_games);
    let epic = match std::env::var_os("ProgramData") {
        Some(data) => {
            epic_games(&PathBuf::from(data).join(r"Epic\EpicGamesLauncher\Data\Manifests"))
        }
        None => Vec::new(),
    };
    read(Store::Epic, epic.len());
    all.extend(epic);
    let ea = ea_games();
    read(Store::Ea, ea.len());
    all.extend(ea);
    let ubisoft = ubisoft_games();
    read(Store::Ubisoft, ubisoft.len());
    all.extend(ubisoft);
    merge(all)
}

/// Keeps one game per folder, from the store that comes first in [`Store`].
fn merge(mut games: Vec<StoreGame>) -> Vec<StoreGame> {
    games.retain(|g| g.dir.is_dir());
    // Stable sort: within a store the list keeps the store's own order.
    games.sort_by_key(|g| g.store);
    let mut seen: Vec<String> = Vec::new();
    games.retain(|g| {
        let key = folder_key(&g.dir);
        if seen.contains(&key) {
            return false;
        }
        seen.push(key);
        true
    });
    games.sort_by_key(|g| g.name.to_lowercase());
    games
}

/// The same folder written in different ways (`F:/Game`, `f:\game\`)
/// gives the same key.
pub fn folder_key(dir: &Path) -> String {
    dir.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Epic writes one JSON `.item` file per installed app.
fn epic_games(manifests: &Path) -> Vec<StoreGame> {
    let Ok(entries) = fs::read_dir(manifests) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("item"))
        })
        // A manifest is a few kilobytes; anything huge is not one.
        .filter(|p| fs::metadata(p).is_ok_and(|m| m.len() < 1024 * 1024))
        .filter_map(|p| fs::read_to_string(p).ok())
        .filter_map(|text| parse_epic(&text))
        .collect()
}

fn parse_epic(text: &str) -> Option<StoreGame> {
    let item: serde_json::Value = serde_json::from_str(text).ok()?;
    // Engines and plugins (Unreal Engine, Quixel Bridge) are listed too.
    let is_game = item["AppCategories"]
        .as_array()?
        .iter()
        .any(|c| c.as_str() == Some("games"));
    let name = item["DisplayName"].as_str()?.trim();
    let dir = item["InstallLocation"].as_str()?.trim();
    if !is_game || name.is_empty() || dir.is_empty() {
        return None;
    }
    Some(StoreGame {
        store: Store::Epic,
        steam_app_id: None,
        name: fix_mojibake(name),
        dir: PathBuf::from(dir.replace('/', "\\")),
    })
}

/// Undoes text that was read as Windows-1252 and saved as UTF-8 again,
/// once or twice: Epic writes "Rocket League®" as "Rocket LeagueÃ‚Â®".
fn fix_mojibake(text: &str) -> String {
    let mut text = text.to_string();
    for _ in 0..3 {
        if !text.contains(['Ã', 'Â']) {
            break;
        }
        let Some(bytes) = text.chars().map(cp1252_byte).collect::<Option<Vec<u8>>>() else {
            break;
        };
        match String::from_utf8(bytes) {
            Ok(fixed) if fixed != text => text = fixed,
            _ => break,
        }
    }
    text
}

/// The Windows-1252 byte of a character, if it has one.
fn cp1252_byte(c: char) -> Option<u8> {
    const HIGH: [(char, u8); 27] = [
        ('€', 0x80),
        ('‚', 0x82),
        ('ƒ', 0x83),
        ('„', 0x84),
        ('…', 0x85),
        ('†', 0x86),
        ('‡', 0x87),
        ('ˆ', 0x88),
        ('‰', 0x89),
        ('Š', 0x8A),
        ('‹', 0x8B),
        ('Œ', 0x8C),
        ('Ž', 0x8E),
        ('‘', 0x91),
        ('’', 0x92),
        ('“', 0x93),
        ('”', 0x94),
        ('•', 0x95),
        ('–', 0x96),
        ('—', 0x97),
        ('˜', 0x98),
        ('™', 0x99),
        ('š', 0x9A),
        ('›', 0x9B),
        ('œ', 0x9C),
        ('ž', 0x9E),
        ('Ÿ', 0x9F),
    ];
    let code = c as u32;
    if code < 0x80 || (0xA0..=0xFF).contains(&code) {
        return Some(code as u8);
    }
    HIGH.iter().find(|(h, _)| *h == c).map(|(_, b)| *b)
}

/// EA games register an uninstall entry with EA as the publisher, and older
/// ones an `Install Dir` under `EA Games`.
fn ea_games() -> Vec<StoreGame> {
    let mut games = Vec::new();
    for base in [
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    ] {
        for key in win::machine_subkeys(base) {
            let path = format!(r"{base}\{key}");
            let publisher = win::machine_string(&path, "Publisher").unwrap_or_default();
            if !publisher.contains("Electronic Arts") {
                continue;
            }
            let (Some(name), Some(dir)) = (
                win::machine_string(&path, "DisplayName"),
                win::machine_string(&path, "InstallLocation"),
            ) else {
                continue;
            };
            // The EA app lists itself.
            if name.eq_ignore_ascii_case("EA app") || name.starts_with("Origin") {
                continue;
            }
            games.push(StoreGame {
                store: Store::Ea,
                steam_app_id: None,
                name,
                dir: PathBuf::from(dir),
            });
        }
    }
    for base in [r"SOFTWARE\WOW6432Node\EA Games", r"SOFTWARE\EA Games"] {
        for key in win::machine_subkeys(base) {
            if let Some(dir) = win::machine_string(&format!(r"{base}\{key}"), "Install Dir") {
                games.push(StoreGame {
                    store: Store::Ea,
                    steam_app_id: None,
                    name: key,
                    dir: PathBuf::from(dir),
                });
            }
        }
    }
    games
}

/// Ubisoft Connect keeps the folder of each game under `Launcher\Installs`.
/// It saves no name there, so the folder's name is used.
fn ubisoft_games() -> Vec<StoreGame> {
    let base = r"SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs";
    win::machine_subkeys(base)
        .into_iter()
        .filter_map(|id| win::machine_string(&format!(r"{base}\{id}"), "InstallDir"))
        .filter_map(|dir| {
            let dir = PathBuf::from(dir.replace('/', "\\").trim_end_matches('\\'));
            let name = dir.file_name()?.to_string_lossy().into_owned();
            Some(StoreGame {
                store: Store::Ubisoft,
                steam_app_id: None,
                name,
                dir,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_epic_games_and_skips_engines() {
        let game = parse_epic(
            r#"{"DisplayName":"Subnautica","InstallLocation":"F:/Subnautica",
                "AppCategories":["games","applications"]}"#,
        );
        assert_eq!(
            game,
            Some(StoreGame {
                store: Store::Epic,
                steam_app_id: None,
                name: "Subnautica".into(),
                dir: PathBuf::from(r"F:\Subnautica"),
            })
        );
        let engine = parse_epic(
            r#"{"DisplayName":"Unreal Engine","InstallLocation":"C:\\UE_5.7",
                "AppCategories":["engines/ue5","engines"]}"#,
        );
        assert_eq!(engine, None);
        assert_eq!(parse_epic("not json"), None);
    }

    #[test]
    fn repairs_names_epic_saved_twice() {
        assert_eq!(fix_mojibake("Rocket LeagueÃ‚Â®"), "Rocket League®");
        assert_eq!(fix_mojibake("Rocket LeagueÂ®"), "Rocket League®");
        assert_eq!(fix_mojibake("Subnautica"), "Subnautica");
        assert_eq!(fix_mojibake("Pokémon"), "Pokémon");
    }

    #[test]
    fn one_folder_is_one_game_and_steam_wins() {
        let dir = std::env::temp_dir().join(format!("zazam-stores-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let game = |store, path: String| StoreGame {
            store,
            steam_app_id: None,
            name: "Same".into(),
            dir: PathBuf::from(path),
        };
        let text = dir.to_string_lossy().into_owned();
        let merged = merge(vec![
            game(Store::Ubisoft, format!("{}\\", text.to_uppercase())),
            game(Store::Steam, text.clone()),
            game(Store::Epic, text.replace('\\', "/")),
            game(Store::Ea, r"Z:\does not exist".into()),
        ]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].store, Store::Steam);
        fs::remove_dir_all(dir).unwrap();
    }
}

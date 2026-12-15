//! Where a game keeps its saves.
//!
//! In order: the mod file's `saveDir`; for Unity games,
//! `%USERPROFILE%\AppData\LocalLow\<company>\<product>` (both names are in
//! the game's `<exe>_Data\app.info`); for Unreal games,
//! `%LOCALAPPDATA%\<project>\Saved\SaveGames`; then folders named like the
//! game in LocalLow, AppData, Local AppData, Documents, `Documents\My Games`
//! and `Saved Games`; Steam's `userdata\<user>\<app id>\remote`; and save
//! folders in the game's own folder. Only folders that exist are returned.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;

/// Folders on this computer that saves can be in.
#[derive(Clone, Debug, Default)]
pub struct Env {
    pub user_profile: Option<PathBuf>,
    pub app_data: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
    /// Documents; with OneDrive it is often somewhere else, so more than one.
    pub documents: Vec<PathBuf>,
    pub steam_roots: Vec<PathBuf>,
}

impl Env {
    /// From the environment variables Windows sets.
    pub fn from_system() -> Env {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let user_profile = var("USERPROFILE");
        let mut documents = Vec::new();
        if let Some(one_drive) = var("OneDrive") {
            documents.push(one_drive.join("Documents"));
            documents.push(one_drive.join("Tiedostot"));
        }
        if let Some(profile) = &user_profile {
            documents.push(profile.join("Documents"));
        }
        Env {
            user_profile,
            app_data: var("APPDATA"),
            local_app_data: var("LOCALAPPDATA"),
            documents,
            steam_roots: Vec::new(),
        }
    }

    fn local_low(&self) -> Option<PathBuf> {
        self.user_profile
            .as_ref()
            .map(|p| p.join("AppData").join("LocalLow"))
    }
}

/// What Zazam knows about a game.
#[derive(Clone, Debug, Default)]
pub struct GameInfo {
    pub name: String,
    /// The exe's file name, like `REPO.exe`.
    pub exe_name: String,
    /// The folder the exe is in, when known.
    pub game_dir: Option<PathBuf>,
    pub steam_app_id: Option<u32>,
    /// The mod file's `saveDir`, like `%USERPROFILE%\AppData\LocalLow\x\y`.
    pub save_dir: Option<String>,
}

impl GameInfo {
    fn exe_stem(&self) -> &str {
        let name = self.exe_name.as_str();
        name.len()
            .checked_sub(4)
            .filter(|&cut| name.is_char_boundary(cut) && name[cut..].eq_ignore_ascii_case(".exe"))
            .map_or(name, |cut| &name[..cut])
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveFolder {
    pub path: PathBuf,
    /// Why Zazam looked there, for people.
    pub why: String,
}

/// Unity's company and product name, from `<exe>_Data\app.info`.
pub fn unity_ids(game_dir: &Path, exe_stem: &str) -> Option<(String, String)> {
    let text =
        fs::read_to_string(game_dir.join(format!("{exe_stem}_Data")).join("app.info")).ok()?;
    let mut lines = text.lines().map(str::trim);
    let company = lines.next()?.to_string();
    let product = lines.next()?.to_string();
    (!company.is_empty() && !product.is_empty()).then_some((company, product))
}

/// `%USERPROFILE%\…` and friends, made into a real path.
pub fn expand(template: &str, env: &Env, game_dir: Option<&Path>) -> Option<PathBuf> {
    let (var, rest) = template.strip_prefix('%')?.split_once('%')?;
    let base = match var.to_ascii_uppercase().as_str() {
        "USERPROFILE" => env.user_profile.clone()?,
        "APPDATA" => env.app_data.clone()?,
        "LOCALAPPDATA" => env.local_app_data.clone()?,
        "GAMEDIR" => game_dir?.to_path_buf(),
        _ => return None,
    };
    let mut path = base;
    for part in rest.split(['\\', '/']).filter(|p| !p.is_empty()) {
        if part == ".." || part == "." {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

/// Lower-case letters and digits only: `R.E.P.O.` → `repo`.
fn squash(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The names a game's folders are likely to have.
fn names(game: &GameInfo, product: Option<&str>) -> Vec<String> {
    let stem = game.exe_stem();
    // Unreal: Game-Win64-Shipping.exe keeps its saves under Game.
    let unreal = stem.split('-').next().unwrap_or(stem);
    let mut out: Vec<String> = [Some(game.name.as_str()), Some(stem), Some(unreal), product]
        .into_iter()
        .flatten()
        .map(squash)
        .filter(|n| n.len() >= 3)
        .collect();
    out.dedup();
    out
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    out.sort();
    out
}

/// Folders right in `root`, or one level down (`publisher\game`), whose
/// name is one of `names`.
fn named_like(root: &Path, names: &[String]) -> Vec<PathBuf> {
    let matches = |p: &Path| {
        p.file_name()
            .map(|n| squash(&n.to_string_lossy()))
            .is_some_and(|n| names.contains(&n))
    };
    let mut out = Vec::new();
    for child in subdirs(root) {
        if matches(&child) {
            out.push(child);
        } else {
            out.extend(subdirs(&child).into_iter().filter(|g| matches(g)));
        }
    }
    out
}

/// Every folder this game's saves may be in, best first.
pub fn folders(game: &GameInfo, env: &Env) -> Vec<SaveFolder> {
    let mut out: Vec<SaveFolder> = Vec::new();
    let game_dir = game.game_dir.as_deref();
    let mut add = |path: PathBuf, why: &str| {
        if path.is_dir() {
            out.push(SaveFolder {
                path,
                why: why.to_string(),
            });
        }
    };

    if let Some(path) = game
        .save_dir
        .as_deref()
        .and_then(|t| expand(t, env, game_dir))
    {
        add(path, "The mod file says the saves are here.");
    }

    let unity = game_dir.and_then(|d| unity_ids(d, game.exe_stem()));
    if let (Some((company, product)), Some(local_low)) = (&unity, env.local_low()) {
        add(
            local_low.join(company).join(product),
            "Unity games keep their saves here.",
        );
    }

    let stem = game.exe_stem();
    let unreal = stem.split('-').next().unwrap_or(stem);
    if let Some(local) = &env.local_app_data {
        add(
            local.join(unreal).join("Saved").join("SaveGames"),
            "Unreal Engine games keep their saves here.",
        );
    }

    let names = names(game, unity.as_ref().map(|(_, p)| p.as_str()));
    let mut roots: Vec<PathBuf> = Vec::new();
    roots.extend(env.local_low());
    roots.extend(env.app_data.clone());
    roots.extend(env.local_app_data.clone());
    for docs in &env.documents {
        roots.push(docs.join("My Games"));
        roots.push(docs.clone());
    }
    if let Some(profile) = &env.user_profile {
        roots.push(profile.join("Saved Games"));
    }
    for root in roots {
        for path in named_like(&root, &names) {
            add(path, "A folder named like the game.");
        }
    }

    if let Some(app_id) = game.steam_app_id {
        for root in &env.steam_roots {
            for user in subdirs(&root.join("userdata")) {
                add(
                    user.join(app_id.to_string()).join("remote"),
                    "Steam Cloud keeps this game's files here.",
                );
            }
        }
    }

    if let Some(dir) = game_dir {
        for child in subdirs(dir) {
            let name = squash(&child.file_name().unwrap_or_default().to_string_lossy());
            if matches!(
                name.as_str(),
                "save" | "saves" | "savegames" | "savegame" | "saved" | "savedata" | "profiles"
            ) {
                add(child, "A save folder in the game's own folder.");
            }
        }
    }

    // One entry per folder, and none inside another already listed.
    let mut seen = HashSet::new();
    out.retain(|f| seen.insert(f.path.clone()));
    let all: Vec<PathBuf> = out.iter().map(|f| f.path.clone()).collect();
    out.retain(|f| {
        !all.iter()
            .any(|other| *other != f.path && f.path.starts_with(other))
    });
    out
}

/// A file that may be a save.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveFile {
    pub path: PathBuf,
    /// Its name inside the save folder, like `slot1\save.json`.
    pub name: String,
    pub folder: PathBuf,
    pub size: u64,
    /// Seconds since 1970, for sorting and showing.
    pub modified: u64,
}

/// Files that are never saves.
const NOT_SAVES: &[&str] = &[
    "log", "dll", "exe", "png", "jpg", "jpeg", "bmp", "tga", "dds", "gif", "wav", "ogg", "mp3",
    "mp4", "webm", "pdb", "tmp", "lock", "lnk", "ini~", "bak", "old", "zazam", "crash", "dmp",
    "url", "ico", "ttf", "otf",
];

/// Folders that are never saves.
const NOT_SAVE_DIRS: &[&str] = &[
    "unity",
    "crashes",
    "logs",
    "log",
    "cache",
    "shadercache",
    "gpucache",
    "webcache",
    "screenshots",
    "analytics",
    "bepinex",
    "mods",
    "plugins",
    "temp",
    "tmp",
];

const MAX_DEPTH: usize = 4;
const MAX_FILES: usize = 300;

/// Files in these folders that may be saves, newest first.
pub fn files(folders: &[SaveFolder]) -> Vec<SaveFile> {
    let mut out = Vec::new();
    for folder in folders {
        walk(&folder.path, &folder.path, 0, &mut out);
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.path.cmp(&b.path)));
    out.truncate(MAX_FILES);
    out
}

fn walk(folder: &Path, dir: &Path, depth: usize, out: &mut Vec<SaveFile>) {
    if out.len() >= MAX_FILES * 2 {
        return;
    }
    let mut entries: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            if depth < MAX_DEPTH && !NOT_SAVE_DIRS.contains(&name.as_str()) {
                walk(folder, &path, depth + 1, out);
            }
            continue;
        }
        let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        if NOT_SAVES.contains(&ext)
            || name.contains("output_log")
            || name.starts_with("player.log")
            || meta.len() == 0
            || meta.len() > crate::MAX_SAVE_BYTES
        {
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        out.push(SaveFile {
            name: path
                .strip_prefix(folder)
                .unwrap_or(&path)
                .display()
                .to_string(),
            folder: folder.to_path_buf(),
            path,
            size: meta.len(),
            modified,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zazam-saves-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn expands_only_known_folders() {
        let env = Env {
            user_profile: Some(PathBuf::from("/u")),
            ..Env::default()
        };
        assert_eq!(
            expand("%USERPROFILE%\\AppData\\LocalLow\\x", &env, None),
            Some(PathBuf::from("/u/AppData/LocalLow/x"))
        );
        assert_eq!(expand("%USERPROFILE%\\..\\x", &env, None), None);
        assert_eq!(expand("%WINDIR%\\x", &env, None), None);
        assert_eq!(expand("%APPDATA%\\x", &env, None), None);
    }

    #[test]
    fn finds_unity_named_steam_and_game_folders() {
        let root = temp("locate");
        let profile = root.join("user");
        let local_low = profile.join("AppData").join("LocalLow");
        let game_dir = root.join("games").join("Cool Game");
        fs::create_dir_all(game_dir.join("CoolGame_Data")).unwrap();
        fs::write(
            game_dir.join("CoolGame_Data").join("app.info"),
            "Acme\nCool Game\n",
        )
        .unwrap();
        fs::create_dir_all(game_dir.join("Saves")).unwrap();
        fs::create_dir_all(local_low.join("Acme").join("Cool Game").join("slots")).unwrap();
        let docs = profile.join("Documents");
        fs::create_dir_all(docs.join("My Games").join("CoolGame")).unwrap();
        fs::create_dir_all(docs.join("Unrelated")).unwrap();
        let steam = root.join("steam");
        fs::create_dir_all(steam.join("userdata").join("42").join("777").join("remote")).unwrap();

        let env = Env {
            user_profile: Some(profile.clone()),
            documents: vec![docs.clone()],
            steam_roots: vec![steam.clone()],
            ..Env::default()
        };
        let game = GameInfo {
            name: "Cool Game".into(),
            exe_name: "CoolGame.exe".into(),
            game_dir: Some(game_dir.clone()),
            steam_app_id: Some(777),
            save_dir: Some("%GAMEDIR%\\Saves".into()),
        };
        let found: Vec<PathBuf> = folders(&game, &env).into_iter().map(|f| f.path).collect();
        assert_eq!(
            found,
            vec![
                game_dir.join("Saves"),
                local_low.join("Acme").join("Cool Game"),
                docs.join("My Games").join("CoolGame"),
                steam.join("userdata").join("42").join("777").join("remote"),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lists_likely_save_files_only() {
        let dir = temp("files");
        fs::create_dir_all(dir.join("slot1")).unwrap();
        fs::create_dir_all(dir.join("Unity")).unwrap();
        fs::write(dir.join("slot1").join("save.json"), "{}").unwrap();
        fs::write(dir.join("Player.log"), "log").unwrap();
        fs::write(dir.join("shot.png"), "png").unwrap();
        fs::write(dir.join("Unity").join("x.dat"), "x").unwrap();
        fs::write(dir.join("empty.sav"), "").unwrap();
        let folder = SaveFolder {
            path: dir.clone(),
            why: String::new(),
        };
        let found = files(&[folder]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].name.ends_with("save.json"));
        let _ = fs::remove_dir_all(&dir);
    }
}

//! Finding a game on this computer: is it running, where is its exe, and is
//! the Zazam plugin in it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use zazam_core::modfile::Engine;
use zazam_core::process::{self, ProcessInfo};
use zazam_core::steam;
use zazam_setup::{BepInExState, Game, SetupError};

use crate::library::Entry;

/// Game exes the user picked by hand, by game id. Kept in
/// `%LOCALAPPDATA%\Zazam\app-games.json`.
#[derive(Default)]
pub struct KnownPaths {
    file: Option<PathBuf>,
    paths: BTreeMap<String, PathBuf>,
}

impl KnownPaths {
    pub fn load(file: Option<PathBuf>) -> KnownPaths {
        let paths = file
            .as_deref()
            .and_then(|f| fs::read_to_string(f).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        KnownPaths { file, paths }
    }

    pub fn get(&self, id: &str) -> Option<&Path> {
        self.paths.get(id).map(PathBuf::as_path)
    }

    pub fn remember(&mut self, id: &str, exe: PathBuf) -> Result<(), String> {
        self.paths.insert(id.to_string(), exe);
        let Some(file) = &self.file else {
            return Ok(());
        };
        let text = serde_json::to_string_pretty(&self.paths).map_err(|e| e.to_string())?;
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        fs::write(file, text).map_err(|_| "Zazam could not remember where the game is.".into())
    }
}

/// The running copy of a game, if exactly one is running.
pub fn running(entry: &Entry, processes: &[ProcessInfo]) -> Option<ProcessInfo> {
    let mut found = processes
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case(&entry.file.game.exe));
    let first = found.next()?;
    found.next().is_none().then(|| first.clone())
}

/// Where the game's exe is: the running process, the path the user picked,
/// or the Steam library.
pub fn exe_path(
    entry: &Entry,
    running: Option<&ProcessInfo>,
    known: &KnownPaths,
) -> Option<PathBuf> {
    if let Some(info) = running
        && let Some(exe) = process::modules(info.pid)
            .ok()
            .and_then(|m| m.into_iter().next())
            .map(|m| m.path)
    {
        return Some(exe);
    }
    if let Some(path) = known.get(&entry.id)
        && path.is_file()
    {
        return Some(path.to_path_buf());
    }
    let app_id = entry.file.game.steam_app_id?;
    steam_roots()
        .into_iter()
        .find_map(|root| steam::find_game(&root, app_id, &entry.file.game.exe))
}

/// Steam's own `steam.exe`, if Steam is installed.
pub fn steam_exe() -> Option<PathBuf> {
    steam_roots()
        .into_iter()
        .map(|root| root.join("steam.exe"))
        .find(|exe| exe.is_file())
}

/// Where Steam may be installed: the path Steam saves in the registry, then
/// the usual folders.
pub fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(path) = crate::win::steam_path() {
        roots.push(path);
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(dir) = std::env::var_os(var) {
            roots.push(PathBuf::from(dir).join("Steam"));
        }
    }
    roots
}

/// Is the game ready for the plugin?
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum SetupState {
    /// Memory mods need nothing in the game.
    NotNeeded,
    /// The game's folder is not known.
    NotFound,
    /// The plugin (and perhaps BepInEx) must be installed first.
    NeedsSetup,
    /// The plugin is in the game.
    Ready,
    /// Zazam cannot set this game up, and why.
    Problem { detail: String },
    /// A 64-bit IL2CPP game without the plugin: Zazam reads it from outside,
    /// with nothing installed. Set up adds what only the plugin does (game
    /// speed, lists, properties). `detail` says why Set up cannot be done,
    /// or what to do first.
    Outside {
        #[serde(rename = "canSetUp")]
        can_set_up: bool,
        /// BepInEx is in the game, so Remove setup has something to remove.
        bepinex: bool,
        detail: Option<String>,
    },
}

pub fn setup_state(entry: &Entry, exe: Option<&Path>) -> SetupState {
    if !entry.file.game.engine.is_unity() {
        return SetupState::NotNeeded;
    }
    let Some(exe) = exe else {
        return SetupState::NotFound;
    };
    let game = match Game::locate(exe) {
        Ok(game) => game,
        Err(e) => {
            return SetupState::Problem {
                detail: e.to_string(),
            };
        }
    };
    let outside =
        entry.file.game.engine == Engine::UnityIl2Cpp && zazam_setup::reads_from_outside(&game);
    let loader = match zazam_setup::loader_for(&game) {
        Ok(loader) => loader,
        Err(e) if outside => {
            return SetupState::Outside {
                can_set_up: false,
                bepinex: false,
                detail: Some(e.to_string()),
            };
        }
        Err(e) => {
            return SetupState::Problem {
                detail: e.to_string(),
            };
        }
    };
    let state = zazam_setup::bepinex_state(&game);
    let too_new = zazam_setup::too_new(&game);
    let bepinex = matches!(state, Ok(BepInExState::Ours | BepInExState::Theirs));
    // Zazam's own BepInEx in a game that has moved to a newer Unity: the
    // game would close at start.
    let outgrown = zazam_setup::outgrown(&game);
    if bepinex && outgrown.is_none() && zazam_setup::plugin_installed(&game, loader) {
        return SetupState::Ready;
    }
    if outside {
        let detail = match (&state, too_new, outgrown) {
            (Err(e), _, _) => Some(e.to_string()),
            (Ok(BepInExState::Ours), _, Some(version)) => {
                Some(SetupError::OutgrownBepInEx(version).to_string())
            }
            (Ok(BepInExState::Missing), Some(version), _) => {
                Some(SetupError::NewUnity(version).to_string())
            }
            _ => None,
        };
        // Someone else's BepInEx may be a newer one: the plugin can go in.
        let can_set_up = match state {
            Ok(BepInExState::Theirs) => true,
            Ok(BepInExState::Ours) => outgrown.is_none(),
            Ok(BepInExState::Missing) => too_new.is_none(),
            Err(_) => false,
        };
        return SetupState::Outside {
            can_set_up,
            bepinex,
            detail,
        };
    }
    match state {
        Err(e) => SetupState::Problem {
            detail: e.to_string(),
        },
        Ok(_) => SetupState::NeedsSetup,
    }
}

/// The engine as mod files write it.
pub fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::UnityMono => "unity-mono",
        Engine::UnityIl2Cpp => "unity-il2cpp",
        Engine::Memory => "memory",
        Engine::Unreal => "unreal",
        Engine::Dotnet => "dotnet",
        Engine::Source => "source",
        Engine::Frostbite => "frostbite",
        Engine::ReEngine => "re-engine",
        Engine::Godot => "godot",
        Engine::Creation => "creation",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_paths_across_loads() {
        let dir = std::env::temp_dir().join(format!("zazam-app-paths-{}", std::process::id()));
        let file = dir.join("app-games.json");
        let mut known = KnownPaths::load(Some(file.clone()));
        assert_eq!(known.get("repo"), None);
        known
            .remember("repo", PathBuf::from("D:\\Games\\REPO\\REPO.exe"))
            .unwrap();
        let again = KnownPaths::load(Some(file));
        assert_eq!(
            again.get("repo"),
            Some(Path::new("D:\\Games\\REPO\\REPO.exe"))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_one_running_copy_counts() {
        let library = crate::library::Library::load(None);
        let repo = library.get("repo").unwrap();
        let p = |pid, name: &str| ProcessInfo {
            pid,
            name: name.into(),
        };
        assert_eq!(running(repo, &[p(1, "explorer.exe")]), None);
        assert_eq!(
            running(repo, &[p(1, "explorer.exe"), p(7, "repo.EXE")]).map(|p| p.pid),
            Some(7)
        );
        assert_eq!(running(repo, &[p(7, "REPO.exe"), p(8, "REPO.exe")]), None);
    }

    #[test]
    fn memory_games_need_no_setup() {
        let library = crate::library::Library::load(None);
        let mut entry = library.get("repo").unwrap().clone();
        assert_eq!(setup_state(&entry, None), SetupState::NotFound);
        entry.file.game.engine = Engine::Memory;
        assert_eq!(setup_state(&entry, None), SetupState::NotNeeded);
    }
}

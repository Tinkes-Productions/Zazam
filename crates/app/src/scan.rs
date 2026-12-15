//! "My games": what Zazam can do with each game installed from Steam,
//! Epic Games, the EA app or Ubisoft Connect. Everything is read from this
//! computer (the stores' own lists and the game folders); nothing is sent
//! anywhere and nothing is written.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use zazam_core::anticheat::{self, Blocklist};
use zazam_setup::{Game, Runtime};

use crate::library::Library;
use crate::stores::{self, Store, StoreGame};

/// Steam tools that are installed like games but are not games.
const NOT_GAMES: &[&str] = &[
    "steamworks common redistributables",
    "steamvr",
    "steam linux runtime",
    "proton",
    "steam audio",
    "spacewar",
    "ubisoft connect",
];

/// Which engine a game folder looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EngineKind {
    UnityMono,
    UnityIl2cpp,
    Unreal,
    /// A game on .NET Framework or .NET, like Space Engineers or Stardew Valley.
    Dotnet,
    /// A Source engine game, like Half-Life 2.
    Source,
    /// A Frostbite game, like Need for Speed Payback.
    Frostbite,
    /// An RE Engine game, like Resident Evil 4.
    ReEngine,
    /// A Godot 4 game with GDScript.
    Godot,
    /// Skyrim SE/AE/VR or Fallout 4.
    Creation,
    Other,
}

/// What Zazam can do with a game, best first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Status {
    /// A mod file for this game is in the library.
    Ready { game_id: String },
    /// A Unity or Unreal game: Zazam can find values in it by name.
    FindValues,
    /// Only memory search works, as in Cheat Engine.
    MemoryOnly,
    /// Anti-cheat or the blocklist: Zazam will not touch this game.
    Blocked { reason: String },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedGame {
    /// Tells the games apart in the scan; the game's folder.
    pub key: String,
    pub store: Store,
    pub steam_app_id: Option<u32>,
    pub name: String,
    pub engine: EngineKind,
    pub status: Status,
    /// Steam lists it as an application or tool, not a game (VRoid Studio,
    /// Wallpaper Engine). The window keeps these apart from the games.
    pub software: bool,
    /// The exe Zazam would use, when it found one.
    #[serde(skip)]
    pub exe: Option<PathBuf>,
}

/// Scans every store's games on this computer. Slow on big libraries (it
/// lists folders), so it runs off the UI thread and only when asked.
/// How far a scan is, for the loading bar in the app.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "step", rename_all = "kebab-case")]
pub enum Progress {
    /// One store's list was read: how many games it has installed.
    Store { store: Store, games: usize },
    /// Games checked so far (engine and anti-cheat), out of all of them.
    Games { done: usize, total: usize },
}

/// Every installed game and what Zazam can do with it, telling `progress`
/// how far it is.
pub fn scan_with(
    library: &Library,
    blocklist: &Blocklist,
    progress: &mut dyn FnMut(Progress),
) -> Vec<ScannedGame> {
    let mut types = std::collections::HashMap::new();
    for root in crate::locate::steam_roots() {
        types.extend(zazam_core::steam::app_types(&root));
    }
    let games: Vec<StoreGame> = stores::installed_games_with(&mut |store, games| {
        progress(Progress::Store { store, games })
    })
    .into_iter()
    .filter(|game| !is_tool(&game.name))
    .collect();
    let total = games.len();
    let mut found = Vec::with_capacity(total);
    for (i, game) in games.iter().enumerate() {
        let mut one = scan_one(game, library, blocklist);
        one.software = game
            .steam_app_id
            .and_then(|id| types.get(&id))
            .is_some_and(|kind| is_software(kind));
        found.push(one);
        // A few updates a second is plenty for a bar.
        if (i + 1) % 8 == 0 || i + 1 == total {
            progress(Progress::Games { done: i + 1, total });
        }
    }
    found
}

/// Sorts out one game: engine, anti-cheat, then whether a mod file exists.
fn scan_one(game: &StoreGame, library: &Library, blocklist: &Blocklist) -> ScannedGame {
    let (engine, exe) = detect_engine(&game.dir);
    // The exe Zazam picked may sit apart from the anti-cheat (Unreal keeps
    // it next to the project's exe, not the engine's), so every folder
    // that holds the game's binaries is checked too.
    let mut findings = match &exe {
        Some(exe) => anticheat::check_installed(exe, blocklist),
        None => Vec::new(),
    };
    for folder in binary_folders(&game.dir) {
        findings.extend(anticheat::check_installed(&folder.join("?"), blocklist));
    }
    // A game that also runs without its anti-cheat (7 Days to Die): its
    // files do not block it here; Zazam still refuses when it connects and
    // the anti-cheat is running.
    let exe_name = exe
        .as_deref()
        .and_then(|e| e.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if blocklist.anti_cheat_optional(&exe_name, game.steam_app_id) {
        findings.retain(|f| !matches!(f.evidence, anticheat::Evidence::File(_)));
    }
    // Games on the blocklist by Steam app id, even when their folder shows
    // nothing (or is not fully downloaded).
    if let Some(id) = game.steam_app_id {
        findings.extend(blocklist.by_steam_app_id(id));
    }
    let status = if !findings.is_empty() {
        let mut kinds: Vec<String> = findings.iter().map(|f| f.kind.to_string()).collect();
        kinds.sort();
        kinds.dedup();
        Status::Blocked {
            reason: kinds.join(", "),
        }
    } else if let Some(id) = mod_file_for(library, game.steam_app_id, exe.as_deref()) {
        Status::Ready { game_id: id }
    } else if matches!(engine, EngineKind::UnityMono | EngineKind::UnityIl2cpp)
        || (matches!(
            engine,
            EngineKind::Unreal
                | EngineKind::Dotnet
                | EngineKind::Source
                | EngineKind::Frostbite
                | EngineKind::ReEngine
                | EngineKind::Godot
                | EngineKind::Creation
        ) && exe.is_some())
    {
        Status::FindValues
    } else {
        Status::MemoryOnly
    };
    ScannedGame {
        key: stores::folder_key(&game.dir),
        store: game.store,
        steam_app_id: game.steam_app_id,
        name: game.name.clone(),
        engine,
        status,
        software: false,
        exe,
    }
}

/// Steam's app types that are not something to play. Games, demos, mods
/// and apps without a type stay games.
fn is_software(steam_type: &str) -> bool {
    matches!(
        steam_type,
        "application" | "tool" | "config" | "video" | "music" | "dlc" | "series" | "hardware"
    )
}

fn is_tool(name: &str) -> bool {
    let name = name.to_lowercase();
    NOT_GAMES.iter().any(|tool| name.starts_with(tool))
}

/// The library's game for this game, by Steam app ID or by exe name.
fn mod_file_for(library: &Library, app_id: Option<u32>, exe: Option<&Path>) -> Option<String> {
    let exe_name = exe
        .and_then(|e| e.file_name())
        .map(|n| n.to_string_lossy().into_owned());
    library
        .entries
        .iter()
        .find(|e| {
            (app_id.is_some() && e.file.game.steam_app_id == app_id)
                || exe_name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(&e.file.game.exe))
        })
        .map(|e| e.id.clone())
}

/// The engine and exe of a game folder. Unity games keep `<exe>_Data` next
/// to the exe, in the folder or one level down; Unreal games keep their exe
/// in `<Project>\Binaries\Win64`.
pub fn detect_engine(dir: &Path) -> (EngineKind, Option<PathBuf>) {
    let mut candidates = vec![dir.to_path_buf()];
    candidates.extend(subdirs(dir));
    for folder in &candidates {
        if let Ok(game) = Game::locate(folder) {
            match game.runtime() {
                Runtime::Mono => return (EngineKind::UnityMono, Some(game.exe)),
                Runtime::Il2Cpp => return (EngineKind::UnityIl2cpp, Some(game.exe)),
                Runtime::NotUnity => {}
            }
        }
    }
    if let Some(exe) = unreal_exe(dir) {
        return (EngineKind::Unreal, Some(exe));
    }
    if let Some(exe) = frostbite_exe(dir) {
        return (EngineKind::Frostbite, Some(exe));
    }
    if let Some(exe) = re_engine_exe(dir) {
        return (EngineKind::ReEngine, Some(exe));
    }
    if let Some(exe) = creation_exe(dir) {
        return (EngineKind::Creation, Some(exe));
    }
    if let Some((exe, csharp)) = godot_exe(dir) {
        // Godot's C# scripts run on .NET and are read like a .NET game.
        let engine = if csharp {
            EngineKind::Dotnet
        } else {
            EngineKind::Godot
        };
        return (engine, Some(exe));
    }
    if let Some(exe) = source_exe(dir) {
        return (EngineKind::Source, Some(exe));
    }
    if let Some(exe) = dotnet_exe(dir) {
        return (EngineKind::Dotnet, Some(exe));
    }
    // Older Unreal games keep the exe in `Binaries\Win64` of the game folder.
    let exe = exes(dir)
        .into_iter()
        .chain(exes(&dir.join("Binaries").join("Win64")))
        .next();
    (EngineKind::Other, exe)
}

/// The game folder and every `Binaries\Win64` in it or one level down.
fn binary_folders(dir: &Path) -> Vec<PathBuf> {
    let mut folders = vec![dir.to_path_buf(), dir.join("Binaries").join("Win64")];
    folders.extend(
        subdirs(dir)
            .into_iter()
            .map(|sub| sub.join("Binaries").join("Win64")),
    );
    folders.retain(|f| f.is_dir());
    folders
}

fn unreal_exe(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = subdirs(dir)
        .into_iter()
        // The engine's own folder holds only tools.
        .filter(|sub| {
            !sub.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("Engine"))
        })
        .flat_map(|sub| exes(&sub.join("Binaries").join("Win64")))
        .collect();
    if found.is_empty() {
        return None;
    }
    // The real game is the shipping build; the others are tools.
    found.sort_by_key(|p| {
        !p.file_name().is_some_and(|n| {
            n.to_string_lossy()
                .to_lowercase()
                .ends_with("-shipping.exe")
        })
    });
    found.into_iter().next()
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect()
}

/// The exe of a Frostbite game: its data is in `Data` with `initfs_Win32`
/// or `layout.toc`, and the game is the biggest exe beside it (the others
/// are launchers and installers).
fn frostbite_exe(dir: &Path) -> Option<PathBuf> {
    let data = dir.join("Data");
    if !data.join("initfs_Win32").is_file() && !data.join("layout.toc").is_file() {
        return None;
    }
    exes(dir)
        .into_iter()
        .max_by_key(|exe| fs::metadata(exe).map(|m| m.len()).unwrap_or(0))
}

/// The exe of an RE Engine game: its data is in `re_chunk_000.pak` beside
/// it, and the game is the biggest exe there.
fn re_engine_exe(dir: &Path) -> Option<PathBuf> {
    if !dir.join("re_chunk_000.pak").is_file() {
        return None;
    }
    exes(dir)
        .into_iter()
        .max_by_key(|exe| fs::metadata(exe).map(|m| m.len()).unwrap_or(0))
}

/// The exe of Skyrim SE/AE/VR or Fallout 4 (with its `Data` folder).
fn creation_exe(dir: &Path) -> Option<PathBuf> {
    if !dir.join("Data").is_dir() {
        return None;
    }
    exes(dir).into_iter().find(|exe| {
        exe.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| zazam_core::creation::Flavor::from_exe(n).is_some())
    })
}

/// The exe of a Godot game: its data is a `.pck` beside it (named like the
/// exe, or the only one), or packed into the exe's end (`GDPC`). Also says
/// whether the game's scripts are C# (`GodotSharp.dll` in a `data_` folder).
fn godot_exe(dir: &Path) -> Option<(PathBuf, bool)> {
    let all = exes(dir);
    let packs: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pck")))
        .collect();
    let exe = all
        .iter()
        .find(|exe| packs.iter().any(|p| p.file_stem() == exe.file_stem()))
        .or_else(|| (packs.len() == 1 && all.len() == 1).then(|| &all[0]))
        .or_else(|| all.iter().find(|exe| ends_with_pack(exe)))?
        .clone();
    let csharp = subdirs(dir).iter().any(|sub| {
        sub.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("data_"))
            && sub.join("GodotSharp.dll").is_file()
    });
    Some((exe, csharp))
}

/// Whether a Godot exe carries its game data at its end.
fn ends_with_pack(exe: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = fs::File::open(exe) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.seek(SeekFrom::End(-4)).is_ok() && file.read_exact(&mut magic).is_ok() && &magic == b"GDPC"
}

/// The exe of a 64-bit Source game: the engine's `engine.dll` is in
/// `bin\win64` (or `bin\x64`), next to the 64-bit exe or under the game
/// folder whose exe starts it.
fn source_exe(dir: &Path) -> Option<PathBuf> {
    ["win64", "x64"].iter().find_map(|arch| {
        let bin = dir.join("bin").join(arch);
        bin.join("engine.dll")
            .is_file()
            .then(|| exes(&bin).into_iter().chain(exes(dir)).next())
            .flatten()
    })
}

/// The exe of a .NET game: a .NET Framework exe, or the starter of a .NET
/// one (it has a `.runtimeconfig.json` beside it). Looked for in the game
/// folder and in `Bin64` (Space Engineers).
fn dotnet_exe(dir: &Path) -> Option<PathBuf> {
    [dir.to_path_buf(), dir.join("Bin64")]
        .iter()
        .find_map(|folder| {
            let all = exes(folder);
            let is_dotnet = |exe: &PathBuf| {
                exe.with_extension("runtimeconfig.json").is_file() || is_managed_exe(exe)
            };
            let found = all.iter().find(|exe| is_dotnet(exe))?;
            // A big native exe beside a small .NET one is the real game (like
            // Crysis Remastered); the .NET exe is a helper.
            let native_game = all.iter().any(|exe| {
                !is_dotnet(exe) && fs::metadata(exe).is_ok_and(|m| m.len() > NATIVE_GAME_SIZE)
            });
            (!native_game).then(|| found.clone())
        })
}

/// An exe at least this big is a game, not a launcher or helper.
const NATIVE_GAME_SIZE: u64 = 10 * 1024 * 1024;

/// Does the exe carry a .NET header (the PE's CLR data directory)?
fn is_managed_exe(exe: &Path) -> bool {
    use std::io::Read;
    let mut head = vec![0u8; 4096];
    let Ok(read) = fs::File::open(exe).and_then(|mut f| f.read(&mut head)) else {
        return false;
    };
    head.truncate(read);
    let u16_at = |at: usize| {
        head.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let u32_at = |at: usize| {
        head.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let Some(pe) = u32_at(0x3C).map(|o| o as usize) else {
        return false;
    };
    if head.get(pe..pe + 4) != Some(b"PE\0\0".as_slice()) {
        return false;
    }
    let optional = pe + 24;
    // The data directories start later in a 64-bit (PE32+) header.
    let directories = match u16_at(optional) {
        Some(0x10B) => optional + 96,
        Some(0x20B) => optional + 112,
        _ => return false,
    };
    // Directory 14 is the CLR runtime header.
    u32_at(directories + 14 * 8).is_some_and(|rva| rva != 0)
}

/// The exes in a folder, game exes before helpers.
pub(crate) fn game_exes(dir: &Path) -> Vec<PathBuf> {
    exes(dir)
}

fn exes(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut list: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")))
        .collect();
    list.sort();
    // Helpers that ship beside the game (crash reporters, uninstallers)
    // never come first: Isaac's folder has crash_uploader.exe before
    // isaac-ng.exe. If nothing else is there, they stay.
    let (helpers, games): (Vec<PathBuf>, Vec<PathBuf>) = list.into_iter().partition(|p| {
        p.file_stem()
            .is_some_and(|n| is_helper_exe(&n.to_string_lossy()))
    });
    if games.is_empty() { helpers } else { games }
}

/// An exe beside a game that is not the game itself.
pub(crate) fn is_helper_exe(stem: &str) -> bool {
    let name = stem.to_lowercase();
    // Anywhere in the name: no game is called this.
    const PARTS: &[&str] = &[
        "crash",
        "uploader",
        "reporter",
        "unins",
        "redist",
        "dxsetup",
        "easyanticheat",
        "battleye",
        "cefprocess",
        "webhelper",
        "errorhandler",
        "bugreport",
        "prereq",
    ];
    // Only as the start or end of the name ("Setup.exe", "GameUpdater").
    const ENDS: &[&str] = &["setup", "installer", "updater", "uninstall", "cleanup"];
    PARTS.iter().any(|part| name.contains(part))
        || ENDS
            .iter()
            .any(|end| name.starts_with(end) || name.ends_with(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Just enough of a 64-bit .NET exe: PE header and the CLR directory.
    fn managed_exe() -> Vec<u8> {
        let mut exe = vec![0u8; 1024];
        exe[0..2].copy_from_slice(b"MZ");
        exe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        exe[0x80..0x84].copy_from_slice(b"PE\0\0");
        exe[0x98..0x9A].copy_from_slice(&0x20Bu16.to_le_bytes());
        let clr = 0x98 + 112 + 14 * 8;
        exe[clr..clr + 4].copy_from_slice(&0x2000u32.to_le_bytes());
        exe
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zazam-scan-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn skips_helper_exes_beside_the_game() {
        let dir = temp("helpers");
        fs::write(dir.join("crash_uploader.exe"), b"").unwrap();
        fs::write(dir.join("isaac-ng.exe"), b"").unwrap();
        fs::write(dir.join("unins000.exe"), b"").unwrap();
        assert_eq!(exes(&dir), vec![dir.join("isaac-ng.exe")]);
        let only = temp("only-helper");
        fs::write(only.join("UnityCrashHandler64.exe"), b"").unwrap();
        assert_eq!(exes(&only).len(), 1);
    }

    #[test]
    fn tells_unity_runtimes_and_unreal_apart() {
        let mono = temp("mono");
        fs::create_dir_all(mono.join("Peli_Data/Managed")).unwrap();
        fs::write(mono.join("Peli_Data/Managed/UnityEngine.dll"), b"").unwrap();
        fs::write(mono.join("Peli.exe"), b"").unwrap();
        assert_eq!(
            detect_engine(&mono),
            (EngineKind::UnityMono, Some(mono.join("Peli.exe")))
        );

        let il2cpp = temp("il2cpp");
        fs::create_dir_all(il2cpp.join("Game_Data")).unwrap();
        fs::write(il2cpp.join("Game.exe"), b"").unwrap();
        fs::write(il2cpp.join("GameAssembly.dll"), b"").unwrap();
        assert_eq!(detect_engine(&il2cpp).0, EngineKind::UnityIl2cpp);

        let unreal = temp("unreal");
        fs::create_dir_all(unreal.join("Pal/Binaries/Win64")).unwrap();
        fs::write(unreal.join("Pal/Binaries/Win64/Pal-CrashReporter.exe"), b"").unwrap();
        fs::write(
            unreal.join("Pal/Binaries/Win64/Pal-Win64-Shipping.exe"),
            b"",
        )
        .unwrap();
        fs::write(unreal.join("Palworld.exe"), b"").unwrap();
        assert_eq!(
            detect_engine(&unreal),
            (
                EngineKind::Unreal,
                Some(unreal.join("Pal/Binaries/Win64/Pal-Win64-Shipping.exe"))
            )
        );

        // Fortnite-like: Engine\Binaries\Win64 holds only tools.
        let engine = temp("engine");
        fs::create_dir_all(engine.join("Engine/Binaries/Win64")).unwrap();
        fs::write(
            engine.join("Engine/Binaries/Win64/UninstallHelper-Win64-Shipping.exe"),
            b"",
        )
        .unwrap();
        fs::create_dir_all(engine.join("Game/Binaries/Win64")).unwrap();
        fs::write(
            engine.join("Game/Binaries/Win64/Game-Win64-Shipping.exe"),
            b"",
        )
        .unwrap();
        assert_eq!(
            detect_engine(&engine).1,
            Some(engine.join("Game/Binaries/Win64/Game-Win64-Shipping.exe"))
        );

        let dotnet = temp("dotnet");
        fs::create_dir_all(dotnet.join("Bin64")).unwrap();
        fs::write(dotnet.join("Bin64/SpaceGame.exe"), managed_exe()).unwrap();
        assert_eq!(
            detect_engine(&dotnet),
            (EngineKind::Dotnet, Some(dotnet.join("Bin64/SpaceGame.exe")))
        );
        let core = temp("core");
        fs::write(core.join("Farm.exe"), b"MZ").unwrap();
        fs::write(core.join("Farm.runtimeconfig.json"), b"{}").unwrap();
        assert_eq!(detect_engine(&core).0, EngineKind::Dotnet);
        // Crysis Remastered: a .NET helper beside the big native game.
        let crysis = temp("crysis");
        fs::create_dir_all(crysis.join("Bin64")).unwrap();
        fs::write(crysis.join("Bin64/Helper.exe"), managed_exe()).unwrap();
        fs::File::create(crysis.join("Bin64/CrysisRemastered.exe"))
            .unwrap()
            .set_len(NATIVE_GAME_SIZE + 1)
            .unwrap();
        assert_eq!(detect_engine(&crysis).0, EngineKind::Other);

        let source = temp("source");
        fs::create_dir_all(source.join("bin/win64")).unwrap();
        fs::write(source.join("bin/win64/engine.dll"), b"").unwrap();
        fs::write(source.join("bin/win64/hl2.exe"), b"").unwrap();
        fs::write(source.join("hl2.exe"), b"").unwrap();
        assert_eq!(
            detect_engine(&source),
            (EngineKind::Source, Some(source.join("bin/win64/hl2.exe")))
        );

        let frostbite = temp("frostbite");
        fs::create_dir_all(frostbite.join("Data")).unwrap();
        fs::write(frostbite.join("Data/layout.toc"), b"").unwrap();
        fs::write(frostbite.join("NFS20.exe"), vec![0u8; 4096]).unwrap();
        fs::write(frostbite.join("Cleanup.exe"), b"").unwrap();
        assert_eq!(
            detect_engine(&frostbite),
            (EngineKind::Frostbite, Some(frostbite.join("NFS20.exe")))
        );

        let capcom = temp("re-engine");
        fs::write(capcom.join("re_chunk_000.pak"), b"").unwrap();
        fs::write(capcom.join("re4.exe"), vec![0u8; 4096]).unwrap();
        fs::write(capcom.join("CrashReport.exe"), b"").unwrap();
        assert_eq!(
            detect_engine(&capcom),
            (EngineKind::ReEngine, Some(capcom.join("re4.exe")))
        );

        let skyrim = temp("skyrim");
        fs::create_dir_all(skyrim.join("Data")).unwrap();
        fs::write(skyrim.join("SkyrimSE.exe"), b"").unwrap();
        fs::write(skyrim.join("SkyrimSELauncher.exe"), b"").unwrap();
        assert_eq!(
            detect_engine(&skyrim),
            (EngineKind::Creation, Some(skyrim.join("SkyrimSE.exe")))
        );

        let godot = temp("godot");
        fs::write(godot.join("Brotato.pck"), b"").unwrap();
        fs::write(godot.join("Brotato.exe"), b"").unwrap();
        fs::write(godot.join("Launcher.exe"), b"").unwrap();
        assert_eq!(
            detect_engine(&godot),
            (EngineKind::Godot, Some(godot.join("Brotato.exe")))
        );
        let packed = temp("godot-packed");
        fs::write(packed.join("game.exe"), b"MZ....GDPC").unwrap();
        assert_eq!(detect_engine(&packed).0, EngineKind::Godot);
        let csharp = temp("godot-csharp");
        fs::write(csharp.join("game.pck"), b"").unwrap();
        fs::write(csharp.join("game.exe"), b"").unwrap();
        fs::create_dir_all(csharp.join("data_game_windows_x86_64")).unwrap();
        fs::write(csharp.join("data_game_windows_x86_64/GodotSharp.dll"), b"").unwrap();
        assert_eq!(
            detect_engine(&csharp),
            (EngineKind::Dotnet, Some(csharp.join("game.exe")))
        );

        let other = temp("other");
        fs::write(other.join("game.exe"), b"").unwrap();
        assert_eq!(detect_engine(&other).0, EngineKind::Other);

        for dir in [
            mono, il2cpp, unreal, engine, dotnet, core, crysis, source, frostbite, capcom, skyrim,
            godot, packed, csharp, other,
        ] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Prints what the scan finds on this computer:
    /// `cargo test -p zazam-app scans_this_computer -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn scans_this_computer() {
        let started = std::time::Instant::now();
        let games = scan_with(
            &Library::load(None),
            &Blocklist::builtin().unwrap(),
            &mut |_| {},
        );
        for g in &games {
            println!("{:?} {:?} {:?} {}", g.store, g.status, g.engine, g.name);
        }
        println!("{} games in {:?}", games.len(), started.elapsed());
    }

    #[test]
    fn games_get_the_right_status() {
        let library = Library::load(None);
        let blocklist = Blocklist::builtin().unwrap();
        let base = temp("status");
        // Like a Steam library: the anti-cheat search stops at common.
        let root = base.join("common");

        let mono = root.join("Some Unity Game");
        fs::create_dir_all(mono.join("Some_Data/Managed")).unwrap();
        fs::write(mono.join("Some_Data/Managed/UnityEngine.dll"), b"").unwrap();
        fs::write(mono.join("Some.exe"), b"").unwrap();
        let game = |id, name: &str, dir: &Path| StoreGame {
            store: Store::Steam,
            steam_app_id: Some(id),
            name: name.into(),
            dir: dir.to_path_buf(),
        };
        assert_eq!(
            scan_one(&game(1, "Some", &mono), &library, &blocklist).status,
            Status::FindValues
        );
        // R.E.P.O. has a built-in mod file.
        assert_eq!(
            scan_one(&game(3241660, "R.E.P.O.", &mono), &library, &blocklist).status,
            Status::Ready {
                game_id: "repo".into()
            }
        );

        let guarded = root.join("Guarded");
        fs::create_dir_all(guarded.join("EasyAntiCheat")).unwrap();
        fs::write(guarded.join("Guarded.exe"), b"").unwrap();
        assert!(matches!(
            scan_one(&game(2, "Guarded", &guarded), &library, &blocklist).status,
            Status::Blocked { .. }
        ));

        // Rocket League-like: the anti-cheat is in Binaries\Win64, and no exe
        // sits in the game folder itself.
        let old = root.join("Old");
        fs::create_dir_all(old.join("Binaries/Win64/EasyAntiCheat")).unwrap();
        fs::write(old.join("Binaries/Win64/Old.exe"), b"").unwrap();
        assert!(matches!(
            scan_one(&game(4, "Old", &old), &library, &blocklist).status,
            Status::Blocked { .. }
        ));

        assert!(is_tool("Steamworks Common Redistributables"));
        assert!(is_tool("Proton 9.0"));
        assert!(!is_tool("Hollow Knight"));
        fs::remove_dir_all(base).unwrap();
    }
}

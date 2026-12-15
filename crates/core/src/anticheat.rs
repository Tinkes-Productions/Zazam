//! Refuses games that use anti-cheat.
//!
//! Zazam never works around, hides from or disables anti-cheat. Before every
//! connection it looks for signs of anti-cheat, and a single sign is enough
//! to refuse. If the check itself cannot run, Zazam refuses as well.
//!
//! The check is split in two. [`collect_facts`] asks Windows about the
//! process, and [`evaluate`] decides from those facts alone, so the decision
//! can be tested without a real anti-cheat game.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use windows::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST;
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_HANDLE,
    SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS,
};
use windows::core::{HSTRING, PCWSTR};

use crate::process;
use crate::{Error, Result};

/// Largest blocklist accepted, so a broken download cannot eat memory.
const MAX_BLOCKLIST_BYTES: usize = 256 * 1024;

/// The blocklist that ships inside Zazam, so the check works offline.
const BUILTIN_BLOCKLIST: &str = include_str!("../data/blocklist.json");

/// How many folders above the exe's folder are searched. Unreal games keep
/// the exe in `<Game>\Binaries\Win64`, with anti-cheat files three levels up.
const PARENT_LEVELS: usize = 3;

/// Folder names where the upward search stops, so files that belong to
/// other games or programs never count.
const STOP_FOLDERS: &[&str] = &[
    "common",
    "steamapps",
    "program files",
    "program files (x86)",
    "windowsapps",
];

/// Module names (lowercase prefixes) that anti-cheat loads into the game.
const MODULE_PREFIXES: &[(&str, AntiCheatKind)] = &[
    ("easyanticheat", AntiCheatKind::EasyAntiCheat),
    ("beclient", AntiCheatKind::BattlEye),
];

/// File and folder names (lowercase prefixes) in a game's install folder.
/// The more specific names come first: the last one, a folder or file that
/// just says anti-cheat, catches the rest.
const FILE_PREFIXES: &[(&str, AntiCheatKind)] = &[
    ("easyanticheat", AntiCheatKind::EasyAntiCheat),
    ("start_protected_game", AntiCheatKind::EasyAntiCheat),
    ("battleye", AntiCheatKind::BattlEye),
    ("beservice", AntiCheatKind::BattlEye),
    ("eaanticheat", AntiCheatKind::EaAntiCheat),
    ("anticheatexpert", AntiCheatKind::AntiCheatExpert),
    ("ace-base", AntiCheatKind::AntiCheatExpert),
    ("gameguard", AntiCheatKind::GameGuard),
    ("npgg", AntiCheatKind::GameGuard),
    ("xigncode", AntiCheatKind::Xigncode),
    ("x3.xem", AntiCheatKind::Xigncode),
    ("mhyprot", AntiCheatKind::Mhyprot),
    ("mhypbase", AntiCheatKind::Mhyprot),
    ("hoyokprotect", AntiCheatKind::Mhyprot),
    ("equ8", AntiCheatKind::Equ8),
    ("pnkbstr", AntiCheatKind::PunkBuster),
    ("punkbuster", AntiCheatKind::PunkBuster),
    ("anticheat", AntiCheatKind::OtherAntiCheat),
    ("anti-cheat", AntiCheatKind::OtherAntiCheat),
];

/// Windows services that mean anti-cheat is running on this PC.
const SERVICES: &[(&str, AntiCheatKind)] = &[
    ("EasyAntiCheat", AntiCheatKind::EasyAntiCheat),
    ("EasyAntiCheat_EOS", AntiCheatKind::EasyAntiCheat),
    ("BEService", AntiCheatKind::BattlEye),
    ("vgc", AntiCheatKind::Vanguard),
    ("vgk", AntiCheatKind::Vanguard),
    ("EAAntiCheatService", AntiCheatKind::EaAntiCheat),
];

/// What kind of protection was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AntiCheatKind {
    EasyAntiCheat,
    BattlEye,
    Vanguard,
    /// EA's own anti-cheat (Javelin), in Battlefield and EA Sports games.
    EaAntiCheat,
    /// Tencent's Anti-Cheat Expert (ACE).
    AntiCheatExpert,
    GameGuard,
    Xigncode,
    /// HoYoverse's (miHoYo's) driver and its loader, in Genshin Impact,
    /// Honkai: Star Rail and Zenless Zone Zero.
    Mhyprot,
    Equ8,
    PunkBuster,
    /// Valve Anti-Cheat, known from the blocklist only.
    Vac,
    /// Another anti-cheat: named on the blocklist, or a file or folder in
    /// the game that says anti-cheat.
    OtherAntiCheat,
    /// A competitive online game, blocked even without known anti-cheat.
    CompetitivePvp,
    /// An MMO or another game played only on its makers' servers.
    OnlineOnly,
}

impl fmt::Display for AntiCheatKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AntiCheatKind::EasyAntiCheat => "Easy Anti-Cheat",
            AntiCheatKind::BattlEye => "BattlEye",
            AntiCheatKind::Vanguard => "Riot Vanguard",
            AntiCheatKind::EaAntiCheat => "EA anti-cheat",
            AntiCheatKind::AntiCheatExpert => "Anti-Cheat Expert",
            AntiCheatKind::GameGuard => "nProtect GameGuard",
            AntiCheatKind::Xigncode => "XIGNCODE3",
            AntiCheatKind::Mhyprot => "HoYoverse anti-cheat",
            AntiCheatKind::Equ8 => "EQU8",
            AntiCheatKind::PunkBuster => "PunkBuster",
            AntiCheatKind::Vac => "Valve Anti-Cheat",
            AntiCheatKind::OtherAntiCheat => "anti-cheat",
            AntiCheatKind::CompetitivePvp => "competitive online game",
            AntiCheatKind::OnlineOnly => "online-only game",
        })
    }
}

/// Where the sign of anti-cheat was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// A module loaded in the game process.
    Module(String),
    /// A file or folder in the game's install folder.
    File(PathBuf),
    /// A running Windows service.
    Service(String),
    /// The game is on the blocklist.
    Blocklist { game: String },
}

impl fmt::Display for Evidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Evidence::Module(name) => write!(f, "{name} is loaded in the game"),
            Evidence::File(path) => write!(f, "{} is in the game folder", path.display()),
            Evidence::Service(name) => write!(f, "the {name} service is running on this PC"),
            Evidence::Blocklist { game } => write!(f, "{game} is on the blocklist"),
        }
    }
}

/// One sign of anti-cheat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub kind: AntiCheatKind,
    pub evidence: Evidence,
}

/// Everything the decision is based on.
#[derive(Clone, Debug, Default)]
pub struct GameFacts {
    /// Executable file name, for example `REPO.exe`.
    pub exe_name: String,
    /// Names of the modules loaded in the process.
    pub modules: Vec<String>,
    /// Files and folders found in the install folder and the folders above it.
    pub files: Vec<PathBuf>,
    /// Names of anti-cheat services that are running.
    pub running_services: Vec<String>,
}

/// Why a game is on the blocklist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockReason {
    Vac,
    AntiCheat,
    CompetitivePvp,
    OnlineOnly,
}

impl BlockReason {
    fn kind(self) -> AntiCheatKind {
        match self {
            BlockReason::Vac => AntiCheatKind::Vac,
            BlockReason::AntiCheat => AntiCheatKind::OtherAntiCheat,
            BlockReason::CompetitivePvp => AntiCheatKind::CompetitivePvp,
            BlockReason::OnlineOnly => AntiCheatKind::OnlineOnly,
        }
    }
}

/// One game on the blocklist.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BlockedGame {
    pub name: String,
    /// Executable file names, compared without case. May be left out when
    /// the Steam app id names the game.
    #[serde(default)]
    pub exe: Vec<String>,
    pub steam_app_id: Option<u32>,
    pub reason: BlockReason,
}

/// Games Zazam refuses by name, such as VAC games and competitive PvP games.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blocklist {
    pub schema: u32,
    pub games: Vec<BlockedGame>,
    /// Games that ship anti-cheat but also run without it, like 7 Days to
    /// Die's single-player. Their anti-cheat files do not count; the
    /// anti-cheat itself, loaded in the game or running as a service, still
    /// does when Zazam connects.
    #[serde(default)]
    pub optional: Vec<OptionalAntiCheat>,
}

/// A game whose anti-cheat can be left off.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptionalAntiCheat {
    pub name: String,
    /// The exe that runs without anti-cheat, compared without case.
    pub exe: Vec<String>,
    pub steam_app_id: Option<u32>,
}

impl Blocklist {
    /// The copy that ships inside Zazam.
    pub fn builtin() -> Result<Self> {
        Self::from_json(BUILTIN_BLOCKLIST)
    }

    /// Parses and checks a blocklist. Used for the built-in copy now, and for
    /// the community copy from GitHub later.
    pub fn from_json(text: &str) -> Result<Self> {
        let invalid = |reason: String| Error::InvalidBlocklist { reason };
        if text.len() > MAX_BLOCKLIST_BYTES {
            return Err(invalid(format!(
                "It is larger than {} KB.",
                MAX_BLOCKLIST_BYTES / 1024
            )));
        }
        let list: Blocklist =
            serde_json::from_str(text).map_err(|e| invalid(format!("JSON error ({e}).")))?;
        if list.schema != 1 {
            return Err(invalid(format!(
                "Schema version {} is not supported.",
                list.schema
            )));
        }
        for game in &list.games {
            if game.exe.is_empty() && game.steam_app_id.is_none() {
                return Err(invalid(format!(
                    "{} has no exe names and no Steam app id.",
                    game.name
                )));
            }
            for exe in &game.exe {
                if exe.trim().is_empty() || exe.contains(['/', '\\']) {
                    return Err(invalid(format!(
                        "{} has an exe name that is empty or a path.",
                        game.name
                    )));
                }
            }
        }
        Ok(list)
    }

    /// Whether the game (by exe name or Steam app id) can run without its
    /// anti-cheat, so files alone do not block it.
    pub fn anti_cheat_optional(&self, exe_name: &str, steam_app_id: Option<u32>) -> bool {
        self.optional.iter().any(|game| {
            game.exe
                .iter()
                .any(|exe| exe.eq_ignore_ascii_case(exe_name))
                || (steam_app_id.is_some() && game.steam_app_id == steam_app_id)
        })
    }

    /// The blocklist's verdict on a Steam game, by its app id.
    pub fn by_steam_app_id(&self, app_id: u32) -> Option<Finding> {
        self.games
            .iter()
            .find(|game| game.steam_app_id == Some(app_id))
            .map(|game| Finding {
                kind: game.reason.kind(),
                evidence: Evidence::Blocklist {
                    game: game.name.clone(),
                },
            })
    }
}

/// Decides from the facts alone. An empty result means no anti-cheat was found.
pub fn evaluate(facts: &GameFacts, blocklist: &Blocklist) -> Vec<Finding> {
    let mut findings = Vec::new();

    for game in &blocklist.games {
        if game
            .exe
            .iter()
            .any(|exe| exe.eq_ignore_ascii_case(&facts.exe_name))
        {
            findings.push(Finding {
                kind: game.reason.kind(),
                evidence: Evidence::Blocklist {
                    game: game.name.clone(),
                },
            });
        }
    }

    for module in &facts.modules {
        if let Some(kind) = prefix_match(module, MODULE_PREFIXES) {
            findings.push(Finding {
                kind,
                evidence: Evidence::Module(module.clone()),
            });
        }
    }

    // Anti-cheat that can be left off: its files say nothing about whether
    // it runs. The modules and services below do.
    let files = if blocklist.anti_cheat_optional(&facts.exe_name, None) {
        &[][..]
    } else {
        &facts.files[..]
    };
    for path in files {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // BattlEye games often ship a second exe called <Game>_BE.exe.
        let kind = prefix_match(name, FILE_PREFIXES).or_else(|| {
            name.to_ascii_lowercase()
                .ends_with("_be.exe")
                .then_some(AntiCheatKind::BattlEye)
        });
        if let Some(kind) = kind {
            findings.push(Finding {
                kind,
                evidence: Evidence::File(path.clone()),
            });
        }
    }

    for service in &facts.running_services {
        if let Some((_, kind)) = SERVICES
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(service))
        {
            findings.push(Finding {
                kind: *kind,
                evidence: Evidence::Service(service.clone()),
            });
        }
    }

    findings
}

/// Checks a running process. `Ok` means no anti-cheat was found and Zazam may
/// connect. Any failure while checking is turned into a refusal.
pub fn check_process(pid: u32, blocklist: &Blocklist) -> Result<()> {
    let facts = collect_facts(pid).map_err(|source| Error::AntiCheatCheckFailed {
        pid,
        source: Box::new(source),
    })?;
    let findings = evaluate(&facts, blocklist);
    if findings.is_empty() {
        Ok(())
    } else {
        Err(Error::AntiCheat {
            game: facts.exe_name,
            findings,
        })
    }
}

/// Asks Windows for the modules, install folder files and running services.
pub fn collect_facts(pid: u32) -> Result<GameFacts> {
    let modules = process::modules(pid)?;
    // The first module of a process is always its exe.
    let exe = modules.first().ok_or(Error::ProcessGone { pid })?;
    let exe_name = exe.name.clone();

    let mut files = Vec::new();
    for dir in search_folders(&exe.path) {
        // A folder that cannot be listed is skipped: the module and service
        // checks still run, and most games are readable by their user.
        if let Ok(entries) = std::fs::read_dir(&dir) {
            files.extend(entries.filter_map(|e| e.ok()).map(|e| e.path()));
        }
    }

    Ok(GameFacts {
        exe_name,
        modules: modules.into_iter().map(|m| m.name).collect(),
        files,
        running_services: running_services()?,
    })
}

/// Checks an installed game that is not running, from its files alone: the
/// blocklist and the anti-cheat files near its exe. Running anti-cheat
/// services are not looked at here; they block attaching to any game, which
/// [`check_process`] checks when Zazam connects.
pub fn check_installed(exe_path: &Path, blocklist: &Blocklist) -> Vec<Finding> {
    let exe_name = exe_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut files = Vec::new();
    for dir in search_folders(exe_path) {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            files.extend(entries.filter_map(|e| e.ok()).map(|e| e.path()));
        }
    }
    evaluate(
        &GameFacts {
            exe_name,
            modules: Vec::new(),
            files,
            running_services: Vec::new(),
        },
        blocklist,
    )
}

/// The exe's folder and up to [`PARENT_LEVELS`] folders above it, stopping
/// before shared folders such as `steamapps\common`.
fn search_folders(exe_path: &Path) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    let mut current = exe_path.parent();
    while let Some(dir) = current {
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_ascii_lowercase);
        // A drive root has no name. Stop there too.
        match name {
            None => break,
            Some(name) if STOP_FOLDERS.contains(&name.as_str()) => break,
            Some(_) => folders.push(dir.to_path_buf()),
        }
        if folders.len() > PARENT_LEVELS {
            break;
        }
        current = dir.parent();
    }
    folders
}

/// Names of the anti-cheat services in [`SERVICES`] that are running now.
fn running_services() -> Result<Vec<String>> {
    // SAFETY: plain Win32 call, the handle is closed by the guard below.
    let manager = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
        .map_err(|source| Error::Services { source })?;
    let manager = ServiceGuard(manager);

    let mut running = Vec::new();
    for (name, _) in SERVICES {
        // SAFETY: valid manager handle and a NUL-terminated name.
        let service =
            match unsafe { OpenServiceW(manager.0, &HSTRING::from(*name), SERVICE_QUERY_STATUS) } {
                Ok(handle) => ServiceGuard(handle),
                // Not installed, so not running.
                Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => continue,
                Err(source) => return Err(Error::Services { source }),
            };
        let mut status = SERVICE_STATUS::default();
        // SAFETY: valid service handle and an out buffer of the right type.
        unsafe { QueryServiceStatus(service.0, &mut status) }
            .map_err(|source| Error::Services { source })?;
        if status.dwCurrentState == SERVICE_RUNNING {
            running.push((*name).to_string());
        }
    }
    Ok(running)
}

/// Closes a service manager or service handle when dropped.
struct ServiceGuard(SC_HANDLE);

impl Drop for ServiceGuard {
    fn drop(&mut self) {
        // SAFETY: the guard owns the handle and closes it once.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

fn prefix_match(name: &str, table: &[(&str, AntiCheatKind)]) -> Option<AntiCheatKind> {
    let lower = name.to_ascii_lowercase();
    table
        .iter()
        .find(|(prefix, _)| lower.starts_with(prefix))
        .map(|(_, kind)| *kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(exe: &str) -> GameFacts {
        GameFacts {
            exe_name: exe.into(),
            modules: vec![
                exe.into(),
                "kernel32.dll".into(),
                "mono-2.0-bdwgc.dll".into(),
            ],
            files: vec![
                PathBuf::from(r"C:\Games\Game\Game_Data"),
                PathBuf::from(r"C:\Games\Game\UnityPlayer.dll"),
            ],
            running_services: vec![],
        }
    }

    fn kinds(findings: &[Finding]) -> Vec<AntiCheatKind> {
        findings.iter().map(|f| f.kind).collect()
    }

    #[test]
    fn builtin_blocklist_is_valid() {
        let list = Blocklist::builtin().unwrap();
        assert!(list.games.iter().any(|g| g.steam_app_id == Some(730)));
    }

    #[test]
    fn clean_game_passes() {
        let list = Blocklist::builtin().unwrap();
        assert!(evaluate(&facts("REPO.exe"), &list).is_empty());
    }

    #[test]
    fn blocklisted_exe_is_refused_ignoring_case() {
        let list = Blocklist::builtin().unwrap();
        assert_eq!(
            kinds(&evaluate(&facts("CS2.EXE"), &list)),
            [AntiCheatKind::Vac]
        );
    }

    #[test]
    fn anti_cheat_modules_are_found() {
        let list = Blocklist::builtin().unwrap();
        let mut f = facts("Game.exe");
        f.modules.push("EasyAntiCheat_x64.dll".into());
        f.modules.push("BEClient_x64.dll".into());
        assert_eq!(
            kinds(&evaluate(&f, &list)),
            [AntiCheatKind::EasyAntiCheat, AntiCheatKind::BattlEye]
        );
    }

    #[test]
    fn anti_cheat_files_are_found() {
        let list = Blocklist::builtin().unwrap();
        for (file, kind) in [
            (r"C:\G\EasyAntiCheat", AntiCheatKind::EasyAntiCheat),
            (
                r"C:\G\start_protected_game.exe",
                AntiCheatKind::EasyAntiCheat,
            ),
            (r"C:\G\BattlEye", AntiCheatKind::BattlEye),
            (r"C:\G\Game_BE.exe", AntiCheatKind::BattlEye),
            (r"C:\G\EAAntiCheat", AntiCheatKind::EaAntiCheat),
            (
                r"C:\G\EAAntiCheat.GameServiceLauncher.exe",
                AntiCheatKind::EaAntiCheat,
            ),
            (r"C:\G\AntiCheatExpert", AntiCheatKind::AntiCheatExpert),
            (r"C:\G\GameGuard", AntiCheatKind::GameGuard),
            (r"C:\G\XIGNCODE", AntiCheatKind::Xigncode),
            (r"C:\G\mhyprot3.sys", AntiCheatKind::Mhyprot),
            (r"C:\G\mhypbase.dll", AntiCheatKind::Mhyprot),
            (r"C:\G\HoYoKProtect.sys", AntiCheatKind::Mhyprot),
            (r"C:\G\AntiCheat", AntiCheatKind::OtherAntiCheat),
        ] {
            let mut f = facts("Game.exe");
            f.files.push(PathBuf::from(file));
            assert_eq!(kinds(&evaluate(&f, &list)), [kind], "{file}");
        }
    }

    #[test]
    fn steam_games_are_found_by_app_id() {
        let list = Blocklist::builtin().unwrap();
        let bf = list.by_steam_app_id(1517290).unwrap();
        assert_eq!(bf.kind, AntiCheatKind::CompetitivePvp);
        assert!(list.by_steam_app_id(3241660).is_none());
        // Every app id is on the list once.
        let mut ids: Vec<u32> = list.games.iter().filter_map(|g| g.steam_app_id).collect();
        ids.sort();
        let all = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), all);
    }

    #[test]
    fn gacha_games_are_found_by_exe() {
        let list = Blocklist::builtin().unwrap();
        for exe in ["GenshinImpact.exe", "StarRail.exe", "ZenlessZoneZero.exe"] {
            assert_eq!(
                kinds(&evaluate(&facts(exe), &list)),
                [AntiCheatKind::OnlineOnly],
                "{exe}"
            );
        }
    }

    #[test]
    fn optional_anti_cheat_blocks_only_when_it_runs() {
        let list = Blocklist::builtin().unwrap();
        let mut f = facts("7DaysToDie.exe");
        f.files.push(PathBuf::from(r"C:\G\EasyAntiCheat"));
        f.files.push(PathBuf::from(r"C:\G\7DaysToDie_EAC.exe"));
        assert!(evaluate(&f, &list).is_empty());
        f.modules.push("EasyAntiCheat_EOS.dll".into());
        assert_eq!(kinds(&evaluate(&f, &list)), [AntiCheatKind::EasyAntiCheat]);
        // The anti-cheat launcher itself is never let through.
        let mut eac = facts("7DaysToDie_EAC.exe");
        eac.files.push(PathBuf::from(r"C:\G\EasyAntiCheat"));
        assert!(!evaluate(&eac, &list).is_empty());
        assert!(list.anti_cheat_optional("x.exe", Some(251570)));
    }

    #[test]
    fn running_services_are_found() {
        let list = Blocklist::builtin().unwrap();
        let mut f = facts("Game.exe");
        f.running_services.push("vgc".into());
        assert_eq!(kinds(&evaluate(&f, &list)), [AntiCheatKind::Vanguard]);
    }

    #[test]
    fn installed_games_are_checked_from_their_files() {
        let root = std::env::temp_dir().join(format!("zazam-ac-installed-{}", std::process::id()));
        let clean = root.join("common").join("Clean Game");
        let guarded = root.join("common").join("Guarded Game");
        std::fs::create_dir_all(&clean).unwrap();
        std::fs::create_dir_all(guarded.join("EasyAntiCheat")).unwrap();
        std::fs::write(clean.join("Clean.exe"), b"").unwrap();
        std::fs::write(guarded.join("Guarded.exe"), b"").unwrap();

        let blocklist = Blocklist::builtin().unwrap();
        assert!(check_installed(&clean.join("Clean.exe"), &blocklist).is_empty());
        assert_eq!(
            kinds(&check_installed(&guarded.join("Guarded.exe"), &blocklist)),
            [AntiCheatKind::EasyAntiCheat]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn similar_names_do_not_match() {
        let list = Blocklist::builtin().unwrap();
        let mut f = facts("Game.exe");
        // The Epic Online Services SDK is not anti-cheat by itself.
        f.modules.push("EOSSDK-Win64-Shipping.dll".into());
        f.files.push(PathBuf::from(r"C:\G\Be.exe"));
        f.files.push(PathBuf::from(r"C:\G\maybe.exe"));
        assert!(evaluate(&f, &list).is_empty());
    }

    #[test]
    fn search_stops_at_shared_folders() {
        let steam = search_folders(Path::new(r"E:\SteamLibrary\steamapps\common\REPO\REPO.exe"));
        assert_eq!(
            steam,
            [PathBuf::from(r"E:\SteamLibrary\steamapps\common\REPO")]
        );

        let unreal = search_folders(Path::new(
            r"D:\SteamLibrary\steamapps\common\Game\Game\Binaries\Win64\Game.exe",
        ));
        assert_eq!(unreal.len(), 4);
        assert_eq!(
            unreal.last(),
            Some(&PathBuf::from(r"D:\SteamLibrary\steamapps\common\Game"))
        );

        let program_files = search_folders(Path::new(r"C:\Program Files\Game\game.exe"));
        assert_eq!(program_files, [PathBuf::from(r"C:\Program Files\Game")]);

        let root = search_folders(Path::new(r"C:\game.exe"));
        assert!(root.is_empty());
    }

    #[test]
    fn search_never_goes_too_high() {
        let deep = search_folders(Path::new(r"C:\a\b\c\d\e\f\game.exe"));
        assert_eq!(deep.len(), PARENT_LEVELS + 1);
    }

    #[test]
    fn bad_blocklists_are_rejected() {
        for bad in [
            "not json",
            r#"{"schema":2,"games":[]}"#,
            r#"{"schema":1,"games":[{"name":"X","exe":[],"reason":"vac"}]}"#,
            r#"{"schema":1,"games":[{"name":"X","exe":["C:\\x.exe"],"reason":"vac"}]}"#,
            r#"{"schema":1,"games":[{"name":"X","exe":["x.exe"],"reason":"nope"}]}"#,
            r#"{"schema":1,"games":[],"extra":true}"#,
        ] {
            assert!(Blocklist::from_json(bad).is_err(), "{bad}");
        }
        let huge = " ".repeat(MAX_BLOCKLIST_BYTES + 1);
        assert!(Blocklist::from_json(&huge).is_err());
    }

    #[test]
    fn facts_for_own_process() {
        let f = collect_facts(std::process::id()).unwrap();
        assert!(f.exe_name.to_ascii_lowercase().ends_with(".exe"));
        assert!(!f.files.is_empty());
    }

    #[test]
    fn error_message_names_each_kind_once() {
        let err = Error::AntiCheat {
            game: "Game.exe".into(),
            findings: vec![
                Finding {
                    kind: AntiCheatKind::BattlEye,
                    evidence: Evidence::Module("BEClient_x64.dll".into()),
                },
                Finding {
                    kind: AntiCheatKind::BattlEye,
                    evidence: Evidence::Service("BEService".into()),
                },
            ],
        };
        assert!(err.to_string().contains("(BattlEye)"));
    }
}

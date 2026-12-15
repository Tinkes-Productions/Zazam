//! The Zazam desktop app.
//!
//! A list of games on the left; for the picked game, one button to set it up
//! (BepInEx and the Zazam plugin for Unity games), then switches, sliders and
//! buttons for its cheats. The window is plain HTML in `ui`; everything that
//! touches a game happens here in Rust, through the same crates as the
//! `zazam` command line tool.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod applog;
mod art;
mod clr;
mod feedback;
mod leftover;
mod library;
mod locate;
mod repair;
mod saves;
mod scan;
mod session;
mod stores;
mod update;
mod win;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use zazam_core::anticheat::{self, Blocklist};
use zazam_core::draft::{self, DraftGame, Suggestion};
use zazam_core::modfile::{
    self, Category, Engine, ModFile, ModKind, ModValue, ModValueType, Scope as ModScope, Target,
    Tested,
};
use zazam_core::process;
use zazam_core::steam;
use zazam_ipc::{Found, FoundType, Scope as IpcScope, Value};
use zazam_setup::Game;

use library::{Entry, Library, Source};
use locate::{KnownPaths, SetupState};
use session::{Action, GuidedCmd, Session, SessionView};
use zazam_core::guided::Answer;
use zazam_core::value_names;

struct AppState {
    library: Mutex<Library>,
    known: Mutex<KnownPaths>,
    session: Mutex<Option<Session>>,
    /// The last Find values answer: the game's id and what was found.
    found: Mutex<Option<(String, Vec<Found>)>>,
    /// The last My games scan, kept for Add.
    scanned: Mutex<Vec<scan::ScannedGame>>,
    /// Tile pictures already read, by `kind:id`; `None` when there is none.
    art: Mutex<HashMap<String, Option<String>>>,
    /// Game page banners already read, by game id.
    banners: Mutex<HashMap<String, Option<art::Banner>>>,
    /// Cheats the last run left on (Zazam crashed or was closed by force),
    /// told to the window once.
    left_on: Mutex<Option<leftover::LeftOn>>,
    /// The mod file from before the last change made in the window.
    file_undo: Mutex<Option<FileUndo>>,
}

/// A mod file as it was before a change made in the window (a cheat removed
/// or edited), so Undo can put it back.
struct FileUndo {
    game_id: String,
    path: PathBuf,
    /// The text before the change; `None` when the file was new (a copy of
    /// a built-in file), so Undo deletes it and the built-in one is used.
    before: Option<String>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `%APPDATA%\Zazam\mods`: the user's own mod files.
fn user_mods_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("Zazam").join("mods"))
}

/// `%LOCALAPPDATA%\Zazam\app-games.json`: game exes the user picked.
fn known_paths_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|dir| PathBuf::from(dir).join("Zazam").join("app-games.json"))
}

/// `%LOCALAPPDATA%\Zazam\settings.json`: the app's own settings (the theme).
fn settings_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|dir| PathBuf::from(dir).join("Zazam").join("settings.json"))
}

/// The themes the window knows. Anything else reads as the default.
const THEMES: [&str; 8] = [
    "dark", "midnight", "ember", "abyss", "sakura", "forest", "oled", "custom",
];

/// The colour the "One colour" theme starts from until one is picked.
const THEME_COLOR: &str = "#8e1b3a";

/// A colour as the window's colour picker gives it: `#rrggbb`.
fn is_hex_color(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// The colour of the "One colour" theme.
#[tauri::command]
fn get_theme_color() -> String {
    read_settings()["themeColor"]
        .as_str()
        .filter(|c| is_hex_color(c))
        .unwrap_or(THEME_COLOR)
        .to_ascii_lowercase()
}

#[tauri::command]
fn set_theme_color(color: String) -> Result<(), String> {
    if !is_hex_color(&color) {
        return Err(format!("{color} is not a colour like #8e1b3a."));
    }
    write_setting(
        "themeColor",
        serde_json::Value::String(color.to_ascii_lowercase()),
    )
}

/// The saved theme, "dark" when nothing is saved.
#[tauri::command]
fn get_theme() -> String {
    settings_file()
        .and_then(|file| std::fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| value.get("theme")?.as_str().map(str::to_owned))
        .filter(|theme| THEMES.contains(&theme.as_str()))
        .unwrap_or_else(|| THEMES[0].to_owned())
}

fn read_settings() -> serde_json::Value {
    settings_file()
        .and_then(|file| std::fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}))
}

fn write_setting(key: &str, value: serde_json::Value) -> Result<(), String> {
    let file = settings_file().ok_or("The LOCALAPPDATA folder is not set.")?;
    let mut settings = read_settings();
    settings[key] = value;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    std::fs::write(&file, text).map_err(|e| e.to_string())
}

/// Whether hotkeys beep; on unless turned off.
#[tauri::command]
fn get_hotkey_sound() -> bool {
    read_settings()["hotkeySound"].as_bool().unwrap_or(true)
}

#[tauri::command]
fn set_hotkey_sound(on: bool) -> Result<(), String> {
    win::HOTKEY_SOUND.store(on, std::sync::atomic::Ordering::Relaxed);
    write_setting("hotkeySound", serde_json::Value::Bool(on))
}

/// Saves the theme, keeping any other settings in the file.
#[tauri::command]
fn set_theme(theme: String) -> Result<(), String> {
    if !THEMES.contains(&theme.as_str()) {
        return Err(format!("Unknown theme {theme}."));
    }
    let file = settings_file().ok_or("The LOCALAPPDATA folder is not set.")?;
    let mut settings = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    settings["theme"] = serde_json::Value::String(theme);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    std::fs::write(&file, text).map_err(|e| e.to_string())
}

/// A game in the list.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GameSummary {
    id: String,
    name: String,
    exe: String,
    engine: &'static str,
    steam_app_id: Option<u32>,
    user_file: bool,
    running: bool,
    pid: Option<u32>,
    path: Option<String>,
    setup: SetupState,
    mod_count: usize,
    /// How many of its cheats someone tried in the real game.
    verified_count: usize,
    /// What its cheats change, for the icons on its cover: health, stamina,
    /// ammo, money, speed, items.
    features: Vec<&'static str>,
    /// The user has this game: it is installed, the mod file is their own,
    /// or Steam's files on this computer show it in their library. Built-in
    /// mods for other games show only under Moddable games.
    owned: bool,
    /// "demo" or "dedicated-server" when the cheats were read from those
    /// instead of the full game.
    made_from: Option<&'static str>,
}

/// A cheat as the window shows it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModView {
    id: String,
    name: String,
    description: Option<String>,
    category: &'static str,
    kind: &'static str,
    value_type: &'static str,
    value: Option<ModValue>,
    min: Option<f64>,
    max: Option<f64>,
    hotkey: Option<String>,
    /// A slider's second hotkey, which lowers the value.
    hotkey_down: Option<String>,
    /// A key to hold: on (or at `hold_value`) only while it is down.
    hold_hotkey: Option<String>,
    hold_value: Option<f64>,
    /// A freeze that fills the value up only below this percent of it.
    refill_below: Option<f64>,
    /// Each object keeps its own value (a freeze or refill).
    keep_each: bool,
    /// How much one hotkey press moves a slider.
    step: f64,
    /// Something to know before using the cheat.
    note: Option<String>,
    /// Works online too: the value is only on this computer.
    local_only: bool,
    /// The day someone tried it in the real game and it worked.
    verified: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GameDetail {
    #[serde(flatten)]
    summary: GameSummary,
    author: String,
    mods: Vec<ModView>,
    /// Can be played online; Zazam turns cheats off there.
    has_multiplayer: bool,
    /// Its cheats stay on in co-op with friends.
    co_op: bool,
    /// Shown when the installed version is not one the mods were tested with.
    version_note: Option<String>,
    /// The user's own mod file for this game, if it has one.
    mod_file: Option<String>,
    /// Another exe from the game's folder that is running while the game's
    /// own exe is not: the mod file probably names the wrong exe.
    other_exe: Option<String>,
    /// The installed game's version: Steam's build id, else the exe's size
    /// and time. The window notices when it changes (the game updated).
    build: Option<String>,
    /// Anti-cheat found next to the game's exe (or the game is on the
    /// blocklist). Zazam refuses to connect to it, so the page says so
    /// before the player starts the game.
    anti_cheat: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LibraryView {
    games: Vec<GameSummary>,
    problems: Vec<String>,
    mods_folder: Option<String>,
}

fn summary(entry: &Entry, processes: &[process::ProcessInfo], known: &KnownPaths) -> GameSummary {
    let running = locate::running(entry, processes);
    let exe = locate::exe_path(entry, running.as_ref(), known);
    let user_file = matches!(entry.source, Source::User(_));
    let owned = user_file
        || exe.is_some()
        || entry
            .file
            .game
            .steam_app_id
            .is_some_and(|id| owned_steam_games().contains(&id));
    GameSummary {
        owned,
        made_from: entry.file.game.made_from.map(|m| match m {
            modfile::MadeFrom::Demo => "demo",
            modfile::MadeFrom::DedicatedServer => "dedicated-server",
        }),
        id: entry.id.clone(),
        name: entry.file.game.name.clone(),
        exe: entry.file.game.exe.clone(),
        engine: locate::engine_name(entry.file.game.engine),
        steam_app_id: entry.file.game.steam_app_id,
        user_file,
        running: running.is_some(),
        pid: running.as_ref().map(|p| p.pid),
        path: exe.as_ref().map(|p| p.display().to_string()),
        setup: locate::setup_state(entry, exe.as_deref()),
        mod_count: entry.file.mods.len(),
        features: features(&entry.file.mods),
        verified_count: entry
            .file
            .mods
            .iter()
            .filter(|m| m.verified.is_some())
            .count(),
    }
}

/// What a game's cheats change, from their names and groups, in a fixed
/// order: health, stamina, ammo, money, speed, items.
fn features(mods: &[modfile::Mod]) -> Vec<&'static str> {
    const WORDS: [(&str, &[&str]); 6] = [
        (
            "health",
            &["health", "hp", "life", "lives", "god", "invincib", "damage"],
        ),
        (
            "stamina",
            &[
                "stamina", "energy", "hunger", "thirst", "oxygen", "food", "water", "sanity",
                "warmth",
            ],
        ),
        (
            "ammo",
            &["ammo", "reload", "bullet", "magazine", "shell", "arrow"],
        ),
        (
            "money",
            &[
                "money", "cash", "coin", "gold", "credit", "currency", "dollar", "gem", "scrap",
                "point",
            ],
        ),
        ("speed", &["speed", "run", "walk", "jump", "slow", "fast"]),
        (
            "items",
            &[
                "item",
                "inventory",
                "resource",
                "material",
                "wood",
                "stone",
                "ore",
            ],
        ),
    ];
    WORDS
        .iter()
        .filter(|(feature, words)| {
            mods.iter().any(|m| {
                let name = m.name.to_lowercase();
                words.iter().any(|w| name.contains(w))
                    || (*feature == "items"
                        && matches!(m.category, Category::Inventory | Category::Crafting))
            })
        })
        .map(|(feature, _)| *feature)
        .collect()
}

/// How long the list of the user's Steam games is kept before it is read
/// again (a game bought while Zazam is open shows up after this).
const OWNED_FRESH: Duration = Duration::from_secs(60);

/// The Steam app ids in the library of whoever uses this computer, from
/// Steam's files here. Read on this computer only and never sent anywhere.
fn owned_steam_games() -> Arc<HashSet<u32>> {
    static OWNED: Mutex<Option<(Instant, Arc<HashSet<u32>>)>> = Mutex::new(None);
    let mut cached = lock(&OWNED);
    if let Some((_, ids)) = cached.as_ref().filter(|(at, _)| at.elapsed() < OWNED_FRESH) {
        return ids.clone();
    }
    let ids: Arc<HashSet<u32>> = Arc::new(
        locate::steam_roots()
            .iter()
            .flat_map(|root| zazam_core::steam::owned_app_ids(root))
            .collect(),
    );
    *cached = Some((Instant::now(), ids.clone()));
    ids
}

fn mod_view(m: &modfile::Mod) -> ModView {
    ModView {
        id: m.id.clone(),
        name: m.name.clone(),
        description: m.description.clone(),
        category: match m.category {
            Category::Player => "player",
            Category::Combat => "combat",
            Category::Movement => "movement",
            Category::Stealth => "stealth",
            Category::Crafting => "crafting",
            Category::Vehicles => "vehicles",
            Category::Inventory => "inventory",
            Category::World => "world",
            Category::Stats => "stats",
            Category::Other => "other",
        },
        kind: match m.kind {
            ModKind::Set => "set",
            ModKind::Freeze => "freeze",
            ModKind::Add => "add",
            ModKind::Multiply => "multiply",
            ModKind::Toggle => "toggle",
            ModKind::Slider => "slider",
            ModKind::Gain => "gain",
        },
        value_type: match m.value_type {
            ModValueType::Int => "int",
            ModValueType::Float => "float",
            ModValueType::Bool => "bool",
            ModValueType::U8 => "u8",
            ModValueType::I32 => "i32",
            ModValueType::I64 => "i64",
            ModValueType::F32 => "f32",
            ModValueType::F64 => "f64",
        },
        value: m.value,
        min: m.min,
        max: m.max,
        hotkey: m.hotkey().map(|h| h.to_string()),
        hotkey_down: m.hotkey_down().map(|h| h.to_string()),
        hold_hotkey: m.hold_hotkey().map(|h| h.to_string()),
        hold_value: m.hold_value,
        verified: m.verified.clone(),
        refill_below: m.refill_below,
        keep_each: m.keep_each,
        step: m.slider_step(),
        note: m.note.clone(),
        local_only: m.local_only,
    }
}

fn version_note(file: &ModFile, exe: Option<&Path>) -> Option<String> {
    let build = exe
        .zip(file.game.steam_app_id)
        .and_then(|(exe, id)| steam::build_id(exe, id));
    match file.tested(build.as_deref()) {
        Tested::No { build } if !file.tested_builds.is_empty() => Some(format!(
            "These cheats were not tested with this version of the game (Steam build {build}). Some may not work."
        )),
        _ => None,
    }
}

/// The exes in the game's folder and two levels below it, by file name.
fn folder_exes(exe: &Path) -> Vec<PathBuf> {
    let Some(top) = exe.parent() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut dirs = vec![(top.to_path_buf(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for item in read.flatten().take(2000) {
            let path = item.path();
            if path.is_dir() {
                if depth < 2 {
                    dirs.push((path, depth + 1));
                }
            } else if path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
            {
                found.push(path);
            }
        }
    }
    found
}

fn other_running_exe(exe: &Path, processes: &[process::ProcessInfo]) -> Option<String> {
    let own = exe.file_name()?.to_string_lossy().to_lowercase();
    folder_exes(exe)
        .into_iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .filter(|name| name.to_lowercase() != own)
        .filter(|name| !scan::is_helper_exe(name.trim_end_matches(".exe")))
        .find(|name| processes.iter().any(|p| p.name.eq_ignore_ascii_case(name)))
}

/// Makes `exe_name` (an exe in the game's folder) the game's exe: the
/// user's mod file is rewritten (a built-in one is copied first) and the
/// path remembered. Returns the game's new id.
#[tauri::command]
async fn switch_exe(
    state: State<'_, AppState>,
    id: String,
    exe_name: String,
) -> Result<String, String> {
    let entry = entry(&state, &id)?;
    let current = locate::exe_path(&entry, None, &lock(&state.known))
        .ok_or("Zazam does not know where the game is.")?;
    let path = folder_exes(&current)
        .into_iter()
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&exe_name))
        })
        .ok_or_else(|| format!("{exe_name} is not in the game's folder."))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(exe_name);
    let user_path = match &entry.source {
        Source::User(p) => p.clone(),
        Source::BuiltIn => {
            let dir = user_mods_dir().ok_or("The APPDATA folder is not set.")?;
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let p = dir.join(format!("{}.json", entry.id));
            fs::write(&p, &entry.text).map_err(|e| e.to_string())?;
            p
        }
    };
    repair::rewrite(&user_path, &entry.text, &name)?;
    let new_id = library::game_id(&name);
    lock(&state.known).remember(&new_id, path)?;
    *lock(&state.library) = Library::load(user_mods_dir().as_deref());
    applog::line(&format!("{id}: game exe switched to {name}"));
    Ok(new_id)
}

/// Something that changes when the game updates.
fn game_build(exe: Option<&Path>, app_id: Option<u32>) -> Option<String> {
    let exe = exe?;
    if let Some(build) = app_id.and_then(|id| steam::build_id(exe, id)) {
        return Some(format!("steam:{build}"));
    }
    let meta = fs::metadata(exe).ok()?;
    let time = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(format!("exe:{}:{time}", meta.len()))
}

fn entry(state: &AppState, id: &str) -> Result<Entry, String> {
    lock(&state.library)
        .get(id)
        .cloned()
        .ok_or_else(|| "Zazam does not know that game any more. Reload the list.".into())
}

#[tauri::command]
async fn list_games(state: State<'_, AppState>) -> Result<LibraryView, String> {
    let processes = process::list().unwrap_or_default();
    let library = lock(&state.library);
    let known = lock(&state.known);
    Ok(LibraryView {
        games: library
            .entries
            .iter()
            .map(|e| summary(e, &processes, &known))
            .collect(),
        problems: library.problems.clone(),
        mods_folder: user_mods_dir().map(|d| d.display().to_string()),
    })
}

#[tauri::command]
async fn game_detail(state: State<'_, AppState>, id: String) -> Result<GameDetail, String> {
    let entry = entry(&state, &id)?;
    let processes = process::list().unwrap_or_default();
    let summary = summary(&entry, &processes, &lock(&state.known));
    let exe = summary.path.as_deref().map(Path::new);
    let other_exe = if summary.running {
        None
    } else {
        exe.and_then(|exe| other_running_exe(exe, &processes))
    };
    let anti_cheat = exe.and_then(installed_anti_cheat);
    Ok(GameDetail {
        anti_cheat,
        other_exe,
        build: game_build(exe, entry.file.game.steam_app_id),
        version_note: version_note(&entry.file, exe),
        mod_file: match &entry.source {
            Source::User(path) => Some(path.display().to_string()),
            Source::BuiltIn => None,
        },
        author: entry.file.author.clone(),
        mods: entry.file.mods.iter().map(mod_view).collect(),
        has_multiplayer: entry
            .file
            .multiplayer
            .as_ref()
            .is_some_and(|mp| mp.has_multiplayer),
        co_op: entry.file.multiplayer.as_ref().is_some_and(|mp| {
            mp.has_multiplayer && mp.mode == zazam_core::modfile::MultiplayerMode::Coop
        }),
        summary,
    })
}

/// The anti-cheat an installed game comes with, in words (`Easy Anti-Cheat`),
/// from the files near its exe and the blocklist.
fn installed_anti_cheat(exe: &Path) -> Option<String> {
    let blocklist = Blocklist::builtin().ok()?;
    let mut kinds: Vec<String> = anticheat::check_installed(exe, &blocklist)
        .iter()
        .map(|f| f.kind.to_string())
        .collect();
    kinds.sort();
    kinds.dedup();
    (!kinds.is_empty()).then(|| kinds.join(", "))
}

/// What a setup did, in words for the window.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetupResult {
    message: String,
    restart_needed: bool,
}

#[tauri::command]
async fn setup_game(state: State<'_, AppState>, id: String) -> Result<SetupResult, String> {
    let entry = entry(&state, &id)?;
    let processes = process::list().unwrap_or_default();
    let running = locate::running(&entry, &processes);
    let exe = locate::exe_path(&entry, running.as_ref(), &lock(&state.known))
        .ok_or("Zazam could not find the game. Use Locate game to show where its exe is.")?;
    tauri::async_runtime::spawn_blocking(move || install(&exe, running.map(|p| p.pid)))
        .await
        .map_err(|_| "The setup stopped unexpectedly.".to_string())?
}

fn install(exe: &Path, running_pid: Option<u32>) -> Result<SetupResult, String> {
    if let Some(pid) = running_pid {
        // Setting up a game with anti-cheat would only lead to a ban later.
        let blocklist = Blocklist::builtin().map_err(|e| e.to_string())?;
        anticheat::check_process(pid, &blocklist).map_err(|e| e.to_string())?;
    }
    let game = Game::locate(exe).map_err(|e| e.to_string())?;
    let loader = zazam_setup::loader_for(&game).map_err(|e| e.to_string())?;
    let payload = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .and_then(|dir| zazam_setup::find_payload(loader, &dir));
    let report = zazam_setup::install(&game, zazam_setup::download_bepinex, payload.as_deref())
        .map_err(|e| e.to_string())?;
    if !report.installed_plugin {
        return Err(format!(
            "BepInEx is in the game now, but the Zazam plugin ({}) was not found next to Zazam. Put the built plugin next to zazam-app.exe and press Set up again.",
            loader.payload_file
        ));
    }
    let mut message = format!("Installed {} and the Zazam plugin.", loader.name);
    if let Some(name) = report.loader_renamed {
        message.push_str(&format!(
            " Another tool already uses winhttp.dll, so the loader went in as {name} and both stay."
        ));
    }
    if !report.installed_bepinex {
        message = "Installed the Zazam plugin. The game already had BepInEx.".into();
    }
    let il2cpp = loader.is_il2cpp();
    if il2cpp && report.installed_bepinex {
        message
            .push_str(" The first start takes a minute or more while BepInEx reads the game once.");
    }
    if running_pid.is_some() {
        message.push_str(" Restart the game once so the plugin loads.");
    }
    Ok(SetupResult {
        message,
        restart_needed: running_pid.is_some(),
    })
}

/// Puts this Zazam's plugin into a Unity game that has an older one, so new
/// cheat kinds (refill) work there without Set up again. Works only while
/// the game is closed; a game without the plugin is left alone. Returns
/// whether the game's plugin was older than this Zazam's.
fn update_game_plugin(exe: &Path) -> bool {
    let Ok(game) = Game::locate(exe) else {
        return false;
    };
    let Ok(loader) = zazam_setup::loader_for(&game) else {
        return false;
    };
    let Some(payload) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .and_then(|dir| zazam_setup::find_payload(loader, &dir))
    else {
        return false;
    };
    if zazam_setup::plugin_is_current(&game, loader, &payload) != Some(false) {
        return false;
    }
    match zazam_setup::update_plugin(&game, loader, &payload) {
        Ok(_) => applog::line(&format!(
            "Updated the Zazam plugin in {}",
            game.dir.display()
        )),
        Err(e) => applog::line(&format!(
            "The Zazam plugin in {} is older, not updated yet: {e}",
            game.dir.display()
        )),
    }
    true
}

#[tauri::command]
async fn remove_setup(state: State<'_, AppState>, id: String) -> Result<String, String> {
    let entry = entry(&state, &id)?;
    let processes = process::list().unwrap_or_default();
    let running = locate::running(&entry, &processes);
    let exe = locate::exe_path(&entry, running.as_ref(), &lock(&state.known))
        .ok_or("Zazam could not find the game.")?;
    let game = Game::locate(&exe).map_err(|e| e.to_string())?;
    let report = zazam_setup::remove(&game).map_err(|e| e.to_string())?;
    let mut text = String::from(if report.removed_plugin || report.removed_bepinex {
        "Removed Zazam from the game."
    } else {
        "Zazam was not installed in the game."
    });
    if report.removed_bepinex {
        text.push_str(" BepInEx was removed too, because Zazam had installed it.");
    } else if report.kept_bepinex_for_other_mods {
        text.push_str(" BepInEx stays, because other mods use it.");
    }
    Ok(text)
}

/// Lets the user show where the game's exe is, when Zazam cannot find it.
#[tauri::command]
async fn locate_game(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<bool, String> {
    let entry = entry(&state, &id)?;
    let dialog = app
        .dialog()
        .file()
        .add_filter(&entry.file.game.name, &["exe"]);
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_file())
        .await
        .map_err(|_| "The file window closed unexpectedly.".to_string())?;
    let Some(path) = picked.and_then(|p| p.into_path().ok()) else {
        return Ok(false);
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !name.eq_ignore_ascii_case(&entry.file.game.exe) {
        return Err(format!(
            "That is {name}, but {} runs from {}.",
            entry.file.game.name, entry.file.game.exe
        ));
    }
    lock(&state.known).remember(&entry.id, path)?;
    Ok(true)
}

/// Starts the game. A Steam game goes through Steam's own exe
/// (`steam.exe -applaunch`), which also starts Steam when it is closed.
/// Otherwise the game's exe is started from its own folder. The
/// `steam://` link is the last resort, because it depends on the link
/// being registered and fails without a word when it is not.
#[tauri::command]
async fn launch_game(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let entry = entry(&state, &id)?;
    let app_id = entry.file.game.steam_app_id;
    let exe = locate::exe_path(&entry, None, &lock(&state.known));
    if entry.file.game.engine.is_unity()
        && let Some(exe) = exe.clone()
    {
        let _ = tauri::async_runtime::spawn_blocking(move || update_game_plugin(&exe)).await;
    }
    if let Some(app_id) = app_id
        && let Some(steam) = locate::steam_exe()
    {
        return Process::new(&steam)
            .arg("-applaunch")
            .arg(app_id.to_string())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Zazam could not start Steam ({e})."));
    }
    if let Some(exe) = exe {
        let mut command = Process::new(&exe);
        if let Some(dir) = exe.parent() {
            command.current_dir(dir);
        }
        return command
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Zazam could not start {} ({e}).", exe.display()));
    }
    let Some(app_id) = app_id else {
        return Err("Zazam could not find the game. Use Locate game first.".into());
    };
    Process::new("explorer.exe")
        .arg(format!("steam://rungameid/{app_id}"))
        .spawn()
        .map(|_| ())
        .map_err(|_| "Zazam could not ask Steam to start the game.".into())
}

#[tauri::command]
async fn attach(state: State<'_, AppState>, id: String) -> Result<SessionView, String> {
    let entry = entry(&state, &id)?;
    // One game at a time: connecting another puts the first one's values back.
    let old = lock(&state.session).take();
    drop(old);
    let processes = process::list().map_err(|e| e.to_string())?;
    let running = locate::running(&entry, &processes).ok_or(format!(
        "{} is not running. Start the game first.",
        entry.file.game.name
    ))?;
    // A game that runs an older plugin gets the new one for its next start
    // (if Windows lets the file be replaced now), and the window says so.
    let old_plugin_exe = entry
        .file
        .game
        .engine
        .is_unity()
        .then(|| locate::exe_path(&entry, Some(&running), &lock(&state.known)))
        .flatten();
    // An IL2CPP game without the plugin is read from outside.
    let outside = matches!(
        locate::setup_state(&entry, old_plugin_exe.as_deref()),
        SetupState::Outside { .. }
    );
    let session = tauri::async_runtime::spawn_blocking(move || {
        let session = Session::start(entry, running.pid, outside)?;
        if old_plugin_exe.is_some_and(|exe| update_game_plugin(&exe)) {
            session.note_old_plugin();
        }
        Ok::<_, String>(session)
    })
    .await
    .map_err(|_| "Connecting stopped unexpectedly.".to_string())??;
    let view = session.view();
    *lock(&state.session) = Some(session);
    Ok(view)
}

#[tauri::command]
async fn detach(state: State<'_, AppState>) -> Result<(), String> {
    let session = lock(&state.session).take();
    // Dropping the session puts every value back; that waits for the game.
    tauri::async_runtime::spawn_blocking(move || drop(session))
        .await
        .map_err(|_| "Disconnecting stopped unexpectedly.".to_string())
}

/// The connected game, if any. A session that ended by itself is returned
/// once more, so the window can say why, and then forgotten.
#[tauri::command]
async fn session_state(state: State<'_, AppState>) -> Result<Option<SessionView>, String> {
    let mut slot = lock(&state.session);
    let Some(view) = slot.as_ref().map(Session::view) else {
        return Ok(None);
    };
    if view.ended.is_some() {
        *slot = None;
    }
    Ok(Some(view))
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ActionArg {
    On,
    Off,
    Apply,
}

#[tauri::command]
async fn mod_action(
    state: State<'_, AppState>,
    mod_id: String,
    action: ActionArg,
    value: Option<f64>,
) -> Result<SessionView, String> {
    let action = match action {
        ActionArg::On => Action::On,
        ActionArg::Off => Action::Off,
        ActionArg::Apply => Action::Apply(value),
    };
    // The session's thread does the work; the lock is only held to reach it.
    let slot = lock(&state.session);
    let session = slot
        .as_ref()
        .ok_or("No game is connected. Press Connect first.")?;
    session.apply(&mod_id, action)?;
    Ok(session.view())
}

/// Switches every cheat off (also Ctrl+Shift+End while the game is connected).
#[tauri::command]
async fn all_off(state: State<'_, AppState>) -> Result<SessionView, String> {
    let slot = lock(&state.session);
    let session = slot
        .as_ref()
        .ok_or("No game is connected. Press Connect first.")?;
    session.all_off()?;
    Ok(session.view())
}

/// Puts back the value from before the last one-time change (Undo).
#[tauri::command]
async fn undo_change(state: State<'_, AppState>) -> Result<String, String> {
    let slot = lock(&state.session);
    let session = slot
        .as_ref()
        .ok_or("No game is connected. Press Connect first.")?;
    session.undo()
}

/// Cheats for this player only, or for every player in the game.
#[tauri::command]
async fn set_team(state: State<'_, AppState>, on: bool) -> Result<SessionView, String> {
    let slot = lock(&state.session);
    let session = slot
        .as_ref()
        .ok_or("No game is connected. Press Connect first.")?;
    session.set_team(on)?;
    Ok(session.view())
}

/// Copies a mod file the user picked into the mods folder, after checking it.
#[tauri::command]
async fn add_mod_file(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let dialog = app.dialog().file().add_filter("Zazam mod file", &["json"]);
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_file())
        .await
        .map_err(|_| "The file window closed unexpectedly.".to_string())?;
    let Some(path) = picked.and_then(|p| p.into_path().ok()) else {
        return Ok(None);
    };
    let file = modfile::load(&path).map_err(|e| e.to_string())?;
    let dir = user_mods_dir().ok_or("The APPDATA folder is not set.")?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let id = library::game_id(&file.game.exe);
    fs::copy(&path, dir.join(format!("{id}.json"))).map_err(|e| e.to_string())?;
    *lock(&state.library) = Library::load(Some(&dir));
    Ok(Some(id))
}

/// A value Find values found, as the window shows it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FoundView {
    index: usize,
    class: String,
    path: String,
    is_static: bool,
    kind: String,
    value: Option<Value>,
    count: u32,
    max: bool,
    /// How sure the finder is; higher is better.
    score: i32,
    /// A readable name for a value the path names by a code (a resource).
    label: Option<String>,
    /// What the cheat would be called.
    cheat_name: String,
    /// The kind's name to show, like "Run speed".
    kind_label: String,
    /// The group it belongs to, like `shooting`.
    group: String,
    /// The game already has a cheat for this value.
    known: bool,
}

fn suggestion(f: &Found) -> Suggestion {
    Suggestion {
        class: f.class.clone(),
        path: f.path.clone(),
        scope: match f.scope {
            IpcScope::Static => ModScope::Static,
            IpcScope::All => ModScope::All,
            IpcScope::LocalPlayer => ModScope::LocalPlayer,
        },
        kind: f.kind.clone(),
        value_type: match f.value_type {
            FoundType::Bool => ModValueType::Bool,
            FoundType::Int => ModValueType::Int,
            FoundType::Float => ModValueType::Float,
        },
        value: f.value.map(|v| match v {
            Value::Bool(b) => ModValue::Bool(b),
            Value::Int(i) => ModValue::Int(i),
            Value::Float(x) => ModValue::Float(x),
        }),
        max: f.max,
        label: f.label.clone(),
    }
}

/// True if a mod already changes this class and path (in any scope).
fn has_cheat_for(file: &ModFile, f: &Found) -> bool {
    file.mods.iter().any(|m| match &m.target {
        Target::Unity(t) => t.class == f.class && t.path == f.path,
        Target::Memory(_) => false,
    })
}

/// What Find values answers: the values, and per group what was found and
/// what is still missing.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FinderView {
    items: Vec<FoundView>,
    groups: Vec<GroupView>,
}

/// A group of cheats players look for, like Shooting.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GroupView {
    id: String,
    name: String,
    wants: Vec<WantView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WantView {
    label: String,
    /// Find values found a value that gives it.
    found: bool,
    /// Searches that find it by playing.
    guides: Vec<GuideView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GuideView {
    id: String,
    label: String,
}

/// Every group with what `kinds` covers. With no kinds (a game whose
/// values have no names), everything is to be found by playing.
fn groups_view(kinds: &[String]) -> Vec<GroupView> {
    let t = value_names::taxonomy();
    t.groups
        .iter()
        .filter(|g| !g.wants.is_empty())
        .map(|g| GroupView {
            id: g.id.clone(),
            name: g.name.clone(),
            wants: g
                .wants
                .iter()
                .map(|w| WantView {
                    label: w.label.clone(),
                    found: w.kinds.iter().any(|k| kinds.contains(k)),
                    guides: w
                        .guides
                        .iter()
                        .filter_map(|id| t.guide(id))
                        .map(|guide| GuideView {
                            id: guide.id.clone(),
                            label: guide.label.clone(),
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect()
}

/// The groups of cheats and the searches that find them by playing, for
/// games whose values have no names.
#[tauri::command]
async fn value_guides() -> Result<Vec<GroupView>, String> {
    Ok(groups_view(&[]))
}

/// Asks the connected game for values that look worth changing.
#[tauri::command]
async fn find_values(state: State<'_, AppState>) -> Result<FinderView, String> {
    let (game_id, found) = {
        let slot = lock(&state.session);
        let session = slot
            .as_ref()
            .ok_or("No game is connected. Press Connect first.")?;
        (session.view().game_id, session.discover()?)
    };
    let entry = entry(&state, &game_id)?;
    let views = found
        .iter()
        .enumerate()
        .map(|(index, f)| FoundView {
            index,
            class: f.class.clone(),
            path: f.path.clone(),
            is_static: f.scope == IpcScope::Static,
            kind: f.kind.clone(),
            value: f.value,
            count: f.count,
            max: f.max,
            score: f.score,
            label: f.label.clone(),
            cheat_name: suggestion(f).cheat_name(),
            kind_label: value_names::taxonomy()
                .kind(&f.kind)
                .map(|k| k.label.clone())
                .unwrap_or_else(|| f.kind.clone()),
            group: value_names::taxonomy()
                .kind(&f.kind)
                .map_or_else(|| "other".to_string(), |k| k.group.clone()),
            known: has_cheat_for(&entry.file, f),
        })
        .collect();
    let kinds: Vec<String> = found.iter().map(|f| f.kind.clone()).collect();
    *lock(&state.found) = Some((game_id, found));
    Ok(FinderView {
        items: views,
        groups: groups_view(&kinds),
    })
}

/// A step of Find by playing, as the window sends it.
#[derive(Deserialize)]
#[serde(tag = "step", rename_all = "kebab-case")]
enum GuidedArg {
    Open {
        guide: String,
    },
    Start {
        number: Option<String>,
    },
    Number {
        number: String,
    },
    Up,
    Down,
    Same,
    Changed,
    #[serde(rename_all = "camelCase")]
    Use {
        address: usize,
        value_type: String,
        value: f64,
        freeze: bool,
    },
    Release {
        address: usize,
    },
    Close,
}

/// Find by playing: a guided search in the connected game's memory.
#[tauri::command]
async fn guided_search(state: State<'_, AppState>, arg: GuidedArg) -> Result<SessionView, String> {
    let cmd = match arg {
        GuidedArg::Open { guide } => GuidedCmd::Open(guide),
        GuidedArg::Start { number } => GuidedCmd::Start(number),
        GuidedArg::Number { number } => GuidedCmd::Next(Answer::Number(number)),
        GuidedArg::Up => GuidedCmd::Next(Answer::Up),
        GuidedArg::Down => GuidedCmd::Next(Answer::Down),
        GuidedArg::Same => GuidedCmd::Next(Answer::Same),
        GuidedArg::Changed => GuidedCmd::Next(Answer::Changed),
        GuidedArg::Use {
            address,
            value_type,
            value,
            freeze,
        } => GuidedCmd::Use {
            address,
            value_type,
            value,
            freeze,
        },
        GuidedArg::Release { address } => GuidedCmd::Release(address),
        GuidedArg::Close => GuidedCmd::Close,
    };
    // A first search reads all the game's memory: off the window's thread.
    let session = {
        let slot = lock(&state.session);
        let session = slot
            .as_ref()
            .ok_or("No game is connected. Press Connect first.")?;
        session.handle()
    };
    tauri::async_runtime::spawn_blocking(move || {
        session.guided(cmd)?;
        Ok(session.view())
    })
    .await
    .map_err(|_| "The search stopped unexpectedly.".to_string())?
}

/// Saves a value found by playing as a cheat in the game's mod file, when
/// it sits in the game's own static memory (`game.exe+offset`), so it
/// works the next time the game starts too.
#[tauri::command]
async fn save_found(state: State<'_, AppState>, address: usize) -> Result<String, String> {
    let (game_id, kept) = {
        let slot = lock(&state.session);
        let session = slot
            .as_ref()
            .ok_or("No game is connected. Press Connect first.")?;
        let view = session.view();
        let kept = view
            .kept
            .iter()
            .find(|k| k.address == address)
            .cloned()
            .ok_or("Keep or set the value first.")?;
        (view.game_id, kept)
    };
    let entry = entry(&state, &game_id)?;
    if entry.file.game.engine != Engine::Memory {
        return Err("This value works while you play. Saving it is for games Zazam reads by memory; in this game, Find values saves cheats by name.".into());
    }
    let (module, offset) = kept.module_offset.clone().ok_or(
        "This value moves every time the game starts, so it works only while you play now. Saving it needs a pointer path, which Zazam can't find by itself yet.",
    )?;
    let text = draft::add_memory_mod(
        &entry.text,
        &draft::MemoryFind {
            label: kept.label.clone(),
            module,
            offset,
            value_type: kept.value_type.clone(),
            value: kept.value,
            frozen: kept.frozen,
            kind: kept.kind.clone(),
        },
    )
    .map_err(|e| e.to_string())?;
    save_user_file(&state, &entry, &game_id, text)
}

/// Writes a game's mod file to the user's mods folder (a copy of the
/// built-in one, the first time) and has the session use it.
fn save_user_file(
    state: &AppState,
    entry: &Entry,
    game_id: &str,
    text: String,
) -> Result<String, String> {
    let dir = user_mods_dir().ok_or("The APPDATA folder is not set.")?;
    let path = match &entry.source {
        Source::User(path) => path.clone(),
        Source::BuiltIn => dir.join(format!("{}.json", entry.id)),
    };
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let before = fs::read_to_string(&path).ok();
    fs::write(&path, text).map_err(|e| format!("Zazam could not save {}: {e}", path.display()))?;
    *lock(&state.file_undo) = Some(FileUndo {
        game_id: game_id.to_string(),
        path: path.clone(),
        before,
    });
    reload_after_change(state, &dir, game_id);
    Ok(path.display().to_string())
}

/// Reads the mod files again after one changed, and gives a connected
/// session the game's new file.
fn reload_after_change(state: &AppState, dir: &Path, game_id: &str) {
    *lock(&state.library) = Library::load(Some(dir));
    if let Some(fresh) = lock(&state.library).get(game_id).cloned()
        && let Some(session) = lock(&state.session).as_ref()
    {
        session.update(fresh);
    }
}

/// Puts the game's mod file back as it was before the last change made in
/// the window (a removed or edited cheat).
#[tauri::command]
async fn undo_file_change(state: State<'_, AppState>, game_id: String) -> Result<String, String> {
    let undo = {
        let mut slot = lock(&state.file_undo);
        match slot.as_ref() {
            Some(undo) if undo.game_id == game_id => slot.take(),
            _ => None,
        }
    }
    .ok_or("There is nothing to undo for this game.")?;
    match &undo.before {
        Some(text) => fs::write(&undo.path, text),
        None => fs::remove_file(&undo.path),
    }
    .map_err(|e| format!("Zazam could not put back {}: {e}", undo.path.display()))?;
    applog::line(&format!("{game_id}: mod file change undone"));
    let dir = user_mods_dir().ok_or("The APPDATA folder is not set.")?;
    reload_after_change(&state, &dir, &game_id);
    Ok(undo.path.display().to_string())
}

/// Takes a cheat out of the game's mod file (the user's copy; a built-in
/// file is copied first, so the built-in one stays whole).
#[tauri::command]
async fn remove_mod(
    state: State<'_, AppState>,
    game_id: String,
    mod_id: String,
) -> Result<String, String> {
    let entry = entry(&state, &game_id)?;
    let text = draft::remove_mod(&entry.text, &mod_id).map_err(|e| e.to_string())?;
    applog::line(&format!("{game_id} {mod_id}: removed from the mod file"));
    save_user_file(&state, &entry, &game_id, text)
}

/// What the edit dialog changes on a cheat.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheatEdit {
    name: String,
    value: Option<f64>,
    hotkey: Option<String>,
    hold_hotkey: Option<String>,
    hold_value: Option<f64>,
    refill_below: Option<f64>,
}

/// Changes a cheat's name, value and hotkey (the user's copy of the mod
/// file; a built-in file is copied first).
#[tauri::command]
async fn edit_mod(
    state: State<'_, AppState>,
    game_id: String,
    mod_id: String,
    edit: CheatEdit,
) -> Result<String, String> {
    let entry = entry(&state, &game_id)?;
    let edit = draft::ModEdit {
        name: edit.name,
        value: edit.value,
        hotkey: edit.hotkey,
        hold_hotkey: edit.hold_hotkey,
        hold_value: edit.hold_value,
        refill_below: edit.refill_below,
    };
    // Zazam's own cheats (game speed) are written into the file when first
    // edited.
    let base = library::add_own_mod(&entry.text, entry.file.game.engine, &mod_id)
        .unwrap_or_else(|| entry.text.clone());
    let text = draft::edit_mod(&base, &mod_id, &edit).map_err(|e| e.to_string())?;
    applog::line(&format!("{game_id} {mod_id}: edited in the app"));
    save_user_file(&state, &entry, &game_id, text)
}

/// A value in the game that looks like a broken cheat's value under a new
/// name (a game update renamed it), for the window to offer as a fix.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FixView {
    /// Where the cheat looks now, like `PlayerHealth.health`.
    old: String,
    /// The cheat's own value is in the game after all (it was not loaded).
    still_there: bool,
    class: Option<String>,
    path: Option<String>,
    is_static: bool,
    value: Option<f64>,
}

/// Looks through the connected game for a value with the same plain name
/// as a cheat that is no longer found (`health` that became `_health`).
#[tauri::command]
async fn find_fix(
    state: State<'_, AppState>,
    game_id: String,
    mod_id: String,
) -> Result<FixView, String> {
    let entry = entry(&state, &game_id)?;
    let m = entry
        .file
        .mods
        .iter()
        .find(|m| m.id == mod_id)
        .ok_or("This cheat is not in the game's mod file any more.")?;
    let Target::Unity(target) = &m.target else {
        return Err("This cheat uses a memory address, which has no name to look for. Find it again with Find by playing.".into());
    };
    let found = {
        let slot = lock(&state.session);
        let session = slot
            .as_ref()
            .filter(|s| s.view().game_id == game_id)
            .ok_or("Connect to the game first.")?;
        session.discover()?
    };
    let numeric = |t: ModValueType| t != ModValueType::Bool;
    let fits = |f: &Found| (f.value_type == FoundType::Bool) != numeric(m.value_type);
    let still_there = found
        .iter()
        .any(|f| f.class == target.class && f.path == target.path);
    let best = found
        .iter()
        .filter(|f| fits(f) && !(f.class == target.class && f.path == target.path))
        .map(|f| {
            (
                draft::renamed_score(&target.class, &target.path, &f.class, &f.path),
                f,
            )
        })
        .filter(|(score, _)| *score > 0)
        .max_by_key(|(score, f)| (*score, f.score))
        .map(|(_, f)| f);
    applog::line(&format!(
        "{game_id} {mod_id}: looked for a renamed value, found {}",
        best.map_or("none".to_string(), |f| format!("{}.{}", f.class, f.path))
    ));
    Ok(FixView {
        old: format!("{}.{}", target.class, target.path),
        still_there,
        class: best.map(|f| f.class.clone()),
        path: best.map(|f| f.path.clone()),
        is_static: best.is_some_and(|f| f.scope == IpcScope::Static),
        value: best.and_then(|f| f.value).and_then(|v| match v {
            Value::Bool(_) => None,
            Value::Int(i) => Some(i as f64),
            Value::Float(x) => Some(x),
        }),
    })
}

/// Points a cheat at the value `find_fix` found (the user's copy of the mod
/// file; Undo puts the old one back).
#[tauri::command]
async fn use_fix(
    state: State<'_, AppState>,
    game_id: String,
    mod_id: String,
    class: String,
    path: String,
    is_static: bool,
) -> Result<String, String> {
    let entry = entry(&state, &game_id)?;
    let base = library::add_own_mod(&entry.text, entry.file.game.engine, &mod_id)
        .unwrap_or_else(|| entry.text.clone());
    let text =
        draft::retarget_mod(&base, &mod_id, &class, &path, is_static).map_err(|e| e.to_string())?;
    applog::line(&format!("{game_id} {mod_id}: now uses {class}.{path}"));
    save_user_file(&state, &entry, &game_id, text)
}

/// Adds the picked values as cheats to the game's mod file in the user's
/// mods folder (a copy of the built-in one, the first time), where they
/// can be edited and shared like any mod file.
#[tauri::command]
async fn add_found(state: State<'_, AppState>, indexes: Vec<usize>) -> Result<String, String> {
    let (game_id, picked) = {
        let found = lock(&state.found);
        let (game_id, list) = found.as_ref().ok_or("Press Find values first.")?;
        let picked: Vec<Suggestion> = indexes
            .iter()
            .filter_map(|&i| list.get(i))
            .map(suggestion)
            .collect();
        (game_id.clone(), picked)
    };
    if picked.is_empty() {
        return Err("Pick at least one value.".into());
    }
    let entry = entry(&state, &game_id)?;
    let text = draft::add_to_file(&entry.text, &picked).map_err(|e| e.to_string())?;
    save_user_file(&state, &entry, &game_id, text)
}

/// A cheat made in the New cheat dialog.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheatNew {
    name: String,
    category: String,
    class: String,
    path: String,
    scope: String,
    kind: String,
    value_type: String,
    value: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
    hotkey: Option<String>,
}

/// Adds a cheat the user made by hand to the game's mod file in the user's
/// mods folder (a copy of the built-in one, the first time).
#[tauri::command]
async fn add_cheat(
    state: State<'_, AppState>,
    game_id: String,
    cheat: CheatNew,
) -> Result<String, String> {
    let entry = entry(&state, &game_id)?;
    if entry.file.game.engine == Engine::Memory {
        return Err("Cheats for this game are found by playing: use Find by playing.".into());
    }
    let cheat = draft::NewCheat {
        name: cheat.name,
        category: cheat.category,
        class: cheat.class,
        path: cheat.path,
        scope: cheat.scope,
        kind: cheat.kind,
        value_type: cheat.value_type,
        value: cheat.value,
        min: cheat.min,
        max: cheat.max,
        hotkey: cheat.hotkey,
    };
    let text = draft::add_cheat(&entry.text, &cheat).map_err(|e| e.to_string())?;
    save_user_file(&state, &entry, &game_id, text)
}

/// Adds a game that has no mod file yet: the user picks its exe, and Zazam
/// starts an empty mod file for it, to fill with Find values.
#[tauri::command]
async fn add_game(app: AppHandle, state: State<'_, AppState>) -> Result<Option<String>, String> {
    let dialog = app.dialog().file().add_filter("Game", &["exe"]);
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_file())
        .await
        .map_err(|_| "The file window closed unexpectedly.".to_string())?;
    let Some(exe) = picked.and_then(|p| p.into_path().ok()) else {
        return Ok(None);
    };
    let game = Game::locate(&exe).map_err(|e| e.to_string())?;
    let engine = match game.runtime() {
        zazam_setup::Runtime::Mono => Engine::UnityMono,
        zazam_setup::Runtime::Il2Cpp => Engine::UnityIl2Cpp,
        // Unreal and .NET games are read by name too; every other engine is found
        // by playing (guided searches in its memory).
        zazam_setup::Runtime::NotUnity => match scan::detect_engine(&game.dir).0 {
            scan::EngineKind::Unreal => Engine::Unreal,
            scan::EngineKind::Dotnet => Engine::Dotnet,
            scan::EngineKind::Source => Engine::Source,
            scan::EngineKind::Frostbite => Engine::Frostbite,
            scan::EngineKind::ReEngine => Engine::ReEngine,
            scan::EngineKind::Godot => Engine::Godot,
            scan::EngineKind::Creation => Engine::Creation,
            _ => Engine::Memory,
        },
    };
    // Steam keeps each game in a folder with its real name.
    let name = game
        .dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty());
    start_mod_file(&state, &exe, engine, name, None).map(Some)
}

/// Remembers the game's exe and starts an empty mod file for it, unless the
/// library already has one. Returns the game's id.
fn start_mod_file(
    state: &AppState,
    exe: &Path,
    engine: Engine,
    name: Option<String>,
    steam_app_id: Option<u32>,
) -> Result<String, String> {
    let exe_name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let id = library::game_id(&exe_name);
    lock(&state.known).remember(&id, exe.to_path_buf())?;
    if lock(&state.library).get(&id).is_some() {
        return Ok(id);
    }
    let file = draft::new_file(
        &DraftGame {
            name: name.unwrap_or_else(|| id.clone()),
            exe: exe_name,
            engine,
            steam_app_id,
        },
        vec![],
    );
    let dir = user_mods_dir().ok_or("The APPDATA folder is not set.")?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    fs::write(dir.join(format!("{id}.json")), draft::to_text(&file)).map_err(|e| e.to_string())?;
    *lock(&state.library) = Library::load(Some(&dir));
    Ok(id)
}

/// Looks through the game stores' lists on this computer and says what Zazam
/// can do with each game. Reads files only; nothing leaves the computer.
#[tauri::command]
async fn scan_games(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<scan::ScannedGame>, String> {
    let blocklist = Blocklist::builtin().map_err(|e| e.to_string())?;
    let library = Library::load(user_mods_dir().as_deref());
    let games = tauri::async_runtime::spawn_blocking(move || {
        // The page shows the stores being read and a bar; a lost update
        // only leaves the bar behind, so errors are not worth a word.
        scan::scan_with(&library, &blocklist, &mut |step| {
            let _ = tauri::Emitter::emit(&app, "scan-progress", step);
        })
    })
    .await
    .map_err(|_| "The scan stopped unexpectedly.".to_string())?;
    *lock(&state.scanned) = games.clone();
    Ok(games)
}

/// Adds a Unity or Unreal game from the scan to the game list, with an empty mod file
/// to fill with Find values.
#[tauri::command]
async fn add_scanned_game(state: State<'_, AppState>, key: String) -> Result<String, String> {
    let game = lock(&state.scanned)
        .iter()
        .find(|g| g.key == key)
        .cloned()
        .ok_or("Scan your games first.")?;
    let engine = match game.engine {
        scan::EngineKind::UnityMono => Engine::UnityMono,
        scan::EngineKind::UnityIl2cpp => Engine::UnityIl2Cpp,
        scan::EngineKind::Unreal => Engine::Unreal,
        scan::EngineKind::Dotnet => Engine::Dotnet,
        scan::EngineKind::Source => Engine::Source,
        scan::EngineKind::Frostbite => Engine::Frostbite,
        scan::EngineKind::ReEngine => Engine::ReEngine,
        scan::EngineKind::Godot => Engine::Godot,
        scan::EngineKind::Creation => Engine::Creation,
        // No names to read: cheats are found by playing.
        scan::EngineKind::Other => Engine::Memory,
    };
    if matches!(game.status, scan::Status::Blocked { .. }) {
        return Err("Zazam does not work with this game because of its anti-cheat.".into());
    }
    let exe = game.exe.ok_or("Zazam could not find the game's exe.")?;
    start_mod_file(&state, &exe, engine, Some(game.name), game.steam_app_id)
}

/// The picture for a game's tile, from Steam's local cache or the game's
/// exe. `kind` is `game` for the game list or `scan` for My games.
/// Reads files on this computer only.
#[tauri::command]
async fn game_art(
    state: State<'_, AppState>,
    kind: String,
    id: String,
) -> Result<Option<String>, String> {
    let cache_key = format!("{kind}:{id}");
    if let Some(hit) = lock(&state.art).get(&cache_key) {
        return Ok(hit.clone());
    }
    // `game-cover` and `scan-cover` ask for the tall library cover instead,
    // `game-icon` and `scan-icon` for a small icon for the sidebar.
    let (kind, look) = if let Some(kind) = kind.strip_suffix("-cover") {
        (kind.to_string(), Look::Cover)
    } else if let Some(kind) = kind.strip_suffix("-icon") {
        (kind.to_string(), Look::Icon)
    } else {
        (kind, Look::Tile)
    };
    let (app_id, exe, name) = if kind == "scan" {
        let game = lock(&state.scanned)
            .iter()
            .find(|g| g.key == id)
            .cloned()
            .ok_or("Scan your games first.")?;
        (game.steam_app_id, game.exe, game.name)
    } else {
        let entry = entry(&state, &id)?;
        let exe = locate::exe_path(&entry, None, &lock(&state.known));
        let app_id = entry
            .file
            .game
            .steam_app_id
            .or_else(|| scanned_steam_id(&state, exe.as_deref(), &entry.file.game.name));
        (app_id, exe, entry.file.game.name.clone())
    };
    let url = tauri::async_runtime::spawn_blocking(move || match look {
        Look::Cover => art::cover_anywhere(app_id, &name),
        Look::Icon => art::small_icon_for(app_id, exe.as_deref()),
        Look::Tile => art::for_game(app_id, exe.as_deref()),
    })
    .await
    .map_err(|_| "Zazam could not read the picture.".to_string())?;
    lock(&state.art).insert(cache_key, url.clone());
    Ok(url)
}

/// The Steam app id the store scan found for a game whose mod file has
/// none (a file made by Add a game): same exe, else same name.
fn scanned_steam_id(state: &AppState, exe: Option<&Path>, name: &str) -> Option<u32> {
    let scanned = lock(&state.scanned);
    let same_exe = |g: &&scan::ScannedGame| {
        exe.zip(g.exe.as_deref()).is_some_and(|(a, b)| {
            a.to_string_lossy()
                .eq_ignore_ascii_case(&b.to_string_lossy())
        })
    };
    scanned
        .iter()
        .find(same_exe)
        .or_else(|| scanned.iter().find(|g| g.name.eq_ignore_ascii_case(name)))
        .and_then(|g| g.steam_app_id)
}

/// Play time and last played per Steam app id, from Steam's own files on
/// this computer.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayView {
    /// Seconds since 1970, 0 if never.
    last_played: u64,
    minutes: u64,
}

#[tauri::command]
async fn play_stats() -> Result<HashMap<String, PlayView>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let mut all: HashMap<String, PlayView> = HashMap::new();
        for root in locate::steam_roots() {
            for (id, s) in zazam_core::steam::play_stats(&root) {
                let seen = all.entry(id.to_string()).or_insert(PlayView {
                    last_played: 0,
                    minutes: 0,
                });
                seen.last_played = seen.last_played.max(s.last_played);
                seen.minutes = seen.minutes.max(s.minutes);
            }
        }
        all
    })
    .await
    .map_err(|_| "Zazam could not read Steam's play times.".to_string())
}

/// Which picture of a game the window asks for.
#[derive(Clone, Copy)]
enum Look {
    Tile,
    Cover,
    Icon,
}

/// The banner for a game's page, from Steam's local cache. Reads files on
/// this computer only; `None` when Steam has no pictures of the game.
#[tauri::command]
async fn game_banner(
    state: State<'_, AppState>,
    kind: Option<String>,
    id: String,
) -> Result<Option<art::Banner>, String> {
    let scanned = kind.as_deref() == Some("scan");
    let key = format!("{}:{id}", if scanned { "scan" } else { "game" });
    if let Some(hit) = lock(&state.banners).get(&key) {
        return Ok(hit.clone());
    }
    let (app_id, name) = if scanned {
        let scanned = lock(&state.scanned);
        let game = scanned
            .iter()
            .find(|g| g.key == id)
            .ok_or("Scan your games first.")?;
        (game.steam_app_id, game.name.clone())
    } else {
        let entry = entry(&state, &id)?;
        let exe = locate::exe_path(&entry, None, &lock(&state.known));
        let app_id = entry
            .file
            .game
            .steam_app_id
            .or_else(|| scanned_steam_id(&state, exe.as_deref(), &entry.file.game.name));
        (app_id, entry.file.game.name.clone())
    };
    let banner = tauri::async_runtime::spawn_blocking(move || art::banner_anywhere(app_id, &name))
        .await
        .map_err(|_| "Zazam could not read the picture.".to_string())?;
    lock(&state.banners).insert(key, banner.clone());
    Ok(banner)
}

/// The cheats the last run left on, once; then nothing.
#[tauri::command]
fn left_on(state: State<'_, AppState>) -> Option<leftover::LeftOn> {
    lock(&state.left_on).take()
}

/// Zazam's version, for About.
#[tauri::command]
fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Opens a GitHub form for a bug report, a mod suggestion, feedback or a
/// feature request, filled in for the open game. Only pages in Zazam's own
/// public repository are opened; the user sends the form themselves.
#[tauri::command]
async fn open_feedback(
    state: State<'_, AppState>,
    kind: String,
    game_id: Option<String>,
) -> Result<(), String> {
    let game = match game_id.as_deref() {
        Some(id) => {
            let entry = entry(&state, id)?;
            let game = &entry.file.game;
            Some(feedback::GameInfo {
                name: game.name.clone(),
                engine: locate::engine_name(game.engine).to_string(),
                steam_app_id: game.steam_app_id,
            })
        }
        None => None,
    };
    let url = feedback::url(&kind, game.as_ref(), app_version())?;
    // Windows opens a web address in the default browser.
    Process::new("explorer.exe")
        .arg(&url)
        .spawn()
        .map(|_| ())
        .map_err(|_| "Zazam could not open the browser.".into())
}

/// Whether a newer version is out on GitHub.
#[tauri::command]
async fn update_check() -> Result<update::UpdateState, String> {
    tauri::async_runtime::spawn_blocking(update::check)
        .await
        .map_err(|e| e.to_string())
}

/// Opens a version's release page (what changed) in the browser.
#[tauri::command]
fn open_release_notes(version: String) -> Result<(), String> {
    let url = update::release_page(&version).ok_or("That is not a version.")?;
    Process::new("explorer.exe")
        .arg(&url)
        .spawn()
        .map(|_| ())
        .map_err(|_| "Zazam could not open the browser.".into())
}

/// Downloads the newer version, puts every game value back, and closes so the
/// installer can run; Zazam starts again after it.
#[tauri::command]
async fn update_install(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(update::install)
        .await
        .map_err(|e| e.to_string())??;
    // Dropping the session switches every cheat off first.
    drop(lock(&state.session).take());
    app.exit(0);
    Ok(())
}

/// Goes back to the version from before the last update: Zazam closes,
/// the old files are copied back, and it starts again.
#[tauri::command]
async fn update_rollback(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(update::roll_back)
        .await
        .map_err(|e| e.to_string())??;
    // Dropping the session switches every cheat off first.
    drop(lock(&state.session).take());
    app.exit(0);
    Ok(())
}

/// Writes an error the window showed to Zazam's log.
#[tauri::command]
fn log_error(text: String) {
    applog::line(&format!("Shown: {text}"));
}

/// Opens Zazam's logs folder, to send the log with a bug report.
#[tauri::command]
async fn open_logs_folder() -> Result<(), String> {
    let dir = applog::dir().ok_or("The LOCALAPPDATA folder is not set.")?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Process::new("explorer.exe")
        .arg(&dir)
        .spawn()
        .map(|_| ())
        .map_err(|_| "Zazam could not open the folder.".into())
}

/// Packs what helps with a bug report into one zip on the desktop: Zazam's
/// logs, its version, and the open game's mod file. Shows it in Explorer.
#[tauri::command]
async fn report_problem(
    state: State<'_, AppState>,
    game_id: Option<String>,
) -> Result<String, String> {
    let game = game_id.and_then(|id| lock(&state.library).get(&id).cloned());
    tauri::async_runtime::spawn_blocking(move || {
        use std::io::Write;
        let desktop = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .and_then(|home| {
                [home.join("OneDrive").join("Desktop"), home.join("Desktop")]
                    .into_iter()
                    .find(|d| d.is_dir())
            })
            .or_else(applog::dir)
            .ok_or("Zazam could not find the desktop.")?;
        let path = desktop.join("Zazam-problem-report.zip");
        let file = fs::File::create(&path).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let mut add = |name: &str, bytes: &[u8]| -> Result<(), String> {
            zip.start_file(name, options).map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())
        };
        let mut info = format!("Zazam {}\n", update::VERSION);
        if let Some(entry) = &game {
            info.push_str(&format!(
                "Game: {} ({}, engine {})\n",
                entry.file.game.name,
                entry.file.game.exe,
                locate::engine_name(entry.file.game.engine)
            ));
            add(&format!("mods/{}.json", entry.id), entry.text.as_bytes())?;
        }
        add("about.txt", info.as_bytes())?;
        if let Some(dir) = applog::dir() {
            for name in ["zazam.log", "zazam.old.log"] {
                if let Ok(bytes) = fs::read(dir.join(name)) {
                    add(name, &bytes)?;
                }
            }
        }
        zip.finish().map_err(|e| e.to_string())?;
        let _ = Process::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn();
        Ok(path.display().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Shows the game's exe in Explorer, for example to look at another mod
/// loader that keeps Set up from going ahead.
#[tauri::command]
async fn open_game_folder(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let entry = entry(&state, &id)?;
    let processes = process::list().unwrap_or_default();
    let running = locate::running(&entry, &processes);
    let exe = locate::exe_path(&entry, running.as_ref(), &lock(&state.known))
        .ok_or("Zazam could not find the game. Use Locate game to show where its exe is.")?;
    Process::new("explorer.exe")
        .arg(format!("/select,{}", exe.display()))
        .spawn()
        .map(|_| ())
        .map_err(|_| "Zazam could not open the folder.".into())
}

/// Shows the game's own mod file in Explorer, to edit or share.
#[tauri::command]
async fn show_mod_file(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let entry = entry(&state, &id)?;
    let Source::User(path) = &entry.source else {
        return open_mods_folder().await;
    };
    Process::new("explorer.exe")
        .arg(format!("/select,{}", path.display()))
        .spawn()
        .map(|_| ())
        .map_err(|_| "Zazam could not open the folder.".into())
}

#[tauri::command]
async fn reload_library(state: State<'_, AppState>) -> Result<(), String> {
    *lock(&state.library) = Library::load(user_mods_dir().as_deref());
    Ok(())
}

#[tauri::command]
async fn open_mods_folder() -> Result<(), String> {
    let dir = user_mods_dir().ok_or("The APPDATA folder is not set.")?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Process::new("explorer.exe")
        .arg(&dir)
        .spawn()
        .map(|_| ())
        .map_err(|_| "Zazam could not open the folder.".into())
}

fn main() {
    applog::start();
    win::HOTKEY_SOUND.store(get_hotkey_sound(), std::sync::atomic::Ordering::Relaxed);
    let mut known = KnownPaths::load(known_paths_file());
    for change in repair::helper_exes(user_mods_dir().as_deref(), &mut known) {
        applog::line(&format!("repaired mod file: {change}"));
    }
    for change in repair::never_working_cheats(user_mods_dir().as_deref()) {
        applog::line(&format!("repaired mod file: {change}"));
    }
    let last_left_on = leftover::take();
    let state = AppState {
        left_on: Mutex::new(last_left_on),
        file_undo: Mutex::new(None),
        library: Mutex::new(Library::load(user_mods_dir().as_deref())),
        known: Mutex::new(known),
        session: Mutex::new(None),
        found: Mutex::new(None),
        scanned: Mutex::new(Vec::new()),
        art: Mutex::new(HashMap::new()),
        banners: Mutex::new(HashMap::new()),
    };
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            open_feedback,
            left_on,
            undo_change,
            undo_file_change,
            list_games,
            game_detail,
            setup_game,
            remove_setup,
            locate_game,
            launch_game,
            attach,
            detach,
            session_state,
            mod_action,
            all_off,
            set_team,
            add_mod_file,
            find_values,
            find_fix,
            use_fix,
            add_found,
            value_guides,
            guided_search,
            save_found,
            add_game,
            scan_games,
            add_scanned_game,
            game_art,
            game_banner,
            get_theme,
            set_theme,
            get_theme_color,
            set_theme_color,
            play_stats,
            add_cheat,
            show_mod_file,
            reload_library,
            open_mods_folder,
            open_game_folder,
            log_error,
            remove_mod,
            switch_exe,
            edit_mod,
            app_version,
            update_check,
            update_install,
            open_release_notes,
            update_rollback,
            open_logs_folder,
            report_problem,
            get_hotkey_sound,
            set_hotkey_sound,
            saves::save_scan,
            saves::save_open,
            saves::save_write,
            saves::save_backups,
            saves::save_restore,
            saves::save_pick_file,
            saves::save_show,
            saves::save_show_backup,
        ])
        .setup(|app| {
            // Zazam draws its own title bar. Windows 11 gives the frameless
            // window its shadow and round corners; on Windows 10 the shadow
            // would come with a white line around the window, so none there.
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_shadow(win::is_windows_11());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .map(|app| {
            app.run(|handle, event| {
                // Put every value back before the window goes away.
                if let tauri::RunEvent::Exit = event {
                    let session = lock(&handle.state::<AppState>().session).take();
                    drop(session);
                }
            })
        });
    if let Err(e) = result {
        eprintln!("zazam-app: {e}");
        std::process::exit(1);
    }
}

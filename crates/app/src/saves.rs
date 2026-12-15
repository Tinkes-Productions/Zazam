//! Save files in the app: find a game's saves, show the values in one,
//! change them after a backup, and put backups back. Works for every game,
//! connected or not, because nothing is installed in the game.

use std::path::{Path, PathBuf};
use std::process::Command as Process;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use zazam_core::process;
use zazam_saves::backup::{BackupEntry, Backups};
use zazam_saves::locate::{self, Env, GameInfo, SaveFile, SaveFolder};
use zazam_saves::playerprefs::{self, Key, Prefs};
use zazam_saves::{Edit, Field, SaveError};

use crate::library::Entry;
use crate::{AppState, entry, lock};

/// `%LOCALAPPDATA%\Zazam\save-backups`.
fn backups() -> Result<Backups, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(|dir| Backups::new(PathBuf::from(dir).join("Zazam").join("save-backups")))
        .ok_or_else(|| "The LOCALAPPDATA folder is not set.".into())
}

fn env() -> Env {
    let mut env = Env::from_system();
    if let Some(docs) = crate::win::documents_dir() {
        env.documents.insert(0, docs);
    }
    env.documents.dedup();
    env.steam_roots = crate::locate::steam_roots();
    env
}

fn game_info(state: &AppState, entry: &Entry) -> GameInfo {
    let processes = process::list().unwrap_or_default();
    let running = crate::locate::running(entry, &processes);
    let exe = crate::locate::exe_path(entry, running.as_ref(), &lock(&state.known));
    GameInfo {
        name: entry.file.game.name.clone(),
        exe_name: entry.file.game.exe.clone(),
        game_dir: exe.and_then(|e| game_dir(&e)),
        steam_app_id: entry.file.game.steam_app_id,
        save_dir: entry.file.game.save_dir.clone(),
    }
}

/// `%GAMEDIR%`: the exe's folder, or for an Unreal game the project folder
/// above `Binaries\Win64`, where its `Saved` folder is.
fn game_dir(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let is = |p: &Path, name: &str| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
    };
    if is(dir, "Win64")
        && let Some(binaries) = dir.parent()
        && is(binaries, "Binaries")
        && let Some(project) = binaries.parent()
    {
        return Some(project.to_path_buf());
    }
    Some(dir.to_path_buf())
}

/// A Unity game's PlayerPrefs key, if it is a Unity game Zazam can find.
fn prefs_key(info: &GameInfo) -> Option<Key> {
    let dir = info.game_dir.as_deref()?;
    let stem = Path::new(&info.exe_name).file_stem()?.to_string_lossy();
    let (company, product) = locate::unity_ids(dir, &stem)?;
    Key::new(&company, &product).ok()
}

fn is_running(entry: &Entry) -> bool {
    let processes = process::list().unwrap_or_default();
    processes
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(&entry.file.game.exe))
}

fn refuse_while_running(entry: &Entry) -> Result<(), String> {
    if is_running(entry) {
        return Err(format!(
            "Close {} first. A running game keeps its own copy of the save and writes it back over the change.",
            entry.file.game.name
        ));
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrefsSummary {
    key: String,
    count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveScan {
    folders: Vec<SaveFolder>,
    files: Vec<SaveFile>,
    prefs: Option<PrefsSummary>,
    running: bool,
}

#[tauri::command]
pub async fn save_scan(state: State<'_, AppState>, id: String) -> Result<SaveScan, String> {
    let entry = entry(&state, &id)?;
    let info = game_info(&state, &entry);
    let running = is_running(&entry);
    tauri::async_runtime::spawn_blocking(move || {
        let folders = locate::folders(&info, &env());
        let files = locate::files(&folders);
        let prefs = prefs_key(&info).and_then(|key| {
            let raw = playerprefs::read(&key).ok()?;
            (!raw.is_empty()).then(|| PrefsSummary {
                key: key.to_string(),
                count: raw.len(),
            })
        });
        SaveScan {
            folders,
            files,
            prefs,
            running,
        }
    })
    .await
    .map_err(|_| "Looking for saves stopped unexpectedly.".to_string())
}

/// What to open: a save file, or the game's PlayerPrefs.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Source {
    File { path: String },
    Prefs { key: String },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveView {
    /// Like "JSON" or "JSON, gzip, Easy Save 3 encryption".
    format: Option<String>,
    fields: Vec<Field>,
    /// Why Zazam cannot change this one.
    unsupported: Option<String>,
    needs_password: bool,
}

fn read_source(source: &Source, password: Option<&str>) -> Result<SaveView, SaveError> {
    match source {
        Source::File { path } => {
            let doc = zazam_saves::open(Path::new(path), password)?;
            let mut format = doc.format.name().to_string();
            for layer in doc.layers.iter().rev() {
                format.push_str(", ");
                format.push_str(layer.name());
            }
            Ok(SaveView {
                format: Some(format),
                fields: doc.fields,
                unsupported: None,
                needs_password: false,
            })
        }
        Source::Prefs { key } => {
            let key = Key::parse(key)?;
            let raw = playerprefs::read(&key)?;
            let prefs = Prefs::from_raw(key, raw);
            Ok(SaveView {
                format: Some("Unity PlayerPrefs (registry)".into()),
                fields: prefs.fields,
                unsupported: None,
                needs_password: false,
            })
        }
    }
}

/// The password the user typed, else the one in the game's mod file.
fn password_for(entry: &Entry, typed: Option<String>) -> Option<String> {
    typed
        .filter(|p| !p.is_empty())
        .or_else(|| entry.file.game.save_password.clone())
}

#[tauri::command]
pub async fn save_open(
    state: State<'_, AppState>,
    id: String,
    source: Source,
    password: Option<String>,
) -> Result<SaveView, String> {
    let password = password_for(&entry(&state, &id)?, password);
    tauri::async_runtime::spawn_blocking(move || match read_source(&source, password.as_deref()) {
        Ok(view) => Ok(view),
        Err(SaveError::NeedsPassword) => Ok(SaveView {
            format: None,
            fields: Vec::new(),
            unsupported: Some(SaveError::NeedsPassword.to_string()),
            needs_password: true,
        }),
        Err(e @ SaveError::Unsupported(_)) => Ok(SaveView {
            format: None,
            fields: Vec::new(),
            unsupported: Some(e.to_string()),
            needs_password: false,
        }),
        Err(e) => Err(e.to_string()),
    })
    .await
    .map_err(|_| "Reading the save stopped unexpectedly.".to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveWritten {
    message: String,
    backup: BackupEntry,
}

#[tauri::command]
pub async fn save_write(
    state: State<'_, AppState>,
    id: String,
    source: Source,
    edits: Vec<Edit>,
    password: Option<String>,
) -> Result<SaveWritten, String> {
    let entry = entry(&state, &id)?;
    refuse_while_running(&entry)?;
    let password = password_for(&entry, password);
    let backups = backups()?;
    let game = entry.id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let changed = match &source {
            Source::File { path } => zazam_saves::change_file(
                Path::new(path),
                &edits,
                password.as_deref(),
                &backups,
                &game,
            ),
            Source::Prefs { key } => Key::parse(key)
                .and_then(|key| zazam_saves::change_prefs(&key, &edits, &backups, &game)),
        }
        .map_err(|e| e.to_string())?;
        let n = changed.changed;
        Ok(SaveWritten {
            message: format!(
                "Changed {n} value{}. The old save is backed up; Restore puts it back.",
                if n == 1 { "" } else { "s" }
            ),
            backup: changed.backup,
        })
    })
    .await
    .map_err(|_| "Saving stopped unexpectedly.".to_string())?
}

#[tauri::command]
pub async fn save_backups(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<BackupEntry>, String> {
    let entry = entry(&state, &id)?;
    Ok(backups()?.list(&entry.id))
}

#[tauri::command]
pub async fn save_restore(
    state: State<'_, AppState>,
    id: String,
    backup: String,
) -> Result<String, String> {
    let entry = entry(&state, &id)?;
    refuse_while_running(&entry)?;
    let backups = backups()?;
    let game = entry.id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        match backups.restore(&game, &backup).map_err(|e| e.to_string())? {
            Some(_) => {
                Ok("Put the backup back. What was there before is backed up too.".to_string())
            }
            None => Ok("The save already is that backup. Nothing changed.".to_string()),
        }
    })
    .await
    .map_err(|_| "Restoring stopped unexpectedly.".to_string())?
}

/// Lets the user pick a save file Zazam did not find.
#[tauri::command]
pub async fn save_pick_file(app: AppHandle) -> Result<Option<String>, String> {
    let dialog = app.dialog().file();
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_file())
        .await
        .map_err(|_| "The file window closed unexpectedly.".to_string())?;
    Ok(picked
        .and_then(|p| p.into_path().ok())
        .map(|p| p.display().to_string()))
}

/// Shows a save file (or a backup folder) in Explorer.
#[tauri::command]
pub async fn save_show(path: String) -> Result<(), String> {
    Process::new("explorer.exe")
        .arg(format!("/select,{path}"))
        .spawn()
        .map(|_| ())
        .map_err(|_| "Zazam could not open the folder.".into())
}

/// Opens the folder a backup is in.
#[tauri::command]
pub async fn save_show_backup(
    state: State<'_, AppState>,
    id: String,
    backup: String,
) -> Result<(), String> {
    let entry = entry(&state, &id)?;
    let folder = backups()?.folder(&entry.id, &backup);
    Process::new("explorer.exe")
        .arg(folder)
        .spawn()
        .map(|_| ())
        .map_err(|_| "Zazam could not open the folder.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreal_games_use_the_project_folder() {
        let drg = Path::new(
            r"D:\Steam\common\Deep Rock Galactic\FSD\Binaries\Win64\FSD-Win64-Shipping.exe",
        );
        assert_eq!(
            game_dir(drg).unwrap(),
            Path::new(r"D:\Steam\common\Deep Rock Galactic\FSD")
        );
        let unity = Path::new(r"D:\Games\REPO\REPO.exe");
        assert_eq!(game_dir(unity).unwrap(), Path::new(r"D:\Games\REPO"));
    }
}

//! Cheats left on when Zazam stopped without switching them off.
//!
//! While cheats are on, the session keeps their names in
//! `%LOCALAPPDATA%\Zazam\cheats-on.json` and deletes the file when it ends
//! cleanly. A file found at the next start means Zazam crashed or was closed
//! by force, and the window tells the player which cheats were left on.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOn {
    pub game_id: String,
    pub game_name: String,
    pub cheats: Vec<String>,
    /// Seconds since 1970 when the file was last written.
    pub at: u64,
}

fn path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Zazam").join("cheats-on.json"))
}

/// Writes the cheats that are on now, or deletes the file when none are.
pub fn write(game_id: &str, game_name: &str, cheats: Vec<String>) {
    let Some(path) = path() else { return };
    if cheats.is_empty() {
        let _ = fs::remove_file(&path);
        return;
    }
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let left = LeftOn {
        game_id: game_id.to_string(),
        game_name: game_name.to_string(),
        cheats,
        at,
    };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string(&left) {
        let _ = fs::write(&path, text);
    }
}

/// The session ended cleanly: nothing was left on.
pub fn clear() {
    if let Some(path) = path() {
        let _ = fs::remove_file(path);
    }
}

/// What the last run left on, read once at start; the file is removed.
pub fn take() -> Option<LeftOn> {
    let path = path()?;
    let text = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    let left: LeftOn = serde_json::from_str(&text).ok()?;
    if left.cheats.is_empty() {
        return None;
    }
    crate::applog::line(&format!(
        "last run ended with cheats on in {}: {}",
        left.game_id,
        left.cheats.join(", ")
    ));
    Some(left)
}

//! Save files: most games keep money, experience and levels in them, so
//! changing a save is often the simplest cheat of all, and it works in any
//! engine, with nothing installed in the game.
//!
//! - [`locate`] finds where a game keeps its saves: the mod file's
//!   `saveDir`, Unity's `LocalLow\<company>\<product>`, Documents,
//!   `My Games`, `Saved Games`, AppData, Unreal's `Saved\SaveGames`, Steam
//!   `userdata` and the game's own folder.
//! - [`format`] reads a save as JSON, XML, INI or plain `key=value` text,
//!   also when gzipped or encrypted with Easy Save 3, and lists the numbers
//!   and switches in it. Anything else is reported as not supported, with
//!   what it looks like, and never changed.
//! - [`detect`] names the values that look worth changing (money, cash,
//!   credits, experience, level, skill points, health…).
//! - [`backup`] copies a save before every change, and puts it back.
//! - [`playerprefs`] reads and writes Unity PlayerPrefs, which a Unity game
//!   keeps in the Windows registry.
//!
//! A change only touches the bytes of the values it changes. Everything
//! else in the file, spacing and order included, stays as the game wrote
//! it. The changed file is read again before it is written, to check that
//! every value reads back as asked.
//!
//! Saves are for single-player progress. Online games keep progress on
//! their own servers, and Zazam does not try to change that.

pub mod backup;
pub mod detect;
pub mod es3;
pub mod format;
pub mod locate;
pub mod playerprefs;
mod scan;

use std::path::PathBuf;

use thiserror::Error;

pub use format::{Document, Edit, Field, FieldValue, Format, Layer};

/// Largest save file Zazam reads. Bigger files are rarely text saves.
pub const MAX_SAVE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum SaveError {
    /// The file is a save, but not in a format Zazam can change.
    #[error("{0}")]
    Unsupported(String),
    /// Encrypted with Easy Save 3, but not with the default password.
    #[error(
        "This save is encrypted with a password Zazam does not know. If you know it (a mod file or the game's community may), enter it and try again."
    )]
    NeedsPassword,
    #[error("Zazam could not read {path}: {reason}")]
    Read { path: PathBuf, reason: String },
    #[error("Zazam could not write {path}: {reason}")]
    Write { path: PathBuf, reason: String },
    #[error("{0}")]
    BadEdit(String),
    #[error(
        "The save changed since Zazam read it (the game may have saved). Open it again and redo the change."
    )]
    Changed,
    #[error("{0}")]
    Backup(String),
    #[error("{0}")]
    Registry(String),
}

pub type Result<T> = std::result::Result<T, SaveError>;

use std::fs;
use std::path::Path;

use backup::{BackupEntry, Backups};

/// Writes a file whole or not at all: into a new file next to it first,
/// then over the old one.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let error = |e: std::io::Error| SaveError::Write {
        path: path.to_path_buf(),
        reason: e.to_string(),
    };
    let mut temp = path.as_os_str().to_owned();
    temp.push(".zazam-new");
    let temp = PathBuf::from(temp);
    fs::write(&temp, bytes).map_err(error)?;
    fs::rename(&temp, path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        error(e)
    })
}

/// Reads a save file from disk.
pub fn open(path: &Path, password: Option<&str>) -> Result<Document> {
    let bytes = read(path)?;
    format::parse(&bytes, password)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let error = |reason: String| SaveError::Read {
        path: path.to_path_buf(),
        reason,
    };
    let meta = fs::metadata(path).map_err(|e| error(e.to_string()))?;
    if meta.len() > MAX_SAVE_BYTES {
        return Err(SaveError::Unsupported(
            "This file is too big to be a save Zazam can change.".into(),
        ));
    }
    fs::read(path).map_err(|e| error(e.to_string()))
}

/// What a change did.
#[derive(Clone, Debug)]
pub struct Changed {
    pub changed: usize,
    /// The backup of the save as it was before.
    pub backup: BackupEntry,
}

fn note(count: usize) -> String {
    format!(
        "Before changing {count} value{}",
        if count == 1 { "" } else { "s" }
    )
}

/// Changes values in a save file: reads it, makes the changed file and
/// checks it, backs up the old one, then writes the new one.
pub fn change_file(
    path: &Path,
    edits: &[Edit],
    password: Option<&str>,
    backups: &Backups,
    game: &str,
) -> Result<Changed> {
    let bytes = read(path)?;
    let document = format::parse(&bytes, password)?;
    let new = document.apply(edits)?;
    let backup = backups.backup_file(game, path, &bytes, &note(edits.len()))?;
    write_atomic(path, &new)?;
    Ok(Changed {
        changed: edits.len(),
        backup,
    })
}

/// Changes values in a Unity game's PlayerPrefs, after a backup of them all.
pub fn change_prefs(
    key: &playerprefs::Key,
    edits: &[Edit],
    backups: &Backups,
    game: &str,
) -> Result<Changed> {
    let raw = playerprefs::read(key)?;
    let prefs = playerprefs::Prefs::from_raw(key.clone(), raw.clone());
    let new = prefs.apply(edits)?;
    let backup = backups.backup_prefs(game, &key.to_string(), &raw, &note(edits.len()))?;
    playerprefs::write(key, &new)?;
    Ok(Changed {
        changed: edits.len(),
        backup,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_file_backs_up_then_writes() {
        let root = std::env::temp_dir().join(format!("zazam-change-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let save = root.join("save.json");
        fs::write(&save, "{\"money\": 5, \"xp\": 1}").unwrap();
        let backups = Backups::new(root.join("backups"));
        let doc = open(&save, None).unwrap();
        let edit = Edit {
            index: 0,
            path: doc.fields[0].path.clone(),
            value: FieldValue::Int(1234),
        };
        let changed =
            change_file(&save, std::slice::from_ref(&edit), None, &backups, "cool").unwrap();
        assert_eq!(
            fs::read_to_string(&save).unwrap(),
            "{\"money\": 1234, \"xp\": 1}"
        );
        assert_eq!(
            backups.file_bytes("cool", &changed.backup).unwrap(),
            b"{\"money\": 5, \"xp\": 1}"
        );
        // A wrong edit changes nothing and makes no backup.
        let bad = Edit {
            path: "nope".into(),
            ..edit
        };
        assert!(change_file(&save, &[bad], None, &backups, "cool").is_err());
        assert_eq!(backups.list("cool").len(), 1);
        backups.restore("cool", &changed.backup.id).unwrap();
        assert_eq!(
            fs::read_to_string(&save).unwrap(),
            "{\"money\": 5, \"xp\": 1}"
        );
        let _ = fs::remove_dir_all(&root);
    }
}

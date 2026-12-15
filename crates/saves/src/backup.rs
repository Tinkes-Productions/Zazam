//! A copy of every save before Zazam changes it, and putting one back.
//!
//! Backups live in `<root>\<game id>\<time>\`: the copied file (or the
//! game's PlayerPrefs, for registry backups) and `backup.json`, which says
//! where it came from. Putting a backup back first backs up what is there
//! now, so a restore can be undone too. The newest backups of each file
//! are kept, and always the very first one, which is how the game left it.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::playerprefs::{self, RawPref};
use crate::{Result, SaveError};

/// Backups kept per file, besides the first one.
const KEEP: usize = 30;
const MANIFEST: &str = "backup.json";
const PREFS_FILE: &str = "prefs.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupKind {
    File,
    Registry,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    /// The backup's folder name.
    pub id: String,
    pub kind: BackupKind,
    /// The save file, or the registry key like `HKCU\Software\Acme\Game`.
    pub original: String,
    /// Milliseconds since 1970.
    pub created: u64,
    pub size: u64,
    /// Why it was made, like "Before changing 2 values".
    pub note: String,
}

/// Backups of the saves of every game.
#[derive(Clone, Debug)]
pub struct Backups {
    root: PathBuf,
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn backup_error(what: &str, e: impl std::fmt::Display) -> SaveError {
    SaveError::Backup(format!(
        "Zazam could not make a backup ({what}: {e}), so it changed nothing."
    ))
}

/// Only letters, digits, - and _: a game id becomes a folder name.
fn safe(id: &str) -> String {
    let s: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() { "game".into() } else { s }
}

impl Backups {
    pub fn new(root: impl Into<PathBuf>) -> Backups {
        Backups { root: root.into() }
    }

    fn game_dir(&self, game: &str) -> PathBuf {
        self.root.join(safe(game))
    }

    pub fn folder(&self, game: &str, id: &str) -> PathBuf {
        self.game_dir(game).join(safe(id))
    }

    /// A new, empty backup folder.
    fn create(&self, game: &str) -> Result<(String, PathBuf)> {
        let base = now_millis();
        for n in 0..1000u64 {
            let id = (base + n).to_string();
            let dir = self.folder(game, &id);
            if dir.exists() {
                continue;
            }
            fs::create_dir_all(&dir).map_err(|e| backup_error("folder", e))?;
            return Ok((id, dir));
        }
        Err(backup_error("folder", "too many backups at once"))
    }

    fn finish(&self, game: &str, dir: &Path, entry: &BackupEntry) -> Result<()> {
        let text = serde_json::to_string_pretty(entry).map_err(|e| backup_error("note", e))?;
        fs::write(dir.join(MANIFEST), text).map_err(|e| backup_error("note", e))?;
        self.prune(game, &entry.original);
        Ok(())
    }

    /// Copies `bytes`, the save's current contents, into a new backup.
    pub fn backup_file(
        &self,
        game: &str,
        original: &Path,
        bytes: &[u8],
        note: &str,
    ) -> Result<BackupEntry> {
        let (id, dir) = self.create(game)?;
        let name = original
            .file_name()
            .map_or_else(|| "save".into(), |n| n.to_string_lossy().into_owned());
        let copy = dir.join(&name);
        fs::write(&copy, bytes).map_err(|e| backup_error("copy", e))?;
        // Check the copy before trusting it.
        if fs::read(&copy).map_err(|e| backup_error("copy", e))? != bytes {
            return Err(backup_error("copy", "the copy differs"));
        }
        let entry = BackupEntry {
            id,
            kind: BackupKind::File,
            original: original.display().to_string(),
            created: now_millis(),
            size: bytes.len() as u64,
            note: note.into(),
        };
        self.finish(game, &dir, &entry)?;
        Ok(entry)
    }

    /// Keeps a game's PlayerPrefs, as they are now, in a new backup.
    pub fn backup_prefs(
        &self,
        game: &str,
        key: &str,
        prefs: &[RawPref],
        note: &str,
    ) -> Result<BackupEntry> {
        let (id, dir) = self.create(game)?;
        let text = serde_json::to_string_pretty(prefs).map_err(|e| backup_error("copy", e))?;
        fs::write(dir.join(PREFS_FILE), &text).map_err(|e| backup_error("copy", e))?;
        let entry = BackupEntry {
            id,
            kind: BackupKind::Registry,
            original: key.into(),
            created: now_millis(),
            size: text.len() as u64,
            note: note.into(),
        };
        self.finish(game, &dir, &entry)?;
        Ok(entry)
    }

    /// A game's backups, newest first.
    pub fn list(&self, game: &str) -> Vec<BackupEntry> {
        let mut out: Vec<BackupEntry> = fs::read_dir(self.game_dir(game))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| fs::read_to_string(e.path().join(MANIFEST)).ok())
            .filter_map(|text| serde_json::from_str(&text).ok())
            .collect();
        out.sort_by(|a, b| b.created.cmp(&a.created).then(b.id.cmp(&a.id)));
        out
    }

    fn entry(&self, game: &str, id: &str) -> Result<BackupEntry> {
        let text = fs::read_to_string(self.folder(game, id).join(MANIFEST))
            .map_err(|_| SaveError::Backup("That backup is gone.".into()))?;
        serde_json::from_str(&text).map_err(|_| SaveError::Backup("That backup is broken.".into()))
    }

    /// The saved bytes of a file backup.
    pub fn file_bytes(&self, game: &str, entry: &BackupEntry) -> Result<Vec<u8>> {
        let name = Path::new(&entry.original)
            .file_name()
            .map_or_else(|| "save".into(), |n| n.to_string_lossy().into_owned());
        fs::read(self.folder(game, &entry.id).join(name))
            .map_err(|_| SaveError::Backup("The backup's copy of the save is gone.".into()))
    }

    /// Puts a backup back. What is there now is backed up first. Returns
    /// that new backup, if there was anything to back up.
    pub fn restore(&self, game: &str, id: &str) -> Result<Option<BackupEntry>> {
        let entry = self.entry(game, id)?;
        match entry.kind {
            BackupKind::File => {
                let bytes = self.file_bytes(game, &entry)?;
                let original = PathBuf::from(&entry.original);
                let before = match fs::read(&original) {
                    Ok(now) if now == bytes => return Ok(None),
                    Ok(now) => Some(self.backup_file(
                        game,
                        &original,
                        &now,
                        "Before putting back an older backup",
                    )?),
                    Err(_) => None,
                };
                crate::write_atomic(&original, &bytes)?;
                Ok(before)
            }
            BackupKind::Registry => {
                let text = fs::read_to_string(self.folder(game, id).join(PREFS_FILE))
                    .map_err(|_| SaveError::Backup("The backup's copy is gone.".into()))?;
                let prefs: Vec<RawPref> = serde_json::from_str(&text)
                    .map_err(|_| SaveError::Backup("That backup is broken.".into()))?;
                let key = playerprefs::Key::parse(&entry.original)?;
                let now = playerprefs::read(&key)?;
                let before = self.backup_prefs(
                    game,
                    &entry.original,
                    &now,
                    "Before putting back an older backup",
                )?;
                playerprefs::write(&key, &prefs)?;
                Ok(Some(before))
            }
        }
    }

    /// Keeps the newest backups of a file, and its first one.
    fn prune(&self, game: &str, original: &str) {
        let mine: Vec<BackupEntry> = self
            .list(game)
            .into_iter()
            .filter(|e| e.original == original)
            .collect();
        if mine.len() <= KEEP + 1 {
            return;
        }
        // Newest first: keep KEEP, then drop all but the last (the first made).
        for old in &mine[KEEP..mine.len() - 1] {
            let _ = fs::remove_dir_all(self.folder(game, &old.id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backs_up_lists_and_restores_with_an_undo() {
        let root = std::env::temp_dir().join(format!("zazam-backups-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let save = root.join("game").join("save.json");
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, b"v1").unwrap();
        let backups = Backups::new(root.join("backups"));

        let first = backups
            .backup_file("cool", &save, b"v1", "Before changing 1 value")
            .unwrap();
        fs::write(&save, b"v2").unwrap();
        assert_eq!(backups.list("cool"), vec![first.clone()]);

        let undo = backups.restore("cool", &first.id).unwrap().unwrap();
        assert_eq!(fs::read(&save).unwrap(), b"v1");
        assert_eq!(backups.file_bytes("cool", &undo).unwrap(), b"v2");
        assert_eq!(backups.list("cool").len(), 2);
        // Nothing to do when the save already is the backup.
        assert!(backups.restore("cool", &first.id).unwrap().is_none());
        assert!(backups.restore("cool", "nope").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn keeps_the_newest_and_the_first() {
        let root = std::env::temp_dir().join(format!("zazam-prune-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let backups = Backups::new(&root);
        let save = root.join("s.dat");
        let first = backups.backup_file("g", &save, b"0", "").unwrap();
        for i in 0..KEEP + 5 {
            backups
                .backup_file("g", &save, i.to_string().as_bytes(), "")
                .unwrap();
        }
        let list = backups.list("g");
        assert_eq!(list.len(), KEEP + 1);
        assert_eq!(list.last().unwrap().id, first.id);
        let _ = fs::remove_dir_all(&root);
    }
}

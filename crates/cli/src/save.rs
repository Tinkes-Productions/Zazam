//! `zazam save`: find a game's save files, show the values in one, and
//! change them. Every change backs up the save first, into the same
//! backups folder the app uses, so `restore` (or the app) can put it back.

use std::path::{Path, PathBuf};

use clap::Subcommand;
use zazam_saves::backup::Backups;
use zazam_saves::locate::{self, Env, GameInfo};
use zazam_saves::{Document, Edit, FieldValue};

#[derive(Subcommand)]
pub enum SaveCommand {
    /// List the folders and files where a game keeps its saves
    Find {
        /// The game's exe or folder
        game: PathBuf,
        /// The game's name, if its folders are named differently from the exe
        #[arg(long)]
        name: Option<String>,
    },
    /// Show the values in a save file (money, experience and levels first)
    Show {
        file: PathBuf,
        /// Show every value, not only the ones that look worth changing
        #[arg(long)]
        all: bool,
        /// The Easy Save 3 password, if the game set its own
        #[arg(long)]
        password: Option<String>,
    },
    /// Change values in a save file, like `money=99999 player.xp=5000`. Backs it up first
    Set {
        file: PathBuf,
        /// path=value, where path is a value's path or its short name from show
        #[arg(required = true, allow_hyphen_values = true)]
        changes: Vec<String>,
        #[arg(long)]
        password: Option<String>,
        /// Which game the backup belongs to (default: the save's folder name)
        #[arg(long)]
        game: Option<String>,
    },
    /// List the backups Zazam made of a game's saves
    Backups {
        /// The game, as set gave it (the save's folder name by default)
        game: String,
    },
    /// Put a backup back (what is there now is backed up first)
    Restore { game: String, backup: String },
}

fn backups() -> Result<Backups, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(|dir| Backups::new(PathBuf::from(dir).join("Zazam").join("save-backups")))
        .ok_or_else(|| "The LOCALAPPDATA folder is not set.".into())
}

/// `C:\…\Cool Game\save.json` → `cool_game`.
fn default_game(file: &Path) -> String {
    file.parent()
        .and_then(Path::file_name)
        .map(|n| {
            n.to_string_lossy()
                .to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect()
        })
        .unwrap_or_else(|| "game".into())
}

fn value_text(value: FieldValue) -> String {
    match value {
        FieldValue::Int(i) => i.to_string(),
        FieldValue::Float(x) => format!("{x}"),
        FieldValue::Bool(b) => b.to_string(),
    }
}

fn parse_value(text: &str) -> Result<FieldValue, String> {
    match text {
        "true" | "on" => Ok(FieldValue::Bool(true)),
        "false" | "off" => Ok(FieldValue::Bool(false)),
        _ => text
            .parse::<i64>()
            .map(FieldValue::Int)
            .or_else(|_| text.parse::<f64>().map(FieldValue::Float))
            .map_err(|_| format!("{text} is not a number, true or false.")),
    }
}

/// The value a `path=value` change is about: its exact path, else its
/// short name if only one value has it.
fn edit_for(doc: &Document, change: &str) -> Result<Edit, String> {
    let (path, value) = change
        .split_once('=')
        .ok_or_else(|| format!("{change}: write it as path=value."))?;
    let value = parse_value(value.trim())?;
    let path = path.trim();
    let field = match doc.fields.iter().find(|f| f.path == path) {
        Some(f) => f,
        None => {
            let named: Vec<_> = doc
                .fields
                .iter()
                .filter(|f| f.label.eq_ignore_ascii_case(path))
                .collect();
            match named.as_slice() {
                [one] => *one,
                [] => {
                    return Err(format!(
                        "The save has no value {path}. See zazam save show --all."
                    ));
                }
                many => {
                    let list: Vec<_> = many.iter().map(|f| f.path.as_str()).collect();
                    return Err(format!(
                        "{path} could be any of: {}. Use the whole path.",
                        list.join(", ")
                    ));
                }
            }
        }
    };
    Ok(Edit {
        index: field.index,
        path: field.path.clone(),
        value,
    })
}

pub fn run(command: SaveCommand) -> Result<(), String> {
    match command {
        SaveCommand::Find { game, name } => {
            let exe = if game.is_dir() {
                zazam_setup::Game::locate(&game).ok().map(|g| g.exe)
            } else {
                Some(game.clone())
            };
            let exe_name = exe
                .as_deref()
                .and_then(Path::file_name)
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let game_dir = if game.is_dir() {
                Some(game.clone())
            } else {
                game.parent().map(Path::to_path_buf)
            };
            let info = GameInfo {
                name: name.unwrap_or_else(|| {
                    game_dir
                        .as_deref()
                        .and_then(Path::file_name)
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                }),
                exe_name,
                game_dir,
                steam_app_id: None,
                save_dir: None,
            };
            let folders = locate::folders(&info, &Env::from_system());
            if folders.is_empty() {
                println!("No save folders found. Try --name with the game's name.");
                return Ok(());
            }
            for folder in &folders {
                println!("{}  ({})", folder.path.display(), folder.why);
            }
            println!();
            for file in locate::files(&folders) {
                println!("{}  {} bytes", file.path.display(), file.size);
            }
        }
        SaveCommand::Show {
            file,
            all,
            password,
        } => {
            let doc = zazam_saves::open(&file, password.as_deref()).map_err(|e| e.to_string())?;
            let mut format = doc.format.name().to_string();
            for layer in doc.layers.iter().rev() {
                format.push_str(", ");
                format.push_str(layer.name());
            }
            println!("{} ({format}), {} values", file.display(), doc.fields.len());
            let shown: Vec<_> = doc
                .fields
                .iter()
                .filter(|f| all || f.kind.is_some())
                .collect();
            if shown.is_empty() && !all {
                println!("Nothing looks like money, experience or a level by name. Use --all.");
            }
            for f in shown {
                let kind = f.kind.map(|k| format!("  [{k}]")).unwrap_or_default();
                println!("  {} = {}{kind}", f.path, value_text(f.value));
            }
        }
        SaveCommand::Set {
            file,
            changes,
            password,
            game,
        } => {
            let doc = zazam_saves::open(&file, password.as_deref()).map_err(|e| e.to_string())?;
            let edits = changes
                .iter()
                .map(|c| edit_for(&doc, c))
                .collect::<Result<Vec<_>, _>>()?;
            let game = game.unwrap_or_else(|| default_game(&file));
            let changed =
                zazam_saves::change_file(&file, &edits, password.as_deref(), &backups()?, &game)
                    .map_err(|e| e.to_string())?;
            println!(
                "Changed {} value(s). Backup {} (zazam save restore {game} {}).",
                changed.changed, changed.backup.id, changed.backup.id
            );
        }
        SaveCommand::Backups { game } => {
            let list = backups()?.list(&game);
            if list.is_empty() {
                println!("No backups for {game}.");
            }
            for b in list {
                println!("{}  {}  {}", b.id, b.original, b.note);
            }
        }
        SaveCommand::Restore { game, backup } => {
            match backups()?
                .restore(&game, &backup)
                .map_err(|e| e.to_string())?
            {
                Some(before) => println!(
                    "Put the backup back. What was there is backup {} now.",
                    before.id
                ),
                None => println!("The save already is that backup."),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_find_values_by_path_or_unique_name() {
        let doc = zazam_saves::format::parse(
            br#"{"player": {"money": 5, "xp": 1}, "shop": {"xp": 2}}"#,
            None,
        )
        .unwrap();
        let edit = edit_for(&doc, "money=900").unwrap();
        assert_eq!(edit.path, "player.money");
        assert_eq!(edit.value, FieldValue::Int(900));
        assert_eq!(edit_for(&doc, "shop.xp=3").unwrap().index, 2);
        assert!(edit_for(&doc, "xp=3").unwrap_err().contains("player.xp"));
        assert!(edit_for(&doc, "gold=3").is_err());
        assert!(edit_for(&doc, "money").is_err());
        assert_eq!(parse_value("-2.5").unwrap(), FieldValue::Float(-2.5));
    }

    #[test]
    fn backups_default_to_the_save_folder_name() {
        assert_eq!(
            default_game(Path::new("/x/Cool Game/save.json")),
            "cool_game"
        );
    }
}

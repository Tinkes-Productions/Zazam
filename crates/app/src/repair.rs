//! Fixes mod files that older Zazam versions saved with a helper exe as the
//! game's exe (The Binding of Isaac: Rebirth got `crash_uploader.exe`,
//! which never runs while playing, so the game was never found). Runs once
//! at start, on the user's own mod files only, and keeps a backup.

use std::fs;
use std::path::{Path, PathBuf};

use crate::library::{self, Library, Source};
use crate::locate::{self, KnownPaths};
use crate::scan;

/// Repairs every user mod file whose exe is a helper, when the game's
/// folder holds a real game exe. Returns what was changed, for the log.
pub fn helper_exes(mods_dir: Option<&Path>, known: &mut KnownPaths) -> Vec<String> {
    let mut done = Vec::new();
    let library = Library::load(mods_dir);
    for entry in &library.entries {
        let Source::User(path) = &entry.source else {
            continue;
        };
        let exe = &entry.file.game.exe;
        let stem = exe.strip_suffix(".exe").unwrap_or(exe);
        if !scan::is_helper_exe(stem) {
            continue;
        }
        let Some(folder) = game_folder(&entry.id, entry.file.game.steam_app_id, exe, known) else {
            continue;
        };
        let Some(better) = scan::game_exes(&folder).into_iter().next() else {
            continue;
        };
        let Some(name) = better.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if scan::is_helper_exe(name.trim_end_matches(".exe")) {
            continue;
        }
        match rewrite(path, &entry.text, &name) {
            Ok(new_path) => {
                let new_id = library::game_id(&name);
                let _ = known.remember(&new_id, better.clone());
                done.push(format!(
                    "{}: game exe {exe} -> {name} ({})",
                    entry.file.game.name,
                    new_path.display()
                ));
            }
            Err(e) => done.push(format!("{}: could not repair ({e})", entry.file.game.name)),
        }
    }
    done
}

fn game_folder(id: &str, app_id: Option<u32>, exe: &str, known: &KnownPaths) -> Option<PathBuf> {
    if let Some(path) = known.get(id) {
        return path.parent().map(Path::to_path_buf);
    }
    let app_id = app_id?;
    locate::steam_roots()
        .into_iter()
        .find_map(|root| zazam_core::steam::find_game(&root, app_id, exe))
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

/// Writes the mod file with the new exe under the new game id's name, keeps
/// the old one as a backup, and returns the new file's path.
pub fn rewrite(path: &Path, text: &str, exe: &str) -> Result<PathBuf, String> {
    let mut file: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    file["game"]["exe"] = serde_json::Value::String(exe.to_string());
    let new_text = zazam_core::draft::to_text(&file);
    zazam_core::modfile::parse(&new_text).map_err(|e| e.to_string())?;
    let new_path = path.with_file_name(format!("{}.json", library::game_id(exe)));
    if new_path != path && new_path.exists() {
        return Err(format!("{} already exists", new_path.display()));
    }
    fs::write(&new_path, new_text).map_err(|e| e.to_string())?;
    if new_path != path {
        let backup = path.with_extension("json.bak-wrong-exe");
        fs::rename(path, backup).map_err(|e| e.to_string())?;
    }
    Ok(new_path)
}

/// Takes out of the user's mod files the cheats that Find values offered in
/// older versions but that never work and can break the game, like Fallout
/// Shelter's `GameResources.s_numResources` (the length of the game's
/// resource table) or analytics values. Only cheats Find values made are
/// touched. When Zazam now has its own mod file for that game, its cheats
/// are added in the same go. Keeps a backup. Returns what was changed.
pub fn never_working_cheats(mods_dir: Option<&Path>) -> Vec<String> {
    let mut done = Vec::new();
    let library = Library::load(mods_dir);
    for entry in &library.entries {
        let Source::User(path) = &entry.source else {
            continue;
        };
        match without_bad_cheats(&entry.text, library::built_in_text(&entry.id)) {
            Ok(Some((text, removed, added))) => {
                let backup = path.with_extension("json.bak-bad-cheats");
                let written = fs::copy(path, &backup)
                    .and_then(|_| fs::write(path, &text))
                    .map_err(|e| e.to_string());
                match written {
                    Ok(()) => done.push(format!(
                        "{}: took out {} ({})",
                        entry.file.game.name,
                        removed.join(", "),
                        if added == 0 {
                            "backup kept".to_string()
                        } else {
                            format!("added {added} cheats from Zazam's own file, backup kept")
                        }
                    )),
                    Err(e) => {
                        done.push(format!("{}: could not repair ({e})", entry.file.game.name))
                    }
                }
            }
            Ok(None) => {}
            Err(e) => done.push(format!("{}: could not repair ({e})", entry.file.game.name)),
        }
    }
    done
}

/// The mod file without its never-working Find values cheats, with the
/// cheats of `built_in` it lacks added, or `None` when nothing is wrong.
fn without_bad_cheats(
    text: &str,
    built_in: Option<&str>,
) -> Result<Option<(String, Vec<String>, usize)>, String> {
    let mut file: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let Some(mods) = file.get_mut("mods").and_then(|m| m.as_array_mut()) else {
        return Ok(None);
    };
    let mut removed = Vec::new();
    mods.retain(|m| {
        let found = m["description"]
            .as_str()
            .is_some_and(|d| d.starts_with("Found by Zazam") || d.starts_with("Found by playing"));
        let class = m["target"]["class"].as_str().unwrap_or("");
        let path = m["target"]["path"].as_str().unwrap_or("");
        let bad = found && zazam_core::value_names::never_a_cheat(class, path);
        if bad {
            removed.push(m["name"].as_str().unwrap_or(path).to_string());
        }
        !bad
    });
    if removed.is_empty() {
        return Ok(None);
    }
    let mut added = 0;
    if let Some(built_in) = built_in.and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok())
    {
        let target =
            |m: &serde_json::Value| (m["target"]["class"].clone(), m["target"]["path"].clone());
        for theirs in built_in["mods"].as_array().into_iter().flatten() {
            let taken = mods
                .iter()
                .any(|m| m["id"] == theirs["id"] || target(m) == target(theirs));
            if !taken {
                mods.push(theirs.clone());
                added += 1;
            }
        }
    }
    let new_text = zazam_core::draft::to_text(&file);
    zazam_core::modfile::parse(&new_text).map_err(|e| e.to_string())?;
    Ok(Some((new_text, removed, added)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_out_cheats_that_never_work_and_adds_zazams_own() {
        let user = r#"{"schema":1,"game":{"name":"Fallout Shelter","exe":"FalloutShelter.exe","engine":"unity-mono"},"author":"Me","license":"CC0-1.0","mods":[
          {"id":"set-speed","name":"Set speed","description":"Found by Zazam: walk speed.","category":"movement","type":"slider","target":{"class":"GameFlowManager","path":"MoveSpeedValue","scope":"all"},"valueType":"float","min":0,"max":10},
          {"id":"set-s-num-resources","name":"Set s num resources","description":"Found by Zazam: resources.","category":"inventory","type":"slider","target":{"class":"GameResources","path":"s_numResources","scope":"static"},"valueType":"int","min":0,"max":999999},
          {"id":"lock-initial-food-amount","name":"Lock initial food amount","description":"Found by Zazam: needs.","category":"player","type":"freeze","target":{"class":"SwrveEventsManager","path":"m_initialFoodAmount","scope":"all"},"valueType":"int","value":100},
          {"id":"mine","name":"My own","description":"Written by hand.","category":"other","type":"freeze","target":{"class":"SwrveEventsManager","path":"m_x","scope":"all"},"valueType":"int","value":1}
        ]}"#;
        let built_in = include_str!("../../../examples/falloutshelter.json");
        let (text, removed, added) = without_bad_cheats(user, Some(built_in)).unwrap().unwrap();
        assert_eq!(removed, ["Set s num resources", "Lock initial food amount"]);
        assert!(added > 5);
        let file = zazam_core::modfile::parse(&text).unwrap();
        assert!(
            file.mods.iter().any(|m| m.id == "set-speed"),
            "a working cheat stays"
        );
        assert!(
            file.mods.iter().any(|m| m.id == "mine"),
            "hand-written cheats stay"
        );
        assert!(file.mods.iter().any(|m| m.id == "set-caps"));
        assert!(!file.mods.iter().any(|m| m.id == "set-s-num-resources"));
        // Nothing wrong: left alone.
        assert!(without_bad_cheats(&text, Some(built_in)).unwrap().is_none());
    }
}

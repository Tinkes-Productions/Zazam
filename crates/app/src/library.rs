//! The games the app knows: mod files built into Zazam, and the user's own
//! from `%APPDATA%\Zazam\mods`.

use std::fs;
use std::path::{Path, PathBuf};

use zazam_core::modfile::{self, Engine, ModFile};

/// Mod files that ship with Zazam: (file name, contents).
const BUILT_IN: &[(&str, &str)] = &[
    ("repo.json", include_str!("../../../examples/repo.json")),
    ("thief.json", include_str!("../../../examples/thief.json")),
    (
        "greenhell.json",
        include_str!("../../../examples/greenhell.json"),
    ),
    (
        "stationeers.json",
        include_str!("../../../examples/stationeers.json"),
    ),
    (
        "hollowknight.json",
        include_str!("../../../examples/hollowknight.json"),
    ),
    (
        "silksong.json",
        include_str!("../../../examples/silksong.json"),
    ),
    (
        "oxygennotincluded.json",
        include_str!("../../../examples/oxygennotincluded.json"),
    ),
    (
        "escapists2.json",
        include_str!("../../../examples/escapists2.json"),
    ),
    (
        "deeprockgalactic.json",
        include_str!("../../../examples/deeprockgalactic.json"),
    ),
    (
        "falloutshelter.json",
        include_str!("../../../examples/falloutshelter.json"),
    ),
    (
        "stardewvalley.json",
        include_str!("../../../examples/stardewvalley.json"),
    ),
    (
        "buckshotroulette.json",
        include_str!("../../../examples/buckshotroulette.json"),
    ),
    (
        "thiefsimulatorvr.json",
        include_str!("../../../examples/thiefsimulatorvr.json"),
    ),
    (
        "boxroom.json",
        include_str!("../../../examples/boxroom.json"),
    ),
    (
        "barotrauma.json",
        include_str!("../../../examples/barotrauma.json"),
    ),
    (
        "scheduleone.json",
        include_str!("../../../examples/scheduleone.json"),
    ),
    (
        "itspecialistsimulator.json",
        include_str!("../../../examples/itspecialistsimulator.json"),
    ),
    (
        "thiefvrlegacyofshadow.json",
        include_str!("../../../examples/thiefvrlegacyofshadow.json"),
    ),
    (
        "thiefsimulator3.json",
        include_str!("../../../examples/thiefsimulator3.json"),
    ),
    (
        "constructionsimulator.json",
        include_str!("../../../examples/constructionsimulator.json"),
    ),
    (
        "theforest.json",
        include_str!("../../../examples/theforest.json"),
    ),
    (
        "kerbalspaceprogram.json",
        include_str!("../../../examples/kerbalspaceprogram.json"),
    ),
    (
        "anothercrabstreasure.json",
        include_str!("../../../examples/anothercrabstreasure.json"),
    ),
    (
        "valheim.json",
        include_str!("../../../examples/valheim.json"),
    ),
    ("re4.json", include_str!("../../../examples/re4.json")),
    (
        "7daystodie.json",
        include_str!("../../../examples/7daystodie.json"),
    ),
    (
        "stationeers.json",
        include_str!("../../../examples/stationeers.json"),
    ),
    (
        "spaceengineers.json",
        include_str!("../../../examples/spaceengineers.json"),
    ),
    (
        "palworld.json",
        include_str!("../../../examples/palworld.json"),
    ),
    (
        "abioticfactor.json",
        include_str!("../../../examples/abioticfactor.json"),
    ),
    ("icarus.json", include_str!("../../../examples/icarus.json")),
    (
        "riftofthenecrodancer.json",
        include_str!("../../../examples/riftofthenecrodancer.json"),
    ),
    (
        "bridgeconstructor.json",
        include_str!("../../../examples/bridgeconstructor.json"),
    ),
    (
        "electriciansimulator.json",
        include_str!("../../../examples/electriciansimulator.json"),
    ),
    (
        "baldisbasicsclassicremastered.json",
        include_str!("../../../examples/baldisbasicsclassicremastered.json"),
    ),
    (
        "thelongdrive.json",
        include_str!("../../../examples/thelongdrive.json"),
    ),
    (
        "911operator.json",
        include_str!("../../../examples/911operator.json"),
    ),
    (
        "subnauticabelowzero.json",
        include_str!("../../../examples/subnauticabelowzero.json"),
    ),
    (
        "thelongdark.json",
        include_str!("../../../examples/thelongdark.json"),
    ),
    ("raft.json", include_str!("../../../examples/raft.json")),
    (
        "sonsoftheforest.json",
        include_str!("../../../examples/sonsoftheforest.json"),
    ),
    (
        "terraria.json",
        include_str!("../../../examples/terraria.json"),
    ),
    (
        "hauntedmemories.json",
        include_str!("../../../examples/hauntedmemories.json"),
    ),
    (
        "handsimulatorhorror.json",
        include_str!("../../../examples/handsimulatorhorror.json"),
    ),
    (
        "handsimulatorsurvival.json",
        include_str!("../../../examples/handsimulatorsurvival.json"),
    ),
    ("babbdi.json", include_str!("../../../examples/babbdi.json")),
    (
        "ampersat.json",
        include_str!("../../../examples/ampersat.json"),
    ),
    ("uebs.json", include_str!("../../../examples/uebs.json")),
    ("asleep.json", include_str!("../../../examples/asleep.json")),
    (
        "desktopdungeons.json",
        include_str!("../../../examples/desktopdungeons.json"),
    ),
    (
        "dieinthedungeon.json",
        include_str!("../../../examples/dieinthedungeon.json"),
    ),
    (
        "chambersurvival.json",
        include_str!("../../../examples/chambersurvival.json"),
    ),
    (
        "blasphemous.json",
        include_str!("../../../examples/blasphemous.json"),
    ),
    (
        "cms2018.json",
        include_str!("../../../examples/cms2018.json"),
    ),
    (
        "cursedland.json",
        include_str!("../../../examples/cursedland.json"),
    ),
    (
        "goingunder.json",
        include_str!("../../../examples/goingunder.json"),
    ),
    (
        "endlesszone.json",
        include_str!("../../../examples/endlesszone.json"),
    ),
    (
        "dungeonoftheendless.json",
        include_str!("../../../examples/dungeonoftheendless.json"),
    ),
    (
        "graveyardkeeper.json",
        include_str!("../../../examples/graveyardkeeper.json"),
    ),
    (
        "houseflipper.json",
        include_str!("../../../examples/houseflipper.json"),
    ),
    (
        "happyshumbleburgerfarm.json",
        include_str!("../../../examples/happyshumbleburgerfarm.json"),
    ),
    (
        "moonlighter.json",
        include_str!("../../../examples/moonlighter.json"),
    ),
    (
        "legendaryhoplite.json",
        include_str!("../../../examples/legendaryhoplite.json"),
    ),
    (
        "juicegalaxy.json",
        include_str!("../../../examples/juicegalaxy.json"),
    ),
    (
        "lostinanomaly.json",
        include_str!("../../../examples/lostinanomaly.json"),
    ),
    (
        "pawpawpaw.json",
        include_str!("../../../examples/pawpawpaw.json"),
    ),
    (
        "pankapu.json",
        include_str!("../../../examples/pankapu.json"),
    ),
    (
        "rivercitygirls.json",
        include_str!("../../../examples/rivercitygirls.json"),
    ),
    (
        "rwbyarrowfell.json",
        include_str!("../../../examples/rwbyarrowfell.json"),
    ),
    (
        "shadowtactics.json",
        include_str!("../../../examples/shadowtactics.json"),
    ),
    (
        "snowballfps.json",
        include_str!("../../../examples/snowballfps.json"),
    ),
    (
        "suchart.json",
        include_str!("../../../examples/suchart.json"),
    ),
    (
        "summoneer.json",
        include_str!("../../../examples/summoneer.json"),
    ),
    (
        "spacecrew.json",
        include_str!("../../../examples/spacecrew.json"),
    ),
    (
        "thedefenderfac2.json",
        include_str!("../../../examples/thedefenderfac2.json"),
    ),
    (
        "theelysianfield.json",
        include_str!("../../../examples/theelysianfield.json"),
    ),
    (
        "lancasterleakcallcenter.json",
        include_str!("../../../examples/lancasterleakcallcenter.json"),
    ),
    (
        "tadpoletales.json",
        include_str!("../../../examples/tadpoletales.json"),
    ),
    (
        "sirbrante.json",
        include_str!("../../../examples/sirbrante.json"),
    ),
    (
        "zomborg.json",
        include_str!("../../../examples/zomborg.json"),
    ),
    (
        "thelastveggies.json",
        include_str!("../../../examples/thelastveggies.json"),
    ),
    (
        "theredlantern.json",
        include_str!("../../../examples/theredlantern.json"),
    ),
    (
        "lethalcompany.json",
        include_str!("../../../examples/lethalcompany.json"),
    ),
    (
        "contentwarning.json",
        include_str!("../../../examples/contentwarning.json"),
    ),
    (
        "scamwithyourfriends.json",
        include_str!("../../../examples/scamwithyourfriends.json"),
    ),
    ("peak.json", include_str!("../../../examples/peak.json")),
    ("muck.json", include_str!("../../../examples/muck.json")),
    (
        "strandeddeep.json",
        include_str!("../../../examples/strandeddeep.json"),
    ),
    (
        "smithworks.json",
        include_str!("../../../examples/smithworks.json"),
    ),
    (
        "dodgydeliveries.json",
        include_str!("../../../examples/dodgydeliveries.json"),
    ),
    (
        "supermarkettogether.json",
        include_str!("../../../examples/supermarkettogether.json"),
    ),
    (
        "iqunderconstruction.json",
        include_str!("../../../examples/iqunderconstruction.json"),
    ),
    (
        "fearstofathomscratchcreek.json",
        include_str!("../../../examples/fearstofathomscratchcreek.json"),
    ),
    (
        "scpescapetogether.json",
        include_str!("../../../examples/scpescapetogether.json"),
    ),
    (
        "breadandfred.json",
        include_str!("../../../examples/breadandfred.json"),
    ),
    (
        "ghostwatchers.json",
        include_str!("../../../examples/ghostwatchers.json"),
    ),
    (
        "hobotoughlife.json",
        include_str!("../../../examples/hobotoughlife.json"),
    ),
    (
        "spacelinesprologue.json",
        include_str!("../../../examples/spacelinesprologue.json"),
    ),
    (
        "keeptalking.json",
        include_str!("../../../examples/keeptalking.json"),
    ),
    (
        "astroneer.json",
        include_str!("../../../examples/astroneer.json"),
    ),
    (
        "grounded.json",
        include_str!("../../../examples/grounded.json"),
    ),
    (
        "destroyallhumans.json",
        include_str!("../../../examples/destroyallhumans.json"),
    ),
    (
        "lightyearfrontier.json",
        include_str!("../../../examples/lightyearfrontier.json"),
    ),
    (
        "minecraftdungeons.json",
        include_str!("../../../examples/minecraftdungeons.json"),
    ),
    (
        "robocoproguecity.json",
        include_str!("../../../examples/robocoproguecity.json"),
    ),
    ("scorn.json", include_str!("../../../examples/scorn.json")),
    (
        "onearmedcook.json",
        include_str!("../../../examples/onearmedcook.json"),
    ),
    (
        "codevein.json",
        include_str!("../../../examples/codevein.json"),
    ),
    (
        "rvthereyet.json",
        include_str!("../../../examples/rvthereyet.json"),
    ),
];

/// The text of Zazam's own mod file for the game with this id, if it has one.
pub fn built_in_text(id: &str) -> Option<&'static str> {
    BUILT_IN
        .iter()
        .map(|(_, text)| *text)
        .find(|text| modfile::parse(text).is_ok_and(|file| game_id(&file.game.exe) == id))
}

/// Where a mod file came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    BuiltIn,
    User(PathBuf),
}

/// One game and its mods.
#[derive(Clone, Debug)]
pub struct Entry {
    /// The exe name in lower case without `.exe`, like `repo`. One game per exe.
    pub id: String,
    pub source: Source,
    pub file: ModFile,
    /// The file's text, so cheats can be added to it without losing anything.
    pub text: String,
}

#[derive(Default)]
pub struct Library {
    pub entries: Vec<Entry>,
    /// Mod files that could not be read, with the reason.
    pub problems: Vec<String>,
}

impl Library {
    /// Built-in games, then the user's. A user file for the same exe
    /// replaces the built-in one, so a fixed file can be dropped in.
    pub fn load(user_dir: Option<&Path>) -> Library {
        let mut library = Library::default();
        for (name, text) in BUILT_IN {
            match modfile::parse(text) {
                Ok(file) => library.insert(file, Source::BuiltIn, (*text).to_string()),
                Err(e) => library.problems.push(format!("{name}: {e}")),
            }
        }
        if let Some(dir) = user_dir {
            let mut paths: Vec<PathBuf> = fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("json"))
                })
                .collect();
            paths.sort();
            for path in paths {
                let loaded = modfile::load(&path).and_then(|file| {
                    // Read again for the text; load has checked the size.
                    let text =
                        fs::read_to_string(&path).map_err(|e| zazam_core::Error::ModFileRead {
                            reason: e.kind().to_string(),
                        })?;
                    Ok((file, text))
                });
                match loaded {
                    Ok((file, text)) => library.insert(file, Source::User(path.clone()), text),
                    Err(e) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        library.problems.push(format!("{name}: {e}"));
                    }
                }
            }
        }
        library
            .entries
            .sort_by_key(|e| e.file.game.name.to_lowercase());
        library
    }

    fn insert(&mut self, mut file: ModFile, source: Source, text: String) {
        add_game_speed(&mut file);
        let id = game_id(&file.game.exe);
        let entry = Entry {
            id,
            source,
            file,
            text,
        };
        match self.entries.iter_mut().find(|e| e.id == entry.id) {
            Some(old) => *old = entry,
            None => self.entries.push(entry),
        }
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }
}

/// Id of the game speed slider that every game on a known clock gets.
pub const GAME_SPEED_ID: &str = "zazam-game-speed";

/// Where an engine keeps its clock speed, when every game on it has the same
/// one: Unity's `Time.timeScale`, Unreal's `WorldSettings.TimeDilation`
/// (each level's settings object; game classes extend it), the Source
/// console variable `host_timescale` and Godot's `Engine.time_scale`. Other
/// engines keep it in native code that Zazam cannot read by name.
fn game_clock(engine: Engine) -> Option<(&'static str, &'static str, &'static str)> {
    match engine {
        Engine::UnityMono | Engine::UnityIl2Cpp => {
            Some(("UnityEngine.Time", "timeScale", "static"))
        }
        Engine::Unreal => Some(("WorldSettings", "TimeDilation", "all")),
        Engine::Source => Some((zazam_core::source::CONVAR, "host_timescale", "all")),
        Engine::Godot => Some((
            zazam_core::godot::ENGINE_CLASS,
            zazam_core::godot::TIME_SCALE,
            "all",
        )),
        _ => None,
    }
}

/// Each game whose engine has a known clock gets a game speed slider without
/// its mod file naming it. It is not written into the file, so it cannot be
/// edited or removed there.
fn add_game_speed(file: &mut ModFile) {
    let Some((class, path, scope)) = game_clock(file.game.engine) else {
        return;
    };
    // A mod file may have its own slider on the same clock (R.E.P.O.'s
    // "game-speed"): then it is the one shown.
    let same_clock = |m: &modfile::Mod| match &m.target {
        modfile::Target::Unity(t) => {
            t.path.eq_ignore_ascii_case(path)
                && (t.class == class
                    || class
                        .rsplit('.')
                        .next()
                        .is_some_and(|short| t.class.eq_ignore_ascii_case(short)))
        }
        modfile::Target::Memory(_) => false,
    };
    if file
        .mods
        .iter()
        .any(|m| m.id == GAME_SPEED_ID || same_clock(m))
    {
        return;
    }
    let Some(speed) = game_speed_json(class, path, scope) else {
        return;
    };
    match serde_json::from_value(speed) {
        Ok(m) => file.mods.push(m),
        Err(e) => crate::applog::line(&format!("game speed slider: {e}")),
    }
}

/// The game speed slider as mod file JSON. Holding a key (picked with the
/// pencil) gives slow motion at 0.3.
fn game_speed_json(class: &str, path: &str, scope: &str) -> Option<serde_json::Value> {
    Some(serde_json::json!({
        "id": GAME_SPEED_ID,
        "name": "Game speed",
        "description": "1 is normal. Lower is slow motion, higher makes everything faster. Pick a key to hold for slow motion with the pencil.",
        "category": "world",
        "type": "slider",
        "target": { "class": class, "path": path, "scope": scope },
        "valueType": "float",
        "value": 1.0,
        "min": 0.1,
        "max": 5.0,
        "step": 0.25,
        "holdValue": 0.3,
        "localOnly": true
    }))
}

/// A mod file's text with Zazam's own cheat `mod_id` written into it, so it
/// can be edited like the others (a key to hold for slow motion). `None`
/// when the id is not Zazam's own, or the file has it already.
pub fn add_own_mod(text: &str, engine: Engine, mod_id: &str) -> Option<String> {
    if mod_id != GAME_SPEED_ID {
        return None;
    }
    let (class, path, scope) = game_clock(engine)?;
    let mut file: serde_json::Value = serde_json::from_str(text).ok()?;
    let mods = file.get_mut("mods")?.as_array_mut()?;
    if mods
        .iter()
        .any(|m| m.get("id").and_then(serde_json::Value::as_str) == Some(mod_id))
    {
        return None;
    }
    mods.push(game_speed_json(class, path, scope)?);
    Some(zazam_core::draft::to_text(&file))
}

/// `REPO.exe` → `repo`.
pub fn game_id(exe: &str) -> String {
    let lower = exe.to_lowercase();
    lower
        .strip_suffix(".exe")
        .map(str::to_string)
        .unwrap_or(lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_files_are_valid() {
        let library = Library::load(None);
        assert!(library.problems.is_empty(), "{:?}", library.problems);
        let repo = library.get("repo").unwrap();
        assert_eq!(repo.file.game.name, "R.E.P.O.");
        assert_eq!(repo.source, Source::BuiltIn);
    }

    #[test]
    fn unity_and_unreal_games_get_a_game_speed_slider_once() {
        let library = Library::load(None);
        let knight = library.get("hollow_knight").unwrap();
        let speed: Vec<_> = knight
            .file
            .mods
            .iter()
            .filter(|m| m.id == GAME_SPEED_ID)
            .collect();
        assert_eq!(speed.len(), 1);
        assert!(
            matches!(&speed[0].target, zazam_core::modfile::Target::Unity(t) if t.class == "UnityEngine.Time")
        );
        // R.E.P.O. has its own slider on the same clock: no second one.
        let repo = library.get("repo").unwrap();
        assert!(repo.file.mods.iter().all(|m| m.id != GAME_SPEED_ID));
        assert!(repo.file.mods.iter().any(|m| m.id == "game-speed"));
        let drg = library.get("fsd-win64-shipping").unwrap();
        assert!(drg.file.mods.iter().any(|m| m.id == GAME_SPEED_ID));
        for entry in &library.entries {
            if game_clock(entry.file.game.engine).is_none() {
                assert!(
                    entry.file.mods.iter().all(|m| m.id != GAME_SPEED_ID),
                    "{}",
                    entry.id
                );
            }
        }
    }

    #[test]
    fn source_games_get_host_timescale_as_their_speed() {
        let text = r#"{"schema": 1, "game": {"name": "Garry's Mod", "exe": "gmod.exe", "engine": "source"},
            "author": "you", "license": "CC0-1.0", "multiplayer": {"hasMultiplayer": false}, "mods": []}"#;
        let mut file = zazam_core::modfile::parse(text).unwrap();
        add_game_speed(&mut file);
        assert!(
            matches!(&file.mods[0].target, zazam_core::modfile::Target::Unity(t)
            if t.class == "ConVar" && t.path == "host_timescale")
        );
        // Written into the file (to edit it), it is a valid cheat there.
        let own = add_own_mod(text, Engine::Source, GAME_SPEED_ID).unwrap();
        assert!(zazam_core::modfile::parse(&own).is_ok());
    }

    #[test]
    fn godot_games_get_the_engines_time_scale_as_their_speed() {
        let text = r#"{"schema": 1, "game": {"name": "Buckshot Roulette", "exe": "Buckshot Roulette.exe", "engine": "godot"},
            "author": "you", "license": "CC0-1.0", "multiplayer": {"hasMultiplayer": false}, "mods": []}"#;
        let mut file = zazam_core::modfile::parse(text).unwrap();
        add_game_speed(&mut file);
        assert!(
            matches!(&file.mods[0].target, zazam_core::modfile::Target::Unity(t)
            if t.class == "Engine" && t.path == "time_scale" && t.scope == zazam_core::modfile::Scope::All)
        );
        let own = add_own_mod(text, Engine::Godot, GAME_SPEED_ID).unwrap();
        assert!(zazam_core::modfile::parse(&own).is_ok());
    }

    #[test]
    fn user_files_replace_built_in_ones_and_bad_files_are_reported() {
        let dir = std::env::temp_dir().join(format!("zazam-app-lib-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let renamed = BUILT_IN[0].1.replace("\"R.E.P.O.\"", "\"REPO (mine)\"");
        fs::write(dir.join("repo.json"), renamed).unwrap();
        fs::write(dir.join("broken.json"), "{ not json").unwrap();
        fs::write(dir.join("notes.txt"), "ignored").unwrap();

        let library = Library::load(Some(&dir));
        assert_eq!(library.entries.len(), BUILT_IN.len());
        let repo = library.get("repo").unwrap();
        assert_eq!(repo.file.game.name, "REPO (mine)");
        assert!(matches!(repo.source, Source::User(_)));
        assert_eq!(library.problems.len(), 1);
        assert!(library.problems[0].starts_with("broken.json"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ids_come_from_the_exe() {
        assert_eq!(game_id("REPO.exe"), "repo");
        assert_eq!(game_id("TheLongDark.EXE"), "thelongdark");
        assert_eq!(game_id("noext"), "noext");
    }
}

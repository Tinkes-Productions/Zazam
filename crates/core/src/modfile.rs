//! Mod files: loading, checking against `schema/mod.schema.json`, and the
//! checks a JSON schema cannot express.
//!
//! A mod file is data only. It names values in a game and says how to change
//! them; nothing in it is ever run. Everything is checked before any of it is
//! used, and every problem is reported at once, with where it is, so a mod
//! author can fix a file in one go.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::hotkey::Hotkey;
use crate::pointer::Location;
use crate::{Error, Result};

/// Largest mod file accepted. Real ones are a few kilobytes.
pub const MAX_FILE_BYTES: usize = 256 * 1024;

/// Problems listed at most, so a badly broken file does not flood the screen.
const MAX_PROBLEMS: usize = 20;

/// The schema, built into Zazam so checking works without a network.
pub const SCHEMA: &str = include_str!("../../../schema/mod.schema.json");

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ModFile {
    pub schema: u32,
    pub game: Game,
    pub author: String,
    pub license: String,
    #[serde(default)]
    pub tested_builds: Vec<String>,
    #[serde(default)]
    pub multiplayer: Option<Multiplayer>,
    pub mods: Vec<Mod>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Game {
    pub name: String,
    #[serde(default)]
    pub steam_app_id: Option<u32>,
    pub exe: String,
    pub engine: Engine,
    #[serde(default)]
    pub save_dir: Option<String>,
    /// The Easy Save 3 password of the game's saves, if it set its own.
    #[serde(default)]
    pub save_password: Option<String>,
    /// Where the cheats were read from when that was not the full game:
    /// its demo or its free dedicated server. Names can differ in the game.
    #[serde(default)]
    pub made_from: Option<MadeFrom>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MadeFrom {
    Demo,
    DedicatedServer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Engine {
    UnityMono,
    /// A Unity IL2CPP game. Targets are the same as for Mono; only the
    /// plugin that reads them differs.
    #[serde(rename = "unity-il2cpp")]
    UnityIl2Cpp,
    Memory,
    /// An Unreal Engine 4 or 5 game, read from outside. Targets name a
    /// class and a path of fields, like Unity targets.
    Unreal,
    /// A game on .NET Framework or .NET (not Unity), read from outside
    /// by `zazam-clr`. Targets name a class and a path, like Unity targets.
    Dotnet,
    /// A Source engine game (64-bit), read from outside by the data maps
    /// in its `server.dll`. Targets name a class, like `CBasePlayer`, and
    /// a field path, like `m_iHealth`.
    Source,
    /// A Frostbite game, read from outside by the engine's own type list.
    Frostbite,
    /// An RE Engine game (Capcom), read from outside by the engine's type
    /// database. Targets name a class, like `app.PlayerManager`.
    ReEngine,
    /// A Godot 4 game with GDScript, read from outside. Targets name a
    /// script by its file, like `res://player.gd`, and a variable.
    Godot,
    /// Skyrim SE/AE/VR or Fallout 4, read from outside: the player's actor
    /// values. Targets name `PlayerCharacter` and a value, like `Health.lost`.
    Creation,
}

impl Engine {
    /// Unity games are reached through the plugin, by class and path.
    pub fn is_unity(self) -> bool {
        matches!(self, Engine::UnityMono | Engine::UnityIl2Cpp)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Target {
    Unity(UnityTarget),
    Memory(MemoryTarget),
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnityTarget {
    pub class: String,
    pub path: String,
    pub scope: Scope,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    Static,
    All,
    LocalPlayer,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryTarget {
    pub module: String,
    #[serde(default)]
    pub offset: Option<String>,
    #[serde(default)]
    pub aob: Option<Aob>,
    #[serde(default)]
    pub offsets: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Aob {
    pub pattern: String,
    #[serde(default)]
    pub address_at: Option<usize>,
    #[serde(default)]
    pub instruction_end: Option<usize>,
}

impl MemoryTarget {
    /// The pointer path this target describes.
    pub fn location(&self) -> Result<Location> {
        match (&self.offset, &self.aob) {
            (Some(offset), None) => {
                Location::parse(&format!("{}+{offset}", self.module), &self.offsets)
            }
            (None, Some(aob)) => Location::parse_aob(
                &self.module,
                &aob.pattern,
                aob.address_at,
                aob.instruction_end,
                &self.offsets,
            ),
            _ => Err(Error::InvalidPointer {
                reason: "A memory target needs either offset or aob, not both.".into(),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModValueType {
    Int,
    Float,
    Bool,
    U8,
    I32,
    I64,
    F32,
    F64,
}

impl ModValueType {
    /// Value types a Unity target may use. The game's field decides the size.
    fn fits_unity(self) -> bool {
        matches!(self, Self::Int | Self::Float | Self::Bool)
    }

    /// Value types a memory target may use. Memory has no types, so the size
    /// must be stated.
    fn fits_memory(self) -> bool {
        !matches!(self, Self::Int | Self::Float)
    }

    fn is_numeric(self) -> bool {
        self != Self::Bool
    }

    /// The range of whole numbers this type holds, or `None` for floats and bool.
    fn int_range(self) -> Option<(f64, f64)> {
        match self {
            Self::U8 => Some((0.0, 255.0)),
            Self::I32 => Some((i32::MIN as f64, i32::MAX as f64)),
            Self::Int | Self::I64 => Some((i64::MIN as f64, i64::MAX as f64)),
            _ => None,
        }
    }
}

/// A value in a mod file.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum ModValue {
    Bool(bool),
    Int(i64),
    Float(f64),
}

impl ModValue {
    fn as_f64(self) -> Option<f64> {
        match self {
            ModValue::Bool(_) => None,
            ModValue::Int(i) => Some(i as f64),
            ModValue::Float(f) => Some(f),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Check {
    pub target: Target,
    pub value_type: ModValueType,
    pub equals: ModValue,
    /// The check passes when the value is anything but `equals`: Schedule
    /// I is online while its Steam lobby id is not 0.
    #[serde(default)]
    pub not: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalCheck {
    pub path: String,
    pub equals: ModValue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MultiplayerMode {
    #[default]
    SingleplayerOnly,
    HostOnly,
    /// Cheats stay on in multiplayer: a co-op game played with friends,
    /// also when you join someone else's game.
    #[serde(rename = "co-op")]
    Coop,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Multiplayer {
    pub has_multiplayer: bool,
    #[serde(default)]
    pub in_multiplayer_check: Option<Check>,
    #[serde(default)]
    pub mode: MultiplayerMode,
    #[serde(default)]
    pub host_check: Option<Check>,
    #[serde(default)]
    pub local_check: Option<LocalCheck>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Player,
    /// Shooting and fighting: ammo, reload, recoil, damage.
    Combat,
    /// Walk and run speed, jumping, gravity.
    Movement,
    /// Not being seen or heard: detection meters, invisibility.
    Stealth,
    Inventory,
    /// Crafting, building and research.
    Crafting,
    Vehicles,
    World,
    Stats,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModKind {
    /// Write `value` once.
    Set,
    /// Keep `value` written until turned off, then put the old value back.
    Freeze,
    /// Add `value` once.
    Add,
    /// Multiply by `value` once.
    Multiply,
    /// A bool kept true while on, then put back.
    Toggle,
    /// Write a value the user picks between `min` and `max`.
    Slider,
    /// While on, every rise the game makes is made `value` times as big:
    /// money x2.
    Gain,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Mod {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub category: Category,
    #[serde(rename = "type")]
    pub kind: ModKind,
    pub target: Target,
    /// The same value for every player, used instead of `target` when the
    /// player hosts and picks "whole team". Only the host can change other
    /// players' values, so this is never used when someone else hosts.
    #[serde(default)]
    pub team_target: Option<Target>,
    /// The value is only on this computer (like money in the player's own
    /// save), so the cheat stays usable when someone else hosts or the game
    /// is online: it changes nothing for other players.
    #[serde(default)]
    pub local_only: bool,
    /// A freeze keeps each object's own value from when it is switched on
    /// (each gun's magazine), where Zazam can tell objects apart; `value`
    /// is used where it cannot.
    #[serde(default)]
    pub keep_each: bool,
    /// A freeze that lets the value move as in the normal game and fills it
    /// back up only when it drops below this percent of the kept value
    /// (health refilled below 25 %).
    #[serde(default)]
    pub refill_below: Option<f64>,
    pub value_type: ModValueType,
    #[serde(default)]
    pub value: Option<ModValue>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub hotkey: Option<String>,
    /// For a slider: `hotkey` raises the value by `step`, this lowers it.
    #[serde(default)]
    pub hotkey_down: Option<String>,
    /// For a slider: how much one hotkey press changes the value. A tenth
    /// of the range when not given.
    #[serde(default)]
    pub step: Option<f64>,
    /// Something to know before using the cheat, like where in the game it
    /// works. Shown behind an info mark.
    #[serde(default)]
    pub note: Option<String>,
    /// A key to hold: an on/off cheat is on only while it is down; a slider
    /// is at `holdValue` while it is down and back where it was after.
    #[serde(default)]
    pub hold_hotkey: Option<String>,
    /// For a slider: its value while `holdHotkey` is down (slow motion).
    #[serde(default)]
    pub hold_value: Option<f64>,
    /// The day (`YYYY-MM-DD`) someone tried this cheat in the real game and
    /// it worked. Without it the cheat shows as untested.
    #[serde(default)]
    pub verified: Option<String>,
}

impl Mod {
    /// The key to hold, already checked by [`parse`].
    pub fn hold_hotkey(&self) -> Option<Hotkey> {
        self.hold_hotkey.as_deref().and_then(|h| h.parse().ok())
    }

    /// The hotkey, already checked by [`parse`].
    pub fn hotkey(&self) -> Option<Hotkey> {
        self.hotkey.as_deref().and_then(|h| h.parse().ok())
    }

    /// The slider's lower-the-value hotkey, already checked by [`parse`].
    pub fn hotkey_down(&self) -> Option<Hotkey> {
        self.hotkey_down.as_deref().and_then(|h| h.parse().ok())
    }

    /// How much one hotkey press moves a slider.
    pub fn slider_step(&self) -> f64 {
        match (self.step, self.min, self.max) {
            (Some(step), _, _) if step > 0.0 => step,
            (_, Some(min), Some(max)) if max > min => (max - min) / 10.0,
            _ => 1.0,
        }
    }
}

/// Whether the running game is a version the mods were tested with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tested {
    Yes,
    /// The build is known and not on the list.
    No {
        build: String,
    },
    /// The build could not be read (not a Steam game, or no `steamAppId`).
    Unknown,
}

impl ModFile {
    pub fn tested(&self, build: Option<&str>) -> Tested {
        match build {
            Some(b) if self.tested_builds.iter().any(|t| t == b) => Tested::Yes,
            Some(b) => Tested::No {
                build: b.to_string(),
            },
            None => Tested::Unknown,
        }
    }
}

/// Reads and checks a mod file.
pub fn load(path: &Path) -> Result<ModFile> {
    let read_failed = |e: std::io::Error| Error::ModFileRead {
        reason: match e.kind() {
            std::io::ErrorKind::NotFound => "there is no such file".into(),
            std::io::ErrorKind::PermissionDenied => "Windows did not allow reading it".into(),
            kind => kind.to_string(),
        },
    };
    let size = fs::metadata(path).map_err(read_failed)?.len();
    if size > MAX_FILE_BYTES as u64 {
        return Err(too_large());
    }
    let bytes = fs::read(path).map_err(read_failed)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| invalid(vec!["The file is not UTF-8 text. Save it as UTF-8.".into()]))?;
    parse(&text)
}

fn too_large() -> Error {
    Error::ModFileTooLarge {
        limit_kb: MAX_FILE_BYTES / 1024,
    }
}

fn invalid(problems: Vec<String>) -> Error {
    Error::InvalidModFile { problems }
}

/// Checks a mod file's text: JSON syntax, the schema, then the rules the
/// schema cannot express.
pub fn parse(text: &str) -> Result<ModFile> {
    if text.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    let json: Json = serde_json::from_str(text).map_err(|e| {
        invalid(vec![format!(
            "Line {}, column {}: the JSON is broken ({}).",
            e.line(),
            e.column(),
            json_error_kind(&e)
        )])
    })?;

    let schema: Json = serde_json::from_str(SCHEMA).map_err(|_| Error::BrokenSchema)?;
    let validator = jsonschema::validator_for(&schema).map_err(|_| Error::BrokenSchema)?;
    let mut problems: Vec<String> = validator
        .iter_errors(&json)
        .take(MAX_PROBLEMS)
        .map(|e| schema_problem(&e))
        .collect();
    if !problems.is_empty() {
        problems.sort();
        problems.dedup();
        return Err(invalid(problems));
    }

    // The schema passed, so this only fails if the schema and the types
    // disagree, which the tests guard against.
    let file: ModFile = serde_json::from_value(json).map_err(|e| invalid(vec![format!("{e}")]))?;
    let problems = check_rules(&file);
    if problems.is_empty() {
        Ok(file)
    } else {
        Err(invalid(problems))
    }
}

/// One schema error in words. A pattern mismatch would otherwise show the
/// regular expression, which helps nobody.
fn schema_problem(e: &jsonschema::ValidationError<'_>) -> String {
    let path = readable_path(&e.instance_path().to_string());
    if let jsonschema::error::ValidationErrorKind::Pattern { .. } = e.kind() {
        let value = e
            .instance()
            .as_ref()
            .as_str()
            .unwrap_or_default()
            .to_string();
        let hint = match path.rsplit('.').next().unwrap_or_default() {
            "hotkey" => "Write it like F1, Ctrl+F2 or Ctrl+Shift+Num1.",
            "id" => "Use only a-z, 0-9 and single hyphens, like infinite-health.",
            "exe" => "Use only the file name, like Game.exe.",
            "module" => "Use only the file name, like Game.exe or UnityPlayer.dll.",
            "pattern" => {
                "Write hex bytes with spaces and ?? for any byte, like 48 8B 05 ?? ?? ?? ??."
            }
            "saveDir" => "Start with %USERPROFILE%, %APPDATA%, %LOCALAPPDATA% or %GAMEDIR%.",
            "class" => "Use the class name, like PlayerHealth or Photon.Pun.PhotonNetwork.",
            _ if path.contains("offset") => "Write a hex number, like 1A2B0 or -8.",
            _ if path.contains("testedBuilds") => "Write the Steam build ID, digits only.",
            _ => "It is not in the right form.",
        };
        return format!("{path}: \"{value}\" is not valid. {hint}");
    }
    format!("{path}: {e}")
}

fn json_error_kind(e: &serde_json::Error) -> &'static str {
    match e.classify() {
        serde_json::error::Category::Eof => "it ends too early",
        serde_json::error::Category::Syntax => "syntax error",
        serde_json::error::Category::Data | serde_json::error::Category::Io => "unexpected data",
    }
}

/// `/mods/0/hotkey` becomes `mods[0].hotkey`; the root is `the file`.
fn readable_path(pointer: &str) -> String {
    let mut out = String::new();
    for part in pointer.split('/').skip(1) {
        let part = part.replace("~1", "/").replace("~0", "~");
        if part.chars().all(|c| c.is_ascii_digit()) && !part.is_empty() {
            out.push_str(&format!("[{part}]"));
        } else {
            if !out.is_empty() {
                out.push('.');
            }
            out.push_str(&part);
        }
    }
    if out.is_empty() {
        "the file".into()
    } else {
        out
    }
}

/// Rules that need more than one field at a time.
fn check_rules(file: &ModFile) -> Vec<String> {
    let mut problems = Vec::new();
    let engine = file.game.engine;

    if let Some(dir) = &file.game.save_dir
        && dir.split('\\').any(|part| part == ".." || part == ".")
    {
        problems.push("game.saveDir: . and .. are not allowed in the path.".into());
    }

    if let Some(mp) = &file.multiplayer {
        for (name, check) in [
            ("inMultiplayerCheck", &mp.in_multiplayer_check),
            ("hostCheck", &mp.host_check),
        ] {
            if let Some(check) = check {
                let at = format!("multiplayer.{name}");
                check_target(&at, &check.target, check.value_type, engine, &mut problems);
                check_value(&at, "equals", check.equals, check.value_type, &mut problems);
            }
        }
        if mp.local_check.is_some() && engine == Engine::Memory {
            problems.push(
                "multiplayer.localCheck: only Unity games can check for the local player.".into(),
            );
        }
    }

    let mut ids = HashSet::new();
    let mut hotkeys = HashSet::new();
    for (i, m) in file.mods.iter().enumerate() {
        let at = format!("mods[{i}]");
        if !ids.insert(m.id.as_str()) {
            problems.push(format!(
                "{at}.id: another mod already uses the id {}.",
                m.id
            ));
        }
        for (field, text) in [
            ("hotkey", &m.hotkey),
            ("hotkeyDown", &m.hotkey_down),
            ("holdHotkey", &m.hold_hotkey),
        ] {
            let Some(text) = text else {
                continue;
            };
            match text.parse::<Hotkey>() {
                Ok(hotkey) if !hotkeys.insert(hotkey) => {
                    problems.push(format!("{at}.{field}: another mod already uses {hotkey}."))
                }
                Ok(hotkey) if hotkey.is_modifier_only() && field != "holdHotkey" => problems.push(
                    format!("{at}.{field}: {hotkey} alone can only be a key to hold (holdHotkey)."),
                ),
                Ok(_) => {}
                Err(e) => problems.push(format!("{at}.{field}: {e}")),
            }
        }
        match m.kind {
            ModKind::Set | ModKind::Add | ModKind::Multiply if m.hold_hotkey.is_some() => {
                problems.push(format!(
                    "{at}.holdHotkey: only an on/off cheat or a slider has a key to hold."
                ));
            }
            _ => {}
        }
        if let Some(percent) = m.refill_below {
            if m.kind != ModKind::Freeze {
                problems.push(format!("{at}.refillBelow: only a freeze can refill."));
            } else if !m.value_type.is_numeric() {
                problems.push(format!("{at}.refillBelow: an on/off value cannot refill."));
            } else if !(1.0..=99.0).contains(&percent) {
                problems.push(format!("{at}.refillBelow: must be a percent from 1 to 99."));
            } else if !m.keep_each && m.value.and_then(ModValue::as_f64).is_none_or(|v| v <= 0.0) {
                problems.push(format!(
                    "{at}.refillBelow: refilling needs a value above 0 to fill up to."
                ));
            }
        }
        if let Some(day) = &m.verified {
            let b = day.as_bytes();
            let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
            if b.len() != 10
                || b[4] != b'-'
                || b[7] != b'-'
                || !digits(0..4)
                || !digits(5..7)
                || !digits(8..10)
            {
                problems.push(format!("{at}.verified: write the day as YYYY-MM-DD."));
            }
        }
        if m.hold_value.is_some() && m.kind != ModKind::Slider {
            problems.push(format!(
                "{at}.holdValue: only a slider has a value to hold."
            ));
        }
        if m.kind == ModKind::Slider && m.hold_hotkey.is_some() && m.hold_value.is_none() {
            problems.push(format!(
                "{at}.holdValue: a slider with a key to hold needs the value it holds."
            ));
        }
        if let (Some(v), Some(min), Some(max)) = (m.hold_value, m.min, m.max)
            && !(min..=max).contains(&v)
        {
            problems.push(format!("{at}.holdValue: must be between min and max."));
        }
        if m.kind != ModKind::Slider {
            if m.hotkey_down.is_some() {
                problems.push(format!(
                    "{at}.hotkeyDown: only a slider has a second hotkey."
                ));
            }
            if m.step.is_some() {
                problems.push(format!("{at}.step: only a slider has a step."));
            }
        }
        if m.step.is_some_and(|step| step.is_nan() || step <= 0.0) {
            problems.push(format!("{at}.step: must be more than 0."));
        }
        check_target(&at, &m.target, m.value_type, engine, &mut problems);
        if let Some(team) = &m.team_target {
            check_target(
                &format!("{at}.teamTarget"),
                team,
                m.value_type,
                engine,
                &mut problems,
            );
        }
        check_mod_values(&at, m, &mut problems);
    }
    problems.truncate(MAX_PROBLEMS);
    problems
}

/// The target's kind must match the game's engine, the value type must suit
/// the target, and a memory path must parse.
fn check_target(
    at: &str,
    target: &Target,
    value_type: ModValueType,
    engine: Engine,
    problems: &mut Vec<String>,
) {
    match (target, engine) {
        (Target::Unity(_), Engine::UnityMono | Engine::UnityIl2Cpp) => {
            if !value_type.fits_unity() {
                problems.push(format!(
                    "{at}.valueType: Unity targets use int, float or bool."
                ));
            }
        }
        (Target::Memory(memory), Engine::Memory) => {
            if !value_type.fits_memory() {
                problems.push(format!(
                    "{at}.valueType: memory targets need a size: bool, u8, i32, i64, f32 or f64."
                ));
            }
            if let Err(e) = memory.location() {
                problems.push(format!("{at}.target: {e}"));
            }
        }
        (Target::Unity(unreal), Engine::Unreal) => {
            if !value_type.fits_unity() {
                problems.push(format!(
                    "{at}.valueType: Unreal targets use int, float or bool."
                ));
            }
            if unreal.scope != Scope::All {
                problems.push(format!(
                    "{at}.target.scope: Unreal targets use the scope all for now."
                ));
            }
        }
        (Target::Unity(dotnet), Engine::Dotnet) => {
            if !value_type.fits_unity() {
                problems.push(format!(
                    "{at}.valueType: .NET targets use int, float or bool."
                ));
            }
            if dotnet.scope == Scope::LocalPlayer {
                problems.push(format!(
                    "{at}.target.scope: .NET targets use the scope all or static."
                ));
            }
        }
        (
            Target::Unity(source),
            Engine::Source
            | Engine::Frostbite
            | Engine::ReEngine
            | Engine::Godot
            | Engine::Creation,
        ) => {
            if !value_type.fits_unity() {
                problems.push(format!(
                    "{at}.valueType: Source, Frostbite, RE Engine, Godot and Creation targets use int, float or bool."
                ));
            }
            if source.scope != Scope::All {
                problems.push(format!(
                    "{at}.target.scope: Source, Frostbite, RE Engine, Godot and Creation targets use the scope all."
                ));
            }
        }
        (
            Target::Memory(_),
            Engine::Unreal
            | Engine::Dotnet
            | Engine::Source
            | Engine::Frostbite
            | Engine::ReEngine
            | Engine::Godot
            | Engine::Creation,
        ) => problems.push(format!(
            "{at}.target: the game is read by class names, so targets need a class, not a module."
        )),
        (Target::Unity(_), Engine::Memory) => problems.push(format!(
            "{at}.target: the game's engine is memory, so targets need a module, not a class."
        )),
        (Target::Memory(_), Engine::UnityMono | Engine::UnityIl2Cpp) => problems.push(format!(
            "{at}.target: the game is a Unity game, so targets need a class, not a module."
        )),
    }
}

/// A value must fit its type: true or false for bool, a whole number in
/// range for integer types, any number for floats.
fn check_value(
    at: &str,
    field: &str,
    value: ModValue,
    value_type: ModValueType,
    problems: &mut Vec<String>,
) {
    let fits = match (value, value_type) {
        (ModValue::Bool(_), ModValueType::Bool) => true,
        (ModValue::Bool(_), _) | (_, ModValueType::Bool) => false,
        (v, t) => match (t.int_range(), v) {
            (Some(_), ModValue::Float(_)) => false,
            (Some((lo, hi)), v) => v.as_f64().is_some_and(|x| (lo..=hi).contains(&x)),
            (None, _) => true,
        },
    };
    if !fits {
        problems.push(format!(
            "{at}.{field}: {} does not fit valueType {}.",
            value_text(value),
            type_name(value_type)
        ));
    }
}

fn check_mod_values(at: &str, m: &Mod, problems: &mut Vec<String>) {
    let numeric = m.value_type.is_numeric();
    match m.kind {
        ModKind::Add | ModKind::Multiply | ModKind::Slider if !numeric => {
            problems.push(format!(
                "{at}.type: a bool cannot be used with this type of mod."
            ));
            return;
        }
        _ => {}
    }

    if m.kind == ModKind::Gain {
        if !numeric {
            problems.push(format!(
                "{at}.type: a bool cannot be used with this type of mod."
            ));
            return;
        }
        match m.value.and_then(ModValue::as_f64) {
            Some(times) if times > 1.0 && times <= 1000.0 => {}
            _ => problems.push(format!(
                "{at}.value: gain needs how many times as much, more than 1 and at most 1000."
            )),
        }
        return;
    }

    if let Some(value) = m.value {
        if m.kind == ModKind::Multiply {
            // Multiplying an int by 1.5 is fine; the result is rounded.
            if value.as_f64().is_none() {
                problems.push(format!("{at}.value: multiply needs a number."));
            }
        } else {
            check_value(at, "value", value, m.value_type, problems);
        }
    }

    for (field, bound) in [("min", m.min), ("max", m.max)] {
        let Some(bound) = bound else { continue };
        if !numeric {
            problems.push(format!("{at}.{field}: bool values have no {field}."));
        } else if let Some((lo, hi)) = m.value_type.int_range() {
            if bound.fract() != 0.0 {
                problems.push(format!(
                    "{at}.{field}: must be a whole number for {}.",
                    type_name(m.value_type)
                ));
            } else if !(lo..=hi).contains(&bound) {
                problems.push(format!(
                    "{at}.{field}: {bound} does not fit valueType {}.",
                    type_name(m.value_type)
                ));
            }
        }
    }
    if let (Some(min), Some(max)) = (m.min, m.max) {
        if min >= max {
            problems.push(format!("{at}.max: must be larger than min."));
        } else if let Some(v) = m.value.and_then(ModValue::as_f64)
            && m.kind != ModKind::Multiply
            && !(min..=max).contains(&v)
        {
            problems.push(format!("{at}.value: must be between min and max."));
        }
    }
}

fn value_text(value: ModValue) -> String {
    match value {
        ModValue::Bool(b) => b.to_string(),
        ModValue::Int(i) => i.to_string(),
        ModValue::Float(f) => f.to_string(),
    }
}

fn type_name(t: ModValueType) -> &'static str {
    match t {
        ModValueType::Int => "int",
        ModValueType::Float => "float",
        ModValueType::Bool => "bool",
        ModValueType::U8 => "u8",
        ModValueType::I32 => "i32",
        ModValueType::I64 => "i64",
        ModValueType::F32 => "f32",
        ModValueType::F64 => "f64",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPO: &str = include_str!("../../../examples/repo.json");
    const MEMORY: &str = include_str!("../tests/modfiles/memory-valid.json");

    fn problems(text: &str) -> Vec<String> {
        match parse(text) {
            Err(Error::InvalidModFile { problems }) => problems,
            Err(e) => panic!("unexpected error: {e}"),
            Ok(_) => Vec::new(),
        }
    }

    /// The memory example with the field at `pointer` set (added if missing).
    fn memory_with(pointer: &str, value: Json) -> String {
        let mut json: Json = serde_json::from_str(MEMORY).unwrap();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        match json.pointer_mut(parent).unwrap() {
            Json::Object(map) => {
                map.insert(key.to_string(), value);
            }
            Json::Array(items) => items[key.parse::<usize>().unwrap()] = value,
            _ => panic!("{parent} is not an object or array"),
        }
        json.to_string()
    }

    fn memory_without(parent: &str, key: &str) -> String {
        let mut json: Json = serde_json::from_str(MEMORY).unwrap();
        json.pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(key);
        json.to_string()
    }

    #[test]
    fn a_second_hotkey_and_a_step_are_for_sliders_only() {
        let p = problems(&memory_with("/mods/0/hotkeyDown", Json::from("F9")));
        assert!(has(&p, "mods[0].hotkeyDown: only a slider"), "{p:?}");
        let mut json: Json = serde_json::from_str(MEMORY).unwrap();
        json["mods"][0]["type"] = Json::from("slider");
        json["mods"][0]["min"] = Json::from(0);
        json["mods"][0]["max"] = Json::from(200);
        json["mods"][0]["hotkeyDown"] = Json::from("F9");
        json["mods"][0]["step"] = Json::from(-1);
        let p = problems(&json.to_string());
        assert!(!p.iter().any(|x| x.contains("hotkeyDown")), "{p:?}");
        assert!(has(&p, "mods[0].step:"), "{p:?}");
        json["mods"][0]["step"] = Json::from(5);
        json["mods"][0]["note"] = Json::from("Works in a mission only.");
        let file = parse(&json.to_string()).unwrap();
        assert_eq!(file.mods[0].hotkey_down().unwrap().to_string(), "F9");
        assert_eq!(file.mods[0].slider_step(), 5.0);
        assert_eq!(
            file.mods[0].note.as_deref(),
            Some("Works in a mission only.")
        );
        json["mods"][0].as_object_mut().unwrap().remove("step");
        let file = parse(&json.to_string()).unwrap();
        assert_eq!(file.mods[0].slider_step(), 20.0);
    }

    #[test]
    fn only_a_number_freeze_refills_below_a_percent() {
        let file = parse(&memory_with("/mods/0/refillBelow", Json::from(25))).unwrap();
        assert_eq!(file.mods[0].refill_below, Some(25.0));
        let p = problems(&memory_with("/mods/0/refillBelow", Json::from(100)));
        assert!(has(&p, "mods[0].refillBelow"), "{p:?}");
        let p = problems(&memory_with("/mods/1/refillBelow", Json::from(25)));
        assert!(
            has(&p, "mods[1].refillBelow: only a freeze can refill"),
            "{p:?}"
        );
        let mut json: Json = serde_json::from_str(MEMORY).unwrap();
        json["mods"][0]["refillBelow"] = Json::from(25);
        json["mods"][0]["value"] = Json::from(0);
        let p = problems(&json.to_string());
        assert!(has(&p, "needs a value above 0"), "{p:?}");
        // Each object fills up to its own value.
        json["mods"][0]["keepEach"] = Json::from(true);
        assert!(parse(&json.to_string()).is_ok());
        json["mods"][0]["valueType"] = Json::from("bool");
        json["mods"][0]["value"] = Json::from(true);
        let p = problems(&json.to_string());
        assert!(has(&p, "an on/off value cannot refill"), "{p:?}");
    }

    fn has(problems: &[String], needle: &str) -> bool {
        problems.iter().any(|p| p.contains(needle))
    }

    #[test]
    fn every_example_mod_file_is_valid() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
        let mut checked = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|x| x == "json") {
                let text = std::fs::read_to_string(&path).unwrap();
                if let Err(e) = parse(&text) {
                    panic!("{}: {e}", path.display());
                }
                checked += 1;
            }
        }
        assert!(checked >= 12);
    }

    #[test]
    fn a_godot_target_names_its_script_by_file() {
        let text = include_str!("../../../examples/buckshotroulette.json");
        let file = parse(text).unwrap();
        assert!(
            matches!(&file.mods[0].target, Target::Unity(t) if t.class == "res://scripts/RoundManager.gd")
        );
    }

    #[test]
    fn a_check_can_pass_on_any_other_value() {
        let text = include_str!("../../../examples/scheduleone.json");
        let file = parse(text).unwrap();
        let check = file.multiplayer.unwrap().in_multiplayer_check.unwrap();
        assert!(check.not);
        assert_eq!(check.equals, ModValue::Int(0));
        let plain = parse(include_str!("../../../examples/stardewvalley.json")).unwrap();
        assert!(!plain.multiplayer.unwrap().in_multiplayer_check.unwrap().not);
    }

    #[test]
    fn the_schema_compiles() {
        let schema: Json = serde_json::from_str(SCHEMA).unwrap();
        jsonschema::validator_for(&schema).unwrap();
    }

    #[test]
    fn examples_are_valid() {
        let repo = parse(REPO).unwrap();
        assert_eq!(repo.game.engine, Engine::UnityMono);
        assert!(
            repo.mods
                .iter()
                .all(|m| matches!(m.target, Target::Unity(_)))
        );

        let memory = parse(MEMORY).unwrap();
        assert_eq!(memory.game.engine, Engine::Memory);
        let Target::Memory(target) = &memory.mods[0].target else {
            panic!("expected a memory target");
        };
        assert!(target.location().is_ok());
        assert_eq!(memory.mods[0].hotkey().unwrap().to_string(), "F1");
    }

    #[test]
    fn broken_json_says_where() {
        let p = problems("{\n  \"schema\": 1,\n  oops\n}");
        assert_eq!(p.len(), 1);
        assert!(p[0].starts_with("Line 3, column 3"), "{p:?}");
    }

    #[test]
    fn schema_problems_name_the_field() {
        let p = problems(&memory_with("/mods/0/hotkey", Json::from("F99")));
        assert!(
            has(&p, "mods[0].hotkey: \"F99\" is not valid. Write it like F1"),
            "{p:?}"
        );
        let p = problems(&memory_with("/mods/0/id", Json::from("Bad Id")));
        assert!(has(&p, "mods[0].id"), "{p:?}");
        let p = problems(&memory_with("/license", Json::from("MIT")));
        assert!(has(&p, "license"), "{p:?}");
        let p = problems(&memory_without("/mods/0", "value"));
        assert!(has(&p, "mods[0]"), "{p:?}");
        let p = problems(&memory_with("/game/extra", Json::from(1)));
        assert!(has(&p, "game"), "{p:?}");
        // Code or anything else unknown is refused.
        let p = problems(&memory_with("/mods/0/script", Json::from("x()")));
        assert!(has(&p, "mods[0]"), "{p:?}");
    }

    #[test]
    fn multiplayer_needs_its_checks() {
        let p = problems(&memory_without("/multiplayer", "inMultiplayerCheck"));
        assert!(has(&p, "multiplayer"), "{p:?}");
        let p = problems(&memory_without("/multiplayer", "hostCheck"));
        assert!(has(&p, "multiplayer"), "{p:?}");
    }

    #[test]
    fn rules_beyond_the_schema() {
        let p = problems(&memory_with("/mods/1/id", Json::from("infinite-health")));
        assert!(has(&p, "another mod already uses the id"), "{p:?}");
        let p = problems(&memory_with("/mods/1/hotkey", Json::from("F1")));
        assert!(has(&p, "another mod already uses F1"), "{p:?}");
        // Same keys in another order are the same hotkey.
        let both = memory_with("/mods/0/hotkey", Json::from("Ctrl+Shift+F3"));
        let mut json: Json = serde_json::from_str(&both).unwrap();
        json["mods"][1]["hotkey"] = Json::from("Shift+Ctrl+F3");
        let p = problems(&json.to_string());
        assert!(has(&p, "another mod already uses Ctrl+Shift+F3"), "{p:?}");
        let p = problems(&memory_with("/mods/0/valueType", Json::from("int")));
        assert!(has(&p, "memory targets need a size"), "{p:?}");
        let p = problems(&memory_with("/mods/0/value", Json::from(2.5)));
        assert!(has(&p, "does not fit valueType i32"), "{p:?}");
        let p = problems(&memory_with("/mods/0/value", Json::from(5_000_000_000i64)));
        assert!(has(&p, "does not fit"), "{p:?}");
        let p = problems(&memory_with("/mods/1/min", Json::from(-5_000_000_000i64)));
        assert!(has(&p, "mods[1].min"), "{p:?}");
        let p = problems(&memory_with("/mods/1/min", Json::from(1_000_000)));
        assert!(has(&p, "larger than min"), "{p:?}");
        let p = problems(&memory_with("/mods/1/value", Json::from(-5)));
        assert!(has(&p, "between min and max"), "{p:?}");
        let p = problems(&memory_with(
            "/game/saveDir",
            Json::from("%APPDATA%\\..\\Secrets"),
        ));
        assert!(has(&p, "saveDir"), "{p:?}");
        let p = problems(&memory_with("/mods/0/target/offsets/0", Json::from("zz")));
        assert!(has(&p, "mods[0].target"), "{p:?}");
    }

    #[test]
    fn targets_must_match_the_engine() {
        let p = problems(&memory_with("/game/engine", Json::from("unity-mono")));
        assert!(has(&p, "targets need a class"), "{p:?}");
        let p = problems(&memory_with("/game/engine", Json::from("unity-il2cpp")));
        assert!(has(&p, "targets need a class"), "{p:?}");
    }

    #[test]
    fn co_op_games_keep_cheats_on_with_friends() {
        let file = parse(REPO).unwrap();
        assert_eq!(file.multiplayer.unwrap().mode, MultiplayerMode::Coop);
        let mut json: Json = serde_json::from_str(REPO).unwrap();
        *json.pointer_mut("/multiplayer/mode").unwrap() = Json::from("coop");
        assert!(
            parse(&json.to_string()).is_err(),
            "the mode is spelled co-op"
        );
    }

    #[test]
    fn verified_cheats_carry_a_day() {
        let mut json: Json = serde_json::from_str(REPO).unwrap();
        json["mods"][0]["verified"] = Json::from("2026-12-11");
        let file = parse(&json.to_string()).unwrap();
        assert_eq!(file.mods[0].verified.as_deref(), Some("2026-12-11"));
        assert!(file.mods[1].verified.is_none());
        json["mods"][0]["verified"] = Json::from("11.12.2026");
        assert!(parse(&json.to_string()).is_err());
    }

    #[test]
    fn il2cpp_games_use_unity_targets() {
        let mut json: Json = serde_json::from_str(REPO).unwrap();
        *json.pointer_mut("/game/engine").unwrap() = Json::from("unity-il2cpp");
        let file = parse(&json.to_string()).unwrap();
        assert_eq!(file.game.engine, Engine::UnityIl2Cpp);
        assert!(file.game.engine.is_unity());
        assert!(!Engine::Memory.is_unity());
    }

    #[test]
    fn readable_paths() {
        assert_eq!(readable_path("/mods/0/hotkey"), "mods[0].hotkey");
        assert_eq!(readable_path("/game"), "game");
        assert_eq!(readable_path(""), "the file");
    }

    #[test]
    fn tested_builds() {
        let file = parse(MEMORY).unwrap();
        assert_eq!(file.tested(Some("123456")), Tested::Yes);
        assert_eq!(
            file.tested(Some("999")),
            Tested::No {
                build: "999".into()
            }
        );
        assert_eq!(file.tested(None), Tested::Unknown);
    }

    #[test]
    fn size_limit() {
        let big = " ".repeat(MAX_FILE_BYTES + 1);
        assert!(matches!(parse(&big), Err(Error::ModFileTooLarge { .. })));
    }
}

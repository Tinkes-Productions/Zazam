//! Godot 4 games with GDScript, read from outside.
//!
//! A script's variables live in its instance (`GDScriptInstance`) as an
//! array of `Variant`s (24 bytes each: the type, then the value). Their
//! names are in the script (`GDScript::member_indices`, a hash map from
//! name to index). Instances and scripts are found by their C++ classes'
//! vtables ([`crate::rtti`]: official Godot builds use MinGW, so the
//! Itanium type names), and where the script, the variables and the name
//! map are kept in them is measured on the game's own objects, because it
//! moves between Godot versions.
//!
//! A script is named by its file, like `res://player/player.gd`. Godot 3
//! keeps names differently and is not read; Godot games in C# are .NET
//! games ([`crate::modfile::Engine::Dotnet`]).
//!
//! The game's speed is not a script's: the engine keeps it in its own
//! `Engine` object (one per game, found by its vtable too). A mod file names
//! it with the class [`ENGINE_CLASS`] and the path [`TIME_SCALE`].

use std::collections::{HashMap, HashSet};

use crate::memory::MemorySource;
use crate::process::ModuleInfo;
use crate::rtti::{self, ModuleImage};
use crate::unreal::{self, Candidate, Kind, Place};
use crate::value_names;
use crate::{Error, Result};

/// The class a mod file names for the engine's own clock.
pub const ENGINE_CLASS: &str = "Engine";
/// The engine's speed (`Engine.time_scale`): 1 is normal.
pub const TIME_SCALE: &str = "time_scale";

const VARIANT: usize = 24;
const VARIANT_BOOL: u32 = 1;
const VARIANT_INT: u32 = 2;
const VARIANT_FLOAT: u32 = 3;
/// More types than any Godot 4 has.
const VARIANT_TYPES: u32 = 48;
const MAX_MEMBERS: usize = 4096;
const MAX_INSTANCES: usize = 64;
const KEEP: usize = 8192;
/// How many instances the layout is measured on.
const SAMPLE: usize = 256;

/// Where an instance keeps its variables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Members {
    /// `LocalVector`: count and capacity (u32 each), then the array.
    Local(usize),
    /// `Vector` (copy on write): a pointer to the array, its size 8 bytes before.
    Shared(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// In an instance: its script.
    pub script_at: usize,
    pub members: Members,
    /// In a script: the name map.
    pub names_at: usize,
}

/// What Zazam knows about a running Godot game.
pub struct GodotGame {
    instance_vtable: usize,
    script_vtable: usize,
    pub layout: Layout,
    /// Vtables of the classes called `Engine`: the engine's own is one.
    engine_vtables: Vec<usize>,
    /// Objects with one of them, found with the scripts: object and vtable.
    engines: Vec<(usize, usize)>,
}

/// Where Godot's `Engine` object keeps the game's speed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Clock {
    /// `_time_scale`: the speed the main loop goes by.
    at: usize,
    /// Godot 4.6 and later: `_game_time_scale` (what scripts set as
    /// `Engine.time_scale`) right after it, then `_user_time_scale`; the
    /// speed is the two multiplied, so both are written.
    game_scale: bool,
}

/// A script with live instances.
struct Script {
    path: String,
    /// Each variable's name and index.
    names: Vec<(String, usize)>,
    instances: Vec<usize>,
}

impl GodotGame {
    /// Finds the classes in the game's exe and measures the layout on its
    /// live script instances.
    pub fn locate(memory: &impl MemorySource, exe: &ModuleInfo) -> Result<Self> {
        let image = ModuleImage::read(memory, exe)?;
        let not_found = |what| Error::UnrealNotFound { what };
        let instance_vtable = rtti::vtable_of(&image, "GDScriptInstance")
            .ok_or(not_found("Godot GDScriptInstance class"))?;
        let script_vtable =
            rtti::vtable_of(&image, "GDScript").ok_or(not_found("Godot GDScript class"))?;
        let engine_vtables = rtti::vtables_named(&image, ENGINE_CLASS);
        let mut wanted = HashSet::from([instance_vtable]);
        wanted.extend(engine_vtables.iter().copied());
        let live = rtti::instances(memory, &wanted, SAMPLE)?;
        let engines = engine_objects(&live, &engine_vtables);
        let sample = live
            .get(&instance_vtable)
            .map(|(_, objects)| objects.clone())
            .unwrap_or_default();
        if sample.is_empty() {
            return Err(Error::UnrealPath {
                reason:
                    "The game has no scripts running yet. Start or load a game, then connect again."
                        .into(),
            });
        }
        let layout =
            measure(memory, &sample, script_vtable).ok_or(not_found("Godot script layout"))?;
        Ok(GodotGame {
            instance_vtable,
            script_vtable,
            layout,
            engine_vtables,
            engines,
        })
    }

    /// The live scripts, by their file.
    fn scripts(&self, memory: &impl MemorySource) -> Result<HashMap<String, Script>> {
        let wanted = HashSet::from([self.instance_vtable]);
        let live = rtti::instances(memory, &wanted, KEEP)?;
        let objects = live
            .get(&self.instance_vtable)
            .map(|(_, o)| o.clone())
            .unwrap_or_default();
        let mut by_script: HashMap<usize, Vec<usize>> = HashMap::new();
        for object in objects {
            if let Ok(script) = read_ptr(memory, object + self.layout.script_at)
                && read_ptr(memory, script).is_ok_and(|v| v == self.script_vtable)
            {
                by_script.entry(script).or_default().push(object);
            }
        }
        let mut out: HashMap<String, Script> = HashMap::new();
        for (script, instances) in by_script {
            let Some(names) = name_map(memory, script + self.layout.names_at) else {
                continue;
            };
            let path = script_path(memory, script).unwrap_or_else(|| format!("script@{script:x}"));
            let entry = out.entry(path.clone()).or_insert(Script {
                path,
                names,
                instances: Vec::new(),
            });
            entry.instances.extend(instances);
        }
        Ok(out)
    }

    /// Every running script whose path or a variable's name contains
    /// `word` (all of them for an empty word): its path, how many objects
    /// run it and its variables. For finding where a game keeps a value.
    pub fn fields_matching(&self, memory: &impl MemorySource, word: &str) -> Result<Vec<String>> {
        let word = word.to_lowercase();
        let mut out = Vec::new();
        for script in self.scripts(memory)?.into_values() {
            let path_hit = script.path.to_lowercase().contains(&word);
            let names: Vec<&str> = script
                .names
                .iter()
                .map(|(n, _)| n.as_str())
                .filter(|n| path_hit || n.to_lowercase().contains(&word))
                .collect();
            if names.is_empty() && !path_hit {
                continue;
            }
            out.push(format!(
                "{} ({} objects): {}",
                script.path,
                script.instances.len(),
                names.join(", ")
            ));
        }
        out.sort();
        Ok(out)
    }

    /// Values with player-like names in scripts that have live instances.
    pub fn discover(&self, memory: &impl MemorySource) -> Result<Vec<Candidate>> {
        let mut out = Vec::new();
        for script in self.scripts(memory)?.into_values() {
            let count = script.instances.len();
            if count > MAX_INSTANCES {
                continue;
            }
            let Some(array) = members(memory, script.instances[0], self.layout.members) else {
                continue;
            };
            let context = [script.path.as_str()];
            for (name, index) in &script.names {
                let Some(place) = variable(memory, script.instances[0], array, *index) else {
                    continue;
                };
                let Some(name_match) = value_names::classify(
                    name.trim_start_matches('_'),
                    &context,
                    matches!(place.kind, Kind::Bool { .. }),
                ) else {
                    continue;
                };
                out.push(Candidate {
                    class: script.path.clone(),
                    path: name.clone(),
                    kind: name_match.kind,
                    score: name_match.score,
                    max: name_match.max,
                    value_kind: place.kind,
                    value: unreal::read_value(memory, &place).ok(),
                    count,
                    label: None,
                });
            }
        }
        out.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(a.class.cmp(&b.class))
                .then(a.path.cmp(&b.path))
        });
        Ok(out)
    }

    /// Where the variable `path` is in every live instance of the script
    /// `class` (its file), or, for the class [`ENGINE_CLASS`], where the
    /// engine keeps the game's speed.
    pub fn places(
        &self,
        memory: &impl MemorySource,
        class: &str,
        path: &str,
    ) -> Result<Vec<Place>> {
        if class == ENGINE_CLASS {
            return self.engine_places(memory, path);
        }
        let scripts = self.scripts(memory)?;
        let script = scripts.get(class).ok_or_else(|| Error::UnrealPath {
            reason: format!(
                "Nothing in the game runs {class} right now. Try again in the game world."
            ),
        })?;
        let index = script
            .names
            .iter()
            .find(|(n, _)| n == path)
            .map(|(_, i)| *i)
            .ok_or_else(|| Error::UnrealPath {
                reason: format!("{class} has no variable called {path}."),
            })?;
        let mut places = Vec::new();
        for &object in &script.instances {
            if let Some(array) = members(memory, object, self.layout.members)
                && let Some(mut place) = variable(memory, object, array, index)
            {
                place.object_class = self.instance_vtable;
                places.push(place);
            }
        }
        if places.is_empty() {
            return Err(Error::UnrealPath {
                reason: format!("{path} is not a number or a bool right now."),
            });
        }
        Ok(places)
    }

    /// Where the engine keeps the game's speed: `_time_scale` and, from
    /// Godot 4.6 on, `_game_time_scale` after it.
    fn engine_places(&self, memory: &impl MemorySource, path: &str) -> Result<Vec<Place>> {
        if path != TIME_SCALE {
            return Err(Error::UnrealPath {
                reason: format!(
                    "Zazam can change only the Godot engine's {TIME_SCALE}, not {path}."
                ),
            });
        }
        let measured = |objects: &[(usize, usize)]| {
            objects
                .iter()
                .find_map(|&(object, vtable)| clock(memory, object).map(|c| (object, vtable, c)))
        };
        let mut found = measured(&self.engines);
        if found.is_none() && !self.engine_vtables.is_empty() {
            // Not found with the scripts: the heap once more.
            let wanted: HashSet<usize> = self.engine_vtables.iter().copied().collect();
            let live = rtti::instances(memory, &wanted, 8)?;
            found = measured(&engine_objects(&live, &self.engine_vtables));
        }
        let (object, vtable, clock) = found.ok_or_else(|| Error::UnrealPath {
            reason: "Zazam could not find the game's speed in this version of Godot.".into(),
        })?;
        let place = |address| Place {
            object,
            object_class: vtable,
            address,
            kind: Kind::F64,
        };
        let mut places = vec![place(object + clock.at)];
        if clock.game_scale {
            places.push(place(object + clock.at + 8));
        }
        Ok(places)
    }
}

/// The objects of `vtables` in a look through the heap, with their vtable.
fn engine_objects(
    live: &HashMap<usize, (usize, Vec<usize>)>,
    vtables: &[usize],
) -> Vec<(usize, usize)> {
    vtables
        .iter()
        .filter_map(|&vtable| live.get(&vtable).map(|(_, objects)| (vtable, objects)))
        .flat_map(|(vtable, objects)| objects.iter().map(move |&object| (object, vtable)))
        .collect()
}

/// Where `object`, if it is Godot's `Engine`, keeps the game's speed. From
/// 4.0 on it starts with the vtable, frames drawn (u64), the frame delay
/// (u32), frame ticks (u64), the last step in seconds (f64), physics ticks
/// per second (i32, 60; in 4.6 the user's ticks after it), the jitter fix
/// (f64, 0.5), frames per second (f64), the fps cap (i32) and the audio
/// latency (i32, not in 4.0), and then the speed (f64, 1.0): at 72 in every
/// version so far. Another place is taken only where all of that reads in
/// front of it.
fn clock(memory: &impl MemorySource, object: usize) -> Option<Clock> {
    let mut b = [0u8; 0x100];
    memory.read_into(object, &mut b).ok()?;
    let f = |at: usize| {
        let mut x = [0u8; 8];
        x.copy_from_slice(&b[at..at + 8]);
        f64::from_le_bytes(x)
    };
    let i = |at: usize| i32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    // A plain number: 0 or a normal float, not the bits of a counter.
    let plain = |x: f64, max: f64| (x == 0.0 || x.is_normal()) && (0.0..=max).contains(&x);
    let speed_at = |at: usize| {
        plain(f(at - 40), 1000.0)
            && (1..=10_000).contains(&i(at - 32))
            && plain(f(at - 24), 10.0)
            && plain(f(at - 16), 100_000.0)
            && (0..=100_000).contains(&i(at - 8))
            && plain(f(at), 1000.0)
    };
    let at = std::iter::once(72)
        .chain((48..=0xC0).step_by(8))
        .find(|&at| speed_at(at))?;
    let (speed, game, user) = (f(at), f(at + 8), f(at + 16));
    let game_scale = plain(game, 1000.0)
        && plain(user, 1000.0)
        && (speed - game * user).abs() <= 1e-6 * speed.max(1.0);
    Some(Clock { at, game_scale })
}

/// The variable at `index`: where its value is and its type, if a number
/// or a bool.
fn variable(
    memory: &impl MemorySource,
    object: usize,
    array: (usize, usize),
    index: usize,
) -> Option<Place> {
    let (data, count) = array;
    if index >= count {
        return None;
    }
    let at = data + index * VARIANT;
    let kind = match read_u32(memory, at).ok()? {
        VARIANT_BOOL => Kind::Bool { mask: 1 },
        VARIANT_INT => Kind::I64,
        VARIANT_FLOAT => Kind::F64,
        _ => return None,
    };
    Some(Place {
        object,
        object_class: 0,
        address: at + 8,
        kind,
    })
}

/// An instance's variables: the array and how many.
fn members(memory: &impl MemorySource, object: usize, at: Members) -> Option<(usize, usize)> {
    let (data, count) = match at {
        Members::Local(o) => {
            let count = read_u32(memory, object + o).ok()? as usize;
            let capacity = read_u32(memory, object + o + 4).ok()? as usize;
            if count > capacity || capacity > MAX_MEMBERS {
                return None;
            }
            (read_ptr(memory, object + o + 8).ok()?, count)
        }
        Members::Shared(o) => {
            let data = read_ptr(memory, object + o).ok()?;
            if data == 0 {
                return Some((0, 0));
            }
            (data, read_ptr(memory, data.checked_sub(8)?).ok()?)
        }
    };
    if count > MAX_MEMBERS || (count > 0 && !unreal::looks_like_pointer(data)) {
        return None;
    }
    // Every entry is a variant.
    let mut bytes = vec![0u8; count * VARIANT];
    memory.read_into(data, &mut bytes).ok()?;
    bytes
        .chunks_exact(VARIANT)
        .all(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]) < VARIANT_TYPES)
        .then_some((data, count))
}

/// A script's name map (`HashMap<StringName, MemberInfo>` at `at`): the
/// names in order, with their indices, which run 0, 1, 2 and on.
fn name_map(memory: &impl MemorySource, at: usize) -> Option<Vec<(String, usize)>> {
    let size = read_u32(memory, at + 36).ok()? as usize;
    if size == 0 || size > MAX_MEMBERS {
        return None;
    }
    let mut element = read_ptr(memory, at + 16).ok()?;
    let mut out = Vec::with_capacity(size);
    let mut seen = HashSet::new();
    while element != 0 && out.len() < size {
        if !unreal::looks_like_pointer(element) {
            return None;
        }
        // An element: next, previous, the key, the value.
        let name = string_name(memory, read_ptr(memory, element + 16).ok()?)?;
        let index = read_u32(memory, element + 24).ok()? as usize;
        if index >= size || !seen.insert(index) {
            return None;
        }
        out.push((name, index));
        element = read_ptr(memory, element).ok()?;
    }
    (out.len() == size).then_some(out)
}

/// A `StringName`'s text. Its data holds a reference count, then (Godot
/// 4.5 on) the name as a `String`, or (before) a C string and then the
/// `String`.
fn string_name(memory: &impl MemorySource, data: usize) -> Option<String> {
    if !unreal::looks_like_pointer(data) {
        return None;
    }
    let first = read_ptr(memory, data + 8).ok()?;
    if first != 0 {
        if let Some(text) = wide_text(memory, first).filter(|t| is_identifier(t)) {
            return Some(text);
        }
        if let Some(text) = c_text(memory, first).filter(|t| is_identifier(t)) {
            return Some(text);
        }
    }
    let second = read_ptr(memory, data + 16).ok()?;
    wide_text(memory, second).filter(|t| is_identifier(t))
}

/// A script's file: the first text in it that is a `res://` path to a
/// `.gd` file.
fn script_path(memory: &impl MemorySource, script: usize) -> Option<String> {
    let mut bytes = vec![0u8; 0x800];
    memory.read_into(script, &mut bytes).ok()?;
    bytes.chunks_exact(8).find_map(|slot| {
        let p = u64::from_le_bytes(slot.try_into().ok()?) as usize;
        if !unreal::looks_like_pointer(p) {
            return None;
        }
        wide_text(memory, p).filter(|t| t.starts_with("res://") && t.ends_with(".gd"))
    })
}

/// UTF-32 text (a Godot 4 `String`), ASCII only.
fn wide_text(memory: &impl MemorySource, address: usize) -> Option<String> {
    if !unreal::looks_like_pointer(address) {
        return None;
    }
    let mut b = [0u8; 4 * 160];
    memory.read_into(address, &mut b[..64]).ok()?;
    let _ = memory.read_into(address + 64, &mut b[64..]);
    let mut out = String::new();
    for unit in b.chunks_exact(4) {
        let c = u32::from_le_bytes([unit[0], unit[1], unit[2], unit[3]]);
        if c == 0 {
            return (!out.is_empty()).then_some(out);
        }
        if !(0x20..0x7F).contains(&c) {
            return None;
        }
        out.push(c as u8 as char);
    }
    None
}

fn c_text(memory: &impl MemorySource, address: usize) -> Option<String> {
    let mut b = [0u8; 128];
    memory.read_into(address, &mut b[..32]).ok()?;
    let _ = memory.read_into(address + 32, &mut b[32..]);
    let end = b.iter().position(|&c| c == 0)?;
    String::from_utf8(b[..end].to_vec()).ok()
}

fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Where the script, the variables and the name map are, by what reads
/// cleanly on most of `sample`.
fn measure(memory: &impl MemorySource, sample: &[usize], script_vtable: usize) -> Option<Layout> {
    // The script: a pointer to an object with the script's vtable.
    let script_of = |object: usize, at: usize| {
        read_ptr(memory, object + at)
            .ok()
            .filter(|&s| read_ptr(memory, s).is_ok_and(|v| v == script_vtable))
    };
    let script_at = (8..=0x40)
        .step_by(8)
        .max_by_key(|&at| {
            sample
                .iter()
                .filter(|&&o| script_of(o, at).is_some())
                .count()
        })
        .filter(|&at| sample.iter().any(|&o| script_of(o, at).is_some()))?;

    // The name map: in each script, the first place a map of names to
    // 0, 1, 2… reads; the place most scripts agree on.
    let scripts: HashSet<usize> = sample
        .iter()
        .filter_map(|&o| script_of(o, script_at))
        .collect();
    let mut votes: HashMap<usize, usize> = HashMap::new();
    let mut sizes: HashMap<usize, HashMap<usize, usize>> = HashMap::new();
    for &script in scripts.iter().take(32) {
        for at in (8..0x800).step_by(8) {
            if let Some(names) = name_map(memory, script + at) {
                *votes.entry(at).or_default() += 1;
                sizes.entry(script).or_default().insert(at, names.len());
                break;
            }
        }
    }
    let names_at = votes
        .iter()
        .max_by_key(|(at, n)| (**n, std::cmp::Reverse(**at)))
        .map(|(at, _)| *at)?;

    // The variables: as many as the script has names.
    let mut forms = Vec::new();
    for at in (8..=0x60).step_by(8) {
        forms.push(Members::Local(at));
        forms.push(Members::Shared(at));
    }
    let members_at = forms.into_iter().max_by_key(|&form| {
        sample
            .iter()
            .filter(|&&o| {
                let Some(script) = script_of(o, script_at) else {
                    return false;
                };
                let Some(&size) = sizes.get(&script).and_then(|s| s.get(&names_at)) else {
                    return false;
                };
                members(memory, o, form).is_some_and(|(_, n)| n == size)
            })
            .count()
    })?;
    Some(Layout {
        script_at,
        members: members_at,
        names_at,
    })
}

fn read_ptr(memory: &impl MemorySource, address: usize) -> Result<usize> {
    let mut b = [0u8; 8];
    memory.read_into(address, &mut b)?;
    Ok(u64::from_le_bytes(b) as usize)
}

fn read_u32(memory: &impl MemorySource, address: usize) -> Result<u32> {
    let mut b = [0u8; 4];
    memory.read_into(address, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::memory::{Region, RegionKind};
    use crate::modfile::ModValue;

    struct Game {
        regions: Vec<(Region, Vec<u8>)>,
    }

    impl MemorySource for Game {
        fn regions(&self) -> Result<Vec<Region>> {
            Ok(self.regions.iter().map(|(r, _)| *r).collect())
        }
        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            for (r, bytes) in &self.regions {
                if addr >= r.base && addr + buf.len() <= r.base + r.size {
                    let at = addr - r.base;
                    buf.copy_from_slice(&bytes[at..at + buf.len()]);
                    return Ok(());
                }
            }
            Err(Error::PartialCopy {
                addr,
                len: buf.len(),
                done: 0,
            })
        }
    }

    const EXE: usize = 0x1_4000_0000;
    const HEAP: usize = 0x2_0000_0000;

    /// Bump allocation in one region.
    struct Space {
        base: usize,
        bytes: Vec<u8>,
        cursor: usize,
    }

    impl Space {
        fn put(&mut self, data: &[u8]) -> usize {
            let at = self.cursor;
            self.bytes[at..at + data.len()].copy_from_slice(data);
            self.cursor = (at + data.len() + 15) & !15;
            self.base + at
        }
        fn set(&mut self, address: usize, data: &[u8]) {
            let at = address - self.base;
            self.bytes[at..at + data.len()].copy_from_slice(data);
        }
        fn wide(&mut self, text: &str) -> usize {
            let mut b: Vec<u8> = text
                .chars()
                .flat_map(|c| (c as u32).to_le_bytes())
                .collect();
            b.extend_from_slice(&[0; 4]);
            // A `String`'s data: reference count and size before it.
            let mut with_header = vec![0u8; 16];
            with_header.extend_from_slice(&b);
            self.put(&with_header) + 16
        }
        /// A `StringName`: new style (the `String` at 8) or old (no C
        /// string at 8, the `String` at 16).
        fn name(&mut self, text: &str, old: bool) -> usize {
            let s = self.wide(text) as u64;
            let mut data = vec![0u8; 0x30];
            data[if old { 16 } else { 8 }..][..8].copy_from_slice(&s.to_le_bytes());
            self.put(&data)
        }
    }

    /// An Itanium vtable for `class`, with its type info and name.
    fn vtable(exe: &mut Space, class: &str) -> usize {
        let name = exe.put(format!("{}{class}\0", class.len()).as_bytes());
        let mut info = vec![0u8; 24];
        info[0..8].copy_from_slice(&((EXE + 0x10) as u64).to_le_bytes());
        info[8..16].copy_from_slice(&(name as u64).to_le_bytes());
        let info = exe.put(&info);
        let mut table = vec![0u8; 32];
        table[8..16].copy_from_slice(&(info as u64).to_le_bytes());
        table[16..24].copy_from_slice(&0x1_4000_1000u64.to_le_bytes());
        exe.put(&table) + 16
    }

    /// A script: its vtable, its path at 0x60 and its name map at 0x1A8.
    fn script(heap: &mut Space, vt: usize, path: &str, names: &[&str]) -> usize {
        let mut elements = Vec::new();
        for (i, name) in names.iter().enumerate() {
            let key = heap.name(name, i % 2 == 1);
            let mut e = vec![0u8; 0x40];
            e[16..24].copy_from_slice(&(key as u64).to_le_bytes());
            e[24..28].copy_from_slice(&(i as u32).to_le_bytes());
            elements.push(heap.put(&e));
        }
        for pair in elements.windows(2) {
            heap.set(pair[0], &(pair[1] as u64).to_le_bytes());
            heap.set(pair[1] + 8, &(pair[0] as u64).to_le_bytes());
        }
        let path = heap.wide(path);
        let mut object = vec![0u8; 0x400];
        object[0..8].copy_from_slice(&(vt as u64).to_le_bytes());
        object[0x60..0x68].copy_from_slice(&(path as u64).to_le_bytes());
        object[0x1A8 + 16..0x1A8 + 24].copy_from_slice(&(elements[0] as u64).to_le_bytes());
        object[0x1A8 + 24..0x1A8 + 32]
            .copy_from_slice(&(*elements.last().unwrap() as u64).to_le_bytes());
        object[0x1A8 + 36..0x1A8 + 40].copy_from_slice(&(names.len() as u32).to_le_bytes());
        heap.put(&object)
    }

    /// An instance: vtable, owner id, owner, script at 24, variables
    /// (count, capacity, array) at 32.
    fn instance(heap: &mut Space, vt: usize, script: usize, values: &[(u32, [u8; 8])]) -> usize {
        let mut array = Vec::new();
        for (ty, value) in values {
            let mut v = vec![0u8; VARIANT];
            v[0..4].copy_from_slice(&ty.to_le_bytes());
            v[8..16].copy_from_slice(value);
            array.extend_from_slice(&v);
        }
        let array = heap.put(&array);
        let mut object = vec![0u8; 0x60];
        object[0..8].copy_from_slice(&(vt as u64).to_le_bytes());
        object[24..32].copy_from_slice(&(script as u64).to_le_bytes());
        object[32..36].copy_from_slice(&(values.len() as u32).to_le_bytes());
        object[36..40].copy_from_slice(&(values.len() as u32).to_le_bytes());
        object[40..48].copy_from_slice(&(array as u64).to_le_bytes());
        heap.put(&object)
    }

    /// Godot's `Engine` object, as 4.5 lays it out or, with `new_clock`,
    /// 4.6 (the game's and the user's scale after the speed). Garbage in
    /// the padding must not matter.
    fn engine(heap: &mut Space, vt: usize, new_clock: bool, speed: f64) -> usize {
        let mut o = vec![0u8; 0x100];
        let mut put = |at: usize, bytes: &[u8]| o[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, &(vt as u64).to_le_bytes());
        put(8, &1234u64.to_le_bytes());
        put(16, &[0, 0, 0, 0, 0xCD, 0xCD, 0xCD, 0xCD]);
        put(24, &98_765_432u64.to_le_bytes());
        put(32, &0.016f64.to_le_bytes());
        put(40, &60i32.to_le_bytes());
        put(
            44,
            &(if new_clock { 60u32 } else { 0x3FF0_0000 }).to_le_bytes(),
        );
        put(48, &0.5f64.to_le_bytes());
        put(56, &59.0f64.to_le_bytes());
        put(64, &0i32.to_le_bytes());
        put(68, &15i32.to_le_bytes());
        put(72, &speed.to_le_bytes());
        if new_clock {
            put(80, &speed.to_le_bytes());
            put(88, &1.0f64.to_le_bytes());
            put(96, &700u64.to_le_bytes());
            put(104, &8i32.to_le_bytes());
            put(108, &8i32.to_le_bytes());
        } else {
            put(80, &700u64.to_le_bytes());
            put(88, &8i32.to_le_bytes());
            put(92, &0x3FF0_0000u32.to_le_bytes());
            put(96, &0.25f64.to_le_bytes());
        }
        heap.put(&o)
    }

    fn fake_game() -> (Game, ModuleInfo, usize) {
        let (game, module, player, _) = fake_game_with(false);
        (game, module, player)
    }

    /// Also returns the engine object.
    fn fake_game_with(new_clock: bool) -> (Game, ModuleInfo, usize, usize) {
        let mut exe = Space {
            base: EXE,
            bytes: vec![0u8; 0x4000],
            cursor: 0x100,
        };
        // A longer name that ends the same must not count.
        vtable(&mut exe, "MyGDScriptInstance");
        let instance_vt = vtable(&mut exe, "GDScriptInstance");
        let script_vt = vtable(&mut exe, "GDScript");
        let engine_vt = vtable(&mut exe, "Engine");
        let mut heap = Space {
            base: HEAP,
            bytes: vec![0u8; 0x10000],
            cursor: 0x100,
        };
        let engine_at = engine(&mut heap, engine_vt, new_clock, 1.0);
        let player = script(
            &mut heap,
            script_vt,
            "res://actors/player.gd",
            &["health", "max_health", "coins", "god_mode", "_last_hit"],
        );
        let enemy = script(&mut heap, script_vt, "res://actors/enemy.gd", &["health"]);
        let f = |v: f64| v.to_le_bytes();
        let i = |v: i64| v.to_le_bytes();
        let player_at = instance(
            &mut heap,
            instance_vt,
            player,
            &[
                (VARIANT_FLOAT, f(80.0)),
                (VARIANT_FLOAT, f(100.0)),
                (VARIANT_INT, i(250)),
                (VARIANT_BOOL, [0; 8]),
                (0, [0; 8]),
            ],
        );
        for _ in 0..3 {
            instance(&mut heap, instance_vt, enemy, &[(VARIANT_FLOAT, f(30.0))]);
        }
        let region = |base, size, kind| Region {
            base,
            size,
            writable: true,
            executable: false,
            kind,
        };
        let game = Game {
            regions: vec![
                (region(EXE, exe.bytes.len(), RegionKind::Image), exe.bytes),
                (
                    region(HEAP, heap.bytes.len(), RegionKind::Private),
                    heap.bytes,
                ),
            ],
        };
        let module = ModuleInfo {
            name: "game.exe".into(),
            path: PathBuf::from("game.exe"),
            base: EXE,
            size: 0x4000,
        };
        (game, module, player_at, engine_at)
    }

    #[test]
    fn measures_the_layout() {
        let (game, module, _) = fake_game();
        let godot = GodotGame::locate(&game, &module).unwrap();
        assert_eq!(
            godot.layout,
            Layout {
                script_at: 24,
                members: Members::Local(32),
                names_at: 0x1A8,
            }
        );
    }

    #[test]
    fn finds_variables_by_name_and_their_places() {
        let (game, module, player_at) = fake_game();
        let godot = GodotGame::locate(&game, &module).unwrap();
        let found = godot.discover(&game).unwrap();
        let get = |path: &str| {
            found
                .iter()
                .find(|c| c.class == "res://actors/player.gd" && c.path == path)
                .unwrap_or_else(|| panic!("{path} in {found:#?}"))
        };
        assert_eq!(get("health").kind, "health");
        assert_eq!(get("health").value, Some(ModValue::Float(80.0)));
        assert_eq!(get("coins").kind, "money");
        assert_eq!(get("coins").value, Some(ModValue::Int(250)));
        assert!(found.iter().any(|c| c.path == "god_mode"));
        let places = godot
            .places(&game, "res://actors/player.gd", "coins")
            .unwrap();
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].object, player_at);
        assert_eq!(places[0].kind, Kind::I64);
        assert_eq!(
            godot
                .places(&game, "res://actors/enemy.gd", "health")
                .unwrap()
                .len(),
            3
        );
        assert!(
            godot
                .places(&game, "res://actors/player.gd", "_last_hit")
                .is_err()
        );
    }

    #[test]
    fn finds_the_games_speed_in_the_engine() {
        // Godot 4.0-4.5: the speed alone.
        let (game, module, _, engine) = fake_game_with(false);
        let godot = GodotGame::locate(&game, &module).unwrap();
        let places = godot.places(&game, ENGINE_CLASS, TIME_SCALE).unwrap();
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].object, engine);
        assert_eq!(places[0].address, engine + 72);
        assert_eq!(places[0].kind, Kind::F64);
        assert_eq!(
            unreal::read_value(&game, &places[0]).unwrap(),
            ModValue::Float(1.0)
        );
        assert!(godot.places(&game, ENGINE_CLASS, "max_fps").is_err());

        // 4.6 and later: the scale scripts set is written too.
        let (game, module, _, engine) = fake_game_with(true);
        let godot = GodotGame::locate(&game, &module).unwrap();
        let places = godot.places(&game, ENGINE_CLASS, TIME_SCALE).unwrap();
        let addresses: Vec<usize> = places.iter().map(|p| p.address).collect();
        assert_eq!(addresses, [engine + 72, engine + 80]);
    }

    #[test]
    fn the_speed_is_measured_also_when_slowed_or_moved() {
        let mut heap = Space {
            base: HEAP,
            bytes: vec![0u8; 0x1000],
            cursor: 0x100,
        };
        let slow = engine(&mut heap, 0x1_4000_0100, true, 0.3);
        // A later version with one more field in front.
        let mut moved = vec![0u8; 8];
        moved.extend_from_slice(&heap.bytes[slow - HEAP..slow - HEAP + 0xF8]);
        let moved = heap.put(&moved);
        let game = Game {
            regions: vec![(
                Region {
                    base: HEAP,
                    size: heap.bytes.len(),
                    writable: true,
                    executable: false,
                    kind: RegionKind::Private,
                },
                heap.bytes,
            )],
        };
        assert_eq!(
            clock(&game, slow),
            Some(Clock {
                at: 72,
                game_scale: true
            })
        );
        assert_eq!(clock(&game, moved).map(|c| c.at), Some(80));
        // Not an engine.
        assert_eq!(clock(&game, HEAP + 0x800), None);
    }
}

//! Source engine games (Half-Life 2 and others), read from outside.
//!
//! The game's `server.dll` describes the fields of its entity classes for
//! saving games: a "data map" per class, with each field's name
//! (`m_iHealth`), type and offset, and the class it extends. Objects are
//! found by their class's vtable ([`crate::rtti`]), so values are found by
//! name without playing along, as in Unity and Unreal games.
//!
//! 64-bit layouts (Source 2013 and later): `datamap_t` holds the field
//! array, the field count, the class name and the base class's map; each
//! `typedescription_t` holds the type, the name, the offset, the element
//! count and, for an embedded struct, its map. The size of a field entry
//! differs between versions and is measured.
//!
//! Console variables (`host_timescale`, the game's speed) live outside the
//! entities: a mod file names them with the class [`CONVAR`] and the
//! variable's name as the path. Each is a `ConVar` object in the module that
//! defines it, found by the pointer to its name; its number is found by
//! comparing with its text value, so the layout is measured too.

use std::collections::{HashMap, HashSet};

use crate::memory::MemorySource;
use crate::process::ModuleInfo;
use crate::rtti::{self, ModuleImage};
use crate::unreal::{self, Candidate, Kind, Place};
use crate::value_names;
use crate::{Error, Result};

/// The module with the game's entities and their data maps.
pub const SERVER: &str = "server.dll";
/// The module with the engine's console variables (`host_timescale`).
pub const ENGINE: &str = "engine.dll";
/// Modules that define console variables, looked through in this order.
pub const CONVAR_MODULES: [&str; 3] = [ENGINE, SERVER, "client.dll"];
/// The class a mod file names for a console variable; the path is the
/// variable's name, like `host_timescale`.
pub const CONVAR: &str = "ConVar";
/// Where `ConCommandBase` may keep the name: after the vtable, the next
/// command and the registered flag (64-bit Source 2013), or one field less.
const CONVAR_NAME_AT: [usize; 2] = [0x18, 0x10];

const FIELD_FLOAT: u32 = 1;
const FIELD_INTEGER: u32 = 5;
const FIELD_BOOLEAN: u32 = 6;
const FIELD_EMBEDDED: u32 = 10;
const FIELD_TYPES: u32 = 40;
/// Where the parts of a field entry are.
const NAME_AT: usize = 8;
const OFFSET_AT: usize = 16;
const COUNT_AT: usize = 24;
const EMBEDDED_AT: usize = 56;
/// Field entry sizes seen across versions.
const STRIDES: [usize; 7] = [0x58, 0x60, 0x68, 0x70, 0x78, 0x80, 0x50];
/// Classes with more live objects than this are scenery, not the player.
const MAX_INSTANCES: usize = 64;
const KEEP: usize = 16;
const MAX_PLACES: usize = 256;
const MAX_DEPTH: usize = 2;

/// One field of a data map.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub kind: u32,
    pub offset: usize,
    pub count: u16,
    /// The class of an embedded struct's map.
    pub embedded: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DataMap {
    pub class: String,
    pub base: Option<String>,
    pub fields: Vec<Field>,
}

/// What Zazam knows about a running Source game.
pub struct SourceGame {
    maps: HashMap<String, DataMap>,
    vtables: HashMap<String, usize>,
    /// Modules to look for console variables in.
    convar_modules: Vec<ModuleInfo>,
}

impl SourceGame {
    /// Reads the data maps and vtables of the game's `server.dll`.
    pub fn locate(memory: &impl MemorySource, server: &ModuleInfo) -> Result<Self> {
        let image = ModuleImage::read(memory, server)?;
        let maps = data_maps(&image);
        if maps.is_empty() {
            return Err(Error::UnrealNotFound {
                what: "Source data maps",
            });
        }
        Ok(SourceGame {
            maps,
            vtables: rtti::vtables(&image),
            convar_modules: Vec::new(),
        })
    }

    /// The modules console variables are looked for in (see
    /// [`CONVAR_MODULES`]).
    pub fn with_convar_modules(mut self, modules: Vec<ModuleInfo>) -> Self {
        self.convar_modules = modules;
        self
    }

    pub fn map(&self, class: &str) -> Option<&DataMap> {
        self.maps.get(class)
    }

    /// `class` and the classes it extends, nearest first.
    fn chain(&self, class: &str) -> Vec<&DataMap> {
        let mut out = Vec::new();
        let mut next = Some(class.to_string());
        while let Some(name) = next {
            let Some(map) = self.maps.get(&name) else {
                break;
            };
            if out.len() > 32 || out.iter().any(|m: &&DataMap| m.class == map.class) {
                break;
            }
            out.push(map);
            next = map.base.clone();
        }
        out
    }

    /// The classes that are `class` or extend it, and have a vtable.
    fn family(&self, class: &str) -> HashMap<usize, String> {
        self.maps
            .keys()
            .filter(|c| self.chain(c).iter().any(|m| m.class == class))
            .filter_map(|c| Some((*self.vtables.get(c)?, c.clone())))
            .collect()
    }

    /// Values with player-like names in classes that have live objects.
    pub fn discover(&self, memory: &impl MemorySource) -> Result<Vec<Candidate>> {
        let wanted: HashSet<usize> = self
            .maps
            .keys()
            .filter_map(|c| self.vtables.get(c).copied())
            .collect();
        let live = rtti::instances(memory, &wanted, KEEP)?;
        let by_vtable: HashMap<usize, &str> = self
            .vtables
            .iter()
            .filter(|(c, _)| self.maps.contains_key(*c))
            .map(|(c, v)| (*v, c.as_str()))
            .collect();
        let mut found: HashMap<(String, String), Candidate> = HashMap::new();
        for (vtable, (count, objects)) in &live {
            let Some(class) = by_vtable.get(vtable) else {
                continue;
            };
            if *count > MAX_INSTANCES || objects.is_empty() {
                continue;
            }
            let chain = self.chain(class);
            for (depth, map) in chain.iter().enumerate() {
                // Offered on the highest class up to the declaring one whose
                // name sounds like the player or a weapon, so one cheat covers
                // every kind of weapon; otherwise on the object's own class.
                let offer = chain[..=depth]
                    .iter()
                    .rev()
                    .find(|m| value_names::context_score(&[short(&m.class)]) > 0)
                    .map_or(*class, |m| m.class.as_str());
                let context = vec![short(class).to_string(), short(&map.class).to_string()];
                self.walk(
                    memory, map, objects[0], 0, "", &context, offer, *count, &mut found, 0,
                );
            }
        }
        let mut out: Vec<Candidate> = found.into_values().collect();
        out.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(a.class.cmp(&b.class))
                .then(a.path.cmp(&b.path))
        });
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        memory: &impl MemorySource,
        map: &DataMap,
        object: usize,
        rel: usize,
        prefix: &str,
        context: &[String],
        offer: &str,
        count: usize,
        found: &mut HashMap<(String, String), Candidate>,
        depth: usize,
    ) {
        for field in &map.fields {
            if field.kind == FIELD_EMBEDDED {
                if depth < MAX_DEPTH
                    && let Some(inner) = field.embedded.as_deref().and_then(|c| self.maps.get(c))
                {
                    let mut deeper = context.to_vec();
                    deeper.push(field.name.clone());
                    self.walk(
                        memory,
                        inner,
                        object,
                        rel + field.offset,
                        &format!("{prefix}{}.", field.name),
                        &deeper,
                        offer,
                        count,
                        found,
                        depth + 1,
                    );
                }
                continue;
            }
            let Some(kind) = kind_of(field) else {
                continue;
            };
            let names: Vec<&str> = context.iter().map(String::as_str).collect();
            let Some(name_match) =
                value_names::classify(&field.name, &names, matches!(kind, Kind::Bool { .. }))
            else {
                continue;
            };
            let place = Place {
                object,
                object_class: 0,
                address: object + rel + field.offset,
                kind,
            };
            let candidate = Candidate {
                class: offer.to_string(),
                path: format!("{prefix}{}", field.name),
                kind: name_match.kind,
                score: name_match.score,
                max: name_match.max,
                value_kind: kind,
                value: unreal::read_value(memory, &place).ok(),
                count,
                label: None,
            };
            let key = (candidate.class.clone(), candidate.path.clone());
            if found
                .get(&key)
                .is_none_or(|old| old.score < candidate.score)
            {
                found.insert(key, candidate);
            }
        }
    }

    /// Where `path` is in every live object of `class` (or a class that
    /// extends it). `object_class` holds the object's vtable, so a write can
    /// check that the object is still there.
    pub fn places(
        &self,
        memory: &impl MemorySource,
        class: &str,
        path: &str,
    ) -> Result<Vec<Place>> {
        if class == CONVAR {
            return self.convar_places(memory, path);
        }
        if !self.maps.contains_key(class) {
            return Err(Error::UnrealPath {
                reason: format!(
                    "The game has no class called {class}. The cheat may need an update for this version of the game."
                ),
            });
        }
        let family = self.family(class);
        let vtables: HashSet<usize> = family.keys().copied().collect();
        let live = rtti::instances(memory, &vtables, MAX_PLACES)?;
        let mut places = Vec::new();
        for (vtable, (_, objects)) in live {
            let Some(own) = family.get(&vtable) else {
                continue;
            };
            let (offset, kind) = self.resolve(own, path)?;
            places.extend(objects.into_iter().map(|object| Place {
                object,
                object_class: vtable,
                address: object + offset,
                kind,
            }));
        }
        if places.is_empty() {
            return Err(Error::UnrealPath {
                reason: "Nothing in the game has this value right now. Try again in a level."
                    .into(),
            });
        }
        Ok(places)
    }

    /// Where a console variable's number is: its float and the whole number
    /// after it, which the engine keeps as the same value.
    fn convar_places(&self, memory: &impl MemorySource, name: &str) -> Result<Vec<Place>> {
        for module in &self.convar_modules {
            let Ok(image) = ModuleImage::read(memory, module) else {
                continue;
            };
            if let Some(found) = find_convar(memory, &image, name) {
                return Ok(vec![
                    Place {
                        object: found.object,
                        object_class: found.vtable,
                        address: found.value_at,
                        kind: Kind::F32,
                    },
                    Place {
                        object: found.object,
                        object_class: found.vtable,
                        address: found.value_at + 4,
                        kind: Kind::I32,
                    },
                ]);
            }
        }
        Err(Error::UnrealPath {
            reason: format!("The game has no console variable called {name}."),
        })
    }

    /// The offset and type of `path` in an object of `class`.
    pub fn resolve(&self, class: &str, path: &str) -> Result<(usize, Kind)> {
        let mut offset = 0;
        let mut current = class.to_string();
        let parts: Vec<&str> = path.split('.').collect();
        for (i, part) in parts.iter().enumerate() {
            let field = self
                .chain(&current)
                .into_iter()
                .flat_map(|m| m.fields.iter())
                .find(|f| f.name == *part)
                .ok_or_else(|| Error::UnrealPath {
                    reason: format!("{current} has no field called {part}."),
                })?;
            offset += field.offset;
            if i + 1 == parts.len() {
                let kind = kind_of(field).ok_or_else(|| Error::UnrealPath {
                    reason: format!("{current}.{part} is not a number or a bool."),
                })?;
                return Ok((offset, kind));
            }
            current = field.embedded.clone().ok_or_else(|| Error::UnrealPath {
                reason: format!("{current}.{part} has nothing inside it."),
            })?;
        }
        Err(Error::UnrealPath {
            reason: "The path is empty.".into(),
        })
    }
}

/// A console variable found in a module: the object that holds its value
/// (the variable itself, or the one it is linked to), and where its float
/// is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FoundConVar {
    object: usize,
    vtable: usize,
    value_at: usize,
}

/// The `ConVar` called `name` in a module: a pointer to its name text,
/// with a vtable in front and the object's own address (the parent it
/// reads its value from) after it.
fn find_convar(memory: &impl MemorySource, image: &ModuleImage, name: &str) -> Option<FoundConVar> {
    let needle = format!("{name}\0");
    let mut texts = Vec::new();
    for (base, bytes) in &image.parts {
        let mut at = 0;
        while let Some(found) = bytes[at..]
            .windows(needle.len())
            .position(|w| w == needle.as_bytes())
        {
            let start = at + found;
            // The whole name, not the end of a longer one.
            if start == 0 || bytes[start - 1] == 0 {
                texts.push((base + start) as u64);
            }
            at = start + 1;
        }
    }
    if texts.is_empty() {
        return None;
    }
    for (base, bytes) in &image.parts {
        let skip = (8 - base % 8) % 8;
        let mut at = skip;
        while at + 8 <= bytes.len() {
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes[at..at + 8]);
            if texts.contains(&u64::from_le_bytes(b)) {
                for name_at in CONVAR_NAME_AT {
                    if let Some(found) = (base + at)
                        .checked_sub(name_at)
                        .and_then(|object| convar_at(memory, image, object))
                    {
                        return Some(found);
                    }
                }
            }
            at += 8;
        }
    }
    None
}

/// Checks that `object` is a `ConVar` and measures where its number is:
/// after the parent pointer come the default text, the current text and
/// its length, then the float and the whole number the text stands for.
fn convar_at(
    memory: &impl MemorySource,
    image: &ModuleImage,
    object: usize,
) -> Option<FoundConVar> {
    let vtable = image.u64(object)? as usize;
    if !image.contains(vtable) {
        return None;
    }
    let read_u64 = |at: usize| {
        let mut b = [0u8; 8];
        memory.read_into(at, &mut b).ok()?;
        Some(u64::from_le_bytes(b) as usize)
    };
    // The parent: the object itself, or the variable it is linked to, whose
    // own parent is itself.
    let (parent_at, holder) = (0x20..=0x60).step_by(8).find_map(|at| {
        let parent = read_u64(object + at)?;
        (parent == object || (parent != 0 && read_u64(parent + at)? == parent))
            .then_some((at, parent))
    })?;
    let text = |at: usize| -> Option<String> {
        let pointer = read_u64(holder + at)?;
        let mut b = [0u8; 32];
        memory.read_into(pointer, &mut b).ok()?;
        let end = b.iter().position(|&c| c == 0)?;
        Some(String::from_utf8_lossy(&b[..end]).trim().to_string())
    };
    let number = text(parent_at + 16)
        .and_then(|t| t.parse::<f64>().ok())
        .or_else(|| text(parent_at + 8).and_then(|t| t.parse::<f64>().ok()))?;
    let holder_vtable = read_u64(holder)?;
    (parent_at + 16..=parent_at + 0x38)
        .step_by(4)
        .find_map(|at| {
            let mut b = [0u8; 8];
            memory.read_into(holder + at, &mut b).ok()?;
            let float = f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let int = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            let same = (float - number).abs() <= 1e-4 * number.abs().max(1.0);
            (same && i64::from(int) == float.trunc() as i64).then_some(FoundConVar {
                object: holder,
                vtable: holder_vtable,
                value_at: holder + at,
            })
        })
}

/// Is the object a place is in still there (does it still start with its vtable)?
pub fn still_there(memory: &impl MemorySource, place: &Place) -> bool {
    let mut b = [0u8; 8];
    memory.read_into(place.object, &mut b).is_ok()
        && u64::from_le_bytes(b) as usize == place.object_class
}

fn kind_of(field: &Field) -> Option<Kind> {
    if field.count != 1 {
        return None;
    }
    match field.kind {
        FIELD_FLOAT => Some(Kind::F32),
        FIELD_INTEGER => Some(Kind::I32),
        FIELD_BOOLEAN => Some(Kind::Bool { mask: 1 }),
        _ => None,
    }
}

/// `BasePlayer` reads better than `CBasePlayer` for the name rules.
fn short(class: &str) -> &str {
    match class.strip_prefix('C') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_uppercase()) => rest,
        _ => class,
    }
}

/// Every data map in the module, by class name.
fn data_maps(image: &ModuleImage) -> HashMap<String, DataMap> {
    // Candidates: field array, count, class name, base map.
    let mut candidates = Vec::new();
    let mut votes: HashMap<usize, usize> = HashMap::new();
    for (base, bytes) in &image.parts {
        let mut at = 0;
        while at + 32 <= bytes.len() {
            let here = base + at;
            at += 8;
            let (Some(desc), Some(num), Some(name), Some(parent)) = (
                image.u64(here).map(|v| v as usize),
                image.u32(here + 8),
                image.u64(here + 16).map(|v| v as usize),
                image.u64(here + 24).map(|v| v as usize),
            ) else {
                continue;
            };
            if !(1..=4096).contains(&num)
                || !image.contains(desc)
                || (parent != 0 && !image.contains(parent))
            {
                continue;
            }
            let Some(class) = image.identifier(name) else {
                continue;
            };
            let Some(stride) = STRIDES
                .iter()
                .copied()
                .find(|&s| fields_fit(image, desc, num as usize, s))
            else {
                continue;
            };
            if num >= 2 {
                *votes.entry(stride).or_default() += 1;
            }
            candidates.push((here, desc, num as usize, class.to_string(), parent, stride));
        }
    }
    let common = votes.into_iter().max_by_key(|&(_, n)| n).map(|(s, _)| s);
    let names: HashMap<usize, String> = candidates.iter().map(|c| (c.0, c.3.clone())).collect();
    let mut maps = HashMap::new();
    for (_, desc, num, class, parent, stride) in candidates {
        let stride = if num < 2 {
            common.unwrap_or(stride)
        } else {
            stride
        };
        let fields = (0..num)
            .filter_map(|i| {
                let entry = desc + i * stride;
                let kind = image.u32(entry)?;
                let name = image.identifier(image.u64(entry + NAME_AT)? as usize)?;
                let offset = image.u32(entry + OFFSET_AT)? as usize;
                let count = image
                    .at(entry + COUNT_AT)
                    .and_then(|b| b.get(..2))
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))?;
                let embedded = (kind == FIELD_EMBEDDED)
                    .then(|| image.u64(entry + EMBEDDED_AT))
                    .flatten()
                    .and_then(|m| names.get(&(m as usize)).cloned());
                (kind != 0).then(|| Field {
                    name: name.to_string(),
                    kind,
                    offset,
                    count,
                    embedded,
                })
            })
            .collect();
        let base = (parent != 0).then(|| names.get(&parent).cloned()).flatten();
        // A class may have more than one map (one per module part); keep the first.
        maps.entry(class.clone()).or_insert(DataMap {
            class,
            base,
            fields,
        });
    }
    maps
}

/// Do the first entries at `desc` look like fields with this entry size?
fn fields_fit(image: &ModuleImage, desc: usize, num: usize, stride: usize) -> bool {
    (0..num.min(3)).all(|i| {
        let entry = desc + i * stride;
        image.u32(entry).is_some_and(|k| k <= FIELD_TYPES)
            && image
                .u64(entry + NAME_AT)
                .is_some_and(|n| image.identifier(n as usize).is_some())
    })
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

    const DLL: usize = 0x1_8000_0000;
    const HEAP: usize = 0x2_0000_0000;
    const STRIDE: usize = 0x68;

    fn region(base: usize, size: usize, kind: RegionKind) -> Region {
        Region {
            base,
            size,
            writable: true,
            executable: false,
            kind,
        }
    }

    /// A small server.dll: strings, data maps, RTTI and vtables.
    struct Dll {
        bytes: Vec<u8>,
        cursor: usize,
    }

    impl Dll {
        fn put(&mut self, data: &[u8]) -> usize {
            let at = self.cursor;
            self.bytes[at..at + data.len()].copy_from_slice(data);
            self.cursor = (at + data.len() + 15) & !15;
            DLL + at
        }
        fn text(&mut self, text: &str) -> usize {
            self.put(format!("{text}\0").as_bytes())
        }
        /// A data map; returns its address.
        fn map(&mut self, class: &str, base: usize, fields: &[(u32, &str, u32, usize)]) -> usize {
            let class_name = self.text(class);
            let mut desc = vec![0u8; fields.len() * STRIDE];
            let names: Vec<usize> = fields.iter().map(|f| self.text(f.1)).collect();
            for (i, (kind, _, offset, embedded)) in fields.iter().enumerate() {
                let e = i * STRIDE;
                desc[e..e + 4].copy_from_slice(&kind.to_le_bytes());
                desc[e + NAME_AT..e + NAME_AT + 8]
                    .copy_from_slice(&(names[i] as u64).to_le_bytes());
                desc[e + OFFSET_AT..e + OFFSET_AT + 4].copy_from_slice(&offset.to_le_bytes());
                desc[e + COUNT_AT..e + COUNT_AT + 2].copy_from_slice(&1u16.to_le_bytes());
                desc[e + EMBEDDED_AT..e + EMBEDDED_AT + 8]
                    .copy_from_slice(&(*embedded as u64).to_le_bytes());
            }
            let desc_at = self.put(&desc);
            let mut map = vec![0u8; 32];
            map[0..8].copy_from_slice(&(desc_at as u64).to_le_bytes());
            map[8..12].copy_from_slice(&(fields.len() as u32).to_le_bytes());
            map[16..24].copy_from_slice(&(class_name as u64).to_le_bytes());
            map[24..32].copy_from_slice(&(base as u64).to_le_bytes());
            self.put(&map)
        }
        /// RTTI and a vtable for `class`; returns the vtable.
        fn vtable(&mut self, class: &str) -> usize {
            let mut descriptor = vec![0u8; 16];
            descriptor.extend_from_slice(format!(".?AV{class}@@\0").as_bytes());
            let descriptor = self.put(&descriptor);
            let locator = DLL + self.cursor;
            let mut col = vec![0u8; 24];
            col[0..4].copy_from_slice(&1u32.to_le_bytes());
            col[12..16].copy_from_slice(&((descriptor - DLL) as u32).to_le_bytes());
            col[20..24].copy_from_slice(&((locator - DLL) as u32).to_le_bytes());
            self.put(&col);
            let mut table = vec![0u8; 24];
            table[0..8].copy_from_slice(&(locator as u64).to_le_bytes());
            table[8..16].copy_from_slice(&0x1_8000_1000u64.to_le_bytes());
            self.put(&table) + 8
        }
    }

    fn fake_game() -> (Game, ModuleInfo, usize, usize) {
        let mut dll = Dll {
            bytes: vec![0u8; 0x8000],
            cursor: 0x10,
        };
        let entity = dll.map(
            "CBaseEntity",
            0,
            &[
                (FIELD_INTEGER, "m_iHealth", 0x100, 0),
                (FIELD_INTEGER, "m_iMaxHealth", 0x104, 0),
            ],
        );
        let local = dll.map(
            "CPlayerLocalData",
            0,
            &[
                (FIELD_FLOAT, "m_flStepSize", 0x10, 0),
                (FIELD_FLOAT, "m_flFallVelocity", 0x14, 0),
            ],
        );
        let player = dll.map(
            "CBasePlayer",
            entity,
            &[
                (FIELD_INTEGER, "m_ArmorValue", 0x200, 0),
                (FIELD_EMBEDDED, "m_Local", 0x300, local),
                (0, "InputSetHealth", 0, 0),
            ],
        );
        let hl2 = dll.map(
            "CHL2_Player",
            player,
            &[(FIELD_FLOAT, "m_flSuitPower", 0x400, 0)],
        );
        let _npc = dll.map(
            "CNPC_Combine",
            entity,
            &[(FIELD_INTEGER, "m_nKickDamage", 0x500, 0)],
        );
        let _ = hl2;
        let player_vt = dll.vtable("CHL2_Player");
        let npc_vt = dll.vtable("CNPC_Combine");

        let mut heap = vec![0u8; 0x4000];
        let player_at = HEAP + 0x1000;
        heap[0x1000..0x1008].copy_from_slice(&(player_vt as u64).to_le_bytes());
        heap[0x1100..0x1104].copy_from_slice(&87i32.to_le_bytes());
        heap[0x1200..0x1204].copy_from_slice(&25i32.to_le_bytes());
        heap[0x1400..0x1404].copy_from_slice(&75.5f32.to_le_bytes());
        heap[0x2000..0x2008].copy_from_slice(&(npc_vt as u64).to_le_bytes());
        heap[0x2100..0x2104].copy_from_slice(&40i32.to_le_bytes());

        let game = Game {
            regions: vec![
                (region(DLL, dll.bytes.len(), RegionKind::Image), dll.bytes),
                (region(HEAP, heap.len(), RegionKind::Private), heap),
            ],
        };
        let module = ModuleInfo {
            name: SERVER.into(),
            path: PathBuf::from(SERVER),
            base: DLL,
            size: 0x8000,
        };
        (game, module, player_at, player_vt)
    }

    /// A small engine.dll with the ConVar `host_timescale` (64-bit Source
    /// 2013 layout) and, before it, a longer name that ends the same way.
    fn fake_engine(scale: f32, text: &str) -> (Game, ModuleInfo, usize) {
        const ENGINE_AT: usize = 0x1_9000_0000;
        let mut bytes = vec![0u8; 0x2000];
        let put = |bytes: &mut Vec<u8>, at: usize, data: &[u8]| {
            bytes[at..at + data.len()].copy_from_slice(data)
        };
        put(&mut bytes, 0x100, b"xhost_timescale\0");
        put(&mut bytes, 0x120, b"host_timescale\0");
        put(&mut bytes, 0x140, b"Prescale the clock by this amount.\0");
        put(&mut bytes, 0x180, b"1.0\0");
        put(&mut bytes, 0x1A0, format!("{text}\0").as_bytes());
        let object = 0x800;
        let at = |o: usize| object + o;
        put(
            &mut bytes,
            at(0),
            &((ENGINE_AT + 0x400) as u64).to_le_bytes(),
        );
        put(
            &mut bytes,
            at(0x18),
            &((ENGINE_AT + 0x120) as u64).to_le_bytes(),
        );
        put(
            &mut bytes,
            at(0x20),
            &((ENGINE_AT + 0x140) as u64).to_le_bytes(),
        );
        put(&mut bytes, at(0x28), &0x2002_0000u32.to_le_bytes());
        put(
            &mut bytes,
            at(0x30),
            &((ENGINE_AT + 0x420) as u64).to_le_bytes(),
        );
        put(
            &mut bytes,
            at(0x38),
            &((ENGINE_AT + object) as u64).to_le_bytes(),
        );
        put(
            &mut bytes,
            at(0x40),
            &((ENGINE_AT + 0x180) as u64).to_le_bytes(),
        );
        put(
            &mut bytes,
            at(0x48),
            &((ENGINE_AT + 0x1A0) as u64).to_le_bytes(),
        );
        put(&mut bytes, at(0x50), &4i32.to_le_bytes());
        put(&mut bytes, at(0x54), &scale.to_le_bytes());
        put(&mut bytes, at(0x58), &(scale as i32).to_le_bytes());
        // Another pointer to the name that is not a ConVar.
        put(
            &mut bytes,
            0x600,
            &((ENGINE_AT + 0x120) as u64).to_le_bytes(),
        );
        let module = ModuleInfo {
            name: ENGINE.into(),
            path: PathBuf::from(ENGINE),
            base: ENGINE_AT,
            size: bytes.len(),
        };
        let game = Game {
            regions: vec![(region(ENGINE_AT, bytes.len(), RegionKind::Image), bytes)],
        };
        (game, module, ENGINE_AT + object)
    }

    #[test]
    fn finds_a_console_variable_by_its_name() {
        let (game, engine, object) = fake_engine(1.0, "1.0");
        let source = SourceGame {
            maps: HashMap::new(),
            vtables: HashMap::new(),
            convar_modules: vec![engine],
        };
        let places = source.places(&game, CONVAR, "host_timescale").unwrap();
        assert_eq!(places.len(), 2);
        assert_eq!(places[0].address, object + 0x54);
        assert_eq!(places[0].kind, Kind::F32);
        assert_eq!(places[1].address, object + 0x58);
        assert_eq!(places[1].kind, Kind::I32);
        assert!(still_there(&game, &places[0]));
        assert_eq!(
            unreal::read_value(&game, &places[0]).unwrap(),
            ModValue::Float(1.0)
        );
        assert!(source.places(&game, CONVAR, "host_framerate").is_err());

        // Changed in the console: the number follows the text.
        let (game, engine, object) = fake_engine(0.5, "0.5");
        let source = SourceGame {
            maps: HashMap::new(),
            vtables: HashMap::new(),
            convar_modules: vec![engine],
        };
        let places = source.places(&game, CONVAR, "host_timescale").unwrap();
        assert_eq!(places[0].address, object + 0x54);
    }

    #[test]
    fn every_class_of_a_name_is_found_in_any_namespace() {
        let mut dll = Dll {
            bytes: vec![0u8; 0x1000],
            cursor: 0x10,
        };
        let bound = dll.vtable("Engine@core_bind");
        let own = dll.vtable("Engine");
        let game = Game {
            regions: vec![(region(DLL, dll.bytes.len(), RegionKind::Image), dll.bytes)],
        };
        let module = ModuleInfo {
            name: "game.exe".into(),
            path: PathBuf::from("game.exe"),
            base: DLL,
            size: 0x1000,
        };
        let image = ModuleImage::read(&game, &module).unwrap();
        assert_eq!(rtti::vtables_named(&image, "Engine"), [bound, own]);
        assert_eq!(rtti::vtables(&image).get("Engine"), Some(&bound));
        assert!(rtti::vtables_named(&image, "Engin").is_empty());
    }

    #[test]
    fn reads_data_maps_and_vtables() {
        let (game, module, _, player_vt) = fake_game();
        let source = SourceGame::locate(&game, &module).unwrap();
        let player = source.map("CBasePlayer").unwrap();
        assert_eq!(player.base.as_deref(), Some("CBaseEntity"));
        assert_eq!(player.fields.len(), 2, "the input is left out");
        assert_eq!(
            player.fields[1].embedded.as_deref(),
            Some("CPlayerLocalData")
        );
        assert_eq!(source.vtables.get("CHL2_Player"), Some(&player_vt));
        assert_eq!(
            source.resolve("CHL2_Player", "m_iHealth").unwrap(),
            (0x100, Kind::I32)
        );
        assert_eq!(
            source
                .resolve("CHL2_Player", "m_Local.m_flFallVelocity")
                .unwrap(),
            (0x314, Kind::F32)
        );
        assert!(source.resolve("CHL2_Player", "m_Nothing").is_err());
    }

    #[test]
    fn finds_the_players_values_by_name() {
        let (game, module, player_at, _) = fake_game();
        let source = SourceGame::locate(&game, &module).unwrap();
        let found = source.discover(&game).unwrap();
        let get = |class: &str, path: &str| {
            found
                .iter()
                .find(|c| c.class == class && c.path == path)
                .unwrap_or_else(|| panic!("{class}.{path} in {found:#?}"))
        };
        let health = get("CBasePlayer", "m_iHealth");
        assert_eq!(health.kind, "health");
        assert_eq!(health.value, Some(ModValue::Int(87)));
        assert_eq!(get("CBasePlayer", "m_ArmorValue").kind, "armor");
        assert_eq!(
            get("CHL2_Player", "m_flSuitPower").value,
            Some(ModValue::Float(75.5))
        );
        assert!(
            !found.iter().any(|c| c.class.contains("NPC")),
            "enemies are left alone"
        );

        let places = source.places(&game, "CBasePlayer", "m_iHealth").unwrap();
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].address, player_at + 0x100);
        assert!(still_there(&game, &places[0]));
    }
}

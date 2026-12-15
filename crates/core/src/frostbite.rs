//! Frostbite games (Need for Speed Payback, Mirror's Edge Catalyst and other
//! EA games of that time), read from outside.
//!
//! Frostbite describes every class it knows for its editor and data files:
//! a list of type infos, each with the class's name, the class it extends
//! and its fields (name, offset and type). The list's head is a global the
//! engine's registration code writes (`mov rax,[head]; mov [rcx+8],rax;
//! mov [head],rcx; ret`), which is found by that code. Objects are found by
//! their class's vtable ([`crate::rtti`]).
//!
//! The parts of a type info differ between games, so where the field count,
//! the field array and a field's offset and type are kept is measured on
//! the game's own classes.

use std::collections::{HashMap, HashSet};

use crate::memory::MemorySource;
use crate::process::ModuleInfo;
use crate::rtti::{self, ModuleImage};
use crate::unreal::{self, Candidate, Kind, Place};
use crate::value_names;
use crate::{Error, Result};

/// `mov rax,[rip+x]; mov [rcx+8],rax; mov [rip+y],rcx; ret`, with the
/// addresses left open.
const REGISTER: [Option<u8>; 19] = [
    Some(0x48),
    Some(0x8B),
    Some(0x05),
    None,
    None,
    None,
    None,
    Some(0x48),
    Some(0x89),
    Some(0x41),
    Some(0x08),
    Some(0x48),
    Some(0x89),
    Some(0x0D),
    None,
    None,
    None,
    None,
    Some(0xC3),
];
const MAX_TYPES: usize = 200_000;
const MAX_FIELDS: usize = 1024;
const MAX_INSTANCES: usize = 64;
const KEEP: usize = 16;
const MAX_PLACES: usize = 256;
const MAX_DEPTH: usize = 2;
/// How many classes the layout is measured on.
const SAMPLE: usize = 400;

/// Where a type info keeps its parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// In the type info object: the class it extends.
    pub parent_at: usize,
    /// In the type's data: the field count (u16) and the field array.
    pub count_at: usize,
    pub fields_at: usize,
    /// One field: its size, where its offset is (and whether u16 or u32),
    /// and where its type info is.
    pub stride: usize,
    pub offset_at: usize,
    pub wide_offset: bool,
    pub type_at: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub offset: usize,
    /// The type's name: `Float32`, `Int32`, `Boolean` or a struct's name.
    pub type_name: String,
    /// The type info of the field's type.
    pub type_info: usize,
}

#[derive(Clone, Debug)]
struct Type {
    parent: Option<String>,
    fields: Vec<Field>,
}

/// What Zazam knows about a running Frostbite game.
pub struct FrostbiteGame {
    types: HashMap<String, Type>,
    vtables: HashMap<String, usize>,
    pub layout: Layout,
}

impl FrostbiteGame {
    /// Reads the game's type infos and vtables from its exe.
    pub fn locate(memory: &impl MemorySource, exe: &ModuleInfo) -> Result<Self> {
        let image = ModuleImage::read(memory, exe)?;
        let head = find_head(memory, &image).ok_or(Error::UnrealNotFound {
            what: "Frostbite type list",
        })?;
        let infos = walk_list(memory, head);
        let layout = measure(memory, &infos).ok_or(Error::UnrealNotFound {
            what: "Frostbite field layout",
        })?;
        let by_address: HashMap<usize, String> =
            infos.iter().map(|(ti, name)| (*ti, name.clone())).collect();
        let mut types = HashMap::new();
        for (ti, name) in &infos {
            let parent = read_ptr(memory, ti + layout.parent_at)
                .ok()
                .and_then(|p| by_address.get(&p).cloned())
                .filter(|p| p != name);
            let fields = fields(memory, *ti, layout).unwrap_or_default();
            types.entry(name.clone()).or_insert(Type { parent, fields });
        }
        Ok(FrostbiteGame {
            types,
            vtables: rtti::vtables(&image),
            layout,
        })
    }

    fn chain(&self, class: &str) -> Vec<(&str, &Type)> {
        let mut out: Vec<(&str, &Type)> = Vec::new();
        let mut next = Some(class);
        while let Some(name) = next {
            let Some((key, t)) = self.types.get_key_value(name) else {
                break;
            };
            if out.len() > 48 || out.iter().any(|(n, _)| *n == name) {
                break;
            }
            out.push((key.as_str(), t));
            next = t.parent.as_deref();
        }
        out
    }

    /// The classes that are `class` or extend it, and have a vtable.
    fn family(&self, class: &str) -> HashMap<usize, String> {
        self.types
            .keys()
            .filter(|c| self.chain(c).iter().any(|(n, _)| *n == class))
            .filter_map(|c| Some((*self.vtables.get(c)?, c.clone())))
            .collect()
    }

    /// Values with player-like names in classes that have live objects.
    pub fn discover(&self, memory: &impl MemorySource) -> Result<Vec<Candidate>> {
        let by_vtable: HashMap<usize, &str> = self
            .vtables
            .iter()
            .filter(|(c, _)| self.types.contains_key(*c))
            .map(|(c, v)| (*v, c.as_str()))
            .collect();
        let wanted: HashSet<usize> = by_vtable.keys().copied().collect();
        let live = rtti::instances(memory, &wanted, KEEP)?;
        let mut found: HashMap<(String, String), Candidate> = HashMap::new();
        for (vtable, (count, objects)) in &live {
            let Some(class) = by_vtable.get(vtable) else {
                continue;
            };
            if *count > MAX_INSTANCES || objects.is_empty() {
                continue;
            }
            let chain = self.chain(class);
            for (depth, (owner, t)) in chain.iter().enumerate() {
                let offer = chain[..=depth]
                    .iter()
                    .rev()
                    .find(|(n, _)| value_names::context_score(&[n]) > 0)
                    .map_or(*class, |(n, _)| n);
                let context = vec![class.to_string(), owner.to_string()];
                self.walk(
                    memory, &t.fields, objects[0], "", &context, offer, *count, &mut found, 0,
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
        fields: &[Field],
        base: usize,
        prefix: &str,
        context: &[String],
        offer: &str,
        count: usize,
        found: &mut HashMap<(String, String), Candidate>,
        depth: usize,
    ) {
        for field in fields {
            let Some(kind) = kind_of(&field.type_name) else {
                // A struct held in place, like a health struct.
                if depth < MAX_DEPTH
                    && let Some(inner) = self.types.get(&field.type_name)
                    && !inner.fields.is_empty()
                    && !self.vtables.contains_key(&field.type_name)
                {
                    let mut deeper = context.to_vec();
                    deeper.push(field.name.clone());
                    self.walk(
                        memory,
                        &inner.fields,
                        base + field.offset,
                        &format!("{prefix}{}.", field.name),
                        &deeper,
                        offer,
                        count,
                        found,
                        depth + 1,
                    );
                }
                continue;
            };
            let names: Vec<&str> = context.iter().map(String::as_str).collect();
            let Some(name_match) =
                value_names::classify(&field.name, &names, matches!(kind, Kind::Bool { .. }))
            else {
                continue;
            };
            let place = Place {
                object: base,
                object_class: 0,
                address: base + field.offset,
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

    /// Where `path` is in every live object of `class` or a class that extends it.
    pub fn places(
        &self,
        memory: &impl MemorySource,
        class: &str,
        path: &str,
    ) -> Result<Vec<Place>> {
        if !self.types.contains_key(class) {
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
                reason:
                    "Nothing in the game has this value right now. Try again in the game world."
                        .into(),
            });
        }
        Ok(places)
    }

    /// The offset and type of `path` in an object of `class`.
    pub fn resolve(&self, class: &str, path: &str) -> Result<(usize, Kind)> {
        let mut offset = 0;
        let mut fields: Vec<&Field> = self
            .chain(class)
            .into_iter()
            .flat_map(|(_, t)| t.fields.iter())
            .collect();
        let parts: Vec<&str> = path.split('.').collect();
        for (i, part) in parts.iter().enumerate() {
            let field = fields
                .iter()
                .find(|f| f.name == *part)
                .copied()
                .ok_or_else(|| Error::UnrealPath {
                    reason: format!("{class} has no field called {part} here."),
                })?;
            offset += field.offset;
            if i + 1 == parts.len() {
                let kind = kind_of(&field.type_name).ok_or_else(|| Error::UnrealPath {
                    reason: format!("{part} is not a number or a bool."),
                })?;
                return Ok((offset, kind));
            }
            fields = self
                .types
                .get(&field.type_name)
                .map(|t| t.fields.iter().collect())
                .unwrap_or_default();
        }
        Err(Error::UnrealPath {
            reason: "The path is empty.".into(),
        })
    }
}

fn kind_of(type_name: &str) -> Option<Kind> {
    Some(match type_name {
        "Float32" => Kind::F32,
        "Float64" => Kind::F64,
        "Int32" | "Uint32" => Kind::I32,
        "Int64" | "Uint64" => Kind::I64,
        "Int8" | "Uint8" => Kind::U8,
        "Boolean" => Kind::Bool { mask: 1 },
        _ => return None,
    })
}

/// The type list's head, from the registration code in the exe.
fn find_head(memory: &impl MemorySource, image: &ModuleImage) -> Option<usize> {
    for (base, bytes) in &image.parts {
        let mut at = 0;
        while at + REGISTER.len() <= bytes.len() {
            let fits = REGISTER
                .iter()
                .enumerate()
                .all(|(i, b)| b.is_none_or(|b| bytes[at + i] == b));
            if fits {
                let rel = i32::from_le_bytes([
                    bytes[at + 3],
                    bytes[at + 4],
                    bytes[at + 5],
                    bytes[at + 6],
                ]);
                let global = (base + at + 7).wrapping_add_signed(rel as isize);
                let rel2 = i32::from_le_bytes([
                    bytes[at + 14],
                    bytes[at + 15],
                    bytes[at + 16],
                    bytes[at + 17],
                ]);
                let global2 = (base + at + 18).wrapping_add_signed(rel2 as isize);
                // Both instructions name the same global.
                if global == global2
                    && let Ok(head) = read_ptr(memory, global)
                    && head != 0
                    && type_name(memory, head).is_some()
                {
                    return Some(head);
                }
            }
            at += 1;
        }
    }
    None
}

/// Every type info in the list, with its name.
fn walk_list(memory: &impl MemorySource, head: usize) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut ti = head;
    while ti != 0 && out.len() < MAX_TYPES && seen.insert(ti) {
        if let Some(name) = type_name(memory, ti) {
            out.push((ti, name));
        }
        ti = read_ptr(memory, ti + 8).unwrap_or(0);
    }
    out
}

/// A type info's name: its data comes first, and the name first in that.
fn type_name(memory: &impl MemorySource, ti: usize) -> Option<String> {
    let data = read_ptr(memory, ti).ok().filter(|&d| d != 0)?;
    let name = read_ptr(memory, data).ok().filter(|&n| n != 0)?;
    identifier(memory, name)
}

fn identifier(memory: &impl MemorySource, address: usize) -> Option<String> {
    let mut b = [0u8; 96];
    memory.read_into(address, &mut b[..32]).ok()?;
    let _ = memory.read_into(address + 32, &mut b[32..]);
    let end = b.iter().position(|&c| c == 0)?;
    let text = std::str::from_utf8(&b[..end]).ok()?;
    let first = text.chars().next()?;
    ((first.is_ascii_alphabetic() || first == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then(|| text.to_string())
}

fn fields(memory: &impl MemorySource, ti: usize, layout: Layout) -> Option<Vec<Field>> {
    let data = read_ptr(memory, ti).ok()?;
    let mut count = [0u8; 2];
    memory.read_into(data + layout.count_at, &mut count).ok()?;
    let count = u16::from_le_bytes(count) as usize;
    if count == 0 {
        return Some(Vec::new());
    }
    if count > MAX_FIELDS {
        return None;
    }
    let array = read_ptr(memory, data + layout.fields_at)
        .ok()
        .filter(|&a| a != 0)?;
    let mut bytes = vec![0u8; count * layout.stride];
    memory.read_into(array, &mut bytes).ok()?;
    let mut out = Vec::with_capacity(count);
    for entry in bytes.chunks_exact(layout.stride) {
        let name = identifier(memory, u64_at(entry, 0) as usize)?;
        let offset = if layout.wide_offset {
            u32::from_le_bytes(
                entry[layout.offset_at..layout.offset_at + 4]
                    .try_into()
                    .ok()?,
            ) as usize
        } else {
            u16::from_le_bytes(
                entry[layout.offset_at..layout.offset_at + 2]
                    .try_into()
                    .ok()?,
            ) as usize
        };
        let type_info = u64_at(entry, layout.type_at) as usize;
        let type_name = type_name(memory, type_info)?;
        out.push(Field {
            name,
            offset,
            type_name,
            type_info,
        });
    }
    Some(out)
}

/// The layout under which the most of the first classes read cleanly.
fn measure(memory: &impl MemorySource, infos: &[(usize, String)]) -> Option<Layout> {
    let known: HashSet<usize> = infos.iter().map(|(ti, _)| *ti).collect();
    let sample: Vec<usize> = infos.iter().take(SAMPLE).map(|(ti, _)| *ti).collect();
    let mut best: Option<(usize, Layout)> = None;
    for count_at in [0x1A, 0x1C, 0x18, 0x14, 0x12, 0x1E] {
        for fields_at in [0x30, 0x28, 0x38, 0x40, 0x20, 0x48] {
            for stride in [0x18, 0x20, 0x10] {
                for (offset_at, wide_offset) in [(0x0A, false), (0x0C, true), (0x08, true)] {
                    for type_at in [0x10, 0x18, 0x08] {
                        if type_at + 8 > stride || offset_at + 4 > stride || type_at == offset_at {
                            continue;
                        }
                        let layout = Layout {
                            parent_at: 0,
                            count_at,
                            fields_at,
                            stride,
                            offset_at,
                            wide_offset,
                            type_at,
                        };
                        let score = sample
                            .iter()
                            .filter(|&&ti| {
                                fields(memory, ti, layout).is_some_and(|f| {
                                    !f.is_empty() && f.iter().all(|f| known.contains(&f.type_info))
                                })
                            })
                            .count();
                        if score > best.map_or(0, |(s, _)| s) {
                            best = Some((score, layout));
                        }
                    }
                }
            }
        }
    }
    let (_, mut layout) = best?;
    // The parent: a pointer at the same place in most type infos that names
    // another type info.
    layout.parent_at = [0x18, 0x10, 0x20, 0x28, 0x30]
        .into_iter()
        .max_by_key(|&at| {
            sample
                .iter()
                .filter(|&&ti| read_ptr(memory, ti + at).is_ok_and(|p| known.contains(&p)))
                .count()
        })?;
    Some(layout)
}

fn read_ptr(memory: &impl MemorySource, address: usize) -> Result<usize> {
    let mut b = [0u8; 8];
    memory.read_into(address, &mut b)?;
    Ok(u64::from_le_bytes(b) as usize)
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(b)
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

    struct Exe {
        bytes: Vec<u8>,
        cursor: usize,
    }

    impl Exe {
        fn put(&mut self, data: &[u8]) -> usize {
            let at = self.cursor;
            self.bytes[at..at + data.len()].copy_from_slice(data);
            self.cursor = (at + data.len() + 15) & !15;
            EXE + at
        }
        fn text(&mut self, text: &str) -> usize {
            self.put(format!("{text}\0").as_bytes())
        }
        fn set(&mut self, address: usize, data: &[u8]) {
            let at = address - EXE;
            self.bytes[at..at + data.len()].copy_from_slice(data);
        }
        /// A type info: object (data, next, .., parent at 0x18) and data
        /// (name, .., count at 0x1A, fields at 0x30). Fields are
        /// (name, offset, type info).
        fn type_info(&mut self, name: &str, parent: usize, fields: &[(&str, u16, usize)]) -> usize {
            let name_at = self.text(name);
            let mut array = vec![0u8; fields.len() * 0x18];
            for (i, (field, offset, ty)) in fields.iter().enumerate() {
                let field_name = self.text(field);
                let e = i * 0x18;
                array[e..e + 8].copy_from_slice(&(field_name as u64).to_le_bytes());
                array[e + 0x0A..e + 0x0C].copy_from_slice(&offset.to_le_bytes());
                array[e + 0x10..e + 0x18].copy_from_slice(&(*ty as u64).to_le_bytes());
            }
            let array_at = if fields.is_empty() {
                0
            } else {
                self.put(&array)
            };
            let mut data = vec![0u8; 0x38];
            data[0..8].copy_from_slice(&(name_at as u64).to_le_bytes());
            data[0x1A..0x1C].copy_from_slice(&(fields.len() as u16).to_le_bytes());
            data[0x30..0x38].copy_from_slice(&(array_at as u64).to_le_bytes());
            let data_at = self.put(&data);
            let mut object = vec![0u8; 0x40];
            object[0..8].copy_from_slice(&(data_at as u64).to_le_bytes());
            object[0x18..0x20].copy_from_slice(&(parent as u64).to_le_bytes());
            self.put(&object)
        }
        fn vtable(&mut self, class: &str) -> usize {
            let mut descriptor = vec![0u8; 16];
            descriptor.extend_from_slice(format!(".?AV{class}@fb@@\0").as_bytes());
            let descriptor = self.put(&descriptor);
            let locator = EXE + self.cursor;
            let mut col = vec![0u8; 24];
            col[0..4].copy_from_slice(&1u32.to_le_bytes());
            col[12..16].copy_from_slice(&((descriptor - EXE) as u32).to_le_bytes());
            col[20..24].copy_from_slice(&((locator - EXE) as u32).to_le_bytes());
            self.put(&col);
            let mut table = vec![0u8; 24];
            table[0..8].copy_from_slice(&(locator as u64).to_le_bytes());
            self.put(&table) + 8
        }
    }

    fn fake_game() -> (Game, ModuleInfo, usize) {
        let mut exe = Exe {
            bytes: vec![0u8; 0x10000],
            cursor: 0x100,
        };
        let float = exe.type_info("Float32", 0, &[]);
        let int = exe.type_info("Int32", 0, &[]);
        let boolean = exe.type_info("Boolean", 0, &[]);
        let health = exe.type_info(
            "HealthData",
            0,
            &[("Health", 0, float), ("MaxHealth", 4, float)],
        );
        let entity = exe.type_info("Entity", 0, &[("Flags", 8, int)]);
        let player = exe.type_info(
            "PlayerCarEntity",
            entity,
            &[
                ("Bank", 0x40, int),
                ("NitrousAmount", 0x44, float),
                ("Damage", 0x50, health),
                ("GodMode", 0x60, boolean),
            ],
        );
        let enemy = exe.type_info("EnemyCarEntity", entity, &[("Bank", 0x40, int)]);
        // Link the list: each object's next at 8.
        let list = [float, int, boolean, health, entity, player, enemy];
        for pair in list.windows(2) {
            exe.set(pair[0] + 8, &(pair[1] as u64).to_le_bytes());
        }
        let head_global = exe.put(&(list[0] as u64).to_le_bytes());
        // The registration code.
        let code_at = EXE + exe.cursor;
        let mut code = vec![
            0x48, 0x8B, 0x05, 0, 0, 0, 0, 0x48, 0x89, 0x41, 0x08, 0x48, 0x89, 0x0D, 0, 0, 0, 0,
            0xC3,
        ];
        let rel1 = (head_global as i64 - (code_at + 7) as i64) as i32;
        let rel2 = (head_global as i64 - (code_at + 18) as i64) as i32;
        code[3..7].copy_from_slice(&rel1.to_le_bytes());
        code[14..18].copy_from_slice(&rel2.to_le_bytes());
        exe.put(&code);
        let player_vt = exe.vtable("PlayerCarEntity");
        let enemy_vt = exe.vtable("EnemyCarEntity");

        let mut heap = vec![0u8; 0x2000];
        let player_at = HEAP + 0x100;
        heap[0x100..0x108].copy_from_slice(&(player_vt as u64).to_le_bytes());
        heap[0x140..0x144].copy_from_slice(&52000i32.to_le_bytes());
        heap[0x144..0x148].copy_from_slice(&0.5f32.to_le_bytes());
        heap[0x150..0x154].copy_from_slice(&80f32.to_le_bytes());
        heap[0x800..0x808].copy_from_slice(&(enemy_vt as u64).to_le_bytes());

        let game = Game {
            regions: vec![
                (
                    Region {
                        base: EXE,
                        size: exe.bytes.len(),
                        writable: true,
                        executable: true,
                        kind: RegionKind::Image,
                    },
                    exe.bytes,
                ),
                (
                    Region {
                        base: HEAP,
                        size: heap.len(),
                        writable: true,
                        executable: false,
                        kind: RegionKind::Private,
                    },
                    heap,
                ),
            ],
        };
        let module = ModuleInfo {
            name: "NFS20.exe".into(),
            path: PathBuf::from("NFS20.exe"),
            base: EXE,
            size: 0x10000,
        };
        (game, module, player_at)
    }

    #[test]
    fn reads_the_type_list_and_its_layout() {
        let (game, module, _) = fake_game();
        let fb = FrostbiteGame::locate(&game, &module).unwrap();
        assert_eq!(
            (
                fb.layout.count_at,
                fb.layout.fields_at,
                fb.layout.stride,
                fb.layout.type_at,
                fb.layout.parent_at
            ),
            (0x1A, 0x30, 0x18, 0x10, 0x18)
        );
        assert_eq!(
            fb.types["PlayerCarEntity"].parent.as_deref(),
            Some("Entity")
        );
        assert_eq!(
            fb.resolve("PlayerCarEntity", "Damage.Health").unwrap(),
            (0x50, Kind::F32)
        );
        assert_eq!(
            fb.resolve("PlayerCarEntity", "Flags").unwrap(),
            (8, Kind::I32)
        );
    }

    #[test]
    fn finds_values_by_name_and_their_places() {
        let (game, module, player_at) = fake_game();
        let fb = FrostbiteGame::locate(&game, &module).unwrap();
        let found = fb.discover(&game).unwrap();
        let get = |path: &str| {
            found
                .iter()
                .find(|c| c.class == "PlayerCarEntity" && c.path == path)
                .unwrap_or_else(|| panic!("{path} in {found:#?}"))
        };
        assert_eq!(get("Bank").kind, "money");
        assert_eq!(get("Bank").value, Some(ModValue::Int(52000)));
        assert_eq!(get("Damage.Health").value, Some(ModValue::Float(80.0)));
        assert!(!found.iter().any(|c| c.class.starts_with("Enemy")));
        let places = fb.places(&game, "PlayerCarEntity", "Bank").unwrap();
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].address, player_at + 0x40);
    }
}

//! RE Engine games (Resident Evil 2, 3, 4, 7, Village, Devil May Cry 5,
//! Street Fighter 6, Monster Hunter Rise and Wilds, Dragon's Dogma 2 and
//! other Capcom games), read from outside.
//!
//! The engine's scripts are managed code, and the engine keeps a type
//! database (the "TDB") in the game's memory: every class with its name,
//! the class it extends and its fields (name, offset and type). A managed
//! object starts with a pointer to its class's object info, which the TDB
//! names for each class, so live objects are found by that pointer.
//!
//! The TDB's layout changed between games (its version is in its header).
//! Zazam knows the layouts of versions 69 to 84 (Resident Evil 2, 3 and 7
//! from 2022 on, Village, 4, Street Fighter 6, Dragon's Dogma 2, Monster
//! Hunter Rise and Wilds, and newer) and checks on the game's own classes
//! which one fits, so a game whose version number does not say it still
//! reads. Static fields are not read: the engine's managers are objects.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use crate::memory::{MemorySource, RegionKind};
use crate::rtti::{self, Pace};
use crate::unreal::{self, Candidate, Kind, Place};
use crate::value_names;
use crate::{Error, Result};

/// "TDB\0".
const MAGIC: u32 = 0x0042_4454;
const MAX_TYPES: usize = 400_000;
const MAX_FIELDS: usize = 4_000_000;
const MAX_INSTANCES: usize = 64;
/// A class with more objects than [`MAX_INSTANCES`] still offers what each
/// item has, up to this many objects.
const MAX_ITEMS: usize = 1024;
/// The kinds each item has on its own.
const ITEM_KINDS: [&str; 2] = ["ammo", "durability"];
const KEEP: usize = 16;
const MAX_PLACES: usize = 256;
const MAX_DEPTH: usize = 2;
/// A list's class: `System.Collections.Generic.List`1`.
const LIST: &str = "System.Collections.Generic.List`1";
/// A managed array: object header, element class, then its length; the
/// elements start after it.
const ARRAY_COUNT: usize = 0x18;
const ARRAY_DATA: usize = 0x20;
/// A list followed to its first object holds at most this many (a list of
/// players, not of every enemy).
const MAX_LIST: usize = 8;
/// How many classes a layout is checked on.
const SAMPLE: usize = 2000;
const FIELD_STATIC: u16 = 0x10;
const FIELD_LITERAL: u16 = 0x40;

/// How the type definitions keep their parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypeLayout {
    /// TDB 69 and 70: 18-bit type ids, plain member field index.
    V69,
    /// TDB 71 to 73: 19-bit type ids, a 19-bit member field index.
    V71,
    /// TDB 74 and later: like 71 with a 20-bit member field index.
    V74,
}

/// One of the TDB layouts Zazam knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variant {
    /// The TDB version this layout was first seen in.
    pub version: u32,
    count_at: usize,
    pointers_at: usize,
    strings_index: usize,
    stride: usize,
    types: TypeLayout,
    /// TDB 83 on packs a type's name and namespace into 28 bits each.
    packed_names: bool,
}

const VARIANTS: [Variant; 6] = [
    Variant {
        version: 69,
        count_at: 0x0C,
        pointers_at: 0x58,
        strings_index: 14,
        stride: 0x50,
        types: TypeLayout::V69,
        packed_names: false,
    },
    Variant {
        version: 70,
        count_at: 0x0C,
        pointers_at: 0x58,
        strings_index: 15,
        stride: 0x50,
        types: TypeLayout::V69,
        packed_names: false,
    },
    Variant {
        version: 71,
        count_at: 0x0C,
        pointers_at: 0x58,
        strings_index: 15,
        stride: 0x48,
        types: TypeLayout::V71,
        packed_names: false,
    },
    Variant {
        version: 73,
        count_at: 0x08,
        pointers_at: 0x58,
        strings_index: 15,
        stride: 0x48,
        types: TypeLayout::V71,
        packed_names: false,
    },
    Variant {
        version: 74,
        count_at: 0x08,
        pointers_at: 0x60,
        strings_index: 15,
        stride: 0x50,
        types: TypeLayout::V74,
        packed_names: false,
    },
    Variant {
        version: 83,
        count_at: 0x08,
        pointers_at: 0x60,
        strings_index: 15,
        stride: 0x50,
        types: TypeLayout::V74,
        packed_names: true,
    },
];

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    /// From where the object's fields start (or the struct's start).
    pub offset: usize,
    /// The field type's full name, like `System.Single`.
    pub type_name: String,
}

#[derive(Clone, Debug)]
struct Type {
    parent: Option<String>,
    fields: Vec<Field>,
    /// The class's object info: the pointer its objects start with.
    object_info: usize,
}

/// What Zazam knows about a running RE Engine game.
pub struct ReGame {
    types: HashMap<String, Type>,
    /// The type definitions, which hold each object info too: not objects.
    definitions: std::ops::Range<usize>,
    /// Each class, by the object info its objects start with.
    by_info: HashMap<usize, String>,
    pub version: u32,
    pub variant: Variant,
    /// Every live object, by object info, from the last look through the
    /// heap: cheats switched on one after another use it again.
    snapshot: Mutex<Option<Snapshot>>,
    /// Held while a look runs: one look at a time, and whoever needs one
    /// while it runs waits for it and uses what it found.
    looking: Mutex<()>,
    /// How many looks have ended.
    looks: AtomicU64,
}

/// Live objects by object info: how many, and some of them.
type Live = HashMap<usize, (usize, Vec<usize>)>;

/// What a look through the heap found, and when.
struct Snapshot {
    /// When the look ended.
    at: Instant,
    /// How long it took.
    took: Duration,
    live: Live,
}

/// A look through the heap that did not find a class's objects is not made
/// again for them sooner than this: a big game has gigabytes to read, and
/// the objects were not there a moment ago.
pub const LOOK_AGAIN: Duration = Duration::from_secs(10);

/// One type definition, read.
#[derive(Clone, Copy, Debug, Default)]
struct RawType {
    index: usize,
    parent: usize,
    declaring: usize,
    impl_index: usize,
    member_field: usize,
    object_info: usize,
}

impl ReGame {
    /// Finds the TDB in the game's memory and reads every class in it.
    /// Every core looks through a share of the memory, and the first TDB
    /// that reads stops them all: a big game has gigabytes to look through.
    pub fn locate(memory: &impl MemorySource) -> Result<Self> {
        const PIECE: usize = 16 << 20;
        // (start, length, end of its region) of each piece to look through.
        let mut pieces = Vec::new();
        for region in memory.regions()? {
            if region.kind == RegionKind::Mapped || region.executable {
                continue;
            }
            let end = region.base + region.size;
            let mut start = region.base;
            while start < end {
                let len = (end - start).min(PIECE);
                pieces.push((start, len, end));
                start += len;
            }
        }
        let next = AtomicUsize::new(0);
        let done = AtomicBool::new(false);
        let found: Mutex<Option<ReGame>> = Mutex::new(None);
        let last: Mutex<Option<Error>> = Mutex::new(None);
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .clamp(1, 16);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    let mut buf = vec![0u8; PIECE + 8];
                    while !done.load(Ordering::Relaxed) {
                        let Some(&(start, len, end)) =
                            pieces.get(next.fetch_add(1, Ordering::Relaxed))
                        else {
                            break;
                        };
                        // A header may cross into the next piece of its region.
                        let len_read = (len + 8).min(end - start);
                        let piece = &mut buf[..len_read];
                        if memory.read_into(start, piece).is_err() {
                            continue;
                        }
                        let mut at = 0;
                        while at < len && at + 8 <= len_read {
                            let magic = u32_at(piece, at);
                            if magic == MAGIC && (49..=120).contains(&u32_at(piece, at + 4)) {
                                match Self::read(memory, start + at) {
                                    Ok(game) => {
                                        done.store(true, Ordering::Relaxed);
                                        let mut slot =
                                            found.lock().unwrap_or_else(|e| e.into_inner());
                                        slot.get_or_insert(game);
                                        return;
                                    }
                                    Err(e) => {
                                        *last.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                                    }
                                }
                            }
                            at += 8;
                        }
                    }
                });
            }
        });
        if let Some(game) = found.into_inner().unwrap_or_else(|e| e.into_inner()) {
            return Ok(game);
        }
        Err(last
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or(Error::UnrealNotFound {
                what: "RE Engine type database",
            }))
    }

    fn read(memory: &impl MemorySource, tdb: usize) -> Result<Self> {
        let not_found = || Error::UnrealNotFound {
            what: "RE Engine type layout",
        };
        let version = read_u32(memory, tdb + 4)?;
        let mut best: Option<(usize, Variant)> = None;
        for variant in VARIANTS {
            let score = score(memory, tdb, variant);
            // The closest version wins a tie.
            let better = match best {
                None => score > 0,
                Some((s, v)) => {
                    score > s
                        || (score == s
                            && version.abs_diff(variant.version) < version.abs_diff(v.version))
                }
            };
            if better {
                best = Some((score, variant));
            }
        }
        let (score, variant) = best.ok_or_else(not_found)?;
        let count = read_u32(memory, tdb + variant.count_at)? as usize;
        if score * 2 < count.min(SAMPLE) {
            return Err(not_found());
        }
        let tables = Tables::read(memory, tdb, variant)?;
        let (types, infos) = tables.types(memory, count);
        let by_info = infos.into_iter().collect();
        Ok(ReGame {
            types,
            by_info,
            definitions: tables.types..tables.types + count * variant.stride,
            version,
            variant,
            snapshot: Mutex::new(None),
            looking: Mutex::new(()),
            looks: AtomicU64::new(0),
        })
    }

    /// Lines `Class.field: Type +offset` for every class or field whose
    /// name has `word` in it (any case), to look for a value by hand.
    pub fn fields_matching(&self, word: &str) -> Vec<String> {
        let word = word.to_lowercase();
        let mut out = Vec::new();
        for (class, t) in &self.types {
            let class_hit = class.to_lowercase().contains(&word);
            for f in &t.fields {
                if class_hit || f.name.to_lowercase().contains(&word) {
                    out.push(format!(
                        "{class}.{}: {} +{:#x}",
                        f.name, f.type_name, f.offset
                    ));
                }
            }
            if class_hit && t.fields.is_empty() {
                let parent = t.parent.as_deref().unwrap_or("-");
                out.push(format!("{class} (no own fields, extends {parent})"));
            }
        }
        out.sort();
        out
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

    fn is_value_type(&self, class: &str) -> bool {
        let chain = self.chain(class);
        chain.iter().any(|(n, _)| *n == "System.ValueType")
            && !chain.iter().any(|(n, _)| *n == "System.Enum")
    }

    /// The classes that are `class` or extend it, by their object info.
    fn family(&self, class: &str) -> HashMap<usize, String> {
        self.types
            .iter()
            .filter(|(_, t)| t.object_info != 0)
            .filter(|(c, _)| self.chain(c).iter().any(|(n, _)| *n == class))
            .map(|(c, t)| (t.object_info, c.clone()))
            .collect()
    }

    /// The objects that start with one of `infos`, leaving out the type
    /// definitions that name them.
    fn instances(
        &self,
        memory: &impl MemorySource,
        infos: &HashSet<usize>,
        keep: usize,
        pace: Pace,
    ) -> Result<HashMap<usize, (usize, Vec<usize>)>> {
        let mut live = rtti::instances_at(memory, infos, keep + 1, pace)?;
        for (count, objects) in live.values_mut() {
            let before = objects.len();
            objects.retain(|o| !self.definitions.contains(o));
            *count -= before - objects.len();
            objects.truncate(keep);
        }
        Ok(live)
    }

    /// Looks through the heap for every class's objects, and keeps what it
    /// found. The caller holds `looking`.
    fn look(&self, memory: &impl MemorySource, pace: Pace) -> Result<()> {
        let start = Instant::now();
        let wanted: HashSet<usize> = self.by_info.keys().copied().collect();
        let live = self.instances(memory, &wanted, MAX_PLACES, pace)?;
        *lock(&self.snapshot) = Some(Snapshot {
            at: Instant::now(),
            took: start.elapsed(),
            live,
        });
        self.looks.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    /// `f` of the last look, if there was one.
    fn with_snapshot<T>(&self, f: impl FnOnce(&Snapshot) -> T) -> Option<T> {
        lock(&self.snapshot).as_ref().map(f)
    }

    /// `looking`, unless a look runs now.
    fn try_looking(&self) -> Option<MutexGuard<'_, ()>> {
        match self.looking.try_lock() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Looks through the heap now, unless a look runs already or the last
    /// one ended less than [`LOOK_AGAIN`] ago: for a look nobody waits for,
    /// like right after connecting, so the first cheat switched on finds
    /// its objects at once. True if it looked.
    pub fn refresh(&self, memory: &impl MemorySource, pace: Pace) -> Result<bool> {
        let Some(_looking) = self.try_looking() else {
            return Ok(false);
        };
        if self.last_look_age().is_some_and(|age| age < LOOK_AGAIN) {
            return Ok(false);
        }
        self.look(memory, pace)?;
        Ok(true)
    }

    /// How long ago the last look through the heap ended.
    pub fn last_look_age(&self) -> Option<Duration> {
        self.with_snapshot(|s| s.at.elapsed())
    }

    /// How long the last look through the heap took.
    pub fn last_look_took(&self) -> Option<Duration> {
        self.with_snapshot(|s| s.took)
    }

    /// How many looks through the heap have ended: a new one may have
    /// found objects that came since the one before.
    pub fn looks(&self) -> u64 {
        self.looks.load(Ordering::Acquire)
    }

    /// A look through the heap runs right now.
    pub fn is_looking(&self) -> bool {
        self.try_looking().is_none()
    }

    /// Makes the last look `by` older, as if that much time had passed.
    #[cfg(test)]
    fn age(&self, by: Duration) {
        if let Some(s) = lock(&self.snapshot).as_mut() {
            s.at = s.at.checked_sub(by).unwrap_or(s.at);
        }
    }

    /// The live objects of `infos`, from the last look when it has them,
    /// each checked to still be there. Otherwise, with `may_look`, from a
    /// new look, unless the last one ended less than [`LOOK_AGAIN`] ago (it
    /// did not find them: they are not there yet). One look runs at a time:
    /// a call that comes while one runs waits for it and uses what it found.
    fn live(
        &self,
        memory: &impl MemorySource,
        infos: &HashSet<usize>,
        may_look: bool,
    ) -> Result<Live> {
        let asked = Instant::now();
        let pick = |s: &Snapshot| -> Live {
            s.live
                .iter()
                .filter(|(info, _)| infos.contains(info))
                .map(|(info, (count, objects))| {
                    let here: Vec<usize> = objects
                        .iter()
                        .copied()
                        .filter(|o| read_ptr(memory, *o).ok() == Some(*info))
                        .collect();
                    (*info, (*count, here))
                })
                .filter(|(_, (_, objects))| !objects.is_empty())
                .collect()
        };
        let (found, recent) = self
            .with_snapshot(|s| (pick(s), s.at.elapsed() < LOOK_AGAIN))
            .unwrap_or_default();
        if !found.is_empty() || recent || !may_look {
            return Ok(found);
        }
        let _looking = lock(&self.looking);
        // A look that ended while this one waited is as new as one made now.
        if let Some(found) = self
            .with_snapshot(|s| (s.at > asked).then(|| pick(s)))
            .flatten()
        {
            return Ok(found);
        }
        self.look(memory, Pace::Now)?;
        Ok(self.with_snapshot(pick).unwrap_or_default())
    }

    /// Every class's live objects: from a look that ended less than
    /// [`LOOK_AGAIN`] ago or while this one waited for it, else from a new look.
    fn everything(&self, memory: &impl MemorySource) -> Result<Live> {
        let asked = Instant::now();
        let fresh =
            |s: &Snapshot| (s.at > asked || s.at.elapsed() < LOOK_AGAIN).then(|| s.live.clone());
        if let Some(live) = self.with_snapshot(fresh).flatten() {
            return Ok(live);
        }
        let _looking = lock(&self.looking);
        if let Some(live) = self.with_snapshot(fresh).flatten() {
            return Ok(live);
        }
        self.look(memory, Pace::Now)?;
        Ok(self.with_snapshot(|s| s.live.clone()).unwrap_or_default())
    }

    /// The class whose objects start with `info`.
    fn class_of_info(&self, info: usize) -> Option<&str> {
        self.by_info.get(&info).map(String::as_str)
    }

    /// A class field holds a reference to another object.
    /// The first object in the list or array that the field at `slot`
    /// (of type `type_name`) points to, if it holds a few objects.
    fn first_element(
        &self,
        memory: &impl MemorySource,
        slot: usize,
        type_name: &str,
    ) -> Option<usize> {
        let is_array = type_name.ends_with("[]");
        if !is_array && !type_name.starts_with(LIST) {
            return None;
        }
        let mut holder = read_ptr(memory, slot).ok()?;
        if !unreal::looks_like_pointer(holder) {
            return None;
        }
        let mut count = None;
        if !is_array {
            // A List: its array and how many of it are used.
            let info = read_ptr(memory, holder).ok()?;
            let class = self.class_of_info(info)?;
            let start = holder + fields_start(memory, info)?;
            let fields: Vec<&Field> = self
                .chain(class)
                .into_iter()
                .flat_map(|(_, t)| t.fields.iter())
                .collect();
            let items = fields.iter().find(|f| f.name == "_items")?;
            let size = fields.iter().find(|f| f.name == "_size")?;
            count = Some(read_u32(memory, start + size.offset).ok()? as usize);
            holder = read_ptr(memory, start + items.offset).ok()?;
            if !unreal::looks_like_pointer(holder) {
                return None;
            }
        }
        // The length is at 0x18; some builds keep the room used there and
        // the length after it.
        let fits = |length: usize| {
            let used = count.unwrap_or(length);
            used > 0 && used <= MAX_LIST && used <= length
        };
        let length = read_u32(memory, holder + ARRAY_COUNT).ok()? as usize;
        if !fits(length) && !fits(read_u32(memory, holder + ARRAY_COUNT + 4).ok()? as usize) {
            return None;
        }
        let first = read_ptr(memory, holder + ARRAY_DATA).ok()?;
        unreal::looks_like_pointer(first).then_some(first)
    }

    /// What Zazam sees in the first live object of `class`, and in what
    /// its field `field` points to (two steps, for a list), as lines of
    /// text: to check a layout by hand.
    pub fn inspect(
        &self,
        memory: &impl MemorySource,
        class: &str,
        field: Option<&str>,
    ) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let infos: HashSet<usize> = self.family(class).keys().copied().collect();
        let live = self.instances(memory, &infos, 4, Pace::Now)?;
        let Some((info, object)) = live
            .iter()
            .find_map(|(info, (_, objects))| objects.first().map(|o| (*info, *o)))
        else {
            out.push(format!("No live object of {class}."));
            return Ok(out);
        };
        let describe = |label: &str, object: usize, len: usize, out: &mut Vec<String>| {
            let info = read_ptr(memory, object).unwrap_or(0);
            let name = self.class_of_info(info).unwrap_or("?");
            let start = fields_start(memory, info);
            let chain: Vec<&str> = self.chain(name).iter().map(|(n, _)| *n).collect();
            out.push(format!(
                "{label}: object {object:#x} info {info:#x} class {name} fields start {start:?} chain {}",
                chain.join(" < ")
            ));
            if let Some(bytes) = read_bytes(memory, object, len) {
                for (i, q) in bytes.chunks_exact(8).enumerate() {
                    out.push(format!("  +{:#05x}  {:#018x}", i * 8, u64_at(q, 0)));
                }
            }
        };
        describe("object", object, 0xC0, &mut out);
        if let Some(field) = field {
            let class_name = self.class_of_info(info).unwrap_or(class).to_string();
            let Some(f) = self
                .chain(&class_name)
                .into_iter()
                .flat_map(|(_, t)| t.fields.iter())
                .find(|f| f.name == field)
            else {
                out.push(format!("{class_name} has no field {field}."));
                return Ok(out);
            };
            let start = fields_start(memory, info).unwrap_or(0);
            let slot = object + start + f.offset;
            let target = read_ptr(memory, slot).unwrap_or(0);
            out.push(format!(
                "field {field}: {} at +{:#x} (slot {slot:#x}) = {target:#x}",
                f.type_name,
                start + f.offset
            ));
            if unreal::looks_like_pointer(target) {
                describe("held", target, 0x40, &mut out);
                let inner = read_ptr(memory, target + 0x10).unwrap_or(0);
                if unreal::looks_like_pointer(inner) {
                    describe("held +0x10", inner, 0x40, &mut out);
                }
            }
            out.push(format!(
                "first element: {:?}",
                self.first_element(memory, slot, &f.type_name)
            ));
        }
        Ok(out)
    }

    fn is_reference(&self, type_name: &str) -> bool {
        !type_name.starts_with("System.")
            && !type_name.ends_with("[]")
            && self.types.contains_key(type_name)
            && !self.is_value_type(type_name)
    }

    /// Values with player-like names in classes that have live objects,
    /// and in the objects they hold (like a player's hit point object).
    pub fn discover(&self, memory: &impl MemorySource) -> Result<Vec<Candidate>> {
        let mut live = self.everything(memory)?;
        for (_, objects) in live.values_mut() {
            objects.truncate(KEEP);
        }
        let mut found: HashMap<(String, String), Candidate> = HashMap::new();
        for (info, (count, objects)) in &live {
            let Some(class) = self.class_of_info(*info) else {
                continue;
            };
            // A list or a linked list node holds the game's objects, which
            // are offered by their own class (RE4's LinkedListNode`1.item).
            if class.starts_with("System.") {
                continue;
            }
            // Many objects of a class are things like enemies, except items:
            // every gun has its magazine, kept each on its own.
            let many = *count > MAX_INSTANCES;
            if *count > MAX_ITEMS {
                continue;
            }
            // The look may be a few seconds old: an object that went since
            // then starts with something else.
            let Some(first) = objects
                .iter()
                .copied()
                .find(|o| read_ptr(memory, *o).ok() == Some(*info))
            else {
                continue;
            };
            let chain = self.chain(class);
            for (depth, (owner, _)) in chain.iter().enumerate() {
                let offer = chain[..=depth]
                    .iter()
                    .rev()
                    .find(|(n, _)| value_names::context_score(&[n]) > 0)
                    .map_or(class, |(n, _)| n);
                let context = vec![class.to_string(), owner.to_string()];
                let mut visit = Visit {
                    offer,
                    count: *count,
                    found: &mut found,
                    seen: HashSet::from([first]),
                    items_only: many,
                };
                self.walk_object(
                    memory,
                    first,
                    *info,
                    Some(owner),
                    "",
                    &context,
                    &mut visit,
                    0,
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

    /// The fields of the object at `object` (of the class `info` names):
    /// only those `own` declares when given, else all of its classes'.
    #[allow(clippy::too_many_arguments)]
    fn walk_object(
        &self,
        memory: &impl MemorySource,
        object: usize,
        info: usize,
        own: Option<&str>,
        prefix: &str,
        context: &[String],
        visit: &mut Visit,
        depth: usize,
    ) {
        let Some(start) = fields_start(memory, info) else {
            return;
        };
        let Some(class) = self.class_of_info(info) else {
            return;
        };
        let fields: Vec<&Field> = match own {
            Some(owner) => self
                .types
                .get(owner)
                .map(|t| t.fields.iter().collect())
                .unwrap_or_default(),
            None => self
                .chain(class)
                .into_iter()
                .flat_map(|(_, t)| t.fields.iter())
                .collect(),
        };
        self.walk(
            memory,
            &fields,
            object + start,
            prefix,
            context,
            visit,
            depth,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        memory: &impl MemorySource,
        fields: &[&Field],
        base: usize,
        prefix: &str,
        context: &[String],
        visit: &mut Visit,
        depth: usize,
    ) {
        for field in fields {
            let Some(kind) = kind_of(&field.type_name) else {
                if depth >= MAX_DEPTH {
                    continue;
                }
                let mut deeper = context.to_vec();
                deeper.push(plain_name(&field.name).to_string());
                if let Some(first) =
                    self.first_element(memory, base + field.offset, &field.type_name)
                    && visit.seen.insert(first)
                    && let Ok(info) = read_ptr(memory, first)
                    && let Some(class) = self.class_of_info(info)
                {
                    // The first of a list, like the player in a list of players.
                    deeper.push(class.to_string());
                    let path = format!("{prefix}{}[0].", field.name);
                    self.walk_object(memory, first, info, None, &path, &deeper, visit, depth + 1);
                    continue;
                }
                let path = format!("{prefix}{}.", field.name);
                if self.is_value_type(&field.type_name) {
                    // A struct held in place, like a health struct.
                    if let Some(inner) = self.types.get(&field.type_name)
                        && !inner.fields.is_empty()
                    {
                        let inner: Vec<&Field> = inner.fields.iter().collect();
                        self.walk(
                            memory,
                            &inner,
                            base + field.offset,
                            &path,
                            &deeper,
                            visit,
                            depth + 1,
                        );
                    }
                } else if self.is_reference(&field.type_name)
                    && let Ok(target) = read_ptr(memory, base + field.offset)
                    && unreal::looks_like_pointer(target)
                    && visit.seen.insert(target)
                    && let Ok(info) = read_ptr(memory, target)
                    && let Some(class) = self.class_of_info(info)
                {
                    // An object it holds, like the player's hit points.
                    deeper.push(class.to_string());
                    self.walk_object(memory, target, info, None, &path, &deeper, visit, depth + 1);
                }
                continue;
            };
            let names: Vec<&str> = context.iter().map(String::as_str).collect();
            let Some(name_match) = value_names::classify(
                plain_name(&field.name),
                &names,
                matches!(kind, Kind::Bool { .. }),
            ) else {
                continue;
            };
            if visit.items_only && !ITEM_KINDS.contains(&name_match.kind.as_str()) {
                continue;
            }
            let place = Place {
                object: base,
                object_class: 0,
                address: base + field.offset,
                kind,
            };
            let candidate = Candidate {
                class: visit.offer.to_string(),
                path: format!("{prefix}{}", field.name),
                kind: name_match.kind,
                score: name_match.score,
                max: name_match.max,
                value_kind: kind,
                value: unreal::read_value(memory, &place).ok(),
                count: visit.count,
                label: None,
            };
            let key = (candidate.class.clone(), candidate.path.clone());
            if visit
                .found
                .get(&key)
                .is_none_or(|old| old.score < candidate.score)
            {
                visit.found.insert(key, candidate);
            }
        }
    }

    /// Where `path` is in every live object of `class` or a class that
    /// extends it. Looks through the heap when the last look did not find
    /// them (see [`ReGame::live`]).
    pub fn places(
        &self,
        memory: &impl MemorySource,
        class: &str,
        path: &str,
    ) -> Result<Vec<Place>> {
        self.places_from(memory, class, path, true)
    }

    /// Where `path` is in the objects of `class` (or a class that extends
    /// it) that the last look found and that are still there, without
    /// looking again: for a check made often.
    pub fn known_places(
        &self,
        memory: &impl MemorySource,
        class: &str,
        path: &str,
    ) -> Result<Vec<Place>> {
        self.places_from(memory, class, path, false)
    }

    fn places_from(
        &self,
        memory: &impl MemorySource,
        class: &str,
        path: &str,
        may_look: bool,
    ) -> Result<Vec<Place>> {
        if !self.types.contains_key(class) {
            return Err(Error::UnrealPath {
                reason: format!(
                    "The game has no class called {class}. The cheat may need an update for this version of the game."
                ),
            });
        }
        let family = self.family(class);
        let infos: HashSet<usize> = family.keys().copied().collect();
        let live = self.live(memory, &infos, may_look)?;
        let mut places = Vec::new();
        let mut last_error = None;
        for (info, (_, objects)) in live {
            for object in objects {
                match self.reach(memory, object, info, path) {
                    Ok(place) => places.push(place),
                    Err(e) => last_error = Some(e),
                }
            }
        }
        if places.is_empty() {
            return Err(last_error.unwrap_or(Error::UnrealPath {
                reason:
                    "Nothing in the game has this value right now. Try again in the game world."
                        .into(),
            }));
        }
        Ok(places)
    }

    /// Follows `path` from the object at `object`, through structs held in
    /// place and objects held by reference, to the value.
    fn reach(
        &self,
        memory: &impl MemorySource,
        object: usize,
        info: usize,
        path: &str,
    ) -> Result<Place> {
        let gone = || Error::UnrealPath {
            reason: "The object holding this value is not there right now.".into(),
        };
        let (mut object, mut info) = (object, info);
        let mut class = self.class_of_info(info).ok_or_else(gone)?.to_string();
        let mut base = object + fields_start(memory, info).ok_or_else(gone)?;
        let mut fields: Vec<&Field> = self
            .chain(&class)
            .into_iter()
            .flat_map(|(_, t)| t.fields.iter())
            .collect();
        let parts: Vec<&str> = path.split('.').collect();
        for (i, part) in parts.iter().enumerate() {
            let (name, first) = match part.strip_suffix("[0]") {
                Some(name) => (name, true),
                None => (*part, false),
            };
            let field = fields
                .iter()
                .find(|f| f.name == name)
                .copied()
                .ok_or_else(|| Error::UnrealPath {
                    reason: format!("{class} has no field called {name} here."),
                })?;
            if i + 1 == parts.len() {
                let kind = kind_of(&field.type_name)
                    .filter(|_| !first)
                    .ok_or_else(|| Error::UnrealPath {
                        reason: format!("{part} is not a number or a bool."),
                    })?;
                return Ok(Place {
                    object,
                    object_class: info,
                    address: base + field.offset,
                    kind,
                });
            }
            if first {
                let target = self
                    .first_element(memory, base + field.offset, &field.type_name)
                    .ok_or_else(gone)?;
                object = target;
                info = read_ptr(memory, target)?;
                class = self.class_of_info(info).ok_or_else(gone)?.to_string();
                base = object + fields_start(memory, info).ok_or_else(gone)?;
                fields = self
                    .chain(&class)
                    .into_iter()
                    .flat_map(|(_, t)| t.fields.iter())
                    .collect();
                continue;
            }
            if self.is_value_type(&field.type_name) {
                base += field.offset;
                class = field.type_name.clone();
                fields = self
                    .types
                    .get(&class)
                    .map(|t| t.fields.iter().collect())
                    .unwrap_or_default();
            } else {
                let target = read_ptr(memory, base + field.offset)?;
                if !unreal::looks_like_pointer(target) {
                    return Err(gone());
                }
                object = target;
                info = read_ptr(memory, target)?;
                class = self.class_of_info(info).ok_or_else(gone)?.to_string();
                base = object + fields_start(memory, info).ok_or_else(gone)?;
                fields = self
                    .chain(&class)
                    .into_iter()
                    .flat_map(|(_, t)| t.fields.iter())
                    .collect();
            }
        }
        Err(Error::UnrealPath {
            reason: "The path is empty.".into(),
        })
    }

    /// The offset (from where the object's fields start) and type of
    /// `path` in an object of `class`.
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
            if !self.is_value_type(&field.type_name) {
                return Err(Error::UnrealPath {
                    reason: format!("{part} is not held in {class} itself."),
                });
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

/// One Find values pass over a class's objects.
struct Visit<'a> {
    offer: &'a str,
    count: usize,
    found: &'a mut HashMap<(String, String), Candidate>,
    /// Objects already read, so held objects that point back are read once.
    seen: HashSet<usize>,
    /// Only values each item has (ammo, wear): the class has many objects.
    items_only: bool,
}

/// A field's name without the compiler's wrapping: `<Hp>k__BackingField`
/// is `Hp`.
fn plain_name(name: &str) -> &str {
    if let Some(rest) = name.strip_prefix('<')
        && let Some(end) = rest.find('>')
    {
        return &rest[..end];
    }
    name
}

fn kind_of(type_name: &str) -> Option<Kind> {
    Some(match type_name {
        "System.Single" => Kind::F32,
        "System.Double" => Kind::F64,
        "System.Int32" | "System.UInt32" => Kind::I32,
        "System.Int64" | "System.UInt64" => Kind::I64,
        "System.Byte" | "System.SByte" => Kind::U8,
        "System.Boolean" => Kind::Bool { mask: 1 },
        _ => return None,
    })
}

/// Where an object's fields start: the engine keeps it just before the
/// class's object info.
fn fields_start(memory: &impl MemorySource, object_info: usize) -> Option<usize> {
    let start = read_u32(memory, object_info.checked_sub(8)?).ok()? as i32;
    (0..=0x100).contains(&start).then_some(start as usize)
}

/// How many of the first classes read cleanly under `variant`: their index
/// is their place in the array and their name is text.
fn score(memory: &impl MemorySource, tdb: usize, variant: Variant) -> usize {
    let Ok(count) = read_u32(memory, tdb + variant.count_at) else {
        return 0;
    };
    let count = count as usize;
    if !(16..=MAX_TYPES).contains(&count) {
        return 0;
    }
    let Ok(tables) = Tables::read(memory, tdb, variant) else {
        return 0;
    };
    let sample = count.min(SAMPLE);
    let Some(bytes) = read_bytes(memory, tables.types, sample * variant.stride) else {
        return 0;
    };
    let mut good = 0;
    for i in 0..sample {
        let raw = tables.raw_type(&bytes[i * variant.stride..(i + 1) * variant.stride]);
        if raw.index != i {
            continue;
        }
        if let Some((name, _)) = tables.type_names(memory, raw.impl_index)
            && !name.is_empty()
        {
            good += 1;
        }
    }
    good
}

/// The TDB's arrays under one layout.
struct Tables {
    variant: Variant,
    types: usize,
    impls: usize,
    fields: usize,
    field_impls: usize,
    strings: Strings,
}

impl Tables {
    fn read(memory: &impl MemorySource, tdb: usize, variant: Variant) -> Result<Self> {
        let p = |i: usize| read_ptr(memory, tdb + variant.pointers_at + i * 8);
        let tables = Tables {
            variant,
            types: p(1)?,
            impls: p(2)?,
            fields: p(5)?,
            field_impls: p(6)?,
            strings: Strings::new(p(variant.strings_index)?),
        };
        let ok = [
            tables.types,
            tables.impls,
            tables.fields,
            tables.field_impls,
            tables.strings.base,
        ]
        .iter()
        .all(|&a| unreal::looks_like_pointer(a));
        if ok {
            Ok(tables)
        } else {
            Err(Error::UnrealNotFound {
                what: "RE Engine type database",
            })
        }
    }

    fn raw_type(&self, b: &[u8]) -> RawType {
        let w0 = u64_at(b, 0);
        let w1 = u64_at(b, 8);
        match self.variant.types {
            TypeLayout::V69 => RawType {
                index: bits(w0, 0, 18),
                parent: bits(w0, 18, 18),
                declaring: bits(w0, 36, 18),
                impl_index: bits(w1, 36, 18),
                member_field: u32_at(b, 0x2C) as usize,
                object_info: u64_at(b, 0x48) as usize,
            },
            TypeLayout::V71 | TypeLayout::V74 => {
                let field_bits = if self.variant.types == TypeLayout::V71 {
                    19
                } else {
                    20
                };
                RawType {
                    index: bits(w0, 0, 19),
                    parent: bits(w0, 19, 19),
                    declaring: bits(w0, 38, 19),
                    impl_index: bits(w1, 38, 18),
                    member_field: bits(u64_at(b, 0x20), 44, field_bits),
                    object_info: u64_at(b, 0x40) as usize,
                }
            }
        }
    }

    /// A type's name and namespace, from its impl entry.
    fn type_names(
        &self,
        memory: &impl MemorySource,
        impl_index: usize,
    ) -> Option<(String, String)> {
        let mut b = [0u8; 8];
        memory
            .read_into(self.impls + impl_index * 0x30, &mut b)
            .ok()?;
        self.names_in(memory, &b)
    }

    /// The name and namespace an impl entry (its first 8 bytes) points to.
    fn names_in(&self, memory: &impl MemorySource, b: &[u8]) -> Option<(String, String)> {
        let (name, space) = if self.variant.packed_names {
            let v = u64_at(b, 0);
            (bits(v, 0, 28), bits(v, 28, 28))
        } else {
            (u32_at(b, 0) as usize, u32_at(b, 4) as usize)
        };
        Some((
            self.strings.get(memory, name)?,
            self.strings.get(memory, space)?,
        ))
    }

    fn field_count(&self, impl_bytes: &[u8]) -> usize {
        match self.variant.types {
            TypeLayout::V69 => u32_at(impl_bytes, 0x14) as usize,
            _ => bits(u64_at(impl_bytes, 0x10), 33, 24),
        }
    }

    /// Every class, by its full name, and every class's object info with
    /// its name (classes made from one generic class share a name).
    fn types(
        &self,
        memory: &impl MemorySource,
        count: usize,
    ) -> (HashMap<String, Type>, Vec<(usize, String)>) {
        let stride = self.variant.stride;
        let raws: Vec<RawType> = read_bytes(memory, self.types, count * stride)
            .map(|b| b.chunks_exact(stride).map(|c| self.raw_type(c)).collect())
            .unwrap_or_default();
        // The impl entries (name, namespace, field count).
        let impl_count = raws.iter().map(|r| r.impl_index + 1).max().unwrap_or(0);
        let impls = read_bytes(memory, self.impls, impl_count * 0x30).unwrap_or_default();
        let impl_at = |i: usize| impls.get(i * 0x30..(i + 1) * 0x30);

        // Names, with the classes they are declared in.
        let short: Vec<Option<(String, String)>> = raws
            .iter()
            .map(|r| match impl_at(r.impl_index) {
                Some(b) => self.names_in(memory, b),
                None => self.type_names(memory, r.impl_index),
            })
            .collect();
        let mut full: Vec<Option<String>> = vec![None; raws.len()];
        for i in 0..raws.len() {
            full_name(i, &raws, &short, &mut full, 0);
        }

        // Fields: each class's own run in the field array.
        let runs: Vec<(usize, usize)> = raws
            .iter()
            .map(|r| {
                let n = impl_at(r.impl_index).map_or(0, |b| self.field_count(b));
                (r.member_field, n)
            })
            .collect();
        let field_count = runs
            .iter()
            .filter(|(_, n)| *n > 0 && *n < 4096)
            .map(|(s, n)| s + n)
            .max()
            .unwrap_or(0)
            .min(MAX_FIELDS);
        let field_bytes = read_bytes(memory, self.fields, field_count * 8).unwrap_or_default();
        let field_impl_ids: Vec<usize> = field_bytes
            .chunks_exact(8)
            .map(|c| self.field_impl_id(u64_at(c, 0)))
            .collect();
        let field_impl_count = field_impl_ids.iter().map(|i| i + 1).max().unwrap_or(0);
        let field_impls =
            read_bytes(memory, self.field_impls, field_impl_count * 12).unwrap_or_default();

        let mut out = HashMap::new();
        let mut infos = Vec::new();
        for (i, raw) in raws.iter().enumerate() {
            let Some(name) = full[i].clone() else {
                continue;
            };
            let parent = (raw.parent != 0 && raw.parent != i)
                .then(|| full.get(raw.parent).cloned().flatten())
                .flatten();
            let (start, n) = runs[i];
            let mut fields = Vec::new();
            if n < 4096 {
                for k in start..start + n {
                    let Some(entry) = field_bytes.get(k * 8..k * 8 + 8) else {
                        break;
                    };
                    let w = u64_at(entry, 0);
                    let impl_id = self.field_impl_id(w);
                    let Some(fi) = field_impls.get(impl_id * 12..impl_id * 12 + 12) else {
                        continue;
                    };
                    let Some(field) = self.field(memory, w, fi, &full) else {
                        continue;
                    };
                    fields.push(field);
                }
            }
            if raw.object_info != 0 {
                infos.push((raw.object_info, name.clone()));
            }
            // Generic classes made for each type they hold (List`1 of
            // players, of enemies) share a name: keep one that has fields.
            let entry = out.entry(name).or_insert(Type {
                parent: parent.clone(),
                fields: Vec::new(),
                object_info: raw.object_info,
            });
            if entry.fields.is_empty() && !fields.is_empty() {
                entry.fields = fields;
                if entry.parent.is_none() {
                    entry.parent = parent;
                }
            }
        }
        (out, infos)
    }

    fn field_impl_id(&self, w: u64) -> usize {
        match self.variant.types {
            TypeLayout::V69 => bits(w, 18, 20),
            _ => bits(w, 19, 19),
        }
    }

    /// An instance field (statics and constants are left out).
    fn field(
        &self,
        memory: &impl MemorySource,
        w: u64,
        fi: &[u8],
        full: &[Option<String>],
    ) -> Option<Field> {
        let raw_flags = u16::from_le_bytes([fi[2], fi[3]]);
        let (flags, offset, type_id, name) = match self.variant.types {
            TypeLayout::V69 => (
                raw_flags,
                bits(w, 38, 26),
                u32_at(fi, 4) as usize & ((1 << 18) - 1),
                u32_at(fi, 8) as usize & ((1 << 30) - 1),
            ),
            _ => (
                raw_flags >> 1,
                u32_at(fi, 4) as usize & ((1 << 26) - 1),
                bits(w, 38, 19),
                u32_at(fi, 8) as usize & ((1 << 28) - 1),
            ),
        };
        if flags & (FIELD_STATIC | FIELD_LITERAL) != 0 {
            return None;
        }
        Some(Field {
            name: self.strings.get(memory, name)?,
            offset,
            type_name: full.get(type_id).cloned().flatten()?,
        })
    }
}

/// `Namespace.Name`, or `Outer.Name` for a class declared in another.
fn full_name(
    i: usize,
    raws: &[RawType],
    short: &[Option<(String, String)>],
    full: &mut [Option<String>],
    depth: usize,
) -> Option<String> {
    if let Some(done) = &full[i] {
        return Some(done.clone());
    }
    let (name, space) = short.get(i)?.clone()?;
    if name.is_empty() {
        return None;
    }
    let declaring = raws[i].declaring;
    let outer = if declaring != 0 && declaring != i && declaring < raws.len() && depth < 8 {
        full_name(declaring, raws, short, full, depth + 1)
    } else {
        None
    };
    let text = match outer {
        Some(outer) => format!("{outer}.{name}"),
        None if space.is_empty() => name,
        None => format!("{space}.{name}"),
    };
    full[i] = Some(text.clone());
    Some(text)
}

/// The TDB's string pool, read a page at a time.
struct Strings {
    base: usize,
    pages: RefCell<HashMap<usize, Option<Vec<u8>>>>,
}

impl Strings {
    const PAGE: usize = 0x10000;

    fn new(base: usize) -> Self {
        Strings {
            base,
            pages: RefCell::new(HashMap::new()),
        }
    }

    fn byte(&self, memory: &impl MemorySource, at: usize) -> Option<u8> {
        let page = at / Self::PAGE;
        let mut pages = self.pages.borrow_mut();
        let bytes = pages.entry(page).or_insert_with(|| {
            let mut b = vec![0u8; Self::PAGE];
            match memory.read_into(self.base + page * Self::PAGE, &mut b) {
                Ok(()) => Some(b),
                // The pool's end: read what there is.
                Err(_) => read_bytes(memory, self.base + page * Self::PAGE, 0x1000).map(|mut b| {
                    b.resize(Self::PAGE, 0);
                    b
                }),
            }
        });
        bytes.as_ref().map(|b| b[at % Self::PAGE])
    }

    /// The text at `offset`: printable, at most 255 bytes.
    fn get(&self, memory: &impl MemorySource, offset: usize) -> Option<String> {
        let mut out = Vec::new();
        for i in 0..256 {
            let c = self.byte(memory, offset + i)?;
            if c == 0 {
                return String::from_utf8(out).ok();
            }
            if !(0x20..0x7F).contains(&c) {
                return None;
            }
            out.push(c);
        }
        None
    }
}

fn bits(v: u64, from: u32, len: u32) -> usize {
    ((v >> from) & ((1u64 << len) - 1)) as usize
}

/// `len` bytes at `address`, a piece at a time; unreadable pieces are zeros
/// unless nothing could be read.
fn read_bytes(memory: &impl MemorySource, address: usize, len: usize) -> Option<Vec<u8>> {
    const PIECE: usize = 1 << 20;
    let mut out = vec![0u8; len];
    let mut any = len == 0;
    let mut at = 0;
    while at < len {
        let n = (len - at).min(PIECE);
        if memory.read_into(address + at, &mut out[at..at + n]).is_ok() {
            any = true;
        } else {
            // Byte pages at the end of what is mapped.
            let mut page = at;
            while page < at + n {
                let m = (at + n - page).min(0x1000);
                if memory
                    .read_into(address + page, &mut out[page..page + m])
                    .is_ok()
                {
                    any = true;
                }
                page += m;
            }
        }
        at += n;
    }
    any.then_some(out)
}

/// `mutex`, also after a thread that held it panicked: what it guards is
/// whole either way.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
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

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Region;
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

    const DATA: usize = 0x2_0000_0000;
    const HEAP: usize = 0x3_0000_0000;

    struct Ty {
        name: &'static str,
        space: &'static str,
        parent: usize,
        declaring: usize,
        /// (name, type index, offset, flags)
        fields: Vec<(&'static str, usize, usize, u16)>,
        object_info: usize,
    }

    fn ty(name: &'static str, space: &'static str, parent: usize) -> Ty {
        Ty {
            name,
            space,
            parent,
            declaring: 0,
            fields: Vec::new(),
            object_info: 0,
        }
    }

    struct Builder {
        bytes: Vec<u8>,
        cursor: usize,
    }

    impl Builder {
        fn put(&mut self, data: &[u8]) -> usize {
            let at = self.cursor;
            self.bytes[at..at + data.len()].copy_from_slice(data);
            self.cursor = (at + data.len() + 15) & !15;
            DATA + at
        }
    }

    fn set(bytes: &mut [u8], at: usize, data: &[u8]) {
        bytes[at..at + data.len()].copy_from_slice(data);
    }

    /// A game whose TDB is in `variant`'s layout, with a player manager
    /// (money 52000, health 80 of 100) and an enemy manager.
    fn fake_game(variant: Variant, version: u32) -> (Game, usize) {
        // Object infos, in the heap, with where fields start just before.
        let mut heap = vec![0u8; 0x4000];
        let player_info = HEAP + 0x100;
        let enemy_info = HEAP + 0x200;
        set(&mut heap, 0xF8, &0x10i32.to_le_bytes());
        set(&mut heap, 0x1F8, &0x10i32.to_le_bytes());
        set(&mut heap, 0x2F8, &0x10i32.to_le_bytes());

        let mut types = vec![
            ty("Object", "System", 0),                     // 0
            ty("ValueType", "System", 0),                  // 1
            ty("Single", "System", 1),                     // 2
            ty("Int32", "System", 1),                      // 3
            ty("Boolean", "System", 1),                    // 4
            ty("HitPoint", "app", 1),                      // 5
            ty("CharacterBase", "app", 0),                 // 6
            ty("PlayerManager", "app", 6),                 // 7
            ty("EnemyManager", "app", 6),                  // 8
            ty("Settings", "", 0),                         // 9
            ty("LifeObject", "app", 0),                    // 10
            ty("List`1", "System.Collections.Generic", 0), // 11
            ty("LifeObject[]", "app", 0),                  // 12
            // The list made for life objects: same name, its own object info.
            ty("List`1", "System.Collections.Generic", 0), // 13
        ];
        types[11].fields = vec![("_items", 12, 0, 0), ("_size", 3, 8, 0)];
        types[13].object_info = HEAP + 0x400;
        types[5].fields = vec![("_CurrentHp", 2, 0, 0), ("_MaxHp", 2, 4, 0)];
        types[6].fields = vec![("_Flags", 3, 0, 0)];
        types[7].fields = vec![
            ("<Money>k__BackingField", 3, 0x10, 0),
            ("_HitPoint", 5, 0x18, 0),
            ("_IsInvincible", 4, 0x20, 0),
            ("_Instance", 7, 0, FIELD_STATIC),
            ("_Life", 10, 0x28, 0),
            ("_PlayerList", 11, 0x30, 0),
        ];
        types[10].fields = vec![("<CurrentHealth>k__BackingField", 2, 0, 0)];
        types[10].object_info = HEAP + 0x300;
        types[7].object_info = player_info;
        types[8].fields = vec![("<Money>k__BackingField", 3, 0x10, 0)];
        types[8].object_info = enemy_info;
        types[9].declaring = 7;
        const FILLER: [&str; 12] = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L"];
        for name in FILLER {
            types.push(ty(name, "app.filler", 0));
        }
        // A class with no objects right now.
        let mut bullet = ty("Bullet", "app", 0);
        bullet.fields = vec![("_Damage", 2, 0, 0)];
        bullet.object_info = HEAP + 0x500;
        types.push(bullet);

        let mut b = Builder {
            bytes: vec![0u8; 0x10000],
            cursor: 0x400,
        };
        // Strings.
        let mut pool = vec![0u8];
        let mut text = |s: &str| {
            if s.is_empty() {
                return 0;
            }
            let at = pool.len();
            pool.extend_from_slice(s.as_bytes());
            pool.push(0);
            at
        };
        let names: Vec<(usize, usize)> = types
            .iter()
            .map(|t| (text(t.name), text(t.space)))
            .collect();
        let field_names: Vec<Vec<usize>> = types
            .iter()
            .map(|t| t.fields.iter().map(|f| text(f.0)).collect())
            .collect();
        let pool_at = b.put(&pool);

        // Impls, fields and field impls.
        let v69 = variant.types == TypeLayout::V69;
        let mut impls = vec![0u8; types.len() * 0x30];
        let mut fields = Vec::new();
        let mut field_impls = Vec::new();
        let mut member_field = Vec::new();
        for (i, t) in types.iter().enumerate() {
            let e = &mut impls[i * 0x30..(i + 1) * 0x30];
            let (name, space) = names[i];
            if variant.packed_names {
                set(
                    e,
                    0,
                    &((name as u64) | ((space as u64) << 28)).to_le_bytes(),
                );
            } else {
                set(e, 0, &(name as u32).to_le_bytes());
                set(e, 4, &(space as u32).to_le_bytes());
            }
            if v69 {
                set(e, 0x14, &(t.fields.len() as u32).to_le_bytes());
            } else {
                set(e, 0x10, &((t.fields.len() as u64) << 33).to_le_bytes());
            }
            member_field.push(fields.len() / 8);
            for (k, (_, type_id, offset, flags)) in t.fields.iter().enumerate() {
                let impl_id = field_impls.len() / 12;
                let mut fi = [0u8; 12];
                let w: u64 = if v69 {
                    set(&mut fi, 2, &flags.to_le_bytes());
                    set(&mut fi, 4, &(*type_id as u32).to_le_bytes());
                    (impl_id as u64) << 18 | (*offset as u64) << 38
                } else {
                    set(&mut fi, 2, &(flags << 1).to_le_bytes());
                    set(&mut fi, 4, &(*offset as u32).to_le_bytes());
                    (impl_id as u64) << 19 | (*type_id as u64) << 38
                };
                set(&mut fi, 8, &(field_names[i][k] as u32).to_le_bytes());
                fields.extend_from_slice(&w.to_le_bytes());
                field_impls.extend_from_slice(&fi);
            }
        }
        let impls_at = b.put(&impls);
        let fields_at = b.put(&fields);
        let field_impls_at = b.put(&field_impls);

        // Type definitions.
        let stride = variant.stride;
        let mut defs = vec![0u8; types.len() * stride];
        for (i, t) in types.iter().enumerate() {
            let d = &mut defs[i * stride..(i + 1) * stride];
            if v69 {
                let w0 = i as u64 | (t.parent as u64) << 18 | (t.declaring as u64) << 36;
                set(d, 0, &w0.to_le_bytes());
                set(d, 8, &((i as u64) << 36).to_le_bytes());
                set(d, 0x2C, &(member_field[i] as u32).to_le_bytes());
                set(d, 0x48, &(t.object_info as u64).to_le_bytes());
            } else {
                let w0 = i as u64 | (t.parent as u64) << 19 | (t.declaring as u64) << 38;
                set(d, 0, &w0.to_le_bytes());
                set(d, 8, &((i as u64) << 38).to_le_bytes());
                set(d, 0x20, &((member_field[i] as u64) << 44).to_le_bytes());
                set(d, 0x40, &(t.object_info as u64).to_le_bytes());
            }
        }
        let defs_at = b.put(&defs);

        // The header, at the start.
        let mut header = vec![0u8; 0x100];
        set(&mut header, 0, &MAGIC.to_le_bytes());
        set(&mut header, 4, &version.to_le_bytes());
        set(
            &mut header,
            variant.count_at,
            &(types.len() as u32).to_le_bytes(),
        );
        let p = variant.pointers_at;
        for (i, at) in [
            (0, DATA + 0x200),
            (1, defs_at),
            (2, impls_at),
            (5, fields_at),
            (6, field_impls_at),
            (variant.strings_index, pool_at),
        ] {
            set(&mut header, p + i * 8, &(at as u64).to_le_bytes());
        }
        set(&mut b.bytes, 0x100, &header);
        let mut bytes = b.bytes;

        // Objects: the player's fields start 0x10 in.
        let player_at = HEAP + 0x1000;
        set(&mut heap, 0x1000, &(player_info as u64).to_le_bytes());
        set(&mut heap, 0x1020, &52000i32.to_le_bytes());
        set(&mut heap, 0x1028, &80f32.to_le_bytes());
        set(&mut heap, 0x102C, &100f32.to_le_bytes());
        // The player's life object, held by reference.
        set(&mut heap, 0x1038, &((HEAP + 0x3000) as u64).to_le_bytes());
        set(&mut heap, 0x3000, &((HEAP + 0x300) as u64).to_le_bytes());
        set(&mut heap, 0x3010, &65f32.to_le_bytes());
        // A list of one life object: the list, its array (room for 2), the object.
        set(&mut heap, 0x3F8, &0x10i32.to_le_bytes());
        set(&mut heap, 0x1040, &((HEAP + 0x3400) as u64).to_le_bytes());
        set(&mut heap, 0x3400, &((HEAP + 0x400) as u64).to_le_bytes());
        set(&mut heap, 0x3410, &((HEAP + 0x3600) as u64).to_le_bytes());
        set(&mut heap, 0x3418, &1i32.to_le_bytes());
        set(&mut heap, 0x3618, &2i32.to_le_bytes());
        set(&mut heap, 0x3620, &((HEAP + 0x3800) as u64).to_le_bytes());
        set(&mut heap, 0x3800, &((HEAP + 0x300) as u64).to_le_bytes());
        set(&mut heap, 0x3810, &42f32.to_le_bytes());
        set(&mut heap, 0x2000, &(enemy_info as u64).to_le_bytes());
        set(&mut heap, 0x2020, &7i32.to_le_bytes());
        // Something that looks like a TDB but is not.
        set(&mut bytes, 0x10, &MAGIC.to_le_bytes());
        set(&mut bytes, 0x14, &70u32.to_le_bytes());

        let region = |base, size| Region {
            base,
            size,
            writable: true,
            executable: false,
            kind: RegionKind::Private,
        };
        let game = Game {
            regions: vec![
                (region(DATA, bytes.len()), bytes),
                (region(HEAP, heap.len()), heap),
            ],
        };
        (game, player_at)
    }

    fn check(variant: Variant, version: u32) {
        let (game, player_at) = fake_game(variant, version);
        let re = ReGame::locate(&game).unwrap();
        assert_eq!(re.variant, variant, "version {version}");
        assert_eq!(
            re.types["app.PlayerManager"].parent.as_deref(),
            Some("app.CharacterBase")
        );
        assert!(re.types.contains_key("app.PlayerManager.Settings"));
        assert_eq!(
            re.resolve("app.PlayerManager", "_HitPoint._MaxHp").unwrap(),
            (0x1C, Kind::F32)
        );
        assert_eq!(
            re.resolve("app.PlayerManager", "_Flags").unwrap(),
            (0, Kind::I32)
        );
        assert!(re.resolve("app.PlayerManager", "_Instance").is_err());

        let found = re.discover(&game).unwrap();
        let get = |path: &str| {
            found
                .iter()
                .find(|c| c.class == "app.PlayerManager" && c.path == path)
                .unwrap_or_else(|| panic!("{path} in {found:#?}"))
        };
        let money = get("<Money>k__BackingField");
        assert_eq!(money.kind, "money");
        assert_eq!(money.value, Some(ModValue::Int(52000)));
        assert_eq!(
            get("_HitPoint._CurrentHp").value,
            Some(ModValue::Float(80.0))
        );
        assert!(!found.iter().any(|c| c.class.contains("Enemy")));
        // A list holds the game's objects, but is not the game's class.
        assert!(
            !found.iter().any(|c| c.class.starts_with("System.")),
            "{found:#?}"
        );
        let life = get("_Life.<CurrentHealth>k__BackingField");
        assert_eq!(life.value, Some(ModValue::Float(65.0)));
        let held = re
            .places(
                &game,
                "app.PlayerManager",
                "_Life.<CurrentHealth>k__BackingField",
            )
            .unwrap();
        assert_eq!(held[0].address, HEAP + 0x3010);
        assert_eq!(held[0].object_class, HEAP + 0x300);
        // The first object in a list.
        let listed = get("_PlayerList[0].<CurrentHealth>k__BackingField");
        assert_eq!(listed.value, Some(ModValue::Float(42.0)));
        let listed = re
            .places(
                &game,
                "app.PlayerManager",
                "_PlayerList[0].<CurrentHealth>k__BackingField",
            )
            .unwrap();
        assert_eq!(listed[0].address, HEAP + 0x3810);

        let places = re
            .places(&game, "app.PlayerManager", "<Money>k__BackingField")
            .unwrap();
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].address, player_at + 0x20);
        assert_eq!(places[0].object_class, HEAP + 0x100);
        // Classes that extend CharacterBase: both managers.
        assert_eq!(
            re.places(&game, "app.CharacterBase", "_Flags")
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn reads_every_known_layout() {
        for variant in VARIANTS {
            check(variant, variant.version);
        }
    }

    #[test]
    fn finds_the_layout_when_the_version_does_not_say() {
        // A newer game with the 71 layout under a version Zazam has not seen.
        check(VARIANTS[2], 72);
    }

    /// A game that counts the looks through its heap: each lists its
    /// memory once, which takes `slow`.
    struct Counting<'a> {
        game: &'a Game,
        listed: AtomicUsize,
        slow: Duration,
    }

    impl Counting<'_> {
        fn looks(&self) -> usize {
            self.listed.load(Ordering::SeqCst)
        }
    }

    impl MemorySource for Counting<'_> {
        fn regions(&self) -> Result<Vec<Region>> {
            self.listed.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.slow);
            self.game.regions()
        }
        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            self.game.read_into(addr, buf)
        }
    }

    const MONEY: (&str, &str) = ("app.PlayerManager", "<Money>k__BackingField");
    const BULLET: (&str, &str) = ("app.Bullet", "_Damage");

    #[test]
    fn looks_through_the_heap_once_for_cheats_switched_on_one_after_another() {
        let (game, player_at) = fake_game(VARIANTS[2], 71);
        let memory = Counting {
            game: &game,
            listed: AtomicUsize::new(0),
            slow: Duration::ZERO,
        };
        let re = ReGame::locate(&memory).unwrap();
        let start = memory.looks();
        // Before any look, a check made often finds nothing and does not look.
        assert!(re.known_places(&memory, MONEY.0, MONEY.1).is_err());
        assert_eq!(memory.looks(), start);
        assert_eq!(re.looks(), 0);

        // Right after connecting: one look, made on its own.
        assert!(re.refresh(&memory, Pace::Background).unwrap());
        assert!(!re.refresh(&memory, Pace::Background).unwrap());
        assert_eq!(re.looks(), 1);
        assert!(re.last_look_took().is_some());
        // Every cheat and Find values use it.
        let money = re.places(&memory, MONEY.0, MONEY.1).unwrap();
        assert_eq!(money[0].address, player_at + 0x20);
        re.places(&memory, "app.PlayerManager", "_HitPoint._CurrentHp")
            .unwrap();
        re.known_places(&memory, MONEY.0, MONEY.1).unwrap();
        assert!(!re.discover(&memory).unwrap().is_empty());
        assert_eq!(memory.looks(), start + 1);
        // A class with no objects: the look a moment ago did not find any,
        // so asking again does not look again.
        assert!(re.places(&memory, BULLET.0, BULLET.1).is_err());
        assert!(re.places(&memory, BULLET.0, BULLET.1).is_err());
        assert_eq!(memory.looks(), start + 1);

        // Later: objects the old look found and that are still there are
        // used at once, and what is missing is looked for once.
        re.age(LOOK_AGAIN + Duration::from_secs(1));
        assert_eq!(re.places(&memory, MONEY.0, MONEY.1).unwrap(), money);
        assert_eq!(memory.looks(), start + 1);
        assert!(re.known_places(&memory, BULLET.0, BULLET.1).is_err());
        assert_eq!(memory.looks(), start + 1);
        assert!(re.places(&memory, BULLET.0, BULLET.1).is_err());
        assert!(re.places(&memory, BULLET.0, BULLET.1).is_err());
        assert_eq!(memory.looks(), start + 2);
        assert_eq!(re.looks(), 2);
        // Find values looks again when the last look is not new.
        re.age(LOOK_AGAIN + Duration::from_secs(1));
        re.discover(&memory).unwrap();
        assert_eq!(memory.looks(), start + 3);
    }

    #[test]
    fn a_cheat_switched_on_while_a_look_runs_waits_for_it() {
        let (game, player_at) = fake_game(VARIANTS[2], 71);
        let memory = Counting {
            game: &game,
            listed: AtomicUsize::new(0),
            slow: Duration::from_millis(500),
        };
        let re = ReGame::locate(&memory).unwrap();
        let start = memory.looks();
        std::thread::scope(|scope| {
            let warm = scope.spawn(|| re.refresh(&memory, Pace::Background).unwrap());
            // Wait until the look has started (it lists the memory first).
            let deadline = Instant::now() + Duration::from_secs(10);
            while memory.looks() == start {
                assert!(Instant::now() < deadline, "the look did not start");
                std::thread::sleep(Duration::from_millis(1));
            }
            // None of these looks again: they use the look that was running.
            let money = re.places(&memory, MONEY.0, MONEY.1).unwrap();
            assert_eq!(money[0].address, player_at + 0x20);
            assert!(re.places(&memory, BULLET.0, BULLET.1).is_err());
            assert!(!re.discover(&memory).unwrap().is_empty());
            assert!(warm.join().unwrap());
        });
        assert_eq!(memory.looks(), start + 1);
        assert!(!re.is_looking());
    }
}

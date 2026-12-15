//! Unity IL2CPP games, read from outside: no BepInEx and no Set up.
//!
//! IL2CPP keeps a C struct for every class the game has used
//! (`Il2CppClass`): its name and namespace, the assembly it came from, its
//! outer class, its parent, its fields and the storage of its static fields.
//! Each one also points to itself (`klass`, so it can pass for a Mono
//! vtable), which is how they are found in the game's memory without knowing
//! its Unity version. Where the parent, the fields and the statics are is
//! measured on the game's own classes (Unity 6 moved the statics); a field
//! (`FieldInfo`) keeps its name, type, class and offset in the same places
//! from Unity 2018 to Unity 6.
//!
//! An object starts with its class and a lock word that is almost always
//! empty, on 16 bytes (the garbage collector's unit). The runtime's own
//! tables hold class pointers too, so an object is taken only when what is
//! around it reads like one: a Unity object has its native object (a
//! destroyed one has none), and any other object must be held by something
//! (another object, a static or a thread's stack), which no table entry is.
//! Zazam writes only to objects that pass.
//!
//! Classes are named as the Zazam plugin names them: the full name
//! (`Game.Player`, nested classes with `.`) or the short one when it finds
//! only that class, and fields as BepInEx's generated classes name them
//! (`_Health_k__BackingField`), so a mod file works with the plugin and
//! without it.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::memory::{MemorySource, RegionKind};
use crate::rtti::{self, Pace};
use crate::unreal::{self, Candidate, Kind, Place};
use crate::value_names;
use crate::{Error, Result};

/// In a class: its assembly's image, its name and its namespace.
const IMAGE_AT: usize = 0x00;
const NAME_AT: usize = 0x10;
const NAMESPACE_AT: usize = 0x18;
/// Where a class may point to itself, after the parts that are always set.
const KLASS_FROM: usize = 0x60;
const KLASS_TO: usize = 0xA0;
/// A class is its own element and cast class from here on (after its
/// image, names and types).
const FIRST_SELF: usize = 0x20;
/// In an image: the assembly's name without `.dll`, and with it.
const IMAGE_SHORT_NAME_AT: usize = 0x08;
const IMAGE_NAME_AT: usize = 0x00;
/// In a field: its name, its type, its class and where it is.
const FIELD_NAME_AT: usize = 0x00;
const FIELD_TYPE_AT: usize = 0x08;
const FIELD_PARENT_AT: usize = 0x10;
const FIELD_OFFSET_AT: usize = 0x18;
/// Unity 2018.1 and 2018.2 have a longer `FieldInfo`.
const FIELD_SIZES: [usize; 2] = [0x20, 0x28];
/// In a type: the field's attributes and the kind of value.
const TYPE_ATTRS_AT: usize = 0x08;
const TYPE_KIND_AT: usize = 0x0A;
const FIELD_STATIC: u16 = 0x10;
const FIELD_LITERAL: u16 = 0x40;
/// A thread's own static: not in the class's statics.
const THREAD_STATIC: i32 = -1;
/// In an object: the class, the lock, then the fields.
const FIELDS_START: usize = 0x10;
/// Objects start on this many bytes (the garbage collector's unit).
const OBJECT_ALIGN: usize = 16;
/// A Unity object's native object, 0 once it is destroyed.
const CACHED_PTR: &str = "m_CachedPtr";
const UNITY_OBJECT: &str = "UnityEngine.Object";
/// How far into a class struct the runtime keeps pointers to classes.
const CLASS_SPAN: usize = 0x200;
/// An auto-property's field: `<Health>k__BackingField`.
const BACKING_FIELD: &str = ">k__BackingField";

/// Kinds of type (`Il2CppTypeEnum`).
const TYPE_BOOLEAN: u8 = 0x02;
const TYPE_CHAR: u8 = 0x03;
const TYPE_I1: u8 = 0x04;
const TYPE_U1: u8 = 0x05;
const TYPE_I2: u8 = 0x06;
const TYPE_U2: u8 = 0x07;
const TYPE_I4: u8 = 0x08;
const TYPE_U4: u8 = 0x09;
const TYPE_I8: u8 = 0x0A;
const TYPE_U8: u8 = 0x0B;
const TYPE_R4: u8 = 0x0C;
const TYPE_R8: u8 = 0x0D;
const TYPE_STRING: u8 = 0x0E;
/// A struct or an enum.
const TYPE_VALUETYPE: u8 = 0x11;
const TYPE_CLASS: u8 = 0x12;
const TYPE_ARRAY: u8 = 0x14;
const TYPE_GENERIC: u8 = 0x15;
const TYPE_OBJECT: u8 = 0x1C;
const TYPE_SZARRAY: u8 = 0x1D;

const MAX_FIELDS: usize = 4096;
const MAX_DEPTH: usize = 64;
/// What points to itself at one distance, at most, per thread: far more
/// than any game has classes.
const MAX_SELF_POINTERS: usize = 1 << 20;
/// How much of an object is read to see that it is one.
const MAX_SPAN: usize = 0x400;
/// References of an object checked to lead to objects.
const MAX_REFERENCES: usize = 8;
/// Classes with more live objects than this are scenery, not the player.
const MAX_INSTANCES: usize = 64;
/// Up to this many objects a class is still read for what every gun or
/// tool has its own of.
const MAX_ITEMS: usize = 1024;
const ITEM_KINDS: [&str; 2] = ["ammo", "durability"];
/// Classes whose objects Find values looks for, best first.
const MAX_CLASSES_TO_LIST: usize = 300;
const MAX_RESULTS: usize = 150;
const MAX_PLACES: usize = 256;
/// Objects kept per class in a look for Find values, to find a live one.
const KEEP: usize = 64;
/// Classes the layout is measured on.
const SAMPLE: usize = 2000;
/// Fewer classes than this: not an IL2CPP game, or not started yet.
const MIN_CLASSES: usize = 64;

/// Assemblies of the engine, .NET and common libraries, never the game's
/// own code: the same list as the plugin's Find values.
const NOT_GAME: &[&str] = &[
    "mscorlib",
    "netstandard",
    "System",
    "Microsoft.",
    "Mono.",
    "Unity.",
    "UnityEngine",
    "UnityEditor",
    "BepInEx",
    "0Harmony",
    "HarmonyX",
    "MonoMod",
    "Il2Cpp",
    "Newtonsoft",
    "DOTween",
    "DemiLib",
    "Sirenix",
    "Steamworks",
    "Facepunch",
    "com.rlabrecque",
    "Rewired",
    "FMOD",
    "TextMeshPro",
    "Cinemachine",
    "Photon",
    "Mirror",
    "Fusion",
    "Discord",
    "Assembly-CSharp-Editor",
];

/// Where a class keeps its parent, fields and statics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The class's pointer to itself.
    pub klass_at: usize,
    /// The parent; the outer class is right before it.
    pub parent_at: usize,
    pub fields_at: usize,
    pub statics_at: usize,
    /// How long one `FieldInfo` is.
    pub field_size: usize,
}

/// A class the game has used.
#[derive(Clone, Debug)]
struct Class {
    address: usize,
    name: String,
    /// With the namespace and outer classes, joined with `.`.
    full: String,
    /// The outer class's name, for a nested class.
    outer: Option<String>,
    /// The assembly, like `Assembly-CSharp`.
    image: String,
    parent: usize,
}

/// One of a class's own fields.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Field {
    name: String,
    kind: u8,
    attrs: u16,
    offset: i32,
}

impl Field {
    fn is_static(&self) -> bool {
        self.attrs & FIELD_STATIC != 0
    }

    /// A static with storage in the class: not a constant, not per thread.
    fn is_stored_static(&self) -> bool {
        self.is_static()
            && self.attrs & FIELD_LITERAL == 0
            && self.offset != THREAD_STATIC
            && self.offset >= 0
    }

    fn is_instance(&self) -> bool {
        !self.is_static() && self.offset >= FIELDS_START as i32
    }

    /// How Zazam reads and writes it, if it is a number or a bool.
    fn value_kind(&self) -> Option<Kind> {
        Some(match self.kind {
            TYPE_BOOLEAN => Kind::Bool { mask: 1 },
            TYPE_I1 | TYPE_U1 => Kind::U8,
            TYPE_I4 | TYPE_U4 => Kind::I32,
            TYPE_I8 | TYPE_U8 => Kind::I64,
            TYPE_R4 => Kind::F32,
            TYPE_R8 => Kind::F64,
            _ => return None,
        })
    }

    /// How a field that a mod file names is read: as `value_kind`, and a
    /// struct or enum as a 4-byte number, since nearly every enum is an
    /// `int` (like `GameSetup.Mode`, 0 single-player and 1 multiplayer).
    /// Find values never offers these: only a mod file names them.
    fn named_kind(&self) -> Option<Kind> {
        match self.kind {
            TYPE_VALUETYPE => Some(Kind::I32),
            _ => self.value_kind(),
        }
    }

    /// Bytes it takes in its object; a struct counts as 8, its least.
    fn size(&self) -> usize {
        match self.kind {
            TYPE_BOOLEAN | TYPE_I1 | TYPE_U1 => 1,
            TYPE_CHAR | TYPE_I2 | TYPE_U2 => 2,
            TYPE_I4 | TYPE_U4 | TYPE_R4 => 4,
            _ => 8,
        }
    }

    /// A pointer to another object.
    fn is_reference(&self) -> bool {
        matches!(
            self.kind,
            TYPE_STRING | TYPE_CLASS | TYPE_ARRAY | TYPE_GENERIC | TYPE_OBJECT | TYPE_SZARRAY
        )
    }

    /// Its name as a mod file may give it: as it is, as BepInEx's classes
    /// name it, or an auto-property's own name (`Health` for
    /// `<Health>k__BackingField`).
    fn is_called(&self, name: &str) -> bool {
        self.name == name
            || self.mod_name() == name
            || (self.name.ends_with(BACKING_FIELD) && plain_name(&self.name) == name)
    }

    /// Its name in a mod file: as the plugin (BepInEx's generated classes)
    /// names it.
    fn mod_name(&self) -> String {
        mangled(&self.name)
    }
}

/// What Zazam knows about a running IL2CPP game.
pub struct Il2CppGame {
    pub layout: Layout,
    /// Sorted by address.
    classes: Vec<Class>,
    index: HashMap<usize, usize>,
    by_full: HashMap<String, Vec<usize>>,
    by_short: HashMap<String, Vec<usize>>,
    /// Each class's direct subclasses.
    children: HashMap<usize, Vec<usize>>,
    /// `UnityEngine.Object`, and where its objects keep their native one.
    unity_object: Option<(usize, usize)>,
    /// Where the game's modules are, for native objects' vtables.
    modules: Vec<(usize, usize)>,
    /// Fields of the classes read so far (they never change once set up).
    fields: Mutex<HashMap<usize, Arc<Vec<Field>>>>,
}

/// A value Find values offers.
#[derive(Clone, Debug)]
pub struct Offer {
    pub candidate: Candidate,
    /// In the class's statics (a mod file's scope `static`), not its objects.
    pub is_static: bool,
}

/// Objects of some classes, by class: how many there are and the first ones.
type Objects = HashMap<usize, (usize, Vec<usize>)>;

impl Il2CppGame {
    /// Finds the game's classes and measures where their parts are.
    pub fn locate(memory: &impl MemorySource) -> Result<Self> {
        if memory.pointer_size() != 8 {
            return Err(Error::UnrealPath {
                reason: "Zazam reads only 64-bit IL2CPP games from outside. Set up this game to use cheats in it.".into(),
            });
        }
        let modules: Vec<(usize, usize)> = memory
            .regions()?
            .iter()
            .filter(|r| r.kind == RegionKind::Image)
            .map(|r| (r.base, r.base + r.size))
            .collect();
        let mut pages = Pages::default();
        let mut votes: Vec<(usize, Vec<usize>)> = self_pointers(memory)?.into_iter().collect();
        votes.sort_by_key(|(at, found)| (Reverse(found.len()), *at));
        // The distance at which most of what points to itself is a class.
        let mut best: Option<(usize, usize, Vec<usize>)> = None;
        for (klass_at, found) in votes.into_iter().take(4) {
            let named = found
                .iter()
                .take(SAMPLE)
                .filter(|&&c| class_names(memory, &mut pages, c).is_some())
                .count();
            if best.as_ref().is_none_or(|(n, _, _)| named > *n) {
                best = Some((named, klass_at, found));
            }
        }
        let (named, klass_at, mut found) = best.ok_or_else(not_found)?;
        if named < MIN_CLASSES {
            return Err(not_found());
        }
        found.sort_unstable();
        found.dedup();
        let named: Vec<(usize, String, String, usize)> = found
            .into_iter()
            .filter_map(|c| {
                class_names(memory, &mut pages, c)
                    .map(|(name, space, image)| (c, name, space, image))
            })
            .collect();
        let addresses: HashSet<usize> = named.iter().map(|n| n.0).collect();
        let layout =
            measure(memory, &mut pages, &named, &addresses, klass_at).ok_or_else(not_found)?;

        let mut image_names: HashMap<usize, String> = HashMap::new();
        let mut classes = Vec::with_capacity(named.len());
        let mut outer_of = Vec::with_capacity(named.len());
        for (address, name, namespace, image) in named {
            let image = image_names
                .entry(image)
                .or_insert_with(|| image_name(memory, &mut pages, image).unwrap_or_default())
                .clone();
            // Without an assembly it is no class (or not one to name).
            if image.is_empty() {
                continue;
            }
            let Ok(words) = read_words(memory, address, layout.parent_at + 8) else {
                continue;
            };
            let parent = words[layout.parent_at / 8];
            let outer = words[layout.parent_at / 8 - 1];
            outer_of.push(if outer != address && addresses.contains(&outer) {
                outer
            } else {
                0
            });
            classes.push(Class {
                address,
                full: if namespace.is_empty() {
                    name.clone()
                } else {
                    format!("{namespace}.{name}")
                },
                name,
                outer: None,
                image,
                parent: if addresses.contains(&parent) {
                    parent
                } else {
                    0
                },
            });
        }
        let index: HashMap<usize, usize> = classes
            .iter()
            .enumerate()
            .map(|(i, c)| (c.address, i))
            .collect();
        // A nested class: its outer classes' names before its own.
        let base_full: Vec<String> = classes.iter().map(|c| c.full.clone()).collect();
        for i in 0..classes.len() {
            let mut outers = Vec::new();
            let mut at = outer_of[i];
            while at != 0 && outers.len() < MAX_DEPTH {
                let Some(&j) = index.get(&at) else { break };
                if outers.contains(&j) {
                    break;
                }
                outers.push(j);
                at = outer_of[j];
            }
            let Some(&top) = outers.last() else { continue };
            let mut full = base_full[top].clone();
            for &j in outers.iter().rev().skip(1) {
                full.push('.');
                full.push_str(&classes[j].name);
            }
            full.push('.');
            full.push_str(&classes[i].name);
            classes[i].outer = Some(classes[outers[0]].name.clone());
            classes[i].full = full;
        }

        let mut by_full: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_short: HashMap<String, Vec<usize>> = HashMap::new();
        let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut unity_object = None;
        for (i, class) in classes.iter().enumerate() {
            if class.parent != 0 {
                children
                    .entry(class.parent)
                    .or_default()
                    .push(class.address);
            }
            if class.name.contains('`') || class.name.starts_with('<') {
                continue;
            }
            by_full.entry(class.full.clone()).or_default().push(i);
            by_short.entry(class.name.clone()).or_default().push(i);
            if class.full == UNITY_OBJECT && class.image.starts_with("UnityEngine") {
                unity_object = Some(class.address);
            }
        }
        let mut game = Il2CppGame {
            layout,
            classes,
            index,
            by_full,
            by_short,
            children,
            unity_object: None,
            modules,
            fields: Mutex::new(HashMap::new()),
        };
        // Where a Unity object keeps its native object (its first field).
        game.unity_object = unity_object.map(|object| {
            let at = game
                .own_fields(memory, &mut pages, object)
                .iter()
                .find(|f| f.name == CACHED_PTR && f.is_instance())
                .map_or(FIELDS_START, |f| f.offset as usize);
            (object, at)
        });
        Ok(game)
    }

    /// How many classes the game has used.
    pub fn class_count(&self) -> usize {
        self.classes.len()
    }

    /// Is a class of this name among the game's classes? A class the game
    /// has not used yet is not, until the game is looked at again.
    pub fn knows(&self, class: &str) -> bool {
        self.find(class).is_ok()
    }

    fn class(&self, address: usize) -> Option<&Class> {
        self.index.get(&address).map(|&i| &self.classes[i])
    }

    /// The class a mod file names, as the plugin finds it: the full name
    /// first, then the short one; of several, the game's own.
    fn find(&self, name: &str) -> Result<&Class> {
        let key = name.replace('+', ".");
        let full = self.by_full.get(&key).filter(|v| v.len() == 1);
        let candidates = full
            .or_else(|| self.by_full.get(&key))
            .or_else(|| self.by_short.get(&key));
        let Some(candidates) = candidates.filter(|c| !c.is_empty()) else {
            return Err(Error::UnrealPath {
                reason: format!(
                    "The game has not loaded a class called \"{name}\" yet. Load into the game world and try again."
                ),
            });
        };
        if let [only] = candidates.as_slice() {
            return Ok(&self.classes[*only]);
        }
        let own: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&i| self.classes[i].image == "Assembly-CSharp")
            .collect();
        if let [only] = own.as_slice() {
            return Ok(&self.classes[*only]);
        }
        Err(Error::UnrealPath {
            reason: format!("Several classes are called \"{name}\", so use the full name."),
        })
    }

    /// The name a mod file gives the class: the short one when it finds
    /// this class, otherwise the full one.
    fn mod_name(&self, class: &Class) -> String {
        match self.find(&class.name) {
            Ok(found) if found.address == class.address => class.name.clone(),
            _ => class.full.clone(),
        }
    }

    /// Is there a class at `address`? One the game set up after Zazam
    /// looked is known by its pointer to itself.
    fn is_class(&self, memory: &impl MemorySource, address: usize) -> bool {
        self.index.contains_key(&address)
            || (unreal::looks_like_pointer(address)
                && read_word(memory, address + self.layout.klass_at).is_ok_and(|w| w == address))
    }

    /// Does `address` hold an object (it starts with a class)?
    fn is_object(&self, memory: &impl MemorySource, address: usize) -> bool {
        unreal::looks_like_pointer(address)
            && read_word(memory, address).is_ok_and(|class| self.is_class(memory, class))
    }

    /// The class and its parents, nearest first.
    fn chain(&self, memory: &impl MemorySource, class: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut at = class;
        while at != 0 && out.len() < MAX_DEPTH && !out.contains(&at) {
            out.push(at);
            at = match self.class(at) {
                Some(known) => known.parent,
                None => read_word(memory, at + self.layout.parent_at)
                    .ok()
                    .filter(|&parent| self.is_class(memory, parent))
                    .unwrap_or(0),
            };
        }
        out
    }

    fn is_unity_object(&self, memory: &impl MemorySource, class: usize) -> bool {
        self.unity_object
            .is_some_and(|(object, _)| self.chain(memory, class).contains(&object))
    }

    /// The class's own fields. Read from the game once it has set them up.
    fn own_fields(
        &self,
        memory: &impl MemorySource,
        pages: &mut Pages,
        class: usize,
    ) -> Arc<Vec<Field>> {
        if let Ok(known) = self.fields.lock()
            && let Some(fields) = known.get(&class)
        {
            return Arc::clone(fields);
        }
        let array = read_word(memory, class + self.layout.fields_at).unwrap_or(0);
        let fields = Arc::new(read_fields(
            memory,
            pages,
            class,
            array,
            self.layout.field_size,
        ));
        if !fields.is_empty()
            && let Ok(mut known) = self.fields.lock()
        {
            known.insert(class, Arc::clone(&fields));
        }
        fields
    }

    /// Where the class keeps its static fields, 0 before it is set up.
    fn statics(&self, memory: &impl MemorySource, class: usize) -> usize {
        read_word(memory, class + self.layout.statics_at).unwrap_or(0)
    }

    /// The field called `name` of the class or one of its parents, with the
    /// class that declares it.
    fn field(
        &self,
        memory: &impl MemorySource,
        pages: &mut Pages,
        class: usize,
        name: &str,
        is_static: bool,
    ) -> Option<(usize, Field)> {
        for owner in self.chain(memory, class) {
            if let Some(field) = self
                .own_fields(memory, pages, owner)
                .iter()
                .find(|f| f.is_called(name) && f.is_static() == is_static)
            {
                return Some((owner, field.clone()));
            }
        }
        None
    }

    /// Inside a class struct, where the class points to itself and others.
    fn in_class(&self, address: usize) -> bool {
        let after = self.classes.partition_point(|c| c.address <= address);
        after > 0 && address - self.classes[after - 1].address < CLASS_SPAN
    }

    fn in_module(&self, address: usize) -> bool {
        self.modules
            .iter()
            .any(|&(start, end)| (start..end).contains(&address))
    }

    /// The class and every class that extends it.
    fn family(&self, class: usize) -> Vec<usize> {
        let mut out = vec![class];
        let mut i = 0;
        while i < out.len() && out.len() < MAX_FIELDS {
            if let Some(kids) = self.children.get(&out[i]) {
                out.extend(kids.iter().copied());
            }
            i += 1;
        }
        out
    }

    /// The objects of the classes in `wanted`: for each class, how many
    /// there are and the first `keep`. What holds a class but is no object
    /// is left out as the heap is read: an object starts on 16 bytes with
    /// an empty lock, outside the classes, with no class right before it
    /// (a table of classes, like a class's parents).
    fn objects(
        &self,
        memory: &impl MemorySource,
        wanted: &HashSet<usize>,
        keep: usize,
        pace: Pace,
    ) -> Result<Objects> {
        if wanted.is_empty() {
            return Ok(HashMap::new());
        }
        let lo = wanted.iter().copied().min().unwrap_or(0);
        let hi = wanted.iter().copied().max().unwrap_or(0);
        let parts = scan_heap(memory, pace, |start, piece, out: &mut Objects| {
            let words = piece.len() / 8;
            let word = |j: usize| word_in(piece, j * 8);
            let first = usize::from(start % OBJECT_ALIGN != 0);
            for j in (first..words).step_by(OBJECT_ALIGN / 8) {
                let class = word(j);
                if class < lo || class > hi || !wanted.contains(&class) {
                    continue;
                }
                let at = start + j * 8;
                let lock = if j + 1 < words {
                    word(j + 1)
                } else {
                    read_word(memory, at + 8).unwrap_or(usize::MAX)
                };
                let before = if j > 0 {
                    word(j - 1)
                } else {
                    read_word(memory, at - 8).unwrap_or(0)
                };
                if lock != 0 || self.index.contains_key(&before) || self.in_class(at) {
                    continue;
                }
                let entry = out.entry(class).or_default();
                entry.0 += 1;
                if entry.1.len() < keep {
                    entry.1.push(at);
                }
            }
        })?;
        let mut out: Objects = HashMap::new();
        for part in parts {
            for (class, (count, objects)) in part {
                let entry = out.entry(class).or_default();
                entry.0 += count;
                entry.1.extend(objects);
            }
        }
        for (_, objects) in out.values_mut() {
            objects.sort_unstable();
            objects.truncate(keep);
        }
        Ok(out)
    }

    /// The live ones of `objects` (each with its class), lowest first: a
    /// Unity object with its native object, any other one that reads like
    /// an object of its class and that something holds.
    fn alive(
        &self,
        memory: &impl MemorySource,
        pages: &mut Pages,
        objects: Vec<(usize, usize)>,
        pace: Pace,
    ) -> Result<Vec<(usize, usize)>> {
        let mut out = Vec::with_capacity(objects.len());
        let mut plain = HashSet::new();
        for (object, class) in objects {
            if self.is_unity_object(memory, class) {
                if self.has_native(memory, object) {
                    out.push((object, class));
                }
            } else if self.plain_object(memory, pages, object, class) {
                plain.insert(object);
                out.push((object, class));
            }
        }
        if !plain.is_empty() {
            let held = referenced(memory, &plain, pace)?;
            out.retain(|(object, _)| !plain.contains(object) || held.contains(object));
        }
        out.sort_unstable();
        Ok(out)
    }

    /// Does the Unity object have its native object (whose vtable is in one
    /// of the game's modules)? A destroyed one has none.
    fn has_native(&self, memory: &impl MemorySource, object: usize) -> bool {
        let at = self.unity_object.map_or(FIELDS_START, |(_, at)| at);
        read_word(memory, object + at).is_ok_and(|native| {
            unreal::looks_like_pointer(native)
                && read_word(memory, native).is_ok_and(|vtable| self.in_module(vtable))
        })
    }

    /// Does `object` read like an object of `class`: no class where its
    /// fields are (a table of classes has them), its bools 0 or 1, its
    /// references empty or objects?
    fn plain_object(
        &self,
        memory: &impl MemorySource,
        pages: &mut Pages,
        object: usize,
        class: usize,
    ) -> bool {
        let fields: Vec<Field> = self
            .chain(memory, class)
            .into_iter()
            .flat_map(|owner| self.own_fields(memory, pages, owner).to_vec())
            .filter(Field::is_instance)
            .collect();
        let end = fields
            .iter()
            .map(|f| f.offset as usize + f.size())
            .max()
            .unwrap_or(0)
            .clamp(FIELDS_START + 8, MAX_SPAN)
            .next_multiple_of(8);
        let mut bytes = vec![0u8; end];
        if memory.read_into(object, &mut bytes).is_err() {
            return false;
        }
        if (FIELDS_START..end)
            .step_by(8)
            .any(|at| self.index.contains_key(&word_in(&bytes, at)))
        {
            return false;
        }
        let mut references = 0;
        for field in &fields {
            let at = field.offset as usize;
            if field.kind == TYPE_BOOLEAN {
                if bytes.get(at).is_some_and(|&b| b > 1) {
                    return false;
                }
            } else if field.is_reference() && references < MAX_REFERENCES && at + 8 <= end {
                references += 1;
                let held = word_in(&bytes, at);
                if held != 0 && !self.is_object(memory, held) {
                    return false;
                }
            }
        }
        true
    }

    /// Where `path` is: in the statics of the class `class` (`is_static`),
    /// or in every live object of it and of the classes that extend it.
    pub fn places(
        &self,
        memory: &impl MemorySource,
        class: &str,
        path: &str,
        is_static: bool,
    ) -> Result<Vec<Place>> {
        let found = self.find(class)?;
        let (address, name) = (found.address, found.name.clone());
        let parts: Vec<&str> = path.split('.').collect();
        if parts.iter().any(|p| p.is_empty() || p.contains('[')) {
            return Err(Error::UnrealPath {
                reason: format!(
                    "{path}: without Set up Zazam reads fields and the objects in them, not lists. Set up the game to use this cheat."
                ),
            });
        }
        let mut pages = Pages::default();
        if is_static {
            let (owner, field) = self
                .field(memory, &mut pages, address, parts[0], true)
                .filter(|(_, f)| f.is_stored_static())
                .ok_or_else(|| Error::UnrealPath {
                    reason: format!(
                        "{name} has no static field called {}. Without Set up Zazam reads fields, not properties.",
                        parts[0]
                    ),
                })?;
            let statics = self.statics(memory, owner);
            if !unreal::looks_like_pointer(statics) {
                return Err(Error::UnrealPath {
                    reason: format!(
                        "The game has not set up {name} yet. Try again in the game world."
                    ),
                });
            }
            let at = statics + field.offset as usize;
            if parts.len() == 1 {
                let kind = field.named_kind().ok_or_else(|| not_a_number(path))?;
                return Ok(vec![Place {
                    object: 0,
                    object_class: 0,
                    address: at,
                    kind,
                }]);
            }
            let object = read_word(memory, at)?;
            let held = field.is_reference()
                && self.is_object(memory, object)
                && read_word(memory, object).is_ok_and(|klass| {
                    !self.is_unity_object(memory, klass) || self.has_native(memory, object)
                });
            if !held {
                return Err(Error::UnrealPath {
                    reason: format!(
                        "{name}.{} holds nothing right now. Try again in the game world.",
                        parts[0]
                    ),
                });
            }
            let klass = read_word(memory, object)?;
            return self
                .place_in(memory, &mut pages, object, klass, &parts[1..])
                .map(|place| vec![place])
                .ok_or_else(|| missing(&name, path));
        }
        let wanted: HashSet<usize> = self.family(address).into_iter().collect();
        let objects: Vec<(usize, usize)> = self
            .objects(memory, &wanted, MAX_PLACES, Pace::Now)?
            .into_iter()
            .flat_map(|(klass, (_, found))| found.into_iter().map(move |o| (o, klass)))
            .collect();
        let live = self.alive(memory, &mut pages, objects, Pace::Now)?;
        let mut places: Vec<Place> = live
            .iter()
            .filter_map(|&(object, klass)| self.place_in(memory, &mut pages, object, klass, &parts))
            .collect();
        places.sort_by_key(|p| p.address);
        places.dedup_by_key(|p| p.address);
        if places.is_empty() {
            return Err(if live.is_empty() {
                Error::UnrealPath {
                    reason: format!(
                        "Nothing in the game is a {name} right now. Try again in the game world."
                    ),
                }
            } else {
                missing(&name, path)
            });
        }
        Ok(places)
    }

    /// Is the object of a place still there and alive, so writing to it is
    /// safe: its class still at its start and, for a Unity object, its
    /// native object (gone once the game destroys it, at a new level say)?
    pub fn still_there(&self, memory: &impl MemorySource, place: &Place) -> bool {
        place.object == 0
            || (read_word(memory, place.object).is_ok_and(|class| class == place.object_class)
                && (!self.is_unity_object(memory, place.object_class)
                    || self.has_native(memory, place.object)))
    }

    /// The place `parts` names in `object`, following the objects in fields.
    fn place_in(
        &self,
        memory: &impl MemorySource,
        pages: &mut Pages,
        object: usize,
        klass: usize,
        parts: &[&str],
    ) -> Option<Place> {
        let (_, field) = self.field(memory, pages, klass, parts[0], false)?;
        if !field.is_instance() {
            return None;
        }
        let address = object + field.offset as usize;
        if parts.len() == 1 {
            return Some(Place {
                object,
                object_class: klass,
                address,
                kind: field.named_kind()?,
            });
        }
        if !field.is_reference() {
            return None;
        }
        let inner = read_word(memory, address).ok()?;
        if !self.is_object(memory, inner) {
            return None;
        }
        let inner_class = read_word(memory, inner).ok()?;
        self.place_in(memory, pages, inner, inner_class, &parts[1..])
    }

    /// Values with names that say what they are (health, money, god mode)
    /// in the statics and live objects of the game's own classes, best first.
    pub fn discover(&self, memory: &impl MemorySource) -> Result<Vec<Offer>> {
        let mut pages = Pages::default();
        let mut found: HashMap<(String, String, bool), Offer> = HashMap::new();
        let mut promising: Vec<(i32, usize)> = Vec::new();
        for class in self.classes.iter().filter(|c| self.is_game_class(c)) {
            let context = context(class);
            let context: Vec<&str> = context.iter().map(String::as_str).collect();
            let name = self.mod_name(class);
            // `Bank.gold`, and a class's one object (`GameManager.Instance`):
            // read through the static, its objects are not looked for.
            let mut singleton = false;
            let statics = self.statics(memory, class.address);
            if unreal::looks_like_pointer(statics) {
                let unity = self.is_unity_object(memory, class.address);
                for field in self
                    .own_fields(memory, &mut pages, class.address)
                    .iter()
                    .filter(|f| f.is_stored_static())
                {
                    let at = statics + field.offset as usize;
                    if let Some(kind) = field.value_kind() {
                        let value = Value {
                            path: field.mod_name(),
                            kind,
                            address: at,
                        };
                        offer(memory, &mut found, &name, &value, &context, 1, true, false);
                    } else if field.kind == TYPE_CLASS
                        && let Ok(object) = read_word(memory, at)
                        && self.is_object(memory, object)
                        && read_word(memory, object).is_ok_and(|k| k == class.address)
                        && (!unity || self.has_native(memory, object))
                    {
                        singleton = true;
                        let mut look = Look {
                            found: &mut found,
                            pages: &mut pages,
                            class_name: &name,
                            count: 1,
                            is_static: true,
                            items_only: false,
                        };
                        let prefix = format!("{}.", field.mod_name());
                        self.offer_object(
                            memory,
                            &mut look,
                            &prefix,
                            &context,
                            object,
                            class.address,
                        );
                    }
                }
            }
            let promise = self.promise(memory, &mut pages, class, &context);
            if promise > 0 && !singleton {
                promising.push((promise, class.address));
            }
        }
        promising.sort_by_key(|&(promise, class)| (Reverse(promise), class));
        promising.truncate(MAX_CLASSES_TO_LIST);
        let wanted: HashSet<usize> = promising.iter().map(|(_, c)| *c).collect();
        let mut counts: HashMap<usize, usize> = HashMap::new();
        let mut objects = Vec::new();
        for (klass, (count, list)) in self.objects(memory, &wanted, KEEP, Pace::Now)? {
            counts.insert(klass, count);
            objects.extend(list.into_iter().map(|o| (o, klass)));
        }
        let mut by_class: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (object, klass) in self.alive(memory, &mut pages, objects, Pace::Now)? {
            by_class.entry(klass).or_default().push(object);
        }
        for (klass, live) in by_class {
            let Some(class) = self.class(klass) else {
                continue;
            };
            let seen = counts.get(&klass).copied().unwrap_or(0);
            let count = if seen > KEEP { seen } else { live.len() };
            if count > MAX_ITEMS {
                continue;
            }
            let context = context(class);
            let context: Vec<&str> = context.iter().map(String::as_str).collect();
            let name = self.mod_name(class);
            let mut look = Look {
                found: &mut found,
                pages: &mut pages,
                class_name: &name,
                count,
                is_static: false,
                items_only: count > MAX_INSTANCES,
            };
            self.offer_object(memory, &mut look, "", &context, live[0], klass);
        }
        let mut out: Vec<Offer> = found.into_values().collect();
        out.sort_by(|a, b| {
            b.candidate
                .score
                .cmp(&a.candidate.score)
                .then(a.candidate.max.cmp(&b.candidate.max))
                .then(a.candidate.class.cmp(&b.candidate.class))
                .then(a.candidate.path.cmp(&b.candidate.path))
                .then(a.is_static.cmp(&b.is_static))
        });
        out.truncate(MAX_RESULTS);
        Ok(out)
    }

    /// The values in one object of the game's own classes, and one level
    /// into the plain objects it holds (`stats.health`).
    fn offer_object(
        &self,
        memory: &impl MemorySource,
        look: &mut Look,
        prefix: &str,
        context: &[&str],
        object: usize,
        klass: usize,
    ) {
        let depth = prefix.matches('.').count();
        for owner in self.chain(memory, klass) {
            let Some(owner_class) = self.class(owner) else {
                break;
            };
            if !self.is_game_class(owner_class) {
                break;
            }
            for field in self
                .own_fields(memory, look.pages, owner)
                .iter()
                .filter(|f| f.is_instance())
            {
                let at = object + field.offset as usize;
                let path = format!("{prefix}{}", field.mod_name());
                if let Some(kind) = field.value_kind() {
                    let value = Value {
                        path,
                        kind,
                        address: at,
                    };
                    offer(
                        memory,
                        look.found,
                        look.class_name,
                        &value,
                        context,
                        look.count,
                        look.is_static,
                        look.items_only,
                    );
                } else if field.kind == TYPE_CLASS
                    && depth < 1 + usize::from(look.is_static)
                    && let Ok(inner) = read_word(memory, at)
                    && self.is_object(memory, inner)
                    && let Ok(inner_class) = read_word(memory, inner)
                    && let Some(inner_class) = self.class(inner_class)
                    && self.is_game_class(inner_class)
                    && !self.is_unity_object(memory, inner_class.address)
                {
                    let mut deeper = context.to_vec();
                    deeper.push(&inner_class.name);
                    let prefix = format!("{path}.");
                    self.offer_object(memory, look, &prefix, &deeper, inner, inner_class.address);
                }
            }
        }
    }

    /// How much a class is worth looking for: its best value's score, or a
    /// little for a player-like class that keeps its values in an object.
    fn promise(
        &self,
        memory: &impl MemorySource,
        pages: &mut Pages,
        class: &Class,
        context: &[&str],
    ) -> i32 {
        let mut best = 0;
        let mut holder = false;
        for owner in self.chain(memory, class.address) {
            let Some(owner_class) = self.class(owner) else {
                break;
            };
            if !self.is_game_class(owner_class) {
                break;
            }
            for field in self
                .own_fields(memory, pages, owner)
                .iter()
                .filter(|f| f.is_instance())
            {
                if let Some(kind) = field.value_kind() {
                    if let Some(m) = value_names::classify(
                        plain_name(&field.name),
                        context,
                        matches!(kind, Kind::Bool { .. }),
                    ) {
                        best = best.max(m.score);
                    }
                } else if field.kind == TYPE_CLASS {
                    holder = true;
                }
            }
        }
        if best == 0 && holder && value_names::context_score(context) > 0 {
            best = 1;
        }
        best
    }

    /// A class of the game's own code that can hold values: not a generic,
    /// an interface, an enum, a struct or a delegate, and not the engine's.
    fn is_game_class(&self, class: &Class) -> bool {
        if !is_game_assembly(&class.image)
            || class.parent == 0
            || !class
                .name
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
            || !class.name.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            return false;
        }
        !self.class(class.parent).is_some_and(|p| {
            matches!(
                p.full.as_str(),
                "System.Enum" | "System.ValueType" | "System.MulticastDelegate"
            )
        })
    }
}

/// What Find values is looking through: one class's values.
struct Look<'a> {
    found: &'a mut HashMap<(String, String, bool), Offer>,
    pages: &'a mut Pages,
    class_name: &'a str,
    count: usize,
    is_static: bool,
    items_only: bool,
}

/// A number or bool in the game.
struct Value {
    path: String,
    kind: Kind,
    address: usize,
}

/// Adds a value if its name says what it is.
#[allow(clippy::too_many_arguments)]
fn offer(
    memory: &impl MemorySource,
    found: &mut HashMap<(String, String, bool), Offer>,
    class: &str,
    value: &Value,
    context: &[&str],
    count: usize,
    is_static: bool,
    items_only: bool,
) {
    let last = value.path.rsplit('.').next().unwrap_or(&value.path);
    let Some(name_match) = value_names::classify(
        plain_name(&unmangled(last)),
        context,
        matches!(value.kind, Kind::Bool { .. }),
    ) else {
        return;
    };
    if items_only && !ITEM_KINDS.contains(&name_match.kind.as_str()) {
        return;
    }
    let place = Place {
        object: 0,
        object_class: 0,
        address: value.address,
        kind: value.kind,
    };
    let candidate = Candidate {
        class: class.to_string(),
        path: value.path.clone(),
        kind: name_match.kind,
        score: name_match.score,
        max: name_match.max,
        value_kind: value.kind,
        value: unreal::read_value(memory, &place).ok(),
        count,
        label: None,
    };
    let key = (candidate.class.clone(), candidate.path.clone(), is_static);
    if found
        .get(&key)
        .is_none_or(|old| old.candidate.score < candidate.score)
    {
        found.insert(
            key,
            Offer {
                candidate,
                is_static,
            },
        );
    }
}

/// What says what a class is: its name, and its outer class's.
fn context(class: &Class) -> Vec<String> {
    let mut out = vec![class.name.clone()];
    out.extend(class.outer.clone());
    out
}

fn missing(class: &str, path: &str) -> Error {
    Error::UnrealPath {
        reason: format!("{class} has no number or bool at {path} right now."),
    }
}

/// `<Health>k__BackingField` is `Health`.
fn plain_name(name: &str) -> &str {
    if let Some(rest) = name.strip_prefix('<')
        && let Some(end) = rest.find('>')
    {
        return &rest[..end];
    }
    name
}

/// A name as BepInEx's generated classes give it: everything that is not a
/// letter, digit or `_` becomes `_`.
fn mangled(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A mangled auto-property's field back as the runtime names it:
/// `_Health_k__BackingField` is `<Health>k__BackingField`.
fn unmangled(name: &str) -> String {
    const MANGLED: &str = "_k__BackingField";
    if let Some(inner) = name
        .strip_prefix('_')
        .and_then(|rest| rest.strip_suffix(MANGLED))
    {
        return format!("<{inner}{BACKING_FIELD}");
    }
    name.to_string()
}

/// True for an assembly that can hold the game's own classes.
pub fn is_game_assembly(name: &str) -> bool {
    !name.is_empty()
        && !NOT_GAME.iter().any(|prefix| {
            name.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })
}

fn not_found() -> Error {
    Error::UnrealPath {
        reason: "Zazam could not read this game's classes from outside yet. Wait until the game has loaded and connect again, or Set up the game.".into(),
    }
}

fn not_a_number(path: &str) -> Error {
    Error::UnrealPath {
        reason: format!("{path} is not a number or a bool."),
    }
}

/// Reads the game's own memory (its heap) a piece at a time on as many
/// threads as `pace` gives, and lets `visit` look through each piece:
/// `visit(start, bytes, found)` adds what it sees to its thread's `found`.
fn scan_heap<T, F>(memory: &impl MemorySource, pace: Pace, visit: F) -> Result<Vec<T>>
where
    T: Default + Send,
    F: Fn(usize, &[u8], &mut T) + Sync,
{
    const PIECE: usize = 1 << 20;
    let mut pieces = Vec::new();
    for region in memory.regions()? {
        if !region.writable || region.kind != RegionKind::Private {
            continue;
        }
        let end = region.base + region.size;
        let mut start = region.base;
        while start < end {
            let len = (end - start).min(PIECE);
            pieces.push((start, len));
            start += len;
        }
    }
    let next = AtomicUsize::new(0);
    let threads = pace.threads();
    let parts = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut found = T::default();
                    let mut buf = vec![0u8; PIECE];
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(start, len)) = pieces.get(i) else {
                            break;
                        };
                        let piece = &mut buf[..len];
                        if memory.read_into(start, piece).is_ok() {
                            visit(start, piece, &mut found);
                        }
                    }
                    found
                })
            })
            .collect();
        workers.into_iter().filter_map(|w| w.join().ok()).collect()
    });
    Ok(parts)
}

/// Where in the heap something points to itself, by how far in: IL2CPP's
/// classes. A class also points to itself before that (it is its own
/// element and cast class), which the collector's free lists (each free
/// slot points to the one before) do not.
fn self_pointers(memory: &impl MemorySource) -> Result<HashMap<usize, Vec<usize>>> {
    let parts = scan_heap(
        memory,
        Pace::Now,
        |start, piece, out: &mut HashMap<usize, Vec<usize>>| {
            for j in 0..piece.len() / 8 {
                let value = word_in(piece, j * 8);
                let at = start + j * 8;
                let distance = at.wrapping_sub(value);
                if !(KLASS_FROM..=KLASS_TO).contains(&distance) || value % 8 != 0 {
                    continue;
                }
                let from = value + FIRST_SELF;
                let points_back = if from >= start {
                    (from - start..at - start)
                        .step_by(8)
                        .any(|k| word_in(piece, k) == value)
                } else {
                    read_words(memory, from, at - from).is_ok_and(|w| w.contains(&value))
                };
                if !points_back {
                    continue;
                }
                let found = out.entry(distance).or_default();
                if found.len() < MAX_SELF_POINTERS {
                    found.push(value);
                }
            }
        },
    )?;
    let mut out: HashMap<usize, Vec<usize>> = HashMap::new();
    for part in parts {
        for (distance, found) in part {
            out.entry(distance).or_default().extend(found);
        }
    }
    Ok(out)
}

/// The objects of `objects` that something in the heap points to. A live
/// object is held by another object, a static or a thread's stack; an
/// entry in one of the runtime's tables of classes is not.
fn referenced(
    memory: &impl MemorySource,
    objects: &HashSet<usize>,
    pace: Pace,
) -> Result<HashSet<usize>> {
    Ok(rtti::instances_at(memory, objects, 1, pace)?
        .into_keys()
        .collect())
}

/// A class's name, namespace and image, if it has readable ones.
fn class_names(
    memory: &impl MemorySource,
    pages: &mut Pages,
    class: usize,
) -> Option<(String, String, usize)> {
    let words = read_words(memory, class, 0x20).ok()?;
    let image = words[IMAGE_AT / 8];
    if !unreal::looks_like_pointer(image) {
        return None;
    }
    let name = pages.c_string(memory, words[NAME_AT / 8])?;
    let namespace = pages.c_string(memory, words[NAMESPACE_AT / 8])?;
    let readable = |s: &str| !s.chars().any(char::is_control);
    (!name.is_empty() && readable(&name) && readable(&namespace))
        .then_some((name, namespace, image))
}

/// The assembly's name, like `Assembly-CSharp`.
fn image_name(memory: &impl MemorySource, pages: &mut Pages, image: usize) -> Option<String> {
    let words = read_words(memory, image, 16).ok()?;
    let fine = |n: &String| !n.is_empty() && !n.chars().any(char::is_control);
    pages
        .c_string(memory, words[IMAGE_SHORT_NAME_AT / 8])
        .filter(|n| fine(n) && !n.ends_with(".dll"))
        .or_else(|| {
            pages
                .c_string(memory, words[IMAGE_NAME_AT / 8])
                .filter(fine)
                .map(|n| n.trim_end_matches(".dll").to_string())
        })
}

/// The fields in the array at `array` that belong to `class`: the entries
/// up to the first that does not.
fn read_fields(
    memory: &impl MemorySource,
    pages: &mut Pages,
    class: usize,
    array: usize,
    size: usize,
) -> Vec<Field> {
    const BATCH: usize = 16;
    let mut out = Vec::new();
    if !unreal::looks_like_pointer(array) {
        return out;
    }
    let mut at = array;
    let mut batch = BATCH;
    while out.len() < MAX_FIELDS {
        let Ok(words) = read_words(memory, at, batch * size) else {
            // Near the end of what can be read: one at a time.
            if batch == 1 {
                break;
            }
            batch = 1;
            continue;
        };
        for entry in words.chunks_exact(size / 8) {
            if entry[FIELD_PARENT_AT / 8] != class {
                return out;
            }
            let Some(name) = pages.c_string(memory, entry[FIELD_NAME_AT / 8]) else {
                return out;
            };
            let Some(head) = pages.bytes(memory, entry[FIELD_TYPE_AT / 8], 12) else {
                return out;
            };
            out.push(Field {
                name,
                kind: head[TYPE_KIND_AT],
                attrs: u16::from_le_bytes([head[TYPE_ATTRS_AT], head[TYPE_ATTRS_AT + 1]]),
                offset: entry[FIELD_OFFSET_AT / 8] as u32 as i32,
            });
        }
        at += batch * size;
    }
    out
}

/// Where the parent, the fields and the statics are, by what reads the way
/// those parts do on most classes.
fn measure(
    memory: &impl MemorySource,
    pages: &mut Pages,
    named: &[(usize, String, String, usize)],
    classes: &HashSet<usize>,
    klass_at: usize,
) -> Option<Layout> {
    let words: Vec<(usize, Vec<usize>)> = named
        .iter()
        .take(SAMPLE)
        .filter_map(|n| {
            read_words(memory, n.0, klass_at + 0x80)
                .ok()
                .map(|w| (n.0, w))
        })
        .collect();
    // The parent: another class, not this one (an array's element class
    // and the cast class are mostly the class itself).
    let parent_at = (0x20..klass_at).step_by(8).max_by_key(|&at| {
        words
            .iter()
            .filter(|(c, w)| w[at / 8] != *c && classes.contains(&w[at / 8]))
            .count()
    })?;
    // The fields: an array whose first entry's class is this one.
    let first_field = |c: usize, array: usize| {
        unreal::looks_like_pointer(array)
            && read_words(memory, array, 0x20).is_ok_and(|f| f[FIELD_PARENT_AT / 8] == c)
    };
    let fields_at = (klass_at + 8..=klass_at + 0x28)
        .step_by(8)
        .max_by_key(|&at| {
            words
                .iter()
                .filter(|(c, w)| first_field(*c, w[at / 8]))
                .count()
        })?;
    let with_fields: Vec<&(usize, Vec<usize>)> = words
        .iter()
        .filter(|(c, w)| first_field(*c, w[fields_at / 8]))
        .collect();
    if with_fields.len() < MIN_CLASSES.min(words.len()) / 4 + 1 {
        return None;
    }
    // A field's size: where the second one's class is this one too.
    let field_size = FIELD_SIZES.into_iter().max_by_key(|&size| {
        with_fields
            .iter()
            .filter(|(c, w)| {
                read_words(memory, w[fields_at / 8] + size, 0x20)
                    .is_ok_and(|f| f[FIELD_PARENT_AT / 8] == *c)
            })
            .count()
    })?;
    // The statics: set in classes with static fields to keep, empty in the
    // others.
    let stores: Vec<(&Vec<usize>, bool)> = with_fields
        .iter()
        .take(400)
        .map(|(c, w)| {
            let fields = read_fields(memory, pages, *c, w[fields_at / 8], field_size);
            (w, fields.iter().any(Field::is_stored_static))
        })
        .collect();
    let statics_at = (fields_at + 8..=fields_at + 0x48)
        .step_by(8)
        .max_by_key(|&at| {
            stores
                .iter()
                .filter(|(w, stores)| {
                    let p = w[at / 8];
                    if *stores {
                        unreal::looks_like_pointer(p) && read_words(memory, p, 8).is_ok()
                    } else {
                        p == 0
                    }
                })
                .count()
        })?;
    Some(Layout {
        klass_at,
        parent_at,
        fields_at,
        statics_at,
        field_size,
    })
}

/// Memory that never changes once written (names, types), read a page at a
/// time: the runtime keeps them close together.
#[derive(Default)]
struct Pages {
    pages: HashMap<usize, Option<Vec<u8>>>,
}

impl Pages {
    const SIZE: usize = 4096;

    fn page(&mut self, memory: &impl MemorySource, page: usize) -> Option<&[u8]> {
        self.pages
            .entry(page)
            .or_insert_with(|| {
                let mut buf = vec![0u8; Self::SIZE];
                memory.read_into(page, &mut buf).ok().map(|_| buf)
            })
            .as_deref()
    }

    /// `len` bytes at `address`.
    fn bytes(&mut self, memory: &impl MemorySource, address: usize, len: usize) -> Option<Vec<u8>> {
        if !unreal::looks_like_pointer(address & !7) {
            return None;
        }
        let mut out = Vec::with_capacity(len);
        let mut at = address;
        while out.len() < len {
            let page = at & !(Self::SIZE - 1);
            let bytes = self.page(memory, page)?;
            let take = (len - out.len()).min(Self::SIZE - (at - page));
            out.extend_from_slice(&bytes[at - page..at - page + take]);
            at += take;
        }
        Some(out)
    }

    /// The zero-terminated UTF-8 text at `address` (up to 512 bytes).
    fn c_string(&mut self, memory: &impl MemorySource, address: usize) -> Option<String> {
        if !unreal::looks_like_pointer(address & !7) {
            return None;
        }
        let mut out = Vec::new();
        let mut at = address;
        while out.len() < 512 {
            let page = at & !(Self::SIZE - 1);
            let bytes = self.page(memory, page)?;
            let slice = &bytes[at - page..];
            if let Some(end) = slice.iter().position(|&b| b == 0) {
                out.extend_from_slice(&slice[..end]);
                return String::from_utf8(out).ok();
            }
            out.extend_from_slice(slice);
            at = page + Self::SIZE;
        }
        None
    }
}

/// The 8 bytes at `at` in `bytes`, as a number (0 past the end).
fn word_in(bytes: &[u8], at: usize) -> usize {
    bytes
        .get(at..at + 8)
        .and_then(|b| b.try_into().ok())
        .map_or(0, |b| u64::from_le_bytes(b) as usize)
}

fn read_word(memory: &impl MemorySource, address: usize) -> Result<usize> {
    let mut bytes = [0u8; 8];
    memory.read_into(address, &mut bytes)?;
    Ok(u64::from_le_bytes(bytes) as usize)
}

fn read_words(memory: &impl MemorySource, address: usize, len: usize) -> Result<Vec<usize>> {
    let mut bytes = vec![0u8; len.div_ceil(8) * 8];
    memory.read_into(address, &mut bytes)?;
    Ok(bytes
        .chunks_exact(8)
        .map(|w| u64::from_le_bytes(w.try_into().unwrap_or_default()) as usize)
        .collect())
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

    /// GameAssembly.dll and UnityPlayer.dll: types and native vtables.
    const MODULE: usize = 0x1_8000_0000;
    /// global-metadata.dat: the names.
    const META: usize = 0x2_0000_0000;
    /// The runtime's own memory: classes, fields, statics and tables.
    const RUNTIME: usize = 0x3_0000_0000;
    /// The garbage collector's heap: the objects.
    const HEAP: usize = 0x4_0000_0000;
    /// Unity's native objects.
    const NATIVE: usize = 0x5_0000_0000;
    const SPACE: usize = 0x10_0000;

    /// Bump allocation in one region, 16 bytes at a time.
    struct Space {
        base: usize,
        bytes: Vec<u8>,
        cursor: usize,
    }

    impl Space {
        fn new(base: usize) -> Space {
            Space {
                base,
                bytes: vec![0; SPACE],
                cursor: 0x100,
            }
        }
        fn alloc(&mut self, len: usize) -> usize {
            let at = self.cursor;
            self.cursor = (at + len + 15) & !15;
            self.base + at
        }
        fn set(&mut self, address: usize, data: &[u8]) {
            let at = address - self.base;
            self.bytes[at..at + data.len()].copy_from_slice(data);
        }
        fn word(&mut self, address: usize, value: usize) {
            self.set(address, &(value as u64).to_le_bytes());
        }
        fn read(&self, address: usize) -> usize {
            word_in(&self.bytes, address - self.base)
        }
        fn text(&mut self, text: &str) -> usize {
            let at = self.alloc(text.len() + 1);
            self.set(at, text.as_bytes());
            at
        }
        fn region(self, kind: RegionKind, writable: bool) -> (Region, Vec<u8>) {
            let region = Region {
                base: self.base,
                size: SPACE,
                writable,
                executable: false,
                kind,
            };
            (region, self.bytes)
        }
    }

    /// Where a Unity version keeps a class's statics, and how long a field is.
    #[derive(Clone, Copy)]
    struct Shape {
        statics_at: usize,
        field_size: usize,
    }

    const UNITY_2022: Shape = Shape {
        statics_at: 0xB8,
        field_size: 0x20,
    };
    const UNITY_6: Shape = Shape {
        statics_at: 0xA0,
        field_size: 0x20,
    };
    const UNITY_2018: Shape = Shape {
        statics_at: 0xB8,
        field_size: 0x28,
    };

    const KLASS: usize = 0x78;
    const PARENT: usize = 0x58;
    const FIELDS: usize = 0x80;
    const METHODS: usize = 0x98;
    const HIERARCHY: usize = 0xC8;
    const CLASS_SIZE: usize = 0x140;
    const STATIC: u16 = FIELD_STATIC;
    const CONSTANT: u16 = FIELD_STATIC | FIELD_LITERAL;
    const TYPE_INTPTR: u8 = 0x18;

    /// A field: its name, type, attributes and offset.
    type Spec<'a> = (&'a str, u8, u16, i32);

    /// A running IL2CPP game, built up a class and an object at a time.
    struct World {
        shape: Shape,
        module: Space,
        meta: Space,
        runtime: Space,
        heap: Space,
        native: Space,
        images: HashMap<String, usize>,
        types: HashMap<(u8, u16), usize>,
        hierarchy: HashMap<usize, Vec<usize>>,
        vtable: usize,
        token: u32,
    }

    impl World {
        fn new(shape: Shape) -> World {
            let mut module = Space::new(MODULE);
            let vtable = module.alloc(0x40);
            World {
                shape,
                module,
                meta: Space::new(META),
                runtime: Space::new(RUNTIME),
                heap: Space::new(HEAP),
                native: Space::new(NATIVE),
                images: HashMap::new(),
                types: HashMap::new(),
                hierarchy: HashMap::new(),
                vtable,
                token: 0x0400_0001,
            }
        }

        fn image(&mut self, name: &str) -> usize {
            if let Some(&image) = self.images.get(name) {
                return image;
            }
            let full = self.meta.text(&format!("{name}.dll"));
            let short = self.meta.text(name);
            let image = self.runtime.alloc(0x40);
            self.runtime.word(image, full);
            self.runtime.word(image + 8, short);
            self.images.insert(name.to_string(), image);
            image
        }

        fn type_of(&mut self, kind: u8, attrs: u16) -> usize {
            if let Some(&found) = self.types.get(&(kind, attrs)) {
                return found;
            }
            let at = self.module.alloc(16);
            self.module.set(at + TYPE_ATTRS_AT, &attrs.to_le_bytes());
            self.module.set(at + TYPE_KIND_AT, &[kind]);
            self.types.insert((kind, attrs), at);
            at
        }

        fn class(
            &mut self,
            image: &str,
            namespace: &str,
            name: &str,
            parent: usize,
            outer: usize,
            fields: &[Spec],
        ) -> usize {
            let image = self.image(image);
            let name = self.meta.text(name);
            let namespace = self.meta.text(namespace);
            let c = self.runtime.alloc(CLASS_SIZE);
            let r = &mut self.runtime;
            r.word(c, image);
            r.word(c + NAME_AT, name);
            r.word(c + NAMESPACE_AT, namespace);
            // Its types point into the metadata, not to classes.
            r.word(c + 0x20, META + 0x10);
            r.word(c + 0x30, META + 0x10);
            r.word(c + 0x40, c);
            r.word(c + 0x48, c);
            r.word(c + 0x50, outer);
            r.word(c + PARENT, parent);
            r.word(c + 0x68, META + 0x20);
            r.word(c + KLASS, c);
            let methods = r.alloc(0x10);
            r.word(c + METHODS, methods);
            // Its parents, itself last, as the runtime lists them.
            let mut parents = self.hierarchy.get(&parent).cloned().unwrap_or_default();
            parents.push(c);
            let list = self.runtime.alloc(parents.len() * 8);
            for (i, p) in parents.iter().enumerate() {
                self.runtime.word(list + i * 8, *p);
            }
            self.runtime.word(c + HIERARCHY, list);
            self.hierarchy.insert(c, parents);
            if !fields.is_empty() {
                let size = self.shape.field_size;
                let array = self.runtime.alloc(fields.len() * size);
                for (i, &(field, kind, attrs, offset)) in fields.iter().enumerate() {
                    let entry = array + i * size;
                    let field = self.meta.text(field);
                    let ty = self.type_of(kind, attrs);
                    self.runtime.word(entry + FIELD_NAME_AT, field);
                    self.runtime.word(entry + FIELD_TYPE_AT, ty);
                    self.runtime.word(entry + FIELD_PARENT_AT, c);
                    self.runtime
                        .set(entry + FIELD_OFFSET_AT, &offset.to_le_bytes());
                    self.runtime.set(entry + 0x1C, &self.token.to_le_bytes());
                    self.token += 1;
                }
                self.runtime.word(c + FIELDS, array);
            }
            if fields
                .iter()
                .any(|f| f.2 & FIELD_STATIC != 0 && f.2 & FIELD_LITERAL == 0)
            {
                let block = self.runtime.alloc(0x40);
                self.runtime.word(c + self.shape.statics_at, block);
            }
            c
        }

        fn statics(&self, class: usize) -> usize {
            self.runtime.read(class + self.shape.statics_at)
        }

        /// A plain object of `class` in the heap.
        fn object(&mut self, class: usize, size: usize) -> usize {
            let object = self.heap.alloc(size);
            self.heap.word(object, class);
            object
        }

        /// A Unity object, with its native object unless it is destroyed.
        fn unity_object(&mut self, class: usize, size: usize, alive: bool) -> usize {
            let object = self.object(class, size);
            if alive {
                let native = self.native.alloc(0x40);
                self.native.word(native, self.vtable);
                self.heap.word(object + FIELDS_START, native);
            }
            object
        }

        fn build(self) -> Game {
            Game {
                regions: vec![
                    self.module.region(RegionKind::Image, false),
                    self.meta.region(RegionKind::Mapped, false),
                    self.runtime.region(RegionKind::Private, true),
                    self.heap.region(RegionKind::Private, true),
                    self.native.region(RegionKind::Private, true),
                ],
            }
        }
    }

    /// A small game and where its objects are.
    struct Sample {
        game: Game,
        /// The player's health component.
        live: usize,
        /// A health component the game has destroyed.
        shell: usize,
        /// The stats the live health component holds.
        stats: usize,
        wallet: usize,
        /// Bank's statics.
        bank: usize,
        /// The game manager the static `Instance` holds.
        manager: usize,
        inventory: usize,
    }

    fn sample(shape: Shape) -> Sample {
        let mut w = World::new(shape);
        // The runtime's table of classes, made first: not near a class.
        let table = w.runtime.alloc(0x200);
        let object = w.class("mscorlib", "System", "Object", 0, 0, &[]);
        let value_type = w.class("mscorlib", "System", "ValueType", object, 0, &[]);
        let enumeration = w.class("mscorlib", "System", "Enum", value_type, 0, &[]);
        w.class(
            "mscorlib",
            "System",
            "String",
            object,
            0,
            &[("_stringLength", TYPE_I4, 0, 0x10)],
        );
        let unity = w.class(
            "UnityEngine.CoreModule",
            "UnityEngine",
            "Object",
            object,
            0,
            &[("m_CachedPtr", TYPE_INTPTR, 0, 0x10)],
        );
        let component = w.class(
            "UnityEngine.CoreModule",
            "UnityEngine",
            "Component",
            unity,
            0,
            &[],
        );
        let behaviour = w.class(
            "UnityEngine.CoreModule",
            "UnityEngine",
            "Behaviour",
            component,
            0,
            &[],
        );
        let mono = w.class(
            "UnityEngine.CoreModule",
            "UnityEngine",
            "MonoBehaviour",
            behaviour,
            0,
            &[],
        );
        let stats_class = w.class(
            "Assembly-CSharp",
            "Game",
            "PlayerStats",
            object,
            0,
            &[("stamina", TYPE_R4, 0, 0x10), ("level", TYPE_I4, 0, 0x14)],
        );
        let health_class = w.class(
            "Assembly-CSharp",
            "Game",
            "PlayerHealth",
            mono,
            0,
            &[
                ("health", TYPE_R4, 0, 0x18),
                ("<MaxHealth>k__BackingField", TYPE_R4, 0, 0x1C),
                ("godMode", TYPE_BOOLEAN, 0, 0x20),
                ("stats", TYPE_CLASS, 0, 0x28),
            ],
        );
        let wallet_class = w.class(
            "Assembly-CSharp",
            "",
            "Wallet",
            object,
            0,
            &[("cash", TYPE_I4, 0, 0x10)],
        );
        let manager_class = w.class(
            "Assembly-CSharp",
            "Game",
            "GameManager",
            mono,
            0,
            &[
                ("Instance", TYPE_CLASS, STATIC, 0),
                ("coins", TYPE_I4, 0, 0x18),
                ("wallet", TYPE_CLASS, 0, 0x20),
            ],
        );
        let bank_class = w.class(
            "Assembly-CSharp",
            "",
            "Bank",
            object,
            0,
            &[
                ("gold", TYPE_I4, STATIC, 0),
                ("Rate", TYPE_R4, CONSTANT, 0),
                ("mode", TYPE_VALUETYPE, STATIC, 4),
            ],
        );
        let player_class = w.class(
            "Assembly-CSharp",
            "Game",
            "Player",
            mono,
            0,
            &[("inventory", TYPE_CLASS, 0, 0x18)],
        );
        let inventory_class = w.class(
            "Assembly-CSharp",
            "",
            "Inventory",
            object,
            player_class,
            &[("ammo", TYPE_I4, 0, 0x10)],
        );
        w.class(
            "Assembly-CSharp",
            "Game",
            "Difficulty",
            enumeration,
            0,
            &[
                ("value__", TYPE_I4, 0x0600, 0x10),
                ("Hard", TYPE_VALUETYPE, CONSTANT, 0),
            ],
        );
        for i in 0..70 {
            let fields: &[Spec] = if i % 2 == 0 {
                &[("xq", TYPE_I4, 0, 0x10), ("zq", TYPE_I4, STATIC, 0)]
            } else {
                &[("xq", TYPE_I4, 0, 0x10)]
            };
            w.class(
                "Assembly-CSharp-firstpass",
                "Parts",
                &format!("Part{i}"),
                object,
                0,
                fields,
            );
        }
        // Classes in the table, with nothing around them.
        w.runtime.word(table + 0x40, stats_class);
        w.runtime.word(table + 0x80, wallet_class);
        w.runtime.word(table + 0xC0, health_class);

        let shell = w.unity_object(health_class, 0x30, false);
        w.heap.set(shell + 0x18, &10f32.to_le_bytes());
        // Stats that nothing holds any more.
        let stray = w.object(stats_class, 0x18);
        w.heap.set(stray + 0x10, &5f32.to_le_bytes());
        let stats = w.object(stats_class, 0x18);
        w.heap.set(stats + 0x10, &80f32.to_le_bytes());
        w.heap.set(stats + 0x14, &3i32.to_le_bytes());
        let live = w.unity_object(health_class, 0x30, true);
        w.heap.set(live + 0x18, &75f32.to_le_bytes());
        w.heap.set(live + 0x1C, &100f32.to_le_bytes());
        w.heap.set(live + 0x20, &[1]);
        w.heap.word(live + 0x28, stats);

        let wallet = w.object(wallet_class, 0x18);
        w.heap.set(wallet + 0x10, &250i32.to_le_bytes());
        let manager = w.unity_object(manager_class, 0x28, true);
        w.heap.set(manager + 0x18, &40i32.to_le_bytes());
        w.heap.word(manager + 0x20, wallet);
        let instance = w.statics(manager_class);
        w.runtime.word(instance, manager);

        let bank = w.statics(bank_class);
        w.runtime.set(bank, &500i32.to_le_bytes());

        let inventory = w.object(inventory_class, 0x18);
        w.heap.set(inventory + 0x10, &30i32.to_le_bytes());
        let player = w.unity_object(player_class, 0x20, true);
        w.heap.word(player + 0x18, inventory);
        // Free slots of 0x80 bytes, each pointing to the one before (more
        // of them than classes): no class.
        let mut before = w.heap.alloc(0x80);
        for _ in 0..300 {
            let slot = w.heap.alloc(0x80);
            w.heap.word(slot, before);
            before = slot;
        }
        Sample {
            game: w.build(),
            live,
            shell,
            stats,
            wallet,
            bank,
            manager,
            inventory,
        }
    }

    /// Writes a word into the game, as the game itself would.
    fn poke(game: &mut Game, address: usize, value: usize) {
        let (region, bytes) = game
            .regions
            .iter_mut()
            .find(|(r, _)| (r.base..r.base + r.size).contains(&address))
            .unwrap();
        let at = address - region.base;
        bytes[at..at + 8].copy_from_slice(&(value as u64).to_le_bytes());
    }

    fn addresses(places: &[Place]) -> Vec<usize> {
        places.iter().map(|p| p.address).collect()
    }

    #[test]
    fn finds_the_classes_and_where_their_parts_are() {
        for (shape, statics_at, field_size) in [
            (UNITY_2022, 0xB8, 0x20),
            (UNITY_6, 0xA0, 0x20),
            (UNITY_2018, 0xB8, 0x28),
        ] {
            let s = sample(shape);
            let game = Il2CppGame::locate(&s.game).unwrap();
            assert_eq!(
                game.layout,
                Layout {
                    klass_at: KLASS,
                    parent_at: PARENT,
                    fields_at: FIELDS,
                    statics_at,
                    field_size,
                }
            );
            assert!(game.class_count() >= 80);
            let pointers = self_pointers(&s.game).unwrap();
            assert_eq!(
                pointers.keys().copied().collect::<Vec<_>>(),
                vec![KLASS],
                "free slots are no classes"
            );
            for name in [
                "PlayerHealth",
                "Game.PlayerHealth",
                "Inventory",
                "Game.Player.Inventory",
                "Game.Player+Inventory",
                "UnityEngine.Object",
            ] {
                assert!(game.knows(name), "{name}");
            }
            assert!(!game.knows("Object"), "two classes are called Object");
            assert!(!game.knows("Shop"));
        }
    }

    #[test]
    fn values_are_read_in_live_objects_only() {
        let s = sample(UNITY_2022);
        let game = Il2CppGame::locate(&s.game).unwrap();
        // The destroyed component has no native object, and the table entry
        // none either.
        let places = game
            .places(&s.game, "PlayerHealth", "health", false)
            .unwrap();
        assert_eq!(addresses(&places), vec![s.live + 0x18]);
        assert_eq!(places[0].object, s.live);
        assert_ne!(places[0].object, s.shell);
        assert_eq!(places[0].kind, Kind::F32);
        // Nothing holds the stray stats, and a table of classes holds no object.
        let places = game
            .places(&s.game, "PlayerStats", "stamina", false)
            .unwrap();
        assert_eq!(addresses(&places), vec![s.stats + 0x10]);
        let places = game.places(&s.game, "Wallet", "cash", false).unwrap();
        assert_eq!(addresses(&places), vec![s.wallet + 0x10]);
        // Through the object a field holds.
        let places = game
            .places(&s.game, "PlayerHealth", "stats.level", false)
            .unwrap();
        assert_eq!(addresses(&places), vec![s.stats + 0x14]);
        assert_eq!(places[0].object, s.stats);
        let places = game
            .places(&s.game, "Game.Player+Inventory", "ammo", false)
            .unwrap();
        assert_eq!(addresses(&places), vec![s.inventory + 0x10]);
        let places = game
            .places(&s.game, "PlayerHealth", "godMode", false)
            .unwrap();
        assert_eq!(places[0].kind, Kind::Bool { mask: 1 });
    }

    #[test]
    fn a_destroyed_object_is_no_longer_there() {
        let mut s = sample(UNITY_2022);
        let game = Il2CppGame::locate(&s.game).unwrap();
        let health = game
            .places(&s.game, "PlayerHealth", "health", false)
            .unwrap()[0];
        let stamina = game
            .places(&s.game, "PlayerStats", "stamina", false)
            .unwrap()[0];
        let gold = game.places(&s.game, "Bank", "gold", true).unwrap()[0];
        for place in [health, stamina, gold] {
            assert!(game.still_there(&s.game, &place));
        }
        // The game destroys the component: Unity clears its native object.
        poke(&mut s.game, s.live + FIELDS_START, 0);
        assert!(!game.still_there(&s.game, &health));
        // The collector reuses the stats' memory for something else.
        poke(&mut s.game, s.stats, 0x1234_5670);
        assert!(!game.still_there(&s.game, &stamina));
        assert!(game.still_there(&s.game, &gold), "statics stay");
    }

    #[test]
    fn statics_and_the_objects_they_hold() {
        let s = sample(UNITY_6);
        let game = Il2CppGame::locate(&s.game).unwrap();
        let places = game.places(&s.game, "Bank", "gold", true).unwrap();
        assert_eq!(
            places,
            vec![Place {
                object: 0,
                object_class: 0,
                address: s.bank,
                kind: Kind::I32,
            }]
        );
        let places = game
            .places(&s.game, "GameManager", "Instance.coins", true)
            .unwrap();
        assert_eq!(addresses(&places), vec![s.manager + 0x18]);
        let places = game
            .places(&s.game, "GameManager", "Instance.wallet.cash", true)
            .unwrap();
        assert_eq!(addresses(&places), vec![s.wallet + 0x10]);
        // An enum is read as its number.
        let places = game.places(&s.game, "Bank", "mode", true).unwrap();
        assert_eq!(places[0].address, s.bank + 4);
        assert_eq!(places[0].kind, Kind::I32);
        // A constant has no place, nor does a field that is not static.
        assert!(game.places(&s.game, "Bank", "Rate", true).is_err());
        assert!(game.places(&s.game, "GameManager", "coins", true).is_err());
    }

    #[test]
    fn a_field_answers_to_the_names_the_plugin_gives_it() {
        let s = sample(UNITY_2022);
        let game = Il2CppGame::locate(&s.game).unwrap();
        for name in [
            "<MaxHealth>k__BackingField",
            "_MaxHealth_k__BackingField",
            "MaxHealth",
        ] {
            let places = game.places(&s.game, "PlayerHealth", name, false).unwrap();
            assert_eq!(addresses(&places), vec![s.live + 0x1C], "{name}");
        }
    }

    #[test]
    fn lists_need_the_plugin() {
        let s = sample(UNITY_2022);
        let game = Il2CppGame::locate(&s.game).unwrap();
        let error = game
            .places(&s.game, "PlayerHealth", "items[0].health", false)
            .unwrap_err();
        assert!(format!("{error:?}").contains("Set up"), "{error:?}");
        assert!(
            game.places(&s.game, "PlayerHealth", "stats", false)
                .is_err()
        );
        assert!(game.places(&s.game, "Shop", "gold", true).is_err());
    }

    #[test]
    fn finds_values_by_their_names() {
        let s = sample(UNITY_2022);
        let game = Il2CppGame::locate(&s.game).unwrap();
        let offers = game.discover(&s.game).unwrap();
        let get = |class: &str, path: &str, is_static: bool| {
            offers.iter().find(|o| {
                o.candidate.class == class && o.candidate.path == path && o.is_static == is_static
            })
        };
        let health = get("PlayerHealth", "health", false).expect("health");
        // Read from the live component, not the destroyed one.
        assert_eq!(health.candidate.value, Some(ModValue::Float(75.0)));
        assert_eq!(health.candidate.count, 1);
        assert!(
            get("PlayerHealth", "_MaxHealth_k__BackingField", false)
                .is_some_and(|o| o.candidate.max)
        );
        assert!(get("PlayerHealth", "godMode", false).is_some());
        let gold = get("Bank", "gold", true).expect("gold");
        assert_eq!(gold.candidate.value, Some(ModValue::Int(500)));
        // The game manager's one object is read through its static.
        let coins = get("GameManager", "Instance.coins", true).expect("coins");
        assert_eq!(coins.candidate.value, Some(ModValue::Int(40)));
        assert!(get("GameManager", "Instance.wallet.cash", true).is_some());
        assert!(get("GameManager", "coins", false).is_none());
        // The stats something holds, not the stray ones.
        let stamina = get("PlayerStats", "stamina", false).expect("stamina");
        assert_eq!(stamina.candidate.value, Some(ModValue::Float(80.0)));
        assert!(get("Inventory", "ammo", false).is_some());
        assert!(get("Player", "inventory.ammo", false).is_some());
        // Nothing of the engine's, nor of an enum.
        assert!(offers.iter().all(|o| {
            !o.candidate.class.starts_with("UnityEngine") && o.candidate.class != "Difficulty"
        }));
    }

    #[test]
    fn too_few_classes_is_no_il2cpp_game() {
        let mut w = World::new(UNITY_2022);
        let object = w.class("mscorlib", "System", "Object", 0, 0, &[]);
        for i in 0..10 {
            w.class(
                "Assembly-CSharp",
                "",
                &format!("C{i}"),
                object,
                0,
                &[("xq", TYPE_I4, 0, 0x10)],
            );
        }
        assert!(Il2CppGame::locate(&w.build()).is_err());
    }

    #[test]
    fn names_as_the_plugin_gives_them() {
        assert_eq!(
            mangled("<Health>k__BackingField"),
            "_Health_k__BackingField"
        );
        assert_eq!(
            unmangled("_Health_k__BackingField"),
            "<Health>k__BackingField"
        );
        assert_eq!(unmangled("health"), "health");
        assert_eq!(plain_name("<Health>k__BackingField"), "Health");
        assert!(is_game_assembly("Assembly-CSharp"));
        assert!(!is_game_assembly("UnityEngine.CoreModule"));
        assert!(!is_game_assembly("mscorlib"));
    }
}

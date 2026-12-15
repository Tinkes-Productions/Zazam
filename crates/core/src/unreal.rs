//! Reading an Unreal Engine 4 or 5 game from outside, by its own name and
//! object tables, so values can be found by name as in Unity games. Only
//! memory is read; nothing is loaded into the game.
//!
//! Engine versions differ in three places, and each is recognized by what
//! it holds rather than by a version number:
//!
//! - Names: the name pool (UE 4.23 and later), or the older name array
//!   `GNames` (UE 4.0 to 4.22).
//! - Objects: a chunked array (UE 4.20 and later), one flat array (4.11 to
//!   4.19), or chunks of plain object pointers (4.0 to 4.10, like ARK).
//! - Fields: `FProperty` (UE 4.25 and later) or `UProperty` objects (older).
//!   Where `UProperty` keeps its parts is measured on the engine's own
//!   `Vector` and `Transform` structs, whose fields every version has.
//!
//! Two engine tables are found without game-specific patterns:
//!
//! - The name pool (`FNamePool`). Its counters and block pointers follow
//!   fixed rules, and its first block always starts with the names `None`
//!   and `ByteProperty`, so Zazam looks for that shape in the exe's data.
//! - The object array (`FChunkedFixedUObjectArray` in `GUObjectArray`).
//!   Its counters follow fixed rules (chunks of 65 536 objects), so Zazam
//!   looks for numbers that fit together in the exe's data, and checks that
//!   object 0 is the package `/Script/CoreUObject`.

use std::collections::HashMap;

use crate::memory::MemorySource;
use crate::modfile::ModValue;
use crate::process::ModuleInfo;
use crate::value_names;
use crate::{Error, Result};

/// Objects per chunk in the object array.
const CHUNK: usize = 64 * 1024;
/// Size of one `FUObjectItem` (object pointer, flags, cluster, serial).
const ITEM_SIZE: usize = 0x18;
/// Where the object pointer can sit in an item: first (UE 4.20 to early
/// UE 5), or after a packed flags word (newer UE 5 builds).
const OBJECT_AT: [usize; 2] = [0, 8];
/// Where the block pointers start in `FNamePool` (after a lock and two counters).
const BLOCKS_OFFSET: usize = 0x10;
/// Bytes in one name block (65 536 two-byte steps).
const BLOCK_BYTES: usize = 0x2_0000;
/// The name pool has at most this many blocks.
const MAX_BLOCKS: usize = 8192;
/// Longest name the engine stores.
const MAX_NAME: usize = 1024;

/// Offsets in `UObjectBase`, the same in UE 4.23 to 5.
pub mod object {
    pub const CLASS: usize = 0x10;
    pub const NAME: usize = 0x18;
    pub const OUTER: usize = 0x20;
}

/// Offsets of classes and their fields (`FProperty`, UE 4.25 and later).
pub mod layout {
    /// `UStruct::SuperStruct`: the class this one extends.
    pub const SUPER_STRUCT: usize = 0x40;
    /// `UStruct::ChildProperties`: the first field.
    pub const CHILD_PROPERTIES: usize = 0x50;
    /// `FField::ClassPrivate`: the field's type, whose name comes first.
    pub const FIELD_CLASS: usize = 0x08;
    pub const FIELD_NEXT: usize = 0x20;
    pub const FIELD_NAME: usize = 0x28;
    pub const PROPERTY_ELEMENT_SIZE: usize = 0x3C;
    pub const PROPERTY_OFFSET: usize = 0x4C;
    /// `FStructProperty::Struct`: the struct a struct field holds.
    pub const STRUCT_PROPERTY_STRUCT: usize = 0x78;
    /// `FBoolProperty::ByteOffset` and `FieldMask`: which bit of which byte.
    pub const BOOL_BYTE_OFFSET: usize = 0x79;
    pub const BOOL_FIELD_MASK: usize = 0x7B;
    /// `FMapProperty::KeyProp` and `ValueProp`: the fields of one entry.
    pub const MAP_KEY_PROP: usize = 0x78;
    pub const MAP_VALUE_PROP: usize = 0x80;
    /// `FMapProperty::MapLayout.SetLayout.Size`: bytes from one entry to the next.
    pub const MAP_ENTRY_SIZE: usize = 0x94;
}

/// Offsets inside a `TMap` (a `TSparseArray` of entries).
pub mod map {
    pub const DATA: usize = 0x00;
    pub const NUM: usize = 0x08;
    /// `TBitArray` of used slots: inline words, then a heap pointer when it grows.
    pub const USED_INLINE: usize = 0x10;
    pub const USED_HEAP: usize = 0x20;
    pub const USED_BITS: usize = 0x28;
}

/// How one entry of a map field is laid out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapField {
    /// The engine's type names, like `StructProperty` and `FloatProperty`.
    pub key_kind: String,
    pub key_size: usize,
    pub value_kind: String,
    pub value_size: usize,
    /// Where the value is from the start of an entry.
    pub value_offset: usize,
    /// Bytes from one entry to the next.
    pub stride: usize,
    /// The value's own description, for nested lookups.
    pub value_address: usize,
}

/// How a field's value is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    F32,
    F64,
    I32,
    I64,
    U8,
    /// One or more bits of a byte; a native `bool` uses the whole byte.
    Bool {
        mask: u8,
    },
}

impl Kind {
    pub fn size(self) -> usize {
        match self {
            Kind::F64 | Kind::I64 => 8,
            Kind::F32 | Kind::I32 => 4,
            Kind::U8 | Kind::Bool { .. } => 1,
        }
    }

    pub fn is_float(self) -> bool {
        matches!(self, Kind::F32 | Kind::F64)
    }
}

/// Where a value is: the object it belongs to (to check it still exists),
/// the address of the value and how it is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub object: usize,
    /// The object's class when the place was found.
    pub object_class: usize,
    pub address: usize,
    pub kind: Kind,
}

/// One field of a class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// The class that declares it.
    pub owner: String,
    pub name: String,
    /// The engine's type name, like `FloatProperty` or `IntProperty`.
    pub kind: String,
    /// Where the value is, from the start of the object.
    pub offset: usize,
    pub size: usize,
    /// The field's own description in memory.
    pub address: usize,
}

/// The two engine tables of a running Unreal game, and how its fields are
/// laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tables {
    pub names: Names,
    pub objects: Objects,
    pub layout: Layout,
}

/// Where the engine keeps its names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Names {
    /// `FNamePool` (UE 4.23 and later).
    Pool(usize),
    /// `TNameEntryArray` (UE 4.0 to 4.22): a table of chunk pointers, each
    /// chunk holding `NAME_CHUNK` pointers to name entries, whose text
    /// starts `text_at` bytes in.
    Array { chunks: usize, text_at: usize },
}

impl Names {
    /// The table's address in the game.
    pub fn address(&self) -> usize {
        match *self {
            Names::Pool(at) => at,
            Names::Array { chunks, .. } => chunks,
        }
    }
}

impl Objects {
    /// The table's address in the game.
    pub fn address(&self) -> usize {
        match *self {
            Objects::Chunked { array: at, .. } | Objects::Flat(at) => at,
            Objects::Indirect { chunks, .. } => chunks,
        }
    }
}

/// Where the engine keeps its objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Objects {
    /// `FChunkedFixedUObjectArray` (UE 4.20 and later) at `array`; its
    /// `Objects` pointer comes first and the object count is `count_at`
    /// bytes in (0x14, or 0x08 in builds that keep the counters right after
    /// the pointer, count first). The object pointer sits `object_at` bytes
    /// into each item: 0, or 8 in newer UE 5 builds that put a packed flags
    /// word before it.
    Chunked {
        array: usize,
        count_at: usize,
        object_at: usize,
    },
    /// `FFixedUObjectArray` (UE 4.11 to 4.19): items, max, count.
    Flat(usize),
    /// UE 4.0 to 4.10: a table of chunk pointers, each chunk holding
    /// `OLD_OBJECT_CHUNK` object pointers, and the count at `count`.
    Indirect { chunks: usize, count: usize },
}

/// Where a field's parts are. `FProperty` (UE 4.25 and later) has fixed
/// places; for older `UProperty` objects they are measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Fields are `UProperty` objects (UE 4.24 and older).
    pub uproperty: bool,
    pub super_struct: usize,
    /// The first field of a class or struct.
    pub children: usize,
    /// In a field: its type's description, and where that keeps its name.
    pub field_class: usize,
    pub class_name_at: usize,
    pub field_next: usize,
    pub field_name: usize,
    pub element_size: usize,
    pub offset: usize,
    /// Where a field's own data ends and its type's parts begin: the
    /// struct of a struct field, the byte and mask of a bool, the key of
    /// a map.
    pub property_size: usize,
}

impl Layout {
    /// UE 4.25 and later.
    pub const FPROPERTY: Layout = Layout {
        uproperty: false,
        super_struct: layout::SUPER_STRUCT,
        children: layout::CHILD_PROPERTIES,
        field_class: layout::FIELD_CLASS,
        class_name_at: 0,
        field_next: layout::FIELD_NEXT,
        field_name: layout::FIELD_NAME,
        element_size: layout::PROPERTY_ELEMENT_SIZE,
        offset: layout::PROPERTY_OFFSET,
        property_size: layout::STRUCT_PROPERTY_STRUCT,
    };

    /// Newer UE 5 builds, where a field's owner is one tagged pointer
    /// instead of a pointer and a flag, so every part after it sits 8
    /// bytes earlier.
    pub const FPROPERTY_PACKED_OWNER: Layout = Layout {
        field_next: layout::FIELD_NEXT - 8,
        field_name: layout::FIELD_NAME - 8,
        element_size: layout::PROPERTY_ELEMENT_SIZE - 8,
        offset: layout::PROPERTY_OFFSET - 8,
        property_size: layout::STRUCT_PROPERTY_STRUCT - 8,
        ..Layout::FPROPERTY
    };

    fn struct_property_struct(&self) -> usize {
        self.property_size
    }
    fn bool_byte_offset(&self) -> usize {
        self.property_size + 1
    }
    fn bool_field_mask(&self) -> usize {
        self.property_size + 3
    }
    fn map_key_prop(&self) -> usize {
        self.property_size
    }
    fn map_value_prop(&self) -> usize {
        self.property_size + 8
    }
    fn map_entry_size(&self) -> usize {
        self.property_size + 0x1C
    }
}

/// Name entries per chunk in the old name array.
const NAME_CHUNK: usize = 16 * 1024;
/// Chunk pointers in the old name array's table.
const NAME_CHUNKS: usize = 128;
/// Object pointers per chunk in the oldest object array.
const OLD_OBJECT_CHUNK: usize = 16 * 1024;
/// Chunk pointers in the oldest object array's table.
const OLD_OBJECT_CHUNKS: usize = 512;

/// Finds both tables in `module`, the game's main exe, and how its fields
/// are laid out.
pub fn locate(memory: &impl MemorySource, module: &ModuleInfo) -> Result<Tables> {
    let data = module_data(memory, module)?;
    let names = match find_name_pool(memory, &data) {
        Ok(pool) => Names::Pool(pool),
        Err(_) => find_name_array(memory, &data)?,
    };
    let objects = find_object_array(memory, &data, names)?;
    let mut tables = Tables {
        names,
        objects,
        layout: Layout::FPROPERTY,
    };
    if let Some(layout) = measure_layout(memory, &tables) {
        tables.layout = layout;
    }
    Ok(tables)
}

/// The writable parts of the module, read in full. This is where the
/// engine's global variables live.
struct ModuleData {
    parts: Vec<(usize, Vec<u8>)>,
}

fn module_data(memory: &impl MemorySource, module: &ModuleInfo) -> Result<ModuleData> {
    let end = module.base + module.size;
    let mut parts = Vec::new();
    for region in memory.regions()? {
        if !region.writable || region.base < module.base || region.base >= end {
            continue;
        }
        let size = region.size.min(end - region.base);
        let mut bytes = vec![0u8; size];
        if memory.read_into(region.base, &mut bytes).is_ok() {
            parts.push((region.base, bytes));
        }
    }
    Ok(ModuleData { parts })
}

fn find_name_pool(memory: &impl MemorySource, data: &ModuleData) -> Result<usize> {
    for (base, bytes) in &data.parts {
        let mut offset = 0;
        while offset + BLOCKS_OFFSET + 16 <= bytes.len() {
            let current_block = u32_at(bytes, offset + 8) as usize;
            let cursor = u32_at(bytes, offset + 12) as usize;
            if current_block < MAX_BLOCKS
                && (1..=BLOCK_BYTES).contains(&cursor)
                && blocks_look_used(bytes, offset + BLOCKS_OFFSET, current_block)
            {
                let first_block = u64_at(bytes, offset + BLOCKS_OFFSET) as usize;
                if starts_with_first_names(memory, first_block) {
                    return Ok(base + offset);
                }
            }
            offset += 8;
        }
    }
    Err(Error::UnrealNotFound { what: "name table" })
}

/// Blocks `0..=current` are allocated and the next one is not yet.
fn blocks_look_used(bytes: &[u8], at: usize, current: usize) -> bool {
    let end = at + (current + 2) * 8;
    if end > bytes.len() {
        return false;
    }
    (0..=current).all(|i| u64_at(bytes, at + i * 8) != 0)
        && u64_at(bytes, at + (current + 1) * 8) == 0
}

/// The first block always begins with the names `None` and `ByteProperty`.
fn starts_with_first_names(memory: &impl MemorySource, block: usize) -> bool {
    let mut bytes = [0u8; 20];
    if memory.read_into(block, &mut bytes).is_err() {
        return false;
    }
    let header = u16::from_le_bytes([bytes[0], bytes[1]]);
    // Four narrow characters: length in the top ten bits, wide flag in bit 0.
    header >> 6 == 4
        && header & 1 == 0
        && &bytes[2..6] == b"None"
        && &bytes[8..20] == b"ByteProperty"
}
/// The old name array (UE 4.0 to 4.22). `GNames` points to a table of
/// chunk pointers; the first chunk's first two entries are `None` and
/// `ByteProperty`. The table may also sit in the exe's data itself.
fn find_name_array(memory: &impl MemorySource, data: &ModuleData) -> Result<Names> {
    for (base, bytes) in &data.parts {
        let mut offset = 0;
        while offset + 8 <= bytes.len() {
            let pointer = u64_at(bytes, offset) as usize;
            offset += 8;
            if !looks_like_pointer(pointer) {
                continue;
            }
            // `GNames` points to the table, or the table is right here.
            for table in [pointer, base + offset - 8] {
                if let Some(text_at) = first_name_entries(memory, table) {
                    return Ok(Names::Array {
                        chunks: table,
                        text_at,
                    });
                }
            }
        }
    }
    Err(Error::UnrealNotFound { what: "name table" })
}

/// A user-space address, aligned like the engine's allocations.
pub(crate) fn looks_like_pointer(value: usize) -> bool {
    (0x1_0000..0x8000_0000_0000).contains(&value) && value % 8 == 0
}

/// Where the text starts in a name entry, if the table at `table` holds
/// `None` and `ByteProperty` as its first names.
fn first_name_entries(memory: &impl MemorySource, table: usize) -> Option<usize> {
    let chunk = read_ptr(memory, table).ok().filter(|&c| c != 0)?;
    let first = read_ptr(memory, chunk).ok().filter(|&e| e != 0)?;
    let second = read_ptr(memory, chunk + 8).ok().filter(|&e| e != 0)?;
    // The entry's index and hash link come first; where the text starts
    // depends on the version.
    for text_at in [0x10, 0x0C, 0x08, 0x14, 0x18] {
        let mut a = [0u8; 5];
        let mut b = [0u8; 13];
        if memory.read_into(first + text_at, &mut a).is_ok()
            && memory.read_into(second + text_at, &mut b).is_ok()
            && &a == b"None\0"
            && &b == b"ByteProperty\0"
        {
            return Some(text_at);
        }
    }
    None
}

fn find_object_array(
    memory: &impl MemorySource,
    data: &ModuleData,
    names: Names,
) -> Result<Objects> {
    if let Ok(chunked) = find_chunked_objects(memory, data, names) {
        return Ok(chunked);
    }
    for (base, bytes) in &data.parts {
        let mut offset = 0;
        while offset + 0x10 <= bytes.len() {
            let candidate = base + offset;
            let int = |at: usize| {
                let mut b = [0u8; 4];
                b.copy_from_slice(&bytes[offset + at..offset + at + 4]);
                i32::from_le_bytes(b)
            };
            // FFixedUObjectArray: items, max, count.
            let (max, num) = (int(8), int(12));
            if (0x1000..=0x400_0000).contains(&max)
                && (1000..=max).contains(&num)
                && first_object_is_core(memory, names, Objects::Flat(candidate))
            {
                return Ok(Objects::Flat(candidate));
            }
            // The oldest arrays: a table of chunk pointers, count after it.
            let count_at = offset + OLD_OBJECT_CHUNKS * 8;
            let indirect = Objects::Indirect {
                chunks: candidate,
                count: candidate + OLD_OBJECT_CHUNKS * 8,
            };
            if count_at + 4 <= bytes.len()
                && (1000..=0x400_0000).contains(&u32_at(bytes, count_at))
                && looks_like_pointer(u64_at(bytes, offset) as usize)
                && first_object_is_core(memory, names, indirect)
            {
                return Ok(indirect);
            }
            offset += 8;
        }
    }
    Err(Error::UnrealNotFound {
        what: "object table",
    })
}

fn find_chunked_objects(
    memory: &impl MemorySource,
    data: &ModuleData,
    names: Names,
) -> Result<Objects> {
    for (base, bytes) in &data.parts {
        let mut offset = 0;
        while offset + 0x20 <= bytes.len() {
            let field = |at: usize| {
                let mut b = [0u8; 4];
                b.copy_from_slice(&bytes[offset + at..offset + at + 4]);
                i32::from_le_bytes(b)
            };
            // Usual order: pointer, preallocated items, max, count, max
            // chunks, chunks. Some builds: pointer, count, max, chunks,
            // max chunks.
            let orders = [
                (0x14, field(0x10), field(0x14), field(0x18), field(0x1C)),
                (0x08, field(0x0C), field(0x08), field(0x14), field(0x10)),
            ];
            for (count_at, max, num, max_chunks, num_chunks) in orders {
                if !fits_object_array(max, num, max_chunks, num_chunks) {
                    continue;
                }
                for object_at in OBJECT_AT {
                    let chunked = Objects::Chunked {
                        array: base + offset,
                        count_at,
                        object_at,
                    };
                    if first_object_is_core(memory, names, chunked) {
                        return Ok(chunked);
                    }
                }
            }
            offset += 8;
        }
    }
    Err(Error::UnrealNotFound {
        what: "object table",
    })
}

/// Do these four counters look like a chunked object array?
fn fits_object_array(max: i32, num: i32, max_chunks: i32, num_chunks: i32) -> bool {
    let chunks = |n: i32| (n as usize).div_ceil(CHUNK);
    (0x10000..=0x400_0000).contains(&max)
        && (1000..=max).contains(&num)
        && max_chunks as usize == chunks(max)
        && num_chunks as usize == chunks(num)
}

fn first_object_is_core(memory: &impl MemorySource, names: Names, objects: Objects) -> bool {
    let tables = Tables {
        names,
        objects,
        layout: Layout::FPROPERTY,
    };
    let Ok(Some(first)) = tables.object(memory, 0) else {
        return false;
    };
    tables
        .object_name(memory, first)
        .is_ok_and(|n| n == "/Script/CoreUObject")
}

/// How fields are laid out in this game: `FProperty` when the engine's
/// `Vector` struct reads that way, otherwise `UProperty` measured on
/// `Vector` (fields X, Y, Z of 4 bytes at 0, 4 and 8) and `Transform`
/// (its `Translation` field holds a `Vector`). `None` keeps `FProperty`,
/// also when `Vector` is not found.
fn measure_layout(memory: &impl MemorySource, tables: &Tables) -> Option<Layout> {
    let mut snapshot = tables.snapshot(memory).ok()?;
    let vector = snapshot.find_class(memory, "Vector")?;
    let named = |address: usize, name: &str| {
        address != 0 && tables.object_name(memory, address).is_ok_and(|n| n == name)
    };
    // FProperty: the first field's name sits in the field itself, 8 bytes
    // earlier when the owner is packed. Its type description keeps its
    // name first, or after a vtable in some builds.
    if let Ok(first) = read_ptr(memory, vector + layout::CHILD_PROPERTIES)
        && first != 0
    {
        for base in [Layout::FPROPERTY, Layout::FPROPERTY_PACKED_OWNER] {
            if !tables
                .fname(memory, first + base.field_name)
                .is_ok_and(|n| n == "X")
            {
                continue;
            }
            let kind = read_ptr(memory, first + base.field_class).unwrap_or(0);
            let class_name_at = [0, 8]
                .into_iter()
                .find(|&at| {
                    kind != 0
                        && tables
                            .fname(memory, kind + at)
                            .is_ok_and(|n| n.ends_with("Property"))
                })
                .unwrap_or(0);
            let layout = Layout {
                class_name_at,
                ..base
            };
            return (layout != Layout::FPROPERTY).then_some(layout);
        }
    }
    // UProperty: fields are objects with names of their own.
    let (children, x) = (0x30..=0x60)
        .step_by(8)
        .filter_map(|at| Some((at, read_ptr(memory, vector + at).ok()?)))
        .find(|&(_, field)| named(field, "X"))?;
    let (next, y) = [0x28usize, 0x30, 0x20]
        .into_iter()
        .filter_map(|at| Some((at, read_ptr(memory, x + at).ok()?)))
        .find(|&(_, field)| named(field, "Y"))?;
    let z = read_ptr(memory, y + next).ok().filter(|&f| named(f, "Z"))?;
    let u32_of = |field: usize, at: usize| read_u32(memory, field + at).ok();
    let offset = (0x30..0x80).step_by(4).find(|&at| {
        u32_of(x, at) == Some(0) && u32_of(y, at) == Some(4) && u32_of(z, at) == Some(8)
    })?;
    // ElementSize comes right after ArrayDim (1).
    let element_size = (0x30..0x60).step_by(4).find(|&at| {
        [x, y, z]
            .iter()
            .all(|&f| u32_of(f, at) == Some(4) && u32_of(f, at - 4) == Some(1))
    })?;
    // The class a `UClass` extends: `Struct` extends `Field`.
    let structs = snapshot.find_class(memory, "Struct")?;
    let super_struct = [0x30usize, 0x40, 0x38, 0x48]
        .into_iter()
        .find(|&at| read_ptr(memory, structs + at).is_ok_and(|p| named(p, "Field")))?;
    // Where a struct field keeps its struct: Transform.Translation is a Vector.
    let property_size = snapshot
        .find_class(memory, "Transform")
        .and_then(|transform| {
            let mut field = read_ptr(memory, transform + children).ok()?;
            for _ in 0..16 {
                if field == 0 {
                    return None;
                }
                if named(field, "Translation") {
                    return (0x60..0xA0)
                        .step_by(8)
                        .find(|&at| read_ptr(memory, field + at).is_ok_and(|p| p == vector));
                }
                field = read_ptr(memory, field + next).ok()?;
            }
            None
        })
        .unwrap_or(0x70);
    Some(Layout {
        uproperty: true,
        super_struct,
        children,
        field_class: object::CLASS,
        class_name_at: object::NAME,
        field_next: next,
        field_name: object::NAME,
        element_size,
        offset,
        property_size,
    })
}

impl Tables {
    /// Follows `path` (field names joined with dots, like `Health.MaxHealth`)
    /// from `object`. Object fields are followed to the object they point
    /// to, struct fields into the struct; the last field must be a number
    /// or a bool.
    pub fn resolve(&self, memory: &impl MemorySource, object: usize, path: &str) -> Result<Place> {
        let object_class = self.class_of(memory, object)?;
        let parts: Vec<&str> = path.split('.').collect();
        let mut base = object;
        let mut class = object_class;
        for (i, whole) in parts.iter().enumerate() {
            let (part, key) = split_key(whole)?;
            let owner = self
                .object_name(memory, class)
                .unwrap_or_else(|_| "?".into());
            let field = self
                .fields(memory, class)?
                .into_iter()
                .find(|f| f.name == part)
                .ok_or_else(|| Error::UnrealPath {
                    reason: format!("{owner} has no field called {part}."),
                })?;
            let last = i + 1 == parts.len();
            match (field.kind.as_str(), key) {
                ("MapProperty", Some(key)) => {
                    let info = self.map_field(memory, &field)?;
                    let entry = self
                        .map_entries(memory, base + field.offset, &info)?
                        .into_iter()
                        .find(|&e| {
                            self.map_key_text(memory, e, &info)
                                .is_ok_and(|k| k.eq_ignore_ascii_case(key))
                        })
                        .ok_or_else(|| Error::UnrealPath {
                            reason: format!("{owner}.{part} has nothing at [{key}] right now."),
                        })?;
                    let at = entry + info.value_offset;
                    match (info.value_kind.as_str(), last) {
                        ("StructProperty", false) => {
                            base = at;
                            class = read_ptr(
                                memory,
                                info.value_address + self.layout.struct_property_struct(),
                            )?;
                            continue;
                        }
                        (other, true) => {
                            let kind = property_kind(other).ok_or_else(|| Error::UnrealPath {
                                reason: format!(
                                    "{owner}.{part}[{key}] is a {other}; Zazam changes numbers only."
                                ),
                            })?;
                            return Ok(Place {
                                object,
                                object_class,
                                address: at,
                                kind,
                            });
                        }
                        (other, false) => {
                            return Err(Error::UnrealPath {
                                reason: format!(
                                    "{owner}.{part}[{key}] is a {other}, so Zazam cannot look inside it."
                                ),
                            });
                        }
                    }
                }
                (other, Some(key)) => {
                    return Err(Error::UnrealPath {
                        reason: format!(
                            "{owner}.{part} is a {other}, not a map, so [{key}] does not fit it."
                        ),
                    });
                }
                _ => {}
            }
            match (field.kind.as_str(), last) {
                ("ObjectProperty", false) => {
                    base = read_ptr(memory, base + field.offset)?;
                    if base == 0 {
                        return Err(Error::UnrealPath {
                            reason: format!("{owner}.{part} is empty right now."),
                        });
                    }
                    class = self.class_of(memory, base)?;
                }
                ("StructProperty", false) => {
                    base += field.offset;
                    class = read_ptr(memory, field.address + self.layout.struct_property_struct())?;
                }
                (kind, true) => {
                    let kind = match kind {
                        "BoolProperty" => {
                            let mut b = [0u8; 1];
                            memory.read_into(
                                field.address + self.layout.bool_byte_offset(),
                                &mut b,
                            )?;
                            let byte_offset = b[0] as usize;
                            memory
                                .read_into(field.address + self.layout.bool_field_mask(), &mut b)?;
                            return Ok(Place {
                                object,
                                object_class,
                                address: base + field.offset + byte_offset,
                                kind: Kind::Bool { mask: b[0] },
                            });
                        }
                        other => property_kind(other).ok_or_else(|| Error::UnrealPath {
                            reason: format!(
                                "{owner}.{part} is a {other}; Zazam changes numbers and bools only."
                            ),
                        })?,
                    };
                    return Ok(Place {
                        object,
                        object_class,
                        address: base + field.offset,
                        kind,
                    });
                }
                (other, false) => {
                    return Err(Error::UnrealPath {
                        reason: format!(
                            "{owner}.{part} is a {other}, so Zazam cannot look inside it."
                        ),
                    });
                }
            }
        }
        Err(Error::UnrealPath {
            reason: "The path is empty.".into(),
        })
    }

    /// Is the object at `place` still the same object (its class unchanged)?
    pub fn still_there(&self, memory: &impl MemorySource, place: &Place) -> bool {
        self.class_of(memory, place.object)
            .is_ok_and(|class| class == place.object_class)
    }

    /// How many object slots are in use.
    pub fn object_count(&self, memory: &impl MemorySource) -> Result<usize> {
        let at = match self.objects {
            Objects::Chunked {
                array, count_at, ..
            } => array + count_at,
            Objects::Flat(array) => array + 0x0C,
            Objects::Indirect { count, .. } => count,
        };
        Ok(read_u32(memory, at)? as usize)
    }

    /// The object in slot `index`, or `None` for an empty slot.
    pub fn object(&self, memory: &impl MemorySource, index: usize) -> Result<Option<usize>> {
        let object = match self.objects {
            Objects::Chunked {
                array, object_at, ..
            } => {
                let chunks = read_ptr(memory, array)?;
                let chunk = read_ptr(memory, chunks + (index / CHUNK) * 8)?;
                read_ptr(memory, chunk + (index % CHUNK) * ITEM_SIZE + object_at)?
            }
            Objects::Flat(array) => {
                let items = read_ptr(memory, array)?;
                read_ptr(memory, items + index * ITEM_SIZE)?
            }
            Objects::Indirect { chunks, .. } => {
                if index / OLD_OBJECT_CHUNK >= OLD_OBJECT_CHUNKS {
                    return Ok(None);
                }
                let chunk = read_ptr(memory, chunks + (index / OLD_OBJECT_CHUNK) * 8)?;
                if chunk == 0 {
                    return Ok(None);
                }
                read_ptr(memory, chunk + (index % OLD_OBJECT_CHUNK) * 8)?
            }
        };
        Ok((object != 0).then_some(object))
    }

    /// Every live object, read a chunk at a time.
    pub fn all_objects(&self, memory: &impl MemorySource) -> Result<Vec<usize>> {
        let count = self.object_count(memory)?;
        let mut out = Vec::with_capacity(count);
        // Each layout as (chunk pointer, objects in it, bytes per item).
        let mut runs = Vec::new();
        let mut object_at = 0;
        match self.objects {
            Objects::Chunked {
                array,
                object_at: at,
                ..
            } => {
                object_at = at;
                let chunks = read_ptr(memory, array)?;
                for i in 0..count.div_ceil(CHUNK) {
                    let n = (count - i * CHUNK).min(CHUNK);
                    runs.push((read_ptr(memory, chunks + i * 8)?, n, ITEM_SIZE));
                }
            }
            Objects::Flat(array) => runs.push((read_ptr(memory, array)?, count, ITEM_SIZE)),
            Objects::Indirect { chunks, .. } => {
                for i in 0..count.div_ceil(OLD_OBJECT_CHUNK).min(OLD_OBJECT_CHUNKS) {
                    let n = (count - i * OLD_OBJECT_CHUNK).min(OLD_OBJECT_CHUNK);
                    runs.push((read_ptr(memory, chunks + i * 8)?, n, 8));
                }
            }
        }
        for (chunk, n, item) in runs {
            if chunk == 0 {
                continue;
            }
            let mut items = vec![0u8; n * item];
            memory.read_into(chunk, &mut items)?;
            out.extend(
                items
                    .chunks_exact(item)
                    .map(|it| u64_at(it, object_at) as usize)
                    .filter(|&p| p != 0),
            );
        }
        Ok(out)
    }

    /// The text of name `id`.
    pub fn name(&self, memory: &impl MemorySource, id: u32) -> Result<String> {
        let pool = match self.names {
            Names::Pool(pool) => pool,
            Names::Array { chunks, text_at } => return array_name(memory, chunks, text_at, id),
        };
        let block_index = (id >> 16) as usize;
        if block_index >= MAX_BLOCKS {
            return Err(Error::UnrealNotFound { what: "name" });
        }
        let block = read_ptr(memory, pool + BLOCKS_OFFSET + block_index * 8)?;
        let entry = block + (id & 0xFFFF) as usize * 2;
        let header = read_u16(memory, entry)?;
        let len = (header >> 6) as usize;
        if len == 0 || len > MAX_NAME {
            return Err(Error::UnrealNotFound { what: "name" });
        }
        if header & 1 == 1 {
            let mut bytes = vec![0u8; len * 2];
            memory.read_into(entry + 2, &mut bytes)?;
            let wide: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Ok(String::from_utf16_lossy(&wide))
        } else {
            let mut bytes = vec![0u8; len];
            memory.read_into(entry + 2, &mut bytes)?;
            // Narrow names are Latin-1.
            Ok(bytes.iter().map(|&b| char::from(b)).collect())
        }
    }

    /// An `FName` stored at `addr`: the name, and `_N` for numbered copies.
    pub fn fname(&self, memory: &impl MemorySource, addr: usize) -> Result<String> {
        let mut raw = [0u8; 8];
        memory.read_into(addr, &mut raw)?;
        let id = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let number = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let text = self.name(memory, id)?;
        Ok(if number > 0 {
            format!("{text}_{}", number - 1)
        } else {
            text
        })
    }

    pub fn object_name(&self, memory: &impl MemorySource, object: usize) -> Result<String> {
        self.fname(memory, object + object::NAME)
    }

    /// The class of an object.
    pub fn class_of(&self, memory: &impl MemorySource, object: usize) -> Result<usize> {
        read_ptr(memory, object + object::CLASS)
    }

    /// `Outer.Outer.Name`, the way the engine prints object paths.
    pub fn full_name(&self, memory: &impl MemorySource, object: usize) -> Result<String> {
        let mut parts = vec![self.object_name(memory, object)?];
        let mut outer = read_ptr(memory, object + object::OUTER)?;
        // Paths are short; the limit only stops a broken loop.
        while outer != 0 && parts.len() < 32 {
            parts.push(self.object_name(memory, outer)?);
            outer = read_ptr(memory, outer + object::OUTER)?;
        }
        parts.reverse();
        Ok(parts.join("."))
    }

    /// Reads the header of every live object once, so the game is asked
    /// for each object only one time (a game has a few hundred thousand).
    pub fn snapshot(&self, memory: &impl MemorySource) -> Result<Snapshot> {
        let mut objects = Vec::new();
        let mut header = [0u8; object::OUTER + 8];
        for address in self.all_objects(memory)? {
            if memory.read_into(address, &mut header).is_err() {
                continue;
            }
            objects.push(Header {
                address,
                class: u64_at(&header, object::CLASS) as usize,
                name: u64_at(&header, object::NAME),
                outer: u64_at(&header, object::OUTER) as usize,
            });
        }
        let index = objects
            .iter()
            .enumerate()
            .map(|(i, h)| (h.address, i))
            .collect();
        Ok(Snapshot {
            tables: *self,
            objects,
            index,
            names: HashMap::new(),
            subclass: HashMap::new(),
        })
    }

    /// The fields of a class and of every class it extends, own first.
    pub fn fields(&self, memory: &impl MemorySource, class: usize) -> Result<Vec<Field>> {
        let mut out = Vec::new();
        for current in self.class_chain(memory, class)? {
            out.extend(self.own_fields(memory, current)?);
        }
        Ok(out)
    }

    /// A class and every class it extends, the class itself first.
    pub fn class_chain(&self, memory: &impl MemorySource, class: usize) -> Result<Vec<usize>> {
        let mut out = Vec::new();
        let mut current = class;
        // Inheritance chains are short; the limit only stops a broken loop.
        while current != 0 && out.len() < 64 {
            out.push(current);
            current = read_ptr(memory, current + self.layout.super_struct)?;
        }
        Ok(out)
    }

    /// The fields a class or struct declares itself.
    pub fn own_fields(&self, memory: &impl MemorySource, class: usize) -> Result<Vec<Field>> {
        let mut out = Vec::new();
        let owner = self.object_name(memory, class)?;
        let l = self.layout;
        let mut field = read_ptr(memory, class + l.children)?;
        while field != 0 && out.len() < 4096 {
            let kind = self.field_kind(memory, field)?;
            // Old engines chain functions and enums with the fields.
            if !l.uproperty || kind.ends_with("Property") {
                out.push(Field {
                    owner: owner.clone(),
                    name: self.fname(memory, field + l.field_name)?,
                    kind,
                    offset: read_u32(memory, field + l.offset)? as usize,
                    size: read_u32(memory, field + l.element_size)? as usize,
                    address: field,
                });
            }
            field = read_ptr(memory, field + l.field_next)?;
        }
        Ok(out)
    }

    /// A field's type, like `FloatProperty`.
    fn field_kind(&self, memory: &impl MemorySource, field: usize) -> Result<String> {
        let class = read_ptr(memory, field + self.layout.field_class)?;
        self.fname(memory, class + self.layout.class_name_at)
    }

    /// The struct a `StructProperty` field holds.
    pub fn struct_of(&self, memory: &impl MemorySource, field: &Field) -> Result<usize> {
        read_ptr(memory, field.address + self.layout.struct_property_struct())
    }

    /// The key and value layout of a `MapProperty` field.
    pub fn map_field(&self, memory: &impl MemorySource, field: &Field) -> Result<MapField> {
        let l = self.layout;
        let key = read_ptr(memory, field.address + l.map_key_prop())?;
        let value = read_ptr(memory, field.address + l.map_value_prop())?;
        if key == 0 || value == 0 {
            return Err(Error::UnrealPath {
                reason: format!("{} does not look like a map.", field.name),
            });
        }
        let kind_of = |prop: usize| -> Result<String> { self.field_kind(memory, prop) };
        let info = MapField {
            key_kind: kind_of(key)?,
            key_size: read_u32(memory, key + l.element_size)? as usize,
            value_kind: kind_of(value)?,
            value_size: read_u32(memory, value + l.element_size)? as usize,
            value_offset: read_u32(memory, value + l.offset)? as usize,
            stride: read_u32(memory, field.address + l.map_entry_size())? as usize,
            value_address: value,
        };
        // A broken read gives nonsense sizes; refuse them instead of reading far away.
        if info.stride == 0
            || info.stride > 4096
            || info.value_offset + info.value_size > info.stride
            || info.key_size > info.stride
        {
            return Err(Error::UnrealPath {
                reason: format!("The layout of {} could not be read.", field.name),
            });
        }
        Ok(info)
    }

    /// The used entries of the map at `addr`: each entry's address.
    pub fn map_entries(
        &self,
        memory: &impl MemorySource,
        addr: usize,
        info: &MapField,
    ) -> Result<Vec<usize>> {
        let data = read_ptr(memory, addr + map::DATA)?;
        let bits = read_u32(memory, addr + map::USED_BITS)? as usize;
        if data == 0 || bits == 0 {
            return Ok(Vec::new());
        }
        // Maps in game saves are small; the limit only stops a broken read.
        let bits = bits.min(1 << 16);
        let heap = read_ptr(memory, addr + map::USED_HEAP)?;
        let words_at = if heap != 0 {
            heap
        } else {
            addr + map::USED_INLINE
        };
        let mut words = vec![0u8; bits.div_ceil(32) * 4];
        memory.read_into(words_at, &mut words)?;
        Ok((0..bits)
            .filter(|i| words[i / 8] & (1 << (i % 8)) != 0)
            .map(|i| data + i * info.stride)
            .collect())
    }

    /// The key of the map entry at `entry`, written the way a path names it:
    /// a GUID as four 8-digit hex groups, an object by its name, a number
    /// as itself.
    pub fn map_key_text(
        &self,
        memory: &impl MemorySource,
        entry: usize,
        info: &MapField,
    ) -> Result<String> {
        match (info.key_kind.as_str(), info.key_size) {
            ("StructProperty", 16) => {
                let mut b = [0u8; 16];
                memory.read_into(entry, &mut b)?;
                Ok((0..4)
                    .map(|i| format!("{:08X}", u32_at(&b, i * 4)))
                    .collect::<Vec<_>>()
                    .join("-"))
            }
            ("ObjectProperty", 8) => {
                let object = read_ptr(memory, entry)?;
                if object == 0 {
                    return Err(Error::UnrealPath {
                        reason: "The map has an empty key.".into(),
                    });
                }
                self.object_name(memory, object)
            }
            ("IntProperty", 4) => Ok((read_u32(memory, entry)? as i32).to_string()),
            ("ByteProperty", 1) => {
                let mut b = [0u8; 1];
                memory.read_into(entry, &mut b)?;
                Ok(b[0].to_string())
            }
            (kind, _) => Err(Error::UnrealPath {
                reason: format!("Zazam cannot read map keys of type {kind} yet."),
            }),
        }
    }

    /// The package a class is in, like `/Script/Engine` or `/Game/Player/BP_Player`.
    pub fn package_of(&self, memory: &impl MemorySource, class: usize) -> Result<String> {
        let mut current = class;
        for _ in 0..32 {
            let outer = read_ptr(memory, current + object::OUTER)?;
            if outer == 0 {
                return self.object_name(memory, current);
            }
            current = outer;
        }
        self.object_name(memory, current)
    }
}

/// Engine and common plugin modules. Their fields (`Actor.InitialLifeSpan`,
/// `CharacterMovementComponent.MaxWalkSpeed`) are in every game and are
/// never the player's health or money, so Find values skips them.
const ENGINE_PACKAGES: &[&str] = &[
    "/Script/CoreUObject",
    "/Script/Engine",
    "/Script/UMG",
    "/Script/Slate",
    "/Script/SlateCore",
    "/Script/AIModule",
    "/Script/GameplayTasks",
    "/Script/GameplayTags",
    "/Script/GameplayAbilities",
    "/Script/NavigationSystem",
    "/Script/PhysicsCore",
    "/Script/Chaos",
    "/Script/ChaosVehicles",
    "/Script/Niagara",
    "/Script/MovieScene",
    "/Script/MovieSceneTracks",
    "/Script/LevelSequence",
    "/Script/InputCore",
    "/Script/EnhancedInput",
    "/Script/CommonUI",
    "/Script/CommonInput",
    "/Script/OnlineSubsystem",
    "/Script/OnlineSubsystemUtils",
    "/Script/AudioMixer",
    "/Script/AudioExtensions",
    "/Script/MediaAssets",
    "/Script/Landscape",
    "/Script/Foliage",
    "/Script/AnimGraphRuntime",
    "/Script/ClothingSystemRuntimeInterface",
    "/Script/ClothingSystemRuntimeCommon",
    "/Script/ClothingSystemRuntimeNv",
    "/Script/ApexDestruction",
    "/Script/GeometryCollectionEngine",
    "/Script/FieldSystemEngine",
    "/Script/CinematicCamera",
    "/Script/Paper2D",
    "/Script/ProceduralMeshComponent",
    "/Script/Synthesis",
    "/Script/DeveloperSettings",
    "/Script/NetCore",
    "/Script/MoviePlayer",
    "/Script/AssetRegistry",
    "/Script/PacketHandler",
    "/Script/Renderer",
];

fn is_engine_package(package: &str) -> bool {
    ENGINE_PACKAGES
        .iter()
        .any(|p| p.eq_ignore_ascii_case(package))
}

/// The first bytes of one object: where it is, its class, name and outer.
#[derive(Clone, Copy, Debug)]
pub struct Header {
    pub address: usize,
    pub class: usize,
    /// The raw `FName`: name id in the low half, number in the high half.
    pub name: u64,
    pub outer: usize,
}

/// Every object's header, with names looked up once and remembered.
pub struct Snapshot {
    tables: Tables,
    pub objects: Vec<Header>,
    index: HashMap<usize, usize>,
    names: HashMap<u32, String>,
    /// Class address â†’ is it the class asked for in `instances_of`, or a
    /// subclass of it. Cleared for each new question.
    subclass: HashMap<usize, bool>,
}

impl Snapshot {
    fn header(&self, address: usize) -> Option<Header> {
        self.index.get(&address).map(|&i| self.objects[i])
    }

    fn fname_text(&mut self, memory: &impl MemorySource, raw: u64) -> String {
        let id = raw as u32;
        let number = (raw >> 32) as u32;
        let text = match self.names.get(&id) {
            Some(text) => text.clone(),
            None => {
                let text = self.tables.name(memory, id).unwrap_or_else(|_| "?".into());
                self.names.insert(id, text.clone());
                text
            }
        };
        if number > 0 {
            format!("{text}_{}", number - 1)
        } else {
            text
        }
    }

    /// The name of the object at `address`.
    pub fn name(&mut self, memory: &impl MemorySource, address: usize) -> String {
        match self.header(address) {
            Some(h) => self.fname_text(memory, h.name),
            None => self
                .tables
                .object_name(memory, address)
                .unwrap_or_else(|_| "?".into()),
        }
    }

    /// `Outer.Outer.Name`, as the engine prints object paths.
    pub fn full_name(&mut self, memory: &impl MemorySource, address: usize) -> String {
        let mut parts = vec![self.name(memory, address)];
        let mut outer = self.header(address).map_or(0, |h| h.outer);
        while outer != 0 && parts.len() < 32 {
            parts.push(self.name(memory, outer));
            outer = self.header(outer).map_or(0, |h| h.outer);
        }
        parts.reverse();
        parts.join(".")
    }

    /// The class or struct called `name`, like `PlayerCharacter`.
    pub fn find_class(&mut self, memory: &impl MemorySource, name: &str) -> Option<usize> {
        let candidates: Vec<Header> = self.objects.clone();
        for h in candidates {
            if self.fname_text(memory, h.name) != name {
                continue;
            }
            let kind = self.name(memory, h.class);
            if kind.ends_with("Class") || kind == "ScriptStruct" {
                return Some(h.address);
            }
        }
        None
    }

    /// Is `class` the class `target` or one that extends it?
    fn extends(&mut self, memory: &impl MemorySource, class: usize, target: usize) -> bool {
        if let Some(&known) = self.subclass.get(&class) {
            return known;
        }
        let mut current = class;
        let mut found = false;
        for _ in 0..64 {
            if current == 0 {
                break;
            }
            if current == target {
                found = true;
                break;
            }
            current = read_ptr(memory, current + self.tables.layout.super_struct).unwrap_or(0);
        }
        self.subclass.insert(class, found);
        found
    }

    /// Live objects of `class` or of classes that extend it, without the
    /// class defaults (`Default__...`) that only hold starting values.
    pub fn instances_of(&mut self, memory: &impl MemorySource, class: usize) -> Vec<usize> {
        self.subclass.clear();
        let candidates: Vec<Header> = self.objects.clone();
        let mut out = Vec::new();
        for h in candidates {
            if !self.extends(memory, h.class, class) {
                continue;
            }
            if self.is_template(memory, h.address) {
                continue;
            }
            out.push(h.address);
        }
        out
    }

    /// A class default object or a part of one (`Default__Player.Health`).
    fn is_template(&mut self, memory: &impl MemorySource, address: usize) -> bool {
        let mut current = address;
        for _ in 0..32 {
            let Some(h) = self.header(current) else {
                return false;
            };
            if self.fname_text(memory, h.name).starts_with("Default__") {
                return true;
            }
            if h.outer == 0 {
                return false;
            }
            current = h.outer;
        }
        false
    }

    /// How many objects each class has, most first.
    pub fn class_counts(&mut self, memory: &impl MemorySource) -> Vec<(String, usize)> {
        let mut by_class: HashMap<usize, usize> = HashMap::new();
        for h in &self.objects {
            *by_class.entry(h.class).or_default() += 1;
        }
        let mut out: Vec<(String, usize)> = by_class
            .into_iter()
            .map(|(class, n)| (self.name(memory, class), n))
            .collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out
    }

    /// Live objects (not class defaults) grouped by their exact class.
    pub fn live_by_class(&mut self, memory: &impl MemorySource) -> HashMap<usize, Vec<usize>> {
        let candidates: Vec<Header> = self.objects.clone();
        let mut out: HashMap<usize, Vec<usize>> = HashMap::new();
        for h in candidates {
            if h.class == 0 || self.is_template(memory, h.address) {
                continue;
            }
            out.entry(h.class).or_default().push(h.address);
        }
        out
    }
}

/// A value Find values suggests: a field of a class that has live objects.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// The object's exact class, like `BP_PlayerCharacter_C`.
    pub class: String,
    /// The field's name.
    pub path: String,
    /// What the name says it is, like `health` (see [`value_names`]).
    pub kind: String,
    pub score: i32,
    pub max: bool,
    pub value_kind: Kind,
    /// The first object's value right now, if it could be read.
    pub value: Option<ModValue>,
    /// How many live objects have the class.
    pub count: usize,
    /// A readable name when the path names the value only by a code.
    pub label: Option<String>,
}

/// Classes with more live objects than this are scenery, not the player.
const MAX_INSTANCES: usize = 64;

/// Up to this many live objects a class is still read for the kinds every
/// gun or tool has its own of (one cheat keeps each one's own magazine full).
const MAX_ITEMS: usize = 1024;

/// What a class with many objects is read for.
const ITEM_KINDS: [&str; 2] = ["ammo", "durability"];

/// Engine classes that only show or animate the game. A widget's `Health`
/// is a health bar and an anim instance's `Speed` drives an animation:
/// changing them changes nothing, so Find values skips their subclasses.
const VIEW_CLASSES: &[&str] = &[
    "UserWidget",
    "Widget",
    "HUD",
    "AnimInstance",
    "AnimNotify",
    "AnimNotifyState",
    "CameraModifier",
    "PlayerCameraManager",
    "CameraShakeBase",
    "MatineeCameraShake",
];

/// The class (its name first, then its parents') only shows or animates
/// the game: a widget (`UMG_HealthBar_C`), a HUD or an animation.
fn only_shows(chain: &[String]) -> bool {
    chain
        .iter()
        .any(|name| VIEW_CLASSES.contains(&name.as_str()))
}

/// Engine classes that hold what things are, not how they are now: a
/// `DifficultySetting` or `ResourceData` asset. Changing one can still work,
/// for every object made from it, so their values only rank lower.
const DEFINITION_CLASSES: &[&str] = &["DataAsset", "PrimaryDataAsset", "DataTable", "CurveTable"];

/// How much lower a definition's values rank than a live object's.
const DEFINITION_PENALTY: i32 = 6;

impl Tables {
    /// Fields of live objects whose names look worth changing (health,
    /// money, god mode), best first. Looks inside struct fields and into
    /// maps of numbers (`Resources[Magnite]`). Reads memory only.
    pub fn discover(&self, memory: &impl MemorySource, snapshot: &mut Snapshot) -> Vec<Candidate> {
        let live = snapshot.live_by_class(memory);
        // Many classes share the same parents; each class's own fields are
        // read once. Engine classes count as having none.
        let mut own: HashMap<usize, Vec<Field>> = HashMap::new();
        let mut out = Vec::new();
        let mut guids: Vec<(usize, [u8; 16])> = Vec::new();
        for (&class, instances) in &live {
            if instances.len() > MAX_ITEMS {
                continue;
            }
            let items_only = instances.len() > MAX_INSTANCES;
            // The chain is read once, for its names and for its fields.
            let links = self.class_chain(memory, class).unwrap_or_default();
            let chain: Vec<String> = links
                .iter()
                .map(|&link| snapshot.name(memory, link))
                .collect();
            if only_shows(&chain) {
                continue;
            }
            let fields = self.chain_fields(memory, &mut own, &links);
            if fields.is_empty() {
                continue;
            }
            let class_name = snapshot.name(memory, class);
            let start = out.len();
            let mut walk = Walk {
                instances,
                own: &mut own,
                out: &mut out,
                guids: &mut guids,
                items_only,
            };
            self.walk(
                memory,
                &mut walk,
                &fields,
                0,
                "",
                std::slice::from_ref(&class_name),
                0,
                "",
            );
            if chain
                .iter()
                .any(|name| DEFINITION_CLASSES.contains(&name.as_str()))
            {
                for c in &mut out[start..] {
                    c.score -= DEFINITION_PENALTY;
                }
            }
        }
        out.extend(self.local_player_values(memory, snapshot));
        out.extend(self.local_component_values(memory, snapshot, &mut own));
        if !guids.is_empty() {
            let names = self.guid_names(memory, snapshot, &live, &mut own, &guids);
            for (index, guid) in &guids {
                if let (Some(c), Some(name)) = (out.get_mut(*index), names.get(guid)) {
                    c.label = Some(name.clone());
                }
            }
        }
        // Subclasses that share a declaring class give the same value once.
        let mut merged: Vec<Candidate> = Vec::new();
        let mut at: HashMap<(String, String), usize> = HashMap::new();
        for c in out {
            match at.get(&(c.class.clone(), c.path.clone())) {
                Some(&i) => merged[i].count += c.count,
                None => {
                    at.insert((c.class.clone(), c.path.clone()), merged.len());
                    merged.push(c);
                }
            }
        }
        merged.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.class.cmp(&b.class))
                .then_with(|| a.path.cmp(&b.path))
        });
        merged
    }

    /// The fields of `class` and its parents, without engine classes.
    fn declared_fields(
        &self,
        memory: &impl MemorySource,
        own: &mut HashMap<usize, Vec<Field>>,
        class: usize,
    ) -> Vec<Field> {
        let Ok(chain) = self.class_chain(memory, class) else {
            return Vec::new();
        };
        self.chain_fields(memory, own, &chain)
    }

    /// The fields of every class in `chain` (a class and its parents),
    /// without engine classes.
    fn chain_fields(
        &self,
        memory: &impl MemorySource,
        own: &mut HashMap<usize, Vec<Field>>,
        chain: &[usize],
    ) -> Vec<Field> {
        let mut fields = Vec::new();
        for &link in chain {
            let declared = own
                .entry(link)
                .or_insert_with(|| match self.package_of(memory, link) {
                    Ok(package) if !is_engine_package(&package) => {
                        self.own_fields(memory, link).unwrap_or_default()
                    }
                    _ => Vec::new(),
                });
            fields.extend(declared.iter().cloned());
        }
        fields
    }

    /// Adds the fields worth changing among `fields`, which start `rel`
    /// bytes into each object, and looks into structs and maps.
    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        memory: &impl MemorySource,
        walk: &mut Walk<'_>,
        fields: &[Field],
        rel: usize,
        prefix: &str,
        context: &[String],
        depth: usize,
        root: &str,
    ) {
        let first = walk.instances[0];
        for field in fields {
            // A field is offered on the class that declares it, so one
            // cheat covers every kind of weapon or enemy that has it.
            let class = if depth == 0 {
                field.owner.as_str()
            } else {
                root
            };
            let mut names: Vec<&str> = context.iter().map(String::as_str).collect();
            names.push(&field.owner);
            match field.kind.as_str() {
                "StructProperty" if depth < MAX_DEPTH => {
                    let Ok(inner) = self.struct_of(memory, field) else {
                        continue;
                    };
                    let inner_fields = walk
                        .own
                        .entry(inner)
                        .or_insert_with(|| match self.package_of(memory, inner) {
                            Ok(package) if !is_engine_package(&package) => {
                                self.own_fields(memory, inner).unwrap_or_default()
                            }
                            _ => Vec::new(),
                        })
                        .clone();
                    if inner_fields.is_empty() {
                        continue;
                    }
                    let mut deeper = context.to_vec();
                    deeper.push(field.name.clone());
                    self.walk(
                        memory,
                        walk,
                        &inner_fields,
                        rel + field.offset,
                        &format!("{prefix}{}.", field.name),
                        &deeper,
                        depth + 1,
                        class,
                    );
                }
                "MapProperty" => {
                    let Some(found) = value_names::classify(&field.name, &names, false)
                        .filter(|f| walk.wants(&f.kind))
                    else {
                        continue;
                    };
                    let Ok(info) = self.map_field(memory, field) else {
                        continue;
                    };
                    let Some(kind) = property_kind(&info.value_kind) else {
                        continue;
                    };
                    // Copies of a save object can be empty; use the first that is not.
                    let entries = walk
                        .instances
                        .iter()
                        .take(16)
                        .map(|&o| {
                            self.map_entries(memory, o + rel + field.offset, &info)
                                .unwrap_or_default()
                        })
                        .find(|e| !e.is_empty())
                        .unwrap_or_default();
                    for entry in entries.into_iter().take(MAX_MAP_ENTRIES) {
                        let Ok(key) = self.map_key_text(memory, entry, &info) else {
                            continue;
                        };
                        let place = Place {
                            object: first,
                            object_class: 0,
                            address: entry + info.value_offset,
                            kind,
                        };
                        let label = match info.key_kind.as_str() {
                            "ObjectProperty" => read_ptr(memory, entry)
                                .ok()
                                .map(|o| self.display_name(memory, walk.own, o, &key)),
                            _ => None,
                        };
                        if info.key_kind == "StructProperty" && info.key_size == 16 {
                            let mut guid = [0u8; 16];
                            if memory.read_into(entry, &mut guid).is_ok() {
                                walk.guids.push((walk.out.len(), guid));
                            }
                        }
                        walk.out.push(Candidate {
                            class: class.to_string(),
                            path: format!("{prefix}{}[{key}]", field.name),
                            kind: found.kind.clone(),
                            score: found.score,
                            max: found.max,
                            value_kind: kind,
                            value: read_value(memory, &place).ok(),
                            count: walk.instances.len(),
                            label,
                        });
                    }
                }
                _ => {
                    let is_bool = field.kind == "BoolProperty";
                    if !is_bool && property_kind(&field.kind).is_none() {
                        continue;
                    }
                    let Some(found) = value_names::classify(&field.name, &names, is_bool)
                        .filter(|f| walk.wants(&f.kind))
                    else {
                        continue;
                    };
                    let path = format!("{prefix}{}", field.name);
                    let Ok(place) = self.resolve(memory, first, &path) else {
                        continue;
                    };
                    walk.out.push(Candidate {
                        class: class.to_string(),
                        path,
                        kind: found.kind,
                        score: found.score,
                        max: found.max,
                        value_kind: place.kind,
                        value: read_value(memory, &place).ok(),
                        count: walk.instances.len(),
                        label: None,
                    });
                }
            }
        }
    }

    /// Names for GUID map keys: the object whose ID field (a 16-byte struct
    /// called something like `SavegameID` or `Guid`) holds the same GUID.
    /// In Deep Rock Galactic each mineral's `ResourceData` has one.
    fn guid_names(
        &self,
        memory: &impl MemorySource,
        snapshot: &mut Snapshot,
        live: &HashMap<usize, Vec<usize>>,
        own: &mut HashMap<usize, Vec<Field>>,
        wanted: &[(usize, [u8; 16])],
    ) -> HashMap<[u8; 16], String> {
        let wanted: std::collections::HashSet<[u8; 16]> = wanted.iter().map(|(_, g)| *g).collect();
        let mut out = HashMap::new();
        for (&class, instances) in live {
            let ids: Vec<usize> = self
                .declared_fields(memory, own, class)
                .into_iter()
                .filter(|f| f.kind == "StructProperty" && f.size == 16 && is_id_name(&f.name))
                .map(|f| f.offset)
                .collect();
            for offset in ids {
                for &object in instances {
                    let mut guid = [0u8; 16];
                    if memory.read_into(object + offset, &mut guid).is_ok()
                        && wanted.contains(&guid)
                        && !out.contains_key(&guid)
                    {
                        let name = snapshot.name(memory, object);
                        out.insert(guid, self.display_name(memory, own, object, &name));
                    }
                }
            }
            if out.len() == wanted.len() {
                break;
            }
        }
        out
    }
}

impl Tables {
    /// The name players see for `object`: its `Title` (or similar) text,
    /// or else a cleaned-up asset name.
    fn display_name(
        &self,
        memory: &impl MemorySource,
        own: &mut HashMap<usize, Vec<Field>>,
        object: usize,
        asset_name: &str,
    ) -> String {
        if let Ok(class) = self.class_of(memory, object) {
            let fields = self.declared_fields(memory, own, class);
            for title in TITLE_FIELDS {
                if let Some(text) = fields
                    .iter()
                    .find(|f| f.kind == "TextProperty" && f.name == *title)
                    .and_then(|f| text_at(memory, object + f.offset))
                {
                    return text;
                }
            }
        }
        readable_asset_name(asset_name)
    }
}

/// Engine fields of the player's character that every Unreal game has.
/// Find values skips engine classes, so these are added on their own,
/// reached through the local player so that enemies are left alone.
const PLAYER_ENGINE_FIELDS: &[&str] = &[
    "CharacterMovement.MaxWalkSpeed",
    "CharacterMovement.MaxWalkSpeedCrouched",
    "CharacterMovement.MaxAcceleration",
    "CharacterMovement.JumpZVelocity",
    "CharacterMovement.AirControl",
    "CharacterMovement.GravityScale",
    "CharacterMovement.MaxSwimSpeed",
    "CharacterMovement.MaxFlySpeed",
    "JumpMaxCount",
];

/// From the local player to the character it controls.
const LOCAL_CHARACTER: &str = "PlayerController.Character";

impl Tables {
    /// The movement values of the player's own character, as paths from
    /// `LocalPlayer` (there is one per player on this computer).
    fn local_player_values(
        &self,
        memory: &impl MemorySource,
        snapshot: &mut Snapshot,
    ) -> Vec<Candidate> {
        let Some(class) = snapshot.find_class(memory, "LocalPlayer") else {
            return Vec::new();
        };
        let instances = snapshot.instances_of(memory, class);
        let Some(&first) = instances.first() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for field in PLAYER_ENGINE_FIELDS {
            let path = format!("{LOCAL_CHARACTER}.{field}");
            let Ok(place) = self.resolve(memory, first, &path) else {
                continue;
            };
            let name = field.rsplit('.').next().unwrap_or(field);
            let is_bool = matches!(place.kind, Kind::Bool { .. });
            // The words say what it is; the path already makes it the player's.
            let found = value_names::classify(name, &["Player"], is_bool).or_else(|| {
                (*field == "CharacterMovement.GravityScale").then(|| value_names::NameMatch {
                    kind: "jump".into(),
                    score: value_names::MIN_SCORE,
                    // Named after the field, not "jump".
                    max: true,
                })
            });
            let Some(found) = found else {
                continue;
            };
            out.push(Candidate {
                class: "LocalPlayer".into(),
                path,
                kind: found.kind,
                // Above the same names found on other classes.
                score: found.score + 2,
                max: found.max,
                value_kind: place.kind,
                value: read_value(memory, &place).ok(),
                count: 1,
                label: None,
            });
        }
        out
    }

    /// The values of the components the player's own character holds
    /// (`HealthComponent.Health`), as paths from `LocalPlayer`. Enemies
    /// often have the same component: found by its class, a cheat would
    /// keep their health full too, but this way it changes only the player.
    fn local_component_values(
        &self,
        memory: &impl MemorySource,
        snapshot: &mut Snapshot,
        own: &mut HashMap<usize, Vec<Field>>,
    ) -> Vec<Candidate> {
        let Some(class) = snapshot.find_class(memory, "LocalPlayer") else {
            return Vec::new();
        };
        let Some(&first) = snapshot.instances_of(memory, class).first() else {
            return Vec::new();
        };
        let Some(pawn) = self.follow(memory, first, LOCAL_CHARACTER) else {
            return Vec::new();
        };
        let Ok(pawn_class) = self.class_of(memory, pawn) else {
            return Vec::new();
        };
        let Ok(pawn_chain) = self.class_chain(memory, pawn_class) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for holder in self.chain_fields(memory, own, &pawn_chain) {
            if holder.kind != "ObjectProperty" {
                continue;
            }
            // Only the character's own parts: not the enemy it aims at.
            let Ok(component) = read_ptr(memory, pawn + holder.offset) else {
                continue;
            };
            if component == 0 || read_ptr(memory, component + object::OUTER).ok() != Some(pawn) {
                continue;
            }
            let Ok(component_class) = self.class_of(memory, component) else {
                continue;
            };
            let Ok(chain) = self.class_chain(memory, component_class) else {
                continue;
            };
            let component_name = snapshot.name(memory, component_class);
            for field in self.chain_fields(memory, own, &chain) {
                let is_bool = field.kind == "BoolProperty";
                if !is_bool && property_kind(&field.kind).is_none() {
                    continue;
                }
                let context = ["Player", holder.name.as_str(), component_name.as_str()];
                let Some(found) = value_names::classify(&field.name, &context, is_bool) else {
                    continue;
                };
                let path = format!("{LOCAL_CHARACTER}.{}.{}", holder.name, field.name);
                let Ok(place) = self.resolve(memory, first, &path) else {
                    continue;
                };
                out.push(Candidate {
                    class: "LocalPlayer".into(),
                    path,
                    kind: found.kind,
                    // Above the same component found by its class.
                    score: found.score + 2,
                    max: found.max,
                    value_kind: place.kind,
                    value: read_value(memory, &place).ok(),
                    count: 1,
                    label: None,
                });
            }
        }
        out
    }

    /// The object at the end of a path of object fields, like
    /// `PlayerController.Character` from a `LocalPlayer`.
    fn follow(&self, memory: &impl MemorySource, object: usize, path: &str) -> Option<usize> {
        let mut current = object;
        for part in path.split('.') {
            let class = self.class_of(memory, current).ok()?;
            let field = self
                .fields(memory, class)
                .ok()?
                .into_iter()
                .find(|f| f.name == part)?;
            if field.kind != "ObjectProperty" {
                return None;
            }
            current = read_ptr(memory, current + field.offset).ok()?;
            if current == 0 {
                return None;
            }
        }
        Some(current)
    }
}

/// What [`Tables::walk`] adds to.
struct Walk<'a> {
    /// Live objects of the class; values are read from the first.
    instances: &'a [usize],
    own: &'a mut HashMap<usize, Vec<Field>>,
    out: &'a mut Vec<Candidate>,
    /// Candidates whose key is a GUID, to name afterwards.
    guids: &'a mut Vec<(usize, [u8; 16])>,
    /// The class has many objects: only what each item has its own of
    /// (see [`ITEM_KINDS`]).
    items_only: bool,
}

impl Walk<'_> {
    /// The walk keeps values of this kind.
    fn wants(&self, kind: &str) -> bool {
        !self.items_only || ITEM_KINDS.contains(&kind)
    }
}

/// How many structs deep Find values looks.
const MAX_DEPTH: usize = 3;
/// Entries of one map Find values lists.
const MAX_MAP_ENTRIES: usize = 64;

/// The fields that hold an object's name for players, best first.
const TITLE_FIELDS: &[&str] = &["Title", "DisplayName", "ItemName", "Name", "Label"];

/// The string of an `FText` at `addr`: the text data, then its localized
/// `FString` (a pointer and a length counting the closing zero).
fn text_at(memory: &impl MemorySource, addr: usize) -> Option<String> {
    let data = read_ptr(memory, addr).ok().filter(|&p| p != 0)?;
    let string = read_ptr(memory, data + 8).ok().filter(|&p| p != 0)?;
    let chars = read_ptr(memory, string).ok().filter(|&p| p != 0)?;
    let len = read_u32(memory, string + 8).ok()? as usize;
    if !(2..=128).contains(&len) {
        return None;
    }
    let mut bytes = vec![0u8; (len - 1) * 2];
    memory.read_into(chars, &mut bytes).ok()?;
    let wide: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16(&wide).ok()?;
    let text = text.trim();
    (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.to_string())
}

/// A field that holds an object's ID: `SavegameID`, `Guid`, `ItemId`.
fn is_id_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with("id") || lower.contains("guid")
}

/// A readable name from an asset name: `RES_CARVED_Magnite` is `Magnite`,
/// `BP_Health_Pack_C` is `Health Pack`. Leading all-caps tags and the
/// blueprint `_C` ending are dropped.
pub fn readable_asset_name(name: &str) -> String {
    let short = name.rsplit(['.', ':']).next().unwrap_or(name);
    let mut parts: Vec<&str> = short.split('_').filter(|p| !p.is_empty()).collect();
    if parts.len() > 1 && parts.last() == Some(&"C") {
        parts.pop();
    }
    while parts.len() > 1
        && parts[0]
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        parts.remove(0);
    }
    parts.join(" ")
}

/// Splits `Name[key]` into the name and the key.
fn split_key(part: &str) -> Result<(&str, Option<&str>)> {
    match part.split_once('[') {
        None => Ok((part, None)),
        Some((name, rest)) => match rest.strip_suffix(']') {
            Some(key) if !name.is_empty() && !key.is_empty() && !key.contains(['[', ']']) => {
                Ok((name, Some(key)))
            }
            _ => Err(Error::UnrealPath {
                reason: format!("{part} is not a field name or Field[key]."),
            }),
        },
    }
}

/// How a numeric property is stored, by the engine's type name.
fn property_kind(name: &str) -> Option<Kind> {
    Some(match name {
        "FloatProperty" => Kind::F32,
        "DoubleProperty" => Kind::F64,
        "IntProperty" | "UInt32Property" => Kind::I32,
        "Int64Property" => Kind::I64,
        "ByteProperty" => Kind::U8,
        _ => return None,
    })
}

/// The value at `place`.
pub fn read_value(memory: &impl MemorySource, place: &Place) -> Result<ModValue> {
    let mut bytes = [0u8; 8];
    let size = place.kind.size();
    memory.read_into(place.address, &mut bytes[..size])?;
    Ok(decode(place.kind, &bytes[..size]))
}

/// A value from the bytes of a place of kind `kind`.
pub fn decode(kind: Kind, bytes: &[u8]) -> ModValue {
    let at = |n: usize| bytes.get(n).copied().unwrap_or(0);
    let le4 = [at(0), at(1), at(2), at(3)];
    let le8 = [at(0), at(1), at(2), at(3), at(4), at(5), at(6), at(7)];
    match kind {
        Kind::F32 => ModValue::Float(f64::from(f32::from_le_bytes(le4))),
        Kind::F64 => ModValue::Float(f64::from_le_bytes(le8)),
        Kind::I32 => ModValue::Int(i64::from(i32::from_le_bytes(le4))),
        Kind::I64 => ModValue::Int(i64::from_le_bytes(le8)),
        Kind::U8 => ModValue::Int(i64::from(at(0))),
        Kind::Bool { mask } => ModValue::Bool(at(0) & mask != 0),
    }
}

/// The bytes to write for `value` at a place of kind `kind`. `current` is
/// the byte there now; a bool changes only its own bits of it.
pub fn encode(kind: Kind, value: ModValue, current: u8) -> Vec<u8> {
    let number = match value {
        ModValue::Bool(b) => f64::from(u8::from(b)),
        ModValue::Int(i) => i as f64,
        ModValue::Float(f) => f,
    };
    let int = number.round();
    match kind {
        Kind::F32 => (number as f32).to_le_bytes().to_vec(),
        Kind::F64 => number.to_le_bytes().to_vec(),
        Kind::I32 => (int.clamp(i32::MIN as f64, i32::MAX as f64) as i32)
            .to_le_bytes()
            .to_vec(),
        Kind::I64 => (int as i64).to_le_bytes().to_vec(),
        Kind::U8 => vec![int.clamp(0.0, 255.0) as u8],
        Kind::Bool { mask } => {
            if number != 0.0 {
                vec![current | mask]
            } else {
                vec![current & !mask]
            }
        }
    }
}

/// Name `id` in the old name array. An entry's index has the wide flag in
/// bit 0; the text ends with a zero.
fn array_name(
    memory: &impl MemorySource,
    chunks: usize,
    text_at: usize,
    id: u32,
) -> Result<String> {
    let id = id as usize;
    if id / NAME_CHUNK >= NAME_CHUNKS * 64 {
        return Err(Error::UnrealNotFound { what: "name" });
    }
    let chunk = read_ptr(memory, chunks + (id / NAME_CHUNK) * 8)?;
    if chunk == 0 {
        return Err(Error::UnrealNotFound { what: "name" });
    }
    let entry = read_ptr(memory, chunk + (id % NAME_CHUNK) * 8)?;
    if entry == 0 {
        return Err(Error::UnrealNotFound { what: "name" });
    }
    let wide = read_u32(memory, entry)? & 1 == 1;
    let mut text = String::new();
    let mut at = entry + text_at;
    // Read in small pieces: an entry is only as long as its name.
    while text.len() < MAX_NAME {
        if wide {
            let mut b = [0u8; 32];
            memory.read_into(at, &mut b)?;
            let units: Vec<u16> = b
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let end = units.iter().position(|&u| u == 0);
            text.push_str(&String::from_utf16_lossy(
                &units[..end.unwrap_or(units.len())],
            ));
            if end.is_some() {
                break;
            }
            at += 32;
        } else {
            let mut b = [0u8; 16];
            memory.read_into(at, &mut b)?;
            let end = b.iter().position(|&c| c == 0);
            text.extend(b[..end.unwrap_or(16)].iter().map(|&c| char::from(c)));
            if end.is_some() {
                break;
            }
            at += 16;
        }
    }
    if text.is_empty() {
        return Err(Error::UnrealNotFound { what: "name" });
    }
    Ok(text)
}

fn read_u16(memory: &impl MemorySource, addr: usize) -> Result<u16> {
    let mut b = [0u8; 2];
    memory.read_into(addr, &mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32(memory: &impl MemorySource, addr: usize) -> Result<u32> {
    let mut b = [0u8; 4];
    memory.read_into(addr, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_ptr(memory: &impl MemorySource, addr: usize) -> Result<usize> {
    let mut b = [0u8; 8];
    memory.read_into(addr, &mut b)?;
    Ok(u64::from_le_bytes(b) as usize)
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(b)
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

    /// A fake game: an exe whose data holds the two globals, and heap
    /// blocks for names, chunks and objects.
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

    fn region(base: usize, size: usize, kind: RegionKind) -> Region {
        Region {
            base,
            size,
            writable: true,
            executable: false,
            kind,
        }
    }

    fn put(bytes: &mut [u8], at: usize, data: &[u8]) {
        bytes[at..at + data.len()].copy_from_slice(data);
    }

    /// Adds a name to the block and returns its id.
    fn add_name(block: &mut Vec<u8>, text: &str) -> u32 {
        let id = (block.len() / 2) as u32;
        let header = (text.len() as u16) << 6 | 0b1_0101 << 1;
        block.extend_from_slice(&header.to_le_bytes());
        block.extend_from_slice(text.as_bytes());
        if block.len() % 2 == 1 {
            block.push(0);
        }
        id
    }

    fn fake_game() -> (Game, ModuleInfo, usize) {
        fake_game_with(false)
    }

    /// `new_ue5`: each object item starts with a flags word, the counters
    /// follow the chunk pointer count first, fields have a packed owner and
    /// their type description starts with a vtable; `Vector` (object 6)
    /// holds `X` and `Y`.
    fn fake_game_with(new_ue5: bool) -> (Game, ModuleInfo, usize) {
        let object_at = if new_ue5 { 8 } else { 0 };
        // Heap layout: name block at HEAP, chunk table, items, objects.
        let mut names = Vec::new();
        add_name(&mut names, "None");
        add_name(&mut names, "ByteProperty");
        let core = add_name(&mut names, "/Script/CoreUObject");
        let package = add_name(&mut names, "Package");
        let player = add_name(&mut names, "PlayerCharacter");
        let class = add_name(&mut names, "Class");
        let health = add_name(&mut names, "Health");
        let _ = health;
        let vector = add_name(&mut names, "Vector");
        let x = add_name(&mut names, "X");
        let y = add_name(&mut names, "Y");
        let float = add_name(&mut names, "FloatProperty");

        let names_at = HEAP;
        let chunks_at = HEAP + 0x1000;
        let items_at = HEAP + 0x2000;
        let objects_at = HEAP + 0x10000;
        let mut heap = vec![0u8; 0x20000];
        put(&mut heap, 0, &names);
        put(&mut heap, 0x1000, &(items_at as u64).to_le_bytes());

        // Objects: 0 = /Script/CoreUObject (a Package), 1 = Package class,
        // 2 = PlayerCharacter class, 3 and 4 = two PlayerCharacter_N.
        let object = |i: usize| objects_at + i * 0x80;
        let specs: [(u32, u32, usize, usize); 5] = [
            (core, 0, 1, 0),
            (package, 0, 5, 0),
            (player, 0, 5, 0),
            (player, 1, 2, 0),
            (player, 2, 2, 0),
        ];
        let mut count = 0;
        for (i, (id, number, class_index, outer)) in specs.iter().enumerate() {
            let at = object(i) - HEAP;
            put(
                &mut heap,
                at + object::CLASS,
                &(object(*class_index) as u64).to_le_bytes(),
            );
            put(&mut heap, at + object::NAME, &id.to_le_bytes());
            put(&mut heap, at + object::NAME + 4, &number.to_le_bytes());
            put(
                &mut heap,
                at + object::OUTER,
                &(*outer as u64).to_le_bytes(),
            );
            put(
                &mut heap,
                items_at - HEAP + i * ITEM_SIZE + object_at,
                &(object(i) as u64).to_le_bytes(),
            );
            count += 1;
        }
        // Object 5 is the "Class" class.
        let at = object(5) - HEAP;
        put(
            &mut heap,
            at + object::CLASS,
            &(object(5) as u64).to_le_bytes(),
        );
        put(&mut heap, at + object::NAME, &class.to_le_bytes());
        put(
            &mut heap,
            items_at - HEAP + 5 * ITEM_SIZE + object_at,
            &(object(5) as u64).to_le_bytes(),
        );
        count += 1;
        if new_ue5 {
            // Object 6 is Vector; its fields X and Y and their type
            // description live after the objects.
            let at = object(6) - HEAP;
            put(
                &mut heap,
                at + object::CLASS,
                &(object(5) as u64).to_le_bytes(),
            );
            put(&mut heap, at + object::NAME, &vector.to_le_bytes());
            put(
                &mut heap,
                items_at - HEAP + 6 * ITEM_SIZE + object_at,
                &(object(6) as u64).to_le_bytes(),
            );
            count += 1;
            let l = Layout::FPROPERTY_PACKED_OWNER;
            let (kind, fx, fy) = (HEAP + 0x18000, HEAP + 0x18100, HEAP + 0x18200);
            put(&mut heap, kind - HEAP + 8, &float.to_le_bytes());
            put(&mut heap, at + l.children, &(fx as u64).to_le_bytes());
            for (field, name, offset, next) in [(fx, x, 0u32, fy), (fy, y, 4, 0)] {
                let f = field - HEAP;
                put(&mut heap, f + l.field_class, &(kind as u64).to_le_bytes());
                put(&mut heap, f + l.field_next, &(next as u64).to_le_bytes());
                put(&mut heap, f + l.field_name, &name.to_le_bytes());
                put(&mut heap, f + l.element_size, &4u32.to_le_bytes());
                put(&mut heap, f + l.offset, &offset.to_le_bytes());
            }
        }
        // The array has to look busy enough to be believed.
        let num = 1500i32.max(count);

        let mut exe = vec![0u8; 0x1000];
        // FNamePool at +0x100: lock, CurrentBlock 0, cursor, Blocks[0].
        put(
            &mut exe,
            0x100 + BLOCKS_OFFSET,
            &(names_at as u64).to_le_bytes(),
        );
        put(&mut exe, 0x10C, &(names.len() as u32).to_le_bytes());
        // Object array at +0x400: max, count, max chunks, chunks at +0x10,
        // or count, max, chunks, max chunks at +0x08.
        put(&mut exe, 0x400, &(chunks_at as u64).to_le_bytes());
        let max = 0x21_0000i32;
        let max_chunks = (max as usize).div_ceil(CHUNK) as i32;
        let counters = if new_ue5 {
            [(0x408, num), (0x40C, max), (0x410, 1), (0x414, max_chunks)]
        } else {
            [(0x410, max), (0x414, num), (0x418, max_chunks), (0x41C, 1)]
        };
        for (at, value) in counters {
            put(&mut exe, at, &value.to_le_bytes());
        }

        let game = Game {
            regions: vec![
                (region(EXE, exe.len(), RegionKind::Image), exe),
                (region(HEAP, heap.len(), RegionKind::Private), heap),
            ],
        };
        let module = ModuleInfo {
            name: "Game-Win64-Shipping.exe".into(),
            path: PathBuf::from("Game-Win64-Shipping.exe"),
            base: EXE,
            size: 0x1000,
        };
        (game, module, object(3))
    }

    #[test]
    fn finds_the_tables_and_reads_names() {
        let (game, module, player) = fake_game();
        let tables = locate(&game, &module).unwrap();
        assert_eq!(tables.names, Names::Pool(EXE + 0x100));
        assert_eq!(
            tables.objects,
            Objects::Chunked {
                array: EXE + 0x400,
                count_at: 0x14,
                object_at: 0
            }
        );
        assert_eq!(tables.layout, Layout::FPROPERTY);
        assert_eq!(
            tables.object_name(&game, player).unwrap(),
            "PlayerCharacter_0"
        );
        let class = tables.class_of(&game, player).unwrap();
        assert_eq!(tables.object_name(&game, class).unwrap(), "PlayerCharacter");
    }

    /// An old game (UE 4.11 to 4.22): `GNames` points to a name array, the
    /// object array is flat, and fields are `UProperty` objects.
    fn old_game() -> (Game, ModuleInfo, usize) {
        const TABLE: usize = HEAP;
        const CHUNK_AT: usize = HEAP + 0x1000;
        const ENTRIES: usize = HEAP + 0x2000;
        const ITEMS: usize = HEAP + 0x8000;
        const OBJECTS: usize = HEAP + 0x20000;
        let mut heap = vec![0u8; 0x40000];
        put(&mut heap, TABLE - HEAP, &(CHUNK_AT as u64).to_le_bytes());
        let mut names: Vec<&str> = Vec::new();
        let mut name = |heap: &mut Vec<u8>, text: &'static str| -> u32 {
            if let Some(i) = names.iter().position(|&n| n == text) {
                return i as u32;
            }
            let id = names.len();
            names.push(text);
            let entry = ENTRIES + id * 0x40;
            put(heap, entry - HEAP, &((id as u32) << 1).to_le_bytes());
            put(heap, entry - HEAP + 0x10, text.as_bytes());
            put(
                heap,
                CHUNK_AT - HEAP + id * 8,
                &(entry as u64).to_le_bytes(),
            );
            id as u32
        };
        name(&mut heap, "None");
        name(&mut heap, "ByteProperty");

        // Objects in slot order; (name, class slot).
        let specs: &[(&'static str, usize)] = &[
            ("/Script/CoreUObject", 1), // 0
            ("Package", 2),             // 1
            ("Class", 2),               // 2
            ("ScriptStruct", 2),        // 3
            ("Struct", 2),              // 4
            ("Field", 2),               // 5
            ("FloatProperty", 2),       // 6
            ("StructProperty", 2),      // 7
            ("Function", 2),            // 8
            ("Vector", 3),              // 9
            ("Transform", 3),           // 10
            ("X", 6),                   // 11
            ("Y", 6),                   // 12
            ("Z", 6),                   // 13
            ("Translation", 7),         // 14
            ("PlayerCharacter", 2),     // 15
            ("Jump", 8),                // 16
            ("Health", 6),              // 17
            ("Spot", 7),                // 18
            ("PlayerCharacter_0", 15),  // 19
            // The local player, its controller and a hero with a health
            // component; an enemy has the same component.
            ("ObjectProperty", 2),      // 20
            ("LocalPlayer", 2),         // 21
            ("PlayerController", 20),   // 22: LocalPlayer.PlayerController
            ("PlayerController", 2),    // 23
            ("Character", 20),          // 24: PlayerController.Character
            ("HealthComponent", 2),     // 25
            ("Health", 6),              // 26: HealthComponent.Health
            ("Hero", 2),                // 27
            ("HealthComp", 20),         // 28: Hero.HealthComp
            ("Target", 20),             // 29: Hero.Target
            ("LocalPlayer_0", 21),      // 30
            ("PlayerController_0", 23), // 31
            ("Hero_0", 27),             // 32
            ("HealthComponent_0", 25),  // 33: the hero's
            ("Enemy_0", 27),            // 34
            ("HealthComponent_1", 25),  // 35: the enemy's
        ];
        let object = |i: usize| OBJECTS + i * 0x100;
        for (i, &(text, class)) in specs.iter().enumerate() {
            let id = name(&mut heap, text);
            let at = object(i) - HEAP;
            put(
                &mut heap,
                at + object::CLASS,
                &(object(class) as u64).to_le_bytes(),
            );
            put(&mut heap, at + object::NAME, &id.to_le_bytes());
            put(
                &mut heap,
                ITEMS - HEAP + i * ITEM_SIZE,
                &(object(i) as u64).to_le_bytes(),
            );
        }
        // The objects' names are plain: PlayerCharacter_0 is its own name.
        let ptr = |heap: &mut Vec<u8>, at: usize, to: usize| {
            put(heap, at - HEAP, &(to as u64).to_le_bytes());
        };
        let u32_put =
            |heap: &mut Vec<u8>, at: usize, v: u32| put(heap, at - HEAP, &v.to_le_bytes());
        // UStruct: SuperStruct 0x30, Children 0x38. UField::Next 0x28.
        // UProperty: ArrayDim 0x30, ElementSize 0x34, Offset 0x44; 0x70 bytes.
        ptr(&mut heap, object(4) + 0x30, object(5));
        let property = |heap: &mut Vec<u8>, slot: usize, size: u32, offset: u32, next: usize| {
            u32_put(heap, object(slot) + 0x30, 1);
            u32_put(heap, object(slot) + 0x34, size);
            u32_put(heap, object(slot) + 0x44, offset);
            if next != 0 {
                put(
                    heap,
                    object(slot) + 0x28 - HEAP,
                    &(object(next) as u64).to_le_bytes(),
                );
            }
        };
        ptr(&mut heap, object(9) + 0x38, object(11));
        property(&mut heap, 11, 4, 0, 12);
        property(&mut heap, 12, 4, 4, 13);
        property(&mut heap, 13, 4, 8, 0);
        ptr(&mut heap, object(10) + 0x38, object(14));
        property(&mut heap, 14, 12, 0x10, 0);
        ptr(&mut heap, object(14) + 0x70, object(9));
        // PlayerCharacter: a function first, then Health and Spot.
        ptr(&mut heap, object(15) + 0x38, object(16));
        ptr(&mut heap, object(16) + 0x28, object(17));
        property(&mut heap, 17, 4, 0x80, 18);
        property(&mut heap, 18, 12, 0x90, 0);
        ptr(&mut heap, object(18) + 0x70, object(9));
        // LocalPlayer.PlayerController at +0x30, PlayerController.Character
        // at +0x30, HealthComponent.Health at +0x40, Hero.HealthComp at +0x50
        // and Hero.Target (the enemy's health component, not a part of the
        // hero) at +0x58.
        ptr(&mut heap, object(21) + 0x38, object(22));
        property(&mut heap, 22, 8, 0x30, 0);
        ptr(&mut heap, object(23) + 0x38, object(24));
        property(&mut heap, 24, 8, 0x30, 0);
        ptr(&mut heap, object(25) + 0x38, object(26));
        property(&mut heap, 26, 4, 0x40, 0);
        ptr(&mut heap, object(27) + 0x38, object(28));
        property(&mut heap, 28, 8, 0x50, 29);
        property(&mut heap, 29, 8, 0x58, 0);
        ptr(&mut heap, object(30) + 0x30, object(31));
        ptr(&mut heap, object(31) + 0x30, object(32));
        ptr(&mut heap, object(32) + 0x50, object(33));
        ptr(&mut heap, object(32) + 0x58, object(35));
        ptr(&mut heap, object(34) + 0x50, object(35));
        // Components belong to their actor (their outer).
        ptr(&mut heap, object(33) + object::OUTER, object(32));
        ptr(&mut heap, object(35) + object::OUTER, object(34));
        put(&mut heap, object(33) + 0x40 - HEAP, &75.0f32.to_le_bytes());
        put(&mut heap, object(35) + 0x40 - HEAP, &10.0f32.to_le_bytes());

        let mut exe = vec![0u8; 0x1000];
        // GNames at +0x100, FFixedUObjectArray at +0x400.
        put(&mut exe, 0x100, &(TABLE as u64).to_le_bytes());
        put(&mut exe, 0x400, &(ITEMS as u64).to_le_bytes());
        put(&mut exe, 0x408, &0x10000i32.to_le_bytes());
        put(&mut exe, 0x40C, &1500i32.to_le_bytes());
        let game = Game {
            regions: vec![
                (region(EXE, exe.len(), RegionKind::Image), exe),
                (region(HEAP, heap.len(), RegionKind::Private), heap),
            ],
        };
        let module = ModuleInfo {
            name: "Old-Win64-Shipping.exe".into(),
            path: PathBuf::from("Old-Win64-Shipping.exe"),
            base: EXE,
            size: 0x1000,
        };
        (game, module, object(19))
    }

    #[test]
    fn reads_newer_ue5_items_and_fields() {
        let (game, module, player) = fake_game_with(true);
        let tables = locate(&game, &module).unwrap();
        assert_eq!(
            tables.objects,
            Objects::Chunked {
                array: EXE + 0x400,
                count_at: 0x08,
                object_at: 8
            }
        );
        assert_eq!(
            tables.layout,
            Layout {
                class_name_at: 8,
                ..Layout::FPROPERTY_PACKED_OWNER
            }
        );
        assert_eq!(tables.object_count(&game).unwrap(), 1500);
        assert_eq!(
            tables.object_name(&game, player).unwrap(),
            "PlayerCharacter_0"
        );
        let vector = tables
            .snapshot(&game)
            .unwrap()
            .find_class(&game, "Vector")
            .unwrap();
        let fields: Vec<String> = tables
            .own_fields(&game, vector)
            .unwrap()
            .into_iter()
            .map(|f| format!("{} {} +{}", f.name, f.kind, f.offset))
            .collect();
        assert_eq!(fields, ["X FloatProperty +0", "Y FloatProperty +4"]);
    }

    #[test]
    fn reads_old_engines_too() {
        let (game, module, player) = old_game();
        let tables = locate(&game, &module).unwrap();
        assert_eq!(
            tables.names,
            Names::Array {
                chunks: HEAP,
                text_at: 0x10
            }
        );
        assert_eq!(tables.objects, Objects::Flat(EXE + 0x400));
        let l = tables.layout;
        assert!(l.uproperty);
        assert_eq!(
            (l.super_struct, l.children, l.field_next),
            (0x30, 0x38, 0x28)
        );
        assert_eq!(
            (l.element_size, l.offset, l.property_size),
            (0x34, 0x44, 0x70)
        );
        assert_eq!(
            tables.object_name(&game, player).unwrap(),
            "PlayerCharacter_0"
        );
        let class = tables.class_of(&game, player).unwrap();
        let fields: Vec<String> = tables
            .fields(&game, class)
            .unwrap()
            .into_iter()
            .map(|f| format!("{} {}", f.name, f.kind))
            .collect();
        assert_eq!(fields, ["Health FloatProperty", "Spot StructProperty"]);
        let health = tables.resolve(&game, player, "Health").unwrap();
        assert_eq!((health.address, health.kind), (player + 0x80, Kind::F32));
        let y = tables.resolve(&game, player, "Spot.Y").unwrap();
        assert_eq!(y.address, player + 0x94);
    }

    #[test]
    fn finds_the_players_own_component_through_the_local_player() {
        let (game, module, _) = old_game();
        let tables = locate(&game, &module).unwrap();
        let mut snapshot = tables.snapshot(&game).unwrap();
        let mut own = HashMap::new();
        let found = tables.local_component_values(&game, &mut snapshot, &mut own);
        // The hero's health, not the enemy's that Hero.Target points at.
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].class, "LocalPlayer");
        assert_eq!(
            found[0].path,
            "PlayerController.Character.HealthComp.Health"
        );
        assert_eq!(found[0].kind, "health");
        assert_eq!(found[0].value, Some(ModValue::Float(75.0)));
    }

    #[test]
    fn counts_objects_by_class() {
        let (game, module, _) = fake_game();
        let tables = locate(&game, &module).unwrap();
        let mut snapshot = tables.snapshot(&game).unwrap();
        let counts = snapshot.class_counts(&game);
        assert_eq!(counts[0], ("Class".to_string(), 3));
        assert!(counts.contains(&("PlayerCharacter".to_string(), 2)));
        let class = snapshot.find_class(&game, "PlayerCharacter").unwrap();
        assert_eq!(snapshot.instances_of(&game, class).len(), 2);
        assert_eq!(snapshot.find_class(&game, "Nothing"), None);
    }

    #[test]
    fn widgets_and_animations_only_show_the_game() {
        let chain = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert!(only_shows(&chain(&[
            "UMG_HealthWarningFrame_C",
            "UserWidget",
            "Widget",
            "Visual",
            "Object"
        ])));
        assert!(only_shows(&chain(&[
            "ANS_SuperArmor_C",
            "AnimNotifyState",
            "Object"
        ])));
        assert!(only_shows(&chain(&[
            "ABP_Player_C",
            "CharacterAnimInstance",
            "AnimInstance",
            "Object"
        ])));
        assert!(!only_shows(&chain(&[
            "HealthComponent",
            "ActorComponent",
            "Object"
        ])));
    }

    #[test]
    fn map_keys_split_from_field_names() {
        assert_eq!(split_key("Credits").ok(), Some(("Credits", None)));
        assert_eq!(
            split_key("OwnedResources[76D8DEAA-407D226C]").ok(),
            Some(("OwnedResources", Some("76D8DEAA-407D226C")))
        );
        for bad in ["A[", "A[]", "[x]", "A[x]y", "A[x[y]]"] {
            assert!(split_key(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn asset_names_read_like_names() {
        assert_eq!(readable_asset_name("RES_CARVED_Magnite"), "Magnite");
        assert_eq!(
            readable_asset_name("RES_EMBED_Compressed_Gold"),
            "Compressed Gold"
        );
        assert_eq!(readable_asset_name("BP_Health_Pack_C"), "Health Pack");
        assert_eq!(readable_asset_name("/Game/X.RES_DataCell"), "DataCell");
        assert_eq!(readable_asset_name("ABC"), "ABC");
    }

    #[test]
    fn values_round_trip_and_bools_keep_other_bits() {
        for (kind, value) in [
            (Kind::F32, ModValue::Float(2.5)),
            (Kind::F64, ModValue::Float(-0.125)),
            (Kind::I32, ModValue::Int(-7)),
            (Kind::I64, ModValue::Int(1 << 40)),
            (Kind::U8, ModValue::Int(200)),
        ] {
            assert_eq!(decode(kind, &encode(kind, value, 0)), value, "{kind:?}");
        }
        let bit = Kind::Bool { mask: 0b100 };
        assert_eq!(encode(bit, ModValue::Bool(true), 0b0001), vec![0b0101]);
        assert_eq!(encode(bit, ModValue::Bool(false), 0b1111), vec![0b1011]);
        assert_eq!(decode(bit, &[0b0100]), ModValue::Bool(true));
        assert_eq!(decode(bit, &[0b1011]), ModValue::Bool(false));
        assert_eq!(encode(Kind::U8, ModValue::Int(999), 0), vec![255]);
    }

    #[test]
    fn object_array_counters_must_fit_together() {
        assert!(fits_object_array(0x21_0000, 150_000, 33, 3));
        assert!(!fits_object_array(0x21_0000, 150_000, 32, 3));
        assert!(!fits_object_array(0x21_0000, 500, 33, 1));
        assert!(!fits_object_array(100, 50, 1, 1));
    }

    #[test]
    fn missing_tables_are_a_clear_error() {
        let game = Game {
            regions: vec![(region(EXE, 0x100, RegionKind::Image), vec![0; 0x100])],
        };
        let module = ModuleInfo {
            name: "x.exe".into(),
            path: PathBuf::from("x.exe"),
            base: EXE,
            size: 0x100,
        };
        assert!(matches!(
            locate(&game, &module),
            Err(Error::UnrealNotFound { .. })
        ));
    }
}

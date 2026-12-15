//! C++ class names from MSVC run-time type information (RTTI), read from
//! outside the game. Games built with Visual C++ keep, for every class with
//! virtual functions, a record with the class's name next to its table of
//! functions (vtable). Every object of the class starts with a pointer to
//! that table, so the objects of a class can be found by looking for it.
//!
//! The 64-bit layout: the type descriptor holds the decorated name
//! (`.?AVCBasePlayer@@`) 16 bytes in; a complete object locator holds the
//! signature 1, the object offset 0 and the module-relative addresses of
//! the type descriptor and of itself; the vtable's slot before the first
//! function points to the locator.

use std::collections::HashMap;

use crate::Result;
use crate::memory::{MemorySource, RegionKind};
use crate::process::ModuleInfo;

/// A module's memory, read in full.
pub struct ModuleImage {
    pub base: usize,
    pub parts: Vec<(usize, Vec<u8>)>,
}

impl ModuleImage {
    /// Reads every readable part of `module`.
    pub fn read(memory: &impl MemorySource, module: &ModuleInfo) -> Result<Self> {
        let end = module.base + module.size;
        let mut parts = Vec::new();
        for region in memory.regions()? {
            if region.base + region.size <= module.base || region.base >= end {
                continue;
            }
            let start = region.base.max(module.base);
            let size = (region.base + region.size).min(end) - start;
            let mut bytes = vec![0u8; size];
            if memory.read_into(start, &mut bytes).is_ok() {
                parts.push((start, bytes));
            }
        }
        Ok(ModuleImage {
            base: module.base,
            parts,
        })
    }

    /// The bytes at `address`, up to the end of its part.
    pub fn at(&self, address: usize) -> Option<&[u8]> {
        self.parts.iter().find_map(|(base, bytes)| {
            (address >= *base && address < base + bytes.len()).then(|| &bytes[address - base..])
        })
    }

    pub fn contains(&self, address: usize) -> bool {
        self.at(address).is_some()
    }

    pub fn u32(&self, address: usize) -> Option<u32> {
        let b = self.at(address)?.get(..4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn u64(&self, address: usize) -> Option<u64> {
        let b = self.at(address)?.get(..8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Some(u64::from_le_bytes(a))
    }

    /// The zero-terminated text at `address`, if it is a plain C++ name.
    pub fn identifier(&self, address: usize) -> Option<&str> {
        let bytes = self.at(address)?;
        let end = bytes.iter().take(128).position(|&b| b == 0)?;
        let text = std::str::from_utf8(&bytes[..end]).ok()?;
        let first = text.chars().next()?;
        let plain = (first.is_ascii_alphabetic() || first == '_')
            && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        plain.then_some(text)
    }
}

/// Every class's primary vtable in the module, by the class's plain name
/// (`CBasePlayer`, or `ClientSoldierEntity` for `fb::ClientSoldierEntity`).
/// Of classes with the same plain name, the first in the module.
pub fn vtables(image: &ModuleImage) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for (name, vtable) in all_vtables(image) {
        out.entry(name).or_insert(vtable);
    }
    out
}

/// The primary vtables of every class called `class`: in any namespace
/// (MSVC, where `core_bind::Engine` and `Engine` are both `Engine`), or the
/// class itself (Itanium). The objects tell which one is wanted.
pub fn vtables_named(image: &ModuleImage, class: &str) -> Vec<usize> {
    let mut out: Vec<usize> = all_vtables(image)
        .into_iter()
        .filter(|(name, _)| name == class)
        .map(|(_, vtable)| vtable)
        .collect();
    if out.is_empty() {
        out.extend(itanium_vtable(image, class));
    }
    out
}

/// Every primary vtable in the module (MSVC) with its class's plain name,
/// in address order.
fn all_vtables(image: &ModuleImage) -> Vec<(String, usize)> {
    // Type descriptors, by their module-relative address.
    let mut descriptors: HashMap<u32, String> = HashMap::new();
    for (base, bytes) in &image.parts {
        let mut at = 0;
        while let Some(found) = find(&bytes[at..], b".?AV") {
            let start = at + found;
            at = start + 4;
            let Some(end) = find(&bytes[at..bytes.len().min(at + 128)], b"@@\0") else {
                continue;
            };
            // `Name@fb` is `fb::Name`; the plain name is what the game's
            // own type lists use.
            let name = bytes[at..at + end]
                .split(|&c| c == b'@')
                .next()
                .unwrap_or_default();
            if start < 16
                || name.is_empty()
                || !name.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_')
            {
                continue;
            }
            let descriptor = base + start - 16;
            if let Ok(rva) = u32::try_from(descriptor - image.base) {
                descriptors.insert(rva, String::from_utf8_lossy(name).into_owned());
            }
        }
    }
    if descriptors.is_empty() {
        return Vec::new();
    }
    // Complete object locators of primary vtables (object offset 0).
    let mut locators: HashMap<usize, &str> = HashMap::new();
    for (base, bytes) in &image.parts {
        let mut at = 0;
        while at + 24 <= bytes.len() {
            let u = |o: usize| {
                u32::from_le_bytes([
                    bytes[at + o],
                    bytes[at + o + 1],
                    bytes[at + o + 2],
                    bytes[at + o + 3],
                ])
            };
            if u(0) == 1 && u(4) == 0 {
                let own = base + at;
                if let Some(name) = descriptors.get(&u(12))
                    && (u(20) as usize) + image.base == own
                {
                    locators.insert(own, name);
                }
            }
            at += 4;
        }
    }
    // A vtable's slot -1 points to its locator.
    let mut out = Vec::new();
    for (base, bytes) in &image.parts {
        let mut at = 0;
        while at + 16 <= bytes.len() {
            let value = u64_at(bytes, at) as usize;
            if let Some(name) = locators.get(&value) {
                out.push(((*name).to_string(), base + at + 8));
            }
            at += 8;
        }
    }
    out
}

/// The primary vtable of `class` in a module built with GCC or Clang
/// (MinGW): the Itanium ABI keeps the class's name as `<length><name>`
/// in a type info record, and the vtable's slot before the first function
/// points to that record (with the object offset 0 before it).
pub fn itanium_vtable(image: &ModuleImage, class: &str) -> Option<usize> {
    let mangled = format!("{}{class}\0", class.len());
    let mut names = Vec::new();
    for (base, bytes) in &image.parts {
        let mut at = 0;
        while let Some(found) = find(&bytes[at..], mangled.as_bytes()) {
            let start = at + found;
            at = start + 1;
            // Not the tail of a longer name, like `22MyGDScriptInstance`.
            if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
                continue;
            }
            names.push(base + start);
        }
    }
    let pointing_at = |targets: &[usize]| -> Vec<usize> {
        let mut out = Vec::new();
        for (base, bytes) in &image.parts {
            let mut at = 0;
            while at + 8 <= bytes.len() {
                if targets.contains(&(u64_at(bytes, at) as usize)) {
                    out.push(base + at);
                }
                at += 8;
            }
        }
        out
    };
    // A type info: its own vtable, then the name.
    let infos: Vec<usize> = pointing_at(&names)
        .into_iter()
        .map(|slot| slot - 8)
        .filter(|info| image.u64(*info).is_some_and(|v| v != 0))
        .collect();
    if infos.is_empty() {
        return None;
    }
    pointing_at(&infos)
        .into_iter()
        .find(|slot| image.u64(slot - 8) == Some(0))
        .map(|slot| slot + 8)
}

/// The primary vtable of `class`, from MSVC or Itanium type information.
pub fn vtable_of(image: &ModuleImage, class: &str) -> Option<usize> {
    vtables(image)
        .remove(class)
        .or_else(|| itanium_vtable(image, class))
}

/// How many cores a look through a game's heap uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// Every core: someone waits for the answer.
    Now,
    /// A few cores: a look nobody waits for, made while the game is played,
    /// leaves the rest of the computer to the game.
    Background,
}

impl Pace {
    /// How many threads read the heap at this pace.
    pub fn threads(self) -> usize {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        match self {
            Pace::Now => cores.clamp(1, 16),
            Pace::Background => (cores / 4).clamp(1, 4),
        }
    }
}

/// The objects that start with one of `vtables`: for each vtable, how many
/// there are and the first `keep`. Reads the game's own memory (heap), a
/// piece at a time, with every core.
pub fn instances(
    memory: &impl MemorySource,
    vtables: &std::collections::HashSet<usize>,
    keep: usize,
) -> Result<HashMap<usize, (usize, Vec<usize>)>> {
    instances_at(memory, vtables, keep, Pace::Now)
}

/// [`instances`], with as many cores as `pace` gives.
pub fn instances_at(
    memory: &impl MemorySource,
    vtables: &std::collections::HashSet<usize>,
    keep: usize,
    pace: Pace,
) -> Result<HashMap<usize, (usize, Vec<usize>)>> {
    const PIECE: usize = 1 << 20;
    if vtables.is_empty() {
        return Ok(HashMap::new());
    }
    // Most memory holds no pointer near the vtables: a range check skips
    // it before the set is asked (games have gigabytes of heap).
    let lo = *vtables.iter().min().unwrap_or(&0) as u64;
    let hi = *vtables.iter().max().unwrap_or(&0) as u64;
    // The heap, in pieces, read by every core at once.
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
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = pace.threads();
    let parts: Vec<HashMap<usize, (usize, Vec<usize>)>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut out: HashMap<usize, (usize, Vec<usize>)> = HashMap::new();
                    let mut buf = vec![0u8; PIECE];
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(&(start, len)) = pieces.get(i) else {
                            break;
                        };
                        let piece = &mut buf[..len];
                        if memory.read_into(start, piece).is_err() {
                            continue;
                        }
                        for (j, word) in piece.chunks_exact(8).enumerate() {
                            let value = u64::from_le_bytes(word.try_into().unwrap_or_default());
                            if value < lo || value > hi || !vtables.contains(&(value as usize)) {
                                continue;
                            }
                            let entry = out.entry(value as usize).or_default();
                            entry.0 += 1;
                            // Each core reads its pieces in address order,
                            // so its first `keep` are its lowest.
                            if entry.1.len() < keep {
                                entry.1.push(start + j * 8);
                            }
                        }
                    }
                    out
                })
            })
            .collect();
        workers.into_iter().filter_map(|w| w.join().ok()).collect()
    });
    let mut out: HashMap<usize, (usize, Vec<usize>)> = HashMap::new();
    for part in parts {
        for (vtable, (count, objects)) in part {
            let entry = out.entry(vtable).or_default();
            entry.0 += count;
            entry.1.extend(objects);
        }
    }
    // The same objects whichever core found them: lowest addresses first.
    for (_, objects) in out.values_mut() {
        objects.sort_unstable();
        objects.truncate(keep);
    }
    Ok(out)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(b)
}

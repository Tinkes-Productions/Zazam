//! Freezing values from outside the game: writing the same bytes again and
//! again so the game cannot change them.
//!
//! The list itself does not run a thread. The caller calls [`FreezeList::tick`]
//! in its own loop (the CLI every 50 ms, later the app), which keeps this code
//! easy to test and lets the caller decide how often to write.
//!
//! Every value's original bytes are saved when it is frozen, and put back on
//! unfreeze, so a detach leaves the game as it was. A refill ([`Refill`]) is
//! the exception: the game moves that value itself, so it stays as it is.

use crate::memory::MemorySink;
use crate::pointer::Location;
use crate::process::ModuleInfo;
use crate::{Error, Result};

/// One value that could not be written on a tick.
#[derive(Debug)]
pub struct FreezeProblem {
    pub id: String,
    pub error: Error,
}

/// What happened to the original value on unfreeze.
#[derive(Debug, PartialEq, Eq)]
pub enum Restore {
    /// The original bytes were written back.
    Restored,
    /// The value is somewhere else now (the game made a new object, for
    /// example after a respawn), so the old bytes were not written anywhere.
    Moved,
    /// The pointer path leads nowhere right now, so nothing was written.
    Unreachable,
    /// A refill: the game moved the value itself, so it stays as it is.
    Left,
}

/// A freeze that lets the value move and writes the bytes only while the
/// value there reads below `below` (health filled up below a quarter).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Refill {
    pub number: Number,
    pub below: f64,
}

impl Refill {
    /// Do these bytes, read now, need filling up?
    fn wants(&self, now: &[u8]) -> bool {
        self.number.read(now).is_some_and(|n| n < self.below)
    }
}

/// How the bytes of a refilled value read as a number (little-endian).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Number {
    U8,
    I32,
    I64,
    F32,
    F64,
}

impl Number {
    fn read(self, bytes: &[u8]) -> Option<f64> {
        Some(match self {
            Number::U8 => f64::from(*bytes.first()?),
            Number::I32 => f64::from(i32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)),
            Number::I64 => i64::from_le_bytes(bytes.get(..8)?.try_into().ok()?) as f64,
            Number::F32 => f64::from(f32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)),
            Number::F64 => f64::from_le_bytes(bytes.get(..8)?.try_into().ok()?),
        })
        .filter(|n| !n.is_nan())
    }
}

struct Entry {
    id: String,
    location: Location,
    bytes: Vec<u8>,
    /// Where the value was when it was frozen, and what it was then.
    original_address: usize,
    original: Vec<u8>,
    /// Written only when the value is low, and never put back.
    refill: Option<Refill>,
}

/// The values that are frozen right now.
#[derive(Default)]
pub struct FreezeList {
    entries: Vec<Entry>,
}

impl FreezeList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Freezes `bytes` at `location` under `id` and writes them once now.
    ///
    /// Fails if the location cannot be reached or written right now, so a
    /// wrong address is reported at once instead of failing quietly on every
    /// tick. Freezing an id again changes its bytes but keeps the original
    /// saved the first time. A location with an AOB start is pinned
    /// ([`Location::pinned`]) so the code search happens only once.
    pub fn freeze(
        &mut self,
        id: &str,
        location: Location,
        bytes: Vec<u8>,
        modules: &[ModuleInfo],
        memory: &impl MemorySink,
    ) -> Result<()> {
        self.keep(id, location, bytes, None, modules, memory)
    }

    /// Like [`freeze`](Self::freeze), but the bytes are written (now and on
    /// each tick) only while the value reads below `refill.below`, and
    /// unfreeze leaves the value as the game has it.
    pub fn refill(
        &mut self,
        id: &str,
        location: Location,
        bytes: Vec<u8>,
        refill: Refill,
        modules: &[ModuleInfo],
        memory: &impl MemorySink,
    ) -> Result<()> {
        self.keep(id, location, bytes, Some(refill), modules, memory)
    }

    fn keep(
        &mut self,
        id: &str,
        location: Location,
        bytes: Vec<u8>,
        refill: Option<Refill>,
        modules: &[ModuleInfo],
        memory: &impl MemorySink,
    ) -> Result<()> {
        // An AOB start is searched for once here, not on every tick.
        let location = location.pinned(modules, memory)?;
        let address = location.resolve(modules, memory)?;
        let mut original = vec![0u8; bytes.len()];
        memory.read_into(address, &mut original)?;
        if refill.is_none_or(|r| r.wants(&original)) {
            memory.write_from(address, &bytes)?;
        }

        match self.entries.iter_mut().find(|e| e.id == id) {
            Some(entry) => {
                // Keep the first original only if it still describes the same spot.
                if entry.original_address != address || entry.original.len() != bytes.len() {
                    entry.original_address = address;
                    entry.original = original;
                }
                entry.location = location;
                entry.bytes = bytes;
                entry.refill = refill;
            }
            None => self.entries.push(Entry {
                id: id.to_string(),
                location,
                bytes,
                original_address: address,
                original,
                refill,
            }),
        }
        Ok(())
    }

    /// Writes every frozen value once. Values that cannot be reached right
    /// now (a menu, a loading screen) are skipped and reported, and stay
    /// frozen for the next tick.
    pub fn tick(&self, modules: &[ModuleInfo], memory: &impl MemorySink) -> Vec<FreezeProblem> {
        let mut problems = Vec::new();
        for entry in &self.entries {
            let result =
                entry
                    .location
                    .resolve(modules, memory)
                    .and_then(|address| match entry.refill {
                        Some(refill) => {
                            let mut now = vec![0u8; entry.bytes.len()];
                            memory.read_into(address, &mut now)?;
                            if refill.wants(&now) {
                                memory.write_from(address, &entry.bytes)
                            } else {
                                Ok(())
                            }
                        }
                        None => memory.write_from(address, &entry.bytes),
                    });
            if let Err(error) = result {
                problems.push(FreezeProblem {
                    id: entry.id.clone(),
                    error,
                });
            }
        }
        problems
    }

    /// Stops freezing `id` and puts the original value back if it is still in
    /// the same place. `Ok(None)` if `id` was not frozen.
    pub fn unfreeze(
        &mut self,
        id: &str,
        modules: &[ModuleInfo],
        memory: &impl MemorySink,
    ) -> Result<Option<Restore>> {
        let Some(index) = self.entries.iter().position(|e| e.id == id) else {
            return Ok(None);
        };
        let entry = self.entries.remove(index);
        restore(&entry, modules, memory).map(Some)
    }

    /// Unfreezes everything, for detach. Returns the values whose original
    /// could not be written back.
    pub fn unfreeze_all(
        &mut self,
        modules: &[ModuleInfo],
        memory: &impl MemorySink,
    ) -> Vec<FreezeProblem> {
        let mut problems = Vec::new();
        for entry in self.entries.drain(..) {
            if let Err(error) = restore(&entry, modules, memory) {
                problems.push(FreezeProblem {
                    id: entry.id,
                    error,
                });
            }
        }
        problems
    }
}

/// Writes the original bytes back, but only to the address they came from.
/// If the path now leads elsewhere, the old value belongs to an object that
/// is gone, and writing it into the new one would be wrong.
fn restore(entry: &Entry, modules: &[ModuleInfo], memory: &impl MemorySink) -> Result<Restore> {
    if entry.refill.is_some() {
        return Ok(Restore::Left);
    }
    let address = match entry.location.resolve(modules, memory) {
        Ok(address) => address,
        Err(Error::NullPointer { .. } | Error::ModuleNotFound { .. }) => {
            return Ok(Restore::Unreachable);
        }
        Err(e) => return Err(e),
    };
    if address != entry.original_address {
        return Ok(Restore::Moved);
    }
    memory.write_from(address, &entry.original)?;
    Ok(Restore::Restored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{MemorySource, Region};
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// Byte-addressed fake memory. Addresses that were never set cannot be read.
    #[derive(Default)]
    struct Fake(Mutex<BTreeMap<usize, u8>>);

    impl Fake {
        fn set(&self, addr: usize, bytes: &[u8]) {
            let mut map = self.0.lock().unwrap();
            for (i, b) in bytes.iter().enumerate() {
                map.insert(addr + i, *b);
            }
        }
        fn get_i32(&self, addr: usize) -> i32 {
            let mut buf = [0u8; 4];
            self.read_into(addr, &mut buf).unwrap();
            i32::from_le_bytes(buf)
        }
    }

    impl MemorySource for Fake {
        fn regions(&self) -> Result<Vec<Region>> {
            Ok(Vec::new())
        }
        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            let map = self.0.lock().unwrap();
            let len = buf.len();
            for (i, slot) in buf.iter_mut().enumerate() {
                *slot = *map
                    .get(&(addr + i))
                    .ok_or(Error::PartialCopy { addr, len, done: i })?;
            }
            Ok(())
        }
    }

    impl MemorySink for Fake {
        fn write_from(&self, addr: usize, data: &[u8]) -> Result<()> {
            let mut probe = vec![0u8; data.len()];
            self.read_into(addr, &mut probe)?;
            self.set(addr, data);
            Ok(())
        }
    }

    const MODULE_BASE: usize = 0x1000;
    /// Game.exe+10 holds the pointer to the player; hp is at +8 in the player.
    const PLAYER_SLOT: usize = MODULE_BASE + 0x10;

    fn modules() -> Vec<ModuleInfo> {
        vec![ModuleInfo {
            name: "Game.exe".into(),
            path: PathBuf::from("Game.exe"),
            base: MODULE_BASE,
            size: 0x100,
        }]
    }

    fn hp_path() -> Location {
        Location::parse("game.exe+10", &["8".to_string()]).unwrap()
    }

    /// A player object at `player` with `hp`, and the module pointing to it.
    fn place_player(memory: &Fake, player: usize, hp: i32) {
        memory.set(PLAYER_SLOT, &(player as u64).to_le_bytes());
        memory.set(player, &[0; 8]);
        memory.set(player + 8, &hp.to_le_bytes());
    }

    #[test]
    fn freeze_writes_and_ticks_rewrite() {
        let memory = Fake::default();
        place_player(&memory, 0x5000, 37);
        let mut list = FreezeList::new();
        list.freeze(
            "hp",
            hp_path(),
            100i32.to_le_bytes().to_vec(),
            &modules(),
            &memory,
        )
        .unwrap();
        assert_eq!(memory.get_i32(0x5008), 100);

        // The game takes damage; the next tick undoes it.
        memory.set(0x5008, &60i32.to_le_bytes());
        assert!(list.tick(&modules(), &memory).is_empty());
        assert_eq!(memory.get_i32(0x5008), 100);
    }

    #[test]
    fn a_refill_writes_only_below_and_is_left_on_unfreeze() {
        let memory = Fake::default();
        place_player(&memory, 0x5000, 80);
        let mut list = FreezeList::new();
        let refill = Refill {
            number: Number::I32,
            below: 25.0,
        };
        list.refill(
            "hp",
            hp_path(),
            100i32.to_le_bytes().to_vec(),
            refill,
            &modules(),
            &memory,
        )
        .unwrap();
        assert_eq!(memory.get_i32(0x5008), 80);
        memory.set(0x5008, &30i32.to_le_bytes());
        assert!(list.tick(&modules(), &memory).is_empty());
        assert_eq!(memory.get_i32(0x5008), 30);
        memory.set(0x5008, &24i32.to_le_bytes());
        assert!(list.tick(&modules(), &memory).is_empty());
        assert_eq!(memory.get_i32(0x5008), 100);
        memory.set(0x5008, &70i32.to_le_bytes());
        let restore = list.unfreeze("hp", &modules(), &memory).unwrap();
        assert_eq!(restore, Some(Restore::Left));
        assert_eq!(memory.get_i32(0x5008), 70);
        assert_eq!(Number::F32.read(&0.5f32.to_le_bytes()), Some(0.5));
        assert_eq!(Number::U8.read(&[]), None);
    }

    #[test]
    fn unfreeze_restores_the_original() {
        let memory = Fake::default();
        place_player(&memory, 0x5000, 37);
        let mut list = FreezeList::new();
        list.freeze(
            "hp",
            hp_path(),
            100i32.to_le_bytes().to_vec(),
            &modules(),
            &memory,
        )
        .unwrap();
        // Freezing again with a new value keeps the first original.
        list.freeze(
            "hp",
            hp_path(),
            200i32.to_le_bytes().to_vec(),
            &modules(),
            &memory,
        )
        .unwrap();
        assert_eq!(list.len(), 1);

        assert_eq!(
            list.unfreeze("hp", &modules(), &memory).unwrap(),
            Some(Restore::Restored)
        );
        assert_eq!(memory.get_i32(0x5008), 37);
        assert!(list.is_empty());
        assert_eq!(list.unfreeze("hp", &modules(), &memory).unwrap(), None);
    }

    #[test]
    fn follows_a_new_object_but_does_not_restore_into_it() {
        let memory = Fake::default();
        place_player(&memory, 0x5000, 37);
        let mut list = FreezeList::new();
        list.freeze(
            "hp",
            hp_path(),
            100i32.to_le_bytes().to_vec(),
            &modules(),
            &memory,
        )
        .unwrap();

        // Respawn: the game makes a new player somewhere else.
        place_player(&memory, 0x7000, 50);
        assert!(list.tick(&modules(), &memory).is_empty());
        assert_eq!(memory.get_i32(0x7008), 100);

        // The 37 belonged to the old player, so it is not written into the new one.
        assert_eq!(
            list.unfreeze("hp", &modules(), &memory).unwrap(),
            Some(Restore::Moved)
        );
        assert_eq!(memory.get_i32(0x7008), 100);
    }

    #[test]
    fn unreachable_values_are_reported_and_kept() {
        let memory = Fake::default();
        place_player(&memory, 0x5000, 37);
        let mut list = FreezeList::new();
        list.freeze(
            "hp",
            hp_path(),
            100i32.to_le_bytes().to_vec(),
            &modules(),
            &memory,
        )
        .unwrap();

        // Back in the menu: no player.
        memory.set(PLAYER_SLOT, &0u64.to_le_bytes());
        let problems = list.tick(&modules(), &memory);
        assert_eq!(problems.len(), 1);
        assert!(matches!(problems[0].error, Error::NullPointer { step: 1 }));
        assert_eq!(list.len(), 1);

        assert!(list.unfreeze_all(&modules(), &memory).is_empty());
        assert!(list.is_empty());
    }

    #[test]
    fn a_bad_location_fails_at_once() {
        let memory = Fake::default();
        let mut list = FreezeList::new();
        let result = list.freeze(
            "hp",
            Location::Address(0xDEAD),
            vec![1, 2, 3, 4],
            &modules(),
            &memory,
        );
        assert!(result.is_err());
        assert!(list.is_empty());
    }
}

//! Creation Engine games (Skyrim Special Edition, Anniversary Edition and
//! VR, Fallout 4 and Fallout 4 VR), read from outside.
//!
//! These games keep a character's numbers as "actor values", not as named
//! fields: health, stamina, carry weight and so on. The player
//! (`PlayerCharacter`, found by its vtable, [`crate::rtti`]) holds the base
//! value of each in a small map, and the health it has lost (a "damage
//! modifier", 0 at full health and negative below) next to it. So the
//! values Zazam reads here are the player's: health, magicka or action
//! points and stamina lost, and their base values, plus speed and carry
//! weight. Money and items are kept in the inventory and are not read.
//!
//! Where the map is in the player is found by its shape; how far the
//! damage modifiers are from it comes from the game's known layout.

use std::collections::{HashMap, HashSet};

use crate::memory::MemorySource;
use crate::process::ModuleInfo;
use crate::rtti::{self, ModuleImage};
use crate::unreal::{self, Candidate, Kind, Place};
use crate::{Error, Result};

const CLASS: &str = "PlayerCharacter";
/// How far into the player the actor value map is looked for.
const SEARCH: usize = 0x800;

/// Which game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    /// Skyrim SE, AE or VR: actor values by number (Health is 24), the
    /// map a string of numbers and an array of values.
    Skyrim,
    /// Fallout 4: actor values by form id, the map an array of
    /// (form id, value) pairs.
    Fallout4,
}

impl Flavor {
    /// The game, from its exe's name.
    pub fn from_exe(exe: &str) -> Option<Flavor> {
        match exe.to_ascii_lowercase().as_str() {
            "skyrimse.exe" | "skyrimvr.exe" => Some(Flavor::Skyrim),
            "fallout4.exe" | "fallout4vr.exe" => Some(Flavor::Fallout4),
            _ => None,
        }
    }

    /// From the map to the health, magicka (action points) and stamina
    /// modifiers, 12 bytes each in that order.
    fn modifiers_from_map(self) -> [usize; 3] {
        match self {
            // Skyrim SE: map at 0x200, a pointer, then health at 0x228,
            // magicka 0x234, stamina 0x240.
            Flavor::Skyrim => [0x28, 0x34, 0x40],
            // Fallout 4: map at 0x338, health at 0x444, action points
            // 0x450, stamina 0x45C.
            Flavor::Fallout4 => [0x10C, 0x118, 0x124],
        }
    }
}

/// The actor values Zazam offers: name, Skyrim number, Fallout 4 editor
/// id, and the kind each base value is.
const VALUES: [(&str, u8, &str, &str); 5] = [
    ("Health", 24, "Health", "health"),
    ("Magicka", 25, "ActionPoints", "mana"),
    ("Stamina", 26, "Stamina", "stamina"),
    ("SpeedMult", 30, "SpeedMult", "speed"),
    ("CarryWeight", 32, "CarryWeight", "carry"),
];

/// What Zazam knows about a running Creation game.
pub struct CreationGame {
    pub flavor: Flavor,
    vtable: usize,
    /// In the player: the actor value map.
    pub map_at: usize,
    /// Fallout 4: each value's form id, by Zazam's name.
    form_ids: HashMap<String, u32>,
}

impl CreationGame {
    pub fn locate(memory: &impl MemorySource, exe: &ModuleInfo) -> Result<Self> {
        let flavor = Flavor::from_exe(&exe.name).ok_or(Error::UnrealNotFound {
            what: "Creation game (Skyrim SE/AE/VR or Fallout 4)",
        })?;
        let image = ModuleImage::read(memory, exe)?;
        let vtable = rtti::vtable_of(&image, CLASS).ok_or(Error::UnrealNotFound {
            what: "Creation PlayerCharacter class",
        })?;
        let form_ids = match flavor {
            Flavor::Skyrim => HashMap::new(),
            Flavor::Fallout4 => {
                let info =
                    rtti::vtable_of(&image, "ActorValueInfo").ok_or(Error::UnrealNotFound {
                        what: "Fallout 4 ActorValueInfo class",
                    })?;
                actor_value_ids(memory, info)?
            }
        };
        let mut game = CreationGame {
            flavor,
            vtable,
            map_at: 0,
            form_ids,
        };
        let player = game.player(memory)?;
        game.map_at = game.find_map(memory, player).ok_or(Error::UnrealNotFound {
            what: "Creation actor value map",
        })?;
        Ok(game)
    }

    fn player(&self, memory: &impl MemorySource) -> Result<usize> {
        let wanted = HashSet::from([self.vtable]);
        let live = rtti::instances(memory, &wanted, 4)?;
        live.get(&self.vtable)
            .and_then(|(_, objects)| objects.first().copied())
            .ok_or_else(|| Error::UnrealPath {
                reason: "The player is not in the game yet. Load a save, then try again.".into(),
            })
    }

    /// The key of `name` in the map: Skyrim's number or Fallout 4's form id.
    fn key(&self, name: &str) -> Option<u32> {
        let (_, number, editor_id, _) = VALUES.iter().find(|v| v.0 == name)?;
        match self.flavor {
            Flavor::Skyrim => Some(*number as u32),
            Flavor::Fallout4 => self.form_ids.get(*editor_id).copied(),
        }
    }

    /// The base values in the map at `at`: key and where its value is.
    fn base_values(&self, memory: &impl MemorySource, at: usize) -> Option<Vec<(u32, usize)>> {
        match self.flavor {
            Flavor::Skyrim => {
                let keys = read_ptr(memory, at).ok()?;
                let values = read_ptr(memory, at + 8).ok()?;
                if !unreal::looks_like_pointer(values) {
                    return None;
                }
                let mut b = [0u8; 200];
                memory.read_into(keys, &mut b).ok()?;
                let len = b.iter().position(|&c| c == 0)?;
                let list = &b[..len];
                let unique: HashSet<u8> = list.iter().copied().collect();
                if len == 0 || unique.len() != len || list.iter().any(|&c| c > 0xA3) {
                    return None;
                }
                let mut floats = vec![0u8; len * 4];
                memory.read_into(values, &mut floats).ok()?;
                if !floats.chunks_exact(4).all(|f| {
                    let v = f32::from_le_bytes([f[0], f[1], f[2], f[3]]);
                    v.is_finite() && v.abs() < 1e7
                }) {
                    return None;
                }
                Some(
                    list.iter()
                        .enumerate()
                        .map(|(i, &k)| (k as u32, values + i * 4))
                        .collect(),
                )
            }
            Flavor::Fallout4 => {
                let data = read_ptr(memory, at).ok()?;
                let capacity = read_u32(memory, at + 8).ok()? as usize;
                let size = read_u32(memory, at + 16).ok()? as usize;
                if size == 0
                    || size > capacity
                    || capacity > 1024
                    || !unreal::looks_like_pointer(data)
                {
                    return None;
                }
                let mut b = vec![0u8; size * 8];
                memory.read_into(data, &mut b).ok()?;
                let mut out = Vec::with_capacity(size);
                let mut last = 0;
                for (i, pair) in b.chunks_exact(8).enumerate() {
                    let id = u32::from_le_bytes([pair[0], pair[1], pair[2], pair[3]]);
                    let v = f32::from_le_bytes([pair[4], pair[5], pair[6], pair[7]]);
                    // Sorted by form id; values are plain numbers.
                    if id == 0 || id <= last || !v.is_finite() || v.abs() >= 1e7 {
                        return None;
                    }
                    last = id;
                    out.push((id, data + i * 8 + 4));
                }
                Some(out)
            }
        }
    }

    /// The first place in the player that reads as the map and has health.
    fn find_map(&self, memory: &impl MemorySource, player: usize) -> Option<usize> {
        let health = self.key("Health")?;
        (8..SEARCH).step_by(8).find(|&o| {
            self.base_values(memory, player + o)
                .is_some_and(|values| values.iter().any(|(k, _)| *k == health))
        })
    }

    /// Every value Zazam offers and where it is in the player now.
    fn values(
        &self,
        memory: &impl MemorySource,
        player: usize,
    ) -> Vec<(String, &'static str, bool, Place)> {
        let mut out = Vec::new();
        let place = |address| Place {
            object: player,
            object_class: self.vtable,
            address,
            kind: Kind::F32,
        };
        let modifiers = self.flavor.modifiers_from_map();
        // Damage is the third modifier (after permanent and temporary).
        for (i, (name, kind)) in [
            ("Health", "health-lost"),
            ("Magicka", "mana-lost"),
            ("Stamina", "stamina-lost"),
        ]
        .into_iter()
        .enumerate()
        {
            let shown = if self.flavor == Flavor::Fallout4 && name == "Magicka" {
                "ActionPoints"
            } else {
                name
            };
            out.push((
                format!("{shown}.lost"),
                kind,
                false,
                place(player + self.map_at + modifiers[i] + 8),
            ));
        }
        let base = self
            .base_values(memory, player + self.map_at)
            .unwrap_or_default();
        for (name, _, editor_id, kind) in VALUES {
            let Some(key) = self.key(name) else {
                continue;
            };
            if let Some((_, address)) = base.iter().find(|(k, _)| *k == key) {
                let shown = if self.flavor == Flavor::Fallout4 {
                    editor_id
                } else {
                    name
                };
                let is_max = matches!(kind, "health" | "mana" | "stamina");
                out.push((format!("{shown}.base"), kind, is_max, place(*address)));
            }
        }
        out
    }

    /// The player's actor values.
    pub fn discover(&self, memory: &impl MemorySource) -> Result<Vec<Candidate>> {
        let player = self.player(memory)?;
        Ok(self
            .values(memory, player)
            .into_iter()
            .map(|(path, kind, max, place)| Candidate {
                class: CLASS.to_string(),
                path,
                kind: kind.to_string(),
                score: 20,
                max,
                value_kind: place.kind,
                value: unreal::read_value(memory, &place).ok(),
                count: 1,
                label: None,
            })
            .collect())
    }

    pub fn places(
        &self,
        memory: &impl MemorySource,
        class: &str,
        path: &str,
    ) -> Result<Vec<Place>> {
        if class != CLASS {
            return Err(Error::UnrealPath {
                reason: format!("Zazam reads only the player ({CLASS}) in this game, not {class}."),
            });
        }
        let player = self.player(memory)?;
        self.values(memory, player)
            .into_iter()
            .find(|(p, ..)| p == path)
            .map(|(.., place)| vec![place])
            .ok_or_else(|| Error::UnrealPath {
                reason: format!("The player has no {path} right now."),
            })
    }
}

/// Fallout 4's actor values: each info's editor id and form id. An info
/// is a form: its form id is at 0x14, and its editor id is a pointer in it
/// to text; where that pointer is, is measured on the infos.
fn actor_value_ids(memory: &impl MemorySource, vtable: usize) -> Result<HashMap<String, u32>> {
    let wanted = HashSet::from([vtable]);
    let live = rtti::instances(memory, &wanted, 2048)?;
    let infos = live
        .get(&vtable)
        .map(|(_, o)| o.clone())
        .unwrap_or_default();
    let mut best: Option<(usize, HashMap<String, u32>)> = None;
    for at in (0x18..0x200).step_by(8) {
        let mut ids = HashMap::new();
        for &info in &infos {
            let Ok(text) = read_ptr(memory, info + at) else {
                continue;
            };
            if let Some(name) = identifier(memory, text)
                && let Ok(id) = read_u32(memory, info + 0x14)
            {
                ids.insert(name, id);
            }
        }
        if ids.len() > best.as_ref().map_or(0, |(n, _)| *n) {
            best = Some((ids.len(), ids));
        }
    }
    best.map(|(_, ids)| ids)
        .filter(|ids| ids.contains_key("Health"))
        .ok_or(Error::UnrealNotFound {
            what: "Fallout 4 actor value names",
        })
}

fn identifier(memory: &impl MemorySource, address: usize) -> Option<String> {
    if !(0x1_0000..0x8000_0000_0000).contains(&address) {
        return None;
    }
    let mut b = [0u8; 64];
    memory.read_into(address, &mut b[..32]).ok()?;
    let _ = memory.read_into(address + 32, &mut b[32..]);
    let end = b.iter().position(|&c| c == 0)?;
    let text = std::str::from_utf8(&b[..end]).ok()?;
    let mut chars = text.chars();
    (chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then(|| text.to_string())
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
    const PLAYER: usize = HEAP + 0x1000;

    fn set(bytes: &mut [u8], at: usize, data: &[u8]) {
        bytes[at..at + data.len()].copy_from_slice(data);
    }

    /// An MSVC vtable for `class` at `at` in the exe.
    fn vtable(exe: &mut [u8], at: usize, class: &str) -> usize {
        let descriptor = at;
        set(exe, at + 16, format!(".?AV{class}@@\0").as_bytes());
        let locator = at + 0x80;
        set(exe, locator, &1u32.to_le_bytes());
        set(exe, locator + 12, &(descriptor as u32).to_le_bytes());
        set(exe, locator + 20, &(locator as u32).to_le_bytes());
        set(exe, at + 0xA0, &((EXE + locator) as u64).to_le_bytes());
        EXE + at + 0xA8
    }

    fn game(exe_bytes: Vec<u8>, heap: Vec<u8>, name: &str) -> (Game, ModuleInfo) {
        let region = |base, size, kind| Region {
            base,
            size,
            writable: true,
            executable: false,
            kind,
        };
        let module = ModuleInfo {
            name: name.into(),
            path: PathBuf::from(name),
            base: EXE,
            size: exe_bytes.len(),
        };
        let game = Game {
            regions: vec![
                (region(EXE, exe_bytes.len(), RegionKind::Image), exe_bytes),
                (region(HEAP, heap.len(), RegionKind::Private), heap),
            ],
        };
        (game, module)
    }

    #[test]
    fn reads_skyrims_player() {
        let mut exe = vec![0u8; 0x1000];
        let vt = vtable(&mut exe, 0x100, "PlayerCharacter");
        let mut heap = vec![0u8; 0x4000];
        set(&mut heap, 0x1000, &(vt as u64).to_le_bytes());
        // The map at 0x200: numbers Health, Magicka, Stamina, CarryWeight.
        set(&mut heap, 0x3000, &[24, 25, 26, 32, 0]);
        for (i, v) in [250f32, 100.0, 120.0, 300.0].iter().enumerate() {
            set(&mut heap, 0x3100 + i * 4, &v.to_le_bytes());
        }
        set(&mut heap, 0x1200, &((HEAP + 0x3000) as u64).to_le_bytes());
        set(&mut heap, 0x1208, &((HEAP + 0x3100) as u64).to_le_bytes());
        // Health lost: 40.
        set(&mut heap, 0x1228 + 8, &(-40f32).to_le_bytes());
        let (game, module) = game(exe, heap, "SkyrimSE.exe");

        let creation = CreationGame::locate(&game, &module).unwrap();
        assert_eq!((creation.flavor, creation.map_at), (Flavor::Skyrim, 0x200));
        let found = creation.discover(&game).unwrap();
        let get = |path: &str| {
            found
                .iter()
                .find(|c| c.path == path)
                .unwrap_or_else(|| panic!("{path} in {found:#?}"))
        };
        assert_eq!(get("Health.lost").kind, "health-lost");
        assert_eq!(get("Health.lost").value, Some(ModValue::Float(-40.0)));
        assert_eq!(get("CarryWeight.base").value, Some(ModValue::Float(300.0)));
        assert!(get("Health.base").max);
        assert!(!found.iter().any(|c| c.path == "SpeedMult.base"));
        let places = creation
            .places(&game, "PlayerCharacter", "Stamina.lost")
            .unwrap();
        assert_eq!(places[0].address, PLAYER + 0x240 + 8);
    }

    #[test]
    fn reads_fallout_4s_player() {
        let mut exe = vec![0u8; 0x1000];
        let vt = vtable(&mut exe, 0x100, "PlayerCharacter");
        let info_vt = vtable(&mut exe, 0x300, "ActorValueInfo");
        let mut heap = vec![0u8; 0x8000];
        set(&mut heap, 0x1000, &(vt as u64).to_le_bytes());
        // Actor value infos: editor id pointer at 0x50, form id at 0x14.
        for (i, (name, id)) in [
            ("Health", 0x2D4u32),
            ("ActionPoints", 0x2D5),
            ("CarryWeight", 0x2DC),
        ]
        .iter()
        .enumerate()
        {
            let at = 0x5000 + i * 0x100;
            set(&mut heap, at, &(info_vt as u64).to_le_bytes());
            set(&mut heap, at + 0x14, &id.to_le_bytes());
            set(&mut heap, at + 0x80, format!("{name}\0").as_bytes());
            set(
                &mut heap,
                at + 0x50,
                &((HEAP + at + 0x80) as u64).to_le_bytes(),
            );
        }
        // The map at 0x338: (form id, value) pairs, sorted.
        for (i, (id, v)) in [(0x2D4u32, 200f32), (0x2D5, 90.0), (0x2DC, 210.0)]
            .iter()
            .enumerate()
        {
            set(&mut heap, 0x3000 + i * 8, &id.to_le_bytes());
            set(&mut heap, 0x3004 + i * 8, &v.to_le_bytes());
        }
        set(&mut heap, 0x1338, &((HEAP + 0x3000) as u64).to_le_bytes());
        set(&mut heap, 0x1340, &4u32.to_le_bytes());
        set(&mut heap, 0x1348, &3u32.to_le_bytes());
        set(&mut heap, 0x1444 + 8, &(-15f32).to_le_bytes());
        let (game, module) = game(exe, heap, "Fallout4.exe");

        let creation = CreationGame::locate(&game, &module).unwrap();
        assert_eq!(
            (creation.flavor, creation.map_at),
            (Flavor::Fallout4, 0x338)
        );
        let found = creation.discover(&game).unwrap();
        let get = |path: &str| {
            found
                .iter()
                .find(|c| c.path == path)
                .unwrap_or_else(|| panic!("{path} in {found:#?}"))
        };
        assert_eq!(get("Health.lost").value, Some(ModValue::Float(-15.0)));
        assert_eq!(get("ActionPoints.lost").kind, "mana-lost");
        assert_eq!(get("ActionPoints.base").value, Some(ModValue::Float(90.0)));
        assert_eq!(get("CarryWeight.base").kind, "carry");
    }
}

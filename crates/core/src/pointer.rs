//! Locations of game values: a fixed address, or a pointer chain that starts
//! inside a module and follows pointers.
//!
//! Most game values live in objects the game allocates while it runs, so their
//! address changes every time the game starts. A pointer chain starts from
//! something that does not move (a static variable inside the exe or a DLL)
//! and reads one pointer per step until it reaches the value:
//!
//! ```text
//! addr = the static variable
//! for each offset: addr = (8-byte pointer read at addr) + offset
//! ```
//!
//! The static variable can be given two ways:
//!
//! - `game.exe+1A2B0`, an offset inside the module. Simple, but the offset
//!   usually changes when the game is updated.
//! - An AOB pattern for code that uses the variable, like
//!   `48 8B 05 ?? ?? ?? ??` (`mov rax, [rip+X]`). The `??` bytes hold the
//!   variable's distance from the end of the instruction. Code changes less
//!   between versions than offsets do, so this keeps working after most
//!   updates. Zazam only reads the code, it never changes it.
//!
//! This is the same scheme as Cheat Engine's pointer paths, so paths found
//! there work here too.

use std::fmt;

use crate::aob::Pattern;
use crate::memory::MemorySource;
use crate::process::ModuleInfo;
use crate::{Error, Result};

/// Longest chain Zazam follows. Real chains are rarely longer than 7 steps,
/// and a limit keeps a broken mod from walking memory for ever.
pub const MAX_OFFSETS: usize = 16;

/// Bytes an instruction can have after its 4-byte address (an immediate
/// value, as in `cmp dword ptr [rip+X], 1`).
const MAX_BYTES_AFTER_ADDRESS: usize = 8;

/// Where a value is in a process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    /// A fixed address. Only stays valid while the game runs.
    Address(usize),
    /// A pointer chain. Works again after the game restarts.
    Pointer(PointerPath),
}

/// Where a chain starts, and the offsets to follow from there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointerPath {
    pub start: Start,
    pub offsets: Vec<i64>,
}

/// The static variable a pointer chain starts from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// `module+offset`.
    Module { module: String, offset: usize },
    /// Found through the code that uses it.
    Aob(AobStart),
}

/// An instruction found by a pattern, and where its RIP-relative address is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AobStart {
    /// The module whose code is searched.
    pub module: String,
    pub pattern: Pattern,
    /// Where the 4-byte address starts in the match.
    pub address_at: usize,
    /// Where the instruction ends in the match. The address counts from here.
    pub instruction_end: usize,
}

impl Location {
    /// Parses `1E2C054A728`, `game.exe+1A2B0` or `game.exe`, plus the offsets
    /// to follow (each hex, `-` allowed). All numbers are hex, `0x` optional.
    ///
    /// A plain address with offsets is refused: it would only work until the
    /// game restarts, so it is almost always a mistake.
    pub fn parse(base: &str, offsets: &[String]) -> Result<Self> {
        let invalid = |reason: String| Error::InvalidPointer { reason };
        let base = base.trim();
        if base.is_empty() {
            return Err(invalid("The start is empty.".into()));
        }
        let offsets = parse_offsets(offsets)?;

        // A module name always has a dot (game.exe, UnityPlayer.dll); an
        // address never does. That tells the two apart without guessing.
        let (module, module_offset) = match base.rsplit_once('+') {
            Some((module, offset)) => (module.trim(), Some(offset.trim())),
            None => (base, None),
        };
        if !module.contains('.') {
            if module_offset.is_some() {
                return Err(invalid(format!(
                    "{module} is not a module name. Write it like game.exe+1A2B0."
                )));
            }
            let address = parse_hex(module).ok_or_else(|| {
                invalid(format!(
                    "{module} is neither a hex address nor a module name like game.exe+1A2B0."
                ))
            })?;
            if !offsets.is_empty() {
                return Err(invalid(
                    "Offsets need a start inside a module, like game.exe+1A2B0. A plain address changes every time the game starts.".into(),
                ));
            }
            return Ok(Location::Address(address));
        }

        let offset = match module_offset {
            Some(text) => parse_hex(text)
                .ok_or_else(|| invalid(format!("{text} after the + is not a hex number.")))?,
            None => 0,
        };
        Ok(Location::Pointer(PointerPath {
            start: Start::Module {
                module: module.to_string(),
                offset,
            },
            offsets,
        }))
    }

    /// A chain that starts from the variable used by the code `pattern` finds
    /// in `module`.
    ///
    /// `address_at` is where the 4-byte address starts in the pattern,
    /// counting from 0. Without it, the first `?? ?? ?? ??` is taken.
    /// `instruction_end` is where the instruction ends; it is right after the
    /// address unless the instruction has a value after it.
    pub fn parse_aob(
        module: &str,
        pattern: &str,
        address_at: Option<usize>,
        instruction_end: Option<usize>,
        offsets: &[String],
    ) -> Result<Self> {
        let invalid = |reason: String| Error::InvalidPointer { reason };
        let module = module.trim();
        if !module.contains('.') || module.contains('+') {
            return Err(invalid(format!(
                "With a pattern, the start is only the module name, like game.exe (got {module})."
            )));
        }
        let pattern = Pattern::parse(pattern)?;
        let address_at = match address_at {
            Some(at) => at,
            None => pattern.first_wildcard_run(4).ok_or_else(|| {
                invalid(
                    "The pattern has no ?? ?? ?? ?? for the address. Put them in, or say where the address is.".into(),
                )
            })?,
        };
        if address_at + 4 > pattern.len() {
            return Err(invalid(format!(
                "The address at byte {address_at} does not fit in a pattern of {} bytes.",
                pattern.len()
            )));
        }
        let instruction_end = instruction_end.unwrap_or(address_at + 4);
        if instruction_end < address_at + 4
            || instruction_end > address_at + 4 + MAX_BYTES_AFTER_ADDRESS
        {
            return Err(invalid(format!(
                "The instruction cannot end at byte {instruction_end} when its address is at byte {address_at}."
            )));
        }
        Ok(Location::Pointer(PointerPath {
            start: Start::Aob(AobStart {
                module: module.to_string(),
                pattern,
                address_at,
                instruction_end,
            }),
            offsets: parse_offsets(offsets)?,
        }))
    }

    /// The address this location points to right now.
    ///
    /// `modules` is the process's module list (`process::modules`). Pointer
    /// chains must be resolved again before every use: the game moves objects
    /// when it loads a level or respawns the player. An AOB start searches the
    /// module's code every time, so call [`Location::pinned`] first when
    /// resolving the same location over and over.
    pub fn resolve(&self, modules: &[ModuleInfo], memory: &impl MemorySource) -> Result<usize> {
        match self {
            Location::Address(address) => Ok(*address),
            Location::Pointer(path) => path.resolve(modules, memory),
        }
    }

    /// The same location with an AOB start replaced by the `module+offset` it
    /// found. The game's code does not move while it runs, so the search only
    /// needs to happen once per game start.
    pub fn pinned(&self, modules: &[ModuleInfo], memory: &impl MemorySource) -> Result<Self> {
        let Location::Pointer(PointerPath {
            start: Start::Aob(aob),
            offsets,
        }) = self
        else {
            return Ok(self.clone());
        };
        let module = find_module(modules, &aob.module)?;
        let address = aob.find(module, memory)?;
        Ok(Location::Pointer(PointerPath {
            start: Start::Module {
                module: aob.module.clone(),
                offset: address - module.base,
            },
            offsets: offsets.clone(),
        }))
    }
}

fn find_module<'a>(modules: &'a [ModuleInfo], name: &str) -> Result<&'a ModuleInfo> {
    modules
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| Error::ModuleNotFound {
            name: name.to_string(),
        })
}

/// The executable parts of a module's image, read whole. Patterns for code
/// are only looked for here: it is faster, and data that happens to look
/// like the code cannot cause a false match.
pub(crate) fn module_code(
    module: &ModuleInfo,
    memory: &impl MemorySource,
) -> Result<Vec<(usize, Vec<u8>)>> {
    let end = module.base.saturating_add(module.size);
    let mut code = Vec::new();
    for region in memory.regions()? {
        if !region.executable {
            continue;
        }
        let start = region.base.max(module.base);
        let stop = (region.base + region.size).min(end);
        if start >= stop {
            continue;
        }
        let mut bytes = vec![0u8; stop - start];
        // A region that cannot be read is skipped; the search then reports
        // the pattern as not found, which is the honest answer.
        if memory.read_into(start, &mut bytes).is_ok() {
            code.push((start, bytes));
        }
    }
    Ok(code)
}

impl AobStart {
    /// Finds the instruction (exactly once) and returns the address it uses.
    fn find(&self, module: &ModuleInfo, memory: &impl MemorySource) -> Result<usize> {
        // Keep the matched bytes of the first hit; for the rest only the count matters.
        let mut first: Option<(usize, Vec<u8>)> = None;
        let mut count = 0usize;
        for (base, bytes) in module_code(module, memory)? {
            for offset in self.pattern.find_all(&bytes) {
                count += 1;
                if first.is_none() {
                    first = Some((
                        base + offset,
                        bytes[offset..offset + self.pattern.len()].to_vec(),
                    ));
                }
            }
        }
        let (instruction, bytes) = match (count, first) {
            (1, Some(hit)) => hit,
            (0, _) | (_, None) => {
                return Err(Error::AobNotFound {
                    module: self.module.clone(),
                });
            }
            (count, Some(_)) => {
                return Err(Error::AobAmbiguous {
                    module: self.module.clone(),
                    count,
                });
            }
        };
        let bad_target = || Error::AobBadTarget {
            module: self.module.clone(),
        };
        let raw: [u8; 4] = bytes
            .get(self.address_at..self.address_at + 4)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(bad_target)?;
        let target = if memory.pointer_size() == 4 {
            // 32-bit code holds the variable's address itself, as in
            // `mov eax, [X]` (A1 X): there is no RIP-relative addressing.
            u32::from_le_bytes(raw) as usize
        } else {
            let distance = i32::from_le_bytes(raw) as isize;
            (instruction + self.instruction_end)
                .checked_add_signed(distance)
                .ok_or_else(bad_target)?
        };
        // A static variable lives in its module's image. Anything else means
        // the pattern or the address position is wrong.
        if target < module.base || target >= module.base.saturating_add(module.size) {
            return Err(bad_target());
        }
        Ok(target)
    }
}

impl PointerPath {
    fn resolve(&self, modules: &[ModuleInfo], memory: &impl MemorySource) -> Result<usize> {
        let mut address = match &self.start {
            Start::Module { module, offset } => find_module(modules, module)?
                .base
                .checked_add(*offset)
                .ok_or(Error::PointerOutOfRange { step: 0 })?,
            Start::Aob(aob) => aob.find(find_module(modules, &aob.module)?, memory)?,
        };

        for (i, offset) in self.offsets.iter().enumerate() {
            let step = i + 1;
            let mut buf = [0u8; 8];
            let size = memory.pointer_size().min(8);
            memory.read_into(address, &mut buf[..size])?;
            let pointer = usize::from_le_bytes(buf);
            if pointer == 0 {
                return Err(Error::NullPointer { step });
            }
            address = pointer
                .checked_add_signed(*offset as isize)
                .ok_or(Error::PointerOutOfRange { step })?;
        }
        Ok(address)
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Location::Address(address) => write!(f, "{address:#x}"),
            Location::Pointer(path) => {
                match &path.start {
                    Start::Module { module, offset } => write!(f, "{module}+{offset:X}")?,
                    Start::Aob(aob) => write!(f, "{}[{}]", aob.module, aob.pattern)?,
                }
                for offset in &path.offsets {
                    if *offset < 0 {
                        write!(f, " -> -{:X}", offset.unsigned_abs())?;
                    } else {
                        write!(f, " -> {offset:X}")?;
                    }
                }
                Ok(())
            }
        }
    }
}

fn parse_offsets(offsets: &[String]) -> Result<Vec<i64>> {
    if offsets.len() > MAX_OFFSETS {
        return Err(Error::InvalidPointer {
            reason: format!(
                "It has {} offsets, and Zazam follows at most {MAX_OFFSETS}.",
                offsets.len()
            ),
        });
    }
    offsets.iter().map(|text| parse_offset(text)).collect()
}

fn parse_hex(text: &str) -> Option<usize> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    if digits.is_empty() {
        return None;
    }
    usize::from_str_radix(digits, 16).ok()
}

fn parse_offset(text: &str) -> Result<i64> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let value = parse_hex(digits)
        .and_then(|v| i64::try_from(v).ok())
        .ok_or_else(|| Error::InvalidPointer {
            reason: format!("{text} is not a hex offset. Write offsets like 10 or -8."),
        })?;
    Ok(if negative { -value } else { value })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Region;
    use std::path::PathBuf;

    /// Memory made of a few 8-byte cells.
    struct Cells(Vec<(usize, u64)>);

    impl MemorySource for Cells {
        fn regions(&self) -> Result<Vec<Region>> {
            Ok(Vec::new())
        }
        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            let (_, value) = self
                .0
                .iter()
                .find(|(a, _)| *a == addr)
                .ok_or(Error::PartialCopy {
                    addr,
                    len: buf.len(),
                    done: 0,
                })?;
            buf.copy_from_slice(&value.to_le_bytes()[..buf.len()]);
            Ok(())
        }
    }

    fn game_module() -> Vec<ModuleInfo> {
        vec![ModuleInfo {
            name: "Game.exe".into(),
            path: PathBuf::from("Game.exe"),
            base: 0x1_4000_0000,
            size: 0x10_0000,
        }]
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_addresses_and_paths() {
        assert_eq!(
            Location::parse("0x1E2C054A728", &[]).unwrap(),
            Location::Address(0x1E2C054A728)
        );
        assert_eq!(
            Location::parse("game.exe+1A2B0", &strings(&["10", "-8", "0x2c"])).unwrap(),
            Location::Pointer(PointerPath {
                start: Start::Module {
                    module: "game.exe".into(),
                    offset: 0x1A2B0,
                },
                offsets: vec![0x10, -8, 0x2C],
            })
        );
        assert_eq!(
            Location::parse("UnityPlayer.dll", &[]).unwrap(),
            Location::Pointer(PointerPath {
                start: Start::Module {
                    module: "UnityPlayer.dll".into(),
                    offset: 0,
                },
                offsets: vec![],
            })
        );
    }

    #[test]
    fn rejects_bad_input() {
        for (base, offsets) in [
            ("", vec![]),
            ("xyz", vec![]),
            ("1234+10", vec![]),
            ("game.exe+zz", vec![]),
            ("game.exe+", vec![]),
            ("game.exe", vec!["1g"]),
            ("game.exe", vec!["-"]),
            // A plain address with offsets breaks on the next game start.
            ("1E2C054A728", vec!["10"]),
        ] {
            let err = Location::parse(base, &strings(&offsets)).unwrap_err();
            assert!(
                matches!(err, Error::InvalidPointer { .. }),
                "{base} {offsets:?}: {err}"
            );
        }
        let too_many = vec!["8".to_string(); MAX_OFFSETS + 1];
        assert!(Location::parse("game.exe", &too_many).is_err());
    }

    #[test]
    fn follows_the_chain() {
        // Game.exe+100 holds a pointer to 0x5000; [0x5000+10] holds 0x9000; value at 0x9000-8.
        let memory = Cells(vec![(0x1_4000_0100, 0x5000), (0x5010, 0x9000)]);
        let location = Location::parse("game.exe+100", &strings(&["10", "-8"])).unwrap();
        assert_eq!(location.resolve(&game_module(), &memory).unwrap(), 0x8FF8);
    }

    /// The same cells in a 32-bit game: pointers are 4 bytes.
    struct Cells32(Cells);

    impl MemorySource for Cells32 {
        fn regions(&self) -> Result<Vec<Region>> {
            self.0.regions()
        }
        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            assert_eq!(buf.len(), 4, "a 32-bit game's pointer is 4 bytes");
            self.0.read_into(addr, buf)
        }
        fn pointer_size(&self) -> usize {
            4
        }
    }

    #[test]
    fn reads_4_byte_pointers_in_a_32_bit_game() {
        // The cell's high half is junk that a 64-bit read would pick up.
        let memory = Cells32(Cells(vec![
            (0x1_4000_0100, 0xDEAD_BEEF_0000_5000),
            (0x5010, 0x9000),
        ]));
        let location = Location::parse("game.exe+100", &strings(&["10", "-8"])).unwrap();
        assert_eq!(location.resolve(&game_module(), &memory).unwrap(), 0x8FF8);
    }

    #[test]
    fn no_offsets_is_the_module_address() {
        let location = Location::parse("GAME.EXE+20", &[]).unwrap();
        assert_eq!(
            location.resolve(&game_module(), &Cells(vec![])).unwrap(),
            0x1_4000_0020
        );
    }

    #[test]
    fn reports_where_the_chain_breaks() {
        let memory = Cells(vec![(0x1_4000_0100, 0x5000), (0x5010, 0)]);
        let location = Location::parse("game.exe+100", &strings(&["10", "8"])).unwrap();
        assert!(matches!(
            location.resolve(&game_module(), &memory),
            Err(Error::NullPointer { step: 2 })
        ));

        let missing = Location::parse("other.dll+100", &[]).unwrap();
        assert!(matches!(
            missing.resolve(&game_module(), &memory),
            Err(Error::ModuleNotFound { .. })
        ));

        let wraps = Cells(vec![(0x1_4000_0100, usize::MAX as u64)]);
        let location = Location::parse("game.exe+100", &strings(&["10"])).unwrap();
        assert!(matches!(
            location.resolve(&game_module(), &wraps),
            Err(Error::PointerOutOfRange { step: 1 })
        ));
    }

    #[test]
    fn display_round_trips() {
        let location = Location::parse("game.exe+1A2B0", &strings(&["10", "-8"])).unwrap();
        assert_eq!(location.to_string(), "game.exe+1A2B0 -> 10 -> -8");
        assert_eq!(Location::Address(0xABC).to_string(), "0xabc");
    }

    /// A module whose code region holds `code` at `CODE`, and a data cell.
    struct Image {
        code: Vec<u8>,
        cells: Vec<(usize, u64)>,
    }

    const CODE: usize = 0x1_4000_1000;

    impl MemorySource for Image {
        fn regions(&self) -> Result<Vec<Region>> {
            Ok(vec![Region {
                base: CODE,
                size: self.code.len(),
                writable: false,
                executable: true,
                kind: crate::memory::RegionKind::Image,
            }])
        }
        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            if addr >= CODE && addr + buf.len() <= CODE + self.code.len() {
                buf.copy_from_slice(&self.code[addr - CODE..addr - CODE + buf.len()]);
                return Ok(());
            }
            Cells(self.cells.clone()).read_into(addr, buf)
        }
    }

    /// `mov rax, [rip+X]` at CODE+0x20, where X makes it point to Game.exe+0x8000.
    fn image_with_mov(cells: Vec<(usize, u64)>) -> Image {
        let mut code = vec![0xCCu8; 0x100];
        let instr = CODE + 0x20;
        let target = 0x1_4000_8000usize;
        let distance = (target - (instr + 7)) as i32;
        code[0x20..0x23].copy_from_slice(&[0x48, 0x8B, 0x05]);
        code[0x23..0x27].copy_from_slice(&distance.to_le_bytes());
        code[0x27..0x2A].copy_from_slice(&[0x48, 0x85, 0xC0]);
        Image { code, cells }
    }

    #[test]
    fn aob_start_follows_the_instruction() {
        let memory = image_with_mov(vec![(0x1_4000_8000, 0x5000)]);
        let location = Location::parse_aob(
            "game.exe",
            "48 8B 05 ?? ?? ?? ?? 48 85 C0",
            None,
            None,
            &strings(&["8"]),
        )
        .unwrap();
        assert_eq!(location.resolve(&game_module(), &memory).unwrap(), 0x5008);

        // Pinned, it no longer needs the code.
        let pinned = location.pinned(&game_module(), &memory).unwrap();
        assert_eq!(pinned.to_string(), "game.exe+8000 -> 8");
        assert_eq!(
            location.to_string(),
            "game.exe[48 8B 05 ?? ?? ?? ?? 48 85 C0] -> 8"
        );
    }

    #[test]
    fn aob_problems_are_clear() {
        let memory = image_with_mov(vec![]);
        let missing =
            Location::parse_aob("game.exe", "48 8B 0D ?? ?? ?? ??", None, None, &[]).unwrap();
        assert!(matches!(
            missing.resolve(&game_module(), &memory),
            Err(Error::AobNotFound { .. })
        ));
        // 0xCC filler matches many times.
        let vague = Location::parse_aob("game.exe", "CC CC ?? ?? ?? ??", None, None, &[]).unwrap();
        assert!(matches!(
            vague.resolve(&game_module(), &memory),
            Err(Error::AobAmbiguous { .. })
        ));
        // Reading the address from the wrong byte points outside the module.
        let wrong = Location::parse_aob(
            "game.exe",
            "48 8B 05 ?? ?? ?? ?? 48 85 C0",
            Some(6),
            None,
            &[],
        )
        .unwrap();
        assert!(matches!(
            wrong.resolve(&game_module(), &memory),
            Err(Error::AobBadTarget { .. })
        ));
    }

    #[test]
    fn aob_input_is_checked() {
        for (module, pattern, at, end) in [
            ("game.exe+10", "48 8B 05 ?? ?? ?? ??", None, None),
            ("game.exe", "48 8B 05 ?? ?? ??", None, None),
            ("game.exe", "48 8B 05 ?? ?? ?? ??", Some(5), None),
            ("game.exe", "48 8B 05 ?? ?? ?? ??", None, Some(6)),
            ("game.exe", "48 8B 05 ?? ?? ?? ??", None, Some(20)),
        ] {
            assert!(
                Location::parse_aob(module, pattern, at, end, &[]).is_err(),
                "{module} {pattern} {at:?} {end:?}"
            );
        }
        let Location::Pointer(PointerPath {
            start: Start::Aob(aob),
            ..
        }) = Location::parse_aob("game.exe", "80 3D ?? ?? ?? ?? 01", None, Some(7), &[]).unwrap()
        else {
            panic!("expected an AOB start");
        };
        assert_eq!((aob.address_at, aob.instruction_end), (2, 7));
    }
}

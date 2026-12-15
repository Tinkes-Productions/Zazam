//! Making AOB patterns for a static variable, so a pointer path found as
//! `game.exe+1A2B0` can be written in a form that survives game updates.
//!
//! x64 code reaches static variables with RIP-relative addressing: the
//! instruction holds a 4-byte distance from its own end to the variable. So
//! every place where `address after these 4 bytes + their value` equals the
//! variable is (almost always) code that uses it. A pattern is made from a few
//! bytes before the distance, the distance as `?? ?? ?? ??` (it changes when
//! anything moves), and as many bytes after it as needed to match only once.
//!
//! Only the game's code is read. Nothing in the game is changed.

use crate::Result;
use crate::aob::Pattern;
use crate::memory::MemorySource;
use crate::pointer::module_code;
use crate::process::ModuleInfo;

/// Longest pattern made. Longer patterns break more easily on updates.
pub const MAX_SIGNATURE_LEN: usize = 40;

/// Bytes taken before the address: enough for a REX prefix, opcode and ModRM.
const LEAD: usize = 3;
/// Bytes after the address in the shortest pattern tried.
const MIN_TRAIL: usize = 3;
/// Places that use the variable looked at, at most. A popular variable can be
/// used in thousands of places, and a handful of patterns is plenty.
const MAX_REFERENCES: usize = 64;

/// A pattern whose `?? ?? ?? ??` at `address_at` lead to the variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub pattern: Pattern,
    pub address_at: usize,
}

/// Patterns for code in `module` that uses the variable at `target`,
/// shortest first. Empty if no code was found that uses it the usual way.
pub fn signatures_for(
    module: &ModuleInfo,
    target: usize,
    memory: &impl MemorySource,
    max: usize,
) -> Result<Vec<Signature>> {
    let code = module_code(module, memory)?;

    let mut references = Vec::new();
    'regions: for (region, (base, bytes)) in code.iter().enumerate() {
        for at in 0..bytes.len().saturating_sub(3) {
            let raw = [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
            let distance = i32::from_le_bytes(raw) as isize;
            if (base + at + 4).checked_add_signed(distance) == Some(target) {
                references.push((region, at));
                if references.len() >= MAX_REFERENCES {
                    break 'regions;
                }
            }
        }
    }

    let mut signatures: Vec<Signature> = references
        .into_iter()
        .filter_map(|(region, at)| unique_pattern(&code, region, at))
        .collect();
    signatures.sort_by_key(|s| s.pattern.len());
    signatures.dedup();
    signatures.truncate(max);
    Ok(signatures)
}

/// The shortest pattern around the address at `code[region].1[at]` that
/// matches only there, or `None` if none fits in [`MAX_SIGNATURE_LEN`].
fn unique_pattern(code: &[(usize, Vec<u8>)], region: usize, at: usize) -> Option<Signature> {
    let own = &code[region].1;
    let lead = at.min(LEAD);
    let start = at - lead;
    let fixed_end = at + 4 + MIN_TRAIL;
    if fixed_end > own.len() {
        return None;
    }

    let mut parts: Vec<Option<u8>> = own[start..at].iter().copied().map(Some).collect();
    parts.extend([None; 4]);
    parts.extend(own[at + 4..fixed_end].iter().copied().map(Some));

    // Every place the short pattern matches; then one byte more at a time,
    // keeping only the places that still match. This reads each byte of the
    // code once instead of scanning all of it again for every length.
    let short = Pattern::new(parts.clone()).ok()?;
    let mut hits: Vec<(usize, usize)> = code
        .iter()
        .enumerate()
        .flat_map(|(r, (_, bytes))| short.find_all(bytes).into_iter().map(move |o| (r, o)))
        .collect();

    while hits.len() > 1 {
        let next = start + parts.len();
        if parts.len() >= MAX_SIGNATURE_LEN || next >= own.len() {
            return None;
        }
        let byte = own[next];
        let index = parts.len();
        parts.push(Some(byte));
        hits.retain(|&(r, o)| code[r].1.get(o + index) == Some(&byte));
    }
    Some(Signature {
        pattern: Pattern::new(parts).ok()?,
        address_at: lead,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Region, RegionKind};
    use crate::pointer::Location;
    use crate::{Error, Result};
    use std::path::PathBuf;

    const BASE: usize = 0x1_4000_0000;
    const CODE: usize = BASE + 0x1000;
    const VARIABLE: usize = BASE + 0x8000;

    struct Code(Vec<u8>);

    impl MemorySource for Code {
        fn regions(&self) -> Result<Vec<Region>> {
            Ok(vec![Region {
                base: CODE,
                size: self.0.len(),
                writable: false,
                executable: true,
                kind: RegionKind::Image,
            }])
        }
        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            let at = addr
                .checked_sub(CODE)
                .filter(|at| at + buf.len() <= self.0.len());
            let at = at.ok_or(Error::PartialCopy {
                addr,
                len: buf.len(),
                done: 0,
            })?;
            buf.copy_from_slice(&self.0[at..at + buf.len()]);
            Ok(())
        }
    }

    fn module() -> ModuleInfo {
        ModuleInfo {
            name: "Game.exe".into(),
            path: PathBuf::from("Game.exe"),
            base: BASE,
            size: 0x10000,
        }
    }

    /// Writes `prefix`, a RIP-relative distance to `target`, then `suffix`.
    fn put(code: &mut [u8], at: usize, prefix: &[u8], target: usize, suffix: &[u8]) {
        code[at..at + prefix.len()].copy_from_slice(prefix);
        let d = at + prefix.len();
        let distance = (target as isize - (CODE + d + 4) as isize) as i32;
        code[d..d + 4].copy_from_slice(&distance.to_le_bytes());
        code[d + 4..d + 4 + suffix.len()].copy_from_slice(suffix);
    }

    #[test]
    fn makes_a_unique_pattern_that_resolves() {
        let mut code = vec![0x90u8; 0x400];
        // The same instruction shape twice: once for our variable...
        put(
            &mut code,
            0x40,
            &[0x48, 0x8B, 0x05],
            VARIABLE,
            &[0x48, 0x85, 0xC0, 0x74, 0x10],
        );
        // ...and once for another variable, followed by the same bytes for a while.
        put(
            &mut code,
            0x200,
            &[0x48, 0x8B, 0x05],
            BASE + 0x9000,
            &[0x48, 0x85, 0xC0, 0x74, 0x22],
        );
        let memory = Code(code);

        let found = signatures_for(&module(), VARIABLE, &memory, 3).unwrap();
        assert_eq!(found.len(), 1);
        let signature = &found[0];
        assert_eq!(signature.address_at, 3);
        // 3 + 4 + 3 bytes is not enough (the other place matches too), 5 after is.
        assert_eq!(
            signature.pattern.to_string(),
            "48 8B 05 ?? ?? ?? ?? 48 85 C0 74 10"
        );

        let location = Location::parse_aob(
            "game.exe",
            &signature.pattern.to_string(),
            Some(signature.address_at),
            None,
            &[],
        )
        .unwrap();
        assert_eq!(location.resolve(&[module()], &memory).unwrap(), VARIABLE);
    }

    #[test]
    fn nothing_found_is_an_empty_list() {
        let memory = Code(vec![0x90u8; 0x100]);
        assert!(
            signatures_for(&module(), VARIABLE, &memory, 3)
                .unwrap()
                .is_empty()
        );
    }
}

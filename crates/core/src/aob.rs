//! Array-of-bytes (AOB) scanning: finding a byte pattern with wildcards in
//! another process's memory.
//!
//! Patterns are written as hex bytes separated by spaces, and `??` (or `?`)
//! matches any byte, for example `5A 5A ?? 4D`.

use std::fmt;

use crate::memory::{MemorySource, Region};
use crate::{Error, Result};

/// How much memory is read at a time. Large regions are read in pieces of
/// this size, so a scan never needs to hold a huge region in memory.
const CHUNK_SIZE: usize = 1024 * 1024;

/// A byte pattern where `None` is a wildcard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    bytes: Vec<Option<u8>>,
}

impl Pattern {
    /// Parses a pattern like `5A 5A ?? 4D`.
    pub fn parse(text: &str) -> Result<Self> {
        let invalid = |reason: String| Error::InvalidPattern { reason };

        let mut bytes = Vec::new();
        for token in text.split_whitespace() {
            if token == "??" || token == "?" {
                bytes.push(None);
            } else if token.len() == 2 && token.chars().all(|c| c.is_ascii_hexdigit()) {
                let byte = u8::from_str_radix(token, 16)
                    .map_err(|_| invalid(format!("{token} is not a hex byte.")))?;
                bytes.push(Some(byte));
            } else {
                return Err(invalid(format!(
                    "{token} is not a hex byte. Write bytes as two hex digits (like 5A) and use ?? for any byte."
                )));
            }
        }
        Self::from_parts(bytes)
    }

    /// A pattern that matches exactly these bytes.
    pub fn exact(bytes: &[u8]) -> Result<Self> {
        Self::from_parts(bytes.iter().copied().map(Some).collect())
    }

    /// A pattern from bytes where `None` matches any byte.
    pub fn new(bytes: Vec<Option<u8>>) -> Result<Self> {
        Self::from_parts(bytes)
    }

    /// Where the first run of `n` wildcards in a row starts. In a pattern for
    /// an instruction like `48 8B 05 ?? ?? ?? ??`, the four `??` are the
    /// address the instruction uses.
    pub fn first_wildcard_run(&self, n: usize) -> Option<usize> {
        if n == 0 || self.bytes.len() < n {
            return None;
        }
        (0..=self.bytes.len() - n).find(|&i| self.bytes[i..i + n].iter().all(Option::is_none))
    }

    fn from_parts(bytes: Vec<Option<u8>>) -> Result<Self> {
        if bytes.is_empty() {
            return Err(Error::InvalidPattern {
                reason: "It has no bytes.".into(),
            });
        }
        if bytes.iter().all(Option::is_none) {
            return Err(Error::InvalidPattern {
                reason: "It needs at least one byte that is not ??.".into(),
            });
        }
        Ok(Self { bytes })
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Does the pattern match at the very start of `data`?
    fn matches_at(&self, data: &[u8]) -> bool {
        data.len() >= self.bytes.len()
            && self
                .bytes
                .iter()
                .zip(data)
                .all(|(want, have)| want.is_none_or(|w| w == *have))
    }

    /// Offsets in `haystack` where the pattern matches.
    pub fn find_all(&self, haystack: &[u8]) -> Vec<usize> {
        if haystack.len() < self.bytes.len() {
            return Vec::new();
        }
        // Jump between occurrences of the first fixed byte instead of trying
        // every offset. `from_parts` guarantees there is one.
        let Some((anchor, Some(anchor_byte))) = self
            .bytes
            .iter()
            .enumerate()
            .find(|(_, b)| b.is_some())
            .map(|(i, b)| (i, *b))
        else {
            return Vec::new();
        };

        let last_start = haystack.len() - self.bytes.len();
        let mut hits = Vec::new();
        for start in 0..=last_start {
            if haystack[start + anchor] == anchor_byte && self.matches_at(&haystack[start..]) {
                hits.push(start);
            }
        }
        hits
    }
}

impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, byte) in self.bytes.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            match byte {
                Some(b) => write!(f, "{b:02X}")?,
                None => f.write_str("??")?,
            }
        }
        Ok(())
    }
}

/// Which memory to scan and how many results to keep.
#[derive(Clone, Copy, Debug)]
pub struct ScanOptions {
    /// Skip read-only memory such as code and constants in the exe.
    /// Game values that change are always in writable memory.
    pub writable_only: bool,
    /// Stop collecting addresses after this many (the total is still counted).
    pub max_results: usize,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            writable_only: false,
            max_results: 1000,
        }
    }
}

/// One place where the pattern was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub address: usize,
    pub region: Region,
}

#[derive(Clone, Debug, Default)]
pub struct ScanReport {
    /// The first `max_results` matches, lowest address first.
    pub matches: Vec<Match>,
    /// Number of matches found in total.
    pub total: usize,
    /// Regions that could not be read (usually freed during the scan).
    pub unreadable_regions: usize,
}

/// Scans all readable memory of `source` for `pattern`.
pub fn scan(
    source: &impl MemorySource,
    pattern: &Pattern,
    options: ScanOptions,
) -> Result<ScanReport> {
    scan_chunked(source, pattern, options, CHUNK_SIZE)
}

/// The scan itself, with the chunk size as a parameter so tests can use tiny chunks.
///
/// Each read is `chunk + pattern.len() - 1` bytes, so a match that crosses
/// into the next chunk is still seen. A match is only counted in the chunk
/// where it starts, so the overlap never counts anything twice.
fn scan_chunked(
    source: &impl MemorySource,
    pattern: &Pattern,
    options: ScanOptions,
    chunk: usize,
) -> Result<ScanReport> {
    let chunk = chunk.max(1);
    let overlap = pattern.len() - 1;
    let mut report = ScanReport::default();
    let mut buf = Vec::new();

    for region in source.regions()? {
        if options.writable_only && !region.writable {
            continue;
        }
        let mut offset = 0usize;
        while offset < region.size {
            let len = (chunk + overlap).min(region.size - offset);
            buf.resize(len, 0);
            if source.read_into(region.base + offset, &mut buf).is_err() {
                report.unreadable_regions += 1;
                break;
            }
            for hit in pattern.find_all(&buf) {
                if hit >= chunk {
                    // Starts in the next chunk, which will count it.
                    break;
                }
                report.total += 1;
                if report.matches.len() < options.max_results {
                    report.matches.push(Match {
                        address: region.base + offset + hit,
                        region,
                    });
                }
            }
            offset += chunk;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::RegionKind;

    /// Fake process memory: a list of regions and their bytes.
    struct FakeMemory {
        regions: Vec<(Region, Vec<u8>)>,
        /// Base addresses of regions whose reads fail.
        broken: Vec<usize>,
    }

    impl FakeMemory {
        fn new() -> Self {
            Self {
                regions: Vec::new(),
                broken: Vec::new(),
            }
        }

        fn region(mut self, base: usize, writable: bool, data: Vec<u8>) -> Self {
            let region = Region {
                base,
                size: data.len(),
                writable,
                executable: false,
                kind: RegionKind::Private,
            };
            self.regions.push((region, data));
            self
        }
    }

    impl MemorySource for FakeMemory {
        fn regions(&self) -> Result<Vec<Region>> {
            Ok(self.regions.iter().map(|(r, _)| *r).collect())
        }

        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            for (region, data) in &self.regions {
                if region.base <= addr && addr + buf.len() <= region.base + region.size {
                    if self.broken.contains(&region.base) {
                        break;
                    }
                    let start = addr - region.base;
                    buf.copy_from_slice(&data[start..start + buf.len()]);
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

    fn addresses(report: &ScanReport) -> Vec<usize> {
        report.matches.iter().map(|m| m.address).collect()
    }

    #[test]
    fn parses_patterns() {
        let p = Pattern::parse("5A 5a ?? ? FF").unwrap();
        assert_eq!(p.len(), 5);
        assert_eq!(p.to_string(), "5A 5A ?? ?? FF");
        // Extra whitespace is fine.
        assert_eq!(Pattern::parse("  01\t02  ").unwrap().len(), 2);
    }

    #[test]
    fn rejects_bad_patterns() {
        for bad in ["", "   ", "?? ??", "5G", "123", "5A,5B", "0x5A"] {
            assert!(Pattern::parse(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn finds_with_wildcards() {
        let p = Pattern::parse("01 ?? 03").unwrap();
        assert_eq!(p.find_all(&[0, 1, 2, 3, 1, 9, 3, 1]), vec![1, 4]);
    }

    #[test]
    fn leading_wildcard() {
        let p = Pattern::parse("?? 02").unwrap();
        assert_eq!(p.find_all(&[2, 2, 2]), vec![0, 1]);
    }

    #[test]
    fn overlapping_matches() {
        let p = Pattern::parse("AA AA").unwrap();
        assert_eq!(p.find_all(&[0xAA, 0xAA, 0xAA]), vec![0, 1]);
    }

    #[test]
    fn haystack_shorter_than_pattern() {
        let p = Pattern::parse("01 02 03").unwrap();
        assert!(p.find_all(&[1, 2]).is_empty());
    }

    #[test]
    fn match_across_chunk_boundary_is_found_once() {
        let mut data = vec![0u8; 20];
        // Starts at offset 3 and crosses the chunk boundary at 4.
        data[3..6].copy_from_slice(&[7, 8, 9]);
        // Starts exactly on a chunk boundary (8).
        data[8..11].copy_from_slice(&[7, 8, 9]);
        let mem = FakeMemory::new().region(0x1000, true, data);
        let p = Pattern::parse("07 08 09").unwrap();

        for chunk in [1, 2, 3, 4, 5, 7, 64] {
            let report = scan_chunked(&mem, &p, ScanOptions::default(), chunk).unwrap();
            assert_eq!(addresses(&report), vec![0x1003, 0x1008], "chunk {chunk}");
            assert_eq!(report.total, 2, "chunk {chunk}");
        }
    }

    #[test]
    fn writable_only_skips_read_only_regions() {
        let mem = FakeMemory::new()
            .region(0x1000, false, vec![1, 2, 3])
            .region(0x2000, true, vec![1, 2, 3]);
        let p = Pattern::parse("01 02").unwrap();

        let all = scan_chunked(&mem, &p, ScanOptions::default(), 4).unwrap();
        assert_eq!(addresses(&all), vec![0x1000, 0x2000]);

        let options = ScanOptions {
            writable_only: true,
            ..ScanOptions::default()
        };
        let writable = scan_chunked(&mem, &p, options, 4).unwrap();
        assert_eq!(addresses(&writable), vec![0x2000]);
    }

    #[test]
    fn max_results_keeps_counting() {
        let mem = FakeMemory::new().region(0x1000, true, vec![5; 10]);
        let p = Pattern::parse("05").unwrap();
        let options = ScanOptions {
            max_results: 3,
            ..ScanOptions::default()
        };
        let report = scan_chunked(&mem, &p, options, 4).unwrap();
        assert_eq!(report.matches.len(), 3);
        assert_eq!(report.total, 10);
    }

    #[test]
    fn unreadable_region_is_skipped_and_counted() {
        let mut mem =
            FakeMemory::new()
                .region(0x1000, true, vec![1, 2])
                .region(0x2000, true, vec![1, 2]);
        mem.broken.push(0x1000);
        let p = Pattern::parse("01 02").unwrap();
        let report = scan_chunked(&mem, &p, ScanOptions::default(), 4).unwrap();
        assert_eq!(addresses(&report), vec![0x2000]);
        assert_eq!(report.unreadable_regions, 1);
    }

    #[test]
    fn exact_pattern() {
        let p = Pattern::exact(b"ZZ").unwrap();
        assert_eq!(p.to_string(), "5A 5A");
        assert!(Pattern::exact(&[]).is_err());
    }
}

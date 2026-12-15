//! Finding a game value step by step, the way Cheat Engine does it.
//!
//! 1. The first scan looks for a value (say the 100 HP the game shows) in all
//!    writable memory. That finds hundreds or thousands of addresses.
//! 2. The player changes the value in the game (takes damage), and the next
//!    scan keeps only the addresses that now hold the new value, or that
//!    changed the right way. A few rounds usually leave one address.
//!
//! The next scan only reads the addresses left from the round before, so it
//! takes a moment even when the first scan took seconds.
//!
//! When the value is not shown as a number (a health bar, a stamina meter),
//! the search starts from a snapshot of all writable memory instead, and the
//! next scans keep what changed the right way.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use crate::memory::{MemorySource, RegionKind};
use crate::value::ValueType;
use crate::{Error, Result};

/// Most addresses one search keeps. A first scan for a common value like 0
/// or 1 could find tens of millions; past this limit the user is asked to
/// search for a less common value instead.
pub const MAX_RESULTS: usize = 5_000_000;

/// How much memory the first scan reads at a time.
const CHUNK_SIZE: usize = 1024 * 1024;

/// Addresses closer together than this are read with one call in the next
/// scan. One call per address would make a big next scan take minutes.
const SPAN_LIMIT: usize = 64 * 1024;

/// A value read from memory, as a number that can be compared.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Number {
    Int(i64),
    Float(f64),
}

impl Number {
    fn as_f64(self) -> f64 {
        match self {
            Number::Int(i) => i as f64,
            Number::Float(f) => f,
        }
    }
}

/// Decodes `bytes` as `ty`. NaN and infinity never match anything, so they
/// come back as `None`.
fn decode(ty: ValueType, bytes: &[u8]) -> Option<Number> {
    let number = match ty {
        ValueType::U8 => Number::Int(i64::from(*bytes.first()?)),
        ValueType::I32 => Number::Int(i64::from(i32::from_le_bytes(bytes.try_into().ok()?))),
        ValueType::I64 => Number::Int(i64::from_le_bytes(bytes.try_into().ok()?)),
        ValueType::F32 => {
            let f = f32::from_le_bytes(bytes.try_into().ok()?);
            if !f.is_finite() {
                return None;
            }
            Number::Float(f64::from(f))
        }
        ValueType::F64 => {
            let f = f64::from_le_bytes(bytes.try_into().ok()?);
            if !f.is_finite() {
                return None;
            }
            Number::Float(f)
        }
    };
    Some(number)
}

/// "The value is X", parsed for one value type.
///
/// Games often keep HP as a float and show it rounded, so for floats the
/// value matches within the precision it was typed with: `100` finds 99.5 to
/// 100.5, and `87.25` finds 87.245 to 87.255.
#[derive(Clone, Debug, PartialEq)]
pub struct ValueQuery {
    ty: ValueType,
    target: Number,
    tolerance: f64,
}

impl ValueQuery {
    pub fn parse(ty: ValueType, text: &str) -> Result<Self> {
        let text = text.trim();
        // encode checks the range and that floats are finite, with the same
        // error message as write.
        let bytes = ty.encode(text)?;
        let target = decode(ty, &bytes).ok_or_else(|| Error::InvalidValue {
            text: text.to_string(),
            ty,
        })?;
        let tolerance = match ty {
            ValueType::F32 | ValueType::F64 => {
                let decimals = text
                    .split_once('.')
                    .map(|(_, frac)| frac.chars().take_while(char::is_ascii_digit).count())
                    .unwrap_or(0);
                0.5 * 10f64.powi(-(decimals.min(15) as i32))
            }
            _ => 0.0,
        };
        Ok(Self {
            ty,
            target,
            tolerance,
        })
    }

    pub fn ty(&self) -> ValueType {
        self.ty
    }

    fn matches(&self, bytes: &[u8]) -> bool {
        match (decode(self.ty, bytes), self.target) {
            (Some(Number::Int(have)), Number::Int(want)) => have == want,
            (Some(have), want) => (have.as_f64() - want.as_f64()).abs() <= self.tolerance,
            (None, _) => false,
        }
    }
}

/// How the next scan picks which addresses to keep.
#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    /// The value is now this.
    Equals(ValueQuery),
    /// The value is different from last time.
    Changed,
    /// The value is the same as last time.
    Unchanged,
    /// The value went up since last time.
    Increased,
    /// The value went down since last time.
    Decreased,
}

impl Filter {
    fn keeps(&self, ty: ValueType, old: &[u8], new: &[u8]) -> bool {
        let compare = || match (decode(ty, old), decode(ty, new)) {
            (Some(Number::Int(a)), Some(Number::Int(b))) => Some(b.cmp(&a)),
            (Some(a), Some(b)) => b.as_f64().partial_cmp(&a.as_f64()),
            _ => None,
        };
        match self {
            Filter::Equals(query) => query.matches(new),
            Filter::Changed => old != new,
            Filter::Unchanged => old == new,
            Filter::Increased => compare() == Some(std::cmp::Ordering::Greater),
            Filter::Decreased => compare() == Some(std::cmp::Ordering::Less),
        }
    }
}

/// The addresses a search has left, and the value each had at the last scan.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanResults {
    ty: ValueType,
    /// Lowest address first.
    addresses: Vec<usize>,
    /// `ty.size()` bytes per address, in the same order.
    values: Vec<u8>,
    /// The first scan found more than [`MAX_RESULTS`] and kept only those.
    truncated: bool,
    /// Memory regions the last scan could not read (freed while scanning).
    unreadable: usize,
}

impl ScanResults {
    fn new(ty: ValueType) -> Self {
        Self {
            ty,
            addresses: Vec::new(),
            values: Vec::new(),
            truncated: false,
            unreadable: 0,
        }
    }

    fn push(&mut self, address: usize, value: &[u8]) {
        self.addresses.push(address);
        self.values.extend_from_slice(value);
    }

    pub fn ty(&self) -> ValueType {
        self.ty
    }

    pub fn len(&self) -> usize {
        self.addresses.len()
    }

    pub fn is_empty(&self) -> bool {
        self.addresses.is_empty()
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn unreadable(&self) -> usize {
        self.unreadable
    }

    /// Addresses with their value at the last scan.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &[u8])> {
        self.addresses
            .iter()
            .copied()
            .zip(self.values.chunks_exact(self.ty.size()))
    }
}

/// Values sit at addresses that are a multiple of their size (up to 4), as
/// compilers lay them out. Skipping the rest finds the same game values with
/// a quarter of the false hits, like Cheat Engine's default "fast scan".
fn alignment(ty: ValueType) -> usize {
    ty.size().min(4)
}

/// Looks through all writable memory for `query`.
pub fn first_scan(source: &impl MemorySource, query: &ValueQuery) -> Result<ScanResults> {
    first_scan_chunked(source, query, CHUNK_SIZE)
}

fn first_scan_chunked(
    source: &impl MemorySource,
    query: &ValueQuery,
    chunk: usize,
) -> Result<ScanResults> {
    let ty = query.ty;
    let size = ty.size();
    let align = alignment(ty);
    // Whole steps of `align`, so every chunk starts on an aligned address.
    let chunk = (chunk.max(align) / align) * align;
    let mut results = ScanResults::new(ty);
    let mut buf = Vec::new();

    for region in source.regions()? {
        // Game values change while the game runs, so they are never in
        // read-only memory.
        if !region.writable {
            continue;
        }
        let mut offset = 0usize;
        while offset < region.size {
            // Read a little past the chunk so a value that crosses into the
            // next chunk is still whole. Only values that start inside this
            // chunk are counted.
            let len = (chunk + size - 1).min(region.size - offset);
            buf.resize(len, 0);
            if source.read_into(region.base + offset, &mut buf).is_err() {
                results.unreadable += 1;
                break;
            }
            let base = region.base + offset;
            let first = (align - base % align) % align;
            let mut at = first;
            while at < chunk && at + size <= len {
                let value = &buf[at..at + size];
                if query.matches(value) {
                    if results.len() >= MAX_RESULTS {
                        results.truncated = true;
                        return Ok(results);
                    }
                    results.push(base + at, value);
                }
                at += align;
            }
            offset += chunk;
        }
    }
    Ok(results)
}

/// Reads the addresses left in `previous` again and keeps those that pass
/// `filter`. Addresses that cannot be read anymore are dropped.
pub fn next_scan(
    source: &impl MemorySource,
    previous: &ScanResults,
    filter: &Filter,
) -> ScanResults {
    let ty = previous.ty;
    let size = ty.size();
    let mut results = ScanResults::new(ty);
    let entries: Vec<(usize, &[u8])> = previous.iter().collect();
    let mut buf = Vec::new();

    let mut start = 0;
    while start < entries.len() {
        // Group addresses that are close together into one read.
        let span_base = entries[start].0;
        let mut end = start + 1;
        while end < entries.len()
            && entries[end].0 >= span_base
            && entries[end].0 + size - span_base <= SPAN_LIMIT
        {
            end += 1;
        }
        let group = &entries[start..end];
        let span_len = group[group.len() - 1].0 + size - span_base;

        buf.resize(span_len, 0);
        if source.read_into(span_base, &mut buf).is_ok() {
            for (address, old) in group {
                let at = address - span_base;
                let new = &buf[at..at + size];
                if filter.keeps(ty, old, new) {
                    results.push(*address, new);
                }
            }
        } else {
            // Part of the span is gone. Try each address on its own so the
            // ones that are still there are not lost.
            let mut one = vec![0u8; size];
            for (address, old) in group {
                if source.read_into(*address, &mut one).is_ok() && filter.keeps(ty, old, &one) {
                    results.push(*address, &one);
                }
            }
        }
        start = end;
    }
    results
}

/// Most memory one snapshot holds. A big game can have more writable
/// memory than this; then the user is asked to search for a known value.
pub const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024 * 1024;

/// A copy of the game's writable memory, for a search that starts without
/// knowing the value. Each aligned address has one bit that says whether it
/// is still a candidate, so even hundreds of millions of candidates cost
/// little more than the copied memory itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    ty: ValueType,
    /// Lowest address first, never overlapping.
    regions: Vec<SnapRegion>,
}

#[derive(Clone, Debug, PartialEq)]
struct SnapRegion {
    base: usize,
    /// The memory as it was at the last scan.
    data: Vec<u8>,
    /// One bit per aligned slot: still a candidate or not.
    mask: Vec<u64>,
}

/// Where the first aligned slot of a region starts, and how many slots fit.
fn slots(base: usize, len: usize, ty: ValueType) -> (usize, usize) {
    let align = alignment(ty);
    let first = (align - base % align) % align;
    if len < first + ty.size() {
        (first, 0)
    } else {
        (first, (len - first - ty.size()) / align + 1)
    }
}

fn bit(mask: &[u64], k: usize) -> bool {
    mask.get(k / 64).is_some_and(|w| w >> (k % 64) & 1 == 1)
}

fn clear_bit(mask: &mut [u64], k: usize) {
    if let Some(w) = mask.get_mut(k / 64) {
        *w &= !(1u64 << (k % 64));
    }
}

/// A mask with the first `count` bits set.
fn full_mask(count: usize) -> Vec<u64> {
    let mut mask = vec![u64::MAX; count.div_ceil(64)];
    if count % 64 != 0
        && let Some(last) = mask.last_mut()
    {
        *last = (1u64 << (count % 64)) - 1;
    }
    mask
}

impl SnapRegion {
    fn candidates(&self) -> usize {
        self.mask.iter().map(|w| w.count_ones() as usize).sum()
    }
}

impl Snapshot {
    pub fn ty(&self) -> ValueType {
        self.ty
    }

    /// Addresses that are still candidates.
    pub fn candidates(&self) -> usize {
        self.regions.iter().map(SnapRegion::candidates).sum()
    }

    /// Bytes of game memory copied.
    pub fn bytes(&self) -> usize {
        self.regions.iter().map(|r| r.data.len()).sum()
    }
}

/// Copies all writable memory, for a search with an unknown starting value.
///
/// Memory mapped from files or shared with the graphics driver is skipped:
/// game values live in the game's own memory, and Cheat Engine skips it by
/// default for the same reason.
pub fn snapshot(source: &impl MemorySource, ty: ValueType) -> Result<Snapshot> {
    snapshot_limited(source, ty, MAX_SNAPSHOT_BYTES)
}

fn snapshot_limited(source: &impl MemorySource, ty: ValueType, limit: usize) -> Result<Snapshot> {
    let mut regions = Vec::new();
    let mut total = 0usize;
    let mut buf = Vec::new();
    for region in source.regions()? {
        if !region.writable || region.kind == RegionKind::Mapped {
            continue;
        }
        total = total.saturating_add(region.size);
        if total > limit {
            return Err(Error::SnapshotTooLarge {
                limit_mb: limit / (1024 * 1024),
            });
        }
        // Read in chunks and keep what could be read: a region that is
        // freed halfway through is cut short, not lost.
        let mut data = Vec::with_capacity(region.size);
        while data.len() < region.size {
            let len = CHUNK_SIZE.min(region.size - data.len());
            buf.resize(len, 0);
            if source
                .read_into(region.base + data.len(), &mut buf)
                .is_err()
            {
                break;
            }
            data.extend_from_slice(&buf);
        }
        let (_, count) = slots(region.base, data.len(), ty);
        if count > 0 {
            regions.push(SnapRegion {
                base: region.base,
                data,
                mask: full_mask(count),
            });
        }
    }
    Ok(Snapshot { ty, regions })
}

/// A search in progress: still a snapshot, or already a list of addresses.
#[derive(Clone, Debug, PartialEq)]
pub enum Search {
    Snapshot(Snapshot),
    Results(ScanResults),
}

impl Search {
    pub fn ty(&self) -> ValueType {
        match self {
            Search::Snapshot(s) => s.ty,
            Search::Results(r) => r.ty,
        }
    }

    /// Addresses still in the search.
    pub fn candidates(&self) -> usize {
        match self {
            Search::Snapshot(s) => s.candidates(),
            Search::Results(r) => r.len(),
        }
    }
}

/// One round of narrowing down, for either kind of search.
pub fn next_search(source: &impl MemorySource, previous: Search, filter: &Filter) -> Search {
    match previous {
        Search::Results(results) => Search::Results(next_scan(source, &results, filter)),
        Search::Snapshot(snapshot) => next_snapshot(source, snapshot, filter, MAX_RESULTS),
    }
}

/// Compares the snapshot with memory now. The snapshot is updated in place,
/// so memory use does not double. Once few enough candidates are left
/// (`limit`), they become a plain address list.
fn next_snapshot(
    source: &impl MemorySource,
    mut snapshot: Snapshot,
    filter: &Filter,
    limit: usize,
) -> Search {
    let ty = snapshot.ty;
    let size = ty.size();
    let align = alignment(ty);
    let chunk = (CHUNK_SIZE / align) * align;
    let mut buf = Vec::new();

    for region in &mut snapshot.regions {
        let len = region.data.len();
        let (first, _) = slots(region.base, len, ty);
        let mut offset = 0usize;
        while offset < len {
            let chunk_end = (offset + chunk).min(len);
            let read_len = (chunk_end + size - 1).min(len) - offset;
            buf.resize(read_len, 0);
            let mut start = if offset <= first {
                first
            } else {
                first + (offset - first).div_ceil(align) * align
            };
            if source.read_into(region.base + offset, &mut buf).is_err() {
                // Gone from here on: nothing past this point is a candidate.
                while start + size <= len {
                    clear_bit(&mut region.mask, (start - first) / align);
                    start += align;
                }
                break;
            }
            // Compare every slot that starts in this chunk. A slot that runs
            // into the next chunk still sees the old bytes there, because the
            // old data is only replaced after this loop.
            while start < chunk_end && start + size <= len {
                let k = (start - first) / align;
                if bit(&region.mask, k) {
                    let old = &region.data[start..start + size];
                    let new = &buf[start - offset..start - offset + size];
                    if !filter.keeps(ty, old, new) {
                        clear_bit(&mut region.mask, k);
                    }
                }
                start += align;
            }
            region.data[offset..chunk_end].copy_from_slice(&buf[..chunk_end - offset]);
            offset = chunk_end;
        }
    }
    snapshot.regions.retain(|r| r.candidates() > 0);

    if snapshot.candidates() > limit {
        return Search::Snapshot(snapshot);
    }
    let mut results = ScanResults::new(ty);
    for region in &snapshot.regions {
        let (first, count) = slots(region.base, region.data.len(), ty);
        for k in (0..count).filter(|&k| bit(&region.mask, k)) {
            let at = first + k * align;
            results.push(region.base + at, &region.data[at..at + size]);
        }
    }
    Search::Results(results)
}

/// A search saved between commands, with the process it belongs to.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedSearch {
    pub pid: u32,
    pub process_name: String,
    pub search: Search,
}

const FILE_MAGIC: &[u8; 8] = b"ZZSRCH02";
const MAX_NAME_LEN: usize = 260;
/// A process has far fewer memory regions than this.
const MAX_REGIONS: usize = 1_000_000;

fn type_code(ty: ValueType) -> u8 {
    match ty {
        ValueType::U8 => 1,
        ValueType::I32 => 2,
        ValueType::I64 => 3,
        ValueType::F32 => 4,
        ValueType::F64 => 5,
    }
}

fn type_from_code(code: u8) -> Option<ValueType> {
    Some(match code {
        1 => ValueType::U8,
        2 => ValueType::I32,
        3 => ValueType::I64,
        4 => ValueType::F32,
        5 => ValueType::F64,
        _ => return None,
    })
}

impl SavedSearch {
    /// Writes the search to `path`. A snapshot can be gigabytes, so it is
    /// streamed, and written to a temporary file first so a failed save never
    /// leaves half a file behind.
    pub fn save(&self, path: &Path) -> Result<()> {
        let failed = |e: io::Error| Error::SearchFile {
            reason: format!("Saving failed ({}).", e.kind()),
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(failed)?;
        }
        let temp = path.with_extension("tmp");
        let result = File::create(&temp).and_then(|file| {
            let mut out = BufWriter::new(file);
            self.write_to(&mut out)?;
            out.flush()
        });
        if let Err(e) = result {
            let _ = fs::remove_file(&temp);
            return Err(failed(e));
        }
        fs::rename(&temp, path).map_err(failed)
    }

    fn write_to(&self, out: &mut impl Write) -> io::Result<()> {
        let name = self.process_name.as_bytes();
        let name = &name[..name.len().min(MAX_NAME_LEN)];
        out.write_all(FILE_MAGIC)?;
        out.write_all(&self.pid.to_le_bytes())?;
        out.write_all(&(name.len() as u16).to_le_bytes())?;
        out.write_all(name)?;
        out.write_all(&[type_code(self.search.ty())])?;
        match &self.search {
            Search::Results(r) => {
                out.write_all(&[0, u8::from(r.truncated)])?;
                out.write_all(&(r.len() as u64).to_le_bytes())?;
                for address in &r.addresses {
                    out.write_all(&(*address as u64).to_le_bytes())?;
                }
                out.write_all(&r.values)?;
            }
            Search::Snapshot(s) => {
                out.write_all(&[1])?;
                out.write_all(&(s.regions.len() as u64).to_le_bytes())?;
                for region in &s.regions {
                    out.write_all(&(region.base as u64).to_le_bytes())?;
                    out.write_all(&(region.data.len() as u64).to_le_bytes())?;
                    out.write_all(&region.data)?;
                    for word in &region.mask {
                        out.write_all(&word.to_le_bytes())?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Reads a search saved with [`SavedSearch::save`]. Anything that does
    /// not look exactly right is refused rather than half used.
    pub fn load(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|e| Error::SearchFile {
            reason: if e.kind() == io::ErrorKind::NotFound {
                "There is no search yet.".into()
            } else {
                format!("Reading failed ({}).", e.kind())
            },
        })?;
        Self::read_from(&mut BufReader::new(file)).ok_or_else(|| Error::SearchFile {
            reason: "The file is damaged or from another version of Zazam.".into(),
        })
    }

    fn read_from(input: &mut impl Read) -> Option<Self> {
        let mut magic = [0u8; 8];
        input.read_exact(&mut magic).ok()?;
        if &magic != FILE_MAGIC {
            return None;
        }
        let pid = u32::from_le_bytes(read_array(input)?);
        let name_len = usize::from(u16::from_le_bytes(read_array(input)?));
        if name_len > MAX_NAME_LEN {
            return None;
        }
        let process_name = String::from_utf8(read_vec(input, name_len)?).ok()?;
        let ty = type_from_code(read_array::<1>(input)?[0])?;
        let search = match read_array::<1>(input)?[0] {
            0 => Search::Results(read_results(input, ty)?),
            1 => Search::Snapshot(read_snapshot(input, ty)?),
            _ => return None,
        };
        // Nothing may follow.
        if input.read(&mut [0u8; 1]).ok()? != 0 {
            return None;
        }
        Some(Self {
            pid,
            process_name,
            search,
        })
    }
}

fn read_array<const N: usize>(input: &mut impl Read) -> Option<[u8; N]> {
    let mut buf = [0u8; N];
    input.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Reads `len` bytes. Callers check `len` against a limit first, so a damaged
/// length cannot make this allocate gigabytes.
fn read_vec(input: &mut impl Read, len: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; len];
    input.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn read_len(input: &mut impl Read) -> Option<usize> {
    usize::try_from(u64::from_le_bytes(read_array(input)?)).ok()
}

fn read_results(input: &mut impl Read, ty: ValueType) -> Option<ScanResults> {
    let truncated = match read_array::<1>(input)?[0] {
        0 => false,
        1 => true,
        _ => return None,
    };
    let count = read_len(input)?;
    if count > MAX_RESULTS {
        return None;
    }
    let addresses = read_vec(input, count * 8)?
        .chunks_exact(8)
        .map(|c| c.try_into().ok().map(u64::from_le_bytes))
        .map(|a| a.and_then(|a| usize::try_from(a).ok()))
        .collect::<Option<Vec<_>>>()?;
    if addresses.windows(2).any(|w| w[0] >= w[1]) {
        return None;
    }
    let values = read_vec(input, count * ty.size())?;
    Some(ScanResults {
        ty,
        addresses,
        values,
        truncated,
        unreadable: 0,
    })
}

fn read_snapshot(input: &mut impl Read, ty: ValueType) -> Option<Snapshot> {
    let count = read_len(input)?;
    if count > MAX_REGIONS {
        return None;
    }
    let mut regions: Vec<SnapRegion> = Vec::with_capacity(count);
    let mut total = 0usize;
    for _ in 0..count {
        let base = read_len(input)?;
        let len = read_len(input)?;
        total = total.checked_add(len)?;
        let end = base.checked_add(len)?;
        let after_previous = regions
            .last()
            .is_none_or(|prev| prev.base + prev.data.len() <= base);
        if total > MAX_SNAPSHOT_BYTES || !after_previous || end < base {
            return None;
        }
        let data = read_vec(input, len)?;
        let (_, slot_count) = slots(base, len, ty);
        let words = slot_count.div_ceil(64);
        let mask = read_vec(input, words * 8)?
            .chunks_exact(8)
            .map(|c| c.try_into().ok().map(u64::from_le_bytes))
            .collect::<Option<Vec<_>>>()?;
        // Bits past the last slot must be clear, or they would count as
        // candidates that do not exist.
        if slot_count % 64 != 0 && mask.last().is_some_and(|w| w >> (slot_count % 64) != 0) {
            return None;
        }
        regions.push(SnapRegion { base, data, mask });
    }
    Some(Snapshot { ty, regions })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Region, RegionKind};
    use std::sync::Mutex;

    /// Regions of fake memory that the test can change between scans.
    struct Fake {
        regions: Mutex<Vec<(Region, Vec<u8>)>>,
    }

    impl Fake {
        fn new(regions: &[(usize, bool, usize)]) -> Self {
            let regions = regions
                .iter()
                .map(|&(base, writable, size)| {
                    (
                        Region {
                            base,
                            size,
                            writable,
                            executable: false,
                            kind: RegionKind::Private,
                        },
                        vec![0u8; size],
                    )
                })
                .collect();
            Self {
                regions: Mutex::new(regions),
            }
        }

        fn set(&self, addr: usize, bytes: &[u8]) {
            for (region, data) in self.regions.lock().unwrap().iter_mut() {
                if region.base <= addr && addr + bytes.len() <= region.base + region.size {
                    let at = addr - region.base;
                    data[at..at + bytes.len()].copy_from_slice(bytes);
                    return;
                }
            }
            panic!("{addr:#x} is outside the fake memory");
        }

        fn free(&self, base: usize) {
            self.regions.lock().unwrap().retain(|(r, _)| r.base != base);
        }
    }

    impl MemorySource for Fake {
        fn regions(&self) -> Result<Vec<Region>> {
            Ok(self
                .regions
                .lock()
                .unwrap()
                .iter()
                .map(|(r, _)| *r)
                .collect())
        }
        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            for (region, data) in self.regions.lock().unwrap().iter() {
                if region.base <= addr && addr + buf.len() <= region.base + region.size {
                    let at = addr - region.base;
                    buf.copy_from_slice(&data[at..at + buf.len()]);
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

    fn query(ty: ValueType, text: &str) -> ValueQuery {
        ValueQuery::parse(ty, text).unwrap()
    }

    fn addresses(results: &ScanResults) -> Vec<usize> {
        results.iter().map(|(a, _)| a).collect()
    }

    #[test]
    fn first_scan_finds_aligned_values_in_writable_memory() {
        let memory = Fake::new(&[(0x1000, true, 0x100), (0x2000, false, 0x100)]);
        memory.set(0x1010, &100i32.to_le_bytes());
        memory.set(0x1022, &100i32.to_le_bytes()); // not aligned
        memory.set(0x1040, &100i32.to_le_bytes());
        memory.set(0x2000, &100i32.to_le_bytes()); // read-only
        let results = first_scan(&memory, &query(ValueType::I32, "100")).unwrap();
        assert_eq!(addresses(&results), [0x1010, 0x1040]);
    }

    #[test]
    fn values_across_chunk_edges_are_found_once() {
        let memory = Fake::new(&[(0x1000, true, 64)]);
        memory.set(0x1000 + 12, &7i64.to_le_bytes()); // crosses the 16-byte chunk edge
        memory.set(0x1000 + 32, &7i64.to_le_bytes()); // starts exactly on one
        let results = first_scan_chunked(&memory, &query(ValueType::I64, "7"), 16).unwrap();
        assert_eq!(addresses(&results), [0x100C, 0x1020]);
    }

    #[test]
    fn floats_match_within_the_typed_precision() {
        let memory = Fake::new(&[(0x1000, true, 0x40)]);
        memory.set(0x1000, &99.6f32.to_le_bytes());
        memory.set(0x1004, &100.4f32.to_le_bytes());
        memory.set(0x1008, &100.6f32.to_le_bytes());
        memory.set(0x100C, &87.25f32.to_le_bytes());
        memory.set(0x1010, &f32::NAN.to_le_bytes());
        let rounded = first_scan(&memory, &query(ValueType::F32, "100")).unwrap();
        assert_eq!(addresses(&rounded), [0x1000, 0x1004]);
        let precise = first_scan(&memory, &query(ValueType::F32, "87.25")).unwrap();
        assert_eq!(addresses(&precise), [0x100C]);
    }

    #[test]
    fn next_scan_narrows_down() {
        let memory = Fake::new(&[(0x1000, true, 0x100)]);
        for addr in [0x1000, 0x1010, 0x1020, 0x1030] {
            memory.set(addr, &100i32.to_le_bytes());
        }
        let first = first_scan(&memory, &query(ValueType::I32, "100")).unwrap();
        assert_eq!(first.len(), 4);

        // The player takes damage: only 0x1020 is the real HP.
        memory.set(0x1020, &87i32.to_le_bytes());
        memory.set(0x1030, &250i32.to_le_bytes());

        let decreased = next_scan(&memory, &first, &Filter::Decreased);
        assert_eq!(addresses(&decreased), [0x1020]);
        let changed = next_scan(&memory, &first, &Filter::Changed);
        assert_eq!(addresses(&changed), [0x1020, 0x1030]);
        let increased = next_scan(&memory, &first, &Filter::Increased);
        assert_eq!(addresses(&increased), [0x1030]);
        let unchanged = next_scan(&memory, &first, &Filter::Unchanged);
        assert_eq!(addresses(&unchanged), [0x1000, 0x1010]);
        let equals = next_scan(
            &memory,
            &first,
            &Filter::Equals(query(ValueType::I32, "87")),
        );
        assert_eq!(addresses(&equals), [0x1020]);
        // The kept value is the new one, so the next round compares to 87.
        assert_eq!(equals.iter().next().unwrap().1, 87i32.to_le_bytes());
    }

    #[test]
    fn freed_memory_drops_out_but_the_rest_stays() {
        let memory = Fake::new(&[(0x1000, true, 0x100), (0x1100, true, 0x100)]);
        memory.set(0x10F0, &5i32.to_le_bytes());
        memory.set(0x1100, &5i32.to_le_bytes());
        let first = first_scan(&memory, &query(ValueType::I32, "5")).unwrap();
        assert_eq!(first.len(), 2);
        // Both addresses are in one read span, but the second region is freed.
        memory.free(0x1100);
        let next = next_scan(&memory, &first, &Filter::Unchanged);
        assert_eq!(addresses(&next), [0x10F0]);
    }

    #[test]
    fn far_apart_addresses_are_read_separately() {
        let memory = Fake::new(&[(0x1000, true, 0x100), (0x90000, true, 0x100)]);
        memory.set(0x1000, &3u8.to_le_bytes());
        memory.set(0x90000, &3u8.to_le_bytes());
        let first = first_scan(&memory, &query(ValueType::U8, "3")).unwrap();
        let next = next_scan(&memory, &first, &Filter::Unchanged);
        assert_eq!(addresses(&next), [0x1000, 0x90000]);
    }

    #[test]
    fn bad_queries_are_refused() {
        assert!(ValueQuery::parse(ValueType::I32, "abc").is_err());
        assert!(ValueQuery::parse(ValueType::U8, "300").is_err());
        assert!(ValueQuery::parse(ValueType::F32, "inf").is_err());
    }

    #[test]
    fn unknown_value_search_narrows_down() {
        let memory = Fake::new(&[(0x1000, true, 0x100), (0x2000, false, 0x100)]);
        memory.set(0x1020, &100i32.to_le_bytes());
        memory.set(0x1080, &50i32.to_le_bytes());
        let snap = snapshot(&memory, ValueType::I32).unwrap();
        // Only the writable region, one slot per 4 bytes.
        assert_eq!(snap.bytes(), 0x100);
        assert_eq!(snap.candidates(), 0x40);

        // A health bar goes down; another value goes up.
        memory.set(0x1020, &80i32.to_le_bytes());
        memory.set(0x1080, &70i32.to_le_bytes());
        let Search::Results(results) =
            next_snapshot(&memory, snap, &Filter::Decreased, MAX_RESULTS)
        else {
            panic!("few candidates should become a list");
        };
        assert_eq!(addresses(&results), [0x1020]);
        assert_eq!(results.iter().next().unwrap().1, 80i32.to_le_bytes());
    }

    #[test]
    fn many_candidates_stay_a_snapshot() {
        let memory = Fake::new(&[(0x1000, true, 0x100)]);
        let snap = snapshot(&memory, ValueType::I32).unwrap();
        memory.set(0x10F0, &1i32.to_le_bytes());
        // 0x3F slots are unchanged: above the limit of 10, so still a snapshot.
        let Search::Snapshot(snap) = next_snapshot(&memory, snap, &Filter::Unchanged, 10) else {
            panic!("too many candidates for a list");
        };
        assert_eq!(snap.candidates(), 0x3F);
        // The next round compares with the updated copy, so 0x10F0 is unchanged now.
        let search = next_search(&memory, Search::Snapshot(snap), &Filter::Changed);
        assert_eq!(search.candidates(), 0);
    }

    #[test]
    fn values_across_snapshot_chunks_are_compared() {
        // Two chunks; an i64 at 4 bytes before the edge spans both.
        let memory = Fake::new(&[(0x1000, true, CHUNK_SIZE * 2)]);
        let edge = 0x1000 + CHUNK_SIZE - 4;
        memory.set(edge, &10i64.to_le_bytes());
        let snap = snapshot(&memory, ValueType::I64).unwrap();
        memory.set(edge, &(1i64 << 40).to_le_bytes());
        let Search::Results(results) = next_snapshot(
            &memory,
            snap,
            &Filter::Equals(query(ValueType::I64, "1099511627776")),
            MAX_RESULTS,
        ) else {
            panic!("one candidate should become a list");
        };
        assert_eq!(addresses(&results), [edge]);
    }

    #[test]
    fn freed_memory_leaves_the_snapshot() {
        let memory = Fake::new(&[(0x1000, true, 0x100), (0x2000, true, 0x100)]);
        let snap = snapshot(&memory, ValueType::U8).unwrap();
        memory.free(0x2000);
        let search = next_snapshot(&memory, snap, &Filter::Unchanged, 0x1000);
        assert_eq!(search.candidates(), 0x100);
    }

    #[test]
    fn too_much_memory_is_refused() {
        let memory = Fake::new(&[(0x1000, true, 0x100), (0x2000, true, 0x100)]);
        assert!(matches!(
            snapshot_limited(&memory, ValueType::I32, 0x180),
            Err(Error::SnapshotTooLarge { .. })
        ));
    }

    fn round_trip(saved: &SavedSearch) {
        let mut bytes = Vec::new();
        saved.write_to(&mut bytes).unwrap();
        assert_eq!(
            &SavedSearch::read_from(&mut bytes.as_slice()).unwrap(),
            saved
        );
        // Any extra or missing byte makes the file unusable.
        bytes.push(0);
        assert!(SavedSearch::read_from(&mut bytes.as_slice()).is_none());
        bytes.truncate(bytes.len() - 2);
        assert!(SavedSearch::read_from(&mut bytes.as_slice()).is_none());
    }

    #[test]
    fn saved_searches_round_trip_and_damage_is_refused() {
        let memory = Fake::new(&[(0x1000, true, 0x100), (0x3000, true, 0x83)]);
        memory.set(0x1010, &2.5f64.to_le_bytes());
        memory.set(0x1040, &2.5f64.to_le_bytes());
        let results = first_scan(&memory, &query(ValueType::F64, "2.5")).unwrap();
        let name = "Peli ääkkösillä.exe";
        round_trip(&SavedSearch {
            pid: 1234,
            process_name: name.into(),
            search: Search::Results(results),
        });
        let snap = snapshot(&memory, ValueType::I32).unwrap();
        round_trip(&SavedSearch {
            pid: 1234,
            process_name: name.into(),
            search: Search::Snapshot(snap.clone()),
        });

        // An unknown type code is refused.
        let mut bytes = Vec::new();
        SavedSearch {
            pid: 1,
            process_name: name.into(),
            search: Search::Snapshot(snap),
        }
        .write_to(&mut bytes)
        .unwrap();
        bytes[8 + 4 + 2 + name.len()] = 9;
        assert!(SavedSearch::read_from(&mut bytes.as_slice()).is_none());
        assert!(SavedSearch::read_from(&mut b"nonsense".as_slice()).is_none());

        // Through a real file, and a missing file is a clear error.
        let dir = std::env::temp_dir().join(format!("zazam-search-test-{}", std::process::id()));
        let path = dir.join("search.bin");
        let saved = SavedSearch {
            pid: 7,
            process_name: name.into(),
            search: Search::Results(first_scan(&memory, &query(ValueType::F64, "2.5")).unwrap()),
        };
        saved.save(&path).unwrap();
        assert_eq!(SavedSearch::load(&path).unwrap(), saved);
        assert!(!path.with_extension("tmp").exists());
        fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(
            SavedSearch::load(&path),
            Err(Error::SearchFile { .. })
        ));
    }
}

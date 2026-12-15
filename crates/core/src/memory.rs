//! Reading and writing another process's memory, and listing its memory regions.

use std::ffi::c_void;

use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEM_MAPPED, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOPY, VirtualQueryEx,
};

use crate::process::Process;
use crate::{Error, Result};

/// What kind of memory a region is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    /// Part of a loaded exe or DLL.
    Image,
    /// A mapped file or shared memory.
    Mapped,
    /// Memory the process allocated itself (heap, stacks, game data).
    Private,
}

/// A committed, readable block of memory in a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub base: usize,
    pub size: usize,
    pub writable: bool,
    pub executable: bool,
    pub kind: RegionKind,
}

/// Anything the scanner can read. A real process implements it, and tests
/// use a fake memory so the scanner can be tested without Windows.
pub trait MemorySource: Sync {
    /// Readable regions, lowest address first.
    fn regions(&self) -> Result<Vec<Region>>;
    /// Fills `buf` from `addr`. Fails unless every byte could be read.
    fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()>;
    /// Bytes in a pointer of the game: 8, or 4 in a 32-bit game.
    fn pointer_size(&self) -> usize {
        8
    }
}

/// Memory that can also be written. Lets the freeze list be tested without a
/// real process.
pub trait MemorySink: MemorySource {
    /// Writes all of `data` to `addr`.
    fn write_from(&self, addr: usize, data: &[u8]) -> Result<()>;
}

impl MemorySink for Process {
    fn write_from(&self, addr: usize, data: &[u8]) -> Result<()> {
        self.write_bytes(addr, data)
    }
}

impl Process {
    /// Reads `len` bytes from `addr`.
    pub fn read_bytes(&self, addr: usize, len: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        self.read_into(addr, &mut buf)?;
        Ok(buf)
    }

    /// Writes all of `data` to `addr`.
    pub fn write_bytes(&self, addr: usize, data: &[u8]) -> Result<()> {
        let mut written = 0usize;
        // SAFETY: `data` is valid for `data.len()` bytes. The target address
        // is in the other process, so a wrong address only makes the call fail.
        unsafe {
            WriteProcessMemory(
                self.handle(),
                addr as *const c_void,
                data.as_ptr().cast(),
                data.len(),
                Some(&mut written),
            )
        }
        .map_err(|source| Error::Write {
            addr,
            len: data.len(),
            source,
        })?;
        if written != data.len() {
            return Err(Error::PartialCopy {
                addr,
                len: data.len(),
                done: written,
            });
        }
        Ok(())
    }
}

impl MemorySource for Process {
    fn pointer_size(&self) -> usize {
        if self.is_32_bit() { 4 } else { 8 }
    }

    /// Walks the whole address space with VirtualQueryEx.
    fn regions(&self) -> Result<Vec<Region>> {
        let mut regions = Vec::new();
        let mut addr = 0usize;
        loop {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: `info` is a valid out buffer of the size passed.
            let filled = unsafe {
                VirtualQueryEx(
                    self.handle(),
                    Some(addr as *const c_void),
                    &mut info,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            // 0 means the end of the address space (or an address past it).
            if filled == 0 {
                break;
            }

            let base = info.BaseAddress as usize;
            if info.State == MEM_COMMIT {
                if let Some(access) = page_access(info.Protect.0) {
                    regions.push(Region {
                        base,
                        size: info.RegionSize,
                        writable: access.writable,
                        executable: access.executable,
                        kind: region_kind(info.Type.0),
                    });
                }
            }

            match base.checked_add(info.RegionSize) {
                Some(next) if next > addr => addr = next,
                _ => break,
            }
        }
        Ok(regions)
    }

    fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
        let mut read = 0usize;
        // SAFETY: `buf` is valid for `buf.len()` bytes of writes.
        unsafe {
            ReadProcessMemory(
                self.handle(),
                addr as *const c_void,
                buf.as_mut_ptr().cast(),
                buf.len(),
                Some(&mut read),
            )
        }
        .map_err(|source| Error::Read {
            addr,
            len: buf.len(),
            source,
        })?;
        if read != buf.len() {
            return Err(Error::PartialCopy {
                addr,
                len: buf.len(),
                done: read,
            });
        }
        Ok(())
    }
}

struct PageAccess {
    writable: bool,
    executable: bool,
}

/// Decodes a page protection value. `None` means the page cannot be read
/// (no access, or a guard page that would fault on first touch).
fn page_access(protect: u32) -> Option<PageAccess> {
    if protect & PAGE_GUARD.0 != 0 {
        return None;
    }
    // The low byte holds the base protection, the rest are modifiers.
    let base = protect & 0xFF;
    let (writable, executable) = match base {
        b if b == PAGE_READONLY.0 => (false, false),
        b if b == PAGE_READWRITE.0 || b == PAGE_WRITECOPY.0 => (true, false),
        b if b == PAGE_EXECUTE_READ.0 => (false, true),
        b if b == PAGE_EXECUTE_READWRITE.0 || b == PAGE_EXECUTE_WRITECOPY.0 => (true, true),
        _ => return None,
    };
    Some(PageAccess {
        writable,
        executable,
    })
}

fn region_kind(kind: u32) -> RegionKind {
    if kind == MEM_IMAGE.0 {
        RegionKind::Image
    } else if kind == MEM_MAPPED.0 {
        RegionKind::Mapped
    } else {
        RegionKind::Private
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Access;
    use windows::Win32::System::Memory::{PAGE_EXECUTE, PAGE_NOACCESS, PAGE_NOCACHE};

    #[test]
    fn page_protection_decoding() {
        let rw = page_access(PAGE_READWRITE.0).unwrap();
        assert!(rw.writable && !rw.executable);
        let rx = page_access(PAGE_EXECUTE_READ.0).unwrap();
        assert!(!rx.writable && rx.executable);
        // Modifiers do not change readability.
        assert!(page_access(PAGE_READWRITE.0 | PAGE_NOCACHE.0).is_some());
        // Not readable.
        assert!(page_access(PAGE_NOACCESS.0).is_none());
        assert!(page_access(PAGE_EXECUTE.0).is_none());
        assert!(page_access(PAGE_READWRITE.0 | PAGE_GUARD.0).is_none());
    }

    #[test]
    fn reads_own_memory() {
        let value: u64 = 0x1122_3344_5566_7788;
        let me = Process::open(std::process::id(), Access::Read).unwrap();
        let bytes = me
            .read_bytes(std::ptr::addr_of!(value) as usize, 8)
            .unwrap();
        assert_eq!(bytes, value.to_le_bytes());
    }

    #[test]
    fn own_regions_include_stack_variable() {
        let value = 7u32;
        let addr = std::ptr::addr_of!(value) as usize;
        let me = Process::open(std::process::id(), Access::Read).unwrap();
        let regions = me.regions().unwrap();
        let region = regions
            .iter()
            .find(|r| r.base <= addr && addr < r.base + r.size)
            .unwrap();
        assert!(region.writable);
        assert_eq!(region.kind, RegionKind::Private);
    }
}

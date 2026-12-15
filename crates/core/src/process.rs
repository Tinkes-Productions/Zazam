//! Finding and opening running processes.

use std::path::PathBuf;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_BAD_LENGTH, ERROR_INVALID_PARAMETER, HANDLE,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
    Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    IsWow64Process, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows::core::BOOL;

use crate::{Error, Result};

/// A running process as seen in the process list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    /// Executable file name, for example `REPO.exe`.
    pub name: String,
}

/// Lists all running processes with a Toolhelp32 snapshot.
pub fn list() -> Result<Vec<ProcessInfo>> {
    // SAFETY: plain Win32 call, the returned handle is owned by the guard below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|source| Error::ProcessList { source })?;
    let snapshot = HandleGuard(snapshot);

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut processes = Vec::new();
    // SAFETY: `entry` is a valid PROCESSENTRY32W with dwSize set.
    let mut next = unsafe { Process32FirstW(snapshot.0, &mut entry) };
    while next.is_ok() {
        processes.push(ProcessInfo {
            pid: entry.th32ProcessID,
            name: wide_to_string(&entry.szExeFile),
        });
        // SAFETY: as above.
        next = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
    Ok(processes)
}

/// Finds exactly one process. A number is taken as a process ID, anything
/// else as an executable name (`.exe` may be left out, case does not matter).
pub fn resolve(query: &str) -> Result<ProcessInfo> {
    let processes = list()?;

    if let Ok(pid) = query.parse::<u32>() {
        return processes
            .into_iter()
            .find(|p| p.pid == pid)
            .ok_or(Error::ProcessGone { pid });
    }

    let mut found: Vec<ProcessInfo> = processes
        .into_iter()
        .filter(|p| name_matches(&p.name, query))
        .collect();
    match found.len() {
        0 => Err(Error::ProcessNotFound {
            name: query.to_string(),
        }),
        1 => Ok(found.remove(0)),
        _ => Err(Error::AmbiguousProcess {
            name: query.to_string(),
            pids: found.iter().map(|p| p.pid).collect(),
        }),
    }
}

/// A DLL or exe loaded in a process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleInfo {
    /// File name, for example `mono-2.0-bdwgc.dll`.
    pub name: String,
    /// Full path on disk.
    pub path: PathBuf,
    /// Where the module is loaded in the process. Pointer chains start from here.
    pub base: usize,
    /// Size of the loaded module in bytes.
    pub size: usize,
}

/// Lists the modules loaded in a 64-bit process. The first one is the exe itself.
pub fn modules(pid: u32) -> Result<Vec<ModuleInfo>> {
    // Windows answers ERROR_BAD_LENGTH while the process is still loading
    // modules. Trying again a few times is the documented way to handle it.
    let mut attempts = 0;
    let snapshot = loop {
        // SAFETY: plain Win32 call, the handle is owned by the guard below.
        // SNAPMODULE32 adds a 32-bit game's own modules; without it a 64-bit
        // caller only sees the WOW64 layer of such a process.
        match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) } {
            Ok(handle) => break HandleGuard(handle),
            Err(e) if e.code() == ERROR_BAD_LENGTH.to_hresult() && attempts < 5 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(source) => return Err(Error::ModuleList { pid, source }),
        }
    };

    let mut entry = MODULEENTRY32W {
        dwSize: size_of::<MODULEENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = Vec::new();
    // SAFETY: `entry` is a valid MODULEENTRY32W with dwSize set.
    let mut next = unsafe { Module32FirstW(snapshot.0, &mut entry) };
    while next.is_ok() {
        found.push(ModuleInfo {
            name: wide_to_string(&entry.szModule),
            path: PathBuf::from(wide_to_string(&entry.szExePath)),
            base: entry.modBaseAddr as usize,
            size: entry.modBaseSize as usize,
        });
        // SAFETY: as above.
        next = unsafe { Module32NextW(snapshot.0, &mut entry) };
    }
    Ok(found)
}

/// Does the executable name match what the user typed? `.exe` is optional.
fn name_matches(exe: &str, query: &str) -> bool {
    let exe = exe.to_lowercase();
    let query = query.to_lowercase();
    exe == query || exe.strip_suffix(".exe") == Some(query.as_str())
}

/// How much access to ask for. Zazam always asks for the least it needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    ReadWrite,
}

impl Access {
    fn rights(self) -> PROCESS_ACCESS_RIGHTS {
        let read = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ;
        match self {
            Access::Read => read,
            Access::ReadWrite => read | PROCESS_VM_WRITE | PROCESS_VM_OPERATION,
        }
    }
}

/// An open handle to another process. The handle is closed on drop.
pub struct Process {
    pid: u32,
    handle: HandleGuard,
    /// A 32-bit game, running under WOW64.
    wow64: bool,
}

impl Process {
    /// Opens a process with the smallest rights `access` needs.
    /// 32-bit games are opened too: memory search works the same in them,
    /// and pointers are read as 4 bytes. The engine readers that need a
    /// 64-bit game check [`Process::is_32_bit`] themselves.
    pub fn open(pid: u32, access: Access) -> Result<Self> {
        // SAFETY: plain Win32 call, the handle is owned by the guard below.
        let handle = unsafe { OpenProcess(access.rights(), false, pid) }
            .map_err(|source| open_error(pid, source))?;
        let mut process = Self {
            pid,
            handle: HandleGuard(handle),
            wow64: false,
        };
        process.wow64 = process.query_32_bit()?;
        Ok(process)
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn handle(&self) -> HANDLE {
        self.handle.0
    }

    /// A 32-bit game. Zazam itself is always 64-bit.
    pub fn is_32_bit(&self) -> bool {
        self.wow64
    }

    /// On 64-bit Windows a 32-bit process runs under WOW64.
    fn query_32_bit(&self) -> Result<bool> {
        let mut wow64 = BOOL(0);
        // SAFETY: valid handle with PROCESS_QUERY_LIMITED_INFORMATION.
        unsafe { IsWow64Process(self.handle(), &mut wow64) }.map_err(|source| Error::Open {
            pid: self.pid,
            source,
        })?;
        Ok(wow64.as_bool())
    }
}

/// Turns an OpenProcess failure into an error the user can act on.
fn open_error(pid: u32, source: windows::core::Error) -> Error {
    let code = source.code();
    if code == ERROR_ACCESS_DENIED.to_hresult() {
        Error::AccessDenied { pid }
    } else if code == ERROR_INVALID_PARAMETER.to_hresult() {
        // OpenProcess reports a process ID that does not exist this way.
        Error::ProcessGone { pid }
    } else {
        Error::Open { pid, source }
    }
}

/// Closes a Win32 handle when dropped.
struct HandleGuard(HANDLE);

// SAFETY: a process handle is a kernel object reference; Windows allows
// ReadProcessMemory and WriteProcessMemory on one handle from many threads
// at once, and the guard only closes it on drop (with no other users left).
unsafe impl Send for HandleGuard {}
unsafe impl Sync for HandleGuard {}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        // SAFETY: the guard owns the handle and closes it only once.
        // A failed close cannot be handled in any useful way here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Converts a NUL-terminated UTF-16 buffer to a String.
fn wide_to_string(wide: &[u16]) -> String {
    let len = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_matching() {
        assert!(name_matches("REPO.exe", "REPO.exe"));
        assert!(name_matches("REPO.exe", "repo.exe"));
        assert!(name_matches("REPO.exe", "repo"));
        assert!(!name_matches("REPO.exe", "rep"));
        assert!(!name_matches("REPO.exe", "REPO.exe.exe"));
    }

    #[test]
    fn wide_string_stops_at_nul() {
        let mut buf = [0u16; 8];
        for (i, c) in "ab.exe".encode_utf16().enumerate() {
            buf[i] = c;
        }
        assert_eq!(wide_to_string(&buf), "ab.exe");
    }

    #[test]
    fn lists_own_process() {
        let me = std::process::id();
        let all = list().unwrap();
        assert!(all.iter().any(|p| p.pid == me));
    }

    #[test]
    fn opens_own_process() {
        let me = Process::open(std::process::id(), Access::Read).unwrap();
        assert_eq!(me.pid(), std::process::id());
    }

    #[test]
    fn own_modules_start_with_the_exe() {
        let mods = modules(std::process::id()).unwrap();
        let exe = std::env::current_exe().unwrap();
        assert_eq!(
            mods[0].path.file_name().map(|n| n.to_ascii_lowercase()),
            exe.file_name().map(|n| n.to_ascii_lowercase())
        );
        assert!(
            mods.iter()
                .any(|m| m.name.eq_ignore_ascii_case("kernel32.dll"))
        );
    }

    #[test]
    fn missing_pid_is_reported_as_gone() {
        // Process IDs are multiples of 4, so this one never exists.
        let err = Process::open(0xFFFF_FFF1, Access::Read).err().unwrap();
        assert!(matches!(err, Error::ProcessGone { .. }), "{err:?}");
    }
}

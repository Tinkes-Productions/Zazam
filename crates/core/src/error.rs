//! Error type for process and memory access.
//!
//! The messages are shown to users as they are, so each one says what
//! happened and, where possible, what to try next.

use thiserror::Error;

use crate::anticheat::Finding;
use crate::value::ValueType;

#[derive(Debug, Error)]
pub enum Error {
    #[error("No running process called {name} was found. Start the game first and try again.")]
    ProcessNotFound { name: String },

    #[error(
        "More than one process is called {name} (process IDs {}). Use the process ID to pick one.",
        join_pids(.pids)
    )]
    AmbiguousProcess { name: String, pids: Vec<u32> },

    #[error("Process {pid} is not running anymore. Start the game again and retry.")]
    ProcessGone { pid: u32 },

    #[error(
        "Windows did not let Zazam open process {pid}. If the game runs as administrator, Zazam cannot reach it unless Zazam runs as administrator too."
    )]
    AccessDenied { pid: u32 },

    #[error(
        "Process {pid} is a 32-bit game. Reading it by names works only in 64-bit games; use Find by playing or the memory commands instead."
    )]
    Unsupported32Bit { pid: u32 },

    #[error("Windows could not open process {pid}.")]
    Open {
        pid: u32,
        #[source]
        source: windows::core::Error,
    },

    #[error("Windows could not list the running processes.")]
    ProcessList {
        #[source]
        source: windows::core::Error,
    },

    #[error("Windows could not list the modules of process {pid}.")]
    ModuleList {
        pid: u32,
        #[source]
        source: windows::core::Error,
    },

    #[error(
        "Zazam will not connect to {game}, because it found anti-cheat ({}). Changing a game while anti-cheat is active can get your account banned, so Zazam does not support these games.",
        join_kinds(.findings)
    )]
    AntiCheat {
        game: String,
        findings: Vec<Finding>,
    },

    #[error(
        "Zazam could not check process {pid} for anti-cheat, so it will not connect to it. Try again in a moment. If this keeps happening, please report it."
    )]
    AntiCheatCheckFailed {
        pid: u32,
        #[source]
        source: Box<Error>,
    },

    #[error("The anti-cheat blocklist is not valid. {reason}")]
    InvalidBlocklist { reason: String },

    #[error("Windows could not tell which services are running.")]
    Services {
        #[source]
        source: windows::core::Error,
    },

    #[error(
        "Could not read {len} bytes at {addr:#x}. The address may be wrong, or the game has freed that memory."
    )]
    Read {
        addr: usize,
        len: usize,
        #[source]
        source: windows::core::Error,
    },

    #[error(
        "Could not write {len} bytes at {addr:#x}. The address may be wrong, or that memory is read-only."
    )]
    Write {
        addr: usize,
        len: usize,
        #[source]
        source: windows::core::Error,
    },

    #[error("Only {done} of {len} bytes at {addr:#x} could be read or written.")]
    PartialCopy {
        addr: usize,
        len: usize,
        done: usize,
    },

    #[error("The pattern is not valid. {reason}")]
    InvalidPattern { reason: String },

    #[error("{name} is not a value type Zazam knows. Use u8, i32, i64, f32 or f64.")]
    UnknownValueType { name: String },

    #[error("{text} is not a valid {ty} value.")]
    InvalidValue { text: String, ty: ValueType },

    #[error("The pointer path is not valid. {reason}")]
    InvalidPointer { reason: String },

    #[error(
        "The game has not loaded {name}. Check the spelling, or wait until the game has started properly."
    )]
    ModuleNotFound { name: String },

    #[error(
        "Step {step} of the pointer path leads nowhere (the pointer is empty). The game may not have created that object yet, for example in a menu or while loading."
    )]
    NullPointer { step: usize },

    #[error(
        "Step {step} of the pointer path points outside the game's memory. The path is probably wrong for this version of the game."
    )]
    PointerOutOfRange { step: usize },

    #[error("The saved search could not be used. {reason} Start a new search with a first scan.")]
    SearchFile { reason: String },

    #[error(
        "The game uses more memory than Zazam can copy at once ({limit_mb} MB). Search for a value the game shows instead."
    )]
    SnapshotTooLarge { limit_mb: usize },

    #[error(
        "The pattern was not found in {module}. The game may have been updated, so the mod needs a new pattern."
    )]
    AobNotFound { module: String },

    #[error(
        "The pattern was found {count} times in {module}, so Zazam cannot tell which one is meant. A longer pattern fixes this."
    )]
    AobAmbiguous { module: String, count: usize },

    #[error(
        "The code the pattern found in {module} does not point to a variable in {module}. The pattern or the address position is probably wrong."
    )]
    AobBadTarget { module: String },

    #[error("{text} is not a hotkey Zazam knows. Write it like F1, Ctrl+F2 or Ctrl+Shift+Num1.")]
    InvalidHotkey { text: String },

    #[error("The mod file could not be read ({reason}).")]
    ModFileRead { reason: String },

    #[error("The mod file is larger than {limit_kb} KB, so Zazam does not open it.")]
    ModFileTooLarge { limit_kb: usize },

    #[error("The mod file has problems:\n  - {}", .problems.join("\n  - "))]
    InvalidModFile { problems: Vec<String> },

    #[error("Zazam's own mod schema is broken. This is a bug in Zazam; please report it.")]
    BrokenSchema,

    #[error(
        "Zazam could not find Unreal Engine's {what} in this game. It may use an engine version Zazam does not read yet. Memory search still works."
    )]
    UnrealNotFound { what: &'static str },

    #[error("{reason}")]
    UnrealPath { reason: String },

    #[error("{reason}")]
    Guided { reason: String },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// The Windows error code behind this error, if there is one.
    ///
    /// Show this instead of Windows' own message: that message comes in the
    /// system language, while the code is the same everywhere and searchable.
    pub fn windows_code(&self) -> Option<u32> {
        match self {
            Error::Open { source, .. }
            | Error::ProcessList { source }
            | Error::ModuleList { source, .. }
            | Error::Services { source }
            | Error::Read { source, .. }
            | Error::Write { source, .. } => Some(source.code().0 as u32),
            Error::AntiCheatCheckFailed { source, .. } => source.windows_code(),
            _ => None,
        }
    }
}

fn join_pids(pids: &[u32]) -> String {
    pids.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// "EasyAntiCheat, BattlEye", each kind once, in the order found.
fn join_kinds(findings: &[Finding]) -> String {
    let mut names: Vec<String> = Vec::new();
    for finding in findings {
        let name = finding.kind.to_string();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_message_lists_pids() {
        let err = Error::AmbiguousProcess {
            name: "game.exe".into(),
            pids: vec![10, 20],
        };
        assert!(err.to_string().contains("(process IDs 10, 20)"));
    }
}

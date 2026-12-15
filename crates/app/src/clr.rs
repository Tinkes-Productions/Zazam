//! .NET games (not Unity): `zazam-clr.exe` reads them from outside, the way
//! a debugger does, and tells the app which values have player-like names
//! and where a cheat's value is. The app writes the values itself.
//!
//! The garbage collector moves objects, so every place comes with the
//! object it is in and that object's type id (method table). Before each
//! write the app checks that the object still starts with that id; when it
//! does not, the place is looked up again instead of writing to memory the
//! object has left.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use zazam_core::process::Process;
use zazam_core::unreal::{Kind, Place};
use zazam_ipc::Found;

const HELPER: &str = "zazam-clr.exe";
/// Where `dotnet build payload/ClrReader -c Release` puts it, in the repo.
const BUILT: &str = "payload/ClrReader/bin/Release/net48";
/// Opening a game loads the runtime's debugging library; that is quick.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// Looking through every object of a big game takes a while.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The running helper for one game.
pub struct ClrReader {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

#[derive(Deserialize)]
struct Reply {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    found: Vec<Found>,
    #[serde(default)]
    places: Vec<PlaceReply>,
}

#[derive(Deserialize)]
struct PlaceReply {
    owner: u64,
    mt: u64,
    address: u64,
    #[serde(rename = "type")]
    kind: String,
}

impl ClrReader {
    /// Starts the helper and opens the game with it.
    pub fn start(pid: u32) -> Result<Self, String> {
        let exe = helper_path().ok_or(
            "zazam-clr.exe, which reads .NET games, was not found next to Zazam. Build payload/ClrReader and try again.",
        )?;
        let mut child = Command::new(&exe)
            .args(["--pid", &pid.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Zazam could not start {}: {e}", exe.display()))?;
        let stdin = child.stdin.take().ok_or("The .NET reader has no input.")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("The .NET reader has no output.")?;
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else {
                    break;
                };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut reader = ClrReader {
            child,
            stdin,
            lines,
        };
        reader.reply(START_TIMEOUT)?;
        Ok(reader)
    }

    /// The values Find values shows.
    pub fn find(&mut self) -> Result<Vec<Found>, String> {
        self.request(&serde_json::json!({ "cmd": "find" }))
            .map(|r| r.found)
    }

    /// Where `path` is in every live object of `class` now, or in its
    /// static field when `is_static`.
    pub fn places(
        &mut self,
        class: &str,
        path: &str,
        is_static: bool,
    ) -> Result<Vec<Place>, String> {
        let reply = self.request(&serde_json::json!({
            "cmd": "places",
            "class": class,
            "path": path,
            "scope": if is_static { "static" } else { "all" },
        }))?;
        Ok(reply
            .places
            .into_iter()
            .filter_map(|p| {
                Some(Place {
                    object: usize::try_from(p.owner).ok()?,
                    object_class: usize::try_from(p.mt).ok()?,
                    address: usize::try_from(p.address).ok()?,
                    kind: kind(&p.kind)?,
                })
            })
            .collect())
    }

    fn request(&mut self, request: &serde_json::Value) -> Result<Reply, String> {
        // Drop anything left from a request that timed out.
        while self.lines.try_recv().is_ok() {}
        writeln!(self.stdin, "{request}")
            .and_then(|()| self.stdin.flush())
            .map_err(|_| "The .NET reader stopped. Connect to the game again.".to_string())?;
        self.reply(REQUEST_TIMEOUT)
    }

    fn reply(&mut self, timeout: Duration) -> Result<Reply, String> {
        let line = self.lines.recv_timeout(timeout).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => {
                "The .NET reader took too long to answer.".to_string()
            }
            mpsc::RecvTimeoutError::Disconnected => {
                "The .NET reader stopped. Connect to the game again.".to_string()
            }
        })?;
        let reply: Reply = serde_json::from_str(&line)
            .map_err(|e| format!("The .NET reader sent something Zazam did not understand: {e}"))?;
        if reply.ok {
            Ok(reply)
        } else {
            Err(reply
                .error
                .unwrap_or_else(|| "The .NET reader could not do that.".into()))
        }
    }
}

impl Drop for ClrReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Is the object a place is in still there? Statics (no object) do not move.
pub fn still_there(process: &Process, place: &Place) -> bool {
    place.object == 0
        || process
            .read_bytes(place.object, 8)
            .ok()
            .and_then(|b| b.try_into().ok())
            .is_some_and(|b: [u8; 8]| u64::from_le_bytes(b) as usize == place.object_class)
}

fn kind(name: &str) -> Option<Kind> {
    Some(match name {
        // A .NET bool is one byte, 0 or 1.
        "bool" => Kind::Bool { mask: 1 },
        "u8" => Kind::U8,
        "i32" => Kind::I32,
        "i64" => Kind::I64,
        "f32" => Kind::F32,
        "f64" => Kind::F64,
        _ => return None,
    })
}

/// Next to the app (`clr\zazam-clr.exe` or beside it), or built in the repo
/// the app runs from.
fn helper_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    for beside in [dir.join("clr").join(HELPER), dir.join(HELPER)] {
        if beside.is_file() {
            return Some(beside);
        }
    }
    dir.ancestors().find_map(|root| {
        let mut built = root.to_path_buf();
        built.extend(BUILT.split('/'));
        built.push(HELPER);
        built.is_file().then_some(built)
    })
}

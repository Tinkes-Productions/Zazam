//! Runs the anti-cheat check against real dummy-game processes: one in a
//! normal folder, and one in a folder that looks like an Easy Anti-Cheat game.

// Test helpers outside #[test] functions are not covered by clippy.toml's
// test exception. Panicking with a clear message is right in test code.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zazam_core::Error;
use zazam_core::anticheat::{self, AntiCheatKind, Blocklist, Evidence};

/// Kills the process and deletes the temporary folder when dropped.
struct Running {
    child: Child,
    cleanup: Option<PathBuf>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(dir) = &self.cleanup {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn start(exe: &Path, cleanup: Option<PathBuf>) -> Running {
    let child = Command::new(exe)
        .args(["--ticks", "30"])
        .stdout(Stdio::null())
        .spawn()
        .expect("dummy-game should start");
    // Give Windows a moment to load the process's modules.
    std::thread::sleep(Duration::from_millis(300));
    Running { child, cleanup }
}

#[test]
fn clean_game_has_no_findings() {
    let game = start(Path::new(env!("CARGO_BIN_EXE_dummy-game")), None);
    let mut facts = anticheat::collect_facts(game.child.id()).unwrap();
    assert!(facts.exe_name.eq_ignore_ascii_case("dummy-game.exe"));
    // Services depend on what is installed on this PC (for example Vanguard),
    // so only the game's own modules and files are judged here.
    facts.running_services.clear();
    let findings = anticheat::evaluate(&facts, &Blocklist::builtin().unwrap());
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn game_with_anti_cheat_folder_is_refused() {
    // A copy of dummy-game next to a folder named like Easy Anti-Cheat's.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("zazam-ac-test-{}-{nanos}", std::process::id()));
    let game_dir = root.join("FakeGame");
    std::fs::create_dir_all(game_dir.join("EasyAntiCheat")).unwrap();
    let exe = game_dir.join("dummy-game.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_dummy-game"), &exe).unwrap();

    let game = start(&exe, Some(root));
    let err = anticheat::check_process(game.child.id(), &Blocklist::builtin().unwrap())
        .expect_err("a game with an EasyAntiCheat folder must be refused");

    let Error::AntiCheat { findings, .. } = &err else {
        panic!("expected an anti-cheat refusal, got {err:?}");
    };
    assert!(
        findings
            .iter()
            .any(|f| f.kind == AntiCheatKind::EasyAntiCheat
                && matches!(&f.evidence, Evidence::File(p) if p.ends_with("EasyAntiCheat")))
    );
}

#[test]
fn check_that_cannot_run_refuses() {
    // A process that has already exited cannot be checked, and must not pass.
    let mut child = Command::new(env!("CARGO_BIN_EXE_dummy-game"))
        .args(["--ticks", "1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    child.wait().unwrap();

    let err = anticheat::check_process(pid, &Blocklist::builtin().unwrap()).unwrap_err();
    assert!(matches!(err, Error::AntiCheatCheckFailed { .. }), "{err:?}");
}

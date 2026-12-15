//! Starts dummy-game and reads, writes and scans its memory with zazam-core,
//! the same way the CLI does.

// Test helpers outside #[test] functions are not covered by clippy.toml's
// test exception. Panicking with a clear message is right in test code.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use zazam_core::aob::{self, Pattern, ScanOptions};
use zazam_core::freeze::{FreezeList, Restore};
use zazam_core::pointer::Location;
use zazam_core::process::{self, Access, Process};
use zazam_core::search::{self, Filter, Search, ValueQuery};
use zazam_core::signature;
use zazam_core::value::ValueType;

/// A running dummy-game. Killed when dropped, so a failing test never leaves it behind.
struct Game {
    child: Child,
    lines: Receiver<String>,
    player_pointer: usize,
    magic: usize,
    hp: usize,
    hp_f: usize,
}

impl Game {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dummy-game"))
            // Safety net: exits on its own even if the test process dies.
            .args(["--ticks", "60"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dummy-game should start");

        // Read stdout on a thread so the test can wait with a timeout.
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        let mut game = Game {
            child,
            lines,
            player_pointer: 0,
            magic: 0,
            hp: 0,
            hp_f: 0,
        };
        // Same order as the game prints them.
        game.player_pointer = game.address_line("player pointer at ");
        game.magic = game.address_line("magic at ");
        game.hp = game.address_line("hp_i32 at ");
        game.hp_f = game.address_line("hp_f32 at ");
        game
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn next_line(&self) -> String {
        self.lines
            .recv_timeout(Duration::from_secs(5))
            .expect("dummy-game should print within 5 seconds")
    }

    /// Skips lines until one starts with `prefix`, then parses the hex address after it.
    fn address_line(&self, prefix: &str) -> usize {
        loop {
            let line = self.next_line();
            if let Some(hex) = line.strip_prefix(prefix) {
                let hex = hex.trim().trim_start_matches("0x");
                return usize::from_str_radix(hex, 16).expect("address is hex");
            }
        }
    }

    /// HP values printed since the last call, without waiting.
    fn printed_hp(&self) -> Vec<i32> {
        self.lines.try_iter().filter_map(|l| parse_hp(&l)).collect()
    }

    /// The pointer path to the i32 HP: the exe's static player pointer, then +8.
    fn hp_path(&self) -> Location {
        let modules = process::modules(self.pid()).unwrap();
        let exe = &modules[0];
        let offset = self.player_pointer - exe.base;
        Location::parse(&format!("{}+{offset:X}", exe.name), &["8".to_string()]).unwrap()
    }

    /// Waits until the game prints an i32 HP that satisfies `ok`, and returns it.
    fn wait_for_hp(&self, ok: impl Fn(i32) -> bool) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let line = self.next_line();
            if let Some(hp) = parse_hp(&line) {
                if ok(hp) {
                    return hp;
                }
            }
        }
        panic!("dummy-game did not print the expected HP in time");
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Parses `hp_i32=97 hp_f32=97.0` into 97.
fn parse_hp(line: &str) -> Option<i32> {
    line.strip_prefix("hp_i32=")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[test]
fn reads_and_writes_hp() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::ReadWrite).unwrap();

    // The game starts at 100 and loses 1 HP per second.
    let bytes = process.read_bytes(game.hp, 4).unwrap();
    let hp = i32::from_le_bytes(bytes.try_into().unwrap());
    assert!((90..=100).contains(&hp), "unexpected starting HP {hp}");

    let bytes = process.read_bytes(game.hp_f, 4).unwrap();
    let hp_f = f32::from_le_bytes(bytes.try_into().unwrap());
    assert!(
        (90.0..=100.0).contains(&hp_f),
        "unexpected starting HP {hp_f}"
    );

    process
        .write_bytes(game.hp, &5000i32.to_le_bytes())
        .unwrap();
    process
        .write_bytes(game.hp_f, &5000f32.to_le_bytes())
        .unwrap();

    // The game must pick up the new value and keep counting down from it.
    game.wait_for_hp(|hp| (4990..=5000).contains(&hp));
}

#[test]
fn aob_scan_finds_the_marker() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::Read).unwrap();
    let writable = ScanOptions {
        writable_only: true,
        ..ScanOptions::default()
    };

    for text in ["5A 5A 4D 44 55 4D 4D 59", "5A 5A 4D ?? 55 4D ?? 59"] {
        let pattern = Pattern::parse(text).unwrap();
        let report = aob::scan(&process, &pattern, writable).unwrap();
        let found: Vec<usize> = report.matches.iter().map(|m| m.address).collect();
        assert!(
            found.contains(&game.magic),
            "{text} should find the marker at {:#x}, found {found:x?}",
            game.magic
        );
    }

    // HP is 8 bytes after the marker, as the struct layout promises.
    assert_eq!(game.hp, game.magic + 8);
    assert_eq!(game.hp_f, game.magic + 12);
}

#[test]
fn value_scan_finds_hp() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::ReadWrite).unwrap();

    // Set an unusual value first so the scan does not drown in matches.
    // 123456789 is 15 CD 5B 07 in memory.
    process
        .write_bytes(game.hp, &123_456_789i32.to_le_bytes())
        .unwrap();
    // The game may tick (and subtract 1) before the scan runs, so the lowest
    // byte is a wildcard. That still matches for the next 21 ticks.
    let pattern = Pattern::parse("?? CD 5B 07").unwrap();
    let options = ScanOptions {
        writable_only: true,
        ..ScanOptions::default()
    };
    let report = aob::scan(&process, &pattern, options).unwrap();
    assert!(report.matches.iter().any(|m| m.address == game.hp));
}

#[test]
fn read_only_handle_cannot_write() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::Read).unwrap();
    assert!(process.write_bytes(game.hp, &1i32.to_le_bytes()).is_err());
}

#[test]
fn pointer_chain_reaches_hp() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::Read).unwrap();
    let modules = process::modules(game.pid()).unwrap();
    let path = game.hp_path();
    assert_eq!(path.resolve(&modules, &process).unwrap(), game.hp);
}

#[test]
fn freeze_holds_hp_and_unfreeze_restores_it() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::ReadWrite).unwrap();
    let modules = process::modules(game.pid()).unwrap();
    let original = i32::from_le_bytes(process.read_bytes(game.hp, 4).unwrap().try_into().unwrap());

    let mut list = FreezeList::new();
    list.freeze(
        "hp",
        game.hp_path(),
        777i32.to_le_bytes().to_vec(),
        &modules,
        &process,
    )
    .unwrap();

    // The game takes 1 HP per second. While frozen, it can only ever print
    // 777 or the one tick it managed to lower before the next freeze write.
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < Duration::from_millis(3500) {
        assert!(list.tick(&modules, &process).is_empty());
        seen.extend(game.printed_hp());
        thread::sleep(Duration::from_millis(20));
    }
    let frozen: Vec<i32> = seen.into_iter().filter(|hp| *hp >= 700).collect();
    assert!(frozen.len() >= 2, "too few prints while frozen: {frozen:?}");
    assert!(
        frozen.iter().all(|hp| (776..=777).contains(hp)),
        "HP moved while frozen: {frozen:?}"
    );

    assert_eq!(
        list.unfreeze("hp", &modules, &process).unwrap(),
        Some(Restore::Restored)
    );
    let restored = i32::from_le_bytes(process.read_bytes(game.hp, 4).unwrap().try_into().unwrap());
    assert!(
        restored == original || restored == original - 1,
        "expected {original} back, got {restored}"
    );
    // And the game counts down from there again.
    game.wait_for_hp(|hp| hp < original && hp < 700);
}

#[test]
fn search_narrows_down_to_hp() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::ReadWrite).unwrap();

    // An unusual value, so the first scan has few false hits.
    process
        .write_bytes(game.hp, &31337i32.to_le_bytes())
        .unwrap();
    let query = ValueQuery::parse(ValueType::I32, "31337").unwrap();
    let first = search::first_scan(&process, &query).unwrap();
    assert!(
        first.iter().any(|(a, _)| a == game.hp),
        "first scan missed HP among {} results",
        first.len()
    );

    // The game takes 1 HP, as a player taking damage would.
    game.wait_for_hp(|hp| hp < 31337 && hp > 31300);
    let decreased = search::next_scan(&process, &first, &Filter::Decreased);
    assert!(decreased.iter().any(|(a, _)| a == game.hp));
    assert!(decreased.len() <= first.len());

    // Read what the HP is now and narrow by that value.
    let now = i32::from_le_bytes(process.read_bytes(game.hp, 4).unwrap().try_into().unwrap());
    let query = ValueQuery::parse(ValueType::I32, &now.to_string()).unwrap();
    let exact = search::next_scan(&process, &decreased, &Filter::Equals(query));
    assert!(exact.iter().any(|(a, _)| a == game.hp));
}

#[test]
fn float_search_finds_rounded_hp() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::ReadWrite).unwrap();
    process
        .write_bytes(game.hp_f, &12345.25f32.to_le_bytes())
        .unwrap();
    // The game would show 12345, and that is what the player types.
    let query = ValueQuery::parse(ValueType::F32, "12345").unwrap();
    let results = search::first_scan(&process, &query).unwrap();
    assert!(results.iter().any(|(a, _)| a == game.hp_f));
}

#[test]
fn unknown_value_search_finds_hp() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::Read).unwrap();

    // Like a health bar: the number is never shown, only that it goes down.
    let mut search = Search::Snapshot(search::snapshot(&process, ValueType::F32).unwrap());
    let before = game.wait_for_hp(|_| true);
    game.wait_for_hp(|hp| hp != before);
    search = search::next_search(&process, search, &Filter::Decreased);
    // Between ticks the HP stays put, which rules out most of the noise.
    search = search::next_search(&process, search, &Filter::Unchanged);

    let Search::Results(results) = search else {
        panic!("a small process should be down to a list by now");
    };
    assert!(
        results.iter().any(|(a, _)| a == game.hp_f),
        "HP missing from {} results",
        results.len()
    );
}

#[test]
fn signature_leads_back_to_hp() {
    let game = Game::start();
    let process = Process::open(game.pid(), Access::Read).unwrap();
    let modules = process::modules(game.pid()).unwrap();
    let exe = &modules[0];

    // The game's damage code reads PLAYER, so a pattern can be made for it.
    let found = signature::signatures_for(exe, game.player_pointer, &process, 3).unwrap();
    assert!(!found.is_empty(), "no pattern for the player pointer");

    for sig in &found {
        let location = Location::parse_aob(
            &exe.name,
            &sig.pattern.to_string(),
            Some(sig.address_at),
            None,
            &["8".to_string()],
        )
        .unwrap();
        assert_eq!(
            location.resolve(&modules, &process).unwrap(),
            game.hp,
            "pattern {} led elsewhere",
            sig.pattern
        );
        // Pinned, it is the same as the offset path.
        assert_eq!(location.pinned(&modules, &process).unwrap(), game.hp_path());
    }
}

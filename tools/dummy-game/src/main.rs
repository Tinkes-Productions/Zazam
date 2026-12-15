//! Test process for Zazam's memory tools.
//!
//! Keeps a player struct on the heap with an HP value as both `i32` and `f32`,
//! loses 1 HP per tick and prints the values once per tick. Another process
//! (the `zazam` CLI) can find the values and change them.
//!
//! A static pointer in the exe points to the player, so pointer chains
//! (`dummy-game.exe+offset -> 8`) can be tested too.
//!
//! Usage: `dummy-game [--ticks N]`. Without `--ticks` it runs until closed.

use std::process::ExitCode;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::thread;
use std::time::Duration;

/// Bytes in front of the HP values, so the AOB scanner has a known pattern to find.
const MAGIC: [u8; 8] = *b"ZZMDUMMY";
const MAX_HP: i32 = 100;
const TICK: Duration = Duration::from_secs(1);

/// A pointer to the player in the exe's own data, like the static "game
/// manager" pointers real games have. Pointer chains start here:
/// `dummy-game.exe+<offset of PLAYER>` -> 8 is the HP.
static PLAYER: AtomicPtr<Player> = AtomicPtr::new(std::ptr::null_mut());

/// Memory layout the tests rely on: 8 magic bytes, then `hp` (i32), then `hp_f` (f32).
#[repr(C)]
struct Player {
    magic: [u8; 8],
    hp: i32,
    hp_f: f32,
}

fn main() -> ExitCode {
    let ticks = match parse_ticks(std::env::args().skip(1)) {
        Ok(ticks) => ticks,
        Err(msg) => {
            eprintln!("dummy-game: {msg}");
            eprintln!("usage: dummy-game [--ticks N]");
            return ExitCode::from(2);
        }
    };

    // Leaked on purpose: the player lives as long as the process, so the
    // addresses stay valid for the whole run.
    let player: &'static mut Player = Box::leak(Box::new(Player {
        magic: [0; 8],
        hp: 0,
        hp_f: 0.0,
    }));
    let player_ptr: *mut Player = &raw mut *player;
    let magic_ptr: *mut [u8; 8] = &raw mut player.magic;
    let hp_ptr: *mut i32 = &raw mut player.hp;
    let hp_f_ptr: *mut f32 = &raw mut player.hp_f;

    // From here on the values are only touched through volatile reads and
    // writes. That way the compiler never caches them, and changes made by
    // another process are always seen.
    // SAFETY: the pointers come from a leaked, live, aligned allocation, and
    // the `player` reference is not used again.
    unsafe {
        magic_ptr.write_volatile(MAGIC);
        hp_ptr.write_volatile(MAX_HP);
        hp_f_ptr.write_volatile(MAX_HP as f32);
    }

    PLAYER.store(player_ptr, Ordering::Release);

    println!("dummy-game pid={}", std::process::id());
    println!("player pointer at {:#x}", PLAYER.as_ptr() as usize);
    println!("magic at {:#x}", magic_ptr as usize);
    println!("hp_i32 at {:#x}", hp_ptr as usize);
    println!("hp_f32 at {:#x}", hp_f_ptr as usize);

    let mut tick: u64 = 0;
    loop {
        // SAFETY: see above.
        let (hp, hp_f) = unsafe { (hp_ptr.read_volatile(), hp_f_ptr.read_volatile()) };
        println!("hp_i32={hp} hp_f32={hp_f:.1}");

        tick += 1;
        if ticks.is_some_and(|limit| tick >= limit) {
            return ExitCode::SUCCESS;
        }
        thread::sleep(TICK);

        damage_player();
    }
}

/// Takes one tick of damage. The player is reached through `PLAYER`, the way
/// a game reaches its objects through a manager, so the exe has code that
/// reads `PLAYER` (the signature tests look for it).
///
/// HP is read again here, after the sleep: another process may have changed
/// it meanwhile, and that change must not be overwritten.
#[inline(never)]
fn damage_player() {
    let player = PLAYER.load(Ordering::Acquire);
    if player.is_null() {
        return;
    }
    // SAFETY: PLAYER only ever holds the leaked player, which lives as long
    // as the process. The fields are reached with raw pointers and volatile
    // access only, as everywhere else.
    unsafe {
        let hp_ptr = &raw mut (*player).hp;
        let hp_f_ptr = &raw mut (*player).hp_f;
        // Lose 1 HP per tick and start over from full when it runs out, so a
        // frozen value is easy to tell apart from a normal one.
        let (next, next_f) = next_hp(hp_ptr.read_volatile(), hp_f_ptr.read_volatile());
        hp_ptr.write_volatile(next);
        hp_f_ptr.write_volatile(next_f);
    }
}

/// Next HP values after one tick: one less, back to full at zero.
fn next_hp(hp: i32, hp_f: f32) -> (i32, f32) {
    let next = if hp <= 1 { MAX_HP } else { hp - 1 };
    let next_f = if hp_f <= 1.0 {
        MAX_HP as f32
    } else {
        hp_f - 1.0
    };
    (next, next_f)
}

/// Reads the optional `--ticks N` argument (how many ticks to run before exiting).
fn parse_ticks(mut args: impl Iterator<Item = String>) -> Result<Option<u64>, String> {
    let mut ticks = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ticks" => {
                let value = args.next().ok_or("--ticks needs a number")?;
                let n: u64 = value
                    .parse()
                    .map_err(|_| format!("--ticks needs a positive number, got '{value}'"))?;
                if n == 0 {
                    return Err("--ticks needs a positive number, got '0'".into());
                }
                ticks = Some(n);
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    Ok(ticks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn layout_matches_what_tests_expect() {
        assert_eq!(std::mem::offset_of!(Player, magic), 0);
        assert_eq!(std::mem::offset_of!(Player, hp), 8);
        assert_eq!(std::mem::offset_of!(Player, hp_f), 12);
    }

    #[test]
    fn hp_counts_down_and_resets() {
        assert_eq!(next_hp(100, 100.0), (99, 99.0));
        assert_eq!(next_hp(1, 1.0), (MAX_HP, MAX_HP as f32));
        // A value written from outside (for example 0 or negative) also resets.
        assert_eq!(next_hp(-5, -5.0), (MAX_HP, MAX_HP as f32));
    }

    #[test]
    fn ticks_argument() {
        assert_eq!(parse_ticks(args(&[])), Ok(None));
        assert_eq!(parse_ticks(args(&["--ticks", "3"])), Ok(Some(3)));
        assert!(parse_ticks(args(&["--ticks"])).is_err());
        assert!(parse_ticks(args(&["--ticks", "0"])).is_err());
        assert!(parse_ticks(args(&["--ticks", "x"])).is_err());
        assert!(parse_ticks(args(&["--nope"])).is_err());
    }
}

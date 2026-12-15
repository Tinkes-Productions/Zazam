//! Zazam's own log, `%LOCALAPPDATA%\Zazam\logs\zazam.log`: errors the window
//! showed, panics and what the app was doing, so a crash can be looked at
//! afterwards and the file sent with a bug report. It holds no game data
//! beyond names of games and cheats.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Past this size the log moves to `zazam.old.log` and starts again.
const MAX_BYTES: u64 = 1024 * 1024;

static WRITING: Mutex<()> = Mutex::new(());

/// The logs folder.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Zazam").join("logs"))
}

/// Writes the start line and logs panics from now on.
pub fn start() {
    line(&format!(
        "Zazam {} started on {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH
    ));
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        line(&format!("PANIC: {info}"));
        default(info);
    }));
}

/// Adds one line with the time (UTC). Never fails: a log that cannot be
/// written must not stop the app.
pub fn line(text: &str) {
    let Some(dir) = dir() else { return };
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let file = dir.join("zazam.log");
    if fs::metadata(&file).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = fs::rename(&file, dir.join("zazam.old.log"));
    }
    if let Ok(mut out) = OpenOptions::new().create(true).append(true).open(&file) {
        let text = text.replace(['\r', '\n'], " ");
        let _ = writeln!(out, "{} {text}", timestamp());
    }
}

/// `2026-12-09 10:52:13`, UTC.
fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Days since 1970-01-01 to a date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_from_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_431), (2025, 12, 9));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }
}

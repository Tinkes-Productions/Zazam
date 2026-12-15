//! Session tokens and how the app hands them to the payload.
//!
//! Before connecting, the app writes a fresh token to
//! `%LOCALAPPDATA%\Zazam\sessions\<pid>.token`. Only the current Windows user
//! can read that folder. The payload reads the file on `hello`, deletes it and
//! compares, so each token works for one connection.
//!
//! Must stay in sync with `TokenFile.cs` in `payload/PayloadCore`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

use crate::{IpcError, TOKEN_LEN};

/// A new random token: 128 bits from the Windows system RNG, as 32
/// lowercase hex characters.
pub fn generate_token() -> Result<String, IpcError> {
    let mut bytes = [0u8; TOKEN_LEN / 2];
    // SAFETY: the buffer is a valid, writable slice for the whole call.
    let status = unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status.is_err() {
        return Err(IpcError::Random);
    }
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// `%LOCALAPPDATA%\Zazam\sessions`.
pub fn default_token_dir() -> Result<PathBuf, IpcError> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or(IpcError::NoLocalAppData)?;
    Ok(PathBuf::from(base).join("Zazam").join("sessions"))
}

/// Where the token for game process `pid` goes.
pub fn token_file_path(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.token"))
}

/// Writes the token for `pid`, replacing an old one, and returns the path.
pub fn write_token_file(dir: &Path, pid: u32, token: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = token_file_path(dir, pid);
    fs::write(&path, token)?;
    Ok(path)
}

/// Removes a token file the payload did not take. Missing is fine.
pub fn remove_token_file(path: &Path) {
    // Best effort: a leftover file only holds a token nobody will accept again.
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate_token;

    #[test]
    fn tokens_are_valid_and_differ() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert!(validate_token(&a).is_ok(), "{a}");
        assert_ne!(a, b);
    }

    #[test]
    fn path_matches_the_payload() {
        // Same layout as TokenFileTests.PathMatchesTheRustSide.
        assert_eq!(
            token_file_path(Path::new("x"), 1234),
            Path::new("x").join("1234.token")
        );
    }

    #[test]
    fn write_and_remove() {
        let dir = std::env::temp_dir().join(format!("zazam-token-test-{}", std::process::id()));
        let path = write_token_file(&dir, 7, "abc").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "abc");
        write_token_file(&dir, 7, "def").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "def");
        remove_token_file(&path);
        assert!(!path.exists());
        remove_token_file(&path);
        fs::remove_dir_all(&dir).unwrap();
    }
}

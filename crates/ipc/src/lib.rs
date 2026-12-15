//! Named pipe protocol between the Zazam app and the payload running inside
//! the game.
//!
//! Each message is one line of JSON. The app sends [`Request`]s, the payload
//! answers each with a [`Reply`] carrying the same `seq`. Lines longer than
//! [`MAX_MESSAGE_BYTES`] are refused in both directions, and both sides check
//! every message before acting on it.
//!
//! The C# side lives in `payload/PayloadCore` (`Protocol.cs`). The shared
//! examples in `tests/vectors` keep the two in step.

mod client;
mod error;
mod framing;
mod protocol;
mod token;

pub use client::{Connection, DEFAULT_TIMEOUT};
pub use error::IpcError;
pub use framing::read_line_limited;
pub use protocol::{
    Command, ErrorCode, Found, FoundType, LocalCheck, MAX_FOUND, MAX_MESSAGE_BYTES, MAX_NAME_LEN,
    PROTOCOL_VERSION, RemoteError, Reply, ReplyBody, Request, Scope, Status, TOKEN_LEN, Target,
    Value, decode_reply, decode_request, encode_request, validate_token,
};
pub use token::{default_token_dir, generate_token, token_file_path};

/// Prefix of the payload's pipe name.
///
/// Must stay in sync with `PipeName.Prefix` in `payload/PayloadCore`.
pub const PIPE_PREFIX: &str = "zazam-";

/// Pipe name for a game process, without the `\\.\pipe\` part.
///
/// This is the form .NET's `NamedPipeServerStream` expects.
pub fn pipe_name(pid: u32) -> String {
    format!("{PIPE_PREFIX}{pid}")
}

/// Full Win32 path of the pipe for a game process, for `CreateFileW`.
pub fn pipe_path(pid: u32) -> String {
    format!(r"\\.\pipe\{}", pipe_name(pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_name_matches_payload_format() {
        // Same expected value as PipeNameTests in PayloadCore.Tests.
        assert_eq!(pipe_name(1234), "zazam-1234");
    }

    #[test]
    fn pipe_path_has_win32_prefix() {
        assert_eq!(pipe_path(1234), r"\\.\pipe\zazam-1234");
    }
}

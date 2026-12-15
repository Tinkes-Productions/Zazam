//! The app's end of the pipe.

use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
    ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::{HSTRING, PCWSTR};

use crate::token::{default_token_dir, generate_token, remove_token_file, write_token_file};
use crate::{
    Command, IpcError, MAX_MESSAGE_BYTES, PROTOCOL_VERSION, Reply, ReplyBody, Request, Status,
    decode_reply, encode_request, pipe_path, read_line_limited,
};

/// How long to wait for the game by default, per request.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// An open, checked connection to the payload in one game process.
pub struct Connection {
    reader: BufReader<Pipe>,
    next_seq: u64,
}

impl Connection {
    /// Connects to the payload in game process `pid` and says hello with a
    /// fresh token. Run the anti-cheat check before calling this.
    pub fn attach(pid: u32, timeout: Duration) -> Result<(Connection, Status), IpcError> {
        Self::attach_with(&pipe_path(pid), pid, &default_token_dir()?, timeout)
    }

    /// [`Connection::attach`] with the pipe path and token folder given, for tests.
    pub fn attach_with(
        path: &str,
        pid: u32,
        token_dir: &Path,
        timeout: Duration,
    ) -> Result<(Connection, Status), IpcError> {
        let token = generate_token()?;
        let token_file = write_token_file(token_dir, pid, &token).map_err(IpcError::TokenFile)?;
        let result = Self::connect(path, pid, timeout).and_then(|mut connection| {
            let status = connection.hello(&token)?;
            Ok((connection, status))
        });
        // After a hello the payload has already taken the file; otherwise it
        // must not stay behind.
        remove_token_file(&token_file);
        result
    }

    /// Opens the pipe at `path` and checks that the process serving it is
    /// `expected_pid`, so a program squatting on the name is never trusted.
    pub fn connect(path: &str, expected_pid: u32, timeout: Duration) -> Result<Self, IpcError> {
        let deadline = Instant::now() + timeout;
        let wide = HSTRING::from(path);
        let handle = loop {
            // SAFETY: `wide` outlives the call; the other arguments are plain values.
            let opened = unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    // Identification only: the payload may learn who we are,
                    // but cannot act as us.
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    None,
                )
            };
            match opened {
                Ok(handle) => break handle,
                Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {
                    return Err(IpcError::NotRunning);
                }
                Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => {
                    return Err(IpcError::AccessDenied);
                }
                Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(IpcError::Busy);
                    }
                    // SAFETY: `wide` outlives the call.
                    let _ = unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), millis(left)) };
                }
                Err(e) => return Err(IpcError::windows(&e)),
            }
        };

        let pipe = Pipe::new(handle, timeout)?;
        let mut server_pid = 0u32;
        // SAFETY: the handle is a valid pipe handle owned by `pipe`.
        unsafe { GetNamedPipeServerProcessId(pipe.handle, &mut server_pid) }
            .map_err(|e| IpcError::windows(&e))?;
        if server_pid != expected_pid {
            return Err(IpcError::WrongServer {
                expected: expected_pid,
                actual: server_pid,
            });
        }
        Ok(Connection {
            reader: BufReader::new(pipe),
            next_seq: 1,
        })
    }

    /// Changes how long each request may take.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.reader.get_mut().timeout = timeout;
    }

    /// The first message of every connection.
    pub fn hello(&mut self, token: &str) -> Result<Status, IpcError> {
        let reply = self.request(Command::Hello {
            token: token.to_string(),
            protocol: PROTOCOL_VERSION,
        })?;
        match reply.into_result() {
            Ok(ReplyBody::Status(status)) => Ok(status),
            Ok(_) => Err(IpcError::Invalid {
                reason: "The answer to hello had no status.".into(),
            }),
            Err(error) => Err(IpcError::Refused {
                code: error.code,
                message: error.message,
            }),
        }
    }

    /// Sends one request and waits for its reply.
    pub fn request(&mut self, command: Command) -> Result<Reply, IpcError> {
        let seq = self.next_seq;
        self.next_seq += 1;
        let line = encode_request(&Request { seq, command })?;
        self.reader
            .get_mut()
            .write_all(line.as_bytes())
            .map_err(IpcError::from_io)?;

        let line = match read_line_limited(&mut self.reader, MAX_MESSAGE_BYTES) {
            Ok(Some(line)) => line,
            Ok(None) => return Err(IpcError::Io(io::ErrorKind::UnexpectedEof.into())),
            Err(IpcError::Io(e)) => return Err(IpcError::from_io(e)),
            Err(e) => return Err(e),
        };
        let reply = decode_reply(&line)?;
        if reply.seq != seq {
            return Err(IpcError::Invalid {
                reason: format!("Expected the reply to request {seq}, got {}.", reply.seq),
            });
        }
        Ok(reply)
    }

    /// Ends the session politely. Errors are ignored: the connection is
    /// closed either way.
    pub fn close(mut self) {
        let _ = self.request(Command::Unload);
    }
}

/// An overlapped pipe handle whose reads and writes give up after `timeout`.
struct Pipe {
    handle: HANDLE,
    event: HANDLE,
    timeout: Duration,
}

impl Pipe {
    fn new(handle: HANDLE, timeout: Duration) -> Result<Self, IpcError> {
        // SAFETY: plain call; the event is closed in Drop.
        match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
            Ok(event) => Ok(Pipe {
                handle,
                event,
                timeout,
            }),
            Err(e) => {
                // SAFETY: the handle came from CreateFileW and is not used again.
                let _ = unsafe { CloseHandle(handle) };
                Err(IpcError::windows(&e))
            }
        }
    }

    /// Waits for an overlapped operation that `start` began on `overlapped`.
    /// Never returns while the operation could still touch its buffer.
    fn finish(
        &self,
        started: windows::core::Result<()>,
        overlapped: &OVERLAPPED,
    ) -> io::Result<usize> {
        if let Err(e) = started {
            if e.code() != ERROR_IO_PENDING.to_hresult() {
                return Err(win_to_io(&e));
            }
        }
        // SAFETY: the event belongs to this pipe and is valid.
        let waited = unsafe { WaitForSingleObject(self.event, millis(self.timeout)) };
        let mut transferred = 0u32;
        if waited != WAIT_OBJECT_0 {
            // Timed out (or the wait failed): cancel, then wait for the
            // cancellation so the buffer is no longer in use.
            // SAFETY: `overlapped` and its buffer stay alive until this returns.
            unsafe {
                let _ = CancelIoEx(self.handle, Some(overlapped));
                let _ = GetOverlappedResult(self.handle, overlapped, &mut transferred, true);
            }
            return Err(io::ErrorKind::TimedOut.into());
        }
        // SAFETY: the operation has completed.
        unsafe { GetOverlappedResult(self.handle, overlapped, &mut transferred, false) }
            .map_err(|e| win_to_io(&e))?;
        Ok(transferred as usize)
    }

    fn new_overlapped(&self) -> io::Result<OVERLAPPED> {
        // SAFETY: the event is valid.
        unsafe { ResetEvent(self.event) }.map_err(|e| win_to_io(&e))?;
        Ok(OVERLAPPED {
            hEvent: self.event,
            ..Default::default()
        })
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut overlapped = self.new_overlapped()?;
        // SAFETY: `buf` and `overlapped` outlive the operation, because
        // `finish` waits until it is done or cancelled.
        let started = unsafe { ReadFile(self.handle, Some(buf), None, Some(&mut overlapped)) };
        match self.finish(started, &overlapped) {
            // The payload closed its end: a normal end of stream.
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE.0 as i32) => Ok(0),
            other => other,
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut overlapped = self.new_overlapped()?;
        // SAFETY: as in `read`.
        let started = unsafe { WriteFile(self.handle, Some(buf), None, Some(&mut overlapped)) };
        self.finish(started, &overlapped)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // SAFETY: both handles are owned by this struct and closed only here.
        unsafe {
            let _ = CloseHandle(self.handle);
            let _ = CloseHandle(self.event);
        }
    }
}

fn millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX - 1)
}

/// A Win32 error as an `io::Error` with the plain Windows error number.
fn win_to_io(e: &windows::core::Error) -> io::Error {
    let hresult = e.code().0 as u32;
    if hresult & 0xFFFF_0000 == 0x8007_0000 {
        io::Error::from_raw_os_error((hresult & 0xFFFF) as i32)
    } else {
        io::Error::other(format!("HRESULT 0x{hresult:08X}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Scope, Target, Value, token::token_file_path};
    use std::fs::File;
    use std::io::BufRead;
    use std::os::windows::io::FromRawHandle;
    use std::thread;
    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    fn unique_path() -> String {
        format!(r"\\.\pipe\zazam-test-{}", generate_token().unwrap())
    }

    /// A fake payload in this process: answers each request line with the
    /// next canned reply (an empty one means: stay silent for 2 s), then
    /// hangs up. Returns the lines it received.
    fn fake_payload(path: &str, replies: Vec<String>) -> thread::JoinHandle<Vec<String>> {
        let wide = HSTRING::from(path);
        // SAFETY: plain call with valid arguments.
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                65536,
                65536,
                0,
                None,
            )
        };
        assert_ne!(handle, INVALID_HANDLE_VALUE);
        let raw = handle.0 as usize;
        thread::spawn(move || {
            let handle = HANDLE(raw as *mut _);
            // SAFETY: the handle is a fresh pipe server handle.
            let _ = unsafe { ConnectNamedPipe(handle, None) };
            // SAFETY: ownership of the handle moves to the File.
            let file = unsafe { File::from_raw_handle(raw as *mut _) };
            let mut reader = io::BufReader::new(file);
            let mut seen = Vec::new();
            for reply in replies {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                seen.push(line.trim_end().to_string());
                if reply.is_empty() {
                    // Stay connected but silent, like a paused game.
                    thread::sleep(Duration::from_secs(2));
                } else {
                    reader.get_mut().write_all(reply.as_bytes()).unwrap();
                    reader.get_mut().write_all(b"\n").unwrap();
                }
            }
            seen
        })
    }

    const STATUS: &str = r#"{"seq":1,"ok":true,"status":{"protocol":1,"payloadVersion":"0.1.0","unityVersion":"2022.3.67f1"}}"#;

    #[test]
    fn hello_and_get() {
        let path = unique_path();
        let server = fake_payload(
            &path,
            vec![
                STATUS.to_string(),
                r#"{"seq":2,"ok":true,"value":100,"count":2}"#.to_string(),
            ],
        );
        let mut connection =
            Connection::connect(&path, std::process::id(), DEFAULT_TIMEOUT).unwrap();
        let status = connection.hello(&"0".repeat(32)).unwrap();
        assert_eq!(status.unity_version, "2022.3.67f1");

        let reply = connection
            .request(Command::Get {
                target: Target::new("PlayerHealth", "health", Scope::All),
            })
            .unwrap();
        assert_eq!(
            reply.into_result().unwrap(),
            ReplyBody::Value {
                value: Value::Int(100),
                count: 2
            }
        );
        drop(connection);
        let seen = server.join().unwrap();
        assert!(seen[0].contains(r#""cmd":"hello""#));
        assert!(seen[1].starts_with(r#"{"seq":2,"cmd":"get""#));
    }

    #[test]
    fn refused_hello() {
        let path = unique_path();
        let _server = fake_payload(
            &path,
            vec![r#"{"seq":1,"ok":false,"error":{"code":"unauthorized","message":"no"}}"#.into()],
        );
        let mut connection =
            Connection::connect(&path, std::process::id(), DEFAULT_TIMEOUT).unwrap();
        assert!(matches!(
            connection.hello(&"0".repeat(32)),
            Err(IpcError::Refused {
                code: crate::ErrorCode::Unauthorized,
                ..
            })
        ));
    }

    #[test]
    fn wrong_server_is_refused() {
        let path = unique_path();
        let _server = fake_payload(&path, vec![]);
        let result = Connection::connect(&path, u32::MAX, DEFAULT_TIMEOUT);
        assert!(matches!(
            result,
            Err(IpcError::WrongServer { expected, actual }) if expected == u32::MAX && actual == std::process::id()
        ));
    }

    #[test]
    fn missing_payload() {
        let result = Connection::connect(&unique_path(), 1, DEFAULT_TIMEOUT);
        assert!(matches!(result, Err(IpcError::NotRunning)));
    }

    #[test]
    fn silent_payload_times_out() {
        let path = unique_path();
        // Reads the request but never answers.
        let _server = fake_payload(&path, vec![String::new()]);
        let mut connection =
            Connection::connect(&path, std::process::id(), Duration::from_millis(300)).unwrap();
        let started = Instant::now();
        assert!(matches!(
            connection.hello(&"0".repeat(32)),
            Err(IpcError::TimedOut)
        ));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn mismatched_seq_is_refused() {
        let path = unique_path();
        let _server = fake_payload(&path, vec![STATUS.replace(r#""seq":1"#, r#""seq":9"#)]);
        let mut connection =
            Connection::connect(&path, std::process::id(), DEFAULT_TIMEOUT).unwrap();
        assert!(matches!(
            connection.hello(&"0".repeat(32)),
            Err(IpcError::Invalid { .. })
        ));
    }

    #[test]
    fn failed_attach_leaves_no_token_file() {
        let dir = std::env::temp_dir().join(format!("zazam-attach-test-{}", std::process::id()));
        let result = Connection::attach_with(&unique_path(), 4242, &dir, DEFAULT_TIMEOUT);
        assert!(matches!(result, Err(IpcError::NotRunning)));
        assert!(!token_file_path(&dir, 4242).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn attach_hands_over_the_token() {
        let dir = std::env::temp_dir().join(format!("zazam-attach-ok-{}", std::process::id()));
        let pid = std::process::id();
        let path = unique_path();
        let server = fake_payload(&path, vec![STATUS.to_string()]);
        let (_connection, status) =
            Connection::attach_with(&path, pid, &dir, DEFAULT_TIMEOUT).unwrap();
        assert_eq!(status.protocol, 1);
        drop(_connection);
        // The token in the hello is the one that was written to the file,
        // and the file is gone afterwards.
        let hello = &server.join().unwrap()[0];
        let request = crate::decode_request(hello).unwrap();
        assert!(
            matches!(request.command, Command::Hello { ref token, .. } if crate::validate_token(token).is_ok())
        );
        assert!(!token_file_path(&dir, pid).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

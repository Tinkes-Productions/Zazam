//! Reading one line at a time without trusting the other side's line length.

use std::io::BufRead;

use crate::IpcError;

/// Reads one `\n`-terminated line of at most `max` bytes (newline not counted).
///
/// Returns `Ok(None)` at a clean end of stream. A longer line is an error and
/// is never buffered in full, so a misbehaving peer cannot make the app
/// allocate without limit. A trailing `\r` is removed.
pub fn read_line_limited(
    reader: &mut impl BufRead,
    max: usize,
) -> Result<Option<String>, IpcError> {
    let mut line: Vec<u8> = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            // End of stream. Half a line means the other side went away mid-message.
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(IpcError::Io(std::io::ErrorKind::UnexpectedEof.into()))
            };
        }

        let (chunk, found_newline) = match available.iter().position(|&b| b == b'\n') {
            Some(i) => (&available[..i], true),
            None => (available, false),
        };
        if line.len() + chunk.len() > max {
            return Err(IpcError::TooLong { limit: max });
        }
        line.extend_from_slice(chunk);
        let consumed = chunk.len() + usize::from(found_newline);
        reader.consume(consumed);

        if found_newline {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return String::from_utf8(line)
                .map(Some)
                .map_err(|_| IpcError::Invalid {
                    reason: "It was not valid UTF-8 text.".into(),
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    fn lines(input: &[u8], max: usize, buf: usize) -> Vec<Result<Option<String>, String>> {
        let mut reader = BufReader::with_capacity(buf, Cursor::new(input.to_vec()));
        let mut out = Vec::new();
        loop {
            let r = read_line_limited(&mut reader, max).map_err(|e| e.to_string());
            let stop = !matches!(r, Ok(Some(_)));
            out.push(r);
            if stop {
                return out;
            }
        }
    }

    #[test]
    fn splits_lines_with_tiny_buffers() {
        for buf in [1, 2, 3, 64] {
            let got = lines(b"ab\r\ncd\n", 10, buf);
            assert_eq!(
                got,
                [Ok(Some("ab".into())), Ok(Some("cd".into())), Ok(None)],
                "buffer {buf}"
            );
        }
    }

    #[test]
    fn exact_limit_is_allowed() {
        assert_eq!(lines(b"abcd\n", 4, 2)[0], Ok(Some("abcd".into())));
    }

    #[test]
    fn longer_line_is_refused() {
        assert!(lines(b"abcde\n", 4, 2)[0].is_err());
        // Also without any newline at all.
        assert!(lines(&[b'x'; 100], 4, 8)[0].is_err());
    }

    #[test]
    fn half_line_at_end_is_an_error() {
        assert!(lines(b"abc", 10, 4)[0].is_err());
    }

    #[test]
    fn invalid_utf8_is_refused() {
        assert!(lines(b"\xff\xfe\n", 10, 4)[0].is_err());
    }
}

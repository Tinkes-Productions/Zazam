//! Checks the Rust side against the example messages in `tests/vectors`.
//! `PayloadCore.Tests` runs the same files on the C# side.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use zazam_ipc::{decode_reply, decode_request, encode_request};

fn lines(file: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("vectors")
        .join(file);
    let text = std::fs::read_to_string(&path).expect("vector file should exist");
    let lines: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();
    assert!(!lines.is_empty(), "{file} is empty");
    lines
}

#[test]
fn valid_requests_round_trip_exactly() {
    for line in lines("requests-valid.jsonl") {
        let request = decode_request(&line).unwrap_or_else(|e| panic!("{line}: {e}"));
        // The Rust encoder must produce exactly the line in the file, so the
        // file shows what the payload really receives.
        let encoded = encode_request(&request).unwrap();
        assert_eq!(encoded.trim_end(), line);
    }
}

#[test]
fn invalid_requests_are_refused() {
    for line in lines("requests-invalid.jsonl") {
        assert!(decode_request(&line).is_err(), "should be refused: {line}");
    }
}

#[test]
fn valid_replies_are_accepted() {
    for line in lines("replies-valid.jsonl") {
        decode_reply(&line).unwrap_or_else(|e| panic!("{line}: {e}"));
    }
}

#[test]
fn invalid_replies_are_refused() {
    for line in lines("replies-invalid.jsonl") {
        assert!(decode_reply(&line).is_err(), "should be refused: {line}");
    }
}

//! Message types and their checks.

use serde::{Deserialize, Serialize};

use crate::IpcError;

/// Bumped whenever a message changes in a way the other side cannot read.
pub const PROTOCOL_VERSION: u32 = 2;

/// Longest message, in bytes, either side accepts (newline not counted).
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// Longest class name or path accepted in a target.
pub const MAX_NAME_LEN: usize = 256;

/// Longest error message accepted, in UTF-8 bytes. The payload cuts messages
/// to 1000 characters, which is at most 3000 bytes.
pub const MAX_ERROR_MESSAGE_BYTES: usize = 4096;

/// Session tokens are 32 lowercase hex characters (128 random bits).
pub const TOKEN_LEN: usize = 32;

/// Which objects a target applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    /// The path starts from a static field or property of the class.
    Static,
    /// Every live instance of the class.
    All,
    /// Only the local player's instance.
    LocalPlayer,
}

/// A value in the game: a class and a path from it, like `PlayerHealth` + `health`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Target {
    pub class: String,
    pub path: String,
    pub scope: Scope,
    /// Only with scope `local-player`: which instance is the local player's.
    /// Without it every instance counts, which is right in single player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_check: Option<LocalCheck>,
}

impl Target {
    /// A target without a local player check.
    pub fn new(class: impl Into<String>, path: impl Into<String>, scope: Scope) -> Self {
        Self {
            class: class.into(),
            path: path.into(),
            scope,
            local_check: None,
        }
    }
}

/// Picks the local player's instance: the one where `path`, read from the
/// instance, equals `equals`. Comes from `multiplayer.localCheck` in the mod
/// file, for example `photonView.IsMine` = `true`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalCheck {
    pub path: String,
    pub equals: Value,
}

/// A value read from or written to the game. Only numbers and booleans:
/// a message can never carry code.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
}

/// What the app asks the payload to do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Command {
    /// Must be the first request. Proves the app is the one that started
    /// this session, and checks that both sides speak the same protocol.
    Hello { token: String, protocol: u32 },
    /// Reads the value of a target.
    Get { target: Target },
    /// Writes a value once to every instance the target matches. The payload
    /// remembers the old values and puts them back on `unload`.
    Set { target: Target, value: Value },
    /// Keeps writing a value to every instance the target matches, every
    /// frame, until `unfreeze` or `unload`.
    Freeze {
        target: Target,
        value: Value,
        /// Each instance keeps its own value from when the freeze starts
        /// (each gun's magazine) instead of `value`.
        #[serde(
            default,
            rename = "keepEach",
            skip_serializing_if = "std::ops::Not::not"
        )]
        keep_each: bool,
        /// Lets the value move and fills it back up only when it drops
        /// below this percent (1 to 99) of the kept value. A refill is
        /// not put back on unfreeze: the game moved the value itself.
        /// Left out for a plain freeze, so older payloads still answer.
        #[serde(
            default,
            rename = "refillBelow",
            skip_serializing_if = "Option::is_none"
        )]
        refill_below: Option<f64>,
    },
    /// Stops a freeze and puts the old values back.
    Unfreeze { target: Target },
    /// Asks the payload to look through the game's classes for values a
    /// player would want to change (health, money, speed...). The answer is
    /// a list of suggestions, best first, for a draft mod file.
    Discover,
    /// Asks for the payload's version information.
    Status,
    /// Asks the payload to put everything back and stop.
    Unload,
}

/// A request with its sequence number. On the wire the two are one object:
/// `{"seq":1,"cmd":"get","target":{...}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub seq: u64,
    #[serde(flatten)]
    pub command: Command,
}

/// Version information from the payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Status {
    pub protocol: u32,
    pub payload_version: String,
    pub unity_version: String,
}

/// Most suggestions a `discover` reply may carry.
pub const MAX_FOUND: usize = 1000;

/// The kind of value a suggestion holds, as a mod file's `valueType` says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FoundType {
    Bool,
    Int,
    Float,
}

/// A value the payload found by its name and type, from `discover`: what a
/// mod file would name as its target.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub class: String,
    pub path: String,
    /// `all` or `static`.
    pub scope: Scope,
    /// What the name says it is: `health`, `money`, `stamina`, `god`, or
    /// `switch-` and a kind for a bool like `infiniteAmmo`. Newer payloads
    /// may send kinds this app does not know.
    pub kind: String,
    pub value_type: FoundType,
    /// The value right now (the first instance's), if it could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// How many live instances have it; 1 for a static value.
    pub count: u32,
    /// How sure the payload is; higher is better.
    pub score: i32,
    /// A limit like `maxHealth` rather than the value itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub max: bool,
    /// A readable name for a value the path names only by a code, like
    /// `Magnite` for `Resources[76D8DEAA-...]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Why the payload could not do what was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    BadRequest,
    Unauthorized,
    UnsupportedProtocol,
    ClassNotFound,
    MemberNotFound,
    NoInstance,
    WrongType,
    Internal,
    /// A code from a newer payload that this app does not know yet.
    #[serde(other)]
    Unknown,
}

/// An error reported by the payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteError {
    pub code: ErrorCode,
    /// Details in English, for diagnostics. The app shows its own text for each code.
    pub message: String,
}

/// The payload's answer to one request, as it is on the wire.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub seq: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// How many live instances matched, when more than one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    /// After `set` or `freeze`: how many instances were written to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<u32>,
    /// After `discover`: the values found, best first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<Vec<Found>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RemoteError>,
}

/// What a successful reply contains.
#[derive(Clone, Debug, PartialEq)]
pub enum ReplyBody {
    /// A plain "done" (for example after `unload`).
    Done,
    /// A value, and how many live instances the target matched. With scope
    /// `all` and several instances, the value is the first one's.
    Value {
        value: Value,
        count: u32,
    },
    Status(Status),
    /// After `set` or `freeze`: how many instances were written to.
    Written {
        count: u32,
    },
    /// After `discover`: the values found, best first.
    Found(Vec<Found>),
}

impl Reply {
    /// The reply as a Rust result. [`decode_reply`] has already checked that
    /// `ok` and the other fields agree.
    pub fn into_result(self) -> Result<ReplyBody, RemoteError> {
        if self.ok
            && let Some(found) = self.found
        {
            return Ok(ReplyBody::Found(found));
        }
        match (self.ok, self.error, self.value, self.status, self.written) {
            (false, Some(error), ..) => Err(error),
            (true, _, Some(value), ..) => Ok(ReplyBody::Value {
                value,
                count: self.count.unwrap_or(1),
            }),
            (true, _, _, Some(status), _) => Ok(ReplyBody::Status(status)),
            (true, _, _, _, Some(count)) => Ok(ReplyBody::Written { count }),
            _ => Ok(ReplyBody::Done),
        }
    }
}

/// Turns a request into one line of JSON, newline included.
pub fn encode_request(request: &Request) -> Result<String, IpcError> {
    validate_command(&request.command)?;
    let mut line = serde_json::to_string(request).map_err(|e| IpcError::BadRequest {
        reason: e.to_string(),
    })?;
    if line.len() > MAX_MESSAGE_BYTES {
        return Err(IpcError::BadRequest {
            reason: format!("It is longer than {MAX_MESSAGE_BYTES} bytes."),
        });
    }
    line.push('\n');
    Ok(line)
}

/// Parses and checks one request line. The payload does the same in C#;
/// this Rust version keeps the shared test examples honest.
pub fn decode_request(line: &str) -> Result<Request, IpcError> {
    check_length(line)?;
    let request: Request = serde_json::from_str(line).map_err(|e| IpcError::Json {
        detail: e.to_string(),
    })?;
    validate_command(&request.command)?;
    // Commands without arguments take nothing else, like the payload checks.
    if matches!(
        request.command,
        Command::Discover | Command::Status | Command::Unload
    ) {
        let fields: serde_json::Map<String, serde_json::Value> = serde_json::from_str(line)
            .map_err(|e| IpcError::Json {
                detail: e.to_string(),
            })?;
        if fields.keys().any(|k| k != "seq" && k != "cmd") {
            return Err(IpcError::Invalid {
                reason: "This command takes no other fields.".into(),
            });
        }
    }
    Ok(request)
}

/// Parses and checks one reply line from the payload.
pub fn decode_reply(line: &str) -> Result<Reply, IpcError> {
    check_length(line)?;
    let reply: Reply = serde_json::from_str(line).map_err(|e| IpcError::Json {
        detail: e.to_string(),
    })?;
    let invalid = |reason: &str| IpcError::Invalid {
        reason: reason.to_string(),
    };

    let payloads = usize::from(reply.value.is_some())
        + usize::from(reply.status.is_some())
        + usize::from(reply.written.is_some())
        + usize::from(reply.found.is_some());
    if reply.ok {
        if reply.error.is_some() {
            return Err(invalid("A successful reply also had an error."));
        }
        if payloads > 1 {
            return Err(invalid("A reply had more than one kind of result."));
        }
    } else {
        if reply.error.is_none() {
            return Err(invalid("A failed reply had no error."));
        }
        if payloads > 0 {
            return Err(invalid("A failed reply also had a result."));
        }
    }
    if let Some(Value::Float(f)) = reply.value {
        if !f.is_finite() {
            return Err(invalid("A reply had a number that is not finite."));
        }
    }
    match (reply.count, reply.value.is_some()) {
        (Some(_), false) => return Err(invalid("A reply had a count without a value.")),
        (Some(0), true) => return Err(invalid("A reply had a count of zero.")),
        _ => {}
    }
    if let Some(found) = &reply.found {
        if found.len() > MAX_FOUND {
            return Err(invalid("A reply had too many found values."));
        }
        for f in found {
            if f.class.is_empty()
                || f.class.len() > MAX_NAME_LEN
                || f.path.is_empty()
                || f.path.len() > MAX_NAME_LEN
            {
                return Err(invalid("A found value had a bad class or path."));
            }
            if f.scope == Scope::LocalPlayer {
                return Err(invalid("A found value had scope local-player."));
            }
            if let Some(Value::Float(x)) = f.value
                && !x.is_finite()
            {
                return Err(invalid("A found value was not finite."));
            }
        }
    }
    if reply.written == Some(0) {
        return Err(invalid("A reply said it wrote to zero instances."));
    }
    if let Some(error) = &reply.error {
        if error.message.len() > MAX_ERROR_MESSAGE_BYTES {
            return Err(invalid("An error message was too long."));
        }
    }
    Ok(reply)
}

/// Checks that a token has the expected form. The payload compares the token
/// itself; this only catches a malformed one early.
pub fn validate_token(token: &str) -> Result<(), IpcError> {
    let ok = token.len() == TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if ok {
        Ok(())
    } else {
        Err(IpcError::BadRequest {
            reason: format!("The session token must be {TOKEN_LEN} lowercase hex characters."),
        })
    }
}

fn check_length(line: &str) -> Result<(), IpcError> {
    if line.len() > MAX_MESSAGE_BYTES {
        Err(IpcError::TooLong {
            limit: MAX_MESSAGE_BYTES,
        })
    } else {
        Ok(())
    }
}

fn validate_command(command: &Command) -> Result<(), IpcError> {
    match command {
        Command::Hello { token, .. } => validate_token(token),
        Command::Get { target } | Command::Unfreeze { target } => validate_target(target),
        Command::Set { target, value } | Command::Freeze { target, value, .. } => {
            validate_target(target)?;
            validate_value(value)
        }
        Command::Discover | Command::Status | Command::Unload => Ok(()),
    }
}

fn validate_value(value: &Value) -> Result<(), IpcError> {
    match value {
        Value::Float(f) if !f.is_finite() => Err(IpcError::BadRequest {
            reason: "The value is not a finite number.".into(),
        }),
        _ => Ok(()),
    }
}

/// Class names and paths are short, printable and contain no control
/// characters. A local player check only goes with scope `local-player`.
fn validate_target(target: &Target) -> Result<(), IpcError> {
    let bad = |reason: String| IpcError::BadRequest { reason };
    let mut texts = vec![("class name", &target.class), ("path", &target.path)];
    if let Some(check) = &target.local_check {
        if target.scope != Scope::LocalPlayer {
            return Err(bad(
                "A local player check only goes with scope local-player.".into(),
            ));
        }
        validate_value(&check.equals)?;
        texts.push(("local player check path", &check.path));
    }
    for (what, text) in texts {
        if text.trim().is_empty() {
            return Err(bad(format!("The {what} is empty.")));
        }
        if text.chars().count() > MAX_NAME_LEN {
            return Err(bad(format!(
                "The {what} is longer than {MAX_NAME_LEN} characters."
            )));
        }
        if text.chars().any(char::is_control) {
            return Err(bad(format!("The {what} contains control characters.")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health() -> Target {
        Target::new("PlayerHealth", "health", Scope::LocalPlayer)
    }

    #[test]
    fn request_wire_format() {
        let line = encode_request(&Request {
            seq: 7,
            command: Command::Get { target: health() },
        })
        .unwrap();
        assert_eq!(
            line,
            "{\"seq\":7,\"cmd\":\"get\",\"target\":{\"class\":\"PlayerHealth\",\"path\":\"health\",\"scope\":\"local-player\"}}\n"
        );
    }

    #[test]
    fn unit_commands_have_only_cmd() {
        let line = encode_request(&Request {
            seq: 1,
            command: Command::Status,
        })
        .unwrap();
        assert_eq!(line, "{\"seq\":1,\"cmd\":\"status\"}\n");
    }

    #[test]
    fn bad_targets_are_not_sent() {
        for (class, path) in [
            ("", "health"),
            ("PlayerHealth", "  "),
            ("Player\nHealth", "health"),
            ("PlayerHealth", &"x".repeat(MAX_NAME_LEN + 1)),
        ] {
            let request = Request {
                seq: 1,
                command: Command::Get {
                    target: Target::new(class, path, Scope::All),
                },
            };
            assert!(encode_request(&request).is_err(), "{class:?} {path:?}");
        }
    }

    #[test]
    fn token_format() {
        assert!(validate_token(&"a1".repeat(16)).is_ok());
        assert!(validate_token(&"A1".repeat(16)).is_err());
        assert!(validate_token("abc").is_err());
        assert!(validate_token(&"g".repeat(32)).is_err());
    }

    #[test]
    fn reply_values_keep_their_type() {
        let int = decode_reply(r#"{"seq":1,"ok":true,"value":100}"#).unwrap();
        assert_eq!(int.value, Some(Value::Int(100)));
        let float = decode_reply(r#"{"seq":1,"ok":true,"value":100.0}"#).unwrap();
        assert_eq!(float.value, Some(Value::Float(100.0)));
        let boolean = decode_reply(r#"{"seq":1,"ok":true,"value":true}"#).unwrap();
        assert_eq!(boolean.value, Some(Value::Bool(true)));
    }

    #[test]
    fn reply_into_result() {
        let err =
            decode_reply(r#"{"seq":2,"ok":false,"error":{"code":"no-instance","message":"none"}}"#)
                .unwrap();
        assert_eq!(err.into_result().unwrap_err().code, ErrorCode::NoInstance);
        let done = decode_reply(r#"{"seq":3,"ok":true}"#).unwrap();
        assert_eq!(done.into_result().unwrap(), ReplyBody::Done);
    }

    #[test]
    fn value_count_defaults_to_one() {
        let one = decode_reply(r#"{"seq":1,"ok":true,"value":5}"#).unwrap();
        assert_eq!(
            one.into_result().unwrap(),
            ReplyBody::Value {
                value: Value::Int(5),
                count: 1
            }
        );
        let many = decode_reply(r#"{"seq":1,"ok":true,"value":5,"count":4}"#).unwrap();
        assert_eq!(
            many.into_result().unwrap(),
            ReplyBody::Value {
                value: Value::Int(5),
                count: 4
            }
        );
    }

    #[test]
    fn local_check_wire_format() {
        let mut target = health();
        target.local_check = Some(LocalCheck {
            path: "photonView.IsMine".into(),
            equals: Value::Bool(true),
        });
        let line = encode_request(&Request {
            seq: 3,
            command: Command::Freeze {
                target,
                value: Value::Int(100),
                keep_each: false,
                refill_below: None,
            },
        })
        .unwrap();
        assert_eq!(
            line,
            "{\"seq\":3,\"cmd\":\"freeze\",\"target\":{\"class\":\"PlayerHealth\",\"path\":\"health\",\"scope\":\"local-player\",\"localCheck\":{\"path\":\"photonView.IsMine\",\"equals\":true}},\"value\":100}\n"
        );
    }

    #[test]
    fn a_refill_says_below_which_percent() {
        let line = encode_request(&Request {
            seq: 4,
            command: Command::Freeze {
                target: health(),
                value: Value::Int(100),
                keep_each: true,
                refill_below: Some(25.0),
            },
        })
        .unwrap();
        assert!(
            line.ends_with(",\"value\":100,\"keepEach\":true,\"refillBelow\":25.0}\n"),
            "{line}"
        );
    }

    #[test]
    fn local_check_needs_local_player_scope() {
        let mut target = Target::new("PlayerHealth", "health", Scope::All);
        target.local_check = Some(LocalCheck {
            path: "photonView.IsMine".into(),
            equals: Value::Bool(true),
        });
        let request = Request {
            seq: 1,
            command: Command::Get { target },
        };
        assert!(encode_request(&request).is_err());
    }

    #[test]
    fn values_to_write_must_be_finite() {
        let request = Request {
            seq: 1,
            command: Command::Set {
                target: health(),
                value: Value::Float(f64::NAN),
            },
        };
        assert!(encode_request(&request).is_err());
    }

    #[test]
    fn written_reply_into_result() {
        let reply = decode_reply(r#"{"seq":1,"ok":true,"written":2}"#).unwrap();
        assert_eq!(
            reply.into_result().unwrap(),
            ReplyBody::Written { count: 2 }
        );
    }

    #[test]
    fn unknown_error_codes_are_kept() {
        let reply = decode_reply(
            r#"{"seq":1,"ok":false,"error":{"code":"from-the-future","message":"x"}}"#,
        )
        .unwrap();
        assert_eq!(reply.error.unwrap().code, ErrorCode::Unknown);
    }

    #[test]
    fn too_long_reply_is_refused() {
        let line = format!(
            r#"{{"seq":1,"ok":false,"error":{{"code":"internal","message":"{}"}}}}"#,
            "x".repeat(MAX_MESSAGE_BYTES)
        );
        assert!(matches!(decode_reply(&line), Err(IpcError::TooLong { .. })));
    }
}

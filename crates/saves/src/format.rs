//! Reading a save file into a list of values, and writing changed values
//! back into it.
//!
//! The file is unwrapped first: Easy Save 3 encryption, gzip and base64,
//! in any order a game stacks them. The text inside is read as JSON, XML,
//! INI or `key=value` lines. A change replaces only the bytes of the values
//! it changes, then wraps the text again the same way.

use std::io::{Read, Write};
use std::ops::Range;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};

use crate::detect;
use crate::es3;
use crate::scan::{self, Raw};
use crate::{MAX_SAVE_BYTES, Result, SaveError};

/// Layers a game may wrap its save in.
const MAX_LAYERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum FieldValue {
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl FieldValue {
    pub fn type_name(self) -> &'static str {
        match self {
            FieldValue::Int(_) => "int",
            FieldValue::Float(_) => "float",
            FieldValue::Bool(_) => "bool",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Format {
    Json,
    Xml,
    Ini,
    KeyValue,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Json => "JSON",
            Format::Xml => "XML",
            Format::Ini => "INI",
            Format::KeyValue => "key=value text",
        }
    }
}

/// What the text was wrapped in, outermost first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layer {
    /// Easy Save 3 encryption (AES-128-CBC, the IV in front).
    Es3 {
        password: String,
        iv: [u8; 16],
    },
    Gzip,
    Base64,
}

impl Layer {
    pub fn name(&self) -> &'static str {
        match self {
            Layer::Es3 { .. } => "Easy Save 3 encryption",
            Layer::Gzip => "gzip",
            Layer::Base64 => "base64",
        }
    }
}

/// One value in a save.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// Its place in the file's list of values.
    pub index: usize,
    /// Where it is, like `player.money` or `Save.Stats@hp`.
    pub path: String,
    /// A short name for people, like `money`.
    pub label: String,
    pub value: FieldValue,
    /// What it looks like (`money`, `xp`, `level`…), from its name.
    pub kind: Option<&'static str>,
    #[serde(skip)]
    span: Range<usize>,
}

/// A change to one value. `path` must still match the value at `index`,
/// so a file the game rewrote in between is not changed in the wrong place.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Edit {
    pub index: usize,
    pub path: String,
    pub value: FieldValue,
}

/// A save, read.
#[derive(Clone, Debug)]
pub struct Document {
    pub format: Format,
    pub layers: Vec<Layer>,
    pub fields: Vec<Field>,
    text: String,
    bom: bool,
}

/// What a file's bytes look like, when they are not a save Zazam can read.
fn identify(bytes: &[u8]) -> Option<&'static str> {
    let known: &[(&[u8], &str)] = &[
        (b"GVAS", "an Unreal Engine save (GVAS)"),
        (b"SQLite format 3\0", "an SQLite database"),
        (b"PK\x03\x04", "a zip archive"),
        (
            b"\x00\x01\x00\x00\x00\xff\xff\xff\xff",
            "a .NET BinaryFormatter save",
        ),
        (b"\xff\xfe", "UTF-16 text"),
        (b"\xfe\xff", "UTF-16 text"),
    ];
    known
        .iter()
        .find(|(magic, _)| bytes.starts_with(magic))
        .map(|(_, what)| *what)
}

/// Text a game would write: UTF-8, no NULs, hardly any control characters.
fn as_text(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    let control = text
        .chars()
        .filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        .count();
    (control == 0 && !text.trim().is_empty()).then_some(text)
}

fn gunzip(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    GzDecoder::new(bytes)
        .take(MAX_SAVE_BYTES)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

fn gzip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(bytes)
        .and_then(|()| encoder.finish())
        .map_err(|e| SaveError::BadEdit(format!("Zazam could not compress the save: {e}")))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 text that decodes to something: long enough, one line, padded right.
fn from_base64(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if text.len() < 16 || text.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buffer = 0u32;
    let mut bits = 0;
    let body = text.trim_end_matches('=');
    if text.len() - body.len() > 2 {
        return None;
    }
    for b in body.bytes() {
        let v = B64.iter().position(|&c| c == b)? as u32;
        buffer = (buffer << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

fn to_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | (u32::from(b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Reads a save. `password` is tried for Easy Save 3 files after the
/// default one.
pub fn parse(bytes: &[u8], password: Option<&str>) -> Result<Document> {
    let mut layers = Vec::new();
    let mut current = bytes.to_vec();
    let mut tried_password = false;
    loop {
        let bom = current.starts_with(b"\xef\xbb\xbf");
        let body = if bom { &current[3..] } else { &current[..] };
        if let Some(text) = as_text(body) {
            if let Some(document) = read_text(text, &layers, bom) {
                return Ok(document);
            }
            if layers.len() < MAX_LAYERS
                && let Some(decoded) = from_base64(text)
            {
                layers.push(Layer::Base64);
                current = decoded;
                continue;
            }
            return Err(SaveError::Unsupported(if layers.is_empty() {
                "This save is text, but not JSON, XML, INI or key=value lines, so Zazam cannot change it.".into()
            } else {
                "Zazam unwrapped this save, but what is inside is not a format it can change."
                    .into()
            }));
        }
        if layers.len() >= MAX_LAYERS {
            return Err(SaveError::Unsupported(
                "This save is wrapped in too many layers for Zazam.".into(),
            ));
        }
        if current.starts_with(&[0x1f, 0x8b]) {
            let inner = gunzip(&current).ok_or_else(|| {
                SaveError::Unsupported("This save is gzipped, but broken.".into())
            })?;
            layers.push(Layer::Gzip);
            current = inner;
            continue;
        }
        if let Some(what) = identify(&current) {
            return Err(SaveError::Unsupported(format!(
                "This save is {what}. Zazam cannot change that format yet."
            )));
        }
        if es3::could_be(&current) && !layers.iter().any(|l| matches!(l, Layer::Es3 { .. })) {
            let mut passwords = vec![es3::DEFAULT_PASSWORD];
            if let Some(p) = password.filter(|p| !p.is_empty()) {
                passwords.push(p);
                tried_password = true;
            }
            if let Some((plain, password, iv)) = passwords.iter().find_map(|p| {
                es3::decrypt(&current, p).map(|(plain, iv)| (plain, (*p).to_string(), iv))
            }) {
                layers.push(Layer::Es3 { password, iv });
                current = plain;
                continue;
            }
            if !tried_password {
                return Err(SaveError::NeedsPassword);
            }
            return Err(SaveError::Unsupported(
                "That password did not open this save, or it is not an Easy Save 3 file. Zazam cannot change it.".into(),
            ));
        }
        return Err(SaveError::Unsupported(
            "This save is binary or encrypted in a way Zazam does not know, so it cannot change it."
                .into(),
        ));
    }
}

fn read_text(text: &str, layers: &[Layer], bom: bool) -> Option<Document> {
    let trimmed = text.trim_start();
    let (format, raws) = if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<serde_json::Value>(text).is_ok()
    {
        (Format::Json, scan::json(text))
    } else if trimmed.starts_with('<') {
        (Format::Xml, scan::xml(text)?)
    } else {
        let lines = scan::lines(text);
        // Mostly pairs: a little other text is fine, a page of it is not.
        if lines.raws.is_empty() || lines.other * 4 > lines.pairs {
            return None;
        }
        let format = if lines.sections > 0 {
            Format::Ini
        } else {
            Format::KeyValue
        };
        (format, lines.raws)
    };
    Some(Document {
        format,
        layers: layers.to_vec(),
        fields: fields(raws),
        text: text.to_string(),
        bom,
    })
}

/// A value with its name and kind worked out.
pub(crate) fn field(index: usize, path: String, value: FieldValue) -> Field {
    Field {
        index,
        label: detect::label(&path),
        kind: detect::kind(&path, value),
        path,
        value,
        span: 0..0,
    }
}

fn fields(raws: Vec<Raw>) -> Vec<Field> {
    raws.into_iter()
        .enumerate()
        .map(|(index, raw)| Field {
            span: raw.span,
            ..field(index, raw.path, raw.value)
        })
        .collect()
}

/// A value as text, in the style the file already uses.
fn render(new: FieldValue, old_text: &str, old: FieldValue) -> Result<String> {
    match (old, new) {
        (FieldValue::Bool(_), FieldValue::Bool(b)) => {
            let word = if b { "true" } else { "false" };
            Ok(if old_text.chars().all(|c| c.is_ascii_uppercase()) {
                word.to_ascii_uppercase()
            } else if old_text.starts_with(|c: char| c.is_ascii_uppercase()) {
                let mut w = word.to_string();
                w[..1].make_ascii_uppercase();
                w
            } else {
                word.to_string()
            })
        }
        (FieldValue::Int(_), FieldValue::Int(i)) => Ok(i.to_string()),
        (FieldValue::Int(_), FieldValue::Float(x)) if x.fract() == 0.0 && x.abs() < 9.0e15 => {
            Ok((x as i64).to_string())
        }
        (FieldValue::Float(_), FieldValue::Float(x)) if x.is_finite() => Ok(format!("{x:?}")),
        (FieldValue::Float(_), FieldValue::Int(i)) => Ok(format!("{:?}", i as f64)),
        (FieldValue::Int(_), FieldValue::Float(_)) => Err(SaveError::BadEdit(
            "That value is a whole number in the save. Enter a whole number.".into(),
        )),
        (FieldValue::Bool(_), _) => Err(SaveError::BadEdit(
            "That value is on or off (true or false).".into(),
        )),
        _ => Err(SaveError::BadEdit("That value must be a number.".into())),
    }
}

fn same(a: FieldValue, b: FieldValue) -> bool {
    match (a, b) {
        (FieldValue::Float(x), FieldValue::Float(y)) => {
            (x - y).abs() <= f64::EPSILON * x.abs().max(1.0)
        }
        (FieldValue::Float(x), FieldValue::Int(i)) | (FieldValue::Int(i), FieldValue::Float(x)) => {
            x == i as f64
        }
        _ => a == b,
    }
}

impl Document {
    /// The text inside all layers.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The save's bytes with these changes in it, wrapped as before. The
    /// result is read again to check every change before it is returned.
    pub fn apply(&self, edits: &[Edit]) -> Result<Vec<u8>> {
        if edits.is_empty() {
            return Err(SaveError::BadEdit("Nothing to change.".into()));
        }
        let mut changes: Vec<(Range<usize>, String)> = Vec::new();
        for edit in edits {
            let field = self
                .fields
                .get(edit.index)
                .filter(|f| f.path == edit.path)
                .ok_or(SaveError::Changed)?;
            let old_text = &self.text[field.span.clone()];
            let new_text = render(edit.value, old_text, field.value)?;
            if changes.iter().any(|(span, _)| *span == field.span) {
                return Err(SaveError::BadEdit(format!(
                    "{} is changed twice.",
                    field.path
                )));
            }
            changes.push((field.span.clone(), new_text));
        }
        // From the end, so earlier spans stay where they are.
        changes.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
        let mut text = self.text.clone();
        for (span, new_text) in &changes {
            text.replace_range(span.clone(), new_text);
        }

        let mut bytes = Vec::new();
        if self.bom {
            bytes.extend_from_slice(b"\xef\xbb\xbf");
        }
        bytes.extend_from_slice(text.as_bytes());
        for layer in self.layers.iter().rev() {
            bytes = match layer {
                Layer::Gzip => gzip(&bytes)?,
                Layer::Base64 => to_base64(&bytes).into_bytes(),
                Layer::Es3 { password, iv } => es3::encrypt(&bytes, password, iv),
            };
        }

        // Read it back: same layout, and every change reads as asked.
        let password = self.layers.iter().find_map(|l| match l {
            Layer::Es3 { password, .. } => Some(password.as_str()),
            _ => None,
        });
        let check = parse(&bytes, password).map_err(|_| {
            SaveError::BadEdit(
                "The changed save did not read back correctly, so Zazam did not write it.".into(),
            )
        })?;
        let consistent = check.format == self.format
            && check.fields.len() == self.fields.len()
            && edits.iter().all(|e| {
                check
                    .fields
                    .get(e.index)
                    .is_some_and(|f| f.path == e.path && same(f.value, e.value))
            });
        if !consistent {
            return Err(SaveError::BadEdit(
                "The changed save did not read back as expected, so Zazam did not write it.".into(),
            ));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(doc: &Document, path: &str, value: FieldValue) -> Edit {
        let field = doc.fields.iter().find(|f| f.path == path).unwrap();
        Edit {
            index: field.index,
            path: path.into(),
            value,
        }
    }

    #[test]
    fn json_changes_touch_only_the_value() {
        let text = "{\n  \"money\": 100,\n  \"speed\": 1.5,\n  \"hard\": true\n}\n";
        let doc = parse(text.as_bytes(), None).unwrap();
        assert_eq!(doc.format, Format::Json);
        assert_eq!(doc.fields[0].kind, Some("money"));
        let out = doc
            .apply(&[
                edit(&doc, "money", FieldValue::Int(999_999)),
                edit(&doc, "speed", FieldValue::Int(3)),
                edit(&doc, "hard", FieldValue::Bool(false)),
            ])
            .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\n  \"money\": 999999,\n  \"speed\": 3.0,\n  \"hard\": false\n}\n"
        );
    }

    #[test]
    fn a_whole_number_value_refuses_a_fraction() {
        let doc = parse(br#"{"gold": 5}"#, None).unwrap();
        let err = doc
            .apply(&[edit(&doc, "gold", FieldValue::Float(2.5))])
            .unwrap_err();
        assert!(matches!(err, SaveError::BadEdit(_)));
    }

    #[test]
    fn a_stale_edit_is_refused() {
        let doc = parse(br#"{"gold": 5, "xp": 1}"#, None).unwrap();
        let err = doc
            .apply(&[Edit {
                index: 0,
                path: "xp".into(),
                value: FieldValue::Int(1),
            }])
            .unwrap_err();
        assert!(matches!(err, SaveError::Changed));
    }

    #[test]
    fn xml_ini_and_key_value_round_trip() {
        let xml = "\u{feff}<Save><Cash>10</Cash><Flags god=\"False\"/></Save>";
        let doc = parse(xml.as_bytes(), None).unwrap();
        assert_eq!(doc.format, Format::Xml);
        let out = doc
            .apply(&[
                edit(&doc, "Save.Cash", FieldValue::Int(5000)),
                edit(&doc, "Save.Flags@god", FieldValue::Bool(true)),
            ])
            .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\u{feff}<Save><Cash>5000</Cash><Flags god=\"True\"/></Save>"
        );

        let ini = "[Player]\nGold=1\nName=x\n";
        let doc = parse(ini.as_bytes(), None).unwrap();
        assert_eq!(doc.format, Format::Ini);
        let out = doc
            .apply(&[edit(&doc, "Player.Gold", FieldValue::Int(77))])
            .unwrap();
        assert_eq!(out, b"[Player]\nGold=77\nName=x\n");

        let kv = "credits: 40\nlevel: 3\n";
        let doc = parse(kv.as_bytes(), None).unwrap();
        assert_eq!(doc.format, Format::KeyValue);
        assert_eq!(doc.fields.len(), 2);
    }

    #[test]
    fn gzip_and_base64_layers_are_kept() {
        let inner = br#"{"coins": 3}"#;
        let zipped = gzip(inner).unwrap();
        let wrapped = to_base64(&zipped);
        let doc = parse(wrapped.as_bytes(), None).unwrap();
        assert_eq!(doc.layers, vec![Layer::Base64, Layer::Gzip]);
        let out = doc
            .apply(&[edit(&doc, "coins", FieldValue::Int(300))])
            .unwrap();
        let again = parse(&out, None).unwrap();
        assert_eq!(again.fields[0].value, FieldValue::Int(300));
        assert_eq!(again.layers, doc.layers);
    }

    #[test]
    fn base64_round_trips() {
        for len in 0..20u8 {
            let data: Vec<u8> = (0..len).map(|i| i.wrapping_mul(37)).collect();
            let text = to_base64(&data);
            if text.len() >= 16 {
                assert_eq!(from_base64(&text).unwrap(), data);
            }
        }
    }

    #[test]
    fn unknown_formats_are_reported_not_guessed() {
        let gvas = b"GVAS\x02\x00\x00\x00rest";
        assert!(matches!(
            parse(gvas, None),
            Err(SaveError::Unsupported(m)) if m.contains("Unreal")
        ));
        let prose =
            "This is a story about a dragon.\nIt has no values at all.\nNone.\nAt all.\nReally.";
        assert!(matches!(
            parse(prose.as_bytes(), None),
            Err(SaveError::Unsupported(_))
        ));
        let random: Vec<u8> = (0..48u32).map(|i| (i * 97 % 251) as u8 | 0x80).collect();
        assert!(matches!(
            parse(&random, None),
            Err(SaveError::NeedsPassword)
        ));
    }
}

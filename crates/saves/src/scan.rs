//! Finds the numbers and switches in a save's text, with where each one is,
//! so a change can replace exactly those bytes and nothing else.
//!
//! Each scanner returns every value it is sure it can rewrite: JSON numbers,
//! `true`/`false` and numbers kept as strings; XML element text and
//! attributes; INI and `key=value` values. A name next to a value in a list
//! of pairs (`{"key": "Money", "value": 100}`, `<key>Money</key>`) is put
//! into the path as `[Money]`, so lists of pairs get useful names too.

use std::ops::Range;

use crate::format::FieldValue;

/// A value found in the text.
#[derive(Clone, Debug, PartialEq)]
pub struct Raw {
    pub path: String,
    pub value: FieldValue,
    /// The value's bytes in the text, without quotes.
    pub span: Range<usize>,
}

const MAX_DEPTH: usize = 256;

/// The JSON names that name the pair they are in. In XML only <key> does.
fn is_key_name(name: &str) -> bool {
    matches!(
        name,
        "key" | "Key" | "KEY" | "name" | "Name" | "id" | "Id" | "ID" | "k" | "_key" | "m_key"
    )
}

/// A number or switch as written in text, or None.
pub fn value_of(text: &str) -> Option<FieldValue> {
    match text {
        "true" | "True" | "TRUE" => return Some(FieldValue::Bool(true)),
        "false" | "False" | "FALSE" => return Some(FieldValue::Bool(false)),
        _ => {}
    }
    let bytes = text.as_bytes();
    let digits = bytes.strip_prefix(b"-").unwrap_or(bytes);
    if digits.is_empty() || !digits[0].is_ascii_digit() {
        return None;
    }
    // A leading zero (0123) is a code or an id, not a number to change.
    if digits.len() > 1 && digits[0] == b'0' && digits[1].is_ascii_digit() {
        return None;
    }
    if digits.iter().all(u8::is_ascii_digit) {
        return text.parse::<i64>().ok().map(FieldValue::Int);
    }
    let floaty = digits
        .iter()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'-' | b'+'));
    if floaty && digits.iter().filter(|&&b| b == b'.').count() <= 1 {
        return text
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .map(FieldValue::Float);
    }
    None
}

// ---------- JSON ----------

/// Every number and switch in a JSON text. The text must already be valid
/// JSON (checked with serde_json); this only finds where things are.
pub fn json(text: &str) -> Vec<Raw> {
    let mut scanner = Json {
        s: text.as_bytes(),
        text,
        pos: 0,
        out: Vec::new(),
    };
    let mut path = Vec::new();
    scanner.value(&mut path, 0);
    scanner.out
}

struct Json<'a> {
    s: &'a [u8],
    text: &'a str,
    pos: usize,
    out: Vec<Raw>,
}

impl Json<'_> {
    fn ws(&mut self) {
        while self.pos < self.s.len() && matches!(self.s[self.pos], b' ' | b'\t' | b'\n' | b'\r') {
            self.pos += 1;
        }
    }

    /// Reads a string; returns (decoded text, inner span, had escapes).
    fn string(&mut self) -> Option<(String, Range<usize>, bool)> {
        if self.s.get(self.pos) != Some(&b'"') {
            return None;
        }
        let start = self.pos;
        self.pos += 1;
        let mut escaped = false;
        while self.pos < self.s.len() {
            match self.s[self.pos] {
                b'\\' => {
                    escaped = true;
                    self.pos += 2;
                }
                b'"' => {
                    self.pos += 1;
                    let raw = self.text.get(start..self.pos)?;
                    let decoded: String = serde_json::from_str(raw).ok()?;
                    return Some((decoded, start + 1..self.pos - 1, escaped));
                }
                _ => self.pos += 1,
            }
        }
        None
    }

    fn value(&mut self, path: &mut Vec<String>, depth: usize) {
        self.ws();
        if depth > MAX_DEPTH {
            return;
        }
        match self.s.get(self.pos) {
            Some(b'{') => self.object(path, depth),
            Some(b'[') => self.array(path, depth),
            Some(b'"') => {
                if let Some((decoded, span, escaped)) = self.string() {
                    // Numbers kept as strings ("money": "250") are common.
                    if !escaped
                        && decoded.len() <= 24
                        && let Some(value @ (FieldValue::Int(_) | FieldValue::Float(_))) =
                            value_of(&decoded)
                    {
                        self.push(path, value, span);
                    }
                }
            }
            Some(_) => {
                let start = self.pos;
                while self.pos < self.s.len()
                    && !matches!(
                        self.s[self.pos],
                        b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'
                    )
                {
                    self.pos += 1;
                }
                if let Some(value) = self.text.get(start..self.pos).and_then(value_of) {
                    self.push(path, value, start..self.pos);
                }
            }
            None => {}
        }
    }

    fn push(&mut self, path: &[String], value: FieldValue, span: Range<usize>) {
        self.out.push(Raw {
            path: join(path),
            value,
            span,
        });
    }

    fn object(&mut self, path: &mut Vec<String>, depth: usize) {
        self.pos += 1;
        let base = path.len();
        loop {
            self.ws();
            match self.s.get(self.pos) {
                Some(b'}') | None => {
                    self.pos += 1;
                    return;
                }
                Some(b',') => {
                    self.pos += 1;
                    continue;
                }
                _ => {}
            }
            let Some((key, _, _)) = self.string() else {
                return;
            };
            self.ws();
            if self.s.get(self.pos) == Some(&b':') {
                self.pos += 1;
            }
            self.ws();
            // A pair's name: {"key": "Money", "value": 100} reads as [Money].
            if is_key_name(&key) && self.s.get(self.pos) == Some(&b'"') {
                let before = self.pos;
                if let Some((name, _, _)) = self.string()
                    && !name.is_empty()
                    && name.len() <= 64
                    && base > 0
                {
                    let last = &mut path[base - 1];
                    if let Some(open) = last.find('[') {
                        last.truncate(open);
                    }
                    last.push_str(&format!("[{name}]"));
                }
                // Still scan it: a key may itself be a number string.
                self.pos = before;
            }
            path.push(key);
            self.value(path, depth + 1);
            path.truncate(base);
        }
    }

    fn array(&mut self, path: &mut Vec<String>, depth: usize) {
        self.pos += 1;
        let mut index = 0usize;
        loop {
            self.ws();
            match self.s.get(self.pos) {
                Some(b']') | None => {
                    self.pos += 1;
                    return;
                }
                Some(b',') => {
                    self.pos += 1;
                    continue;
                }
                _ => {}
            }
            let base = path.len();
            let element = match path.last() {
                Some(last) => format!("{last}[{index}]"),
                None => format!("[{index}]"),
            };
            // The element takes the array's own place in the path.
            let saved = path.pop();
            path.push(element);
            let before = self.pos;
            self.value(path, depth + 1);
            path.truncate(base.saturating_sub(1));
            if let Some(saved) = saved {
                path.push(saved);
            }
            if self.pos == before {
                // Not a value: stop instead of looping.
                return;
            }
            index += 1;
        }
    }
}

fn join(path: &[String]) -> String {
    path.join(".")
}

// ---------- XML ----------

struct Frame {
    name: String,
    /// The pair name read from a <key> child.
    key: Option<String>,
    text_start: usize,
    has_child: bool,
}

fn xml_path(frames: &[Frame]) -> String {
    frames
        .iter()
        .map(|f| match &f.key {
            Some(key) => format!("{}[{key}]", f.name),
            None => f.name.clone(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// Every number and switch in XML element text and attributes. None when
/// the text is not well-formed enough to be sure where things are.
pub fn xml(text: &str) -> Option<Vec<Raw>> {
    let s = text.as_bytes();
    let mut out = Vec::new();
    let mut frames: Vec<Frame> = Vec::new();
    let mut pos = 0;
    let mut roots = 0;
    while let Some(off) = text.get(pos..)?.find('<') {
        let at = pos + off;
        let rest = text.get(at..)?;
        if rest.starts_with("<!--") {
            pos = at + rest.find("-->")? + 3;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            if let Some(f) = frames.last_mut() {
                f.has_child = true;
            }
            pos = at + rest.find("]]>")? + 3;
            continue;
        }
        if rest.starts_with("<?") {
            pos = at + rest.find("?>")? + 2;
            continue;
        }
        if rest.starts_with("<!") {
            pos = at + rest.find('>')? + 1;
            continue;
        }
        if let Some(close) = rest.strip_prefix("</") {
            let end = close.find('>')?;
            let name = close[..end].trim();
            let frame = frames.pop()?;
            if frame.name != name {
                return None;
            }
            if !frame.has_child {
                let inner = text.get(frame.text_start..at)?;
                let trimmed = inner.trim();
                if !trimmed.contains('&') {
                    let lead = inner.len() - inner.trim_start().len();
                    let start = frame.text_start + lead;
                    if let Some(value) = value_of(trimmed) {
                        frames.push(frame);
                        out.push(Raw {
                            path: xml_path(&frames),
                            value,
                            span: start..start + trimmed.len(),
                        });
                        frames.pop();
                    } else if matches!(name, "key" | "Key")
                        && !trimmed.is_empty()
                        && trimmed.len() <= 64
                        && let Some(parent) = frames.last_mut()
                    {
                        parent.key = Some(trimmed.to_string());
                    }
                }
            }
            pos = at + 2 + end + 1;
            continue;
        }
        // A start tag.
        let end = tag_end(s, at + 1)?;
        let inner = text.get(at + 1..end)?;
        let self_closing = inner.ends_with('/');
        let inner = inner.strip_suffix('/').unwrap_or(inner);
        let name_len = inner
            .find(|c: char| c.is_whitespace())
            .unwrap_or(inner.len());
        let name = &inner[..name_len];
        if name.is_empty() {
            return None;
        }
        if frames.is_empty() {
            roots += 1;
            if roots > 1 {
                return None;
            }
        }
        if let Some(parent) = frames.last_mut() {
            parent.has_child = true;
        }
        frames.push(Frame {
            name: name.to_string(),
            key: None,
            text_start: end + 1,
            has_child: false,
        });
        attributes(
            text,
            at + 1 + name_len,
            at + 1 + inner.len(),
            &frames,
            &mut out,
        )?;
        if self_closing {
            frames.pop();
        }
        pos = end + 1;
    }
    if !frames.is_empty() || roots != 1 {
        return None;
    }
    Some(out)
}

/// Where the tag that starts at `from` ends (its `>`), skipping quotes.
fn tag_end(s: &[u8], from: usize) -> Option<usize> {
    let mut quote = None;
    for (i, &b) in s.iter().enumerate().skip(from) {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (Some(q), _) if b == q => quote = None,
            (None, b'>') => return Some(i),
            (None, b'<') => return None,
            _ => {}
        }
    }
    None
}

fn attributes(
    text: &str,
    from: usize,
    to: usize,
    frames: &[Frame],
    out: &mut Vec<Raw>,
) -> Option<()> {
    let s = text.as_bytes();
    let mut i = from;
    while i < to {
        while i < to && s[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= to {
            break;
        }
        let name_start = i;
        while i < to && s[i] != b'=' && !s[i].is_ascii_whitespace() {
            i += 1;
        }
        let name = text.get(name_start..i)?;
        while i < to && s[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= to || s[i] != b'=' {
            return None;
        }
        i += 1;
        while i < to && s[i].is_ascii_whitespace() {
            i += 1;
        }
        let quote = *s.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let value_start = i + 1;
        let value_end = value_start + text.get(value_start..to)?.find(quote as char)?;
        let value = text.get(value_start..value_end)?;
        if !name.starts_with("xmlns")
            && !name.contains(':')
            && let Some(parsed) = value_of(value)
        {
            out.push(Raw {
                path: format!("{}@{name}", xml_path(frames)),
                value: parsed,
                span: value_start..value_end,
            });
        }
        i = value_end + 1;
    }
    Some(())
}

// ---------- INI and key=value ----------

/// What the lines of a text look like.
pub struct Lines {
    pub raws: Vec<Raw>,
    pub sections: usize,
    pub pairs: usize,
    pub other: usize,
}

/// `[section]` and `key = value` (or `key: value`) lines.
pub fn lines(text: &str) -> Lines {
    let mut result = Lines {
        raws: Vec::new(),
        sections: 0,
        pairs: 0,
        other: 0,
    };
    let mut section = String::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let content = line.trim_end_matches(['\n', '\r']);
        let trimmed = content.trim();
        if trimmed.is_empty()
            || trimmed.starts_with(';')
            || trimmed.starts_with('#')
            || trimmed.starts_with("//")
        {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_string();
            result.sections += 1;
            continue;
        }
        let Some(sep) = content.find(['=', ':']) else {
            result.other += 1;
            continue;
        };
        let key = content[..sep].trim();
        if key.is_empty() || key.contains(['{', '}', '"', '<', '>']) {
            result.other += 1;
            continue;
        }
        result.pairs += 1;
        let after = &content[sep + 1..];
        let mut value = after.trim_start();
        let mut value_start = start + sep + 1 + (after.len() - value.len());
        // A comment after the value: `gold = 10 ; starting gold`.
        for mark in [" ;", " #", "\t;", "\t#"] {
            if let Some(cut) = value.find(mark) {
                value = &value[..cut];
            }
        }
        value = value.trim_end();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
            value_start += 1;
        }
        if let Some(parsed) = value_of(value) {
            let path = if section.is_empty() {
                key.to_string()
            } else {
                format!("{section}.{key}")
            };
            result.raws.push(Raw {
                path,
                value: parsed,
                span: value_start..value_start + value.len(),
            });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at<'a>(text: &'a str, raw: &Raw) -> &'a str {
        &text[raw.span.clone()]
    }

    #[test]
    fn values_are_read_like_games_write_them() {
        assert_eq!(value_of("250"), Some(FieldValue::Int(250)));
        assert_eq!(value_of("-3"), Some(FieldValue::Int(-3)));
        assert_eq!(value_of("1.5"), Some(FieldValue::Float(1.5)));
        assert_eq!(value_of("1e3"), Some(FieldValue::Float(1000.0)));
        assert_eq!(value_of("True"), Some(FieldValue::Bool(true)));
        assert_eq!(value_of("007"), None);
        assert_eq!(value_of("1.2.3"), None);
        assert_eq!(value_of("abc"), None);
        assert_eq!(value_of(""), None);
    }

    #[test]
    fn json_finds_numbers_switches_and_number_strings_with_spans() {
        let text = r#"{ "player": { "money": 1500, "xp": 12.5, "god": false, "name": "Ann" },
  "items": [ {"key": "Gold", "value": 30}, {"key": "Wood", "value": "7"} ], "big": 1e400 }"#;
        let raws = json(text);
        let paths: Vec<_> = raws.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "player.money",
                "player.xp",
                "player.god",
                "items[Gold].value",
                "items[Wood].value"
            ]
        );
        assert_eq!(at(text, &raws[0]), "1500");
        assert_eq!(at(text, &raws[1]), "12.5");
        assert_eq!(at(text, &raws[2]), "false");
        assert_eq!(at(text, &raws[4]), "7");
        assert_eq!(raws[4].value, FieldValue::Int(7));
    }

    #[test]
    fn json_arrays_number_their_elements() {
        let raws = json("[1, [2, 3], {\"a\": 4}]");
        let paths: Vec<_> = raws.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["[0]", "[1][0]", "[1][1]", "[2].a"]);
    }

    #[test]
    fn xml_finds_text_and_attributes() {
        let text = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- saved -->
<Save version="3" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <Money> 2500 </Money>
  <Name>Bob</Name>
  <Stats hp="80" speed='1.25'/>
  <Dict><item><key>Gold</key><value>9</value></item></Dict>
  <Note><![CDATA[1]]></Note>
</Save>"#;
        let raws = xml(text).unwrap();
        let paths: Vec<_> = raws.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "Save@version",
                "Save.Money",
                "Save.Stats@hp",
                "Save.Stats@speed",
                "Save.Dict.item[Gold].value"
            ]
        );
        assert_eq!(at(text, &raws[1]), "2500");
        assert_eq!(at(text, &raws[3]), "1.25");
        assert_eq!(at(text, &raws[4]), "9");
    }

    #[test]
    fn broken_xml_is_refused() {
        assert!(xml("<a><b>1</a></b>").is_none());
        assert!(xml("<a>1</a><b>2</b>").is_none());
        assert!(xml("<a>1").is_none());
    }

    #[test]
    fn lines_find_sections_pairs_and_comments() {
        let text = "; settings\r\n[Player]\r\nGold = 100 ; start\r\nName=Ann\r\nalive: true\r\n\r\n[World]\r\nday=\"12\"\r\n";
        let result = lines(text);
        assert_eq!(result.sections, 2);
        assert_eq!(result.pairs, 4);
        assert_eq!(result.other, 0);
        let paths: Vec<_> = result.raws.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["Player.Gold", "Player.alive", "World.day"]);
        assert_eq!(at(text, &result.raws[0]), "100");
        assert_eq!(at(text, &result.raws[1]), "true");
        assert_eq!(at(text, &result.raws[2]), "12");
    }
}

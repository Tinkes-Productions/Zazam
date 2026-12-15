//! Unity PlayerPrefs. On Windows a Unity game keeps them in the registry,
//! under `HKCU\Software\<company>\<product>`. Each value's name is the key
//! the game used plus `_h` and a hash (`Money_h2185423742`). Ints are
//! 4-byte DWORDs, floats are 8-byte doubles (also marked DWORD), and
//! strings are UTF-8 bytes ending in a NUL. Many games keep a whole JSON
//! save in one string; its values are listed as `Key:path`.

use serde::{Deserialize, Serialize};

use crate::format::{self, Document, Edit, Field, FieldValue};
use crate::scan;
use crate::{Result, SaveError};

pub const REG_BINARY: u32 = 3;
pub const REG_DWORD: u32 = 4;

/// One registry value, exactly as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawPref {
    pub name: String,
    pub kind: u32,
    pub data: Vec<u8>,
}

/// `HKCU\Software\<company>\<product>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub company: String,
    pub product: String,
}

const PREFIX: &str = "HKCU\\Software\\";

impl Key {
    pub fn new(company: &str, product: &str) -> Result<Key> {
        let ok = |s: &str| !s.is_empty() && !s.contains(['\\', '/']) && s != "..";
        if !ok(company) || !ok(product) {
            return Err(SaveError::Registry(
                "That is not a Unity company and product name.".into(),
            ));
        }
        Ok(Key {
            company: company.into(),
            product: product.into(),
        })
    }

    pub fn parse(text: &str) -> Result<Key> {
        let rest = text
            .strip_prefix(PREFIX)
            .ok_or_else(|| SaveError::Registry("That is not a PlayerPrefs key.".into()))?;
        let (company, product) = rest
            .split_once('\\')
            .ok_or_else(|| SaveError::Registry("That is not a PlayerPrefs key.".into()))?;
        Key::new(company, product)
    }

    pub fn subkey(&self) -> String {
        format!("Software\\{}\\{}", self.company, self.product)
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{PREFIX}{}\\{}", self.company, self.product)
    }
}

/// `Money_h2185423742` → `Money`.
pub fn key_name(value_name: &str) -> &str {
    match value_name.rfind("_h") {
        Some(at)
            if at > 0
                && value_name.len() > at + 2
                && value_name[at + 2..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            &value_name[..at]
        }
        _ => value_name,
    }
}

/// What a value holds.
#[derive(Clone, Debug, PartialEq)]
enum Content {
    Int,
    Double,
    /// A string that is itself a number.
    NumberText,
    /// A string with a save inside, and which of its values this is.
    Inner {
        field: usize,
    },
}

#[derive(Clone, Debug)]
struct Slot {
    raw: usize,
    content: Content,
}

/// A game's PlayerPrefs, read.
#[derive(Clone, Debug)]
pub struct Prefs {
    pub key: Key,
    pub raw: Vec<RawPref>,
    pub fields: Vec<Field>,
    slots: Vec<Slot>,
    /// Saves inside strings, by raw index.
    inner: Vec<(usize, Document)>,
}

fn text_of(data: &[u8]) -> Option<&str> {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    std::str::from_utf8(&data[..end]).ok()
}

impl Prefs {
    pub fn from_raw(key: Key, raw: Vec<RawPref>) -> Prefs {
        let mut prefs = Prefs {
            key,
            raw: Vec::new(),
            fields: Vec::new(),
            slots: Vec::new(),
            inner: Vec::new(),
        };
        let mut sorted = raw;
        sorted.sort_by(|a, b| {
            key_name(&a.name)
                .to_lowercase()
                .cmp(&key_name(&b.name).to_lowercase())
        });
        for (i, pref) in sorted.iter().enumerate() {
            let name = key_name(&pref.name).to_string();
            let mut push = |path: String, value: FieldValue, content: Content| {
                let index = prefs.fields.len();
                prefs.fields.push(format::field(index, path, value));
                prefs.slots.push(Slot { raw: i, content });
            };
            match (pref.kind, pref.data.len()) {
                (REG_DWORD, 4) => {
                    let n = i32::from_le_bytes([
                        pref.data[0],
                        pref.data[1],
                        pref.data[2],
                        pref.data[3],
                    ]);
                    push(name, FieldValue::Int(n.into()), Content::Int);
                }
                (REG_DWORD, 8) => {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&pref.data);
                    let x = f64::from_le_bytes(b);
                    if x.is_finite() {
                        push(name, FieldValue::Float(x), Content::Double);
                    }
                }
                (REG_BINARY, _) => {
                    let Some(text) = text_of(&pref.data) else {
                        continue;
                    };
                    if let Some(value @ (FieldValue::Int(_) | FieldValue::Float(_))) =
                        scan::value_of(text.trim())
                        && text.trim() == text
                    {
                        push(name, value, Content::NumberText);
                    } else if text.len() > 2
                        && let Ok(doc) = format::parse(text.as_bytes(), None)
                        && !doc.fields.is_empty()
                    {
                        for f in &doc.fields {
                            push(
                                format!("{name}:{}", f.path),
                                f.value,
                                Content::Inner { field: f.index },
                            );
                        }
                        prefs.inner.push((i, doc));
                    }
                }
                _ => {}
            }
        }
        prefs.raw = sorted;
        prefs
    }

    /// The registry values to write for these changes.
    pub fn apply(&self, edits: &[Edit]) -> Result<Vec<RawPref>> {
        if edits.is_empty() {
            return Err(SaveError::BadEdit("Nothing to change.".into()));
        }
        let mut out: Vec<RawPref> = Vec::new();
        let mut inner_edits: Vec<(usize, Vec<Edit>)> = Vec::new();
        for edit in edits {
            let field = self
                .fields
                .get(edit.index)
                .filter(|f| f.path == edit.path)
                .ok_or(SaveError::Changed)?;
            let slot = &self.slots[edit.index];
            let mut pref = self.raw[slot.raw].clone();
            match (&slot.content, edit.value) {
                (Content::Int, FieldValue::Int(n)) => {
                    let n = i32::try_from(n).map_err(|_| {
                        SaveError::BadEdit(format!(
                            "{} holds numbers from {} to {}.",
                            field.label,
                            i32::MIN,
                            i32::MAX
                        ))
                    })?;
                    pref.data = n.to_le_bytes().to_vec();
                }
                (Content::Double, FieldValue::Float(x)) if x.is_finite() => {
                    pref.data = x.to_le_bytes().to_vec();
                }
                (Content::Double, FieldValue::Int(n)) => {
                    pref.data = (n as f64).to_le_bytes().to_vec();
                }
                (Content::NumberText, FieldValue::Int(n)) => {
                    pref.data = format!("{n}\0").into_bytes();
                }
                (Content::NumberText, FieldValue::Float(x)) if x.is_finite() => {
                    pref.data = format!("{x:?}\0").into_bytes();
                }
                (Content::Inner { field }, value) => {
                    let inner = Edit {
                        index: *field,
                        path: edit.path.split_once(':').map_or("", |(_, p)| p).to_string(),
                        value,
                    };
                    match inner_edits.iter_mut().find(|(raw, _)| *raw == slot.raw) {
                        Some((_, list)) => list.push(inner),
                        None => inner_edits.push((slot.raw, vec![inner])),
                    }
                    continue;
                }
                _ => {
                    return Err(SaveError::BadEdit(format!(
                        "{} must be a whole number.",
                        field.label
                    )));
                }
            }
            out.push(pref);
        }
        for (raw, list) in inner_edits {
            let doc = self
                .inner
                .iter()
                .find(|(i, _)| *i == raw)
                .map(|(_, d)| d)
                .ok_or(SaveError::Changed)?;
            let mut bytes = doc.apply(&list)?;
            bytes.push(0);
            let mut pref = self.raw[raw].clone();
            pref.data = bytes;
            out.push(pref);
        }
        Ok(out)
    }
}

#[cfg(windows)]
mod registry {
    use windows::Win32::Foundation::ERROR_NO_MORE_ITEMS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SAM_FLAGS, REG_VALUE_TYPE,
        RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegSetValueExW,
    };
    use windows::core::{HSTRING, PCWSTR};

    use super::{Key, RawPref};
    use crate::{Result, SaveError};

    struct Open(HKEY);

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: the key was opened by RegOpenKeyExW and is closed once.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    fn open(key: &Key, access: REG_SAM_FLAGS) -> Result<Option<Open>> {
        let subkey = HSTRING::from(key.subkey());
        let mut handle = HKEY::default();
        // SAFETY: valid strings and an out pointer for the call.
        let result = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                None,
                access,
                &mut handle,
            )
        };
        if result.is_err() {
            return Ok(None);
        }
        Ok(Some(Open(handle)))
    }

    pub fn read(key: &Key) -> Result<Vec<RawPref>> {
        let Some(open) = open(key, KEY_QUERY_VALUE)? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        let mut index = 0u32;
        loop {
            let mut name = vec![0u16; 16_384];
            let mut name_len = name.len() as u32;
            let mut kind = 0u32;
            let mut data = vec![0u8; 1 << 20];
            let mut data_len = data.len() as u32;
            // SAFETY: buffers and their sizes are valid for the call.
            let result = unsafe {
                RegEnumValueW(
                    open.0,
                    index,
                    Some(windows::core::PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }
            index += 1;
            if result.is_err() {
                // Too big or unreadable: leave it alone.
                continue;
            }
            name.truncate(name_len as usize);
            data.truncate(data_len as usize);
            out.push(RawPref {
                name: String::from_utf16_lossy(&name),
                kind,
                data,
            });
        }
        Ok(out)
    }

    pub fn write(key: &Key, prefs: &[RawPref]) -> Result<()> {
        let open = open(key, KEY_SET_VALUE)?.ok_or_else(|| {
            SaveError::Registry(format!("Zazam could not open {key} to change it."))
        })?;
        for pref in prefs {
            let name = HSTRING::from(pref.name.as_str());
            // SAFETY: valid strings and data for the call.
            let result = unsafe {
                RegSetValueExW(
                    open.0,
                    PCWSTR(name.as_ptr()),
                    None,
                    REG_VALUE_TYPE(pref.kind),
                    Some(&pref.data),
                )
            };
            if result.is_err() {
                return Err(SaveError::Registry(format!(
                    "Zazam could not change {} in {key}.",
                    pref.name
                )));
            }
        }
        Ok(())
    }
}

/// The game's PlayerPrefs as they are in the registry now. Empty when the
/// game has none.
pub fn read(key: &Key) -> Result<Vec<RawPref>> {
    #[cfg(windows)]
    {
        registry::read(key)
    }
    #[cfg(not(windows))]
    {
        let _ = key;
        Ok(Vec::new())
    }
}

/// Writes these values into the game's PlayerPrefs.
pub fn write(key: &Key, prefs: &[RawPref]) -> Result<()> {
    #[cfg(windows)]
    {
        registry::write(key, prefs)
    }
    #[cfg(not(windows))]
    {
        let _ = (key, prefs);
        Err(SaveError::Registry(
            "PlayerPrefs are only in the Windows registry.".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(name: &str, kind: u32, data: &[u8]) -> RawPref {
        RawPref {
            name: name.into(),
            kind,
            data: data.to_vec(),
        }
    }

    fn sample() -> Prefs {
        Prefs::from_raw(
            Key::new("Acme", "Cool").unwrap(),
            vec![
                raw("Money_h2185423742", REG_DWORD, &250i32.to_le_bytes()),
                raw("Speed_h1", REG_DWORD, &1.5f64.to_le_bytes()),
                raw("Name_h5", REG_BINARY, b"Ann\0"),
                raw("Gems_h7", REG_BINARY, b"40\0"),
                raw("Save_h9", REG_BINARY, b"{\"xp\": 10, \"gold\": 3}\0"),
                raw("unity.cloud_userid_h3", REG_BINARY, b"abc\0"),
            ],
        )
    }

    #[test]
    fn names_lose_their_hash() {
        assert_eq!(key_name("Money_h2185423742"), "Money");
        assert_eq!(key_name("high_hopes"), "high_hopes");
        assert_eq!(key_name("_h12"), "_h12");
        assert_eq!(
            Key::parse("HKCU\\Software\\Acme\\Cool").unwrap(),
            Key::new("Acme", "Cool").unwrap()
        );
        assert!(Key::parse("HKLM\\Software\\Acme\\Cool").is_err());
        assert!(Key::new("Acme", "..").is_err());
    }

    #[test]
    fn reads_ints_doubles_number_strings_and_saves_in_strings() {
        let prefs = sample();
        let paths: Vec<_> = prefs.fields.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["Gems", "Money", "Save:xp", "Save:gold", "Speed"]);
        assert_eq!(prefs.fields[1].value, FieldValue::Int(250));
        assert_eq!(prefs.fields[1].kind, Some("money"));
        assert_eq!(prefs.fields[4].value, FieldValue::Float(1.5));
        assert_eq!(prefs.fields[2].kind, Some("xp"));
    }

    #[test]
    fn changes_keep_each_value_s_registry_type() {
        let prefs = sample();
        let edit = |i: usize, value| Edit {
            index: i,
            path: prefs.fields[i].path.clone(),
            value,
        };
        let out = prefs
            .apply(&[
                edit(1, FieldValue::Int(99_999)),
                edit(4, FieldValue::Int(3)),
                edit(0, FieldValue::Int(500)),
                edit(3, FieldValue::Int(1000)),
            ])
            .unwrap();
        assert_eq!(
            out[0],
            raw("Money_h2185423742", REG_DWORD, &99_999i32.to_le_bytes())
        );
        assert_eq!(out[1], raw("Speed_h1", REG_DWORD, &3.0f64.to_le_bytes()));
        assert_eq!(out[2], raw("Gems_h7", REG_BINARY, b"500\0"));
        assert_eq!(
            out[3],
            raw("Save_h9", REG_BINARY, b"{\"xp\": 10, \"gold\": 1000}\0")
        );

        assert!(prefs.apply(&[edit(1, FieldValue::Int(1 << 40))]).is_err());
        assert!(prefs.apply(&[edit(1, FieldValue::Float(0.5))]).is_err());
    }
}

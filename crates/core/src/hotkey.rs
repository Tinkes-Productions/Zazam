//! Hotkeys as mod files write them: `F1`, `Ctrl+F2`, `Ctrl+Shift+Num1`,
//! `Mouse4`. A key to hold may also be a modifier alone: `Shift`.

use std::fmt;
use std::str::FromStr;

use crate::{Error, Result};

/// The key itself, without modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// F1 to F24.
    F(u8),
    /// A to Z.
    Letter(char),
    /// 0 to 9 on the main keyboard.
    Digit(u8),
    /// 0 to 9 on the number pad.
    Numpad(u8),
    /// The mouse's side buttons, 4 (back) and 5 (forward).
    Mouse(u8),
    /// A modifier alone, as a key to hold (sprint with Shift).
    Shift,
    Ctrl,
    Alt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl Hotkey {
    /// The Windows virtual-key code, for `RegisterHotKey`.
    pub fn virtual_key(&self) -> u32 {
        match self.key {
            // VK_F1 is 0x70, and F1 to F24 follow in order.
            Key::F(n) => 0x6F + u32::from(n),
            // Letters and digits use their ASCII codes.
            Key::Letter(c) => c as u32,
            Key::Digit(d) => 0x30 + u32::from(d),
            // VK_NUMPAD0 is 0x60.
            Key::Numpad(d) => 0x60 + u32::from(d),
            // VK_XBUTTON1 is 0x05, VK_XBUTTON2 0x06.
            Key::Mouse(n) => u32::from(n) + 1,
            Key::Shift => 0x10,
            Key::Ctrl => 0x11,
            Key::Alt => 0x12,
        }
    }

    /// A modifier alone (`Shift`): fine to hold, but as an on/off key it
    /// would switch the cheat every time the player sprints.
    pub fn is_modifier_only(&self) -> bool {
        matches!(self.key, Key::Shift | Key::Ctrl | Key::Alt)
    }

    /// How many modifiers must be down with the key. Of two hotkeys on the
    /// same key, the one with more wins: Ctrl+F1 is not also F1.
    pub fn modifier_count(&self) -> usize {
        usize::from(self.ctrl) + usize::from(self.alt) + usize::from(self.shift)
    }
}

impl FromStr for Hotkey {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let invalid = || Error::InvalidHotkey {
            text: text.to_string(),
        };
        let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let key = parts.pop().ok_or_else(invalid)?;
        let mut hotkey = Hotkey {
            ctrl: false,
            alt: false,
            shift: false,
            key: parse_key(key).ok_or_else(invalid)?,
        };
        // A modifier alone is its own flag's key: no flag for it.
        let own = match hotkey.key {
            Key::Shift => Some("shift"),
            Key::Ctrl => Some("ctrl"),
            Key::Alt => Some("alt"),
            _ => None,
        };
        for part in parts {
            if own.is_some_and(|own| part.eq_ignore_ascii_case(own)) {
                return Err(invalid());
            }
            let slot = match part.to_ascii_lowercase().as_str() {
                "ctrl" => &mut hotkey.ctrl,
                "alt" => &mut hotkey.alt,
                "shift" => &mut hotkey.shift,
                _ => return Err(invalid()),
            };
            // Ctrl+Ctrl+F1 is a typo, not a hotkey.
            if *slot {
                return Err(invalid());
            }
            *slot = true;
        }
        Ok(hotkey)
    }
}

fn parse_key(text: &str) -> Option<Key> {
    let upper = text.to_ascii_uppercase();
    match upper.as_str() {
        "SHIFT" => return Some(Key::Shift),
        "CTRL" => return Some(Key::Ctrl),
        "ALT" => return Some(Key::Alt),
        "MOUSE4" => return Some(Key::Mouse(4)),
        "MOUSE5" => return Some(Key::Mouse(5)),
        _ => {}
    }
    if let Some(rest) = upper.strip_prefix("NUM") {
        let d: u8 = rest.parse().ok()?;
        return (rest.len() == 1 && d <= 9).then_some(Key::Numpad(d));
    }
    if upper.len() > 1
        && let Some(rest) = upper.strip_prefix('F')
    {
        let n: u8 = rest.parse().ok()?;
        return (rest.chars().all(|c| c.is_ascii_digit()) && (1..=24).contains(&n))
            .then_some(Key::F(n));
    }
    let mut chars = upper.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_uppercase() => Some(Key::Letter(c)),
        (Some(c), None) if c.is_ascii_digit() => Some(Key::Digit(c as u8 - b'0')),
        _ => None,
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if on {
                f.write_str(name)?;
            }
        }
        match self.key {
            Key::F(n) => write!(f, "F{n}"),
            Key::Letter(c) => write!(f, "{c}"),
            Key::Digit(d) => write!(f, "{d}"),
            Key::Numpad(d) => write!(f, "Num{d}"),
            Key::Mouse(n) => write!(f, "Mouse{n}"),
            Key::Shift => f.write_str("Shift"),
            Key::Ctrl => f.write_str("Ctrl"),
            Key::Alt => f.write_str("Alt"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalizes() {
        let h: Hotkey = "shift+ctrl+f12".parse().unwrap();
        assert!(h.ctrl && h.shift && !h.alt);
        assert_eq!(h.key, Key::F(12));
        assert_eq!(h.to_string(), "Ctrl+Shift+F12");
        assert_eq!("Num7".parse::<Hotkey>().unwrap().key, Key::Numpad(7));
        assert_eq!("q".parse::<Hotkey>().unwrap().key, Key::Letter('Q'));
        assert_eq!("5".parse::<Hotkey>().unwrap().key, Key::Digit(5));
        // "F" alone is the letter F.
        assert_eq!("F".parse::<Hotkey>().unwrap().key, Key::Letter('F'));
        let side = "mouse4".parse::<Hotkey>().unwrap();
        assert_eq!(
            (side.key, side.to_string()),
            (Key::Mouse(4), "Mouse4".to_string())
        );
        let shift = "Shift".parse::<Hotkey>().unwrap();
        assert!(shift.is_modifier_only() && !shift.shift);
        assert_eq!(shift.to_string(), "Shift");
        assert_eq!(
            "Ctrl+Shift".parse::<Hotkey>().unwrap().to_string(),
            "Ctrl+Shift"
        );
        assert_eq!("Ctrl+Alt+F1".parse::<Hotkey>().unwrap().modifier_count(), 2);
    }

    #[test]
    fn virtual_keys_match_windows() {
        assert_eq!("F1".parse::<Hotkey>().unwrap().virtual_key(), 0x70);
        assert_eq!("F24".parse::<Hotkey>().unwrap().virtual_key(), 0x87);
        assert_eq!("A".parse::<Hotkey>().unwrap().virtual_key(), 0x41);
        assert_eq!("0".parse::<Hotkey>().unwrap().virtual_key(), 0x30);
        assert_eq!("Num0".parse::<Hotkey>().unwrap().virtual_key(), 0x60);
        assert_eq!("Mouse4".parse::<Hotkey>().unwrap().virtual_key(), 0x05);
        assert_eq!("Mouse5".parse::<Hotkey>().unwrap().virtual_key(), 0x06);
        assert_eq!("Shift".parse::<Hotkey>().unwrap().virtual_key(), 0x10);
    }

    #[test]
    fn rejects_bad_hotkeys() {
        for text in [
            "",
            "F0",
            "F25",
            "Ctrl+",
            "Ctrl+Ctrl+F1",
            "Win+F1",
            "Num10",
            "AB",
            "F1+Ctrl",
            "+F1",
            "Shift+Shift",
            "Mouse3",
            "Mouse",
        ] {
            assert!(text.parse::<Hotkey>().is_err(), "{text}");
        }
    }
}

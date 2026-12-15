//! Value types Zazam can read and write, and their byte encoding.

use std::fmt;
use std::str::FromStr;

use crate::{Error, Result};

/// A value type in memory. All are little-endian, as on x64.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueType {
    U8,
    I32,
    I64,
    F32,
    F64,
}

impl ValueType {
    /// Size of the value in bytes.
    pub fn size(self) -> usize {
        match self {
            ValueType::U8 => 1,
            ValueType::I32 | ValueType::F32 => 4,
            ValueType::I64 | ValueType::F64 => 8,
        }
    }

    /// Parses text (for example `"100"` or `"2.5"`) into the bytes to write.
    /// Floats must be finite: writing NaN or infinity into a game is asking for trouble.
    pub fn encode(self, text: &str) -> Result<Vec<u8>> {
        let text = text.trim();
        let invalid = || Error::InvalidValue {
            text: text.to_string(),
            ty: self,
        };
        let bytes = match self {
            ValueType::U8 => text
                .parse::<u8>()
                .map_err(|_| invalid())?
                .to_le_bytes()
                .to_vec(),
            ValueType::I32 => text
                .parse::<i32>()
                .map_err(|_| invalid())?
                .to_le_bytes()
                .to_vec(),
            ValueType::I64 => text
                .parse::<i64>()
                .map_err(|_| invalid())?
                .to_le_bytes()
                .to_vec(),
            ValueType::F32 => {
                let v = text.parse::<f32>().map_err(|_| invalid())?;
                if !v.is_finite() {
                    return Err(invalid());
                }
                v.to_le_bytes().to_vec()
            }
            ValueType::F64 => {
                let v = text.parse::<f64>().map_err(|_| invalid())?;
                if !v.is_finite() {
                    return Err(invalid());
                }
                v.to_le_bytes().to_vec()
            }
        };
        Ok(bytes)
    }

    /// Formats bytes read from memory. `None` if `bytes` has the wrong length.
    pub fn decode(self, bytes: &[u8]) -> Option<String> {
        let text = match self {
            ValueType::U8 => u8::from_le_bytes(bytes.try_into().ok()?).to_string(),
            ValueType::I32 => i32::from_le_bytes(bytes.try_into().ok()?).to_string(),
            ValueType::I64 => i64::from_le_bytes(bytes.try_into().ok()?).to_string(),
            ValueType::F32 => f32::from_le_bytes(bytes.try_into().ok()?).to_string(),
            ValueType::F64 => f64::from_le_bytes(bytes.try_into().ok()?).to_string(),
        };
        Some(text)
    }
}

impl fmt::Display for ValueType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            ValueType::U8 => "u8",
            ValueType::I32 => "i32",
            ValueType::I64 => "i64",
            ValueType::F32 => "f32",
            ValueType::F64 => "f64",
        };
        f.write_str(name)
    }
}

impl FromStr for ValueType {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "u8" | "byte" => Ok(ValueType::U8),
            "i32" | "int" => Ok(ValueType::I32),
            "i64" | "long" => Ok(ValueType::I64),
            "f32" | "float" => Ok(ValueType::F32),
            "f64" | "double" => Ok(ValueType::F64),
            _ => Err(Error::UnknownValueType {
                name: s.to_string(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for (ty, text) in [
            (ValueType::U8, "255"),
            (ValueType::I32, "-123"),
            (ValueType::I64, "9000000000"),
            (ValueType::F32, "2.5"),
            (ValueType::F64, "-0.125"),
        ] {
            let bytes = ty.encode(text).unwrap();
            assert_eq!(bytes.len(), ty.size());
            assert_eq!(ty.decode(&bytes).unwrap(), text);
        }
    }

    #[test]
    fn little_endian() {
        assert_eq!(ValueType::I32.encode("100").unwrap(), [100, 0, 0, 0]);
    }

    #[test]
    fn rejects_bad_values() {
        assert!(ValueType::U8.encode("256").is_err());
        assert!(ValueType::I32.encode("abc").is_err());
        assert!(ValueType::I32.encode("1.5").is_err());
        assert!(ValueType::F32.encode("NaN").is_err());
        assert!(ValueType::F64.encode("inf").is_err());
    }

    #[test]
    fn decode_needs_right_length() {
        assert!(ValueType::I32.decode(&[1, 2]).is_none());
    }

    #[test]
    fn type_names() {
        assert_eq!("i32".parse::<ValueType>().unwrap(), ValueType::I32);
        assert_eq!("Float".parse::<ValueType>().unwrap(), ValueType::F32);
        assert!("i16".parse::<ValueType>().is_err());
    }
}

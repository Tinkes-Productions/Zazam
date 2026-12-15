//! Guided searches: finding a kind of value (ammo, money, a detection meter,
//! run speed) in any game by playing, for games whose values have no names
//! Zazam can read (GTA, Far Cry, Frostbite games and other own engines).
//!
//! A guide says what to do in the game, step by step: "type how many bullets
//! you have", "shoot once and type the new number", or "run and press the
//! Next key while running". Each answer narrows a memory search down (see
//! [`crate::search`]) until a few places are left to try. The guides
//! themselves are in `data/value-kinds.json`, next to the kinds of values
//! they find, so they are the same for every game.
//!
//! Numbers are searched as several types at once (a game may keep ammo as a
//! whole number or as a float), and each type is dropped when nothing of it
//! is left.

use serde::{Deserialize, Serialize};

use crate::memory::MemorySource;
use crate::search::{self, Filter, Search, ValueQuery};
use crate::value::ValueType;
use crate::{Error, Result};

/// Places shown to try once a search is down to this many.
pub const FEW: usize = 24;

/// A guided search from the kinds file.
#[derive(Clone, Debug, Deserialize)]
pub struct Guide {
    pub id: String,
    pub label: String,
    /// The kind of value it finds, like `ammo`; `other` for any number.
    pub kind: String,
    pub start: Start,
    /// Value types to search, like `i32` and `f32`.
    pub types: Vec<String>,
    /// What to do before the first search.
    pub first: String,
    /// What to do next, round after round.
    pub steps: Vec<Step>,
    /// What a found value becomes.
    #[serde(rename = "use")]
    pub use_as: UseAs,
    #[serde(default)]
    pub tip: Option<String>,
}

/// How a guided search starts.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Start {
    /// The game shows the number: the user types it.
    Number,
    /// Only a bar or nothing at all: all memory is remembered, and later
    /// rounds keep what changed the right way.
    Unknown,
}

/// One thing to do in the game.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Step {
    pub say: String,
    pub expect: Expect,
}

/// What the user tells Zazam after a step.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Expect {
    /// The new number, typed.
    Number,
    Up,
    Down,
    Same,
    Changed,
}

/// What a found value becomes.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UseAs {
    /// Keep it at a value (full ammo, full health).
    Freeze,
    /// Keep it at 0 (detection).
    Zero,
    /// Pick a number (speed).
    Slider,
    /// Write a number once (money).
    Set,
}

/// The user's answer to a step.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Number(String),
    Up,
    Down,
    Same,
    Changed,
}

/// A place in memory a guided search left, with its value now.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub address: usize,
    /// `i32`, `f32` and so on.
    pub value_type: String,
    pub value: f64,
}

/// A guided search in progress.
#[derive(Debug)]
pub struct GuidedSearch {
    guide: Guide,
    searches: Vec<Search>,
    /// Rounds done after the first.
    rounds: usize,
}

/// `i32` for [`ValueType::I32`] and so on.
pub fn type_name(ty: ValueType) -> &'static str {
    match ty {
        ValueType::U8 => "u8",
        ValueType::I32 => "i32",
        ValueType::I64 => "i64",
        ValueType::F32 => "f32",
        ValueType::F64 => "f64",
    }
}

fn parse_type(name: &str) -> Result<ValueType> {
    Ok(match name {
        "u8" => ValueType::U8,
        "i32" => ValueType::I32,
        "i64" => ValueType::I64,
        "f32" => ValueType::F32,
        "f64" => ValueType::F64,
        _ => {
            return Err(Error::UnknownValueType {
                name: name.to_string(),
            });
        }
    })
}

fn guided(reason: &str) -> Error {
    Error::Guided {
        reason: reason.to_string(),
    }
}

/// A number typed by a person: spaces and a decimal comma are fine.
fn clean_number(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{a0}')
        .map(|c| if c == ',' { '.' } else { c })
        .collect()
}

impl GuidedSearch {
    /// The first search. A guide that starts from a number needs it.
    pub fn start(source: &impl MemorySource, guide: &Guide, number: Option<&str>) -> Result<Self> {
        let types = guide
            .types
            .iter()
            .map(|t| parse_type(t))
            .collect::<Result<Vec<_>>>()?;
        let mut searches = Vec::new();
        match guide.start {
            Start::Number => {
                let text = clean_number(number.unwrap_or_default());
                if text.is_empty() {
                    return Err(guided("Type the number the game shows first."));
                }
                for ty in types {
                    // "87.5" is no whole number: that type is left out.
                    let Ok(query) = ValueQuery::parse(ty, &text) else {
                        continue;
                    };
                    searches.push(Search::Results(search::first_scan(source, &query)?));
                }
                if searches.is_empty() {
                    return Err(guided(&format!(
                        "{text} is not a number Zazam can look for."
                    )));
                }
            }
            Start::Unknown => {
                for ty in types {
                    searches.push(Search::Snapshot(search::snapshot(source, ty)?));
                }
            }
        }
        let mut s = Self {
            guide: guide.clone(),
            searches,
            rounds: 0,
        };
        s.drop_empty();
        Ok(s)
    }

    pub fn guide(&self) -> &Guide {
        &self.guide
    }

    /// What to do now.
    pub fn step(&self) -> &Step {
        &self.guide.steps[self.rounds % self.guide.steps.len()]
    }

    /// Rounds done after the first search.
    pub fn rounds(&self) -> usize {
        self.rounds
    }

    /// Places still possible.
    pub fn candidates(&self) -> usize {
        self.searches.iter().map(Search::candidates).sum()
    }

    /// One more round with the user's answer.
    pub fn next(&mut self, source: &impl MemorySource, answer: &Answer) -> Result<()> {
        let mut next = Vec::new();
        for previous in std::mem::take(&mut self.searches) {
            let filter = match answer {
                Answer::Number(text) => {
                    let text = clean_number(text);
                    match ValueQuery::parse(previous.ty(), &text) {
                        Ok(query) => Filter::Equals(query),
                        // A whole-number search can't be 12.5: it is over.
                        Err(_) if !text.is_empty() => continue,
                        Err(_) => {
                            self.searches = vec![previous];
                            return Err(guided("Type the number the game shows now."));
                        }
                    }
                }
                Answer::Up => Filter::Increased,
                Answer::Down => Filter::Decreased,
                Answer::Same => Filter::Unchanged,
                Answer::Changed => Filter::Changed,
            };
            next.push(search::next_search(source, previous, &filter));
        }
        self.searches = next;
        self.drop_empty();
        self.rounds += 1;
        Ok(())
    }

    /// Keeps one empty search, so "nothing left" can be shown, but drops
    /// the types that ran out while another type still has places.
    fn drop_empty(&mut self) {
        if self.searches.iter().any(|s| s.candidates() > 0) {
            self.searches.retain(|s| s.candidates() > 0);
        } else {
            self.searches.truncate(1);
        }
    }

    /// The places left with their values now, once there are at most
    /// `max`; empty while there are more.
    pub fn hits(&self, source: &impl MemorySource, max: usize) -> Vec<Hit> {
        if self.candidates() > max {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for s in &self.searches {
            let Search::Results(results) = s else {
                continue;
            };
            let ty = results.ty();
            for (address, _) in results.iter() {
                let mut buf = vec![0u8; ty.size()];
                if source.read_into(address, &mut buf).is_err() {
                    continue;
                }
                let Some(value) = ty.decode(&buf).and_then(|t| t.parse::<f64>().ok()) else {
                    continue;
                };
                hits.push(Hit {
                    address,
                    value_type: type_name(ty).to_string(),
                    value,
                });
            }
        }
        hits
    }
}

/// `ty` from its name in a [`Hit`].
pub fn hit_type(name: &str) -> Result<ValueType> {
    parse_type(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Region, RegionKind};
    use crate::value_names::taxonomy;
    use std::sync::Mutex;

    struct Fake(Mutex<Vec<u8>>);
    const BASE: usize = 0x10000;

    impl Fake {
        fn new() -> Self {
            Self(Mutex::new(vec![0u8; 0x1000]))
        }
        fn set(&self, at: usize, bytes: &[u8]) {
            self.0.lock().unwrap()[at - BASE..at - BASE + bytes.len()].copy_from_slice(bytes);
        }
    }

    impl MemorySource for Fake {
        fn regions(&self) -> Result<Vec<Region>> {
            Ok(vec![Region {
                base: BASE,
                size: 0x1000,
                writable: true,
                executable: false,
                kind: RegionKind::Private,
            }])
        }
        fn read_into(&self, addr: usize, buf: &mut [u8]) -> Result<()> {
            let data = self.0.lock().unwrap();
            let at = addr - BASE;
            buf.copy_from_slice(&data[at..at + buf.len()]);
            Ok(())
        }
    }

    #[test]
    fn ammo_is_found_by_shooting() {
        let memory = Fake::new();
        let guide = taxonomy().guide("ammo").unwrap();
        // The magazine, and two other 30s that change differently.
        memory.set(BASE + 0x100, &30i32.to_le_bytes());
        memory.set(BASE + 0x200, &30i32.to_le_bytes());
        memory.set(BASE + 0x300, &30.0f32.to_le_bytes());
        let mut search = GuidedSearch::start(&memory, guide, Some(" 30 ")).unwrap();
        assert_eq!(search.candidates(), 3);
        assert_eq!(search.step().expect, Expect::Number);

        memory.set(BASE + 0x100, &29i32.to_le_bytes());
        memory.set(BASE + 0x300, &29.0f32.to_le_bytes());
        search.next(&memory, &Answer::Number("29".into())).unwrap();
        assert_eq!(search.candidates(), 2);

        memory.set(BASE + 0x100, &30i32.to_le_bytes());
        memory.set(BASE + 0x300, &12.0f32.to_le_bytes());
        search.next(&memory, &Answer::Number("30".into())).unwrap();
        let hits = search.hits(&memory, FEW);
        assert_eq!(
            hits,
            [Hit {
                address: BASE + 0x100,
                value_type: "i32".into(),
                value: 30.0
            }]
        );
    }

    #[test]
    fn a_meter_is_found_without_a_number() {
        let memory = Fake::new();
        let guide = taxonomy().guide("detection").unwrap();
        memory.set(BASE + 0x40, &0.0f32.to_le_bytes());
        memory.set(BASE + 0x80, &5.0f32.to_le_bytes());
        let mut search = GuidedSearch::start(&memory, guide, None).unwrap();
        assert!(search.candidates() > FEW);
        search.next(&memory, &Answer::Same).unwrap();
        memory.set(BASE + 0x40, &0.4f32.to_le_bytes());
        memory.set(BASE + 0x80, &6.0f32.to_le_bytes());
        search.next(&memory, &Answer::Up).unwrap();
        assert_eq!(search.candidates(), 2);
        memory.set(BASE + 0x40, &0.1f32.to_le_bytes());
        search.next(&memory, &Answer::Down).unwrap();
        let hits = search.hits(&memory, FEW);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].address, BASE + 0x40);
    }

    #[test]
    fn typed_numbers_are_forgiving() {
        let memory = Fake::new();
        memory.set(BASE + 0x10, &12.5f32.to_le_bytes());
        let guide = taxonomy().guide("number").unwrap();
        // 12,5 is not a whole number, so only the float search runs.
        let search = GuidedSearch::start(&memory, guide, Some("12,5")).unwrap();
        assert_eq!(search.candidates(), 1);
        assert!(GuidedSearch::start(&memory, guide, Some("")).is_err());
        assert!(GuidedSearch::start(&memory, guide, Some("lots")).is_err());
    }
}

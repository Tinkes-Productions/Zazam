//! Names the values in a save that look worth changing, from their names
//! alone: `playerMoney`, `m_Cash`, `XP`, `skill_points`, `[Gold].value`.

use crate::format::FieldValue;

/// Kinds of values, the words that name them, and whether a switch
/// (true/false) can be one.
const KINDS: &[(&str, &[&str])] = &[
    (
        "money",
        &[
            "money", "cash", "coin", "coins", "gold", "credit", "credits", "currency", "funds",
            "dollar", "dollars", "bucks", "gem", "gems", "diamond", "diamonds", "wallet",
            "balance", "bank", "silver", "euro", "euros", "cents", "souls", "tokens",
        ],
    ),
    ("xp", &["xp", "exp", "experience"]),
    ("level", &["level", "lvl", "rank"]),
    ("skill-points", &[]),
    ("health", &["health", "hp", "hitpoints", "life"]),
    ("lives", &["lives"]),
    ("stamina", &["stamina", "energy", "mana", "mp"]),
    ("ammo", &["ammo", "ammunition", "bullets", "rounds"]),
    (
        "resources",
        &[
            "wood",
            "stone",
            "ore",
            "iron",
            "metal",
            "scrap",
            "materials",
            "resources",
            "parts",
            "food",
            "fuel",
        ],
    ),
    (
        "reputation",
        &["reputation", "fame", "karma", "renown", "respect"],
    ),
];

/// Names too general to say anything: the name before them counts.
const GENERIC: &[&str] = &[
    "value", "val", "v", "amount", "count", "current", "cur", "int", "float", "double", "long",
    "number", "num", "data", "base", "total", "quantity", "qty",
];

/// Values never worth changing, whatever else their name says.
const NEVER: &[&str] = &[
    "id",
    "uid",
    "guid",
    "version",
    "ver",
    "seed",
    "timestamp",
    "time",
    "date",
    "index",
    "idx",
    "hash",
    "checksum",
    "crc",
    "slot",
    "type",
    "build",
    "x",
    "y",
    "z",
    "pos",
    "position",
    "rotation",
    "color",
    "colour",
    "volume",
    "sensitivity",
    "resolution",
    "width",
    "height",
];

/// Splits `playerMoney`, `m_Cash`, `skill_points` and `XPAmount` into
/// lower-case words.
fn words(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            continue;
        }
        let boundary = !current.is_empty()
            && c.is_uppercase()
            && (chars[i - 1].is_lowercase()
                || chars[i - 1].is_ascii_digit()
                || chars.get(i + 1).is_some_and(|n| n.is_lowercase()));
        if boundary {
            out.push(std::mem::take(&mut current));
        }
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        out.push(current);
    }
    // Unity's m_ prefix.
    if out.first().is_some_and(|w| w == "m") && out.len() > 1 {
        out.remove(0);
    }
    out
}

/// The parts of a path, with the pair names in brackets as parts of their own,
/// innermost first: `items[Gold].value` → `value`, `Gold`, `items`.
fn parts(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    for segment in path.split(['.', '@']) {
        let mut rest = segment;
        let base_end = rest.find('[').unwrap_or(rest.len());
        out.push(rest[..base_end].to_string());
        rest = &rest[base_end..];
        while let Some(open) = rest.find('[') {
            let Some(close) = rest[open..].find(']') else {
                break;
            };
            let inner = &rest[open + 1..open + close];
            if !inner.chars().all(|c| c.is_ascii_digit()) {
                out.push(inner.to_string());
            }
            rest = &rest[open + close + 1..];
        }
    }
    out.retain(|p| !p.is_empty());
    out.reverse();
    out
}

/// The part of the path that names the value.
fn naming_part(path: &str) -> Option<String> {
    parts(path)
        .into_iter()
        .find(|p| !GENERIC.contains(&p.to_lowercase().as_str()))
}

/// A short name for the value, like `money` for `money.value`.
pub fn label(path: &str) -> String {
    naming_part(path).unwrap_or_else(|| path.to_string())
}

/// What the value looks like, or None.
pub fn kind(path: &str, value: FieldValue) -> Option<&'static str> {
    if matches!(value, FieldValue::Bool(_)) {
        return None;
    }
    let words = words(&naming_part(path)?);
    if words.is_empty() || words.iter().any(|w| NEVER.contains(&w.as_str())) {
        return None;
    }
    // A limit is not the value itself: maxHealth, healthCap.
    if words.iter().any(|w| {
        matches!(
            w.as_str(),
            "max"
                | "min"
                | "cap"
                | "limit"
                | "regen"
                | "rate"
                | "multiplier"
                | "mult"
                | "cost"
                | "price"
                | "bonus"
                | "reward"
                | "required"
                | "needed"
                | "next"
        )
    }) {
        return None;
    }
    let has = |w: &str| words.iter().any(|x| x == w);
    if has("points") && (has("skill") || has("perk") || has("talent") || has("attribute")) {
        return Some("skill-points");
    }
    if has("sp") && words.len() == 1 {
        return Some("skill-points");
    }
    KINDS
        .iter()
        .find(|(_, names)| words.iter().any(|w| names.contains(&w.as_str())))
        .map(|(kind, _)| *kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: FieldValue = FieldValue::Int(1);

    #[test]
    fn words_split_like_code_names() {
        assert_eq!(words("playerMoney"), ["player", "money"]);
        assert_eq!(words("m_Cash"), ["cash"]);
        assert_eq!(words("skill_points"), ["skill", "points"]);
        assert_eq!(words("XPAmount"), ["xp", "amount"]);
        assert_eq!(words("level2Unlocked"), ["level2", "unlocked"]);
    }

    #[test]
    fn kinds_come_from_names() {
        assert_eq!(kind("player.money", N), Some("money"));
        assert_eq!(kind("Save.PlayerCash", N), Some("money"));
        assert_eq!(kind("stats.m_Experience", N), Some("xp"));
        assert_eq!(kind("money.value", N), Some("money"));
        assert_eq!(kind("items[Gold].value", N), Some("money"));
        assert_eq!(kind("hero.Level", N), Some("level"));
        assert_eq!(kind("skillPoints", N), Some("skill-points"));
        assert_eq!(kind("player.hp", N), Some("health"));
        assert_eq!(kind("inventory.wood", N), Some("resources"));
    }

    #[test]
    fn limits_ids_and_switches_are_not_kinds() {
        assert_eq!(kind("player.maxHealth", N), None);
        assert_eq!(kind("player.moneyId", N), None);
        assert_eq!(kind("saveVersion", N), None);
        assert_eq!(kind("position.x", N), None);
        assert_eq!(kind("gold", FieldValue::Bool(true)), None);
        assert_eq!(kind("settings.volume", N), None);
    }

    #[test]
    fn labels_skip_generic_names() {
        assert_eq!(label("money.value"), "money");
        assert_eq!(label("items[Gold].value"), "Gold");
        assert_eq!(label("Save.Stats@hp"), "hp");
        assert_eq!(label("[3]"), "[3]");
    }
}

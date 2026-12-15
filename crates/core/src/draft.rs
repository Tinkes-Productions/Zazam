//! Draft mods from values the Zazam plugin found in a game by their names
//! (`discover`).
//!
//! The result is an ordinary mod file: people can read it, fix names and
//! values, add hotkeys and share it like any hand-written one. Nothing here
//! knows any one game.

use std::collections::HashSet;

use serde_json::{Map, Value as Json, json};

use crate::modfile::{self, Engine, ModValue, ModValueType, Scope};
use crate::value_names::{self, PlanDef};
use crate::{Error, Result};

/// A value the plugin found, as the draft needs it.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub class: String,
    pub path: String,
    pub scope: Scope,
    /// `health`, `money`, `god`, `switch-ammo` and so on.
    pub kind: String,
    /// `Int`, `Float` or `Bool`.
    pub value_type: ModValueType,
    /// The value when it was found.
    pub value: Option<ModValue>,
    /// A limit like `maxHealth` rather than the value itself.
    pub max: bool,
    /// A readable name when the path has only a code (a map key GUID).
    pub label: Option<String>,
}

/// The game a new mod file is for.
#[derive(Clone, Debug, PartialEq)]
pub struct DraftGame {
    pub name: String,
    pub exe: String,
    pub engine: Engine,
    pub steam_app_id: Option<u32>,
}

/// Who a draft file says made it, until the user puts their own name.
pub const DRAFT_AUTHOR: &str = "Zazam value finder";

const MAX_NAME: usize = 100;
const MAX_ID: usize = 64;
const BIG: f64 = 999_999.0;
/// Kinds whose freeze keeps each object's own value: one per item.
const KEEP_EACH: [&str; 2] = ["ammo", "durability"];

/// The same key for the same kind of cheat in every game, so a player who
/// learned F1 for health in one game knows it in the next. F8 is left free:
/// it is the Next key of Find by playing. F12 is Steam's screenshot key.
const STANDARD_KEYS: &[(&str, &[&str])] = &[
    ("F1", &["health", "god", "health-lost", "lives", "armor"]),
    ("F2", &["ammo"]),
    ("F3", &["money", "resources"]),
    ("F4", &["reload"]),
    ("F5", &["stamina", "stamina-lost", "needs"]),
    ("F6", &["mana", "mana-lost", "cooldown"]),
    ("F7", &["detection", "stealth", "visibility"]),
    ("F9", &["durability", "items"]),
    ("F10", &["recoil", "spread"]),
    ("F11", &["noclip", "ai-freeze", "spawn"]),
];

/// Kinds that also get a gain cheat (money x2): the game gives them over
/// and over, so getting twice as much is a cheat people want.
const GAIN_KINDS: &[&str] = &["money", "resources", "xp"];

/// Sliders whose key is worth having: one press adds a step of money.
/// Other sliders (speeds, levels) get no key, as one press would only
/// move them a little.
const SLIDER_KEY_KINDS: &[&str] = &["money", "resources"];

/// The standard key for a kind of value (`switch-ammo` counts as `ammo`),
/// or with Ctrl when another cheat in the file has it; `None` when both are
/// taken or the kind has no standard key.
pub fn standard_hotkey(kind: &str, taken: &HashSet<String>) -> Option<String> {
    let base = kind.strip_prefix("switch-").unwrap_or(kind);
    let (key, _) = STANDARD_KEYS
        .iter()
        .find(|(_, kinds)| kinds.contains(&base))?;
    [key.to_string(), format!("Ctrl+{key}")]
        .into_iter()
        .find(|k| !taken.contains(&k.to_ascii_uppercase()))
}

/// The hotkeys a mod file's cheats use, upper case, as [`standard_hotkey`]
/// compares them.
fn hotkeys_in(mods: &[Json]) -> HashSet<String> {
    let mut keys = HashSet::new();
    for m in mods {
        for field in ["hotkey", "hotkeyDown", "holdHotkey"] {
            if let Some(text) = m.get(field).and_then(Json::as_str) {
                let normal = text
                    .parse::<crate::hotkey::Hotkey>()
                    .map(|h| h.to_string())
                    .unwrap_or_else(|_| text.to_string());
                keys.insert(normal.to_ascii_uppercase());
            }
        }
    }
    keys
}

/// Gives a new cheat the standard key of its kind, if it is free: an
/// on/off cheat, or a money slider (the key adds a step).
fn add_standard_hotkey(m: &mut Json, kind: &str, keys: &mut HashSet<String>) {
    let fits = match m.get("type").and_then(Json::as_str) {
        Some("freeze" | "toggle") => true,
        Some("slider") => SLIDER_KEY_KINDS.contains(&kind),
        _ => false,
    };
    if !fits || m.get("hotkey").is_some() {
        return;
    }
    if let Some(key) = standard_hotkey(kind, keys)
        && let Some(obj) = m.as_object_mut()
    {
        keys.insert(key.to_ascii_uppercase());
        obj.insert("hotkey".into(), json!(key));
    }
}

/// How a kind of value becomes a cheat.
enum Plan {
    /// Keep it at a value, like full health.
    Freeze { fallback: f64 },
    /// Let the user pick a number from 0 to `max`.
    Slider { max: Option<f64>, factor: f64 },
    /// A bool kept true while on.
    Toggle,
    /// Keep a meter that works against the player empty, like detection.
    Zero,
}

struct KindInfo {
    noun: String,
    category: String,
    plan: Plan,
    /// A fixed name like `No reload`.
    name: Option<String>,
    /// Only ever a switch, like god mode: its noun is its name.
    switch_only: bool,
}

/// How `kind` becomes a cheat, from `data/value-kinds.json`. `words` are
/// the value's own words: `ReloadSpeed` gets another plan than `ReloadTime`.
fn kind_info(kind: &str, words: &[String]) -> KindInfo {
    let Some(def) = value_names::taxonomy().kind(kind) else {
        return KindInfo {
            noun: String::new(),
            category: "other".into(),
            plan: Plan::Slider {
                max: None,
                factor: 10.0,
            },
            name: None,
            switch_only: false,
        };
    };
    let (plan, noun, name) = def.plan_for(words);
    let switch = kind.starts_with("switch-") || def.switch_only;
    let plan = match plan {
        _ if switch => Plan::Toggle,
        PlanDef::Freeze { fallback } => Plan::Freeze { fallback },
        PlanDef::Slider { max, factor } => Plan::Slider {
            max,
            factor: factor.unwrap_or(10.0),
        },
        PlanDef::Toggle => Plan::Toggle,
        PlanDef::Zero => Plan::Zero,
    };
    KindInfo {
        // A switch is named after itself: bInfiniteAmmo is "Infinite ammo".
        noun: if switch && !def.switch_only {
            String::new()
        } else {
            noun.to_string()
        },
        category: def.category.clone(),
        plan,
        name: if switch {
            None
        } else {
            name.map(str::to_string)
        },
        switch_only: def.switch_only,
    }
}

impl Suggestion {
    /// The words of the last part of the path: `m_CurrentHP` is `current hp`,
    /// `runStats[currency]` is `currency`.
    pub fn member_words(&self) -> String {
        let last = self.path.rsplit('.').next().unwrap_or(&self.path);
        let last = match (last.find('['), last.rfind(']')) {
            _ if self.label.is_some() => self.label.as_deref().unwrap_or(last),
            (Some(open), Some(close)) if close > open + 1 => &last[open + 1..close],
            _ => last,
        };
        // A C# property's field: <CurrPTAS>k__BackingField is CurrPTAS.
        let last = match (last.strip_prefix('<'), last.find(">k__BackingField")) {
            (Some(_), Some(end)) if end > 1 => &last[1..end],
            _ => last,
        };
        // A blueprint struct's member: AvailableEnergy_2_C5BC… is AvailableEnergy.
        let last = value_names::struct_member_name(last);
        let last = last.strip_prefix("m_").unwrap_or(last);
        let mut words = String::new();
        let chars: Vec<char> = last.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            if !c.is_alphanumeric() {
                if !words.ends_with(' ') && !words.is_empty() {
                    words.push(' ');
                }
                continue;
            }
            let split = i > 0
                && c.is_uppercase()
                && (chars[i - 1].is_lowercase()
                    || (chars[i - 1].is_uppercase()
                        && chars.get(i + 1).is_some_and(|n| n.is_lowercase())));
            if split && !words.ends_with(' ') {
                words.push(' ');
            }
            words.extend(c.to_lowercase());
        }
        let words = words.trim();
        // Unreal bools: bInfiniteAmmo is "infinite ammo".
        let unreal_bool =
            last.starts_with('b') && last.chars().nth(1).is_some_and(char::is_uppercase);
        match words.strip_prefix("b ") {
            Some(rest) if unreal_bool => rest.to_string(),
            _ => words.to_string(),
        }
    }

    /// A short name for the cheat this suggestion makes, like `Infinite
    /// health` or `Set money`.
    pub fn cheat_name(&self) -> String {
        let words = self.member_words();
        let info = self.info();
        let currency = (self.kind == "money")
            .then(|| currency_words(&words))
            .flatten();
        let noun = if info.noun.is_empty() || self.max {
            words.as_str()
        } else if let Some(currency) = &currency {
            currency.as_str()
        } else {
            info.noun.as_str()
        };
        let name = match (&info.plan, self.max) {
            (Plan::Toggle, _) if info.switch_only && !info.noun.is_empty() => {
                capitalize(&info.noun)
            }
            (Plan::Toggle, _) => capitalize(&words),
            (_, false) if info.name.is_some() => info.name.clone().unwrap_or_default(),
            (Plan::Zero, false) => format!("No {noun}"),
            (Plan::Freeze { .. }, false) if self.kind == "needs" => format!("Lock {noun}"),
            (Plan::Freeze { .. }, false) => format!("Infinite {noun}"),
            _ => format!("Set {noun}"),
        };
        cut(&name, MAX_NAME)
    }

    /// A gain cheat (money x2) next to the drafted slider `slider`, for
    /// kinds the game keeps giving. `None` for other kinds and limits.
    fn gain_mod(&self, slider: &Json, taken: &mut HashSet<String>) -> Option<Json> {
        let numeric = matches!(self.value_type, ModValueType::Int | ModValueType::Float);
        if !GAIN_KINDS.contains(&self.kind.as_str()) || self.max || !numeric {
            return None;
        }
        if slider.get("type").and_then(Json::as_str) != Some("slider") {
            return None;
        }
        let shown = slider.get("name").and_then(Json::as_str)?;
        let noun = shown.strip_prefix("Set ").unwrap_or(shown);
        let mut name = cut(&format!("{} x2", capitalize(noun)), MAX_NAME);
        if taken.contains(&format!("name:{name}")) {
            name = cut(&format!("{name} ({}.{})", self.class, self.path), MAX_NAME);
        }
        taken.insert(format!("name:{name}"));
        let id = unique_id(&name, &self.class, taken);
        Some(json!({
            "id": id,
            "name": name,
            "description": cut(
                &format!(
                    "While on, the game gives twice as much {}: Zazam adds every rise again. Found by Zazam: {}.{}.",
                    noun.to_lowercase(),
                    self.class,
                    self.path
                ),
                300
            ),
            "category": slider.get("category").cloned().unwrap_or(json!("inventory")),
            "type": "gain",
            "target": slider.get("target").cloned()?,
            "valueType": if self.value_type == ModValueType::Int { "int" } else { "float" },
            "value": 2,
        }))
    }

    /// How this value becomes a cheat.
    fn info(&self) -> KindInfo {
        let words: Vec<String> = self.member_words().split(' ').map(str::to_string).collect();
        kind_info(&self.kind, &words)
    }

    /// The mod as JSON for a mod file. `taken` holds the ids and names
    /// already in the file; the new ones are added to it so each stays
    /// unique.
    pub fn to_mod(&self, taken: &mut HashSet<String>) -> Json {
        let info = self.info();
        let target =
            json!({ "class": self.class, "path": self.path, "scope": scope_name(self.scope) });
        let current = self.value.and_then(number);
        let is_int = self.value_type == ModValueType::Int;

        let mut name = self.cheat_name();
        if taken.contains(&format!("name:{name}")) {
            name = cut(&format!("{name} ({}.{})", self.class, self.path), MAX_NAME);
        }
        taken.insert(format!("name:{name}"));
        let id = unique_id(&name, &self.class, taken);

        let mut m = Map::new();
        m.insert("id".into(), json!(id));
        m.insert("name".into(), json!(name));
        m.insert(
            "description".into(),
            json!(cut(
                &format!(
                    "Found by Zazam: {}.{}. Check that it does what the name says.",
                    self.class, self.path
                ),
                300
            )),
        );
        m.insert("category".into(), json!(info.category));
        m.insert("target".into(), target);

        let bool_value = self.value_type == ModValueType::Bool;
        let plan = match info.plan {
            // A limit is better picked than kept: more max health.
            Plan::Freeze { .. } | Plan::Zero if self.max => Plan::Slider {
                max: None,
                factor: 10.0,
            },
            plan => plan,
        };
        match plan {
            _ if bool_value => {
                m.insert("type".into(), json!("toggle"));
                m.insert("valueType".into(), json!("bool"));
                m.insert("value".into(), json!(true));
            }
            Plan::Toggle => {
                // A toggle needs a bool; a number named like one is a slider.
                slider(&mut m, current, None, 10.0, is_int);
            }
            Plan::Freeze { fallback } => {
                let keep = current.filter(|v| *v > 0.0).unwrap_or(fallback);
                m.insert("type".into(), json!("freeze"));
                // Every gun keeps its own magazine full, every tool its own wear.
                if KEEP_EACH.contains(&self.kind.as_str()) {
                    m.insert("keepEach".into(), json!(true));
                }
                m.insert(
                    "valueType".into(),
                    json!(if is_int { "int" } else { "float" }),
                );
                m.insert(
                    "value".into(),
                    if is_int {
                        json!(keep.round() as i64)
                    } else {
                        json!(keep)
                    },
                );
            }
            Plan::Slider { max, factor } => slider(&mut m, current, max, factor, is_int),
            Plan::Zero => {
                m.insert("type".into(), json!("freeze"));
                m.insert(
                    "valueType".into(),
                    json!(if is_int { "int" } else { "float" }),
                );
                m.insert("value".into(), if is_int { json!(0) } else { json!(0.0) });
            }
        }
        Json::Object(m)
    }
}

/// Words that say nothing about which currency a value is.
const NOT_A_CURRENCY: &[&str] = &[
    "m",
    "curr",
    "cur",
    "current",
    "count",
    "amount",
    "value",
    "num",
    "total",
    "now",
    "player",
    "my",
    "local",
    "the",
    "money",
    "cash",
    "currency",
    "currencies",
    "funds",
    "wallet",
    "balance",
    "savings",
    "bank",
];

/// The currency a money value names, like `spinel` for `CurrSpinelCount`
/// or `gold` for `m_PlayerGold`, so that each gets its own cheat name. None
/// for plain money (`CurrentMoney`).
fn currency_words(words: &str) -> Option<String> {
    let left: Vec<&str> = words
        .split(' ')
        .filter(|w| !w.is_empty() && !NOT_A_CURRENCY.contains(w))
        .collect();
    (!left.is_empty()).then(|| left.join(" "))
}

fn slider(
    m: &mut Map<String, Json>,
    current: Option<f64>,
    max: Option<f64>,
    factor: f64,
    is_int: bool,
) {
    let top = max.unwrap_or_else(|| nice_max(current.unwrap_or(0.0) * factor));
    m.insert("type".into(), json!("slider"));
    m.insert(
        "valueType".into(),
        json!(if is_int { "int" } else { "float" }),
    );
    m.insert("min".into(), json!(0));
    m.insert(
        "max".into(),
        if is_int {
            json!(top.round() as i64)
        } else {
            json!(top)
        },
    );
}

/// A round upper end for a slider: at least 10, like 50, 100, 250 or 1000.
fn nice_max(x: f64) -> f64 {
    let x = if x.is_finite() {
        x.abs().max(10.0)
    } else {
        10.0
    };
    let base = 10f64.powf(x.log10().floor());
    for step in [1.0, 2.5, 5.0, 10.0] {
        if base * step >= x {
            return (base * step).min(BIG);
        }
    }
    BIG
}

fn number(value: ModValue) -> Option<f64> {
    match value {
        ModValue::Bool(_) => None,
        ModValue::Int(i) => Some(i as f64),
        ModValue::Float(f) => Some(f),
    }
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Static => "static",
        Scope::All => "all",
        Scope::LocalPlayer => "local-player",
    }
}

fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::UnityMono => "unity-mono",
        Engine::UnityIl2Cpp => "unity-il2cpp",
        Engine::Memory => "memory",
        Engine::Unreal => "unreal",
        Engine::Dotnet => "dotnet",
        Engine::Source => "source",
        Engine::Frostbite => "frostbite",
        Engine::ReEngine => "re-engine",
        Engine::Godot => "godot",
        Engine::Creation => "creation",
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Cheat".into(),
    }
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

/// An id like `infinite-health`, made unique with the class or a number.
fn unique_id(name: &str, class: &str, taken: &mut HashSet<String>) -> String {
    let base = slug(name);
    let mut id = base.clone();
    if taken.contains(&format!("id:{id}")) {
        id = slug(&format!("{name} {class}"));
    }
    let mut n = 2;
    while taken.contains(&format!("id:{id}")) {
        let suffix = format!("-{n}");
        id = format!("{}{suffix}", cut_slug(&base, MAX_ID - suffix.len()));
        n += 1;
    }
    taken.insert(format!("id:{id}"));
    id
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = cut_slug(&out, MAX_ID);
    if out.is_empty() { "cheat".into() } else { out }
}

fn cut_slug(slug: &str, max: usize) -> String {
    let cut: String = slug.chars().take(max).collect();
    cut.trim_matches('-').to_string()
}

/// A new mod file for a game, with these mods (maybe none yet).
pub fn new_file(game: &DraftGame, mods: Vec<Json>) -> Json {
    let mut g = Map::new();
    g.insert("name".into(), json!(cut(&game.name, MAX_NAME)));
    if let Some(id) = game.steam_app_id {
        g.insert("steamAppId".into(), json!(id));
    }
    g.insert("exe".into(), json!(game.exe));
    g.insert("engine".into(), json!(engine_name(game.engine)));
    json!({
        "schema": 1,
        "game": Json::Object(g),
        "author": DRAFT_AUTHOR,
        "license": "CC0-1.0",
        "mods": mods,
    })
}

/// Adds the suggestions as mods to a mod file's text and returns the new
/// text, checked like any mod file. Suggestions whose target the file
/// already has are skipped.
pub fn add_to_file(text: &str, suggestions: &[Suggestion]) -> Result<String> {
    let mut file: Json = serde_json::from_str(text).map_err(|e| Error::InvalidModFile {
        problems: vec![format!("The mod file is not valid JSON ({e}).")],
    })?;
    let mods = file
        .get_mut("mods")
        .and_then(Json::as_array_mut)
        .ok_or_else(|| Error::InvalidModFile {
            problems: vec!["The mod file has no mods list.".into()],
        })?;
    let mut taken = HashSet::new();
    let mut targets = HashSet::new();
    for m in mods.iter() {
        if let Some(id) = m.get("id").and_then(Json::as_str) {
            taken.insert(format!("id:{id}"));
        }
        if let Some(name) = m.get("name").and_then(Json::as_str) {
            taken.insert(format!("name:{name}"));
        }
        if let Some(t) = m.get("target") {
            targets.insert(target_key(t));
        }
    }
    let mut keys = hotkeys_in(mods);
    for s in suggestions {
        let mut m = s.to_mod(&mut taken);
        if m.get("target")
            .is_some_and(|t| targets.insert(target_key(t)))
        {
            add_standard_hotkey(&mut m, &s.kind, &mut keys);
            let gain = s.gain_mod(&m, &mut taken);
            mods.push(m);
            mods.extend(gain);
        }
    }
    let text = to_text(&file);
    modfile::parse(&text)?;
    Ok(text)
}

/// A cheat the user makes in the window's New cheat dialog: a value by its
/// class and path, as the game's own code names it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewCheat {
    pub name: String,
    /// `player`, `combat`, `inventory`... as in the mod file.
    pub category: String,
    pub class: String,
    pub path: String,
    /// `static`, `all` or `local-player`.
    pub scope: String,
    /// `toggle`, `freeze`, `slider` or `set`.
    pub kind: String,
    /// `int`, `float` or `bool`.
    pub value_type: String,
    pub value: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub hotkey: Option<String>,
}

/// Adds a cheat the user made to a mod file's text and returns the new
/// text, checked like any mod file.
pub fn add_cheat(text: &str, cheat: &NewCheat) -> Result<String> {
    let invalid = |problem: String| Error::InvalidModFile {
        problems: vec![problem],
    };
    let name = cheat.name.trim();
    let class = cheat.class.trim();
    let path = cheat.path.trim();
    if name.is_empty() || class.is_empty() || path.is_empty() {
        return Err(invalid("Give the cheat a name, a class and a path.".into()));
    }
    let mut file: Json = serde_json::from_str(text)
        .map_err(|e| invalid(format!("The mod file is not valid JSON ({e}).")))?;
    let mods = file
        .get_mut("mods")
        .and_then(Json::as_array_mut)
        .ok_or_else(|| invalid("The mod file has no mods list.".into()))?;
    let mut taken = HashSet::new();
    for m in mods.iter() {
        if let Some(id) = m.get("id").and_then(Json::as_str) {
            taken.insert(format!("id:{id}"));
        }
        if let Some(n) = m.get("name").and_then(Json::as_str) {
            if n.eq_ignore_ascii_case(name) {
                return Err(invalid(format!("This game already has a cheat named {n}.")));
            }
        }
    }
    let id = unique_id(name, class, &mut taken);
    let is_bool = cheat.value_type == "bool";
    let number = |v: f64| {
        if cheat.value_type == "int" {
            json!(v.round() as i64)
        } else {
            json!(v)
        }
    };
    let mut m = Map::new();
    m.insert("id".into(), json!(id));
    m.insert("name".into(), json!(cut(name, MAX_NAME)));
    m.insert(
        "category".into(),
        json!(if cheat.category.is_empty() {
            "other"
        } else {
            cheat.category.as_str()
        }),
    );
    m.insert(
        "type".into(),
        json!(if is_bool {
            "toggle"
        } else {
            cheat.kind.as_str()
        }),
    );
    m.insert(
        "target".into(),
        json!({ "class": class, "path": path, "scope": cheat.scope }),
    );
    m.insert("valueType".into(), json!(cheat.value_type));
    if is_bool {
        m.insert("value".into(), json!(true));
    } else if let Some(v) = cheat.value {
        m.insert("value".into(), number(v));
    }
    if cheat.kind == "slider" && !is_bool {
        m.insert("min".into(), number(cheat.min.unwrap_or(0.0)));
        m.insert("max".into(), number(cheat.max.unwrap_or(100.0)));
    }
    if let Some(key) = cheat.hotkey.as_deref().filter(|k| !k.trim().is_empty()) {
        m.insert("hotkey".into(), json!(key.trim()));
    }
    mods.push(Json::Object(m));
    let text = to_text(&file);
    modfile::parse(&text)?;
    Ok(text)
}

/// Takes the cheat with this id out of a mod file. Hotkeys of other cheats
/// and everything else stay as they are.
pub fn remove_mod(text: &str, mod_id: &str) -> Result<String> {
    let mut file: Json = serde_json::from_str(text).map_err(|e| Error::InvalidModFile {
        problems: vec![format!("The mod file is not valid JSON ({e}).")],
    })?;
    let mods = file
        .get_mut("mods")
        .and_then(Json::as_array_mut)
        .ok_or_else(|| Error::InvalidModFile {
            problems: vec!["The mod file has no mods list.".into()],
        })?;
    let before = mods.len();
    mods.retain(|m| m.get("id").and_then(Json::as_str) != Some(mod_id));
    if mods.len() == before {
        return Err(Error::InvalidModFile {
            problems: vec![format!("The mod file has no cheat {mod_id}.")],
        });
    }
    let text = to_text(&file);
    modfile::parse(&text)?;
    Ok(text)
}

/// What the user changed on one cheat in the app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModEdit {
    pub name: String,
    /// The value a set, freeze, add or multiply cheat writes. Left as it was
    /// when `None`, and for toggles and sliders.
    pub value: Option<f64>,
    /// Like `F1` or `Ctrl+Shift+Num1`; `None` or empty removes it.
    pub hotkey: Option<String>,
    /// A key to hold (`Mouse4`, `Shift`); `None` or empty removes it.
    pub hold_hotkey: Option<String>,
    /// For a slider: its value while the key is held. Left as it was when
    /// `None`.
    pub hold_value: Option<f64>,
    /// For a freeze: fill the value back up only when it drops below this
    /// percent of it. `None` keeps it at the value all the time.
    pub refill_below: Option<f64>,
}

/// Changes one cheat's name, value and hotkey in a mod file's text. The new
/// file is checked like any mod file (a hotkey another cheat uses is
/// refused).
pub fn edit_mod(text: &str, mod_id: &str, edit: &ModEdit) -> Result<String> {
    let invalid = |problem: String| Error::InvalidModFile {
        problems: vec![problem],
    };
    let mut file: Json = serde_json::from_str(text)
        .map_err(|e| invalid(format!("The mod file is not valid JSON ({e}).")))?;
    let entry = file
        .get_mut("mods")
        .and_then(Json::as_array_mut)
        .and_then(|mods| {
            mods.iter_mut()
                .find(|m| m.get("id").and_then(Json::as_str) == Some(mod_id))
        })
        .and_then(Json::as_object_mut)
        .ok_or_else(|| invalid(format!("The mod file has no cheat {mod_id}.")))?;

    let name = edit.name.trim();
    if name.is_empty() {
        return Err(invalid("A cheat needs a name.".into()));
    }
    entry.insert("name".into(), json!(cut(name, 60)));

    let kind = entry
        .get("type")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(value) = edit.value
        && matches!(
            kind.as_str(),
            "set" | "freeze" | "add" | "multiply" | "gain"
        )
    {
        if !value.is_finite() {
            return Err(invalid("The value must be a number.".into()));
        }
        let int = matches!(
            entry.get("valueType").and_then(Json::as_str),
            Some("int" | "u8" | "i32" | "i64")
        );
        let value = if int {
            json!(value.round() as i64)
        } else {
            json!(value)
        };
        entry.insert("value".into(), value);
    }

    match edit
        .hotkey
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        Some(text) => {
            let hotkey: crate::hotkey::Hotkey = text.parse().map_err(|_| {
                invalid(format!(
                    "{text} is not a hotkey. Write it like F1, Ctrl+F2 or Ctrl+Shift+Num1."
                ))
            })?;
            entry.insert("hotkey".into(), json!(hotkey.to_string()));
        }
        None => {
            entry.remove("hotkey");
        }
    }

    match edit
        .hold_hotkey
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        Some(text) => {
            let hotkey: crate::hotkey::Hotkey = text.parse().map_err(|_| {
                invalid(format!(
                    "{text} is not a key to hold. Write it like F1, Mouse4 or Shift."
                ))
            })?;
            entry.insert("holdHotkey".into(), json!(hotkey.to_string()));
        }
        None => {
            entry.remove("holdHotkey");
        }
    }
    if let Some(value) = edit.hold_value
        && kind == "slider"
    {
        if !value.is_finite() {
            return Err(invalid("The value to hold must be a number.".into()));
        }
        let int = matches!(
            entry.get("valueType").and_then(Json::as_str),
            Some("int" | "u8" | "i32" | "i64")
        );
        entry.insert(
            "holdValue".into(),
            if int {
                json!(value.round() as i64)
            } else {
                json!(value)
            },
        );
    }

    if kind == "freeze" {
        match edit.refill_below {
            Some(percent) if !percent.is_finite() => {
                return Err(invalid(
                    "The percent to refill below must be a number.".into(),
                ));
            }
            Some(percent) => {
                entry.insert("refillBelow".into(), json!(percent.round() as i64));
            }
            None => {
                entry.remove("refillBelow");
            }
        }
    }

    let text = to_text(&file);
    modfile::parse(&text)?;
    Ok(text)
}

/// A name without what compilers and coding styles add to it: `_health`,
/// `m_Health`, `mHealth` and `<Health>k__BackingField` are all `health`.
/// An index stays (`runStats[currency]` is `runstats[currency]`).
pub fn plain_name(name: &str) -> String {
    let name = name.trim();
    let name = match (name.strip_prefix('<'), name.find(">k__BackingField")) {
        (Some(_), Some(end)) => &name[1..end],
        _ => name,
    };
    let (base, index) = match name.find('[') {
        Some(at) => name.split_at(at),
        None => (name, ""),
    };
    let base = base.trim_start_matches('_');
    let base = base
        .strip_prefix("m_")
        .or_else(|| base.strip_prefix("M_"))
        .unwrap_or(base);
    let mut chars = base.chars();
    let base = match (chars.next(), chars.next()) {
        // mHealth: the m marks a member.
        (Some('m'), Some(c)) if c.is_ascii_uppercase() => &base[1..],
        _ => base,
    };
    let keep = |c: &char| c.is_alphanumeric() || matches!(c, '[' | ']');
    let mut plain: String = base.chars().filter(keep).collect::<String>().to_lowercase();
    plain.extend(index.chars().filter(keep).flat_map(char::to_lowercase));
    plain
}

/// How sure Zazam is that `class` and `path` are a cheat's old ones
/// (`old_class`, `old_path`) under new names after a game update. 0 when
/// they do not look like the same value: the last names on the paths must
/// be the same plain name ([`plain_name`]), and the classes too (a
/// namespace in front does not count). Another class with the same field
/// (an enemy's health) is never the same value.
pub fn renamed_score(old_class: &str, old_path: &str, class: &str, path: &str) -> u32 {
    let short = |c: &str| plain_name(c.rsplit(['.', ':']).next().unwrap_or(c));
    let class_score = if old_class == class {
        4
    } else if short(old_class) == short(class) && !short(class).is_empty() {
        3
    } else {
        return 0;
    };
    let old: Vec<String> = old_path.split('.').map(plain_name).collect();
    let new: Vec<String> = path.split('.').map(plain_name).collect();
    match (old.last(), new.last()) {
        (Some(a), Some(b)) if a == b && !a.is_empty() => {}
        _ => return 0,
    }
    let parents = if old.len() == new.len() && old == new {
        2
    } else {
        0
    };
    4 + class_score + parents
}

/// Points a cheat at a new class and path (a game update renamed its value).
/// A static value gets the static scope; a cheat that was static and is
/// not any more gets `all`. A local-player scope and its check stay.
pub fn retarget_mod(
    text: &str,
    mod_id: &str,
    class: &str,
    path: &str,
    is_static: bool,
) -> Result<String> {
    let invalid = |problem: String| Error::InvalidModFile {
        problems: vec![problem],
    };
    let mut file: Json = serde_json::from_str(text)
        .map_err(|e| invalid(format!("The mod file is not valid JSON ({e}).")))?;
    let target = file
        .get_mut("mods")
        .and_then(Json::as_array_mut)
        .and_then(|mods| {
            mods.iter_mut()
                .find(|m| m.get("id").and_then(Json::as_str) == Some(mod_id))
        })
        .and_then(|m| m.get_mut("target"))
        .and_then(Json::as_object_mut)
        .filter(|t| t.contains_key("class"))
        .ok_or_else(|| invalid(format!("The mod file has no cheat {mod_id} with a class.")))?;
    target.insert("class".into(), json!(class));
    target.insert("path".into(), json!(path));
    let scope = target
        .get("scope")
        .and_then(Json::as_str)
        .unwrap_or("all")
        .to_string();
    if is_static {
        target.insert("scope".into(), json!("static"));
        target.remove("localCheck");
    } else if scope == "static" {
        target.insert("scope".into(), json!("all"));
    }
    let text = to_text(&file);
    modfile::parse(&text)?;
    Ok(text)
}

/// A value found by playing (a guided search) in the game's static
/// memory, to save as a memory cheat.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryFind {
    /// What it is, like "Ammo in the magazine".
    pub label: String,
    /// The kind of value, like `ammo`, or `other`.
    pub kind: String,
    pub module: String,
    pub offset: usize,
    /// `i32`, `f32` and so on.
    pub value_type: String,
    /// The value it was kept at or set to.
    pub value: f64,
    /// Kept at the value, not set once.
    pub frozen: bool,
}

/// Adds a value found by playing to a memory game's mod file, as a cheat
/// that keeps it (or sets it) at the value the user picked.
pub fn add_memory_mod(text: &str, find: &MemoryFind) -> Result<String> {
    let mut file: Json = serde_json::from_str(text).map_err(|e| Error::InvalidModFile {
        problems: vec![format!("The mod file is not valid JSON ({e}).")],
    })?;
    let mods = file
        .get_mut("mods")
        .and_then(Json::as_array_mut)
        .ok_or_else(|| Error::InvalidModFile {
            problems: vec!["The mod file has no mods list.".into()],
        })?;
    let mut taken = HashSet::new();
    for m in mods.iter() {
        if let Some(id) = m.get("id").and_then(Json::as_str) {
            taken.insert(format!("id:{id}"));
        }
        if let Some(name) = m.get("name").and_then(Json::as_str) {
            taken.insert(format!("name:{name}"));
        }
    }
    let def = value_names::taxonomy().kind(&find.kind);
    let category = def.map_or("other", |k| k.category.as_str());
    let verb = if find.frozen { "Keep" } else { "Set" };
    let mut name = cut(&format!("{verb} {}", find.label.to_lowercase()), MAX_NAME);
    if taken.contains(&format!("name:{name}")) {
        name = cut(
            &format!("{name} ({}+{:X})", find.module, find.offset),
            MAX_NAME,
        );
    }
    taken.insert(format!("name:{name}"));
    let id = unique_id(&name, &find.module, &mut taken);
    let is_float = matches!(find.value_type.as_str(), "f32" | "f64");
    let value = if is_float {
        json!(find.value)
    } else {
        json!(find.value.round() as i64)
    };
    let mut keys = hotkeys_in(mods);
    let mut m = json!({
        "id": id,
        "name": name,
        "description": cut(&format!("Found by playing: {}+{:X}. Check that it does what the name says.", find.module, find.offset), 300),
        "category": category,
        "type": if find.frozen { "freeze" } else { "set" },
        "target": { "module": find.module, "offset": format!("{:X}", find.offset) },
        "valueType": find.value_type,
        "value": value,
    });
    add_standard_hotkey(&mut m, &find.kind, &mut keys);
    mods.push(m);
    let text = to_text(&file);
    modfile::parse(&text)?;
    Ok(text)
}

fn target_key(target: &Json) -> String {
    let part = |k: &str| target.get(k).and_then(Json::as_str).unwrap_or_default();
    format!("{}\n{}\n{}", part("class"), part("path"), part("scope"))
}

/// A mod file as text: two-space indents and a final newline.
pub fn to_text(file: &Json) -> String {
    let mut text = serde_json::to_string_pretty(file).unwrap_or_default();
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(
        class: &str,
        path: &str,
        kind: &str,
        ty: ModValueType,
        value: Option<ModValue>,
    ) -> Suggestion {
        Suggestion {
            class: class.into(),
            path: path.into(),
            scope: Scope::All,
            kind: kind.into(),
            value_type: ty,
            value,
            max: false,
            label: None,
        }
    }

    fn game() -> DraftGame {
        DraftGame {
            name: "Some Game".into(),
            exe: "SomeGame.exe".into(),
            engine: Engine::UnityIl2Cpp,
            steam_app_id: None,
        }
    }

    fn all_kinds() -> Vec<Suggestion> {
        use ModValueType::{Bool, Float, Int};
        let mut list = vec![
            found(
                "PlayerHealth",
                "health",
                "health",
                Int,
                Some(ModValue::Int(80)),
            ),
            found(
                "PlayerHealth",
                "m_CurrentHP",
                "health",
                Float,
                Some(ModValue::Float(0.0)),
            ),
            found(
                "Player",
                "stats.stamina",
                "stamina",
                Float,
                Some(ModValue::Float(55.5)),
            ),
            found("Player", "hunger", "needs", Float, None),
            found("Player", "lives", "lives", Int, Some(ModValue::Int(3))),
            found("Gun", "ammoInClip", "ammo", Int, Some(ModValue::Int(12))),
            found(
                "StatsManager",
                "instance.runStats[currency]",
                "money",
                Int,
                Some(ModValue::Int(1500)),
            ),
            found("Player", "xp", "xp", Int, None),
            found(
                "Player",
                "moveSpeed",
                "speed",
                Float,
                Some(ModValue::Float(5.5)),
            ),
            found(
                "Player",
                "JumpForce",
                "jump",
                Float,
                Some(ModValue::Float(0.0)),
            ),
            found("Player", "damage", "damage", Int, Some(ModValue::Int(7))),
            found(
                "Player",
                "carryWeight",
                "carry",
                Float,
                Some(ModValue::Float(30.0)),
            ),
            found(
                "Player",
                "godMode",
                "god",
                Bool,
                Some(ModValue::Bool(false)),
            ),
            found(
                "Player",
                "infiniteAmmo",
                "switch-ammo",
                Bool,
                Some(ModValue::Bool(false)),
            ),
            found(
                "Player",
                "mystery",
                "something-new",
                Float,
                Some(ModValue::Float(2.0)),
            ),
        ];
        let mut max = found(
            "PlayerHealth",
            "maxHealth",
            "health",
            Int,
            Some(ModValue::Int(100)),
        );
        max.max = true;
        list.push(max);
        list[6].scope = Scope::Static;
        list
    }

    #[test]
    fn found_cheats_get_the_standard_keys() {
        let text = to_text(&new_file(&game(), vec![]));
        let health = found(
            "Player",
            "health",
            "health",
            ModValueType::Float,
            Some(ModValue::Float(100.0)),
        );
        let god = found(
            "Player",
            "godMode",
            "god",
            ModValueType::Bool,
            Some(ModValue::Bool(false)),
        );
        let ammo = found(
            "Gun",
            "ammo",
            "ammo",
            ModValueType::Int,
            Some(ModValue::Int(30)),
        );
        let money = found(
            "Wallet",
            "money",
            "money",
            ModValueType::Int,
            Some(ModValue::Int(50)),
        );
        let text = add_to_file(&text, &[health, god, ammo, money]).unwrap();
        let file = modfile::parse(&text).unwrap();
        let key = |path: &str| {
            file.mods
                .iter()
                .find(|m| matches!(&m.target, modfile::Target::Unity(t) if t.path == path))
                .and_then(|m| m.hotkey.clone())
        };
        assert_eq!(key("health").as_deref(), Some("F1"));
        // Health had F1 first, so god mode gets it with Ctrl.
        assert_eq!(key("godMode").as_deref(), Some("Ctrl+F1"));
        assert_eq!(key("ammo").as_deref(), Some("F2"));
        // A money slider gets F3: one press adds a step of money.
        assert_eq!(key("money").as_deref(), Some("F3"));
        // Money also gets a gain cheat: twice as much while on.
        let gain = file
            .mods
            .iter()
            .find(|m| m.kind == modfile::ModKind::Gain)
            .expect("a money x2 cheat");
        assert!(gain.name.ends_with(" x2"), "{}", gain.name);
        assert_eq!(gain.value, Some(ModValue::Int(2)));
        let speed = found(
            "Player",
            "walkSpeed",
            "walk-speed",
            ModValueType::Float,
            Some(ModValue::Float(5.0)),
        );
        let text = add_to_file(&text, &[speed]).unwrap();
        let file = modfile::parse(&text).unwrap();
        // Other sliders get no key.
        assert!(file.mods.iter().any(
            |m| matches!(&m.target, modfile::Target::Unity(t) if t.path == "walkSpeed")
                && m.hotkey.is_none()
        ));

        let mut taken = HashSet::new();
        assert_eq!(
            standard_hotkey("switch-ammo", &taken).as_deref(),
            Some("F2")
        );
        taken.insert("F2".to_string());
        taken.insert("CTRL+F2".to_string());
        assert_eq!(standard_hotkey("ammo", &taken), None);
        assert_eq!(standard_hotkey("walk-speed", &HashSet::new()), None);
    }

    #[test]
    fn cheats_made_in_the_window() {
        let repo = include_str!("../../../examples/repo.json");
        let cheat = NewCheat {
            name: "Lots of grip".into(),
            category: "player".into(),
            class: "PhysGrabber".into(),
            path: "grabStrength".into(),
            scope: "all".into(),
            kind: "slider".into(),
            value_type: "float".into(),
            value: Some(5.0),
            min: Some(0.0),
            max: Some(20.0),
            hotkey: Some("Ctrl+Alt+G".into()),
        };
        let text = add_cheat(repo, &cheat).unwrap();
        let file = modfile::parse(&text).unwrap();
        let made = file.mods.last().unwrap();
        assert_eq!(made.name, "Lots of grip");
        assert_eq!(made.kind, modfile::ModKind::Slider);
        assert_eq!(made.max, Some(20.0));
        // The same name twice is refused, and so is a cheat with no path.
        assert!(add_cheat(&text, &cheat).is_err());
        let no_path = NewCheat {
            name: "Other".into(),
            path: " ".into(),
            ..cheat
        };
        assert!(add_cheat(repo, &no_path).is_err());
    }

    #[test]
    fn edits_name_value_and_hotkey_of_one_cheat() {
        let repo = include_str!("../../../examples/repo.json");
        let before = modfile::parse(repo).unwrap();
        let target = before
            .mods
            .iter()
            .find(|m| matches!(m.kind, modfile::ModKind::Set | modfile::ModKind::Freeze))
            .unwrap();
        let id = target.id.clone();
        let edit = ModEdit {
            name: "  My cheat ".into(),
            value: Some(42.0),
            hotkey: Some("ctrl+shift+f11".into()),
            hold_hotkey: Some("mouse4".into()),
            ..ModEdit::default()
        };
        let after = modfile::parse(&edit_mod(repo, &id, &edit).unwrap()).unwrap();
        let changed = after.mods.iter().find(|m| m.id == id).unwrap();
        assert_eq!(changed.name, "My cheat");
        assert_eq!(changed.hotkey.as_deref(), Some("Ctrl+Shift+F11"));
        assert_eq!(changed.hold_hotkey.as_deref(), Some("Mouse4"));
        assert!(matches!(
            changed.value,
            Some(ModValue::Int(42)) | Some(ModValue::Float(42.0)) | Some(ModValue::Bool(_))
        ));
        assert_eq!(after.mods.len(), before.mods.len());

        let none = ModEdit {
            name: "My cheat".into(),
            ..ModEdit::default()
        };
        let after = modfile::parse(&edit_mod(repo, &id, &none).unwrap()).unwrap();
        assert_eq!(after.mods.iter().find(|m| m.id == id).unwrap().hotkey, None);
        assert_eq!(
            after.mods.iter().find(|m| m.id == id).unwrap().hold_hotkey,
            None
        );

        // A modifier alone is only a key to hold.
        let shift = ModEdit {
            name: "x".into(),
            hotkey: Some("Shift".into()),
            ..ModEdit::default()
        };
        assert!(edit_mod(repo, &id, &shift).is_err());

        // A slider holds a value while its key is down.
        let slider = before
            .mods
            .iter()
            .find(|m| m.kind == modfile::ModKind::Slider && m.min.is_some() && m.max.is_some())
            .unwrap();
        let hold = ModEdit {
            name: slider.name.clone(),
            hold_hotkey: Some("Shift".into()),
            hold_value: slider.min,
            ..ModEdit::default()
        };
        let after = modfile::parse(&edit_mod(repo, &slider.id, &hold).unwrap()).unwrap();
        let held = after.mods.iter().find(|m| m.id == slider.id).unwrap();
        assert_eq!(held.hold_hotkey.as_deref(), Some("Shift"));
        assert_eq!(held.hold_value, slider.min);
        // Without a value to hold, a slider's key to hold is refused.
        let no_value = ModEdit {
            name: slider.name.clone(),
            hold_hotkey: Some("Shift".into()),
            ..ModEdit::default()
        };
        assert!(edit_mod(repo, &slider.id, &no_value).is_err());

        if let Some(other) = before
            .mods
            .iter()
            .find(|m| m.id != id && m.hotkey.is_some())
        {
            let taken = ModEdit {
                name: "x".into(),
                hotkey: other.hotkey.clone(),
                ..ModEdit::default()
            };
            assert!(edit_mod(repo, &id, &taken).is_err());
        }
        let blank = ModEdit {
            name: " ".into(),
            ..ModEdit::default()
        };
        assert!(edit_mod(repo, &id, &blank).is_err());
        assert!(edit_mod(repo, "no-such-cheat", &none).is_err());

        // A freeze can refill below a percent instead, and go back.
        let refill = ModEdit {
            name: "Infinite health".into(),
            refill_below: Some(25.4),
            ..ModEdit::default()
        };
        let text = edit_mod(repo, "infinite-health", &refill).unwrap();
        let after = modfile::parse(&text).unwrap();
        let health = after
            .mods
            .iter()
            .find(|m| m.id == "infinite-health")
            .unwrap();
        assert_eq!(health.refill_below, Some(25.0));
        let always = ModEdit {
            name: "Infinite health".into(),
            ..ModEdit::default()
        };
        let after = modfile::parse(&edit_mod(&text, "infinite-health", &always).unwrap()).unwrap();
        let health = after
            .mods
            .iter()
            .find(|m| m.id == "infinite-health")
            .unwrap();
        assert_eq!(health.refill_below, None);
        let too_much = ModEdit {
            refill_below: Some(100.0),
            ..refill
        };
        assert!(edit_mod(repo, "infinite-health", &too_much).is_err());
    }

    #[test]
    fn renamed_values_are_found_by_their_plain_name() {
        assert_eq!(plain_name("_health"), "health");
        assert_eq!(plain_name("m_Health"), "health");
        assert_eq!(plain_name("mHealth"), "health");
        assert_eq!(plain_name("mana"), "mana");
        assert_eq!(plain_name("<Health>k__BackingField"), "health");
        assert_eq!(plain_name("runStats[Currency]"), "runstats[currency]");
        let score = |c: &str, p: &str| renamed_score("PlayerHealth", "health", c, p);
        assert_eq!(score("PlayerHealth", "_health"), 10);
        assert_eq!(score("PlayerHealth", "<Health>k__BackingField"), 10);
        assert_eq!(score("Game.PlayerHealth", "health"), 9);
        // An enemy's health or the maximum is another value.
        assert_eq!(score("EnemyHealth", "health"), 0);
        assert_eq!(score("PlayerHealth", "maxHealth"), 0);
        let money = |p: &str| {
            renamed_score(
                "StatsManager",
                "instance.runStats[currency]",
                "StatsManager",
                p,
            )
        };
        assert_eq!(money("Instance.runStats[currency]"), 10);
        assert_eq!(money("runStats[currency]"), 8);
        assert_eq!(money("instance.runStats[lives]"), 0);
    }

    #[test]
    fn a_renamed_value_is_written_into_the_cheat() {
        let repo = include_str!("../../../examples/repo.json");
        let text = retarget_mod(repo, "infinite-health", "PlayerHealth", "_health", false).unwrap();
        let file = modfile::parse(&text).unwrap();
        let health = file
            .mods
            .iter()
            .find(|m| m.id == "infinite-health")
            .unwrap();
        let modfile::Target::Unity(target) = &health.target else {
            panic!("a class target");
        };
        assert_eq!(target.path, "_health");
        assert!(retarget_mod(repo, "no-such-cheat", "A", "b", false).is_err());
        let money = retarget_mod(repo, "set-money", "StatsManager", "money", true).unwrap();
        let file = modfile::parse(&money).unwrap();
        let money = file.mods.iter().find(|m| m.id == "set-money").unwrap();
        let modfile::Target::Unity(target) = &money.target else {
            panic!("a class target");
        };
        assert_eq!(target.scope, Scope::Static);
    }

    #[test]
    fn every_kind_makes_a_valid_mod_file() {
        let text = to_text(&new_file(&game(), vec![]));
        let text = add_to_file(&text, &all_kinds()).unwrap();
        let file = modfile::parse(&text).unwrap();
        // Money, resources and experience also get a gain cheat (x2).
        let gains = all_kinds()
            .iter()
            .filter(|s| {
                GAIN_KINDS.contains(&s.kind.as_str())
                    && !s.max
                    && matches!(s.value_type, ModValueType::Int | ModValueType::Float)
            })
            .count();
        assert!(gains > 0);
        assert_eq!(
            file.mods
                .iter()
                .filter(|m| m.kind == modfile::ModKind::Gain)
                .count(),
            gains
        );
        assert_eq!(file.mods.len(), all_kinds().len() + gains);
        assert_eq!(file.author, DRAFT_AUTHOR);
        assert_eq!(file.game.engine, Engine::UnityIl2Cpp);
    }

    #[test]
    fn mods_follow_the_kind() {
        let mut taken = HashSet::new();
        let kinds = all_kinds();
        let health = kinds[0].to_mod(&mut taken);
        assert_eq!(health["id"], "infinite-health");
        assert_eq!(health["name"], "Infinite health");
        assert_eq!(health["type"], "freeze");
        assert_eq!(health["value"], 80);
        assert_eq!(health["category"], "player");

        // Same name again: the class and path tell them apart.
        let second = kinds[1].to_mod(&mut taken);
        assert_eq!(second["name"], "Infinite health (PlayerHealth.m_CurrentHP)");
        assert_eq!(second["value"], 100.0, "a value of 0 falls back to full");
        assert_ne!(second["id"], health["id"]);

        let money = kinds[6].to_mod(&mut taken);
        assert_eq!(money["type"], "slider");
        assert_eq!(money["max"], 999_999);
        assert_eq!(money["target"]["scope"], "static");
        assert_eq!(money["category"], "inventory");

        let speed = kinds[8].to_mod(&mut taken);
        assert_eq!(speed["type"], "slider");
        assert_eq!(speed["valueType"], "float");
        assert_eq!(speed["max"], 50.0);

        let god = kinds[12].to_mod(&mut taken);
        assert_eq!(god["type"], "toggle");
        assert_eq!(god["name"], "God mode");
        assert_eq!(kinds[13].to_mod(&mut taken)["name"], "Infinite ammo");

        let max = kinds[15].to_mod(&mut taken);
        assert_eq!(max["type"], "slider");
        assert_eq!(max["name"], "Set max health");
        assert_eq!(max["max"], 1000);
    }

    #[test]
    fn member_words_read_like_words() {
        let s = |path: &str| found("C", path, "needs", ModValueType::Float, None).member_words();
        assert_eq!(s("m_CurrentHP"), "current hp");
        assert_eq!(s("instance.runStats[currency]"), "currency");
        assert_eq!(s("stats.HPRegen"), "hp regen");
        assert_eq!(s("hunger"), "hunger");
        assert_eq!(s("bInfiniteAmmo"), "infinite ammo");
        assert_eq!(s("bandages"), "bandages");
        assert_eq!(s("<CurrPTAS>k__BackingField"), "curr ptas");
        assert_eq!(
            s("LatestEnergyStatus.AvailableEnergy_2_C5BC05CA40C1AA7BF131B098C2D8D79F"),
            "available energy"
        );
        assert_eq!(
            s("<PlayerList>k__BackingField[0].<CurrentHitPoint>k__BackingField"),
            "current hit point"
        );
    }

    #[test]
    fn each_currency_gets_its_own_name() {
        let money = |class: &str, path: &str| {
            found(
                class,
                path,
                "money",
                ModValueType::Int,
                Some(ModValue::Int(5)),
            )
            .cheat_name()
        };
        assert_eq!(
            money("chainsaw.InventoryManager", "<CurrPTAS>k__BackingField"),
            "Set ptas"
        );
        assert_eq!(
            money(
                "chainsaw.InGameShopManager",
                "<CurrSpinelCount>k__BackingField"
            ),
            "Set spinel"
        );
        assert_eq!(money("PlayerStats", "m_PlayerGold"), "Set gold");
        assert_eq!(money("PlayerStats", "currentMoney"), "Set money");
        assert_eq!(money("Wallet", "balance"), "Set money");
        let mut taken = HashSet::new();
        let a = found(
            "chainsaw.InventoryManager",
            "<CurrPTAS>k__BackingField",
            "money",
            ModValueType::Int,
            Some(ModValue::Int(1320)),
        )
        .to_mod(&mut taken);
        let b = found(
            "chainsaw.InGameShopManager",
            "<CurrSpinelCount>k__BackingField",
            "money",
            ModValueType::Int,
            Some(ModValue::Int(2)),
        )
        .to_mod(&mut taken);
        assert_eq!(
            (a["id"].as_str(), b["id"].as_str()),
            (Some("set-ptas"), Some("set-spinel"))
        );
    }

    #[test]
    fn adding_keeps_the_file_and_skips_known_targets() {
        let repo = include_str!("../../../examples/repo.json");
        // Set Money in examples/repo.json already has this target.
        let mut same = found(
            "StatsManager",
            "instance.runStats[currency]",
            "money",
            ModValueType::Int,
            None,
        );
        same.scope = Scope::Static;
        let new = found(
            "PlayerController",
            "MoveSpeed",
            "speed",
            ModValueType::Float,
            Some(ModValue::Float(3.0)),
        );
        let text = add_to_file(repo, &[same, new]).unwrap();
        let before = modfile::parse(repo).unwrap();
        let after = modfile::parse(&text).unwrap();
        assert_eq!(after.mods.len(), before.mods.len() + 1);
        assert_eq!(after.game, before.game);
        assert_eq!(after.mods.last().unwrap().id, "set-speed");
    }

    #[test]
    fn removes_one_cheat_and_keeps_the_rest() {
        let repo = include_str!("../../../examples/repo.json");
        let before = modfile::parse(repo).unwrap();
        let gone = before.mods[0].id.clone();
        let text = remove_mod(repo, &gone).unwrap();
        let after = modfile::parse(&text).unwrap();
        assert_eq!(after.mods.len(), before.mods.len() - 1);
        assert!(after.mods.iter().all(|m| m.id != gone));
        assert_eq!(after.game, before.game);
        assert!(remove_mod(repo, "no-such-cheat").is_err());
    }

    #[test]
    fn ids_stay_valid_and_unique() {
        let mut taken = HashSet::new();
        let long = "x".repeat(200);
        for _ in 0..3 {
            let s = found(&long, &long, "needs", ModValueType::Float, None);
            let m = s.to_mod(&mut taken);
            let id = m["id"].as_str().unwrap();
            assert!(id.len() <= MAX_ID, "{id}");
            assert!(!id.starts_with('-') && !id.ends_with('-'));
        }
        assert_eq!(
            slug("Infinite health (Player.hp)"),
            "infinite-health-player-hp"
        );
        assert_eq!(nice_max(37.0), 50.0);
        assert_eq!(nice_max(0.0), 10.0);
        assert_eq!(nice_max(120.0), 250.0);
    }

    #[test]
    fn a_detection_meter_is_kept_empty() {
        let mut taken = HashSet::new();
        let s = found(
            "PlayerController",
            "instance.detectionPercent",
            "detection",
            ModValueType::Float,
            Some(ModValue::Float(0.4)),
        );
        let m = s.to_mod(&mut taken);
        assert_eq!(m["name"], "No detection");
        assert_eq!(m["type"], "freeze");
        assert_eq!(m["value"], 0.0);

        let noise = found(
            "Player",
            "noiseLevel",
            "visibility",
            ModValueType::Int,
            None,
        );
        let m = noise.to_mod(&mut taken);
        assert_eq!(m["name"], "No noise level");
        assert_eq!(m["value"], 0);
    }

    #[test]
    fn shooting_and_movement_cheats_read_right() {
        use ModValueType::{Bool, Float};
        let mut taken = HashSet::new();
        let reload = found(
            "Weapon",
            "ReloadTime",
            "reload",
            Float,
            Some(ModValue::Float(2.5)),
        );
        let m = reload.to_mod(&mut taken);
        assert_eq!(m["name"], "No reload");
        assert_eq!(m["type"], "freeze");
        assert_eq!(m["value"], 0.0);
        assert_eq!(m["category"], "combat");

        let faster = found(
            "Weapon",
            "ReloadSpeed",
            "reload",
            Float,
            Some(ModValue::Float(1.0)),
        );
        let m = faster.to_mod(&mut taken);
        assert_eq!(m["name"], "Set reload speed");
        assert_eq!(m["type"], "slider");

        let delay = found(
            "Weapon",
            "FireDelay",
            "fire-rate",
            Float,
            Some(ModValue::Float(0.2)),
        );
        assert_eq!(delay.to_mod(&mut taken)["name"], "Rapid fire");

        let walk = found(
            "LocalPlayer",
            "MaxWalkSpeed",
            "walk-speed",
            Float,
            Some(ModValue::Float(600.0)),
        );
        let m = walk.to_mod(&mut taken);
        assert_eq!(m["name"], "Set walk speed");
        assert_eq!(m["category"], "movement");
        assert_eq!(m["max"], 5000.0);

        let noclip = found(
            "Player",
            "bNoClip",
            "noclip",
            Bool,
            Some(ModValue::Bool(false)),
        );
        assert_eq!(noclip.to_mod(&mut taken)["name"], "No clip");
        let instant = found("Player", "bInstantReload", "switch-reload", Bool, None);
        let m = instant.to_mod(&mut taken);
        assert_eq!(m["name"], "Instant reload");
        assert_eq!(m["type"], "toggle");

        let wanted = found(
            "PlayerInfo",
            "WantedLevel",
            "detection",
            ModValueType::Int,
            None,
        );
        let m = wanted.to_mod(&mut taken);
        assert_eq!(m["name"], "No detection");
        assert_eq!(m["category"], "stealth");
    }

    #[test]
    fn a_value_found_by_playing_becomes_a_memory_cheat() {
        let game = DraftGame {
            name: "Old Game".into(),
            exe: "OldGame.exe".into(),
            engine: Engine::Memory,
            steam_app_id: None,
        };
        let text = to_text(&new_file(&game, vec![]));
        let find = MemoryFind {
            label: "Ammo in the magazine".into(),
            kind: "ammo".into(),
            module: "OldGame.exe".into(),
            offset: 0x1A2B0,
            value_type: "i32".into(),
            value: 30.0,
            frozen: true,
        };
        let text = add_memory_mod(&text, &find).unwrap();
        let text = add_memory_mod(&text, &find).unwrap();
        let file = modfile::parse(&text).unwrap();
        assert_eq!(file.mods.len(), 2);
        assert_eq!(file.mods[0].name, "Keep ammo in the magazine");
        assert_ne!(file.mods[0].id, file.mods[1].id);
    }

    #[test]
    fn a_broken_file_is_an_error() {
        assert!(add_to_file("{ nope", &[]).is_err());
        assert!(add_to_file("{\"schema\":1}", &[]).is_err());
    }
}

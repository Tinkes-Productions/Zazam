//! What a field's name says about it, for Find values in every engine.
//!
//! The kinds of values (health, ammo, reload, walk speed, detection, money
//! and so on), the words that name them and how each becomes a cheat are in
//! one file, `data/value-kinds.json`. The app reads it here, for games Zazam
//! reads from outside (Unreal) and to turn finds into cheats; the plugin
//! gets the same rules in `ValueKinds.g.cs`, which a test makes from the
//! same file. So `CurrentHealth`, `m_Health`, `HP` and `bGodMode` mean the
//! same in every game and every engine.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::guided::Guide;

/// The kinds file, as text. The plugin's tables are made from it.
pub const KINDS_JSON: &str = include_str!("../data/value-kinds.json");

/// The smallest score a value needs to be suggested.
pub const MIN_SCORE: i32 = 8;

/// What [`classify`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameMatch {
    /// `health`, `money` and so on; bool switches are `god`, `stealth`, or
    /// `switch-` and a kind, like `switch-ammo` for `bInfiniteAmmo`.
    pub kind: String,
    pub score: i32,
    /// A limit (`MaxHealth`) rather than the value itself.
    pub max: bool,
}

/// Every kind of value, the groups they are shown in and the name rules.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Taxonomy {
    pub min_score: i32,
    pub groups: Vec<Group>,
    pub kinds: Vec<KindDef>,
    /// Searches that find a kind of value in any game while the user plays,
    /// for games whose values have no names (see [`crate::guided`]).
    #[serde(default)]
    pub guides: Vec<Guide>,
    pub member_penalty: HashMap<String, i32>,
    pub class_bonus: HashMap<String, i32>,
    pub class_penalty: HashMap<String, i32>,
    pub max_words: Vec<String>,
    pub current_words: Vec<String>,
    pub switch_words: Vec<String>,
    /// First words that make a bool a state, not a switch: `bIsReloading`.
    pub not_switch_words: Vec<String>,
}

/// What players look for in a game: Shooting, Movement, Money and so on.
#[derive(Debug, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    /// The cheats this group should have when the game has the thing at
    /// all, like "Infinite ammo" and "No reload" for Shooting.
    pub wants: Vec<Want>,
}

/// A cheat a group should have, and the kinds of values that give it.
#[derive(Debug, Deserialize)]
pub struct Want {
    pub label: String,
    pub kinds: Vec<String>,
    /// Guided searches that find it in any game, by playing.
    #[serde(default)]
    pub guides: Vec<String>,
}

/// One kind of value.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KindDef {
    pub id: String,
    pub label: String,
    pub group: String,
    /// The mod file category its cheats go in.
    pub category: String,
    pub score: i32,
    /// Only ever a bool switch, like god mode.
    #[serde(default)]
    pub switch_only: bool,
    pub words: Vec<String>,
    /// Words in a row, like `walk speed` in `MaxWalkSpeed`. A phrase beats
    /// a single word, so `ReloadSpeed` is reload, not speed.
    #[serde(default)]
    pub phrases: Vec<String>,
    /// Words that usually make a value less likely, but not for this kind:
    /// `time` in `ReloadTime`.
    #[serde(default)]
    pub keep: Vec<String>,
    pub plan: PlanDef,
    /// What the cheat calls it: `Infinite {noun}`. Empty: the value's own name.
    pub noun: String,
    /// A fixed cheat name, like `No reload`.
    #[serde(default)]
    pub name: Option<String>,
    /// Other plans for names with certain words: `ReloadSpeed` is better
    /// made higher than kept at 0, `CraftCost` makes crafting free.
    #[serde(default)]
    pub alts: Vec<AltPlan>,
}

/// How a kind of value becomes a cheat.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum PlanDef {
    /// Keep it at a value, like full health.
    Freeze { fallback: f64 },
    /// Let the user pick a number from 0 to `max`, or to the value now
    /// times `factor`.
    Slider {
        #[serde(default)]
        max: Option<f64>,
        #[serde(default)]
        factor: Option<f64>,
    },
    /// A bool kept true while on.
    Toggle,
    /// Keep a value that works against the player at 0, like detection.
    Zero,
}

/// A plan used instead of the kind's own when the name has one of `words`.
#[derive(Debug, Deserialize)]
pub struct AltPlan {
    pub words: Vec<String>,
    pub plan: PlanDef,
    #[serde(default)]
    pub noun: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

impl KindDef {
    /// The plan, noun and fixed name for a value named with `words`.
    pub fn plan_for(&self, words: &[String]) -> (PlanDef, &str, Option<&str>) {
        for alt in &self.alts {
            if words.iter().any(|w| alt.words.contains(w)) {
                return (
                    alt.plan,
                    alt.noun.as_deref().unwrap_or(&self.noun),
                    alt.name.as_deref(),
                );
            }
        }
        (self.plan, &self.noun, self.name.as_deref())
    }
}

impl Taxonomy {
    /// The kind with this id; `switch-ammo` is `ammo`.
    pub fn kind(&self, id: &str) -> Option<&KindDef> {
        let id = id.strip_prefix("switch-").unwrap_or(id);
        self.kinds.iter().find(|k| k.id == id)
    }

    pub fn guide(&self, id: &str) -> Option<&Guide> {
        self.guides.iter().find(|g| g.id == id)
    }

    pub fn group(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }
}

/// The kinds file, read once.
pub fn taxonomy() -> &'static Taxonomy {
    static TAXONOMY: OnceLock<Taxonomy> = OnceLock::new();
    // The file is part of the build and checked by a test; if it ever
    // failed to read, Find values would find nothing rather than crash.
    TAXONOMY.get_or_init(|| serde_json::from_str(KINDS_JSON).unwrap_or_default())
}

/// The kind of value `member` stands for and how good a candidate it is,
/// or `None` if the name says nothing useful. `context` holds the class
/// names around it, like `PlayerHealthComponent`.
pub fn classify(member: &str, context: &[&str], is_bool: bool) -> Option<NameMatch> {
    let t = taxonomy();
    let member = struct_member_name(member);
    if is_constant(member) || is_generated(member) {
        return None;
    }
    let words = words(member);
    if words.is_empty() {
        return None;
    }
    let store = match store_around(context) {
        Store::Kept => !is_bool,
        // Limits, start values or a bonus of each resource: not cheats.
        Store::Other => return None,
        Store::None => false,
    };
    let kind = match find_kind(t, &words) {
        // Food, water or energy kept in a store are amounts of a resource,
        // not the player's hunger or stamina.
        Some(kind) if store && kind.group != "money" => t.kind("resources")?,
        Some(kind) => kind,
        // Whatever a store's plain members are called, they are its
        // amounts: Fallout Shelter keeps caps as Nuka beside Food.
        None if store && words.len() <= 3 => t.kind("resources")?,
        None => return None,
    };
    if counts_kinds_of_its_class(&words, context) {
        return None;
    }
    let mut is_switch = false;
    if is_bool {
        // A bool is a switch: bGodMode, or bInfiniteAmmo. Not bIsHealthLow
        // or bIsReloading.
        let state = t.not_switch_words.contains(&words[0]);
        is_switch =
            kind.switch_only || (!state && words.iter().any(|w| t.switch_words.contains(w)));
        if !is_switch {
            return None;
        }
    } else if kind.switch_only {
        return None;
    }

    let mut score = kind.score;
    let mut max = false;
    for word in &words {
        if let Some(penalty) = t.member_penalty.get(word)
            && !kind.keep.contains(word)
        {
            score -= penalty;
        }
        if t.max_words.contains(word) {
            max = true;
        }
        if t.current_words.contains(word) {
            score += 2;
        }
    }
    for pair in words.windows(2) {
        let joined = format!("{}{}", pair[0], pair[1]);
        if let Some(penalty) = t.member_penalty.get(&joined) {
            score -= penalty;
        }
    }
    if max {
        score -= 3;
    }
    let around = context_score(context);
    // A speed is the player's only where the names around it say so: a
    // character's navigation or an animation has speeds too.
    if kind.group == "movement" && around <= 0 {
        return None;
    }
    // The world's time, weather or spawns are not kept on the player.
    if kind.group == "world" && kind.id != "gravity" && on_the_player(context) {
        return None;
    }
    score += around;
    if score < t.min_score {
        return None;
    }
    let kind = if is_switch && !kind.switch_only {
        format!("switch-{}", kind.id)
    } else {
        kind.id.clone()
    };
    Some(NameMatch { kind, score, max })
}

/// Values that Find values once offered but never are a cheat, whatever the
/// game: the count of a class's kinds (`GameResources.s_numResources`, which
/// sizes the game's tables), anything in analytics or telemetry classes
/// (Swrve), and a store's limits or start values. `path` is the mod file's
/// path; its last member is the value. Used to take such cheats out of mod
/// files saved by older versions.
pub fn never_a_cheat(class: &str, path: &str) -> bool {
    let t = taxonomy();
    let members: Vec<&str> = path
        .split('.')
        .map(|part| part.split('[').next().unwrap_or(part))
        .filter(|part| !part.is_empty())
        .collect();
    let Some((last, held)) = members.split_last() else {
        return false;
    };
    let mut context = vec![class];
    context.extend_from_slice(held);
    let member = words(struct_member_name(last));
    let analytics = words(split_namespace(class).1)
        .iter()
        .any(|w| t.class_penalty.get(w).is_some_and(|&p| p >= 20));
    counts_kinds_of_its_class(&member, &context)
        || analytics
        || (!held.is_empty() && store_around(&context) == Store::Other)
}

/// Words that name a store of the game's resources, as a class or as the
/// member that holds it: `GameResources`, `m_storage`, `Stockpile`.
const STORE_WORDS: [&str; 5] = ["resources", "storage", "stockpile", "stock", "supplies"];
/// A store held under one of these words is not what the player has: the
/// limits (`m_maxResources`), a bonus, the start values or the last change.
const NOT_THE_STORE: [&str; 4] = ["bonus", "delta", "base", "change"];

#[derive(PartialEq)]
enum Store {
    /// No store of resources around the value.
    None,
    /// What the store keeps now: Fallout Shelter's `Vault.m_storage.m_resources`.
    Kept,
    /// The same table used for something else: its limits
    /// (`m_maxResources`), start values, a bonus or the last change.
    Other,
}

fn store_around(context: &[&str]) -> Store {
    let t = taxonomy();
    let mut store = false;
    let mut other = false;
    for part in context {
        for word in words(split_namespace(part).1) {
            store |= STORE_WORDS.contains(&word.as_str());
            other |= NOT_THE_STORE.contains(&word.as_str())
                || t.max_words.contains(&word)
                || t.member_penalty.contains_key(&word);
        }
    }
    match (store, other) {
        (false, _) => Store::None,
        (true, false) => Store::Kept,
        (true, true) => Store::Other,
    }
}

/// `GameResources.s_numResources` is how many kinds of resource the game
/// has, the length of its resource table: a "num" member named after its
/// own class. Changing it crashed Fallout Shelter.
fn counts_kinds_of_its_class(words: &[String], context: &[&str]) -> bool {
    if !words.iter().any(|w| w == "num") {
        return false;
    }
    context.iter().any(|part| {
        let class = self::words(split_namespace(part).1);
        words
            .iter()
            .any(|w| w != "num" && w.len() > 2 && class.contains(w))
    })
}

/// `DARKENING_SPEED`, `LOW_HEALTH_THRESHOLD`: capital words joined by `_`
/// name a constant of the game's code, not a value. `HP` alone is a value.
fn is_constant(member: &str) -> bool {
    let name = member.trim_matches('_');
    name.contains('_')
        && name.chars().any(|c| c.is_ascii_uppercase())
        && !name.chars().any(char::is_lowercase)
}

/// A blueprint struct's member is stored as `AvailableEnergy_2_C5BC05CA...`
/// (name, number, 32-digit id): its name is `AvailableEnergy`. Other names
/// come back as they are.
pub fn struct_member_name(member: &str) -> &str {
    let hex = |p: &str| p.len() == 32 && p.chars().all(|c| c.is_ascii_hexdigit());
    let mut parts = member.rsplitn(3, '_');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(id), Some(number), Some(name))
            if hex(id)
                && !number.is_empty()
                && number.chars().all(|c| c.is_ascii_digit())
                && !name.is_empty() =>
        {
            name
        }
        _ => member,
    }
}

/// `ShieldRegenTimeline_Pitch_4F1C...`: a name the engine made, ending in a
/// 32-digit id, belongs to an animation track, not a value.
fn is_generated(member: &str) -> bool {
    member
        .split('_')
        .any(|part| part.len() == 32 && part.chars().all(|c| c.is_ascii_hexdigit()))
}

/// How much the names around a value say it is the player's.
pub fn context_score(context: &[&str]) -> i32 {
    let t = taxonomy();
    let mut bonus = 0;
    let mut malus = 0;
    for part in context {
        // `snow.player.EquipSkillParameter`: a namespace can say what a class
        // is not (`app.gui`), but only the class's own name says it is the
        // player's. A script path (`res://player/hp.gd`) is read whole.
        let (space, name) = split_namespace(part);
        for (text, own) in [(space, false), (name, true)] {
            let split = words(text);
            // Two words read as one too: UserData is "userdata".
            let joined = split.windows(2).map(|w| format!("{}{}", w[0], w[1]));
            for word in split.iter().cloned().chain(joined) {
                if let Some(&b) = t.class_bonus.get(&word)
                    && own
                {
                    bonus = bonus.max(b);
                }
                if let Some(&p) = t.class_penalty.get(&word) {
                    malus = malus.max(p);
                }
            }
        }
    }
    bonus - malus
}

/// `snow.player.Hud` is the namespace `snow.player` and the class `Hud`. The
/// dots of a script path (`res://hud.gd`) or of a generic's argument
/// (`List<app.Item>`) part nothing.
fn split_namespace(part: &str) -> (&str, &str) {
    if part.contains('/') {
        return ("", part);
    }
    let head = part.split('<').next().unwrap_or(part);
    match head.rfind('.') {
        Some(dot) => (&part[..dot], &part[dot + 1..]),
        None => ("", part),
    }
}

/// The names around a value say it belongs to the player's character:
/// `PlayerCharacter`, `HeroStats`. A world value (time of day, weather) found
/// there is something else, like a play timer.
fn on_the_player(context: &[&str]) -> bool {
    let t = taxonomy();
    context.iter().any(|part| {
        words(split_namespace(part).1)
            .iter()
            .any(|w| t.class_bonus.get(w).is_some_and(|&b| b >= 6))
    })
}

/// A phrase's words, with the longest phrases first.
fn phrases(t: &Taxonomy) -> &'static [(Vec<String>, usize)] {
    static PHRASES: OnceLock<Vec<(Vec<String>, usize)>> = OnceLock::new();
    PHRASES.get_or_init(|| {
        let mut list: Vec<(Vec<String>, usize)> = t
            .kinds
            .iter()
            .enumerate()
            .flat_map(|(i, k)| {
                k.phrases
                    .iter()
                    .map(move |p| (p.split(' ').map(str::to_string).collect(), i))
            })
            .collect();
        list.sort_by_key(|(words, _)| {
            std::cmp::Reverse(words.iter().map(String::len).sum::<usize>())
        });
        list
    })
}

fn find_kind<'a>(t: &'a Taxonomy, words: &[String]) -> Option<&'a KindDef> {
    // Phrases first: MaxWalkSpeedCrouched is crouch speed, not walk speed.
    for (phrase, kind) in phrases(t) {
        let in_a_row = words.windows(phrase.len()).any(|w| w == phrase.as_slice());
        // Written as one word: "maxwalkspeed".
        let glued = phrase.len() > 1 && glued_in(words, &phrase.concat());
        if in_a_row || glued {
            return t.kinds.get(*kind);
        }
    }
    for rule in &t.kinds {
        if words.iter().any(|w| rule.words.contains(w)) {
            return Some(rule);
        }
    }
    // A kind's word written in parts (HitPoint is "hitpoint") or inside a
    // name written in lower case ("currenthealth").
    t.kinds
        .iter()
        .find(|rule| rule.words.iter().any(|w| glued_in(words, w)))
}

/// `text` is in the name as whole words written together (`Hit`, `Point`
/// is "hitpoint"), or inside one word of five letters or more written in
/// lower case ("currenthealth"). Never across a word's edge: PreLoading
/// is not "reloading".
fn glued_in(words: &[String], text: &str) -> bool {
    // A name in one lower-case word may hold the text anywhere ("currenthealth");
    // a word of a longer name only at its start ("healthpoints"), so that
    // PreloadTimer is not "reload".
    let inside = |w: &String| {
        if words.len() == 1 {
            w.contains(text)
        } else {
            w.starts_with(text)
        }
    };
    if text.len() >= 5 && words.iter().any(inside) {
        return true;
    }
    (0..words.len()).any(|start| {
        let mut run = String::new();
        for w in &words[start..] {
            run.push_str(w);
            if run.len() >= text.len() {
                return run == text;
            }
        }
        false
    })
}

/// The words of a name in lower case: `m_CurrentHP` is `current`, `hp`.
/// Unreal's `b` before a bool (`bGodMode`) and `BP_`/`_C` around Blueprint
/// class names are dropped.
pub fn words(name: &str) -> Vec<String> {
    let mut text = name;
    if let Some(rest) = text.strip_prefix("m_") {
        text = rest;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphabetic() {
            if !current.is_empty() {
                words.push(current.to_lowercase());
                current.clear();
            }
            continue;
        }
        if c.is_uppercase() && !current.is_empty() {
            let before = chars[i - 1];
            let next_is_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            // "currentHP" splits before H; "HPRegen" splits before R.
            if before.is_lowercase() || (before.is_uppercase() && next_is_lower) {
                words.push(current.to_lowercase());
                current.clear();
            }
        }
        current.push(c);
    }
    if !current.is_empty() {
        words.push(current.to_lowercase());
    }
    // Unreal names: bGodMode, BP_PlayerCharacter_C.
    if words.len() > 1 && (words[0] == "b" || words[0] == "bp") {
        words.remove(0);
    }
    if words.len() > 1 && words.last().is_some_and(|w| w == "c") {
        words.pop();
    }
    words
}

/// The plugin's copy of the rules, as C#. A test keeps
/// `payload/PayloadCore/ValueKinds.g.cs` the same as this.
pub fn csharp_tables() -> String {
    let t = taxonomy();
    let list = |items: &[String]| {
        items
            .iter()
            .map(|w| format!("\"{w}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let table = |map: &HashMap<String, i32>| {
        let mut entries: Vec<_> = map.iter().collect();
        entries.sort();
        entries
            .iter()
            .map(|(w, s)| format!("            {{ \"{w}\", {s} }},\n"))
            .collect::<String>()
    };
    let mut out = String::new();
    out.push_str("// Made from crates/core/data/value-kinds.json by a zazam-core test.\n");
    out.push_str("// Do not edit: change the JSON file and run\n");
    out.push_str("// ZAZAM_UPDATE_GENERATED=1 cargo test -p zazam-core value_names\n");
    out.push_str("#nullable enable\nusing System.Collections.Generic;\n\n");
    out.push_str("namespace Zazam.PayloadCore\n{\n");
    out.push_str("    /// <summary>The kinds of values Find values looks for, the same as the app's.</summary>\n");
    out.push_str("    internal static class ValueKinds\n    {\n");
    out.push_str(&format!(
        "        public const int MinScore = {};\n\n",
        t.min_score
    ));
    out.push_str("        public static readonly KindRule[] Kinds =\n        {\n");
    for k in &t.kinds {
        out.push_str(&format!(
            "            new KindRule(\"{}\", \"{}\", {}, {}, new[] {{ {} }}, new string[] {{ {} }}, new string[] {{ {} }}),\n",
            k.id,
            k.group,
            k.score,
            if k.switch_only { "true" } else { "false" },
            list(&k.words),
            list(&k.phrases),
            list(&k.keep),
        ));
    }
    out.push_str("        };\n\n");
    for (name, map) in [
        ("MemberPenalty", &t.member_penalty),
        ("ClassBonus", &t.class_bonus),
        ("ClassPenalty", &t.class_penalty),
    ] {
        out.push_str(&format!(
            "        public static readonly Dictionary<string, int> {name} = new Dictionary<string, int>(System.StringComparer.Ordinal)\n        {{\n{}        }};\n\n",
            table(map)
        ));
    }
    for (name, words) in [
        ("MaxWords", &t.max_words),
        ("CurrentWords", &t.current_words),
        ("SwitchWords", &t.switch_words),
        ("NotSwitchWords", &t.not_switch_words),
    ] {
        out.push_str(&format!(
            "        public static readonly HashSet<string> {name} = new HashSet<string>(System.StringComparer.Ordinal) {{ {} }};\n",
            list(words)
        ));
    }
    out.push_str("    }\n}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kinds_file_is_sound() {
        let t = taxonomy();
        assert_eq!(t.min_score, MIN_SCORE);
        let mut ids = std::collections::HashSet::new();
        for k in &t.kinds {
            assert!(ids.insert(&k.id), "{} twice", k.id);
            assert!(
                t.group(&k.group).is_some(),
                "{}: no group {}",
                k.id,
                k.group
            );
            assert!(
                [
                    "player",
                    "combat",
                    "movement",
                    "stealth",
                    "inventory",
                    "crafting",
                    "vehicles",
                    "world",
                    "stats",
                    "other"
                ]
                .contains(&k.category.as_str()),
                "{}: category {}",
                k.id,
                k.category
            );
            for w in k.words.iter().chain(&k.keep) {
                assert_eq!(w, &w.to_lowercase(), "{}", k.id);
                assert!(!w.contains(' '), "{}: '{w}' is a phrase", k.id);
            }
        }
        assert!(!t.guides.is_empty());
        for guide in &t.guides {
            assert!(
                !guide.steps.is_empty() && !guide.types.is_empty(),
                "{}",
                guide.id
            );
            assert!(
                guide.kind == "other" || t.kind(&guide.kind).is_some(),
                "{}",
                guide.id
            );
        }
        for g in &t.groups {
            for want in &g.wants {
                for kind in &want.kinds {
                    assert!(t.kind(kind).is_some(), "{}: no kind {kind}", g.id);
                }
                for guide in &want.guides {
                    assert!(t.guide(guide).is_some(), "{}: no guide {guide}", g.id);
                }
            }
        }
    }

    #[test]
    fn a_stores_members_are_its_amounts() {
        let kept = [
            "Vault",
            "m_storage",
            "VaultStorage",
            "m_resources",
            "GameResources",
        ];
        for name in ["m_nuka", "m_food", "m_power", "m_stimPack"] {
            assert_eq!(
                classify(name, &kept, false).map(|m| m.kind).as_deref(),
                Some("resources"),
                "{name}"
            );
        }
        assert!(classify("m_dummyUltracite", &kept, false).is_none());
        for holder in [
            "m_maxResources",
            "m_InitialResources",
            "m_bonusResources",
            "m_lastDelta",
        ] {
            let other = [
                "Vault",
                "m_storage",
                "VaultStorage",
                holder,
                "GameResources",
            ];
            assert!(classify("m_food", &other, false).is_none(), "{holder}");
            assert!(classify("m_nuka", &other, false).is_none(), "{holder}");
        }
        // Without a store around them food is still a need.
        assert_eq!(
            classify("food", &["PlayerStats"], false).unwrap().kind,
            "needs"
        );
    }

    #[test]
    fn cheats_that_never_work_are_known() {
        assert!(never_a_cheat("GameResources", "s_numResources"));
        assert!(never_a_cheat("SwrveIntegration", "m_swrveResourcesVersion"));
        assert!(never_a_cheat("SwrveEventsManager", "m_initialFoodAmount"));
        assert!(never_a_cheat(
            "Vault",
            "m_storage.m_maxResources.m_Resources[1]"
        ));
        assert!(!never_a_cheat(
            "Vault",
            "m_storage.m_resources.m_Resources[0]"
        ));
        assert!(!never_a_cheat("GameFlowManager", "MoveSpeedValue"));
        assert!(!never_a_cheat("PlayerController", "stats.stamina"));
        assert!(!never_a_cheat(
            "chainsaw.InventoryManager",
            "<CurrPTAS>k__BackingField"
        ));
    }

    #[test]
    fn the_plugin_has_the_same_rules() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../payload/PayloadCore/ValueKinds.g.cs"
        );
        let made = csharp_tables();
        if std::env::var_os("ZAZAM_UPDATE_GENERATED").is_some() {
            std::fs::write(path, &made).unwrap();
        }
        let file = std::fs::read_to_string(path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            file == made,
            "payload/PayloadCore/ValueKinds.g.cs is out of date: run ZAZAM_UPDATE_GENERATED=1 cargo test -p zazam-core value_names"
        );
    }

    #[test]
    fn splits_names_into_words() {
        assert_eq!(words("m_CurrentHP"), ["current", "hp"]);
        assert_eq!(words("HPRegen"), ["hp", "regen"]);
        assert_eq!(words("bGodMode"), ["god", "mode"]);
        assert_eq!(words("BP_PlayerCharacter_C"), ["player", "character"]);
    }

    fn kind(member: &str, context: &str, is_bool: bool) -> Option<String> {
        classify(member, &[context], is_bool).map(|m| m.kind)
    }

    #[test]
    fn finds_the_players_values() {
        let health = classify("Health", &["PlayerHealthComponent"], false).unwrap();
        assert_eq!(health.kind, "health");
        assert!(!health.max);
        let max = classify("MaxHealth", &["PlayerHealthComponent"], false).unwrap();
        assert!(max.max && max.score < health.score);
        assert_eq!(kind("bGodMode", "PlayerCharacter", true).unwrap(), "god");
        assert_eq!(
            kind("bInfiniteAmmo", "PlayerCharacter", true).unwrap(),
            "switch-ammo"
        );
        assert_eq!(kind("Credits", "FSDPlayerState", false).unwrap(), "money");
    }

    #[test]
    fn finds_shooting_values() {
        assert_eq!(kind("ammoInClip", "PlayerWeapon", false).unwrap(), "ammo");
        assert_eq!(kind("CurrentAmmoCount", "Gun", false).unwrap(), "ammo");
        assert_eq!(
            kind("ReloadTime", "AmmoDrivenWeapon", false).unwrap(),
            "reload"
        );
        assert_eq!(
            kind("reloadDuration", "PlayerGun", false).unwrap(),
            "reload"
        );
        assert_eq!(
            kind("ReloadSpeedMultiplier", "Weapon", false).unwrap(),
            "reload"
        );
        assert_eq!(
            kind("bInstantReload", "PlayerCharacter", true).unwrap(),
            "switch-reload"
        );
        assert_eq!(kind("bIsReloading", "PlayerWeapon", true), None);
        assert_eq!(kind("RateOfFire", "Weapon", false).unwrap(), "fire-rate");
        assert_eq!(kind("fireDelay", "PlayerGun", false).unwrap(), "fire-rate");
        assert_eq!(kind("RecoilScale", "Weapon", false).unwrap(), "recoil");
        assert_eq!(kind("SpreadAngle", "Weapon", false).unwrap(), "spread");
        assert_eq!(kind("bHasNoAmmo", "PlayerWeapon", true), None);
    }

    #[test]
    fn finds_movement_values() {
        assert_eq!(kind("MaxWalkSpeed", "Player", false).unwrap(), "walk-speed");
        assert_eq!(
            kind("MaxWalkSpeedCrouched", "Player", false).unwrap(),
            "crouch-speed"
        );
        assert_eq!(
            kind("walkSpeed", "PlayerMovement", false).unwrap(),
            "walk-speed"
        );
        assert_eq!(
            kind("m_RunSpeed", "FirstPersonController", false).unwrap(),
            "run-speed"
        );
        assert_eq!(
            kind("sprintSpeed", "PlayerController", false).unwrap(),
            "run-speed"
        );
        assert_eq!(
            kind("SprintSpeedMultiplier", "Player", false).unwrap(),
            "run-speed"
        );
        assert_eq!(
            kind("moveSpeed", "PlayerController", false).unwrap(),
            "walk-speed"
        );
        assert_eq!(kind("JumpZVelocity", "Player", false).unwrap(), "jump");
        assert_eq!(kind("GravityScale", "Player", false).unwrap(), "gravity");
        assert_eq!(kind("bNoClip", "PlayerController", true).unwrap(), "noclip");
        // Sprinting stamina is stamina, not speed.
        assert_eq!(kind("SprintStamina", "Player", false).unwrap(), "stamina");
    }

    #[test]
    fn finds_detection_and_money() {
        assert_eq!(
            kind("detectionLevel", "PlayerStealth", false).unwrap(),
            "detection"
        );
        assert_eq!(
            kind("WantedLevel", "PlayerInfo", false).unwrap(),
            "detection"
        );
        assert_eq!(
            kind("bDisableDetection", "Player", true).unwrap(),
            "switch-detection"
        );
        assert_eq!(
            kind("Scrap", "PlayerInventory", false).unwrap(),
            "resources"
        );
        assert_eq!(kind("Gold", "PlayerWallet", false).unwrap(), "money");
        assert_eq!(
            kind("SkillPoints", "PlayerStats", false).unwrap(),
            "ability-points"
        );
        assert_eq!(
            kind("CurrentMana", "PlayerCharacter", false).unwrap(),
            "mana"
        );
    }

    #[test]
    fn finds_every_other_category() {
        assert_eq!(
            kind("CraftingTime", "PlayerCrafting", false).unwrap(),
            "crafting"
        );
        assert_eq!(
            kind("bFreeCrafting", "PlayerController", true).unwrap(),
            "switch-crafting"
        );
        assert_eq!(
            kind("BuildCost", "PlayerBuilding", false).unwrap(),
            "building"
        );
        assert_eq!(
            kind("AbilityCooldown", "PlayerAbilities", false).unwrap(),
            "cooldown"
        );
        assert_eq!(
            kind("TimeOfDay", "SkyManager", false).unwrap(),
            "time-of-day"
        );
        assert_eq!(
            kind("TimeScale", "GameManager", false).unwrap(),
            "game-speed"
        );
        assert_eq!(
            kind("RainIntensity", "WeatherSystem", false).unwrap(),
            "weather"
        );
        assert_eq!(kind("SpawnRate", "GameMode", false).unwrap(), "spawn");
        assert_eq!(
            kind("bFreezeAI", "CheatManager", true).unwrap(),
            "ai-freeze"
        );
        assert_eq!(kind("NitroAmount", "PlayerCar", false).unwrap(), "vehicle");
        assert_eq!(kind("Fuel", "PlayerVehicle", false).unwrap(), "vehicle");
        assert_eq!(
            kind("MaxStackSize", "ItemData", false).unwrap(),
            "stack-size"
        );
        assert_eq!(
            kind("Durability", "PlayerWeapon", false).unwrap(),
            "durability"
        );
        assert_eq!(kind("PlayerLevel", "PlayerStats", false).unwrap(), "level");
        assert_eq!(kind("Hunger", "PlayerVitals", false).unwrap(), "needs");
        assert_eq!(kind("bUnlockAll", "CheatManager", true).unwrap(), "unlock");
        let t = taxonomy();
        let craft = t.kind("crafting").unwrap();
        assert_eq!(craft.plan_for(&words("CraftCost")).2, Some("Free crafting"));
    }

    #[test]
    fn plans_follow_the_name() {
        let t = taxonomy();
        let reload = t.kind("reload").unwrap();
        let (plan, _, name) = reload.plan_for(&words("ReloadTime"));
        assert_eq!(plan, PlanDef::Zero);
        assert_eq!(name, Some("No reload"));
        let (plan, noun, _) = reload.plan_for(&words("ReloadSpeed"));
        assert!(matches!(plan, PlanDef::Slider { .. }));
        assert_eq!(noun, "reload speed");
        let fire = t.kind("fire-rate").unwrap();
        assert_eq!(fire.plan_for(&words("FireDelay")).0, PlanDef::Zero);
    }

    #[test]
    fn reads_words_written_together_but_not_across_words() {
        // HitPoint is "hitpoint"; a lower-case name has its words inside.
        assert_eq!(
            kind("CurrentHitPoint", "PlayerContext", false).unwrap(),
            "health"
        );
        assert_eq!(
            kind("currenthealth", "PlayerStats", false).unwrap(),
            "health"
        );
        assert_eq!(
            kind("maxwalkspeed", "PlayerMovement", false).unwrap(),
            "walk-speed"
        );
        // Not a word that only shows up across two: PreLoading, PreloadTimer.
        assert_eq!(
            classify("PreLoadingWaitFrameCounter", &["GimmickManager"], false),
            None
        );
        assert_ne!(
            kind("PreloadTimer", "PlayerLoader", false).as_deref(),
            Some("reload")
        );
    }

    /// Minecraft Dungeons and CODE VEIN at their main menus: widgets, blueprint
    /// constants and look settings that read like health, money or ammo.
    #[test]
    fn leaves_out_what_two_unreal_games_showed() {
        let none = |member: &str, context: &[&str]| {
            assert_eq!(
                classify(member, context, false),
                None,
                "{member} in {context:?}"
            );
        };
        none("DARKENING_SPEED", &["UMG_PartyPlayerPortrait_C"]);
        none(
            "LOW_HEALTH_PERCENTAGE_THRESHOLD",
            &["PlayerHealthComponent"],
        );
        none("healthPercentage", &["UMG_HealthWarningFrame_C"]);
        none("BulletAlignment", &["UMG_BulletPointList_C"]);
        none("BulletAlignment", &["PlayerWeapon"]);
        none("ArrowsHidden", &["UMG_ArrowCounter_5ProjectilesLite_C"]);
        none(
            "StreakBalance",
            &["AvatarCustomizeComponent", "Parameter", "Hair"],
        );
        none("BloomFadeExp", &["RadarScene"]);
        none("CurrentPostProcessWeight", &["WDT_ExcitingPanel_C"]);
        none("BuddyCrisisHealthRatio", &["ExcitingBgmManager"]);
        none(
            "Level",
            &["HumanContextComponent", "RegenerationHealValueInfo"],
        );
        none("MaxCapacity", &["AvatarCustomizeDataManager"]);
        none("TimeScaleA", &["SineFlickerComponent"]);
        // One capital word is still a value.
        assert_eq!(kind("HP", "PlayerStatus", false).unwrap(), "health");
        assert_eq!(kind("HP_", "PlayerStatus", false).unwrap(), "health");
        // The values that were right.
        assert_eq!(kind("Health", "HealthComponent", false).unwrap(), "health");
        assert_eq!(kind("Invincible", "HealthComponent", true).unwrap(), "god");
        assert_eq!(
            kind("Stamina", "CharacterContextComponent", false).unwrap(),
            "stamina"
        );
        assert_eq!(
            kind("Health", "CharacterContextComponent", false).unwrap(),
            "health"
        );
    }

    /// Deep Rock Galactic in the space rig, Monster Hunter Rise at its title
    /// and Stardew Valley's menu: status codes, play statistics, look
    /// settings, timeline tracks, skill tables and physics that read like
    /// health, money or speed.
    #[test]
    fn leaves_out_what_drg_mh_rise_and_stardew_showed() {
        let none = |member: &str, context: &[&str]| {
            assert_eq!(
                classify(member, context, false),
                None,
                "{member} in {context:?}"
            );
        };
        none("HealthInsuranceStatus", &["BP_PlayerState_SpaceRig_C"]);
        none("SupplyHealthStatus", &["FSDPlayerState"]);
        none("SupplyAmmoStatus", &["FSDPlayerState"]);
        none("TotalClockTime", &["BP_PlayerCharacter_C"]);
        none("RunBoostGracePeriod", &["PlayerCharacter"]);
        none("TotalGoldMined", &["PlayerStatsComponent"]);
        none("MaterialGlow", &["BP_Crystal_C"]);
        none("TileMaterial", &["BP_Terrain_C"]);
        none("CarveNoise", &["PlayerCharacter"]);
        none("ExpensiveNoise", &["PlayerCharacter"]);
        none("DrunkenMovementNoiseStrength", &["PlayerCharacter"]);
        none("BlendExp", &["BP_SelfiePoint_C"]);
        none(
            "ShieldRegenTimeline_Pitch_4F1C0D6B4B8A1F2E9C3D5A7B6E8F0A12",
            &["BP_PlayerCharacter_C"],
        );
        // A gun's heat is not the police's: no detection here.
        assert_ne!(
            kind("HeatDamageMultiplier", "WPN_Cryo_Gun_C", false).as_deref(),
            Some("detection")
        );
        none("HeatOnStartUse", &["WPN_Cryo_Gun_C"]);
        none("GoalPerMemberTier1", &["CommunityGoal"]);
        none("_EnableHP", &["snow.player.KitchenSkill_002"]);
        none(
            "_EquipSkill_008_StaminaReduce_Lv1",
            &["snow.player.EquipSkillParameter"],
        );
        none(
            "_EquipSkill_214_Lv1_Reload",
            &["snow.player.EquipSkillParameter"],
        );
        none(
            "_HyakuryuDeco_265_ReloadVal",
            &["snow.player.HyakuryuDecoParameter"],
        );
        none("_BowgunGrenadeDamage", &["snow.player.KitchenSkill_023"]);
        none(
            "_EquipSkill_043_MotSpeed",
            &["snow.player.EquipSkillParameter"],
        );
        none(
            "_WearResDownLv1",
            &["snow.player.EquipSkillParameter", "_EquipSkill_203_Blue"],
        );
        none("xVelocity", &["Farmer"]);
        none("jitterStrength", &["Farmer"]);
        none("_cursorSpeed", &["StardewValley.Game1"]);
        none("viewportSpeed", &["StardewValley.Game1"]);
        none("ExtrapolationSpeed", &["Netcode.NetVector2"]);
        none(
            "globalFadeSpeed",
            &["StardewValley.BellsAndWhistles.ScreenFade"],
        );
        none("speed", &["StardewValley.Menus.MoneyDial"]);
        none("starTokensWon", &["StardewValley.Minigames.TargetGame"]);
        none(
            "Weight",
            &["StardewValley.GameData.CharacterAppearanceData"],
        );
        assert_eq!(
            classify(
                "flashDuringThisTemporaryInvincibility",
                &["StardewValley.Farmer"],
                true
            ),
            None
        );
        // A namespace never makes a class the player's, but can say it is not.
        assert!(context_score(&["snow.player.EquipSkillParameter"]) < 0);
        assert!(context_score(&["snow.player.PlayerQuestBase"]) > 0);
        assert!(context_score(&["app.gui.PlayerHud"]) < 0);
        assert!(context_score(&["res://player/stats.gd"]) > 0);
        assert_eq!(split_namespace("snow.player.Hud"), ("snow.player", "Hud"));
        assert_eq!(
            split_namespace("app.List<app.Player>"),
            ("app", "List<app.Player>")
        );
        assert_eq!(split_namespace("Player"), ("", "Player"));
        // The values that were right.
        assert_eq!(
            kind("RunBoost", "PlayerCharacter", false).unwrap(),
            "run-speed"
        );
        assert_eq!(kind("Credits", "FSDSaveGame", false).unwrap(), "money");
        assert_eq!(
            kind("TempHealth", "PlayerHealthComponent", false).unwrap(),
            "health"
        );
        assert_eq!(
            kind("HeatLevel", "PursuitManager", false).unwrap(),
            "detection"
        );
        assert_eq!(
            kind("timeOfDay", "StardewValley.Game1", false).unwrap(),
            "time-of-day"
        );
        assert_eq!(kind("Damage", "WeaponComponent", false).unwrap(), "damage");
        assert_eq!(kind("NoDamage", "PlayerCharacter", true).unwrap(), "god");
        assert_eq!(
            kind("maxVelocity", "PlayerMovement", false).unwrap(),
            "speed"
        );
        assert_eq!(
            kind("temporarilyInvincible", "StardewValley.Farmer", true).unwrap(),
            "god"
        );
        assert_eq!(
            kind("health", "StardewValley.Farmer", false).unwrap(),
            "health"
        );
    }

    /// Grounded and ASTRONEER at their main menus.
    #[test]
    fn leaves_out_what_grounded_and_astroneer_showed() {
        let none = |member: &str, context: &[&str], is_bool: bool| {
            assert_eq!(
                classify(member, context, is_bool),
                None,
                "{member} in {context:?}"
            );
        };
        none("AutoLevelSpeed", &["SurvivalPlayerController"], false);
        none("GameLifetimeHours", &["SpawnedItemLiteData"], false);
        none("DemoEndHour", &["BP_SurvivalGameState_C"], false);
        none("DaytimeEndHour", &["CalendarComponent"], false);
        none("HoursPerDay", &["CalendarComponent"], false);
        none("HealthPerHourRested", &["HealthComponent"], false);
        none("OverrideTargetTokens", &["HealthComponent"], false);
        none("DrowningTimerBreathLeft", &["PlayerSFXComponent"], false);
        none("GameHour", &["SaveGameHeaderData"], false);
        none(
            "GrainIntensity",
            &["PhotoModeSubsystem", "PrePhotoModeValues"],
            false,
        );
        none("ForcedLookStrength", &["SurvivalPlayerController"], false);
        none(
            "bPlaygroundBuildingsInvulnerable",
            &["SurvivalGameState"],
            true,
        );
        none("Cooldown", &["GoapAction"], false);
        none("StormEncumbrance", &["AstroCharacter"], false);
        none(
            "CurrentResearchPointsPerMinute",
            &["AstroPlayerState"],
            false,
        );
        none("CurrentSpeed", &["AstroCharacter"], false);
        none("DayTimeBias", &["SolarBody"], false);
        none(
            "Boost",
            &["PhysicsMovementComponent", "ReplicatedInput"],
            false,
        );
        assert_eq!(
            kind("JumpBoostImpulse", "AstroCharacterMovementComponent", false).unwrap(),
            "jump"
        );
        // The values that were right.
        assert_eq!(
            kind("CurrentTime", "CalendarComponent", false).unwrap(),
            "time-of-day"
        );
        assert_eq!(
            kind("CurrentResearchPointBalance", "AstroPlayerState", false).unwrap(),
            "research"
        );
        assert_eq!(kind("Health", "AstroCharacter", false).unwrap(), "health");
        assert_eq!(
            kind("OxygenLevel", "AstroCharacter", false).unwrap(),
            "stamina"
        );
        assert_eq!(
            kind("GameSpeed", "AstroGameState", false).unwrap(),
            "game-speed"
        );
        assert_eq!(
            kind("SprintMultiplier", "AstroCharacter", false).unwrap(),
            "run-speed"
        );
        assert_eq!(
            kind("DamagePerShot", "PlayerWeapon", false).unwrap(),
            "damage"
        );
        assert_eq!(kind("NitroAmount", "PlayerCar", false).unwrap(), "vehicle");
        assert_eq!(kind("Fuel", "PlayerVehicle", false).unwrap(), "vehicle");
        assert_eq!(
            kind(
                "bCreaturesIgnorePlayers",
                "SurvivalModeManagerComponent",
                true
            )
            .unwrap(),
            "ai-freeze"
        );
    }

    /// Lightyear Frontier at its menu: blueprint struct members carry an id,
    /// plants have health, and stats read like money or energy.
    #[test]
    fn reads_blueprint_struct_members_and_skips_lightyears_noise() {
        assert_eq!(
            struct_member_name("AvailableEnergy_2_C5BC05CA40C1AA7BF131B098C2D8D79F"),
            "AvailableEnergy"
        );
        assert_eq!(struct_member_name("Health"), "Health");
        assert_eq!(struct_member_name("Ammo_Count_2"), "Ammo_Count_2");
        assert_eq!(
            kind(
                "Health_5_0123456789ABCDEF0123456789ABCDEF",
                "PlayerStats",
                false
            )
            .unwrap(),
            "health"
        );
        let none = |member: &str, context: &[&str]| {
            assert_eq!(
                classify(member, context, false),
                None,
                "{member} in {context:?}"
            );
        };
        none("DSTSwitchHour", &["SunSky_C"]);
        none(
            "global_music_credits_progression",
            &["BP_FarMechGameInstance_C"],
        );
        none("GeneratedEnergy", &["BPC_EnergyHandler_C"]);
        none("UsedEnergy", &["BPC_EnergyHandler_C"]);
        none("DailyDealMechPartsPerDay", &["MerchantManager"]);
        none("MaxHealth", &["BP_PlantComponent_C"]);
        none("WaterReq", &["BP_PlantComponent_C"]);
        none("TileMaterial", &["FarMechCableComponent"]);
        none("TypewriterSpeed", &["Widget_GameIntroSlide_C"]);
        none("CableGravityScale", &["FarMechCableComponent"]);
        none("SoldMechPower", &["BP_FarMechGameInstance_C"]);
        none("Weight", &["Widget_Inventory_C", "FocusedItem"]);
        // Deep Rock Galactic, second round: rates, sounds, lamps and carts.
        none("FashioniteToCredits", &["GameData", "Resources"]);
        none("FashioniteToMinerals", &["GameData", "Resources"]);
        none("WhizBySpeed", &["TracerManager"]);
        none("MaterialModifier", &["BP_ModularLamp_C"]);
        none("SpeedTarget", &["TrackMovementStateComponent"]);
        none(
            "Speed",
            &["TrackMovementStateComponent", "TrackMovementData"],
        );
        assert_eq!(kind("Credits", "FSDSaveGame", false).unwrap(), "money");
        assert_eq!(
            kind("PerkPoints", "FSDSaveGame", false).unwrap(),
            "ability-points"
        );
        assert_eq!(
            kind("TimeToReload", "PlayerWeapon", false).unwrap(),
            "reload"
        );
        // CODE VEIN and Minecraft Dungeons, second round.
        none("HeartRateGainLevels", &["CharacterContextComponent"]);
        none("speed", &["BP_PlayerLocationInfo_C"]);
        none("EnchantmentMaterialPowerLevel", &["ItemSlot"]);
        assert_eq!(
            kind("Level", "CharacterContextComponent", false).unwrap(),
            "level"
        );
        // Grounded and ASTRONEER, second round.
        none("FlyingCreatureCountWeight", &["WaveManagerComponent"]);
        none(
            "Build",
            &["PersistenceComponent", "MinimumVersionToRestore"],
        );
        none("GlobalNumBuildingActors", &["SurvivalGameState"]);
        none("AlwaysRelevantBuildingCap", &["SurvivalGameState"]);
        none("WaterHeight", &["BP_AttachedParticlesComponent_C"]);
        none("NumberOfWaterVolumes", &["BP_AttachedParticlesComponent_C"]);
        none("RandomDeviation", &["BTTask_MaineMoveTo"]);
        none("HealthFleeThreshold", &["HealthComponent"]);
        none("LastScanWorldHours", &["ResourceSurveyComponent"]);
        none("FogDensity", &["AstroPlanet"]);
        none("DaytimeSkyIntensity", &["AstroPlanet"]);
        none("EnvironmentFogContribution", &["AstroPlanet"]);
        none("RotationSpeed", &["AstroCharacter"]);
        assert_eq!(kind("JumpHeight", "PlayerMovement", false).unwrap(), "jump");
        assert_eq!(
            kind("FogDensity", "WeatherManager", false).unwrap(),
            "weather"
        );
        assert_eq!(kind("Thirst", "PlayerVitals", false).unwrap(), "needs");
    }

    /// The second read-only round in Monster Hunter Rise, Resident Evil 4
    /// and Stardew Valley: a flashlight's switch speed, quest carts, world
    /// pickups, a wind particle's life, game data tables and save copies.
    #[test]
    fn leaves_out_what_mh_rise_re4_and_stardew_showed_in_round_two() {
        let none = |member: &str, context: &[&str]| {
            assert_eq!(
                classify(member, context, false),
                None,
                "{member} in {context:?}"
            );
        };
        // Monster Hunter Rise.
        none("_OnOffSpeed", &["snow.player.PlayerFlashlight"]);
        none("_QuestLife", &["snow.QuestManager"]);
        none("_RemMoney", &["snow.QuestManager"]);
        none("_PenaltyMoney", &["snow.QuestManager"]);
        none("_Hour", &["snow.eventcut.EventManager", "CachedInGameTime"]);
        none("_ReservedStopTimeHour", &["snow.StageTimeChange"]);
        none("_OnibiPowerUpInterval", &["snow.player.PlayerData"]);
        none("_OnibiPowerUpTiemr", &["snow.player.PlayerData"]);
        none("_OnibiPowerUpCnt", &["snow.player.PlayerData"]);
        none("CustomWeaponBuildupCount", &["snow.data.EquipDataManager"]);
        none("CurrentCategoryMaterialPoint", &["snow.data.CraftSystem"]);
        // Resident Evil 4.
        none("AmmoCount", &["chainsaw.DropItemContext"]);
        none("AmmoCount", &["chainsaw.LevelMapData", "PointItem"]);
        none("AmmoCount", &["chainsaw.RandomDrop"]);
        none("AmmoCount", &["chainsaw.DropItemManager"]);
        none("_IncreaseHitPoint", &["chainsaw.ItemUseResult"]);
        none("Life", &["chainsaw.WindDirectional", "Wind"]);
        none("_DeleteLife", &["chainsaw.WindDirectional"]);
        none("_LastLoadedSpinelCount", &["chainsaw.InGameShopManager"]);
        none("_LastLoadedPtas", &["chainsaw.InventoryManager"]);
        none("_DamageCount", &["chainsaw.ChapterStatsRecordSave"]);
        none("_AmmoMaxLevel", &["chainsaw.CommonLevelInWeapon"]);
        // Stardew Valley: definitions in StardewValley.GameData, a minigame.
        none(
            "BuildCost",
            &["StardewValley.GameData.Buildings.BuildingData"],
        );
        none(
            "BuildDays",
            &["StardewValley.GameData.Buildings.BuildingData"],
        );
        none(
            "HayCapacity",
            &["StardewValley.GameData.Buildings.BuildingData"],
        );
        none("ToolUpgradeLevel", &["StardewValley.GameData.Pets.PetGift"]);
        none("MaxStack", &["StardewValley.GameData.GenericSpawnItemData"]);
        none("score", &["StardewValley.Minigames.TargetGame"]);
        // Stardew Valley's readonly Netcode values, and Deep Rock Galactic:
        // a house frozen at 0 days to its upgrade never gets it, a date, the
        // game clock's tick, cosmetics, a drunk dwarf's shout, the
        // difficulty's enemy cooldowns.
        none("daysUntilHouseUpgrade", &["StardewValley.Farmer"]);
        none("houseUpgradeLevel", &["StardewValley.Farmer"]);
        none("theaterBuildDate", &["StardewValley.FarmerTeam"]);
        none("gameTimeInterval", &["StardewValley.Game1"]);
        none("Level", &["VanityMasterySave"]);
        none("XP", &["VanityMasterySave"]);
        none("MaxLevel", &["WeaponMaintenance"]);
        none("ShoutCooldownMax", &["BP_IntoxicationComponent_C"]);
        none("ArmorPenetration", &["DamageComponent"]);
        none("MinModifierAttackCooldown", &["DifficultyManager"]);
        // Third round: the Steam overlay's mouse, buff timers that read as
        // ammo or stamina, followers' settings, lighting, loadout presets,
        // weapon definitions, aim assist, rank statistics, fog and a
        // prototype's walk.
        none("isOverlayReloadCount", &["snow.StmMouse", "hardmouse"]);
        none("isOverlayReloadCount", &["snow.HardwareDevice"]);
        none("_FightingSpiritTimer", &["snow.player.PlayerData"]);
        none("_StaminaUpBuffSecondTimer", &["snow.player.PlayerData"]);
        none("_KijinBulletTimer", &["snow.player.PlayerData"]);
        none("unlockSnowRewardMum", &["snow.GuildCardManager"]);
        none("Exposure", &["snow.SnowIBL"]);
        none("ChargeSpeed", &["snow.player.EquipSkill_228"]);
        none("_KitchenStaminaBuff", &["snow.data.EquipDataManager"]);
        none("BulletBottleNum", &["snow.data.PlItemPouchMySetData"]);
        none("_AmmoMax", &["chainsaw.WeaponItemDefinition"]);
        none("_AmmoMax", &["chainsaw._DefaultWeaponDefine"]);
        none(
            "Speed",
            &["chainsaw.PlayerCameraController", "_AimAssistParam"],
        );
        none("RankPointKillCount", &["chainsaw.GameRankSystem"]);
        none("_shieldCount", &["chainsaw.ReNetUnit_HookShotData"]);
        none(
            "_ElementBulkCurrentCapacity",
            &["chainsaw.GameOccurrenceManager"],
        );
        none("UsingMemoryLevel", &["chainsaw.OptionManager"]);
        none("NestLevel", &["chainsaw.VolumeOccludeeManager"]);
        none("VolumetricFogCount", &["chainsaw.VolumetricFogController"]);
        none("Speed", &["prototype.WalkInterpolationData2"]);
        // After the third round's build: the game's own typo, upgrade levels
        // in a weapon, the camera's field of view, a tutorial's ammo check
        // and a wind particle reached through the weather.
        none("AllowVoluetricFogNum", &["chainsaw.EffectManager"]);
        none("_AmmoCostLevel", &["chainsaw.IndividualLevelInWeapon"]);
        none("_SpeedAtFovMax", &["chainsaw.PlayerCameraController"]);
        none(
            "_RemainingAmmoCount",
            &["chainsaw.TutorialAdditionalCondition_CheckMagAmmo"],
        );
        none(
            "Life",
            &["chainsaw.WeatherManager", "_RefWindDirectional", "Wind"],
        );
        assert_eq!(
            classify(
                "_DetectHitIgnorePlayerAttack",
                &["snow.ai.ServantManager", "ServantConfData"],
                true
            ),
            None
        );
        // What was right stays.
        let sure = |member: &str, context: &[&str], want: &str| {
            let found = classify(member, context, false).unwrap();
            assert_eq!(found.kind, want, "{member}");
            assert!(found.score >= 15, "{member} scored {}", found.score);
        };
        sure("_stamina", &["snow.player.PlayerData"], "stamina");
        sure("_HandMoney", &["snow.LoadInfoSingleData"], "money");
        sure(
            "<CurrPTAS>k__BackingField",
            &["chainsaw.InventoryManager"],
            "money",
        );
        sure("_CurrentAmmoCount", &["chainsaw.WeaponItem"], "ammo");
        sure("money", &["StardewValley.FarmerTeam"], "money");
        sure("qiGems", &["StardewValley.Farmer"], "money");
        sure("netStamina", &["StardewValley.Farmer"], "stamina");
        sure(
            "attackSwordCooldown",
            &["StardewValley.Tools.MeleeWeapon"],
            "cooldown",
        );
        sure(
            "timeOfDay",
            &["StardewValley.Network.NetWorldState"],
            "time-of-day",
        );
        sure("netQiGems", &["StardewValley.Farmer"], "money");
        sure("Credits", &["FSDSaveGame"], "money");
        sure("Armor", &["PlayerHealthComponent"], "armor");
        sure("AttackCooldown", &["PlayerCharacter"], "cooldown");
        sure("_Defence", &["snow.player.PlayerData"], "armor");
        sure("ReloadTimer", &["PlayerWeapon"], "reload");
        sure("CooldownTimer", &["PlayerAbility"], "cooldown");
        sure("HungerTimer", &["PlayerNeeds"], "needs");
        sure("Exposure", &["PlayerStealth"], "detection");
        assert_eq!(
            kind("FireInterval", "PlayerWeapon", false).unwrap(),
            "fire-rate"
        );
        assert_eq!(
            kind("WindStrength", "WindManager", false).unwrap(),
            "weather"
        );
        assert_eq!(kind("LoadedAmmo", "PlayerGun", false).unwrap(), "ammo");
    }

    /// Names that a Resident Evil 4 test turned into harmful cheats (a
    /// "speed" that was gravity, "no reload" on an area loading counter).
    #[test]
    fn leaves_out_what_broke_a_real_game() {
        let none = |member: &str, context: &[&str]| {
            assert_eq!(
                classify(member, context, false),
                None,
                "{member} in {context:?}"
            );
        };
        none("PreLoadingWaitFrameCounter", &["chainsaw.GimmickManager"]);
        // Fallout Shelter: the length of the resource table, and analytics.
        none("s_numResources", &["GameResources"]);
        none("resourcesVersion", &["SwrveIntegration"]);
        none("initialFoodAmount", &["SwrveEventsManager"]);
        none(
            "Speed",
            &[
                "chainsaw.CharacterConfiguration",
                "NavigationSupporterConfiguration",
                "NavigationStrategyPointConfiguration",
            ],
        );
        none(
            "GravitationalAcceleration",
            &[
                "chainsaw.AutoWalkCharacter",
                "PlayerBodyUpdater",
                "GroundAdsorber",
            ],
        );
        none(
            "CurrentDamageAction",
            &[
                "chainsaw.AutoWalkCharacter",
                "PlayerHeadUpdater",
                "ActionDriver",
            ],
        );
        none(
            "CurrentWaterDepth",
            &["chainsaw.CharacterBodyUpdater", "NatureConditionDriver"],
        );
        none(
            "Exp",
            &[
                "chainsaw.PlayerBodyUpdater",
                "DampingMoveDir",
                "chainsaw.DampingFloat",
            ],
        );
        none(
            "AlertPlayerHitValue",
            &["chainsaw.GmChickenFsmCondition_Base", "Chicken"],
        );
        none(
            "PriorityLevel",
            &["chainsaw.PlayerBaseContext", "OccupiedInfo"],
        );
        none(
            "PressWeight",
            &["chainsaw.PlayerBodyUpdater", "HitController"],
        );
        none(
            "ShortcutSwitchAmmoHoldSec",
            &["chainsaw.PlayerCommonParamUserData"],
        );
        none(
            "TargetBankType",
            &["chainsaw.AutoWalkCharacter.AutoWalkRequestData"],
        );
        none("HP", &["chainsaw.CharacterBackup"]);
        none("AcquiredPtas", &["share.AnalysisLogManagerAccessor"]);
        none(
            "Hour",
            &["chainsaw.GameStatsRankEachJudgeConditionSettingTime"],
        );
        none("CurrentTime", &["chainsaw.PhonemeSequencePlayer"]);
        none(
            "FatalHitStopTimeScale",
            &["chainsaw.PlayerCommonParamUserData"],
        );
        none(
            "CurrentItemCount",
            &["chainsaw.KeyItemInventoryItemSaveData", "Item"],
        );
        // The values that were right.
        assert_eq!(
            kind("CurrPTAS", "chainsaw.InventoryManager", false).unwrap(),
            "money"
        );
        assert_eq!(
            kind("CurrSpinelCount", "chainsaw.InGameShopManager", false).unwrap(),
            "money"
        );
        assert_eq!(
            classify(
                "CurrentHitPoint",
                &[
                    "chainsaw.PlayerBaseContext",
                    "HitPoint",
                    "chainsaw.HitPoint"
                ],
                false
            )
            .unwrap()
            .kind,
            "health"
        );
        assert_eq!(
            kind("CurrentAmmoCount", "chainsaw.WeaponItem", false).unwrap(),
            "ammo"
        );
        assert_eq!(
            kind("Immortal", "chainsaw.PlayerBaseContext", true).unwrap(),
            "god"
        );
    }

    #[test]
    fn leaves_out_enemies_and_noise() {
        assert_eq!(classify("Health", &["EnemyHealthComponent"], false), None);
        assert_eq!(
            classify("HealthRegenDelay", &["HealthComponent"], false),
            None
        );
        assert_eq!(classify("bIsHealthLow", &["PlayerCharacter"], true), None);
        assert_eq!(classify("Name", &["PlayerCharacter"], false), None);
        assert_eq!(kind("ReloadTime", "EnemyGun", false), None);
    }
}

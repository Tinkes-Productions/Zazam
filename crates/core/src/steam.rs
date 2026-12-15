//! Reading a Steam game's version (its build ID) and where it is installed
//! from Steam's own files.
//!
//! Steam keeps `steamapps\appmanifest_<appid>.acf` for every installed game,
//! and its `buildid` changes with every update. A game installed by Steam
//! sits in `steamapps\common\<folder>`, so the manifest is found by walking up
//! from the game's exe. Nothing is sent anywhere; the files are only read.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Manifests are a few kilobytes. Anything much bigger is not one.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// The build ID of Steam game `app_id` whose exe is at `exe_path`, or `None`
/// if the game was not installed by Steam or the manifest cannot be read.
pub fn build_id(exe_path: &Path, app_id: u32) -> Option<String> {
    let steamapps = exe_path.ancestors().find(|dir| {
        dir.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("steamapps"))
    })?;
    let manifest = steamapps.join(format!("appmanifest_{app_id}.acf"));
    if fs::metadata(&manifest).ok()?.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    parse_build_id(&fs::read_to_string(manifest).ok()?)
}

/// Where Steam installed game `app_id`, as the path of its exe `exe`
/// (a file name like `REPO.exe`). Looks through every Steam library in
/// `steamapps\libraryfolders.vdf` under `steam_root`. `None` if Steam does not
/// have the game, or the exe is not where it should be.
pub fn find_game(steam_root: &Path, app_id: u32, exe: &str) -> Option<PathBuf> {
    libraries(steam_root).into_iter().find_map(|library| {
        let steamapps = library.join("steamapps");
        let manifest = read_small(&steamapps.join(format!("appmanifest_{app_id}.acf")))?;
        let folder = top_level_value(&manifest, "installdir")?;
        // A folder name, never a path: anything else would leave steamapps.
        if folder.contains(['/', '\\']) || folder == ".." || folder == "." {
            return None;
        }
        let path = steamapps.join("common").join(folder).join(exe);
        path.is_file().then_some(path)
    })
}

/// A game Steam has installed, from its `appmanifest_<appid>.acf`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledGame {
    pub app_id: u32,
    /// The name Steam shows, like `Hollow Knight`.
    pub name: String,
    /// `steamapps\common\<installdir>`.
    pub dir: PathBuf,
}

/// A library folder holds a few hundred games at most; more manifests than
/// this are not read, so a broken folder cannot stall Zazam.
const MAX_MANIFESTS: usize = 5000;

/// Every game installed in every Steam library under `steam_root`, read from
/// the manifests on disk. Games whose folder is missing are left out.
pub fn installed_games(steam_root: &Path) -> Vec<InstalledGame> {
    let mut games: Vec<InstalledGame> = Vec::new();
    for library in libraries(steam_root) {
        let steamapps = library.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()).take(MAX_MANIFESTS) {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Some(game) = read_small(&entry.path()).and_then(|t| parse_manifest(&t, &steamapps))
            else {
                continue;
            };
            if game.dir.is_dir() && !games.iter().any(|g| g.app_id == game.app_id) {
                games.push(game);
            }
        }
    }
    games.sort_by_key(|g| g.name.to_lowercase());
    games
}

/// The library folders Steam knows, starting with its own.
fn libraries(steam_root: &Path) -> Vec<PathBuf> {
    let mut libraries = vec![steam_root.to_path_buf()];
    if let Some(text) = read_small(&steam_root.join("steamapps").join("libraryfolders.vdf")) {
        for path in library_paths(&text) {
            if !libraries.iter().any(|l| same_path(l, &path)) {
                libraries.push(path);
            }
        }
    }
    libraries
}

fn parse_manifest(text: &str, steamapps: &Path) -> Option<InstalledGame> {
    let app_id = top_level_value(text, "appid")?.parse().ok()?;
    let name = top_level_value(text, "name").filter(|n| !n.is_empty())?;
    let folder = top_level_value(text, "installdir")?;
    // A folder name, never a path: anything else would leave steamapps.
    if folder.is_empty() || folder.contains(['/', '\\']) || folder == ".." || folder == "." {
        return None;
    }
    Some(InstalledGame {
        app_id,
        name,
        dir: steamapps.join("common").join(folder),
    })
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .trim_end_matches(['/', '\\'])
        .eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches(['/', '\\']))
}

fn read_small(path: &Path) -> Option<String> {
    if fs::metadata(path).ok()?.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    fs::read_to_string(path).ok()
}

/// Every `"path" "D:\\SteamLibrary"` in `libraryfolders.vdf`. Backslashes
/// are doubled there.
fn library_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| {
            let mut quoted = line.trim().split('"').skip(1).step_by(2);
            let key = quoted.next()?;
            let value = quoted.next()?;
            (key.eq_ignore_ascii_case("path") && !value.is_empty())
                .then(|| PathBuf::from(value.replace("\\\\", "\\")))
        })
        .collect()
}

/// Finds `"buildid" "12345"` in a manifest (Valve's KeyValues text format).
/// Only the top-level `AppState` key counts, not one in a nested block.
fn parse_build_id(text: &str) -> Option<String> {
    top_level_value(text, "buildid")
        .filter(|value| !value.is_empty() && value.chars().all(|c| c.is_ascii_digit()))
}

/// The value of `key` directly inside the manifest's `AppState` block.
fn top_level_value(text: &str, key: &str) -> Option<String> {
    let mut depth = 0usize;
    for line in text.lines() {
        let line = line.trim();
        match line {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            _ if depth == 1 => {
                let mut quoted = line.split('"').skip(1).step_by(2);
                if quoted.next().is_some_and(|k| k.eq_ignore_ascii_case(key)) {
                    return quoted.next().map(str::to_string);
                }
            }
            _ => {}
        }
    }
    None
}

/// `appinfo.vdf` holds every app Steam has seen; it is tens of megabytes at
/// most. Anything far bigger is not read.
const MAX_APPINFO_BYTES: u64 = 512 * 1024 * 1024;

/// What Steam says each app is (`common/type`: `game`, `application`,
/// `tool`, `demo`, ...), lower case, from `appcache\appinfo.vdf` under
/// `steam_root`. Empty if the file is missing or in a format not known
/// here, so callers treat an app with no type as a game.
pub fn app_types(steam_root: &Path) -> HashMap<u32, String> {
    let file = steam_root.join("appcache").join("appinfo.vdf");
    if fs::metadata(&file).map_or(true, |m| m.len() > MAX_APPINFO_BYTES) {
        return HashMap::new();
    }
    fs::read(&file)
        .ok()
        .and_then(|bytes| parse_app_types(&bytes))
        .unwrap_or_default()
}

/// Reads Valve's binary `appinfo.vdf`, versions 27 to 29 (29 keeps key
/// names in a table at the end of the file).
fn parse_app_types(bytes: &[u8]) -> Option<HashMap<u32, String>> {
    let mut at = Reader { bytes, at: 0 };
    let magic = at.u32()?;
    let version = match magic {
        0x0756_4427 => 27,
        0x0756_4428 => 28,
        0x0756_4429 => 29,
        _ => return None,
    };
    at.u32()?; // universe
    let keys = if version >= 29 {
        let offset = usize::try_from(at.u64()?).ok()?;
        let mut table = Reader { bytes, at: offset };
        let count = table.u32()? as usize;
        let mut keys = Vec::with_capacity(count.min(1 << 20));
        for _ in 0..count {
            keys.push(table.cstr()?);
        }
        Some(keys)
    } else {
        None
    };
    let mut types = HashMap::new();
    loop {
        let app_id = at.u32()?;
        if app_id == 0 {
            break;
        }
        let size = at.u32()? as usize;
        let end = at.at.checked_add(size)?;
        let entry = bytes.get(at.at..end)?;
        // State, update time, token, sha1, change number, and from version
        // 28 on the sha1 of the binary data: then the key values.
        let skip = if version >= 28 { 60 } else { 40 };
        let mut kv = Reader {
            bytes: entry,
            at: skip,
        };
        let mut path: Vec<String> = Vec::new();
        if let Some(kind) = find_type(&mut kv, keys.as_deref(), &mut path, 0) {
            types.insert(app_id, kind.to_lowercase());
        }
        at.at = end;
    }
    Some(types)
}

/// Walks one app's key values for `common/type`.
fn find_type(
    kv: &mut Reader,
    keys: Option<&[String]>,
    path: &mut Vec<String>,
    depth: usize,
) -> Option<String> {
    if depth > 32 {
        return None;
    }
    loop {
        let kind = kv.u8()?;
        if kind == 0x08 || kind == 0x0B {
            return None;
        }
        let key = match keys {
            Some(keys) => keys.get(kv.u32()? as usize)?.clone(),
            None => kv.cstr()?,
        };
        match kind {
            0x00 => {
                path.push(key);
                let found = find_type(kv, keys, path, depth + 1);
                path.pop();
                if found.is_some() {
                    return found;
                }
            }
            0x01 => {
                let value = kv.cstr()?;
                if key.eq_ignore_ascii_case("type")
                    && path
                        .last()
                        .is_some_and(|p| p.eq_ignore_ascii_case("common"))
                {
                    return Some(value);
                }
            }
            0x02 | 0x03 | 0x04 | 0x06 => kv.skip(4)?,
            0x07 | 0x0A => kv.skip(8)?,
            0x05 => {
                // A wide string: two bytes a letter, ended by two zeros.
                while kv.u8()? != 0 || kv.u8()? != 0 {}
            }
            _ => return None,
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(out)
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        self.take(n).map(|_| ())
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Option<u64> {
        let b = self.take(8)?;
        Some(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn cstr(&mut self) -> Option<String> {
        let rest = self.bytes.get(self.at..)?;
        let len = rest.iter().position(|&b| b == 0)?;
        let text = String::from_utf8_lossy(&rest[..len]).into_owned();
        self.at += len + 1;
        Some(text)
    }
}

/// How much a game was played, as Steam counts it on this computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayStats {
    /// When the game was last played, in seconds since 1970 (0: never).
    pub last_played: u64,
    /// Minutes played in all.
    pub minutes: u64,
}

/// Steam's picture cache holds a few thousand entries at most.
const MAX_CACHE_ENTRIES: usize = 50_000;

/// The Steam games the user has on their account, as far as Steam's files on
/// this computer tell: installed games, games whose library pictures Steam
/// keeps in `appcache\librarycache` (Steam caches them for every game in the
/// library, installed or not), and games with play time. Steam keeps the
/// real license list encrypted, so this is a close guess, never a check.
pub fn owned_app_ids(steam_root: &Path) -> HashSet<u32> {
    let mut owned: HashSet<u32> = installed_games(steam_root)
        .into_iter()
        .map(|g| g.app_id)
        .collect();
    if let Ok(entries) = fs::read_dir(steam_root.join("appcache").join("librarycache")) {
        owned.extend(
            entries
                .filter_map(|e| e.ok())
                .take(MAX_CACHE_ENTRIES)
                .filter_map(|e| cache_app_id(&e.file_name().to_string_lossy())),
        );
    }
    owned.extend(play_stats(steam_root).into_keys());
    owned
}

/// The app id in a name from Steam's picture cache: a folder named by the id
/// (newer Steam) or a file like `<id>_library_600x900.jpg` (older Steam).
fn cache_app_id(name: &str) -> Option<u32> {
    let digits = name.split(['_', '.']).next()?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&id| id > 0)
}

/// `localconfig.vdf` is a few megabytes with many games; anything far bigger
/// is not read.
const MAX_LOCALCONFIG_BYTES: u64 = 64 * 1024 * 1024;

/// Play time and last played of every game, from each Steam user's
/// `userdata\<id>\config\localconfig.vdf` under `steam_root`. With several
/// users on the computer, the latest and the longest count.
pub fn play_stats(steam_root: &Path) -> HashMap<u32, PlayStats> {
    let mut all: HashMap<u32, PlayStats> = HashMap::new();
    let Ok(users) = fs::read_dir(steam_root.join("userdata")) else {
        return all;
    };
    for user in users.filter_map(|e| e.ok()).take(64) {
        let file = user.path().join("config").join("localconfig.vdf");
        if fs::metadata(&file).map_or(true, |m| m.len() > MAX_LOCALCONFIG_BYTES) {
            continue;
        }
        let Ok(bytes) = fs::read(&file) else {
            continue;
        };
        for (app_id, stats) in parse_play_stats(&String::from_utf8_lossy(&bytes)) {
            let seen = all.entry(app_id).or_default();
            seen.last_played = seen.last_played.max(stats.last_played);
            seen.minutes = seen.minutes.max(stats.minutes);
        }
    }
    all
}

/// Reads `"LastPlayed"` and `"Playtime"` of each `"<appid>"` block inside an
/// `"apps"` block (Valve's KeyValues text format).
fn parse_play_stats(text: &str) -> HashMap<u32, PlayStats> {
    let mut found: HashMap<u32, PlayStats> = HashMap::new();
    let mut path: Vec<String> = Vec::new();
    let mut key: Option<String> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut word = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            if let Some(next) = chars.next() {
                                word.push(next);
                            }
                        }
                        '"' => break,
                        _ => word.push(c),
                    }
                }
                match key.take() {
                    None => key = Some(word),
                    Some(name) => {
                        let n = path.len();
                        if n >= 2 && path[n - 2].eq_ignore_ascii_case("apps") {
                            if let Ok(app_id) = path[n - 1].parse::<u32>() {
                                let stats = found.entry(app_id).or_default();
                                if name.eq_ignore_ascii_case("LastPlayed") {
                                    stats.last_played = word.parse().unwrap_or(0);
                                } else if name.eq_ignore_ascii_case("Playtime") {
                                    stats.minutes = word.parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
            }
            '{' => {
                path.push(key.take().unwrap_or_default());
                // Nesting this deep is not a Steam file; stop reading.
                if path.len() > 64 {
                    break;
                }
            }
            '}' => {
                path.pop();
                key = None;
            }
            _ => {}
        }
    }
    found.retain(|_, s| s.last_played > 0 || s.minutes > 0);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_cache_names_give_app_ids() {
        assert_eq!(cache_app_id("1966720"), Some(1966720));
        assert_eq!(cache_app_id("588430_library_600x900.jpg"), Some(588430));
        assert_eq!(cache_app_id("588430_icon.jpg"), Some(588430));
        assert_eq!(cache_app_id("assets.vdf"), None);
        assert_eq!(cache_app_id("0"), None);
        assert_eq!(cache_app_id(""), None);
    }

    /// Builds an appinfo.vdf of version 29 with two apps.
    fn appinfo_v29() -> Vec<u8> {
        let keys = ["appinfo", "appid", "common", "name", "type"];
        let mut out = Vec::new();
        out.extend(0x0756_4429u32.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        let table_at = out.len();
        out.extend(0u64.to_le_bytes());
        for (id, name, kind) in [
            (431960u32, "Wallpaper", "Application"),
            (2050650, "RE4", "Game"),
        ] {
            let mut kv = vec![0u8; 60];
            kv.push(0x00);
            kv.extend(0u32.to_le_bytes()); // appinfo {
            kv.push(0x02);
            kv.extend(1u32.to_le_bytes());
            kv.extend(id.to_le_bytes()); // appid
            kv.push(0x00);
            kv.extend(2u32.to_le_bytes()); // common {
            kv.push(0x01);
            kv.extend(3u32.to_le_bytes());
            kv.extend(name.as_bytes());
            kv.push(0);
            kv.push(0x01);
            kv.extend(4u32.to_le_bytes());
            kv.extend(kind.as_bytes());
            kv.push(0);
            kv.extend([0x08, 0x08, 0x08]);
            out.extend(id.to_le_bytes());
            out.extend((kv.len() as u32).to_le_bytes());
            out.extend(kv);
        }
        out.extend(0u32.to_le_bytes());
        let table = out.len() as u64;
        out[table_at..table_at + 8].copy_from_slice(&table.to_le_bytes());
        out.extend((keys.len() as u32).to_le_bytes());
        for key in keys {
            out.extend(key.as_bytes());
            out.push(0);
        }
        out
    }

    #[test]
    fn reads_each_apps_type() {
        let types = parse_app_types(&appinfo_v29()).unwrap();
        assert_eq!(types.get(&431960).map(String::as_str), Some("application"));
        assert_eq!(types.get(&2050650).map(String::as_str), Some("game"));
        assert!(parse_app_types(b"not a steam file").is_none());
        let mut cut = appinfo_v29();
        cut.truncate(40);
        assert!(parse_app_types(&cut).is_none());
    }

    #[test]
    fn reads_play_time_and_last_played() {
        let text = r#"
"UserLocalConfigStore"
{
    "Software"
    {
        "Valve"
        {
            "Steam"
            {
                "apps"
                {
                    "2050650"
                    {
                        "LastPlayed"        "1765200000"
                        "Playtime"      "754"
                        "cloud" { "last_sync_state" "synchronized" }
                    }
                    "548430"
                    {
                        "Playtime2wks"  "3"
                        "LastPlayed"        "1700000000"
                    }
                    "10" { "BadgeData" "x" }
                }
            }
        }
    }
    "friends" { "12345" { "LastPlayed" "99" } }
}"#;
        let stats = parse_play_stats(text);
        assert_eq!(
            stats.get(&2050650),
            Some(&PlayStats {
                last_played: 1765200000,
                minutes: 754
            })
        );
        assert_eq!(stats[&548430].last_played, 1700000000);
        assert_eq!(stats[&548430].minutes, 0);
        assert!(!stats.contains_key(&10));
        assert!(!stats.contains_key(&12345));
    }

    const MANIFEST: &str = "\"AppState\"\n{\n\t\"appid\"\t\t\"3241660\"\n\t\"name\"\t\t\"R.E.P.O.\"\n\t\"buildid\"\t\t\"18120345\"\n\t\"UserConfig\"\n\t{\n\t\t\"buildid\"\t\t\"1\"\n\t}\n}\n";

    #[test]
    fn reads_the_top_level_build_id() {
        assert_eq!(parse_build_id(MANIFEST).as_deref(), Some("18120345"));
        // Only a nested one is not the game's build.
        let nested = "\"AppState\"\n{\n\t\"UserConfig\"\n\t{\n\t\t\"buildid\"\t\"1\"\n\t}\n}\n";
        assert_eq!(parse_build_id(nested), None);
        assert_eq!(
            parse_build_id("\"AppState\"\n{\n\t\"buildid\"\t\"abc\"\n}"),
            None
        );
    }

    #[test]
    fn finds_a_game_in_another_library() {
        let root = std::env::temp_dir().join(format!("zazam-steam-find-{}", std::process::id()));
        let steam = root.join("Steam");
        let library = root.join("Library Two");
        let game = library.join("steamapps").join("common").join("REPO");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        fs::create_dir_all(&game).unwrap();
        let escaped = library.to_string_lossy().replace('\\', "\\\\");
        fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{escaped}\"\n\t}}\n}}\n"
            ),
        )
        .unwrap();
        fs::write(
            library.join("steamapps/appmanifest_3241660.acf"),
            "\"AppState\"\n{\n\t\"installdir\"\t\t\"REPO\"\n}\n",
        )
        .unwrap();
        fs::write(game.join("REPO.exe"), b"").unwrap();

        assert_eq!(
            find_game(&steam, 3241660, "REPO.exe"),
            Some(game.join("REPO.exe"))
        );
        assert_eq!(find_game(&steam, 3241660, "Other.exe"), None);
        assert_eq!(find_game(&steam, 1, "REPO.exe"), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lists_installed_games_from_every_library() {
        let root = std::env::temp_dir().join(format!("zazam-steam-list-{}", std::process::id()));
        let steam = root.join("Steam");
        let library = root.join("Kirjasto Kaksi");
        fs::create_dir_all(steam.join("steamapps/common/Zeta")).unwrap();
        fs::create_dir_all(library.join("steamapps/common/Alpha Game")).unwrap();
        let escaped = library.to_string_lossy().replace('\\', "\\\\");
        fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{escaped}\"\n\t}}\n}}\n"
            ),
        )
        .unwrap();
        let manifest = |id: u32, name: &str, dir: &str| {
            format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{dir}\"\n}}\n"
            )
        };
        fs::write(
            steam.join("steamapps/appmanifest_2.acf"),
            manifest(2, "Zeta", "Zeta"),
        )
        .unwrap();
        fs::write(
            library.join("steamapps/appmanifest_1.acf"),
            manifest(1, "Alpha Game", "Alpha Game"),
        )
        .unwrap();
        // Installed folder missing, and a folder that tries to leave steamapps.
        fs::write(
            library.join("steamapps/appmanifest_3.acf"),
            manifest(3, "Gone", "Gone"),
        )
        .unwrap();
        fs::write(
            library.join("steamapps/appmanifest_4.acf"),
            manifest(4, "Bad", ".."),
        )
        .unwrap();

        let games = installed_games(&steam);
        let names: Vec<&str> = games.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Alpha Game", "Zeta"]);
        assert_eq!(games[0].app_id, 1);
        assert_eq!(games[0].dir, library.join("steamapps/common/Alpha Game"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn install_folders_cannot_leave_steamapps() {
        let root = std::env::temp_dir().join(format!("zazam-steam-escape-{}", std::process::id()));
        fs::create_dir_all(root.join("steamapps")).unwrap();
        fs::write(
            root.join("steamapps/appmanifest_5.acf"),
            "\"AppState\"\n{\n\t\"installdir\"\t\t\"..\\\\..\"\n}\n",
        )
        .unwrap();
        assert_eq!(find_game(&root, 5, "game.exe"), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_library_paths() {
        let text = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n";
        assert_eq!(
            library_paths(text),
            vec![
                PathBuf::from("C:\\Program Files (x86)\\Steam"),
                PathBuf::from("D:\\SteamLibrary")
            ]
        );
    }

    #[test]
    fn finds_the_manifest_above_the_exe() {
        let root = std::env::temp_dir().join(format!("zazam-steam-test-{}", std::process::id()));
        let game = root
            .join("SteamLibrary")
            .join("steamapps")
            .join("common")
            .join("Peli ääkkösillä");
        fs::create_dir_all(&game).unwrap();
        fs::write(
            root.join("SteamLibrary/steamapps/appmanifest_3241660.acf"),
            MANIFEST,
        )
        .unwrap();
        let exe = game.join("REPO.exe");
        assert_eq!(build_id(&exe, 3241660).as_deref(), Some("18120345"));
        assert_eq!(build_id(&exe, 1), None);
        assert_eq!(
            build_id(Path::new("C:/Games/Other/game.exe"), 3241660),
            None
        );
        fs::remove_dir_all(&root).unwrap();
    }
}

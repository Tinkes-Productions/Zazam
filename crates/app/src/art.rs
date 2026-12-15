//! Pictures for the game tiles and the game page's banner, from files
//! already on this computer: the pictures Steam keeps for each game in
//! `appcache\librarycache` (icon, wide hero picture, logo), or the icon
//! inside the game's exe. Covers and banners Steam has not kept on this
//! computer come from Steam's public picture server (see below). No picture
//! is shipped with Zazam. Pictures go to the page as `data:` URLs.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{locate, win};

/// A hero picture is about 1920 × 620; bigger files are something else.
const MAX_BANNER: u64 = 8 * 1024 * 1024;
/// Steam's square icons are small; anything bigger is not one.
const MAX_ICON: u64 = 512 * 1024;

/// The game page's banner: a wide picture and the game's logo on top of it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Banner {
    pub image: String,
    /// The game's name drawn as its logo (transparent PNG), if Steam has it.
    pub logo: Option<String>,
}

/// The game's tall cover (600 × 900) from Steam's local cache, for the
/// library grid.
pub fn cover_for(steam_app_id: Option<u32>) -> Option<String> {
    let id = steam_app_id?;
    locate::steam_roots().into_iter().find_map(|root| {
        let cache = root.join("appcache").join("librarycache");
        let own = cache.join(id.to_string());
        // Newer Steam calls the cover library_capsule.jpg and keeps it one
        // folder deeper, in a folder named by a hash.
        let mut dirs = vec![own.clone()];
        if let Ok(read) = fs::read_dir(&own) {
            dirs.extend(
                read.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.is_dir()),
            );
        }
        let mut places: Vec<PathBuf> = ["library_600x900.jpg", "library_capsule.jpg"]
            .iter()
            .flat_map(|name| dirs.iter().map(move |d| d.join(name)))
            .collect();
        places.push(cache.join(format!("{id}_library_600x900.jpg")));
        let path = places
            .into_iter()
            .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_BANNER))?;
        Some(data_url("image/jpeg", &fs::read(path).ok()?))
    })
}

/// The banner Steam shows above a game in its library: its hero picture,
/// else its store header. `None` for games Steam has no pictures of.
pub fn banner_for(steam_app_id: Option<u32>) -> Option<Banner> {
    let id = steam_app_id?;
    let dirs: Vec<PathBuf> = locate::steam_roots()
        .into_iter()
        .map(|root| root.join("appcache").join("librarycache"))
        .collect();
    // Newer Steam keeps them in a folder per game (sometimes one level
    // deeper); older Steam beside it as `<id>_library_hero.jpg`.
    let find = |names: &[&str]| -> Option<(PathBuf, &'static str)> {
        dirs.iter().find_map(|cache| {
            let own = cache.join(id.to_string());
            let mut places = vec![own.clone()];
            if let Ok(read) = fs::read_dir(&own) {
                places.extend(
                    read.filter_map(|e| e.ok())
                        .map(|e| e.path())
                        .filter(|p| p.is_dir()),
                );
            }
            names.iter().find_map(|name| {
                let mime = if name.ends_with(".png") {
                    "image/png"
                } else {
                    "image/jpeg"
                };
                places
                    .iter()
                    .map(|dir| dir.join(name))
                    .chain(std::iter::once(cache.join(format!("{id}_{name}"))))
                    .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_BANNER))
                    .map(|p| (p, mime))
            })
        })
    };
    let read = |(path, mime): (PathBuf, &str)| -> Option<String> {
        Some(data_url(mime, &fs::read(path).ok()?))
    };
    let image = read(find(&[
        "library_hero.jpg",
        "library_hero.png",
        "header.jpg",
        "library_header.jpg",
    ])?)?;
    let logo = find(&["logo.png"]).and_then(read);
    Some(Banner { image, logo })
}

/// The tile picture for a game, sharpest source first: Steam's tall cover,
/// its wide header or hero picture (the page crops them square), and the
/// exe's own icon at 256 px. Steam's 32 px icon is too blurry for a tile:
/// a game without any of these gets a monogram instead.
pub fn for_game(steam_app_id: Option<u32>, exe: Option<&Path>) -> Option<String> {
    if let Some(url) = cover_for(steam_app_id) {
        return Some(url);
    }
    if let Some(url) = steam_picture(
        steam_app_id,
        &["header.jpg", "library_header.jpg", "library_hero.jpg"],
    ) {
        return Some(url);
    }
    let ico = win::exe_icon(exe?, 256)?;
    Some(data_url("image/x-icon", &ico))
}

/// A small icon for the sidebar's list (about 20 px): Steam's own 32 px
/// icon shrinks sharply, else the exe's icon at 48 px, else the tile
/// picture.
pub fn small_icon_for(steam_app_id: Option<u32>, exe: Option<&Path>) -> Option<String> {
    if let Some(url) = steam_app_id.and_then(steam_icon) {
        return Some(url);
    }
    if let Some(ico) = exe.and_then(|exe| win::exe_icon(exe, 48)) {
        return Some(data_url("image/x-icon", &ico));
    }
    for_game(steam_app_id, exe)
}

/// Steam's square icon of a game: a JPEG named by its 40-hex hash.
fn steam_icon(app_id: u32) -> Option<String> {
    locate::steam_roots().into_iter().find_map(|root| {
        let cache = root.join("appcache").join("librarycache");
        let own = cache.join(app_id.to_string());
        let file = icon_in(&own).or_else(|| {
            fs::read_dir(&own)
                .ok()?
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .find_map(|d| icon_in(&d))
        })?;
        Some(data_url("image/jpeg", &fs::read(file).ok()?))
    })
}

/// The 40-hex named JPEG in `dir`, if any.
fn icon_in(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| {
            let Some(stem) = p
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".jpg"))
            else {
                return false;
            };
            stem.len() == 40
                && stem.bytes().all(|b| b.is_ascii_hexdigit())
                && fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_ICON)
        })
}

/// The first of `names` in Steam's cache folder for the game.
fn steam_picture(steam_app_id: Option<u32>, names: &[&str]) -> Option<String> {
    let id = steam_app_id?;
    locate::steam_roots().into_iter().find_map(|root| {
        let cache = root.join("appcache").join("librarycache");
        let own = cache.join(id.to_string());
        let mut dirs = vec![own.clone()];
        if let Ok(read) = fs::read_dir(&own) {
            dirs.extend(
                read.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.is_dir()),
            );
        }
        let path = names.iter().find_map(|name| {
            dirs.iter()
                .map(|d| d.join(name))
                .chain(std::iter::once(cache.join(format!("{id}_{name}"))))
                .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_BANNER))
        })?;
        Some(data_url("image/jpeg", &fs::read(path).ok()?))
    })
}

fn data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64(bytes))
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(TABLE[(n >> shift) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ---------- Pictures from Steam's servers ----------
//
// Steam keeps pictures on this computer only for games in its library that
// it has shown. For the rest (a Steam game Steam has not drawn yet, or a
// game from Epic or another store) Zazam asks Steam's public picture
// server, by app id, and keeps what it gets in %LOCALAPPDATA%\Zazam\art.
// A game from another store is matched to its Steam app id by name, with
// Steam's store search. Only the app id or the game's name is sent.

/// How long a picture Steam does not have is not asked for again.
const MISSING_AGAIN: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

fn art_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Zazam").join("art"))
}

fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .new_agent()
}

/// One of Steam's pictures of a game (`library_600x900.jpg`,
/// `library_hero.jpg`, `logo.png`, `header.jpg`), from the local copy or
/// Steam's server.
pub fn online_picture(app_id: u32, name: &str) -> Option<String> {
    let dir = art_dir()?;
    let file = dir.join(format!("{app_id}_{name}"));
    let missing = dir.join(format!("{app_id}_{name}.missing"));
    let mime = if name.ends_with(".png") {
        "image/png"
    } else {
        "image/jpeg"
    };
    if let Ok(bytes) = fs::read(&file) {
        return Some(data_url(mime, &bytes));
    }
    if fs::metadata(&missing)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < MISSING_AGAIN))
    {
        return None;
    }
    let urls = [
        format!(
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/{app_id}/{name}"
        ),
        format!("https://cdn.akamai.steamstatic.com/steam/apps/{app_id}/{name}"),
    ];
    let agent = agent();
    let bytes = urls.iter().find_map(|url| {
        let mut response = agent.get(url).call().ok()?;
        if !response.status().is_success() {
            return None;
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BANNER)
            .read_to_vec()
            .ok()?;
        let looks_right = if mime == "image/png" {
            bytes.starts_with(b"\x89PNG")
        } else {
            bytes.starts_with(&[0xFF, 0xD8])
        };
        looks_right.then_some(bytes)
    });
    let _ = fs::create_dir_all(&dir);
    match bytes {
        Some(bytes) => {
            let _ = fs::write(&file, &bytes);
            Some(data_url(mime, &bytes))
        }
        None => {
            let _ = fs::write(&missing, b"");
            None
        }
    }
}

/// The Steam app id of a game sold under `name`, when Steam's store search
/// finds exactly that name. Answers are kept, also "not on Steam".
pub fn steam_id_by_name(name: &str) -> Option<u32> {
    let key = simple_name(name);
    if key.is_empty() {
        return None;
    }
    // Covers load side by side; one at a time here, so no answer is lost
    // when two write the file at once.
    static KNOWN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = KNOWN.lock().unwrap_or_else(|p| p.into_inner());
    let dir = art_dir()?;
    let known_file = dir.join("steam-ids.json");
    let mut known: std::collections::BTreeMap<String, Option<u32>> =
        fs::read_to_string(&known_file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
    if let Some(hit) = known.get(&key) {
        return *hit;
    }
    let mut response = agent()
        .get("https://store.steampowered.com/api/storesearch/")
        .query("term", name)
        .query("l", "english")
        .query("cc", "US")
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let answer: serde_json::Value = response.body_mut().read_json().ok()?;
    let id = answer["items"].as_array().and_then(|items| {
        items.iter().find_map(|item| {
            let same = item["name"].as_str().is_some_and(|n| simple_name(n) == key);
            same.then(|| item["id"].as_u64())
                .flatten()
                .and_then(|id| u32::try_from(id).ok())
        })
    });
    known.insert(key, id);
    let _ = fs::create_dir_all(&dir);
    if let Ok(text) = serde_json::to_string_pretty(&known) {
        let _ = fs::write(&known_file, text);
    }
    id
}

/// A name with only its letters and digits, in lower case: "Bloons TD 6"
/// and "BLOONS TD6" match; "™" and ":" do not matter.
fn simple_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The tall cover from this computer, else from Steam's server. A game
/// without a Steam app id is looked up by name.
pub fn cover_anywhere(steam_app_id: Option<u32>, name: &str) -> Option<String> {
    if let Some(url) = cover_for(steam_app_id) {
        return Some(url);
    }
    let id = steam_app_id.or_else(|| steam_id_by_name(name))?;
    // Demos and some small games have no tall cover: their wide picture,
    // cropped, is better than none.
    online_picture(id, "library_600x900.jpg")
        .or_else(|| {
            steam_picture(
                Some(id),
                &["library_hero.jpg", "header.jpg", "library_header.jpg"],
            )
        })
        .or_else(|| online_picture(id, "header.jpg"))
}

/// The game page's banner from this computer, else from Steam's server.
pub fn banner_anywhere(steam_app_id: Option<u32>, name: &str) -> Option<Banner> {
    if let Some(banner) = banner_for(steam_app_id) {
        return Some(banner);
    }
    let id = steam_app_id.or_else(|| steam_id_by_name(name))?;
    let image =
        online_picture(id, "library_hero.jpg").or_else(|| online_picture(id, "header.jpg"))?;
    let logo = online_picture(id, "logo.png");
    Some(Banner { image, logo })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_steams_hashed_icon_only() {
        let dir = std::env::temp_dir().join(format!("zazam-art-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("header.jpg"), b"x").unwrap();
        assert_eq!(icon_in(&dir), None);
        let icon = dir.join(format!("{}.jpg", "a".repeat(40)));
        fs::write(&icon, b"x").unwrap();
        assert_eq!(icon_in(&dir), Some(icon));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_match_without_marks_and_case() {
        assert_eq!(simple_name("Bloons TD 6"), simple_name("BLOONS TD6"));
        assert_eq!(simple_name("Fallout Shelter™"), "falloutshelter");
        assert_eq!(simple_name(" : "), "");
    }

    #[test]
    fn encodes_base64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}

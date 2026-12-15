//! Updates for dev builds: GitHub Actions publishes every push as the
//! release `<branch>-latest` in the private Zazam-dev repo. Zazam reads that
//! release with a read-only key the user pastes into About (kept in
//! `%APPDATA%\Zazam\update-key.txt`, never in the exe), and when it was
//! built from another commit, downloads its installer, runs it quietly and
//! starts again.
//!
//! Only builds made by Actions know their commit (`ZAZAM_BUILD`); a build
//! made on a computer never offers updates.
//!
//! Before an update, the program files are copied aside
//! (`%LOCALAPPDATA%\Zazam\previous-version`), so About can go back to the
//! version from before it when a new build is broken.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

const REPO: &str = "Tinkes-Productions/Zazam-dev";
/// The commit Actions built this exe from.
pub const BUILD: Option<&str> = non_empty(option_env!("ZAZAM_BUILD"));
/// The branch it came from: its release is `<branch>-latest`.
const CHANNEL: Option<&str> = non_empty(option_env!("ZAZAM_CHANNEL"));

const fn non_empty(text: Option<&'static str>) -> Option<&'static str> {
    match text {
        Some(t) if !t.is_empty() => Some(t),
        _ => None,
    }
}
/// An installer is far smaller; this only stops a runaway download.
const MAX_BYTES: u64 = 400 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    /// The commit this exe was built from (short), when Actions built it.
    pub build: Option<String>,
    pub channel: Option<String>,
    /// Whether a key is saved.
    pub has_key: bool,
    /// A newer build to install.
    pub available: Option<Available>,
    /// Why the check did not work.
    pub error: Option<String>,
    /// The version from before the last update, to go back to.
    pub previous: Option<Previous>,
}

/// The program files kept from before the last update.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Previous {
    /// The build it was (short).
    pub build: String,
    /// When it was put aside, in seconds since 1970.
    pub saved: u64,
    /// The program's file name, like `Zazam.exe`.
    exe: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Available {
    /// The commit it was built from (short).
    pub build: String,
    /// When it was published (ISO time).
    pub published: String,
    pub size: u64,
    #[serde(skip)]
    asset_id: u64,
}

fn key_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("Zazam").join("update-key.txt"))
}

fn key() -> Option<String> {
    let text = fs::read_to_string(key_file()?).ok()?;
    let key = text.trim().to_string();
    (!key.is_empty()).then_some(key)
}

/// Saves the key (empty removes it).
pub fn save_key(key: &str) -> Result<(), String> {
    let path = key_file().ok_or("The APPDATA folder is not set.")?;
    let key = key.trim();
    if key.is_empty() {
        let _ = fs::remove_file(&path);
        return Ok(());
    }
    if !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("That does not look like a GitHub key.".into());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(&path, key).map_err(|e| e.to_string())
}

fn short(sha: &str) -> String {
    sha.chars().take(7).collect()
}

fn agent() -> ureq::Agent {
    // Windows' own TLS and certificates, like the BepInEx download.
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// Looks for a newer build of this exe's branch.
pub fn check() -> UpdateState {
    let mut state = UpdateState {
        build: BUILD.map(short),
        channel: CHANNEL.map(str::to_string),
        has_key: key().is_some(),
        available: None,
        error: None,
        previous: previous(),
    };
    let (Some(build), Some(channel), Some(key)) = (BUILD, CHANNEL, key()) else {
        return state;
    };
    match latest(&key, channel) {
        Ok(Some(found)) if !build.starts_with(&found.build) && !found.build.starts_with(build) => {
            state.available = Some(Available {
                build: short(&found.build),
                ..found
            });
        }
        Ok(_) => {}
        Err(e) => state.error = Some(e),
    }
    state
}

fn latest(key: &str, channel: &str) -> Result<Option<Available>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/tags/{channel}-latest");
    let mut response = agent()
        .get(&url)
        .header("Authorization", &format!("Bearer {key}"))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "Zazam")
        .call()
        .map_err(|e| format!("Could not reach GitHub ({e})."))?;
    match response.status().as_u16() {
        200 => {}
        401 => {
            return Err("GitHub did not accept the update key. Paste a new one in About.".into());
        }
        403 | 404 => {
            return Err("The update key cannot read Zazam-dev, or there is no build yet.".into());
        }
        code => return Err(format!("GitHub answered {code}.")),
    }
    let release: Json = response
        .body_mut()
        .read_json()
        .map_err(|e| format!("GitHub's answer was not readable ({e})."))?;
    let Some(build) = release["target_commitish"].as_str() else {
        return Ok(None);
    };
    let asset = release["assets"].as_array().and_then(|assets| {
        assets.iter().find(|a| {
            a["name"]
                .as_str()
                .is_some_and(|n| n.to_ascii_lowercase().ends_with("-setup.exe"))
        })
    });
    let Some(asset) = asset else {
        return Ok(None);
    };
    Ok(Some(Available {
        build: build.to_string(),
        published: release["published_at"].as_str().unwrap_or("").to_string(),
        size: asset["size"].as_u64().unwrap_or(0),
        asset_id: asset["id"]
            .as_u64()
            .ok_or("The release has no installer id.")?,
    }))
}

/// Downloads the newer build's installer and starts it quietly, followed by
/// Zazam again. The caller exits right after, so the installer can replace
/// the exe.
pub fn install() -> Result<(), String> {
    let channel = CHANNEL.ok_or("This build was made on a computer, not by GitHub.")?;
    let key = key().ok_or("Paste an update key in About first.")?;
    let found = latest(&key, channel)?.ok_or("There is no newer build.")?;
    let url = format!(
        "https://api.github.com/repos/{REPO}/releases/assets/{}",
        found.asset_id
    );
    // GitHub sends the file from another host; ureq does not pass the key on.
    let mut response = agent()
        .get(&url)
        .header("Authorization", &format!("Bearer {key}"))
        .header("Accept", "application/octet-stream")
        .header("User-Agent", "Zazam")
        .call()
        .map_err(|e| format!("The download failed ({e})."))?;
    if !response.status().is_success() {
        return Err(format!(
            "The download failed (GitHub answered {}).",
            response.status()
        ));
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .map_err(|e| format!("The download failed ({e})."))?;
    // Every Windows exe starts with MZ; anything else is an error page.
    if bytes.len() < 1024 * 1024 || !bytes.starts_with(b"MZ") {
        return Err("The download was not an installer.".into());
    }
    let dir = std::env::temp_dir().join("Zazam-update");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let setup = dir.join("Zazam-setup.exe");
    fs::write(&setup, &bytes).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    crate::applog::line(&format!(
        "updating from {} to {}",
        BUILD.map(short).unwrap_or_default(),
        short(&found.build)
    ));
    // Without a copy there is no way back, but the update still goes on.
    if let Err(e) = keep_previous(&exe) {
        crate::applog::line(&format!("could not keep this version to go back to: {e}"));
    }
    run_after_exit(&setup, &exe)
}

fn previous_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|dir| PathBuf::from(dir).join("Zazam").join("previous-version"))
}

/// The version kept from before the last update, unless that is the one
/// running now (after going back to it).
pub fn previous() -> Option<Previous> {
    let build = BUILD?;
    let dir = previous_dir()?;
    let note: Previous =
        serde_json::from_str(&fs::read_to_string(dir.join("version.json")).ok()?).ok()?;
    let here = short(build);
    (note.build != here && dir.join("files").join(&note.exe).is_file()).then_some(note)
}

/// Copies this version's program files aside, before an update replaces
/// them.
fn keep_previous(exe: &Path) -> Result<(), String> {
    let build = BUILD.ok_or("This build was made on a computer.")?;
    let dir = previous_dir().ok_or("The LOCALAPPDATA folder is not set.")?;
    let from = exe.parent().ok_or("Zazam's folder is unknown.")?;
    let files = dir.join("files");
    let _ = fs::remove_dir_all(&files);
    copy_program(from, &files).map_err(|e| e.to_string())?;
    let note = Previous {
        build: short(build),
        saved: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        exe: exe
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or("Zazam's exe has no name.")?,
    };
    let text = serde_json::to_string_pretty(&note).map_err(|e| e.to_string())?;
    fs::write(dir.join("version.json"), text).map_err(|e| e.to_string())
}

/// Copies Zazam's program files: the exes and DLLs beside the exe and the
/// `clr` folder. What Zazam keeps in the same folder (logs, pictures,
/// settings) and the uninstaller stay out. Returns how many files.
fn copy_program(from: &Path, to: &Path) -> io::Result<usize> {
    fs::create_dir_all(to)?;
    let mut copied = 0;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if path.is_file()
            && (name.ends_with(".exe") || name.ends_with(".dll"))
            && !name.starts_with("uninstall")
        {
            fs::copy(&path, to.join(entry.file_name()))?;
            copied += 1;
        } else if path.is_dir() && name == "clr" {
            copied += copy_dir(&path, &to.join("clr"))?;
        }
    }
    Ok(copied)
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<usize> {
    fs::create_dir_all(to)?;
    let mut copied = 0;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            copied += copy_dir(&path, &to.join(entry.file_name()))?;
        } else {
            fs::copy(&path, to.join(entry.file_name()))?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Puts the version from before the last update back after Zazam exits,
/// and starts it. The caller exits right after.
pub fn roll_back() -> Result<(), String> {
    let previous = previous()
        .ok_or("No earlier version is kept. Zazam keeps one each time it updates itself.")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("Zazam's folder is unknown.")?;
    let files = previous_dir()
        .ok_or("The LOCALAPPDATA folder is not set.")?
        .join("files");
    crate::applog::line(&format!(
        "going back from {} to {}",
        BUILD.map(short).unwrap_or_default(),
        previous.build
    ));
    copy_back_after_exit(&files, dir, &dir.join(&previous.exe))
}

#[cfg(windows)]
fn copy_back_after_exit(files: &Path, dir: &Path, exe: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Wait for Zazam to close, copy the old files over, then start it again.
    let script = format!(
        "ping -n 3 127.0.0.1 >nul & xcopy \"{}\" \"{}\" /E /Y /Q /I >nul & start \"\" \"{}\"",
        files.display(),
        dir.display(),
        exe.display()
    );
    Command::new("cmd")
        .arg("/C")
        .raw_arg(&script)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not go back ({e})."))
}

#[cfg(not(windows))]
fn copy_back_after_exit(_: &Path, _: &Path, _: &Path) -> Result<(), String> {
    Err("Going back only works on Windows.".into())
}

#[cfg(windows)]
fn run_after_exit(setup: &std::path::Path, exe: &std::path::Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Wait for Zazam to close, install quietly (/S), then start it again.
    let script = format!(
        "ping -n 3 127.0.0.1 >nul & \"{}\" /S & start \"\" \"{}\"",
        setup.display(),
        exe.display()
    );
    Command::new("cmd")
        .arg("/C")
        .raw_arg(&script)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start the installer ({e})."))
}

#[cfg(not(windows))]
fn run_after_exit(_: &std::path::Path, _: &std::path::Path) -> Result<(), String> {
    Err("Updates only work on Windows.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_program_files_are_kept() {
        let base = std::env::temp_dir().join(format!("zazam-previous-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let app = base.join("app");
        fs::create_dir_all(app.join("clr")).unwrap();
        fs::create_dir_all(app.join("logs")).unwrap();
        for name in [
            "Zazam.exe",
            "zazam-cli.exe",
            "Zazam.MonoPayload.dll",
            "uninstall.exe",
            "settings.json",
        ] {
            fs::write(app.join(name), name).unwrap();
        }
        fs::write(app.join("clr").join("zazam-clr.exe"), "clr").unwrap();
        fs::write(app.join("logs").join("zazam.log"), "log").unwrap();
        let kept = base.join("kept");
        assert_eq!(copy_program(&app, &kept).unwrap(), 4);
        assert!(kept.join("Zazam.exe").is_file());
        assert!(kept.join("clr").join("zazam-clr.exe").is_file());
        assert!(!kept.join("uninstall.exe").exists());
        assert!(!kept.join("settings.json").exists());
        assert!(!kept.join("logs").exists());
        fs::remove_dir_all(&base).unwrap();
    }
}

//! Updates: each version is a release in the public Zazam repo (tag
//! `vX.Y.Z`, with the installer attached). Zazam asks GitHub for the latest
//! release, and when its version is newer than this one, downloads the
//! installer, checks it against the SHA-256 GitHub lists for it, runs it
//! quietly and starts again. No key or account is needed.
//!
//! Before an update, the program files are copied aside
//! (`%LOCALAPPDATA%\Zazam\previous-version`), so About can go back to the
//! version from before it when a new one is broken.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use sha2::{Digest, Sha256};

const REPO: &str = "Tinkes-Productions/Zazam";
/// This exe's version (Cargo.toml's).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// An installer is far smaller; this only stops a runaway download.
const MAX_BYTES: u64 = 400 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    /// This exe's version.
    pub version: String,
    /// A newer version to install.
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
    /// The version it was.
    #[serde(alias = "build")]
    pub version: String,
    /// When it was put aside, in seconds since 1970.
    pub saved: u64,
    /// The program's file name, like `Zazam.exe`.
    exe: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Available {
    /// Its version, without the `v`.
    pub version: String,
    /// When it was published (ISO time).
    pub published: String,
    pub size: u64,
    #[serde(skip)]
    download: String,
    /// The installer's SHA-256 (hex), when GitHub lists one.
    #[serde(skip)]
    sha256: Option<String>,
}

/// `v0.2.1` or `0.2.1` as numbers; anything after a `-` or `+` is left out.
fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let major = parts.next()??;
    let minor = parts.next().unwrap_or(Some(0))?;
    let patch = parts.next().unwrap_or(Some(0))?;
    Some((major, minor, patch))
}

/// The release page of a version, to read what changed.
pub fn release_page(version: &str) -> Option<String> {
    let (major, minor, patch) = parse_version(version)?;
    Some(format!(
        "https://github.com/{REPO}/releases/tag/v{major}.{minor}.{patch}"
    ))
}

/// Whether `found` is a newer version than `current`.
fn is_newer(found: &str, current: &str) -> bool {
    match (parse_version(found), parse_version(current)) {
        (Some(found), Some(current)) => found > current,
        _ => false,
    }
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

/// Looks for a newer version.
pub fn check() -> UpdateState {
    let mut state = UpdateState {
        version: VERSION.to_string(),
        available: None,
        error: None,
        previous: previous(),
    };
    match latest() {
        Ok(Some(found)) if is_newer(&found.version, VERSION) => state.available = Some(found),
        Ok(_) => {}
        Err(e) => state.error = Some(e),
    }
    state
}

/// The latest release (GitHub leaves drafts and pre-releases out of it).
fn latest() -> Result<Option<Available>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut response = agent()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "Zazam")
        .call()
        .map_err(|e| format!("Could not reach GitHub ({e})."))?;
    match response.status().as_u16() {
        200 => {}
        // No release yet.
        404 => return Ok(None),
        // GitHub allows 60 checks an hour from one address without an account.
        403 | 429 => return Err("GitHub asked to wait a while before checking again.".into()),
        code => return Err(format!("GitHub answered {code}.")),
    }
    let release: Json = response
        .body_mut()
        .read_json()
        .map_err(|e| format!("GitHub's answer was not readable ({e})."))?;
    Ok(release_info(&release))
}

fn release_info(release: &Json) -> Option<Available> {
    let tag = release["tag_name"].as_str()?;
    parse_version(tag)?;
    let asset = release["assets"].as_array()?.iter().find(|a| {
        a["name"]
            .as_str()
            .is_some_and(|n| n.to_ascii_lowercase().ends_with("-setup.exe"))
    })?;
    let sha256 = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(str::to_ascii_lowercase);
    Some(Available {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        published: release["published_at"].as_str().unwrap_or("").to_string(),
        size: asset["size"].as_u64().unwrap_or(0),
        download: asset["browser_download_url"].as_str()?.to_string(),
        sha256,
    })
}

/// Downloads the newer version's installer and starts it quietly, followed
/// by Zazam again. The caller exits right after, so the installer can
/// replace the exe.
pub fn install() -> Result<(), String> {
    let found = latest()?
        .filter(|f| is_newer(&f.version, VERSION))
        .ok_or("There is no newer version.")?;
    // GitHub sends the file from another host; ureq follows it there.
    let mut response = agent()
        .get(&found.download)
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
    if let Some(want) = &found.sha256 {
        let got: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if &got != want {
            return Err("The download was damaged (its SHA-256 did not match). Try again.".into());
        }
    }
    let dir = std::env::temp_dir().join("Zazam-update");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let setup = dir.join("Zazam-setup.exe");
    fs::write(&setup, &bytes).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    crate::applog::line(&format!("updating from {VERSION} to {}", found.version));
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
    let dir = previous_dir()?;
    let note: Previous =
        serde_json::from_str(&fs::read_to_string(dir.join("version.json")).ok()?).ok()?;
    (note.version != VERSION && dir.join("files").join(&note.exe).is_file()).then_some(note)
}

/// Copies this version's program files aside, before an update replaces
/// them.
fn keep_previous(exe: &Path) -> Result<(), String> {
    let dir = previous_dir().ok_or("The LOCALAPPDATA folder is not set.")?;
    let from = exe.parent().ok_or("Zazam's folder is unknown.")?;
    let files = dir.join("files");
    let _ = fs::remove_dir_all(&files);
    copy_program(from, &files).map_err(|e| e.to_string())?;
    let note = Previous {
        version: VERSION.to_string(),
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
        "going back from {VERSION} to {}",
        previous.version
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
    fn versions_compare_as_numbers() {
        assert!(is_newer("v0.2.10", "0.2.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("v0.2.1", "0.2.1"));
        assert!(!is_newer("v0.2.0", "0.2.1"));
        assert!(!is_newer("dev-latest", "0.2.1"));
        assert_eq!(parse_version("v0.3.0-beta.1"), Some((0, 3, 0)));
    }

    #[test]
    fn a_release_gives_its_installer_and_hash() {
        let release = serde_json::json!({
            "tag_name": "v0.2.2",
            "published_at": "2026-12-20T10:00:00Z",
            "assets": [
                {"name": "zazam-cli.exe", "size": 1, "browser_download_url": "https://example.invalid/cli"},
                {"name": "Zazam_0.2.2_x64-setup.exe", "size": 9000000, "digest": "sha256:ABC123",
                 "browser_download_url": "https://example.invalid/setup"}
            ]
        });
        let found = release_info(&release).unwrap();
        assert_eq!(found.version, "0.2.2");
        assert_eq!(found.download, "https://example.invalid/setup");
        assert_eq!(found.sha256.as_deref(), Some("abc123"));
        assert!(release_info(&serde_json::json!({"tag_name": "v0.2.3", "assets": []})).is_none());
    }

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

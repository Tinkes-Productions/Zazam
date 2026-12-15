//! Sets up a Unity game for the Zazam plugin, so nobody has to install
//! anything by hand.
//!
//! `install` puts BepInEx into the game folder (unless the game already has
//! it) and copies the Zazam plugin into `BepInEx\plugins\Zazam`. Mono games
//! get BepInEx 5 and `Zazam.MonoPayload.dll`; IL2CPP games (they have
//! `GameAssembly.dll`) get BepInEx 6 and `Zazam.Il2CppPayload.dll`. Every
//! file Zazam adds is listed in `BepInEx\zazam-installed.txt`, so `remove`
//! takes away exactly those and leaves the game as it was. A BepInEx that
//! the user installed themselves is never touched.
//!
//! BepInEx comes from its official GitHub release. The version is pinned and
//! the download is checked against a SHA-256 hash, so a changed or broken
//! file is never written into the game.
//!
//! Other engines (Unreal, own engines) are refused with a message that
//! points at the memory commands, which need no setup at all.

use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};
use thiserror::Error;

/// A BepInEx release Zazam installs, and the plugin that goes with it.
#[derive(Debug, PartialEq, Eq)]
pub struct Loader {
    /// Shown to the user, like `BepInEx 5.4.23.6`.
    pub name: &'static str,
    url: &'static str,
    sha256: &'static str,
    /// The real zip is smaller. Anything far bigger is not it.
    max_bytes: u64,
    /// This file is in the game when this BepInEx is installed.
    marker: &'static str,
    /// File name of the plugin, as `dotnet build` makes it.
    pub payload_file: &'static str,
    /// The payload project in the repo, like `payload/MonoPayload`.
    pub payload_project: &'static str,
    /// Where `dotnet build -c Release` puts the plugin, inside the project.
    pub payload_output: &'static str,
    /// The newest IL2CPP metadata version this BepInEx reads (0 for Mono).
    metadata_max: u32,
}

/// BepInEx 5 for Unity Mono games.
pub const BEPINEX_5: Loader = Loader {
    name: "BepInEx 5.4.23.6",
    url: "https://github.com/BepInEx/BepInEx/releases/download/v5.4.23.6/BepInEx_win_x64_5.4.23.6.zip",
    sha256: "6c57a714a892efb4e9e1fef63d608a3391f30ec984031c465404e4ee381a0755",
    max_bytes: 16 * 1024 * 1024,
    marker: BEPINEX_5_DLL,
    payload_file: "Zazam.MonoPayload.dll",
    payload_project: "payload/MonoPayload",
    payload_output: "bin/Release/net472",
    metadata_max: 0,
};

/// BepInEx 5 for 32-bit Unity Mono games. Same plugin, the loader is x86.
pub const BEPINEX_5_X86: Loader = Loader {
    name: "BepInEx 5.4.23.6 (32-bit)",
    url: "https://github.com/BepInEx/BepInEx/releases/download/v5.4.23.6/BepInEx_win_x86_5.4.23.6.zip",
    sha256: "a4024dafaca5d3784097e34b3c2921415030c0b461e52f30053ed8914be9622d",
    max_bytes: 16 * 1024 * 1024,
    marker: BEPINEX_5_DLL,
    payload_file: "Zazam.MonoPayload.dll",
    payload_project: "payload/MonoPayload",
    payload_output: "bin/Release/net472",
    metadata_max: 0,
};

/// BepInEx 6 for 32-bit Unity IL2CPP games, with its own 32-bit .NET. The
/// plugin is the same AnyCPU build as for 64-bit games.
pub const BEPINEX_6_IL2CPP_X86: Loader = Loader {
    name: "BepInEx 6.0.0-pre.2 (IL2CPP, 32-bit)",
    url: "https://github.com/BepInEx/BepInEx/releases/download/v6.0.0-pre.2/BepInEx-Unity.IL2CPP-win-x86-6.0.0-pre.2.zip",
    sha256: "cfef3a1e946dac5db8b9de4de1a922f47584dd775da32863f36762fbaad80f19",
    max_bytes: 96 * 1024 * 1024,
    marker: BEPINEX_6_IL2CPP_DLL,
    payload_file: "Zazam.Il2CppPayload.dll",
    payload_project: "payload/Il2CppPayload",
    payload_output: "bin/Release/net6.0",
    metadata_max: PRE2_METADATA_MAX,
};

/// BepInEx 6 for 64-bit Unity IL2CPP games. It brings its own .NET, so the
/// zip is much bigger. Keep the version and hash the same as in
/// `payload/Il2CppPayload/BepInExCore.targets`.
pub const BEPINEX_6_IL2CPP: Loader = Loader {
    name: "BepInEx 6.0.0-pre.2 (IL2CPP)",
    url: "https://github.com/BepInEx/BepInEx/releases/download/v6.0.0-pre.2/BepInEx-Unity.IL2CPP-win-x64-6.0.0-pre.2.zip",
    sha256: "616ec7eb06cf11b2a0000e8fcef04d1b12bb58e84a2e0bdac9523234fc193ceb",
    max_bytes: 96 * 1024 * 1024,
    marker: BEPINEX_6_IL2CPP_DLL,
    payload_file: "Zazam.Il2CppPayload.dll",
    payload_project: "payload/Il2CppPayload",
    payload_output: "bin/Release/net6.0",
    metadata_max: PRE2_METADATA_MAX,
};

/// BepInEx 6 bleeding edge for 64-bit Unity IL2CPP games that pre.2 cannot
/// read: Unity 2022.3 and Unity 6. Same plugin as for pre.2.
pub const BEPINEX_6_IL2CPP_BE: Loader = Loader {
    name: "BepInEx 6.0.0-be.793 (IL2CPP)",
    url: "https://builds.bepinex.dev/projects/bepinex_be/793/BepInEx-Unity.IL2CPP-win-x64-6.0.0-be.793%2Bdbc82f0.zip",
    sha256: "5b63d7d0e92a2448ccd13b738ff95ff1cc1026c6d718555d4df8e6c824953ac4",
    max_bytes: 96 * 1024 * 1024,
    marker: BEPINEX_6_IL2CPP_DLL,
    payload_file: "Zazam.Il2CppPayload.dll",
    payload_project: "payload/Il2CppPayload",
    payload_output: "bin/Release/net6.0",
    metadata_max: BE_METADATA_MAX,
};

/// The same for 32-bit Unity IL2CPP games.
pub const BEPINEX_6_IL2CPP_BE_X86: Loader = Loader {
    name: "BepInEx 6.0.0-be.793 (IL2CPP, 32-bit)",
    url: "https://builds.bepinex.dev/projects/bepinex_be/793/BepInEx-Unity.IL2CPP-win-x86-6.0.0-be.793%2Bdbc82f0.zip",
    sha256: "6eb35cec828f16836674231b2ab4ab1db6c9953b7a11b34b8c8badba14218ed2",
    max_bytes: 96 * 1024 * 1024,
    marker: BEPINEX_6_IL2CPP_DLL,
    payload_file: "Zazam.Il2CppPayload.dll",
    payload_project: "payload/Il2CppPayload",
    payload_output: "bin/Release/net6.0",
    metadata_max: BE_METADATA_MAX,
};

/// Every IL2CPP BepInEx Zazam installs, so the one in a game can be told
/// from its name.
const IL2CPP_LOADERS: [&Loader; 4] = [
    &BEPINEX_6_IL2CPP,
    &BEPINEX_6_IL2CPP_X86,
    &BEPINEX_6_IL2CPP_BE,
    &BEPINEX_6_IL2CPP_BE_X86,
];

/// The newest IL2CPP metadata version that the bleeding edge build reads:
/// Unity 2022.3 and Unity 6.0 (31). Newer formats are left alone until a
/// newer build is pinned; those games are still read from outside.
const BE_METADATA_MAX: u32 = 31;

/// The newest IL2CPP metadata version (the format of a game's
/// `global-metadata.dat`) that BepInEx 6.0.0-pre.2 reads: Unity 2021 and
/// older. Unity 2022.3 and Unity 6 games have 31 and newer, and pre.2 closes
/// them at start.
const PRE2_METADATA_MAX: u32 = 29;
/// The first four bytes of `global-metadata.dat`.
const METADATA_MAGIC: u32 = 0xFAB1_1BAF;

impl Loader {
    /// BepInEx 5 for Mono, 32 or 64-bit.
    pub fn is_bepinex_5(&self) -> bool {
        self.marker == BEPINEX_5_DLL
    }

    /// BepInEx 6 for IL2CPP, 32 or 64-bit.
    pub fn is_il2cpp(&self) -> bool {
        self.marker == BEPINEX_6_IL2CPP_DLL
    }
}

/// Lists the files Zazam added, relative to the game folder, one per line.
const MANIFEST: &str = "BepInEx/zazam-installed.txt";
/// Names the BepInEx Zazam put in the game ([`Loader::name`]). Games set up
/// before it existed have none: they got pre.2.
const INSTALLED_LOADER: &str = "BepInEx/zazam-bepinex.txt";
const PLUGIN_DIR: &str = "BepInEx/plugins/Zazam";
const BEPINEX_5_DLL: &str = "BepInEx/core/BepInEx.dll";
const BEPINEX_6_IL2CPP_DLL: &str = "BepInEx/core/BepInEx.Unity.IL2CPP.dll";
const BEPINEX_6_MONO_DLL: &str = "BepInEx/core/BepInEx.Unity.Mono.dll";
const DOORSTOP_CONFIG: &str = "doorstop_config.ini";
/// The name BepInEx's loader (Doorstop) comes with in the zip.
const DOORSTOP_DLL: &str = "winhttp.dll";
/// Names the Doorstop loader also works under, in the order Zazam tries
/// them. When another tool already uses `winhttp.dll`, the loader goes in
/// under the next free name, so both load and neither file is touched.
const PROXY_NAMES: [&str; 3] = ["winhttp.dll", "version.dll", "winmm.dll"];

/// The first loader name no file in the game folder uses yet.
fn free_proxy_name(game: &Game) -> Option<&'static str> {
    PROXY_NAMES
        .into_iter()
        .find(|name| !game.dir.join(name).exists())
}

#[derive(Debug, Error)]
pub enum SetupError {
    #[error(
        "{0} does not look like a game folder. Give the game's exe, its folder, or the name of the running game."
    )]
    NotAGame(PathBuf),

    #[error(
        "This is not a Unity game. The Zazam plugin only works in Unity games. Use the memory commands instead (zazam find, next, write, freeze): they need no setup."
    )]
    NotUnity,

    #[error(
        "The game has BepInEx 6, but in a Unity Mono game the Zazam plugin needs BepInEx 5. Remove BepInEx 6 from the game folder, or use the memory commands instead."
    )]
    BepInEx6,

    #[error(
        "The game has a BepInEx for Unity Mono, but this is an IL2CPP game, which needs BepInEx 6 for IL2CPP. Remove that BepInEx from the game folder, or use the memory commands instead."
    )]
    WrongBepInEx,

    #[error(
        "Other tools already use {0} in the game folder. Zazam leaves them alone so they keep working, and has no free name left for its own loader."
    )]
    ForeignLoader(String),

    #[error(
        "This game is made with a newer Unity than the BepInEx that Zazam installs can read (IL2CPP metadata version {0}), so the game would close at start. Zazam leaves the game as it is."
    )]
    NewUnity(u32),

    #[error(
        "The game has moved to a newer Unity (IL2CPP metadata version {0}) that the BepInEx Zazam put in it cannot read, so the game may close at start. Press Remove setup to take Zazam's BepInEx out, then Set up again for a newer one."
    )]
    OutgrownBepInEx(u32),

    #[error("BepInEx could not be downloaded ({0}). Check the internet connection and try again.")]
    Download(String),

    #[error(
        "The downloaded BepInEx is not the expected file, so it was not installed. Try again later. If this keeps happening, please report it."
    )]
    BadDownload,

    #[error("The BepInEx download could not be opened as a zip file ({0}).")]
    BadZip(String),

    #[error("Could not change {path}: {source}. Close the game and try again.")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

pub type Result<T> = std::result::Result<T, SetupError>;

/// A game's exe and the folder it is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Game {
    pub dir: PathBuf,
    pub exe: PathBuf,
}

impl Game {
    /// Finds the game from its exe or from its folder.
    pub fn locate(path: &Path) -> Result<Game> {
        if path.is_file() {
            let dir = path
                .parent()
                .ok_or_else(|| SetupError::NotAGame(path.to_path_buf()))?;
            return Ok(Game {
                dir: dir.to_path_buf(),
                exe: path.to_path_buf(),
            });
        }
        if path.is_dir() {
            // A Unity game's exe sits next to <exe name>_Data.
            let entries = read_dir(path)?;
            for entry in &entries {
                let Some(stem) = entry
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.strip_suffix("_Data"))
                else {
                    continue;
                };
                let exe = path.join(format!("{stem}.exe"));
                if entry.is_dir() && exe.is_file() {
                    return Ok(Game {
                        dir: path.to_path_buf(),
                        exe,
                    });
                }
            }
        }
        Err(SetupError::NotAGame(path.to_path_buf()))
    }

    /// The exe name without `.exe`, like `REPO`.
    fn stem(&self) -> String {
        self.exe
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.join(format!("{}_Data", self.stem()))
    }

    /// Which Unity runtime the game uses.
    pub fn runtime(&self) -> Runtime {
        if self.dir.join("GameAssembly.dll").is_file() {
            return Runtime::Il2Cpp;
        }
        let managed = self.data_dir().join("Managed");
        if managed.join("UnityEngine.CoreModule.dll").is_file()
            || managed.join("UnityEngine.dll").is_file()
        {
            Runtime::Mono
        } else {
            Runtime::NotUnity
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        let mut path = self.dir.clone();
        path.extend(relative.split('/'));
        path
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runtime {
    Mono,
    Il2Cpp,
    NotUnity,
}

impl Runtime {
    /// The BepInEx and plugin for this runtime, if Zazam has one.
    pub fn loader(self) -> Option<&'static Loader> {
        match self {
            Runtime::Mono => Some(&BEPINEX_5),
            Runtime::Il2Cpp => Some(&BEPINEX_6_IL2CPP),
            Runtime::NotUnity => None,
        }
    }
}

/// The BepInEx and plugin this game needs, or why Zazam cannot set it up.
pub fn loader_for(game: &Game) -> Result<&'static Loader> {
    match game.runtime() {
        // The game code is in GameAssembly.dll, built for the same CPU as the
        // exe. pre.2 is the release; the bleeding edge build only goes into
        // games made with a Unity that pre.2 cannot read.
        Runtime::Il2Cpp => {
            let x86 = is_32_bit(&game.dir.join("GameAssembly.dll"))?;
            let newer = il2cpp_metadata_version(game).is_some_and(|v| v > PRE2_METADATA_MAX);
            Ok(match (x86, newer) {
                (false, false) => &BEPINEX_6_IL2CPP,
                (true, false) => &BEPINEX_6_IL2CPP_X86,
                (false, true) => &BEPINEX_6_IL2CPP_BE,
                (true, true) => &BEPINEX_6_IL2CPP_BE_X86,
            })
        }
        Runtime::Mono if is_32_bit(&game.exe)? => Ok(&BEPINEX_5_X86),
        runtime => runtime.loader().ok_or(SetupError::NotUnity),
    }
}

/// True if the DLL is built for 32-bit x86, from the machine field of its
/// PE header. Anything unreadable counts as 64-bit, so BepInEx can still say
/// what is wrong.
fn is_32_bit(dll: &Path) -> Result<bool> {
    let mut header = [0u8; 1024];
    let read = fs::File::open(dll)
        .and_then(|mut f| f.read(&mut header))
        .map_err(|source| SetupError::Io {
            path: dll.to_path_buf(),
            source,
        })?;
    let header = &header[..read];
    let Some(pe) = header
        .get(0x3C..0x40)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    else {
        return Ok(false);
    };
    Ok(match header.get(pe..pe + 6) {
        Some([b'P', b'E', 0, 0, lo, hi]) => u16::from_le_bytes([*lo, *hi]) == 0x014C,
        _ => false,
    })
}

/// The game's IL2CPP metadata version, from the head of its
/// `global-metadata.dat`. `None` for a Mono game, or for a file that is
/// missing or scrambled (some games encrypt it).
pub fn il2cpp_metadata_version(game: &Game) -> Option<u32> {
    let mut path = game.data_dir();
    path.extend(["il2cpp_data", "Metadata", "global-metadata.dat"]);
    let mut head = [0u8; 8];
    fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .ok()?;
    let magic = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    let version = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    (magic == METADATA_MAGIC && (16..1000).contains(&version)).then_some(version)
}

/// The IL2CPP metadata version of a game whose Unity is newer than the
/// BepInEx Zazam installs can read; `None` when it can read it.
pub fn too_new(game: &Game) -> Option<u32> {
    too_new_for(game, loader_for(game).ok()?)
}

/// Can Zazam read the game from outside, with nothing installed in it? A
/// 64-bit Unity IL2CPP game, yes: its classes can be found in its memory.
pub fn reads_from_outside(game: &Game) -> bool {
    game.runtime() == Runtime::Il2Cpp
        && is_32_bit(&game.dir.join("GameAssembly.dll")).is_ok_and(|x86| !x86)
}

/// The game's metadata version, when the BepInEx Zazam already put in it
/// cannot read it: the game has moved to a newer Unity since Set up.
pub fn outgrown(game: &Game) -> Option<u32> {
    if !matches!(bepinex_state(game), Ok(BepInExState::Ours)) {
        return None;
    }
    too_new_for(game, installed_loader(game)?)
}

/// The IL2CPP BepInEx Zazam put in the game, from its note, or pre.2 for a
/// game set up before the note existed. `None` for Mono games.
fn installed_loader(game: &Game) -> Option<&'static Loader> {
    let wanted = loader_for(game).ok().filter(|l| l.is_il2cpp())?;
    let x86 = wanted.name.contains("32-bit");
    let named = fs::read_to_string(game.path(INSTALLED_LOADER)).ok();
    Some(match named {
        Some(name) => IL2CPP_LOADERS
            .into_iter()
            .find(|l| l.name == name.trim())
            .unwrap_or(wanted),
        None if x86 => &BEPINEX_6_IL2CPP_X86,
        None => &BEPINEX_6_IL2CPP,
    })
}

/// The game's metadata version, when `loader` cannot read it.
fn too_new_for(game: &Game, loader: &Loader) -> Option<u32> {
    if loader.metadata_max == 0 {
        return None;
    }
    il2cpp_metadata_version(game).filter(|&version| version > loader.metadata_max)
}

/// The state of BepInEx in a game folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BepInExState {
    Missing,
    /// BepInEx 5 that Zazam installed.
    Ours,
    /// BepInEx 5 that someone else installed.
    Theirs,
}

/// Is the game's BepInEx in it, and who put it there? Fails on a BepInEx for
/// the other runtime, or another loader that would clash.
pub fn bepinex_state(game: &Game) -> Result<BepInExState> {
    let loader = loader_for(game)?;
    if loader.is_bepinex_5() {
        let core = game.path("BepInEx/core");
        if core.join("BepInEx.Core.dll").is_file() || core.join("BepInEx.Unity.Mono.dll").is_file()
        {
            return Err(SetupError::BepInEx6);
        }
    } else if game.path(BEPINEX_5_DLL).is_file() || game.path(BEPINEX_6_MONO_DLL).is_file() {
        return Err(SetupError::WrongBepInEx);
    }
    if game.path(loader.marker).is_file() {
        return Ok(if game.path(MANIFEST).is_file() {
            BepInExState::Ours
        } else {
            BepInExState::Theirs
        });
    }
    if game.dir.join("MelonLoader").exists() {
        return Err(SetupError::ForeignLoader("MelonLoader".to_string()));
    }
    if free_proxy_name(game).is_none() {
        return Err(SetupError::ForeignLoader(PROXY_NAMES.join(", ")));
    }
    Ok(BepInExState::Missing)
}

/// What `install` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallReport {
    /// The BepInEx this game uses.
    pub loader: &'static Loader,
    /// BepInEx was put into the game now.
    pub installed_bepinex: bool,
    /// The plugin was copied. `false` when no built plugin was given.
    pub installed_plugin: bool,
    /// `doorstop_config.ini` said `enabled = false` and was switched on.
    pub enabled_doorstop: bool,
    /// The loader went in under this name instead of `winhttp.dll`, because
    /// another tool already uses that name.
    pub loader_renamed: Option<&'static str>,
}

/// Sets the game up. `bepinex_zip` is only fetched when BepInEx is missing.
/// `payload` is the built plugin for this game's runtime (see
/// [`Loader::payload_file`]); with `None` only BepInEx is installed, so the
/// plugin can be built after that.
pub fn install(
    game: &Game,
    bepinex_zip: impl FnOnce(&Loader) -> Result<Vec<u8>>,
    payload: Option<&Path>,
) -> Result<InstallReport> {
    let loader = loader_for(game)?;
    let mut report = InstallReport {
        loader,
        installed_bepinex: false,
        installed_plugin: false,
        enabled_doorstop: false,
        loader_renamed: None,
    };
    let mut added = read_manifest(game)?;

    let state = bepinex_state(game)?;
    // A BepInEx that cannot read the game's Unity closes it at start. A
    // BepInEx the user put in is theirs to keep up to date.
    if state == BepInExState::Missing {
        if let Some(version) = too_new_for(game, loader) {
            return Err(SetupError::NewUnity(version));
        }
    }
    if let Some(version) = outgrown(game) {
        return Err(SetupError::OutgrownBepInEx(version));
    }
    if state == BepInExState::Missing {
        let zip = bepinex_zip(loader)?;
        verify(&zip, loader)?;
        let proxy = free_proxy_name(game).unwrap_or(DOORSTOP_DLL);
        if proxy != DOORSTOP_DLL {
            report.loader_renamed = Some(proxy);
        }
        let files = extract(&zip, &game.dir, proxy)?;
        added.extend(files);
        // Written right away, so a failure below can still be undone with remove.
        write_manifest(game, &added)?;
        let note = game.path(INSTALLED_LOADER);
        fs::write(&note, loader.name).map_err(|source| SetupError::Io { path: note, source })?;
        report.installed_bepinex = true;
    }
    report.enabled_doorstop = enable_doorstop(&game.dir.join(DOORSTOP_CONFIG))?;

    if let Some(payload) = payload {
        let dir = game.path(PLUGIN_DIR);
        create_dir_all(&dir)?;
        let target = dir.join(loader.payload_file);
        fs::copy(payload, &target).map_err(|source| SetupError::Io {
            path: target,
            source,
        })?;
        report.installed_plugin = true;
    }
    Ok(report)
}

/// Is the Zazam plugin in the game? (BepInEx may still be missing.)
pub fn plugin_installed(game: &Game, loader: &Loader) -> bool {
    game.path(PLUGIN_DIR).join(loader.payload_file).is_file()
}

/// Is the plugin in the game the same file as the built `payload`? `None`
/// when the game has no plugin or a file cannot be read.
pub fn plugin_is_current(game: &Game, loader: &Loader, payload: &Path) -> Option<bool> {
    let installed = fs::read(game.path(PLUGIN_DIR).join(loader.payload_file)).ok()?;
    let built = fs::read(payload).ok()?;
    Some(installed == built)
}

/// Puts a newer built plugin into a game that has an older one, so a new
/// Zazam works there without Set up again. A game without the plugin is
/// left alone. Fails while the game runs, as Windows keeps the file in use.
/// Returns whether the plugin was replaced.
pub fn update_plugin(game: &Game, loader: &Loader, payload: &Path) -> Result<bool> {
    if plugin_is_current(game, loader, payload) != Some(false) {
        return Ok(false);
    }
    let target = game.path(PLUGIN_DIR).join(loader.payload_file);
    fs::copy(payload, &target).map_err(|source| SetupError::Io {
        path: target,
        source,
    })?;
    Ok(true)
}

/// The built plugin for `loader`: next to the program in `exe_dir`, or in
/// the repo when the program runs from `target\release` or `target\debug`.
pub fn find_payload(loader: &Loader, exe_dir: &Path) -> Option<PathBuf> {
    let beside = exe_dir.join(loader.payload_file);
    if beside.is_file() {
        return Some(beside);
    }
    exe_dir.ancestors().find_map(|root| {
        let mut built = root.to_path_buf();
        built.extend(loader.payload_project.split('/'));
        built.extend(loader.payload_output.split('/'));
        built.push(loader.payload_file);
        built.is_file().then_some(built)
    })
}

/// What `remove` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoveReport {
    pub removed_plugin: bool,
    pub removed_bepinex: bool,
    /// BepInEx was installed by Zazam but stays, because other mods use it.
    pub kept_bepinex_for_other_mods: bool,
}

/// Takes the plugin out of the game, and BepInEx too if Zazam installed it
/// and no other mod needs it.
pub fn remove(game: &Game) -> Result<RemoveReport> {
    let plugin_dir = game.path(PLUGIN_DIR);
    let removed_plugin = plugin_dir.exists();
    if removed_plugin {
        fs::remove_dir_all(&plugin_dir).map_err(|source| SetupError::Io {
            path: plugin_dir,
            source,
        })?;
    }
    let mut report = RemoveReport {
        removed_plugin,
        removed_bepinex: false,
        kept_bepinex_for_other_mods: false,
    };
    if !game.path(MANIFEST).is_file() {
        return Ok(report);
    }
    if has_other_mods(game)? {
        report.kept_bepinex_for_other_mods = true;
        return Ok(report);
    }
    let files = read_manifest(game)?;
    for relative in &files {
        let path = game.path(relative);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(SetupError::Io { path, source }),
        }
    }
    // Folders that only held those files, like BepInEx 6's dotnet folder.
    // remove_dir only takes empty folders, so anything else in them stays.
    for relative in &files {
        let mut dir = game.path(relative);
        while dir.pop() && dir != game.dir {
            if fs::remove_dir(&dir).is_err() {
                break;
            }
        }
    }
    // What is left is what BepInEx made itself: config, cache, logs.
    let bepinex = game.path("BepInEx");
    if bepinex.exists() {
        fs::remove_dir_all(&bepinex).map_err(|source| SetupError::Io {
            path: bepinex,
            source,
        })?;
    }
    report.removed_bepinex = true;
    Ok(report)
}

/// Other plugins or patchers next to Zazam.
fn has_other_mods(game: &Game) -> Result<bool> {
    for dir in ["BepInEx/plugins", "BepInEx/patchers"] {
        let dir = game.path(dir);
        if dir.is_dir() && !read_dir(&dir)?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Downloads the pinned BepInEx release.
pub fn download_bepinex(loader: &Loader) -> Result<Vec<u8>> {
    // Windows' own TLS and certificate store, so the download also works
    // behind a company or antivirus proxy that Windows trusts.
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .build()
        .new_agent();
    let mut response = agent
        .get(loader.url)
        .call()
        .map_err(|e| SetupError::Download(e.to_string()))?;
    response
        .body_mut()
        .with_config()
        .limit(loader.max_bytes)
        .read_to_vec()
        .map_err(|e| SetupError::Download(e.to_string()))
}

fn verify(zip: &[u8], loader: &Loader) -> Result<()> {
    let hash = Sha256::digest(zip);
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    if hex == loader.sha256 {
        Ok(())
    } else {
        Err(SetupError::BadDownload)
    }
}

/// Unpacks the zip into `dir` and returns the files it wrote, relative and
/// with `/`. Never overwrites a file and never writes outside `dir`. The
/// loader is written as `proxy`.
fn extract(zip: &[u8], dir: &Path, proxy: &str) -> Result<Vec<String>> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(zip)).map_err(|e| SetupError::BadZip(e.to_string()))?;
    let mut written = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| SetupError::BadZip(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let relative = entry
            .enclosed_name()
            .and_then(|p| plain_relative(&p))
            .ok_or_else(|| SetupError::BadZip("it has an unsafe file path".into()))?;
        let relative = if relative == DOORSTOP_DLL {
            proxy.to_string()
        } else {
            relative
        };
        let mut target = dir.to_path_buf();
        target.extend(relative.split('/'));
        if target.exists() {
            // Never replace a file the game or the user already has.
            continue;
        }
        if let Some(parent) = target.parent() {
            create_dir_all(parent)?;
        }
        let mut data = Vec::new();
        entry
            .read_to_end(&mut data)
            .map_err(|e| SetupError::BadZip(e.to_string()))?;
        fs::write(&target, data).map_err(|source| SetupError::Io {
            path: target.clone(),
            source,
        })?;
        written.push(relative);
    }
    Ok(written)
}

/// `a/b/c.dll` for a path made only of normal parts.
fn plain_relative(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_string()),
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Makes sure the config says `enabled = true`. Returns whether it changed.
fn enable_doorstop(config: &Path) -> Result<bool> {
    let text = match fs::read_to_string(config) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(SetupError::Io {
                path: config.to_path_buf(),
                source,
            });
        }
    };
    let mut changed = false;
    let lines: Vec<String> = text
        .lines()
        .map(|line| {
            let mut parts = line.splitn(2, '=');
            let key = parts.next().unwrap_or("").trim();
            let value = parts.next().map(str::trim);
            if key.eq_ignore_ascii_case("enabled")
                && value.is_some_and(|v| !v.eq_ignore_ascii_case("true"))
            {
                changed = true;
                "enabled = true".to_string()
            } else {
                line.to_string()
            }
        })
        .collect();
    if changed {
        let mut out = lines.join("\r\n");
        out.push_str("\r\n");
        fs::write(config, out).map_err(|source| SetupError::Io {
            path: config.to_path_buf(),
            source,
        })?;
    }
    Ok(changed)
}

fn read_manifest(game: &Game) -> Result<Vec<String>> {
    let path = game.path(MANIFEST);
    match fs::read_to_string(&path) {
        Ok(text) => Ok(text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && plain_relative(Path::new(l)).is_some())
            .map(str::to_string)
            .collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(SetupError::Io { path, source }),
    }
}

fn write_manifest(game: &Game, files: &[String]) -> Result<()> {
    let path = game.path(MANIFEST);
    if let Some(parent) = path.parent() {
        create_dir_all(parent)?;
    }
    let mut text =
        String::from("# Files Zazam added to this game. `zazam setup --remove` deletes them.\n");
    for file in files {
        text.push_str(file);
        text.push('\n');
    }
    fs::write(&path, text).map_err(|source| SetupError::Io { path, source })
}

fn read_dir(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = fs::read_dir(dir).map_err(|source| SetupError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| SetupError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        paths.push(entry.path());
    }
    Ok(paths)
}

fn create_dir_all(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).map_err(|source| SetupError::Io {
        path: dir.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A fresh folder that looks like a Unity Mono game called Peli.
    fn mono_game(name: &str) -> Game {
        let dir = std::env::temp_dir().join(format!("zazam-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Peli_Data/Managed")).unwrap();
        fs::write(
            dir.join("Peli_Data/Managed/UnityEngine.CoreModule.dll"),
            b"x",
        )
        .unwrap();
        fs::write(dir.join("Peli.exe"), b"x").unwrap();
        Game::locate(&dir).unwrap()
    }

    fn fake_bepinex() -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in [
                ("winhttp.dll", "loader"),
                ("doorstop_config.ini", "[General]\nenabled = false\n"),
                ("BepInEx/core/BepInEx.dll", "core"),
            ] {
                zip.start_file(name, options).unwrap();
                zip.write_all(data.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        buf.into_inner()
    }

    fn payload(game: &Game) -> PathBuf {
        let path = game.dir.with_extension("payload.dll");
        fs::write(&path, b"plugin").unwrap();
        path
    }

    #[test]
    fn finds_the_exe_from_the_folder() {
        let game = mono_game("locate");
        assert_eq!(game.exe, game.dir.join("Peli.exe"));
        assert_eq!(Game::locate(&game.exe).unwrap(), game);
        assert!(matches!(
            Game::locate(&game.dir.join("Peli_Data")),
            Err(SetupError::NotAGame(_))
        ));
        fs::remove_dir_all(&game.dir).unwrap();
    }

    #[test]
    fn tells_the_runtimes_apart() {
        let game = mono_game("runtime");
        assert_eq!(game.runtime(), Runtime::Mono);
        assert_eq!(game.runtime().loader(), Some(&BEPINEX_5));
        assert_eq!(loader_for(&game).unwrap(), &BEPINEX_5);
        fs::write(game.dir.join("Peli.exe"), pe_header(0x014C)).unwrap();
        assert_eq!(loader_for(&game).unwrap(), &BEPINEX_5_X86);
        fs::write(game.dir.join("GameAssembly.dll"), pe_header(0x8664)).unwrap();
        assert_eq!(game.runtime(), Runtime::Il2Cpp);
        assert_eq!(loader_for(&game).unwrap(), &BEPINEX_6_IL2CPP);
        fs::remove_dir_all(&game.dir).unwrap();

        let other = mono_game("notunity");
        fs::remove_dir_all(other.dir.join("Peli_Data/Managed")).unwrap();
        assert_eq!(other.runtime(), Runtime::NotUnity);
        assert!(matches!(
            install(&other, |_| Ok(Vec::new()), None),
            Err(SetupError::NotUnity)
        ));
        fs::remove_dir_all(&other.dir).unwrap();
    }

    #[test]
    fn checks_the_hash() {
        assert!(matches!(
            verify(b"not bepinex", &BEPINEX_5),
            Err(SetupError::BadDownload)
        ));
    }

    #[test]
    fn installs_and_removes_everything_it_added() {
        let game = mono_game("roundtrip");
        let plugin = payload(&game);
        let zip = fake_bepinex();
        let files = extract(&zip, &game.dir, DOORSTOP_DLL).unwrap();
        assert_eq!(files.len(), 3);
        write_manifest(&game, &files).unwrap();
        assert!(enable_doorstop(&game.dir.join(DOORSTOP_CONFIG)).unwrap());
        let config = fs::read_to_string(game.dir.join(DOORSTOP_CONFIG)).unwrap();
        assert!(config.contains("enabled = true"));
        assert!(!enable_doorstop(&game.dir.join(DOORSTOP_CONFIG)).unwrap());

        // BepInEx is now there and ours, so a second run only adds the plugin.
        assert_eq!(bepinex_state(&game).unwrap(), BepInExState::Ours);
        let report = install(&game, |_| panic!("no download needed"), Some(&plugin)).unwrap();
        assert!(!report.installed_bepinex);
        assert!(report.installed_plugin);
        assert!(
            game.path("BepInEx/plugins/Zazam")
                .join(BEPINEX_5.payload_file)
                .is_file()
        );

        // A newer build replaces the plugin; the same build is left alone.
        assert_eq!(plugin_is_current(&game, &BEPINEX_5, &plugin), Some(true));
        assert!(!update_plugin(&game, &BEPINEX_5, &plugin).unwrap());
        fs::write(&plugin, b"plugin v2").unwrap();
        assert_eq!(plugin_is_current(&game, &BEPINEX_5, &plugin), Some(false));
        assert!(update_plugin(&game, &BEPINEX_5, &plugin).unwrap());
        assert_eq!(plugin_is_current(&game, &BEPINEX_5, &plugin), Some(true));

        // Files BepInEx makes itself go too.
        fs::create_dir_all(game.path("BepInEx/config")).unwrap();
        fs::write(game.path("BepInEx/LogOutput.log"), b"log").unwrap();
        let removed = remove(&game).unwrap();
        assert!(removed.removed_plugin && removed.removed_bepinex);
        assert!(!game.dir.join("winhttp.dll").exists());
        assert!(!game.dir.join(DOORSTOP_CONFIG).exists());
        assert!(!game.path("BepInEx").exists());
        assert!(game.exe.is_file(), "the game itself stays");

        fs::remove_dir_all(&game.dir).unwrap();
        fs::remove_file(plugin).unwrap();
    }

    #[test]
    fn keeps_bepinex_for_other_mods() {
        let game = mono_game("othermods");
        let files = extract(&fake_bepinex(), &game.dir, DOORSTOP_DLL).unwrap();
        write_manifest(&game, &files).unwrap();
        fs::create_dir_all(game.path("BepInEx/plugins/Zazam")).unwrap();
        fs::write(game.path("BepInEx/plugins/OtherMod.dll"), b"x").unwrap();
        let removed = remove(&game).unwrap();
        assert!(removed.removed_plugin);
        assert!(removed.kept_bepinex_for_other_mods);
        assert!(game.dir.join("winhttp.dll").is_file());
        fs::remove_dir_all(&game.dir).unwrap();
    }

    #[test]
    fn leaves_a_users_own_bepinex_alone() {
        let game = mono_game("theirs");
        fs::create_dir_all(game.path("BepInEx/core")).unwrap();
        fs::write(game.path(BEPINEX_5_DLL), b"core").unwrap();
        fs::write(game.dir.join("winhttp.dll"), b"loader").unwrap();
        assert_eq!(bepinex_state(&game).unwrap(), BepInExState::Theirs);
        let plugin = payload(&game);
        install(&game, |_| panic!("no download needed"), Some(&plugin)).unwrap();
        let removed = remove(&game).unwrap();
        assert!(removed.removed_plugin && !removed.removed_bepinex);
        assert!(game.path(BEPINEX_5_DLL).is_file());
        assert!(game.dir.join("winhttp.dll").is_file());
        fs::remove_dir_all(&game.dir).unwrap();
        fs::remove_file(plugin).unwrap();
    }

    #[test]
    fn refuses_other_loaders_and_bepinex_6() {
        let game = mono_game("foreign");
        fs::create_dir_all(game.dir.join("MelonLoader")).unwrap();
        assert!(matches!(
            bepinex_state(&game),
            Err(SetupError::ForeignLoader(_))
        ));
        fs::remove_dir_all(game.dir.join("MelonLoader")).unwrap();
        for name in PROXY_NAMES {
            fs::write(game.dir.join(name), b"x").unwrap();
        }
        assert!(matches!(
            bepinex_state(&game),
            Err(SetupError::ForeignLoader(_))
        ));
        for name in PROXY_NAMES {
            fs::remove_file(game.dir.join(name)).unwrap();
        }
        fs::create_dir_all(game.path("BepInEx/core")).unwrap();
        fs::write(game.path("BepInEx/core/BepInEx.Core.dll"), b"x").unwrap();
        assert!(matches!(bepinex_state(&game), Err(SetupError::BepInEx6)));
        fs::remove_dir_all(&game.dir).unwrap();
    }

    #[test]
    fn puts_the_loader_under_a_free_name_next_to_another_tool() {
        let game = mono_game("proxy");
        fs::write(game.dir.join("winhttp.dll"), b"another tool").unwrap();
        assert_eq!(bepinex_state(&game).unwrap(), BepInExState::Missing);
        let files = extract(&fake_bepinex(), &game.dir, "version.dll").unwrap();
        assert!(files.contains(&"version.dll".to_string()));
        assert!(!files.contains(&"winhttp.dll".to_string()));
        assert_eq!(
            fs::read(game.dir.join("winhttp.dll")).unwrap(),
            b"another tool"
        );
        assert_eq!(free_proxy_name(&game), Some("winmm.dll"));
        fs::remove_dir_all(&game.dir).unwrap();
    }

    #[test]
    fn never_overwrites_or_escapes() {
        let game = mono_game("safe");
        fs::write(game.dir.join("winhttp.dll"), b"original").unwrap();
        let files = extract(&fake_bepinex(), &game.dir, DOORSTOP_DLL).unwrap();
        assert!(!files.contains(&"winhttp.dll".to_string()));
        assert_eq!(fs::read(game.dir.join("winhttp.dll")).unwrap(), b"original");
        assert_eq!(plain_relative(Path::new("../x.dll")), None);
        assert_eq!(
            plain_relative(Path::new("BepInEx/core/a.dll")).as_deref(),
            Some("BepInEx/core/a.dll")
        );
        fs::remove_dir_all(&game.dir).unwrap();
    }

    /// Just enough of a DLL for [`is_32_bit`]: the PE offset and machine.
    fn pe_header(machine: u16) -> Vec<u8> {
        let mut dll = vec![0u8; 0x90];
        dll[..2].copy_from_slice(b"MZ");
        dll[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        dll[0x80..0x84].copy_from_slice(b"PE\0\0");
        dll[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        dll
    }

    /// A fresh folder that looks like a 64-bit Unity IL2CPP game called Peli.
    fn il2cpp_game(name: &str) -> Game {
        let dir = std::env::temp_dir().join(format!("zazam-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Peli_Data/il2cpp_data")).unwrap();
        fs::write(dir.join("Peli.exe"), b"x").unwrap();
        fs::write(dir.join("GameAssembly.dll"), pe_header(0x8664)).unwrap();
        Game::locate(&dir).unwrap()
    }

    fn fake_bepinex_6() -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in [
                ("winhttp.dll", "loader"),
                ("doorstop_config.ini", "[General]\nenabled = true\n"),
                ("dotnet/coreclr.dll", "runtime"),
                ("BepInEx/core/BepInEx.Unity.IL2CPP.dll", "core"),
            ] {
                zip.start_file(name, options).unwrap();
                zip.write_all(data.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn il2cpp_games_get_bepinex_6_and_their_own_plugin() {
        let game = il2cpp_game("il2cpp");
        let plugin = payload(&game);
        assert_eq!(bepinex_state(&game).unwrap(), BepInExState::Missing);

        // The fake zip is not the real release, so the hash check stops it.
        let mut asked = None;
        let refused = install(
            &game,
            |loader| {
                asked = Some(loader.name);
                Ok(fake_bepinex_6())
            },
            Some(&plugin),
        );
        assert!(matches!(refused, Err(SetupError::BadDownload)));
        assert_eq!(asked, Some(BEPINEX_6_IL2CPP.name));
        assert!(!game.dir.join("winhttp.dll").exists(), "nothing is written");

        let files = extract(&fake_bepinex_6(), &game.dir, DOORSTOP_DLL).unwrap();
        write_manifest(&game, &files).unwrap();
        assert_eq!(bepinex_state(&game).unwrap(), BepInExState::Ours);
        let report = install(&game, |_| panic!("no download needed"), Some(&plugin)).unwrap();
        assert_eq!(report.loader, &BEPINEX_6_IL2CPP);
        assert!(report.installed_plugin && !report.installed_bepinex);
        assert!(
            game.path(PLUGIN_DIR)
                .join("Zazam.Il2CppPayload.dll")
                .is_file()
        );

        // BepInEx 6 makes the game's classes on the first start.
        fs::create_dir_all(game.path("BepInEx/interop")).unwrap();
        fs::write(game.path("BepInEx/interop/Assembly-CSharp.dll"), b"x").unwrap();
        let removed = remove(&game).unwrap();
        assert!(removed.removed_plugin && removed.removed_bepinex);
        assert!(
            !game.dir.join("dotnet").exists(),
            "the emptied dotnet folder goes too"
        );
        assert!(!game.path("BepInEx").exists());
        assert!(
            game.dir.join("GameAssembly.dll").is_file(),
            "the game itself stays"
        );

        fs::remove_dir_all(&game.dir).unwrap();
        fs::remove_file(plugin).unwrap();
    }

    /// Writes the head of the game's `global-metadata.dat`.
    fn metadata(game: &Game, head: &[u8]) {
        let dir = game.data_dir().join("il2cpp_data").join("Metadata");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("global-metadata.dat"), head).unwrap();
    }

    fn metadata_head(version: u32) -> Vec<u8> {
        let mut head = METADATA_MAGIC.to_le_bytes().to_vec();
        head.extend_from_slice(&version.to_le_bytes());
        head.extend_from_slice(&[0; 8]);
        head
    }

    #[test]
    fn reads_the_metadata_version() {
        let game = il2cpp_game("metadata");
        assert_eq!(il2cpp_metadata_version(&game), None);
        metadata(&game, &metadata_head(31));
        assert_eq!(il2cpp_metadata_version(&game), Some(31));
        // Encrypted: no magic.
        metadata(&game, &[0x13, 0x37, 0, 0, 31, 0, 0, 0]);
        assert_eq!(il2cpp_metadata_version(&game), None);
        metadata(&game, &[0xAF, 0x1B]);
        assert_eq!(il2cpp_metadata_version(&game), None);
        fs::remove_dir_all(&game.dir).unwrap();
    }

    #[test]
    fn a_newer_unity_gets_the_bleeding_edge_bepinex() {
        let game = il2cpp_game("newunity");
        let plugin = payload(&game);
        fs::write(game.dir.join("GameAssembly.dll"), pe_header(0x8664)).unwrap();

        // Unity 2021 (29): the pre.2 release.
        metadata(&game, &metadata_head(29));
        assert_eq!(loader_for(&game).unwrap(), &BEPINEX_6_IL2CPP);
        // Unity 6 (31): the bleeding edge build, 64 or 32-bit.
        metadata(&game, &metadata_head(31));
        assert_eq!(loader_for(&game).unwrap(), &BEPINEX_6_IL2CPP_BE);
        assert_eq!(too_new(&game), None);
        let asked = install(
            &game,
            |l| {
                assert_eq!(l, &BEPINEX_6_IL2CPP_BE);
                Ok(fake_bepinex_6())
            },
            Some(&plugin),
        );
        assert!(matches!(asked, Err(SetupError::BadDownload)));
        fs::write(game.dir.join("GameAssembly.dll"), pe_header(0x014C)).unwrap();
        assert_eq!(loader_for(&game).unwrap(), &BEPINEX_6_IL2CPP_BE_X86);
        fs::write(game.dir.join("GameAssembly.dll"), pe_header(0x8664)).unwrap();

        // A format newer than any pinned build: nothing is written.
        metadata(&game, &metadata_head(35));
        let refused = install(&game, |_| panic!("no download"), Some(&plugin));
        assert!(matches!(refused, Err(SetupError::NewUnity(35))));
        assert!(!game.dir.join("winhttp.dll").exists(), "nothing is written");
        assert!(!game.path(PLUGIN_DIR).exists());

        // Set up with pre.2 (before the note existed), then the game moved
        // to Unity 6: Zazam's BepInEx is outgrown.
        let files = extract(&fake_bepinex_6(), &game.dir, DOORSTOP_DLL).unwrap();
        write_manifest(&game, &files).unwrap();
        metadata(&game, &metadata_head(29));
        assert_eq!(outgrown(&game), None);
        metadata(&game, &metadata_head(31));
        assert_eq!(outgrown(&game), Some(31));
        let stale = install(&game, |_| panic!("no download"), Some(&plugin));
        assert!(matches!(stale, Err(SetupError::OutgrownBepInEx(31))));

        // Set up with the bleeding edge build: it reads 31.
        fs::write(game.path(INSTALLED_LOADER), BEPINEX_6_IL2CPP_BE.name).unwrap();
        assert_eq!(outgrown(&game), None);
        let report = install(&game, |_| panic!("no download"), Some(&plugin)).unwrap();
        assert!(report.installed_plugin && !report.installed_bepinex);

        // The user's own BepInEx (a newer build, say): only the plugin goes in.
        fs::remove_file(game.path(INSTALLED_LOADER)).unwrap();
        fs::remove_file(game.path(MANIFEST)).unwrap();
        assert_eq!(outgrown(&game), None);
        let report = install(&game, |_| panic!("no download"), Some(&plugin)).unwrap();
        assert!(report.installed_plugin && !report.installed_bepinex);

        fs::remove_dir_all(&game.dir).unwrap();
        fs::remove_file(plugin).unwrap();
    }

    #[test]
    fn a_64_bit_il2cpp_game_is_read_from_outside() {
        let game = il2cpp_game("outside");
        fs::write(game.dir.join("GameAssembly.dll"), pe_header(0x8664)).unwrap();
        assert!(reads_from_outside(&game));
        assert_eq!(too_new(&game), None);
        metadata(&game, &metadata_head(31));
        assert_eq!(too_new(&game), None, "the bleeding edge build reads it");
        metadata(&game, &metadata_head(35));
        assert_eq!(too_new(&game), Some(35));
        fs::write(game.dir.join("GameAssembly.dll"), pe_header(0x014C)).unwrap();
        assert!(!reads_from_outside(&game), "32-bit");
        fs::remove_dir_all(&game.dir).unwrap();
        let mono = mono_game("outside-mono");
        assert!(!reads_from_outside(&mono));
        assert_eq!(too_new(&mono), None);
        fs::remove_dir_all(&mono.dir).unwrap();
    }

    #[test]
    fn picks_32_bit_loaders_and_refuses_the_wrong_bepinex() {
        let game = il2cpp_game("il2cpp32");
        fs::write(game.dir.join("GameAssembly.dll"), pe_header(0x014C)).unwrap();
        assert_eq!(loader_for(&game).unwrap(), &BEPINEX_6_IL2CPP_X86);
        fs::write(game.dir.join("GameAssembly.dll"), pe_header(0x8664)).unwrap();
        assert_eq!(loader_for(&game).unwrap(), &BEPINEX_6_IL2CPP);

        fs::create_dir_all(game.path("BepInEx/core")).unwrap();
        fs::write(game.path(BEPINEX_5_DLL), b"core").unwrap();
        assert!(matches!(
            bepinex_state(&game),
            Err(SetupError::WrongBepInEx)
        ));
        fs::remove_dir_all(game.path("BepInEx")).unwrap();

        fs::create_dir_all(game.dir.join("MelonLoader")).unwrap();
        assert!(matches!(
            bepinex_state(&game),
            Err(SetupError::ForeignLoader(_))
        ));
        fs::remove_dir_all(&game.dir).unwrap();
    }

    #[test]
    #[ignore = "downloads from GitHub and builds.bepinex.dev"]
    fn real_download_matches_the_hash() {
        for loader in [
            &BEPINEX_5,
            &BEPINEX_5_X86,
            &BEPINEX_6_IL2CPP,
            &BEPINEX_6_IL2CPP_X86,
            &BEPINEX_6_IL2CPP_BE,
            &BEPINEX_6_IL2CPP_BE_X86,
        ] {
            verify(&download_bepinex(loader).unwrap(), loader).unwrap();
        }
    }
}

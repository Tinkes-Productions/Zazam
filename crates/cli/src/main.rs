//! `zazam` prototype command line tool.
//!
//! Memory commands work straight on a process's memory, with nothing
//! installed in the game: `scan` finds a byte pattern or value, `read` and
//! `write` access one value, and `freeze` keeps a value fixed until Enter is
//! pressed. `read`, `write` and `freeze` take an address or a pointer path
//! (`game.exe+1A2B0 --offsets 10,8`). `find` starts a search for a value
//! and `next` narrows it down after the value changes in the game.
//! `signature` turns a `game.exe+offset` start into an AOB pattern
//! (`--aob`) that keeps working after game updates. `check-mod` checks a
//! mod file and shows what is in it.
//! Plugin commands talk to the Zazam plugin inside a game: `setup` installs
//! BepInEx and the plugin into a Unity game, Mono or IL2CPP (and `setup --remove`
//! takes them away), `attach` connects and remembers the game, `get` reads a
//! value by class and path, and `set` writes one (with `--freeze`, keeps it
//! written) until Enter is pressed. The plugin then puts the old value back.
//! `discover` lists values that look worth changing, found by their names,
//! and with `--draft` writes them into a mod file to check, edit and share.
//! `save` works on save files instead of a running game: `save find` lists
//! where a game keeps them, `save show` the values in one, and `save set`
//! changes them after a backup (`save restore` puts one back).
//! Every command checks the process for anti-cheat first, and `check` only
//! runs that check.

mod save;

use std::fmt;
use std::fs;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use zazam_core::Error;
use zazam_core::anticheat::{self, Blocklist};
use zazam_core::aob::{self, Pattern, ScanOptions};
use zazam_core::draft;
use zazam_core::freeze::{FreezeList, Restore};
use zazam_core::memory::{MemorySource, RegionKind};
use zazam_core::modfile::{self, ModFile, ModKind, MultiplayerMode, Tested};
use zazam_core::pointer::{Location, PointerPath, Start};
use zazam_core::process::{self, Access, Process};
use zazam_core::search::{self, Filter, SavedSearch, Search, ValueQuery};
use zazam_core::signature;
use zazam_core::unreal;
use zazam_core::value::ValueType;
use zazam_ipc::{
    Command as IpcCommand, Connection, DEFAULT_TIMEOUT, ErrorCode, IpcError, LocalCheck,
    RemoteError, ReplyBody, Scope, Target, Value,
};
use zazam_setup::{Game, SetupError};

#[derive(Parser)]
#[command(name = "zazam", version, about = "Zazam prototype command line tool")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// Finding the start of a pointer path through the code that uses it.
#[derive(Args)]
struct AobArgs {
    /// Find the start through code that uses it, like "48 8B 05 ?? ?? ?? ??". The start is then only the module name
    #[arg(long)]
    aob: Option<String>,
    /// Where the 4-byte address is in the pattern, counting bytes from 0 (default: the first ?? ?? ?? ??)
    #[arg(long, requires = "aob")]
    address_at: Option<usize>,
    /// Where the instruction ends in the pattern, if a value follows the address
    #[arg(long, requires = "aob")]
    instruction_end: Option<usize>,
}

#[derive(Subcommand)]
enum Command {
    /// Check a process for anti-cheat without connecting to it
    Check {
        /// Process name (like REPO.exe) or process ID
        process: String,
    },
    /// Search a process's memory for a byte pattern or a value
    #[command(group(ArgGroup::new("what").required(true).args(["pattern", "value"])))]
    Scan {
        /// Process name (like dummy-game.exe) or process ID
        process: String,
        /// Hex bytes with ?? for any byte, like "5A 5A ?? 4D"
        pattern: Option<String>,
        /// Search for this value instead of a pattern
        #[arg(long, allow_hyphen_values = true)]
        value: Option<String>,
        /// Value type for --value: u8, i32, i64, f32 or f64
        #[arg(long = "type", default_value = "i32")]
        ty: ValueType,
        /// Only search writable memory (game values live there)
        #[arg(long)]
        writable: bool,
        /// How many addresses to print at most
        #[arg(long, default_value_t = 50)]
        max: usize,
    },
    /// Start a new search for a value the game shows, like your HP
    #[command(group(ArgGroup::new("start").required(true).args(["value", "unknown"])))]
    Find {
        /// Process name (like dummy-game.exe) or process ID
        process: String,
        /// The value to look for
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
        /// Start without a value (for a health bar or meter) by copying the game's memory
        #[arg(long)]
        unknown: bool,
        /// Value type: u8, i32, i64, f32 or f64
        #[arg(long = "type", default_value = "i32")]
        ty: ValueType,
    },
    /// Narrow the last search down after the value changed in the game
    #[command(group(ArgGroup::new("how").required(true).args(["value", "changed", "unchanged", "increased", "decreased"])))]
    Next {
        /// Keep addresses that now hold this value
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
        /// Keep addresses whose value changed
        #[arg(long)]
        changed: bool,
        /// Keep addresses whose value stayed the same
        #[arg(long)]
        unchanged: bool,
        /// Keep addresses whose value went up
        #[arg(long)]
        increased: bool,
        /// Keep addresses whose value went down
        #[arg(long)]
        decreased: bool,
    },
    /// Make AOB patterns for the start of a pointer path, so it keeps working after game updates
    Signature {
        /// Process name (like dummy-game.exe) or process ID
        process: String,
        /// The start of the pointer path, like game.exe+1A2B0
        start: String,
        /// The rest of the pointer path, only for the example commands, like 10,8
        #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
        offsets: Vec<String>,
    },
    /// Read an Unreal Engine game's object and name tables (UE 4 and 5)
    Unreal {
        /// Process name (like FSD-Win64-Shipping.exe) or process ID
        process: String,
        /// Also list objects whose class name contains this text
        #[arg(long)]
        class: Option<String>,
        /// How many classes to show, or with --find how many values
        #[arg(long, default_value_t = 25)]
        top: usize,
        /// Show the fields of this class, and their values in its live objects
        #[arg(long)]
        fields: Option<String>,
        /// List values worth changing, like the app's Find values
        #[arg(long)]
        find: bool,
    },
    /// Read a game by its engine's class names (RE Engine, Frostbite,
    /// Godot, Creation): find values, show where one is, or write it
    Names {
        /// Process name (like re4.exe) or process ID
        process: String,
        #[arg(long, value_enum)]
        engine: NameEngine,
        /// List values worth changing, like the app's Find values
        #[arg(long)]
        find: bool,
        /// With --path: the class (or script file) that has the value
        #[arg(long)]
        class: Option<String>,
        /// With --class: the field path, like <Money>k__BackingField
        #[arg(long)]
        path: Option<String>,
        /// Write this value there (number or true/false), then read it again after a second
        #[arg(long)]
        set: Option<String>,
        /// RE Engine and Godot: list every class (script) or field whose name has one of these words, like money,ptas
        #[arg(long, value_delimiter = ',')]
        fields: Vec<String>,
        /// RE Engine, with --class: show the first live object's bytes and what this field holds
        #[arg(long)]
        inspect: Option<String>,
        /// With --find: how many to list
        #[arg(long, default_value_t = 80)]
        top: usize,
        /// With --find: only values whose class or path has this word
        #[arg(long = "match")]
        only: Option<String>,
    },
    /// Check a mod file and show what is in it
    CheckMod {
        /// The mod file, like examples/repo.json
        file: PathBuf,
    },
    /// Read a value at an address or pointer path
    Read {
        /// Process name (like dummy-game.exe) or process ID
        process: String,
        /// Hex address (like 0x1E2C054A728) or module and offset (like game.exe+1A2B0)
        location: String,
        /// Pointer offsets to follow from the module, in hex, like 10,8
        #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
        offsets: Vec<String>,
        #[command(flatten)]
        aob: AobArgs,
        /// Value type: u8, i32, i64, f32 or f64
        #[arg(long = "type", default_value = "i32")]
        ty: ValueType,
    },
    /// Install the Zazam plugin (and BepInEx if needed) into a Unity game, Mono or IL2CPP, or remove it
    Setup {
        /// The running game's process name (like REPO.exe) or ID, or the game's exe or folder
        game: String,
        /// Take the plugin out again, and BepInEx too if Zazam installed it
        #[arg(long)]
        remove: bool,
        /// The built plugin, if it is not next to zazam.exe
        #[arg(long)]
        payload: Option<PathBuf>,
    },
    /// Connect to the Zazam plugin in a running game and remember the game for get
    Attach {
        /// Process name (like REPO.exe) or process ID
        process: String,
    },
    /// List values in the attached game that look worth changing (health, money, speed...), found by their names
    Discover {
        /// Game process name or ID, instead of the one from attach
        #[arg(long)]
        process: Option<String>,
        /// Write the best ones into this mod file as cheats (added to it if it exists), to check, edit and share
        #[arg(long)]
        draft: Option<PathBuf>,
        /// With --draft: how many values to turn into cheats
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// With --draft for a new file: the game's name (default: the exe's name)
        #[arg(long)]
        game_name: Option<String>,
    },
    /// Read a value from the attached game, like PlayerHealth.health
    Get {
        #[command(flatten)]
        target: GameTargetArgs,
    },
    /// Write a value in the attached game until you press Enter, then put the old value back
    Set {
        #[command(flatten)]
        target: GameTargetArgs,
        /// The new value: true, false, a whole number or a decimal number like 2.5
        #[arg(allow_hyphen_values = true)]
        value: String,
        /// Keep writing the value every frame, so the game cannot change it
        #[arg(long)]
        freeze: bool,
        /// Stop by itself after this many seconds
        #[arg(long)]
        seconds: Option<u64>,
    },
    /// Find, show and change values in a game's save files. Backs up every save first
    Save {
        #[command(subcommand)]
        command: save::SaveCommand,
    },
    /// Write a value to an address or pointer path
    Write {
        /// Process name (like dummy-game.exe) or process ID
        process: String,
        /// Hex address (like 0x1E2C054A728) or module and offset (like game.exe+1A2B0)
        location: String,
        /// The new value
        #[arg(allow_hyphen_values = true)]
        value: String,
        /// Pointer offsets to follow from the module, in hex, like 10,8
        #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
        offsets: Vec<String>,
        #[command(flatten)]
        aob: AobArgs,
        /// Value type: u8, i32, i64, f32 or f64
        #[arg(long = "type", default_value = "i32")]
        ty: ValueType,
    },
    /// Keep a value fixed until you press Enter, then put the old value back
    Freeze {
        /// Process name (like dummy-game.exe) or process ID
        process: String,
        /// Hex address (like 0x1E2C054A728) or module and offset (like game.exe+1A2B0)
        location: String,
        /// The value to keep
        #[arg(allow_hyphen_values = true)]
        value: String,
        /// Pointer offsets to follow from the module, in hex, like 10,8
        #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
        offsets: Vec<String>,
        #[command(flatten)]
        aob: AobArgs,
        /// Value type: u8, i32, i64, f32 or f64
        #[arg(long = "type", default_value = "i32")]
        ty: ValueType,
        /// Stop by itself after this many seconds
        #[arg(long)]
        seconds: Option<u64>,
    },
}

/// Which value in the game a plugin command is about.
#[derive(Args)]
struct GameTargetArgs {
    /// Class and path, like PlayerHealth.health. With --class, only the path.
    target: String,
    /// The class, when its name has dots (like Photon.Pun.PhotonNetwork)
    #[arg(long)]
    class: Option<String>,
    /// Which objects to use
    #[arg(long, value_enum, default_value_t = ScopeArg::All)]
    scope: ScopeArg,
    /// With --scope local-player: a path that is true only on your own player, like photonView.IsMine=true (multiplayer.localCheck in a mod file)
    #[arg(long, allow_hyphen_values = true)]
    local_check: Option<String>,
    /// Game process name or ID, instead of the one from attach
    #[arg(long)]
    process: Option<String>,
}

impl GameTargetArgs {
    fn target(&self) -> Result<Target, CliError> {
        let mut target = parse_target(&self.target, self.class.as_deref(), self.scope.into())?;
        if let Some(text) = &self.local_check {
            if target.scope != Scope::LocalPlayer {
                return Err(CliError::Usage(
                    "--local-check only goes with --scope local-player.".into(),
                ));
            }
            target.local_check = Some(parse_local_check(text)?);
        }
        Ok(target)
    }

    fn pid(&self) -> Result<u32, CliError> {
        Ok(match &self.process {
            Some(query) => process::resolve(query)?.pid,
            None => attached_pid(&state_dir()?)?,
        })
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum NameEngine {
    ReEngine,
    Frostbite,
    Godot,
    Creation,
}

/// A game read by names, whatever its engine.
enum NameGame {
    Re(zazam_core::reengine::ReGame),
    Frostbite(zazam_core::frostbite::FrostbiteGame),
    Godot(zazam_core::godot::GodotGame),
    Creation(zazam_core::creation::CreationGame),
}

impl NameGame {
    fn discover(&self, p: &Process) -> zazam_core::Result<Vec<unreal::Candidate>> {
        match self {
            NameGame::Re(g) => g.discover(p),
            NameGame::Frostbite(g) => g.discover(p),
            NameGame::Godot(g) => g.discover(p),
            NameGame::Creation(g) => g.discover(p),
        }
    }
    fn places(
        &self,
        p: &Process,
        class: &str,
        path: &str,
    ) -> zazam_core::Result<Vec<unreal::Place>> {
        match self {
            NameGame::Re(g) => g.places(p, class, path),
            NameGame::Frostbite(g) => g.places(p, class, path),
            NameGame::Godot(g) => g.places(p, class, path),
            NameGame::Creation(g) => g.places(p, class, path),
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ScopeArg {
    /// A static field or property of the class
    Static,
    /// Every live instance of the class (prints the first one's value)
    All,
    /// Only the local player's instance (picked with --local-check; without it, every instance)
    LocalPlayer,
}

impl From<ScopeArg> for Scope {
    fn from(scope: ScopeArg) -> Self {
        match scope {
            ScopeArg::Static => Scope::Static,
            ScopeArg::All => Scope::All,
            ScopeArg::LocalPlayer => Scope::LocalPlayer,
        }
    }
}

/// Everything a command can fail with.
enum CliError {
    Core(Error),
    Ipc(IpcError),
    /// The plugin answered with an error.
    Remote(RemoteError),
    Setup(SetupError),
    /// A problem with the command itself.
    Usage(String),
}

impl From<SetupError> for CliError {
    fn from(e: SetupError) -> Self {
        CliError::Setup(e)
    }
}

impl From<Error> for CliError {
    fn from(e: Error) -> Self {
        CliError::Core(e)
    }
}

impl From<IpcError> for CliError {
    fn from(e: IpcError) -> Self {
        CliError::Ipc(e)
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Core(e) => write!(f, "{e}"),
            CliError::Ipc(e) => write!(f, "{e}"),
            CliError::Remote(e) => f.write_str(remote_text(e.code)),
            CliError::Setup(e) => write!(f, "{e}"),
            CliError::Usage(text) => f.write_str(text),
        }
    }
}

/// The app's own text for each error code. The plugin's message is only shown
/// below it as detail.
fn remote_text(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::ClassNotFound => "The game has no class with that name.",
        ErrorCode::MemberNotFound => "That field or property was not found.",
        ErrorCode::NoInstance => {
            "There is nothing there right now. The object may not exist yet, for example in the main menu."
        }
        ErrorCode::WrongType => "Zazam cannot use that kind of value there.",
        ErrorCode::BadRequest => "The game did not accept the request.",
        ErrorCode::Unauthorized | ErrorCode::UnsupportedProtocol => {
            "The game refused the connection."
        }
        ErrorCode::Internal | ErrorCode::Unknown => "Something went wrong inside the game.",
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("zazam: {err}");
            match &err {
                CliError::Core(core) => {
                    if let Error::AntiCheat { findings, .. } = core {
                        for finding in findings {
                            eprintln!("  - {}", finding.evidence);
                        }
                    }
                    if let Some(code) = core.windows_code() {
                        eprintln!("  (Windows error {code:#010X})");
                    }
                }
                CliError::Remote(remote) => eprintln!("  {}", remote.message),
                CliError::Ipc(IpcError::Refused { message, .. }) => eprintln!("  {message}"),
                _ => {}
            }
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<(), CliError> {
    match command {
        Command::Check { process } => {
            let info = process::resolve(&process)?;
            anticheat::check_process(info.pid, &Blocklist::builtin()?)?;
            println!(
                "No anti-cheat found in {} (process ID {}).",
                info.name, info.pid
            );
        }
        Command::Scan {
            process,
            pattern,
            value,
            ty,
            writable,
            max,
        } => {
            let pattern = match (pattern, value) {
                (Some(text), _) => Pattern::parse(&text)?,
                (None, Some(value)) => Pattern::exact(&ty.encode(&value)?)?,
                // clap requires one of the two.
                (None, None) => return Ok(()),
            };
            let target = open(&process, Access::Read)?;
            let options = ScanOptions {
                writable_only: writable,
                max_results: max,
            };
            let report = aob::scan(&target, &pattern, options)?;

            for m in &report.matches {
                let kind = match m.region.kind {
                    RegionKind::Image => "image",
                    RegionKind::Mapped => "mapped",
                    RegionKind::Private => "private",
                };
                let access = if m.region.writable { "rw" } else { "r-" };
                println!("{:#014x}  {kind:<7}  {access}", m.address);
            }
            match report.total {
                0 => println!("No matches for {pattern}."),
                1 => println!("1 match for {pattern}."),
                n if n > report.matches.len() => println!(
                    "{n} matches for {pattern}, showing the first {}.",
                    report.matches.len()
                ),
                n => println!("{n} matches for {pattern}."),
            }
            if report.unreadable_regions > 0 {
                println!(
                    "{} memory regions could not be read and were skipped.",
                    report.unreadable_regions
                );
            }
        }
        Command::Find {
            process,
            value,
            unknown: _,
            ty,
        } => {
            // Parse first, so a typo fails before the long scan.
            let query = value.map(|v| ValueQuery::parse(ty, &v)).transpose()?;
            let info = process::resolve(&process)?;
            let target = open(&info.pid.to_string(), Access::Read)?;
            let search = match query {
                Some(query) => Search::Results(search::first_scan(&target, &query)?),
                // clap requires a value or --unknown.
                None => {
                    let snapshot = search::snapshot(&target, ty)?;
                    println!(
                        "Copied {} MB of the game's memory.",
                        snapshot.bytes().div_ceil(1024 * 1024)
                    );
                    Search::Snapshot(snapshot)
                }
            };
            print_search(&search);
            SavedSearch {
                pid: info.pid,
                process_name: info.name,
                search,
            }
            .save(&search_file()?)?;
        }
        Command::Next {
            value,
            changed,
            unchanged,
            increased,
            decreased,
        } => {
            let path = search_file()?;
            let saved = SavedSearch::load(&path)?;
            let ty = saved.search.ty();
            let filter = match value {
                Some(text) => Filter::Equals(ValueQuery::parse(ty, &text)?),
                None if changed => Filter::Changed,
                None if unchanged => Filter::Unchanged,
                None if increased => Filter::Increased,
                // clap requires one of the five.
                None if decreased => Filter::Decreased,
                None => return Ok(()),
            };
            ensure_same_process(saved.pid, &saved.process_name)?;
            let target = open(&saved.pid.to_string(), Access::Read)?;
            let SavedSearch {
                pid,
                process_name,
                search,
            } = saved;
            let search = search::next_search(&target, search, &filter);
            print_search(&search);
            SavedSearch {
                pid,
                process_name,
                search,
            }
            .save(&path)?;
        }
        Command::Signature {
            process,
            start,
            offsets,
        } => {
            let Location::Pointer(PointerPath {
                start: Start::Module { module, offset },
                ..
            }) = Location::parse(&start, &[])?
            else {
                return Err(CliError::Usage(format!(
                    "Give the start as a module and offset, like game.exe+1A2B0 (got {start})."
                )));
            };
            let target = open(&process, Access::Read)?;
            let modules = process::modules(target.pid())?;
            let info = modules
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(&module))
                .ok_or(Error::ModuleNotFound {
                    name: module.clone(),
                })?;
            let found =
                signature::signatures_for(info, info.base + offset, &target, SIGNATURES_SHOWN)?;
            if found.is_empty() {
                println!(
                    "No code in {} uses {start} in the usual way, so no pattern could be made. The offset path works until the game is updated.",
                    info.name
                );
            }
            let offsets = if offsets.is_empty() {
                String::new()
            } else {
                format!(" --offsets {}", offsets.join(","))
            };
            for (i, sig) in found.iter().enumerate() {
                println!("Pattern {}: {}", i + 1, sig.pattern);
                println!(
                    "  zazam read {process} {} --aob \"{}\"{offsets}",
                    info.name, sig.pattern
                );
            }
        }
        Command::Names {
            process,
            engine,
            find,
            class,
            path,
            set,
            fields,
            top,
            only,
            inspect,
        } => {
            let access = if set.is_some() {
                Access::ReadWrite
            } else {
                Access::Read
            };
            let target = open_64_bit(&process, access)?;
            let modules = process::modules(target.pid())?;
            let exe = modules.first().ok_or(Error::ModuleNotFound {
                name: process.clone(),
            })?;
            let started = std::time::Instant::now();
            let game = match engine {
                NameEngine::ReEngine => {
                    let g = zazam_core::reengine::ReGame::locate(&target)?;
                    println!(
                        "TDB version {} read with the {} layout",
                        g.version, g.variant.version
                    );
                    NameGame::Re(g)
                }
                NameEngine::Frostbite => {
                    NameGame::Frostbite(zazam_core::frostbite::FrostbiteGame::locate(&target, exe)?)
                }
                NameEngine::Godot => {
                    NameGame::Godot(zazam_core::godot::GodotGame::locate(&target, exe)?)
                }
                NameEngine::Creation => {
                    NameGame::Creation(zazam_core::creation::CreationGame::locate(&target, exe)?)
                }
            };
            println!("Connected in {:.1} s", started.elapsed().as_secs_f32());
            for word in &fields {
                let lines = match &game {
                    NameGame::Re(g) => g.fields_matching(word),
                    NameGame::Godot(g) => g.fields_matching(&target, word)?,
                    _ => {
                        return Err(CliError::Usage(
                            "--fields works with --engine re-engine or godot.".into(),
                        ));
                    }
                };
                println!("{} fields for \"{word}\":", lines.len());
                for line in lines.iter().take(3000) {
                    println!("  {line}");
                }
            }
            if let (Some(field), Some(class)) = (&inspect, &class) {
                let NameGame::Re(g) = &game else {
                    return Err(CliError::Usage(
                        "--inspect works with --engine re-engine.".into(),
                    ));
                };
                let field = (!field.is_empty() && field != "-").then_some(field.as_str());
                for line in g.inspect(&target, class, field)? {
                    println!("{line}");
                }
            }
            if find {
                let started = std::time::Instant::now();
                let found = game.discover(&target)?;
                println!(
                    "Found {} values in {:.1} s:",
                    found.len(),
                    started.elapsed().as_secs_f32()
                );
                let only = only.as_deref().map(str::to_lowercase);
                let shown = found.iter().filter(|c| {
                    only.as_ref().is_none_or(|w| {
                        c.class.to_lowercase().contains(w) || c.path.to_lowercase().contains(w)
                    })
                });
                for c in shown.take(top) {
                    println!(
                        "  {:>3}  {:<14} {} . {}  {:?}  ({} objects)",
                        c.score, c.kind, c.class, c.path, c.value, c.count
                    );
                }
            }
            if let (Some(class), Some(path)) = (class, path) {
                let started = std::time::Instant::now();
                let places = game.places(&target, &class, &path)?;
                println!(
                    "{} places in {:.1} s:",
                    places.len(),
                    started.elapsed().as_secs_f32()
                );
                for place in &places {
                    println!(
                        "  object {:#x}  value at {:#x}  {:?}  = {:?}",
                        place.object,
                        place.address,
                        place.kind,
                        unreal::read_value(&target, place).ok()
                    );
                }
                if let Some(text) = set {
                    let value = match text.as_str() {
                        "true" => modfile::ModValue::Bool(true),
                        "false" => modfile::ModValue::Bool(false),
                        t => match t.parse::<i64>() {
                            Ok(i) => modfile::ModValue::Int(i),
                            Err(_) => modfile::ModValue::Float(t.parse::<f64>().map_err(|_| {
                                CliError::Usage(format!("{t} is not a number or true/false."))
                            })?),
                        },
                    };
                    for place in &places {
                        let current = target
                            .read_bytes(place.address, 1)?
                            .first()
                            .copied()
                            .unwrap_or(0);
                        target.write_bytes(
                            place.address,
                            &unreal::encode(place.kind, value, current),
                        )?;
                    }
                    println!(
                        "Wrote {text}. Right after: {:?}",
                        places
                            .iter()
                            .map(|p| unreal::read_value(&target, p).ok())
                            .collect::<Vec<_>>()
                    );
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    println!(
                        "A second later: {:?}",
                        places
                            .iter()
                            .map(|p| unreal::read_value(&target, p).ok())
                            .collect::<Vec<_>>()
                    );
                }
            }
        }
        Command::Unreal {
            process,
            class,
            top,
            fields,
            find,
        } => {
            let target = open_64_bit(&process, Access::Read)?;
            let modules = process::modules(target.pid())?;
            let exe = modules.first().ok_or(Error::ModuleNotFound {
                name: process.clone(),
            })?;
            let started = std::time::Instant::now();
            let tables = unreal::locate(&target, exe)?;
            // Old engines keep the name table on the heap, not in the exe.
            let place = |address: usize| match address.checked_sub(exe.base) {
                Some(offset) if offset < exe.size => format!("{}+{offset:X}", exe.name),
                _ => format!("{address:X} (outside the exe)"),
            };
            println!("Name table: {}", place(tables.names.address()));
            println!("Object table: {}", place(tables.objects.address()));
            println!(
                "{} objects, found in {:.1} s",
                tables.object_count(&target)?,
                started.elapsed().as_secs_f32()
            );
            println!();
            let started = std::time::Instant::now();
            let mut snapshot = tables.snapshot(&target)?;
            println!(
                "Read every object in {:.1} s",
                started.elapsed().as_secs_f32()
            );
            if find {
                let started = std::time::Instant::now();
                let found = tables.discover(&target, &mut snapshot);
                println!();
                println!(
                    "Values worth changing ({} found in {:.1} s):",
                    found.len(),
                    started.elapsed().as_secs_f32()
                );
                for c in found.iter().take(top) {
                    let label = c
                        .label
                        .as_deref()
                        .map(|l| format!("  \"{l}\""))
                        .unwrap_or_default();
                    println!(
                        "  {:>3}  {:<10} {}.{}{label}  {:?}  ({} objects)",
                        c.score, c.kind, c.class, c.path, c.value, c.count
                    );
                }
            }
            if top > 0 && !find {
                println!();
                println!("Classes with the most objects:");
                for (name, count) in snapshot.class_counts(&target).iter().take(top) {
                    println!("  {count:>7}  {name}");
                }
            }
            if let Some(text) = class {
                let text = text.to_lowercase();
                println!();
                println!("Objects whose class name contains \"{text}\":");
                let mut shown = 0;
                for header in snapshot.objects.clone() {
                    let class_name = snapshot.name(&target, header.class);
                    if !class_name.to_lowercase().contains(&text) {
                        continue;
                    }
                    let name = snapshot.full_name(&target, header.address);
                    println!("  {:#x}  {class_name}  {name}", header.address);
                    shown += 1;
                    if shown == 50 {
                        println!("  (only the first 50 are shown)");
                        break;
                    }
                }
            }
            if let Some(name) = fields {
                println!();
                let class = snapshot
                    .find_class(&target, &name)
                    .ok_or_else(|| CliError::Usage(format!("No class called {name} was found.")))?;
                let list = tables.fields(&target, class)?;
                let live = snapshot.instances_of(&target, class);
                println!("{name}: {} fields, {} live objects", list.len(), live.len());
                if let Some(&first) = live.first() {
                    println!("Values from {}", snapshot.full_name(&target, first));
                }
                for field in &list {
                    let value = live.first().and_then(|&o| {
                        unreal_value(&target, o + field.offset, &field.kind, field.size)
                    });
                    println!(
                        "  +{:<5X} {:<22} {:<34} {}{}",
                        field.offset,
                        field.kind,
                        field.name,
                        value.unwrap_or_default(),
                        if field.owner == name {
                            String::new()
                        } else {
                            format!("  ({})", field.owner)
                        }
                    );
                    if let Some(&first) = live.first() {
                        show_inside(&target, &tables, field, first + field.offset, 1);
                    }
                }
            }
        }
        Command::CheckMod { file } => {
            let mods = modfile::load(&file)?;
            print_mod_file(&mods);
        }
        Command::Read {
            process,
            location,
            offsets,
            aob,
            ty,
        } => {
            let location = parse_location(&location, &offsets, &aob)?;
            let target = open(&process, Access::Read)?;
            let address = resolve(&target, &location)?;
            let bytes = target.read_bytes(address, ty.size())?;
            // read_bytes returns exactly ty.size() bytes, so decode cannot fail.
            if let Some(text) = ty.decode(&bytes) {
                println!("{text}");
            }
        }
        Command::Setup {
            game,
            remove,
            payload,
        } => setup(&game, remove, payload)?,
        Command::Save { command } => save::run(command).map_err(CliError::Usage)?,
        Command::Attach { process } => {
            let info = process::resolve(&process)?;
            let (connection, status) = attach(info.pid)?;
            connection.close();
            save_attached(&state_dir()?, info.pid, &info.name)?;
            println!(
                "Connected to {} (process ID {}). Zazam plugin {}, Unity {}.",
                info.name, info.pid, status.payload_version, status.unity_version
            );
        }
        Command::Discover {
            process,
            draft,
            top,
            game_name,
        } => discover(process.as_deref(), draft.as_deref(), top, game_name)?,
        Command::Get { target: args } => {
            let target = args.target()?;
            let (mut connection, _) = attach(args.pid()?)?;
            let reply = connection.request(IpcCommand::Get { target })?;
            connection.close();
            match reply.into_result() {
                Ok(ReplyBody::Value { value, count }) => {
                    let text = value_text(&value);
                    if count > 1 {
                        println!("{text} (first of {count} instances)");
                    } else {
                        println!("{text}");
                    }
                }
                Ok(_) => {
                    return Err(CliError::Ipc(IpcError::Invalid {
                        reason: "The reply had no value.".into(),
                    }));
                }
                Err(remote) => return Err(CliError::Remote(remote)),
            }
        }
        Command::Set {
            target: args,
            value,
            freeze,
            seconds,
        } => {
            let target = args.target()?;
            let value = parse_value(&value)?;
            let (connection, _) = attach(args.pid()?)?;
            hold_in_game(connection, target, value, freeze, seconds)?;
        }
        Command::Write {
            process,
            location,
            value,
            offsets,
            aob,
            ty,
        } => {
            let location = parse_location(&location, &offsets, &aob)?;
            let bytes = ty.encode(&value)?;
            let target = open(&process, Access::ReadWrite)?;
            let address = resolve(&target, &location)?;
            target.write_bytes(address, &bytes)?;
            println!("Wrote {} ({ty}) to {address:#x}.", value.trim());
        }
        Command::Freeze {
            process,
            location,
            value,
            offsets,
            aob,
            ty,
            seconds,
        } => {
            let location = parse_location(&location, &offsets, &aob)?;
            let bytes = ty.encode(&value)?;
            let target = open(&process, Access::ReadWrite)?;
            freeze(&target, location, bytes, value.trim(), seconds)?;
        }
    }
    Ok(())
}

/// Finds the process by name or ID, refuses it if it has anti-cheat, and opens it.
fn open(query: &str, access: Access) -> zazam_core::Result<Process> {
    let info = process::resolve(query)?;
    anticheat::check_process(info.pid, &Blocklist::builtin()?)?;
    Process::open(info.pid, access)
}

/// Like [`open`], for the engine readers, which know 64-bit games only.
fn open_64_bit(query: &str, access: Access) -> zazam_core::Result<Process> {
    let target = open(query, access)?;
    if target.is_32_bit() {
        return Err(Error::Unsupported32Bit { pid: target.pid() });
    }
    Ok(target)
}

/// Checks the game for anti-cheat, then connects to the plugin in it.
fn attach(pid: u32) -> Result<(Connection, zazam_ipc::Status), CliError> {
    anticheat::check_process(pid, &Blocklist::builtin()?)?;
    Ok(Connection::attach(pid, DEFAULT_TIMEOUT)?)
}

/// How long `discover` may take: the plugin looks through every class of the game.
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(30);

/// `zazam discover`: asks the plugin for likely values and prints them, or
/// writes them into a mod file.
fn discover(
    process_query: Option<&str>,
    draft_path: Option<&Path>,
    top: usize,
    game_name: Option<String>,
) -> Result<(), CliError> {
    let pid = match process_query {
        Some(query) => process::resolve(query)?.pid,
        None => attached_pid(&state_dir()?)?,
    };
    let (mut connection, _) = attach(pid)?;
    connection.set_timeout(DISCOVER_TIMEOUT);
    let reply = connection.request(IpcCommand::Discover)?;
    connection.close();
    let found = match reply.into_result() {
        Ok(ReplyBody::Found(found)) => found,
        Ok(_) => {
            return Err(CliError::Ipc(IpcError::Invalid {
                reason: "The reply had no list of values.".into(),
            }));
        }
        Err(remote) if remote.code == ErrorCode::BadRequest => {
            return Err(CliError::Usage(
                "The Zazam plugin in this game is too old to find values. Run zazam setup again and restart the game.".into(),
            ));
        }
        Err(remote) => return Err(CliError::Remote(remote)),
    };
    if found.is_empty() {
        println!(
            "No likely values found. Load into the game itself (not the main menu) and try again."
        );
        return Ok(());
    }
    println!("{:<6} {:<10} {:<12} TARGET", "SCORE", "KIND", "VALUE");
    for f in &found {
        let value = f
            .value
            .as_ref()
            .map(value_text)
            .unwrap_or_else(|| "?".into());
        let scope = if f.scope == Scope::Static {
            " (static)"
        } else {
            ""
        };
        let max = if f.max { " (limit)" } else { "" };
        println!(
            "{:<6} {:<10} {:<12} {}.{}{scope}{max}",
            f.score, f.kind, value, f.class, f.path
        );
    }

    let Some(path) = draft_path else {
        println!();
        println!(
            "Add --draft <file.json> to turn the best of these into a mod file you can edit and share."
        );
        return Ok(());
    };
    let suggestions: Vec<draft::Suggestion> = found
        .iter()
        .filter(|f| !f.max)
        .take(top)
        .map(suggestion)
        .collect();
    let text = if path.exists() {
        fs::read_to_string(path)
            .map_err(|e| CliError::Usage(format!("Could not read {}: {e}", path.display())))?
    } else {
        let exe = process::modules(pid)?
            .into_iter()
            .next()
            .map(|m| m.path)
            .ok_or_else(|| CliError::Usage("Could not find the game's exe.".into()))?;
        let engine = match Game::locate(&exe).map(|g| g.runtime()) {
            Ok(zazam_setup::Runtime::Il2Cpp) => modfile::Engine::UnityIl2Cpp,
            _ => modfile::Engine::UnityMono,
        };
        let exe_name = exe
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = game_name.unwrap_or_else(|| exe_name.trim_end_matches(".exe").to_string());
        let game = draft::DraftGame {
            name,
            exe: exe_name,
            engine,
            steam_app_id: None,
        };
        draft::to_text(&draft::new_file(&game, vec![]))
    };
    let text = draft::add_to_file(&text, &suggestions)?;
    fs::write(path, text)
        .map_err(|e| CliError::Usage(format!("Could not write {}: {e}", path.display())))?;
    println!();
    println!(
        "Wrote {} cheats to {}. Open it to check the names and values, then add it in the Zazam app or share it.",
        suggestions.len(),
        path.display()
    );
    Ok(())
}

/// A found value as the draft wants it.
fn suggestion(f: &zazam_ipc::Found) -> draft::Suggestion {
    draft::Suggestion {
        class: f.class.clone(),
        path: f.path.clone(),
        scope: match f.scope {
            Scope::Static => modfile::Scope::Static,
            Scope::All => modfile::Scope::All,
            Scope::LocalPlayer => modfile::Scope::LocalPlayer,
        },
        kind: f.kind.clone(),
        value_type: match f.value_type {
            zazam_ipc::FoundType::Bool => modfile::ModValueType::Bool,
            zazam_ipc::FoundType::Int => modfile::ModValueType::Int,
            zazam_ipc::FoundType::Float => modfile::ModValueType::Float,
        },
        value: f.value.map(|v| match v {
            Value::Bool(b) => modfile::ModValue::Bool(b),
            Value::Int(i) => modfile::ModValue::Int(i),
            Value::Float(x) => modfile::ModValue::Float(x),
        }),
        max: f.max,
        label: f.label.clone(),
    }
}

/// `zazam setup`: finds the game, then installs or removes the plugin.
fn setup(query: &str, remove: bool, payload: Option<PathBuf>) -> Result<(), CliError> {
    let as_path = Path::new(query);
    let (game, running) = if as_path.exists() {
        (Game::locate(as_path)?, false)
    } else {
        let info = process::resolve(query)?;
        if !remove {
            // Setting up a game with anti-cheat would only lead to a ban later.
            anticheat::check_process(info.pid, &Blocklist::builtin()?)?;
        }
        let exe = process::modules(info.pid)?
            .into_iter()
            .next()
            .map(|m| m.path)
            .ok_or_else(|| CliError::Usage(format!("Could not find where {} is.", info.name)))?;
        (Game::locate(&exe)?, true)
    };
    let name = game
        .exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    if remove {
        let report = zazam_setup::remove(&game)?;
        if !report.removed_plugin && !report.removed_bepinex {
            println!("Zazam is not installed in {name}. Nothing to remove.");
            return Ok(());
        }
        println!("Removed the Zazam plugin from {name}.");
        if report.removed_bepinex {
            println!("Removed BepInEx too, because Zazam had installed it.");
        } else if report.kept_bepinex_for_other_mods {
            println!("BepInEx stays, because other mods in the game use it.");
        }
        if running {
            println!("Restart the game to finish.");
        }
        return Ok(());
    }

    let loader = zazam_setup::loader_for(&game)?;
    let payload = match payload {
        Some(path) if path.is_file() => Some(path),
        Some(path) => {
            return Err(CliError::Usage(format!(
                "The plugin {} was not found.",
                path.display()
            )));
        }
        None => find_payload(loader),
    };
    let report = zazam_setup::install(&game, zazam_setup::download_bepinex, payload.as_deref())?;
    let il2cpp = loader.is_il2cpp();
    if report.installed_bepinex {
        println!("Installed {} into {}.", loader.name, game.dir.display());
    }
    if report.enabled_doorstop {
        println!("Switched BepInEx on in doorstop_config.ini (it was off).");
    }
    if report.installed_plugin {
        println!("Installed the Zazam plugin into {name}.");
        if running {
            println!("Restart the game once. After that, zazam attach {name} works every time.");
        } else {
            println!("Start the game and run zazam attach {name}.");
        }
        if il2cpp && report.installed_bepinex {
            println!(
                "The first start takes longer, a minute or more: BepInEx reads the game's classes once and needs the internet for it. Later starts are quick."
            );
        }
    } else {
        println!(
            "The Zazam plugin is not built yet, so only BepInEx was set up. Build it and run zazam setup again:"
        );
        println!(
            "  dotnet build {} -c Release",
            loader.payload_project.replace('/', "\\")
        );
    }
    Ok(())
}

/// The built plugin for the game's runtime: next to zazam.exe, or in the
/// repo when zazam runs from `target\release` or `target\debug`.
fn find_payload(loader: &zazam_setup::Loader) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    zazam_setup::find_payload(loader, exe.parent()?)
}

/// `PlayerHealth.health` splits at the first dot. With `--class`, the whole
/// text is the path.
fn parse_target(text: &str, class: Option<&str>, scope: Scope) -> Result<Target, CliError> {
    let (class, path) = match class {
        Some(class) => (class, text),
        None => text.split_once('.').ok_or_else(|| {
            CliError::Usage(format!(
                "Write the target as Class.path, like PlayerHealth.health (got \"{text}\")."
            ))
        })?,
    };
    if class.is_empty() || path.is_empty() {
        return Err(CliError::Usage(
            "Both the class and the path are needed, like PlayerHealth.health.".into(),
        ));
    }
    Ok(Target::new(class, path, scope))
}

/// `true`, `false`, a whole number, or a number with a point or exponent.
fn parse_value(text: &str) -> Result<Value, CliError> {
    let text = text.trim();
    match text {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        _ => {}
    }
    if let Ok(i) = text.parse::<i64>() {
        return Ok(Value::Int(i));
    }
    match text.parse::<f64>() {
        Ok(f) if f.is_finite() && text.contains(['.', 'e', 'E']) => Ok(Value::Float(f)),
        _ => Err(CliError::Usage(format!(
            "\"{text}\" is not a value. Use true, false, a whole number or a decimal number like 2.5."
        ))),
    }
}

/// `photonView.IsMine=true`: the path and the value it has on your own player.
fn parse_local_check(text: &str) -> Result<LocalCheck, CliError> {
    let (path, equals) = text.rsplit_once('=').ok_or_else(|| {
        CliError::Usage(format!(
            "Write the local player check as path=value, like photonView.IsMine=true (got \"{text}\")."
        ))
    })?;
    if path.trim().is_empty() {
        return Err(CliError::Usage(
            "The local player check needs a path before the =.".into(),
        ));
    }
    Ok(LocalCheck {
        path: path.trim().to_string(),
        equals: parse_value(equals)?,
    })
}

fn value_text(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        // Debug keeps the decimal point (100.0), so floats stay recognisable.
        Value::Float(f) => format!("{f:?}"),
    }
}

/// `%LOCALAPPDATA%\Zazam`, where the CLI remembers the attached game.
fn state_dir() -> Result<PathBuf, CliError> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or(IpcError::NoLocalAppData)?;
    Ok(PathBuf::from(base).join("Zazam"))
}

const ATTACHED_FILE: &str = "cli-attached.txt";

fn save_attached(dir: &Path, pid: u32, name: &str) -> Result<(), CliError> {
    fs::create_dir_all(dir)
        .and_then(|()| fs::write(dir.join(ATTACHED_FILE), format!("{pid}\n{name}\n")))
        .map_err(|_| CliError::Usage("Zazam could not remember the attached game.".into()))
}

/// The game from the last `attach`, if it is still the same process.
fn attached_pid(dir: &Path) -> Result<u32, CliError> {
    let not_attached =
        || CliError::Usage("No game is attached. Run zazam attach REPO.exe first.".into());
    let text = fs::read_to_string(dir.join(ATTACHED_FILE)).map_err(|_| not_attached())?;
    let mut lines = text.lines();
    let pid: u32 = lines
        .next()
        .and_then(|l| l.trim().parse().ok())
        .ok_or_else(not_attached)?;
    let name = lines.next().unwrap_or("").trim().to_string();
    if is_same_process(pid, &name) {
        Ok(pid)
    } else {
        Err(CliError::Usage(format!(
            "{name} (process ID {pid}) is no longer running. Start the game and run zazam attach again."
        )))
    }
}

/// A process ID can be reused by another program, so the name must match too.
fn is_same_process(pid: u32, name: &str) -> bool {
    matches!(process::resolve(&pid.to_string()), Ok(info) if info.name.eq_ignore_ascii_case(name))
}

fn ensure_same_process(pid: u32, name: &str) -> Result<(), CliError> {
    if is_same_process(pid, name) {
        Ok(())
    } else {
        Err(CliError::Usage(format!(
            "The search was made in {name} (process ID {pid}), which is no longer running. Addresses change when a game restarts, so start a new search with zazam find."
        )))
    }
}

/// `%LOCALAPPDATA%\Zazam\search.bin`, the search `next` continues.
fn search_file() -> Result<PathBuf, CliError> {
    Ok(state_dir()?.join("search.bin"))
}

/// At most this many addresses are listed. Past that, only the count helps.
const LIST_LIMIT: usize = 20;

fn print_search(search: &Search) {
    let results = match search {
        Search::Results(results) => results,
        Search::Snapshot(snapshot) => {
            println!(
                "{} addresses left. Change the value in the game, then run zazam next with --changed, --unchanged, --increased or --decreased.",
                snapshot.candidates()
            );
            return;
        }
    };
    let ty = results.ty();
    if results.truncated() {
        println!(
            "Found more than {} addresses and kept only those. A less common value gives a cleaner start.",
            search::MAX_RESULTS
        );
    }
    if results.len() <= LIST_LIMIT {
        for (address, value) in results.iter() {
            let text = ty.decode(value).unwrap_or_default();
            println!("{address:#014x}  {text}");
        }
    }
    match results.len() {
        0 if matches!(ty, ValueType::F32 | ValueType::F64) => {
            println!("Nothing matched. Start over with zazam find, or try --type i32.")
        }
        0 => println!(
            "Nothing matched. If the game shows decimals or a bar instead of a number, try --type f32. Otherwise start over with zazam find."
        ),
        1 => println!("Found it. Use the address with zazam read, write or freeze."),
        n => println!("{n} addresses left. Change the value in the game, then run zazam next."),
    }
    if results.unreadable() > 0 {
        println!(
            "{} memory regions could not be read and were skipped.",
            results.unreadable()
        );
    }
}

/// What a checked mod file holds, and whether the running game's version
/// was tested.
fn print_mod_file(mods: &ModFile) {
    let game = &mods.game;
    println!("The mod file is valid.");
    println!("{} ({}), mods by {}", game.name, game.exe, mods.author);
    let multiplayer = match &mods.multiplayer {
        Some(mp) if mp.has_multiplayer => match mp.mode {
            MultiplayerMode::SingleplayerOnly => "Mods work in single player only.",
            MultiplayerMode::HostOnly => "Mods work in single player and when you host.",
            MultiplayerMode::Coop => "Mods work in single player and in co-op.",
        },
        _ => "The game has no multiplayer.",
    };
    println!("{multiplayer}");
    println!();
    for m in &mods.mods {
        let hotkey = m.hotkey().map(|h| h.to_string()).unwrap_or_default();
        let kind = match m.kind {
            ModKind::Set => "set",
            ModKind::Freeze => "freeze",
            ModKind::Add => "add",
            ModKind::Multiply => "multiply",
            ModKind::Toggle => "toggle",
            ModKind::Slider => "slider",
            ModKind::Gain => "gain",
        };
        let range = match (m.min, m.max) {
            (Some(min), Some(max)) => format!(" ({min} to {max})"),
            _ => String::new(),
        };
        println!("  {hotkey:<14} {kind:<9} {}{range}", m.name);
    }
    println!();
    println!("{}", version_text(mods));
}

/// Whether the running game is a tested version, in words.
fn version_text(mods: &ModFile) -> String {
    let Ok(info) = process::resolve(&mods.game.exe) else {
        return format!(
            "{} is not running, so its version was not checked.",
            mods.game.exe
        );
    };
    let Some(app_id) = mods.game.steam_app_id else {
        return "The file has no Steam app ID, so the game's version cannot be checked.".into();
    };
    let build = process::modules(info.pid)
        .ok()
        .and_then(|list| list.into_iter().next())
        .and_then(|exe| zazam_core::steam::build_id(&exe.path, app_id));
    match mods.tested(build.as_deref()) {
        Tested::Yes => "The running game is a version these mods were tested with.".into(),
        Tested::No { build } => format!(
            "The running game is Steam build {build}, which these mods were not tested with. They may still work."
        ),
        Tested::Unknown => {
            "The game's Steam version could not be read, so it is not known whether the mods were tested with it.".into()
        }
    }
}

/// How many patterns `signature` shows.
const SIGNATURES_SHOWN: usize = 3;

/// The location from the command line: an address, `module+offset`, or with
/// `--aob` a module whose code is searched.
fn parse_location(start: &str, offsets: &[String], aob: &AobArgs) -> zazam_core::Result<Location> {
    match &aob.aob {
        Some(pattern) => {
            Location::parse_aob(start, pattern, aob.address_at, aob.instruction_end, offsets)
        }
        None => Location::parse(start, offsets),
    }
}

/// Where `location` points right now. Only pointer paths need the module list.
fn resolve(target: &Process, location: &Location) -> zazam_core::Result<usize> {
    let modules = match location {
        Location::Address(_) => Vec::new(),
        Location::Pointer(_) => process::modules(target.pid())?,
    };
    location.resolve(&modules, target)
}

/// How often a frozen value is written. Fast enough that the game rarely
/// shows a changed value, slow enough to cost next to no CPU.
const FREEZE_INTERVAL: Duration = Duration::from_millis(50);
/// How often the game is checked for having closed, and the module list
/// refreshed (a DLL may load late).
const FREEZE_CHECK: Duration = Duration::from_secs(1);

/// Keeps `bytes` at `location` until Enter, the time limit or the game closes,
/// then puts the old value back.
fn freeze(
    target: &Process,
    location: Location,
    bytes: Vec<u8>,
    value: &str,
    seconds: Option<u64>,
) -> Result<(), CliError> {
    let pid = target.pid();
    let mut modules = process::modules(pid)?;
    let shown = location.to_string();
    let mut list = FreezeList::new();
    list.freeze("cli", location, bytes, &modules, target)?;
    println!("Keeping {shown} at {value}. Press Enter to stop.");

    // Enter arrives on its own thread so the write loop never waits for it.
    // A closed stdin (no terminal) sends nothing, and only the other stops apply.
    let (enter_tx, enter) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        if matches!(std::io::stdin().lock().read_line(&mut line), Ok(n) if n > 0) {
            let _ = enter_tx.send(());
        }
    });

    let deadline = seconds.map(|s| Instant::now() + Duration::from_secs(s));
    let mut last_check = Instant::now();
    let mut last_problem: Option<String> = None;
    loop {
        if enter.try_recv().is_ok() || deadline.is_some_and(|d| Instant::now() >= d) {
            break;
        }
        if last_check.elapsed() >= FREEZE_CHECK {
            last_check = Instant::now();
            if process::resolve(&pid.to_string()).is_err() {
                println!("The game has closed, so nothing needs to be put back.");
                return Ok(());
            }
            if let Ok(fresh) = process::modules(pid) {
                modules = fresh;
            }
        }

        // Say once when writing starts failing and once when it works again,
        // instead of twenty times a second.
        let problem = list
            .tick(&modules, target)
            .into_iter()
            .next()
            .map(|p| p.error.to_string());
        if problem != last_problem {
            match &problem {
                Some(text) => println!("Paused: {text}"),
                None => println!("Keeping {shown} at {value} again."),
            }
            last_problem = problem;
        }
        thread::sleep(FREEZE_INTERVAL);
    }

    match list.unfreeze("cli", &modules, target)? {
        Some(Restore::Restored) => println!("Stopped and put the old value back."),
        Some(Restore::Left) => println!("Stopped. The value stays as the game has it."),
        Some(Restore::Moved) => println!(
            "Stopped. The value has moved since it was frozen (the game made a new object), so the old value was not put back."
        ),
        Some(Restore::Unreachable) | None => println!(
            "Stopped. The value cannot be reached right now, so the old value was not put back."
        ),
    }
    Ok(())
}

/// Asks the plugin to write `value` once, or with `freeze` every frame, and
/// waits for Enter, the time limit or the game closing. Closing the
/// connection makes the plugin put the old value back.
fn hold_in_game(
    mut connection: Connection,
    target: Target,
    value: Value,
    freeze: bool,
    seconds: Option<u64>,
) -> Result<(), CliError> {
    let shown = format!("{}.{}", target.class, target.path);
    let text = value_text(&value);
    let command = if freeze {
        IpcCommand::Freeze {
            target: target.clone(),
            value,
            keep_each: false,
            refill_below: None,
        }
    } else {
        IpcCommand::Set {
            target: target.clone(),
            value,
        }
    };
    let count = match connection.request(command)?.into_result() {
        Ok(ReplyBody::Written { count }) => count,
        Ok(_) => {
            return Err(CliError::Ipc(IpcError::Invalid {
                reason: "The reply did not say how many values were written.".into(),
            }));
        }
        Err(remote) => {
            connection.close();
            return Err(CliError::Remote(remote));
        }
    };
    let instances = if count > 1 {
        format!(" in {count} instances")
    } else {
        String::new()
    };
    if freeze {
        println!("Keeping {shown} at {text}{instances}. Press Enter to stop.");
    } else {
        println!("Set {shown} to {text}{instances}. Press Enter to put the old value back.");
    }

    let (enter_tx, enter) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        if matches!(std::io::stdin().lock().read_line(&mut line), Ok(n) if n > 0) {
            let _ = enter_tx.send(());
        }
    });
    let deadline = seconds.map(|s| Instant::now() + Duration::from_secs(s));
    let mut last_check = Instant::now();
    loop {
        if enter.try_recv().is_ok() || deadline.is_some_and(|d| Instant::now() >= d) {
            break;
        }
        // A status request now and then notices a closed game or a lost plugin.
        if last_check.elapsed() >= FREEZE_CHECK {
            last_check = Instant::now();
            if connection.request(IpcCommand::Status).is_err() {
                println!(
                    "The game has closed or the plugin stopped, so nothing needs to be put back."
                );
                return Ok(());
            }
        }
        thread::sleep(FREEZE_INTERVAL);
    }

    if freeze {
        // Unfreeze first, so a failure to put the value back is reported.
        if let Err(remote) = connection
            .request(IpcCommand::Unfreeze { target })?
            .into_result()
        {
            connection.close();
            return Err(CliError::Remote(remote));
        }
    }
    connection.close();
    println!("Stopped and put the old value back.");
    Ok(())
}

/// A number or bool field read from a live Unreal object, for `zazam unreal`.
/// Shows what is inside a struct or map field, `depth` levels in.
fn show_inside(
    memory: &impl MemorySource,
    tables: &unreal::Tables,
    field: &unreal::Field,
    addr: usize,
    depth: usize,
) {
    let pad = "  ".repeat(depth + 1);
    match field.kind.as_str() {
        "StructProperty" if depth < 3 => {
            let Ok(inner) = tables
                .struct_of(memory, field)
                .and_then(|s| tables.own_fields(memory, s))
            else {
                return;
            };
            for f in &inner {
                let value = unreal_value(memory, addr + f.offset, &f.kind, f.size);
                println!(
                    "{pad}.{:<5X} {:<22} {} {}",
                    f.offset,
                    f.kind,
                    f.name,
                    value.unwrap_or_default()
                );
                show_inside(memory, tables, f, addr + f.offset, depth + 1);
            }
        }
        "MapProperty" => {
            let Ok(info) = tables.map_field(memory, field) else {
                println!("{pad}(the map's layout could not be read)");
                return;
            };
            let entries = tables.map_entries(memory, addr, &info).unwrap_or_default();
            println!(
                "{pad}map of {} ({} bytes) to {} at +{:X}, {} bytes per entry, {} entries",
                info.key_kind,
                info.key_size,
                info.value_kind,
                info.value_offset,
                info.stride,
                entries.len()
            );
            for entry in entries.iter().take(40) {
                let key = tables
                    .map_key_text(memory, *entry, &info)
                    .unwrap_or_default();
                let value = unreal_value(
                    memory,
                    entry + info.value_offset,
                    &info.value_kind,
                    info.value_size,
                );
                println!("{pad}  [{key}] {}", value.unwrap_or_default());
            }
        }
        _ => {}
    }
}

fn unreal_value(
    memory: &impl MemorySource,
    addr: usize,
    kind: &str,
    size: usize,
) -> Option<String> {
    let mut bytes = [0u8; 8];
    let len = size.min(8);
    memory.read_into(addr, &mut bytes[..len]).ok()?;
    let text = match kind {
        "FloatProperty" => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).to_string(),
        "DoubleProperty" => f64::from_le_bytes(bytes).to_string(),
        "IntProperty" => i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).to_string(),
        "Int64Property" => i64::from_le_bytes(bytes).to_string(),
        "ByteProperty" => bytes[0].to_string(),
        // A bool shares its byte with others; show the whole byte.
        "BoolProperty" => format!("byte {:#04x}", bytes[0]),
        _ => return None,
    };
    Some(format!("= {text}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn locations_take_offsets() {
        let cli = Cli::try_parse_from([
            "zazam",
            "read",
            "game",
            "game.exe+1A2B0",
            "--offsets",
            "10,-8",
        ])
        .ok()
        .unwrap();
        let Command::Read {
            location, offsets, ..
        } = cli.command
        else {
            panic!("expected read");
        };
        assert_eq!(location, "game.exe+1A2B0");
        assert_eq!(offsets, ["10", "-8"]);
    }

    #[test]
    fn find_needs_value_or_unknown() {
        assert!(Cli::try_parse_from(["zazam", "find", "game"]).is_err());
        assert!(Cli::try_parse_from(["zazam", "find", "game", "100"]).is_ok());
        assert!(Cli::try_parse_from(["zazam", "find", "game", "--unknown"]).is_ok());
        assert!(Cli::try_parse_from(["zazam", "find", "game", "100", "--unknown"]).is_err());
    }

    #[test]
    fn next_needs_exactly_one_way() {
        assert!(Cli::try_parse_from(["zazam", "next"]).is_err());
        assert!(Cli::try_parse_from(["zazam", "next", "87"]).is_ok());
        assert!(Cli::try_parse_from(["zazam", "next", "-5"]).is_ok());
        assert!(Cli::try_parse_from(["zazam", "next", "--decreased"]).is_ok());
        assert!(Cli::try_parse_from(["zazam", "next", "87", "--changed"]).is_err());
        assert!(Cli::try_parse_from(["zazam", "next", "--increased", "--decreased"]).is_err());
    }

    #[test]
    fn aob_options() {
        assert!(
            Cli::try_parse_from([
                "zazam",
                "read",
                "game",
                "game.exe",
                "--aob",
                "48 8B 05 ?? ?? ?? ??",
                "--offsets",
                "8"
            ])
            .is_ok()
        );
        // The position options only make sense with a pattern.
        assert!(
            Cli::try_parse_from(["zazam", "read", "game", "game.exe+10", "--address-at", "3"])
                .is_err()
        );
        assert!(Cli::try_parse_from(["zazam", "signature", "game", "game.exe+10"]).is_ok());
    }

    #[test]
    fn check_mod_takes_a_file() {
        assert!(Cli::try_parse_from(["zazam", "check-mod", "examples/repo.json"]).is_ok());
        assert!(Cli::try_parse_from(["zazam", "check-mod"]).is_err());
    }

    #[test]
    fn freeze_options() {
        assert!(
            Cli::try_parse_from(["zazam", "freeze", "game", "0x10", "100", "--seconds", "5"])
                .is_ok()
        );
        assert!(Cli::try_parse_from(["zazam", "freeze", "game", "0x10"]).is_err());
    }

    #[test]
    fn scan_needs_pattern_or_value() {
        assert!(Cli::try_parse_from(["zazam", "scan", "game"]).is_err());
        assert!(Cli::try_parse_from(["zazam", "scan", "game", "01 02"]).is_ok());
        assert!(Cli::try_parse_from(["zazam", "scan", "game", "--value", "-5"]).is_ok());
        assert!(Cli::try_parse_from(["zazam", "scan", "game", "01", "--value", "5"]).is_err());
    }

    #[test]
    fn targets_split_at_the_first_dot() {
        let t = parse_target("StatsManager.instance.money", None, Scope::Static)
            .ok()
            .unwrap();
        assert_eq!(
            (t.class.as_str(), t.path.as_str()),
            ("StatsManager", "instance.money")
        );
        let t = parse_target(
            "IsMasterClient",
            Some("Photon.Pun.PhotonNetwork"),
            Scope::Static,
        )
        .ok()
        .unwrap();
        assert_eq!(t.class, "Photon.Pun.PhotonNetwork");
        assert!(parse_target("health", None, Scope::All).is_err());
        assert!(parse_target(".health", None, Scope::All).is_err());
        assert!(parse_target("Player.", None, Scope::All).is_err());
    }

    #[test]
    fn floats_keep_their_point() {
        assert_eq!(value_text(&Value::Float(100.0)), "100.0");
        assert_eq!(value_text(&Value::Int(100)), "100");
        assert_eq!(value_text(&Value::Bool(true)), "true");
    }

    #[test]
    fn attached_game_is_remembered() {
        let dir = std::env::temp_dir().join(format!("zazam-cli-test-{}", std::process::id()));
        assert!(attached_pid(&dir).is_err());
        let me = process::resolve(&std::process::id().to_string())
            .ok()
            .unwrap();
        save_attached(&dir, me.pid, &me.name).ok().unwrap();
        assert_eq!(attached_pid(&dir).ok(), Some(me.pid));
        // Same process ID but another name means the game is gone.
        save_attached(&dir, me.pid, "REPO.exe").ok().unwrap();
        assert!(attached_pid(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_options() {
        assert!(Cli::try_parse_from(["zazam", "get", "PlayerHealth.health"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "zazam",
                "get",
                "x",
                "--class",
                "A.B",
                "--scope",
                "local-player"
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["zazam", "get", "x", "--scope", "everyone"]).is_err());
    }

    #[test]
    fn discover_options() {
        assert!(Cli::try_parse_from(["zazam", "discover"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "zazam",
                "discover",
                "--draft",
                "game.json",
                "--top",
                "5",
                "--game-name",
                "Some Game"
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["zazam", "discover", "--top", "many"]).is_err());
    }

    #[test]
    fn set_options() {
        assert!(Cli::try_parse_from(["zazam", "set", "PlayerHealth.health", "100"]).is_ok());
        assert!(Cli::try_parse_from(["zazam", "set", "A.b", "-5", "--freeze"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "zazam",
                "set",
                "PlayerHealth.health",
                "100",
                "--scope",
                "local-player",
                "--local-check",
                "photonView.IsMine=true"
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["zazam", "set", "PlayerHealth.health"]).is_err());
    }

    #[test]
    fn values_keep_their_type() {
        assert!(matches!(parse_value("true"), Ok(Value::Bool(true))));
        assert!(matches!(parse_value("-5"), Ok(Value::Int(-5))));
        assert!(matches!(parse_value("2.5"), Ok(Value::Float(f)) if f == 2.5));
        assert!(matches!(parse_value("100.0"), Ok(Value::Float(_))));
        for bad in ["", "yes", "inf", "NaN", "1,5"] {
            assert!(parse_value(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn local_checks() {
        let Ok(check) = parse_local_check("photonView.IsMine=true") else {
            panic!("should parse");
        };
        assert_eq!(check.path, "photonView.IsMine");
        assert_eq!(check.equals, Value::Bool(true));
        assert!(parse_local_check("photonView.IsMine").is_err());
        assert!(parse_local_check("=true").is_err());

        let args = GameTargetArgs {
            target: "PlayerHealth.health".into(),
            class: None,
            scope: ScopeArg::All,
            local_check: Some("photonView.IsMine=true".into()),
            process: None,
        };
        assert!(args.target().is_err(), "needs scope local-player");
    }

    #[test]
    fn write_accepts_negative_values() {
        assert!(Cli::try_parse_from(["zazam", "write", "game", "0x10", "-5"]).is_ok());
    }
}

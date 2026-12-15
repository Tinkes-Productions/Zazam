//! The connection to one running game, kept on its own thread.
//!
//! Unity games are reached through the Zazam plugin over its pipe; memory
//! games by reading and writing the process's memory. Either way the thread
//! owns everything, keeps frozen memory values written, watches the mods'
//! hotkeys, and notices when the game closes or goes online. When the
//! session stops, every changed value is put back.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use zazam_core::anticheat::{self, Blocklist};
use zazam_core::creation::CreationGame;
use zazam_core::freeze::{FreezeList, Number, Refill};
use zazam_core::frostbite::FrostbiteGame;
use zazam_core::godot::GodotGame;
use zazam_core::guided::{self, Answer, Expect, GuidedSearch, Hit, Start, UseAs};
use zazam_core::hotkey::Hotkey;
use zazam_core::il2cpp::{self, Il2CppGame};
use zazam_core::modfile::{
    Check, Engine, Mod, ModKind, ModValue, ModValueType, Multiplayer, MultiplayerMode,
    Scope as ModScope, Target as ModTarget, UnityTarget,
};
use zazam_core::pointer::Location;
use zazam_core::process::{self, Access, ModuleInfo, Process};
use zazam_core::reengine::{LOOK_AGAIN, ReGame};
use zazam_core::rtti::Pace;
use zazam_core::source::{self, SourceGame};
use zazam_core::unreal::{self, Candidate, Kind, Place, Tables};
use zazam_core::value::ValueType;
use zazam_core::value_names;
use zazam_ipc::{
    Command, Connection, DEFAULT_TIMEOUT, ErrorCode, Found, FoundType, IpcError, LocalCheck,
    MAX_FOUND, RemoteError, ReplyBody, Scope, Target, Value,
};

use crate::clr::{self, ClrReader};
use crate::library::Entry;

/// How often the thread wakes up: frozen memory values are written and
/// hotkeys read this often.
const TICK: Duration = Duration::from_millis(50);
/// How often the game is checked for having closed or gone online.
const CHECK: Duration = Duration::from_secs(1);
/// How often cheats that are off are looked for in the game.
const PROBE: Duration = Duration::from_secs(60);
/// Values may not exist in a game's menus: a cheat counts as missing only
/// after the game has been connected this long.
const PROBE_GRACE: Duration = Duration::from_secs(90);
/// How long a button press waits for the game.
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);
/// How long one round of a guided search may take: the first reads all memory.
const GUIDED_TIMEOUT: Duration = Duration::from_secs(300);
/// The key that answers Next in a guided search while the game has focus.
const NEXT_KEY: u32 = 0x77;
const NEXT_KEY_NAME: &str = "F8";
/// How often the values of a guided search's places are read again.
const HITS_EVERY: Duration = Duration::from_millis(500);
/// How long Find values may take: the plugin looks through every class of the game.
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(30);
/// Games read from outside (RE Engine, Frostbite and others) are found by
/// reading their whole heap, which can take a minute in a big game.
const NAME_DISCOVER_TIMEOUT: Duration = Duration::from_secs(180);

const ONLINE: &str =
    "Cheats are off while you play online in this game. They work in single player.";
const NOT_HOST: &str = "Cheats are off because someone else hosts this game. They work in your own games and when you host.";
const PAUSED: &str =
    "Paused until the game loads these values again, for example after a loading screen.";
/// Tells the window which cheats wait for their values, with a notice
/// while any does.
fn show_waiting(view: &Mutex<SessionView>, waiting: BTreeSet<String>) {
    let mut view = lock(view);
    if view.waiting == waiting {
        return;
    }
    if !waiting.is_empty() && view.notice.as_deref() != Some(PAUSED) {
        view.notice = Some(PAUSED.into());
    } else if waiting.is_empty() && view.notice.as_deref() == Some(PAUSED) {
        view.notice = None;
    }
    view.waiting = waiting;
}

const NOT_OPEN: &str = "This game's memory is not open.";
const NOT_ACCEPTED: &str = "The game did not accept the request.";
const OLD_PLUGIN_REFILL: &str = "This game runs an older Zazam plugin that cannot refill. Start the game again to load the new one, or set the cheat to All the time with the pencil.";
const NOTHING_NOW: &str =
    "There is nothing to change right now. Load into the game (not the main menu) and try again.";

/// What the user did with a mod.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Switch a freeze or toggle mod on.
    On,
    /// Switch it off and put the old value back.
    Off,
    /// Run a set, add or multiply mod once, or write a slider's value.
    Apply(Option<f64>),
}

/// What the app shows about the session.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub game_id: String,
    pub pid: u32,
    pub plugin_version: Option<String>,
    pub unity_version: Option<String>,
    /// Mods that are switched on.
    pub active: BTreeSet<String>,
    /// The last value of each slider, read from the game or written.
    pub values: BTreeMap<String, f64>,
    /// Something the user should know right now, like a paused freeze.
    pub notice: Option<String>,
    /// The game is in an online match, so every cheat is off.
    pub online: bool,
    /// Why the session ended by itself, like the game closing.
    pub ended: Option<String>,
    /// Some cheats can cover every player (`teamTarget`).
    pub has_team: bool,
    /// Cheats cover every player, not only this one.
    pub team: bool,
    /// A guided search in progress (Find by playing).
    pub guided: Option<GuidedView>,
    /// Values found by playing that are kept or were set, this session only.
    pub kept: Vec<Kept>,
    /// Cheats switched on that wait for the game to load their values.
    pub waiting: BTreeSet<String>,
    /// The game closed within [`CLOSED_SOON`] of this cheat changing it:
    /// maybe the change crashed the game.
    pub closed_after: Option<String>,
    /// Cheats whose value Zazam could not find in the game at its last look,
    /// once the game has run a while: maybe broken by a game update.
    pub missing: BTreeSet<String>,
    /// The last one-time change (set, add, multiply or slider) that Undo
    /// can take back.
    pub undo: Option<UndoView>,
    /// The game runs an older Zazam plugin than this app has: the new one
    /// loads when the game starts again.
    pub plugin_old: bool,
    /// An IL2CPP game read from outside, without the plugin: what only the
    /// plugin does (game speed, lists) needs Set up.
    pub outside: bool,
    /// The last hotkey pressed in the game that did something, so the app
    /// can light up its key on the cheat.
    pub last_key: Option<KeyPress>,
}

/// One hotkey press, numbered so the app sees a second press of the same key.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyPress {
    pub mod_id: String,
    /// `press`, `down` (a slider's lower key) or `hold`.
    pub key: &'static str,
    pub seq: u64,
}

/// A change Undo can take back, for the window.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoView {
    pub mod_id: String,
    pub name: String,
    /// The value before the change, as text.
    pub before: String,
}

/// Changes to the same cheat this close together (a slider dragged, a
/// hotkey pressed again and again) are one change for Undo.
const UNDO_TOGETHER: Duration = Duration::from_secs(10);

/// How often a gain cheat (money x2) looks at its value.
const GAIN_EVERY: Duration = Duration::from_millis(200);

/// A rise bigger than this is not the game giving something but a save
/// loading (0 to 50,000 at once), so a gain cheat lets it be: more than
/// ten times what there was, and more than 1,000.
fn loaded_not_earned(before: f64, rise: f64) -> bool {
    rise > (before.abs() * 10.0).max(1_000.0)
}

/// A game that closes this soon after a cheat changed it may have crashed
/// because of it.
const CLOSED_SOON: Duration = Duration::from_secs(15);

/// What the app shows about a guided search.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidedView {
    pub guide_id: String,
    pub label: String,
    pub kind: String,
    /// What to do now.
    pub say: String,
    /// What answer the step wants: a number, or the Next key.
    pub expect: Expect,
    /// No search yet: `say` is the guide's first instruction.
    pub starting: bool,
    pub start: Start,
    pub use_as: UseAs,
    pub tip: Option<String>,
    /// Places still possible, once searching.
    pub candidates: usize,
    pub rounds: usize,
    /// The places left, once few enough to try.
    pub hits: Vec<Hit>,
    pub error: Option<String>,
    /// The key that answers Next while the game has focus.
    pub next_key: &'static str,
}

/// A value found by playing and kept or set.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    pub address: usize,
    pub value_type: String,
    /// The value written.
    pub value: f64,
    /// Kept at `value` (frozen), not written once.
    pub frozen: bool,
    /// What it is, like "Ammo in the magazine".
    pub label: String,
    /// The kind of value, like `ammo`.
    pub kind: String,
    /// `game.exe+1A2B0` when the value sits in the game's own static
    /// memory, so it can be saved as a cheat that works next time too.
    pub module_offset: Option<(String, usize)>,
}

/// What the app asks of a guided search.
#[derive(Clone, Debug)]
pub enum GuidedCmd {
    /// Show a guide's first step.
    Open(String),
    /// The first search, with the number the game shows (or none).
    Start(Option<String>),
    Next(Answer),
    /// Keep a place at a value (frozen), or write it once.
    Use {
        address: usize,
        value_type: String,
        value: f64,
        freeze: bool,
    },
    /// Stop keeping a value and put the old one back.
    Release(usize),
    /// Close the search. Kept values stay kept.
    Close,
}

enum Message {
    Job {
        mod_id: String,
        action: Action,
        reply: Sender<Result<(), String>>,
    },
    /// Ask the plugin for values that look worth changing.
    Discover {
        reply: Sender<Result<Vec<Found>, String>>,
    },
    /// The game's mod file changed (cheats were added): use the new one.
    Update(Box<Entry>),
    /// Cheats for this player only, or for every player.
    Team {
        on: bool,
        reply: Sender<Result<(), String>>,
    },
    /// Switch every cheat off.
    AllOff {
        reply: Sender<Result<(), String>>,
    },
    /// Put back the value from before the last one-time change.
    Undo {
        reply: Sender<Result<String, String>>,
    },
    /// Find by playing.
    Guided {
        cmd: GuidedCmd,
        reply: Sender<Result<(), String>>,
    },
    Stop,
}

/// A connected game. Dropping it puts every changed value back.
pub struct Session {
    tx: Sender<Message>,
    view: Arc<Mutex<SessionView>>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    /// Checks the game for anti-cheat and connects to it. Fails if the
    /// plugin is not running in a Unity game, or memory cannot be opened.
    /// With `outside`, an IL2CPP game whose plugin is not running is read
    /// from outside instead.
    pub fn start(entry: Entry, pid: u32, outside: bool) -> Result<Session, String> {
        let view = Arc::new(Mutex::new(SessionView {
            game_id: entry.id.clone(),
            pid,
            ..SessionView::default()
        }));
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let shared = Arc::clone(&view);
        let thread = thread::Builder::new()
            .name("zazam-session".into())
            .spawn(move || {
                let game = entry.id.clone();
                crate::applog::line(&format!("Connecting to {game} (process {pid})"));
                match Worker::connect(entry, pid, shared, outside) {
                    Ok(worker) => {
                        crate::applog::line(&format!("Connected to {game}"));
                        let _ = ready_tx.send(Ok(()));
                        worker.run(rx);
                        crate::applog::line(&format!("Disconnected from {game}"));
                    }
                    Err(e) => {
                        crate::applog::line(&format!("Could not connect to {game}: {e}"));
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|_| "Zazam could not start talking to the game.".to_string())?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Session {
                tx,
                view,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err("Zazam stopped while connecting to the game.".into()),
        }
    }

    pub fn apply(&self, mod_id: &str, action: Action) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        self.tx
            .send(Message::Job {
                mod_id: mod_id.to_string(),
                action,
                reply,
            })
            .map_err(|_| "The game is no longer connected.".to_string())?;
        answer
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| "The game did not answer in time.".to_string())?
    }

    /// Values in the game that look worth changing, best first.
    pub fn discover(&self) -> Result<Vec<Found>, String> {
        let (reply, answer) = mpsc::channel();
        self.tx
            .send(Message::Discover { reply })
            .map_err(|_| "The game is no longer connected.".to_string())?;
        answer
            .recv_timeout(NAME_DISCOVER_TIMEOUT)
            .map_err(|_| "The game did not answer in time.".to_string())?
    }

    /// Makes cheats cover every player (`on`) or only this one. Every
    /// cheat is switched off first, so no value stays changed on the wrong
    /// players.
    pub fn set_team(&self, on: bool) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        self.tx
            .send(Message::Team { on, reply })
            .map_err(|_| "The game is no longer connected.".to_string())?;
        answer
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| "The game did not answer in time.".to_string())?
    }

    /// Switches every cheat that is on off, and puts the game's values back.
    pub fn all_off(&self) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        self.tx
            .send(Message::AllOff { reply })
            .map_err(|_| "The game is no longer connected.".to_string())?;
        answer
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| "The game did not answer in time.".to_string())?
    }

    /// Puts back the value from before the last one-time change, and says
    /// which cheat it was.
    pub fn undo(&self) -> Result<String, String> {
        let (reply, answer) = mpsc::channel();
        self.tx
            .send(Message::Undo { reply })
            .map_err(|_| "The game is no longer connected.".to_string())?;
        answer
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| "The game did not answer in time.".to_string())?
    }

    /// A handle that reaches the session without holding the app's lock,
    /// for steps that take long (a guided search reads all memory).
    pub fn handle(&self) -> SessionHandle {
        SessionHandle {
            tx: self.tx.clone(),
            view: Arc::clone(&self.view),
        }
    }

    /// Uses the game's new mod file from now on, keeping what is switched on.
    pub fn update(&self, entry: Entry) {
        let _ = self.tx.send(Message::Update(Box::new(entry)));
    }

    pub fn view(&self) -> SessionView {
        lock(&self.view).clone()
    }

    /// Tells the window that the game runs an older Zazam plugin.
    pub fn note_old_plugin(&self) {
        lock(&self.view).plugin_old = true;
    }
}

/// Reaches a session from another thread; see [`Session::handle`].
pub struct SessionHandle {
    tx: Sender<Message>,
    view: Arc<Mutex<SessionView>>,
}

impl SessionHandle {
    /// A step of a guided search. A search reads all the game's memory, so
    /// it may take a while.
    pub fn guided(&self, cmd: GuidedCmd) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        self.tx
            .send(Message::Guided { cmd, reply })
            .map_err(|_| "The game is no longer connected.".to_string())?;
        answer
            .recv_timeout(GUIDED_TIMEOUT)
            .map_err(|_| "The game did not answer in time.".to_string())?
    }

    pub fn view(&self) -> SessionView {
        lock(&self.view).clone()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.tx.send(Message::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A poisoned lock only means another thread panicked while holding it; the
/// view is still fine to show.
fn lock(view: &Mutex<SessionView>) -> MutexGuard<'_, SessionView> {
    view.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Memory access for games without the plugin.
struct Memory {
    process: Process,
    modules: Vec<ModuleInfo>,
    freezes: FreezeList,
}

/// An Unreal game: its name and object tables, the places of the values
/// cheats use, and the values kept frozen. Values are found by class and
/// field name, like in Unity games, but read and written from outside.
struct Unreal {
    tables: Tables,
    /// Places found for each class and path, used while their objects live.
    places: HashMap<(String, String), Vec<Place>>,
    freezes: BTreeMap<String, UnrealFreeze>,
    /// When a freeze last looked for objects that were missing.
    last_lookup: Option<Instant>,
    /// The last list of every object, and when it was read.
    snapshot: Option<(Instant, unreal::Snapshot)>,
}

/// How long a list of every object is used again.
const SNAPSHOT_REUSE: Duration = Duration::from_secs(5);

struct UnrealFreeze {
    class: String,
    path: String,
    value: ModValue,
    /// Each object keeps its own value from before, not `value`.
    keep_each: bool,
    /// Fill up only below this percent of the kept value (`refillBelow`).
    refill: Option<f64>,
    /// Each object's place and the value it had before the freeze. A value
    /// goes back only to the object it came from.
    originals: Vec<(Place, ModValue)>,
}

impl UnrealFreeze {
    /// What the freeze keeps at a place that had `before`.
    fn kept(&self, before: ModValue) -> ModValue {
        if self.keep_each { before } else { self.value }
    }
}

/// How often a freeze looks again for objects that went away (a new level).
const UNREAL_LOOKUP: Duration = Duration::from_secs(3);

/// A .NET game: `zazam-clr` finds the places, the app writes them. Objects
/// move when the garbage collector runs, so places are checked before each
/// write and looked up again when their object has moved.
struct Dotnet {
    reader: NameReader,
    places: HashMap<(String, String, bool), Vec<Place>>,
    freezes: BTreeMap<String, DotnetFreeze>,
    last_lookup: Option<Instant>,
    /// How long the last lookup for a waiting freeze took: lookups are
    /// spaced by it, so the session is free for clicks most of the time.
    lookup_took: Duration,
    /// Whose turn it is among the freezes waiting for their objects.
    turn: usize,
    /// The looks through an RE Engine game's heap taken in so far.
    seen_looks: u64,
}

impl Dotnet {
    fn new(reader: NameReader) -> Dotnet {
        Dotnet {
            reader,
            places: HashMap::new(),
            freezes: BTreeMap::new(),
            last_lookup: None,
            lookup_took: Duration::ZERO,
            turn: 0,
            seen_looks: 0,
        }
    }
}

struct DotnetFreeze {
    class: String,
    path: String,
    is_static: bool,
    value: ModValue,
    /// Each place keeps its own value from before, not `value`.
    keep_each: bool,
    /// Fill up only below this percent of the kept value (`refillBelow`).
    refill: Option<f64>,
    /// Each place and the value it had before the freeze.
    originals: Vec<(Place, ModValue)>,
}

impl DotnetFreeze {
    /// What the freeze keeps at a place that had `before`.
    fn kept(&self, before: ModValue) -> ModValue {
        if self.keep_each { before } else { self.value }
    }
}

/// What finds values and places by name in a game read from outside:
/// `zazam-clr` for .NET games, the data maps for Source games. Both give
/// places guarded by the type id at the start of their object.
enum NameReader {
    Clr(ClrReader),
    Source(SourceGame),
    Frostbite(FrostbiteGame),
    /// Shared with the thread that looks through the game's heap.
    ReEngine(Arc<ReGame>),
    Godot(GodotGame),
    Creation(CreationGame),
    Il2Cpp(Box<Il2CppReader>),
}

impl NameReader {
    fn find(&mut self, process: &Process) -> Result<Vec<Found>, String> {
        match self {
            NameReader::Clr(reader) => reader.find(),
            NameReader::Source(game) => Ok(game
                .discover(process)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(candidate_found)
                .collect()),
            NameReader::Frostbite(game) => Ok(game
                .discover(process)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(candidate_found)
                .collect()),
            NameReader::ReEngine(game) => Ok(game
                .discover(process)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(candidate_found)
                .collect()),
            NameReader::Creation(game) => Ok(game
                .discover(process)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(candidate_found)
                .collect()),
            NameReader::Godot(game) => Ok(game
                .discover(process)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(candidate_found)
                .collect()),
            NameReader::Il2Cpp(reader) => reader.find(process),
        }
    }

    /// Is the object of a place still there, so writing to it is safe?
    fn still_there(&self, process: &Process, place: &Place) -> bool {
        match self {
            NameReader::Il2Cpp(reader) => reader.game.still_there(process, place),
            _ => clr::still_there(process, place),
        }
    }

    fn places(
        &mut self,
        process: &Process,
        class: &str,
        path: &str,
        is_static: bool,
    ) -> Result<Vec<Place>, String> {
        match self {
            NameReader::Clr(reader) => reader.places(class, path, is_static),
            NameReader::Source(game) => {
                game.places(process, class, path).map_err(|e| e.to_string())
            }
            NameReader::Frostbite(game) => {
                game.places(process, class, path).map_err(|e| e.to_string())
            }
            NameReader::ReEngine(game) => {
                game.places(process, class, path).map_err(|e| e.to_string())
            }
            NameReader::Godot(game) => game.places(process, class, path).map_err(|e| e.to_string()),
            NameReader::Creation(game) => {
                game.places(process, class, path).map_err(|e| e.to_string())
            }
            NameReader::Il2Cpp(reader) => reader.places(process, class, path, is_static),
        }
    }
}

/// An IL2CPP game read from outside, and when its classes were last looked
/// for: classes the game sets up later (a level's) come with a new look.
struct Il2CppReader {
    game: Il2CppGame,
    located_at: Instant,
}

/// Classes are looked for again at most this often: each look reads the
/// whole heap.
const RELOCATE: Duration = Duration::from_secs(30);

impl Il2CppReader {
    fn new(game: Il2CppGame) -> Il2CppReader {
        Il2CppReader {
            game,
            located_at: Instant::now(),
        }
    }

    /// Looks for the game's classes again, unless the last look was recent.
    fn relocate(&mut self, process: &Process) {
        if self.located_at.elapsed() < RELOCATE {
            return;
        }
        self.located_at = Instant::now();
        match Il2CppGame::locate(process) {
            Ok(game) => self.game = game,
            Err(e) => crate::applog::line(&format!("Reading the classes again failed: {e}")),
        }
    }

    fn places(
        &mut self,
        process: &Process,
        class: &str,
        path: &str,
        is_static: bool,
    ) -> Result<Vec<Place>, String> {
        if !self.game.knows(class) {
            self.relocate(process);
        }
        self.game
            .places(process, class, path, is_static)
            .map_err(|e| e.to_string())
    }

    /// Find values: the classes are read again first, as the player may have
    /// loaded into the game since connecting at the menu.
    fn find(&mut self, process: &Process) -> Result<Vec<Found>, String> {
        self.relocate(process);
        Ok(self
            .game
            .discover(process)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(offer_found)
            .collect())
    }
}

/// A value found in an IL2CPP game: in a class's statics, or its objects.
fn offer_found(offer: il2cpp::Offer) -> Found {
    let mut found = candidate_found(offer.candidate);
    if offer.is_static {
        found.scope = Scope::Static;
    }
    found
}

/// Opens an IL2CPP game that has no plugin running, to read its classes
/// from outside.
fn open_outside(entry: &Entry, pid: u32) -> Result<(Process, Vec<ModuleInfo>, NameReader), String> {
    // Zazam must see online play to switch cheats off there; a check
    // written for the plugin may read a property, which only it can.
    if entry
        .file
        .multiplayer
        .as_ref()
        .is_some_and(|m| m.in_multiplayer_check.is_some())
    {
        return Err("This game's cheats look for online play in a way only the Zazam plugin can read. Set up the game to use them.".into());
    }
    let process = Process::open(pid, Access::ReadWrite).map_err(|e| e.to_string())?;
    if process.is_32_bit() {
        return Err(zazam_core::Error::Unsupported32Bit { pid }.to_string());
    }
    let modules = process::modules(pid).map_err(|e| e.to_string())?;
    let game = Il2CppGame::locate(&process).map_err(|e| e.to_string())?;
    crate::applog::line(&format!(
        "Reading {} from outside: {} classes",
        entry.id,
        game.class_count()
    ));
    Ok((
        process,
        modules,
        NameReader::Il2Cpp(Box::new(Il2CppReader::new(game))),
    ))
}

/// Looking a .NET game's objects up again reads its whole heap, so it is
/// not done often.
const DOTNET_LOOKUP: Duration = Duration::from_secs(5);

/// A look through an RE Engine game's heap older than this is still used
/// at once when a cheat is switched on, and looked over again on a thread
/// of its own; freezes take in the objects that came new when it ends.
const LOOK_FRESH: Duration = Duration::from_secs(60);

struct HotkeyState {
    mod_id: String,
    hotkey: Hotkey,
    role: KeyRole,
    was_down: bool,
}

/// Tells the app which key was just pressed.
fn note_key(view: &Mutex<SessionView>, mod_id: &str, key: &'static str) {
    let mut view = lock(view);
    let seq = view.last_key.as_ref().map_or(1, |k| k.seq + 1);
    view.last_key = Some(KeyPress {
        mod_id: mod_id.to_string(),
        key,
        seq,
    });
}

/// What a hotkey does when pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyRole {
    /// Switches an on/off cheat, runs a one-time one, or raises a slider.
    Press,
    /// Lowers a slider by its step.
    Down,
    /// Works only while held: an on/off cheat is on, a slider at its hold
    /// value.
    Hold,
}

/// The hotkeys of every mod: one each, a second one to lower a slider, and
/// a key to hold.
fn hotkey_states(entry: &Entry) -> Vec<HotkeyState> {
    let mut states = Vec::new();
    for m in &entry.file.mods {
        for (hotkey, role) in [
            (m.hotkey(), KeyRole::Press),
            (m.hotkey_down(), KeyRole::Down),
            (m.hold_hotkey(), KeyRole::Hold),
        ] {
            if let Some(hotkey) = hotkey {
                states.push(HotkeyState {
                    mod_id: m.id.clone(),
                    hotkey,
                    role,
                    was_down: false,
                });
            }
        }
    }
    states
}

/// Whether a hotkey's key and modifiers are down now. More modifiers may
/// be down too: a player sprinting with Shift can still press F1.
fn chord_down(hotkey: &Hotkey) -> bool {
    crate::win::key_down(hotkey.virtual_key())
        && (!hotkey.ctrl || crate::win::key_down(VK_CONTROL))
        && (!hotkey.alt || crate::win::key_down(VK_MENU))
        && (!hotkey.shift || crate::win::key_down(VK_SHIFT))
}

/// Which hotkeys count as down: of hotkeys on the same key that are all
/// down, only those with the most modifiers, so Ctrl+F1 is not also F1.
fn resolve_chords(keys: &[Hotkey], down: &[bool]) -> Vec<bool> {
    keys.iter()
        .enumerate()
        .map(|(i, key)| {
            down[i]
                && !keys.iter().enumerate().any(|(j, other)| {
                    j != i
                        && down[j]
                        && other.virtual_key() == key.virtual_key()
                        && other.modifier_count() > key.modifier_count()
                })
        })
        .collect()
}

struct Worker {
    /// The mod file with the targets in use (team targets when `team` is on).
    entry: Entry,
    /// The mod file as it was given.
    base: Entry,
    team: bool,
    pid: u32,
    plugin: Option<Connection>,
    memory: Option<Memory>,
    unreal: Option<Unreal>,
    dotnet: Option<Dotnet>,
    view: Arc<Mutex<SessionView>>,
    hotkeys: Vec<HotkeyState>,
    guided: Option<Guided>,
    kept: BTreeMap<usize, Kept>,
    /// The last cheat that changed the game, and when.
    last_change: Option<(String, Instant)>,
    /// Whether the All off key (Ctrl+Shift+End) was down at the last look.
    all_off_was_down: bool,
    connected_at: Instant,
    last_probe: Option<Instant>,
    /// The cheats on at the last write of the left-on file.
    left_on: BTreeSet<String>,
    /// For Undo: the cheat last changed once, its value from before, and
    /// when it changed.
    undo: Option<(String, ModValue, Instant)>,
    /// The game's speed before Zazam first changed it, in a game read from
    /// outside: put back when the session ends, so the game is not left in
    /// slow motion. (The Unity plugin puts back what it wrote itself.)
    speed_before: Option<ModValue>,
    /// Cheats changed by a key that is held down now, and what to put back.
    held: HashMap<String, Held>,
    /// Gain cheats that are on (money x2): the value at the last look, or
    /// `None` while it cannot be read.
    gains: BTreeMap<String, Option<f64>>,
    last_gain_look: Option<Instant>,
}

/// What a held key changed, to put back when it is let go.
#[derive(Clone, Copy, Debug)]
enum Held {
    /// The cheat was off and went on.
    SwitchedOn,
    /// The slider's value before (unknown if it could not be read).
    Slider(Option<f64>),
}

/// A guided search: its guide, the search once started, and the Next key.
struct Guided {
    guide: guided::Guide,
    search: Option<GuidedSearch>,
    hits: Vec<Hit>,
    error: Option<String>,
    key_was_down: bool,
    last_hits: Instant,
}

impl Worker {
    fn connect(
        entry: Entry,
        pid: u32,
        view: Arc<Mutex<SessionView>>,
        outside: bool,
    ) -> Result<Worker, String> {
        let blocklist = Blocklist::builtin().map_err(|e| e.to_string())?;
        anticheat::check_process(pid, &blocklist).map_err(|e| e.to_string())?;

        let mut plugin = None;
        let mut memory = None;
        let mut unreal = None;
        let mut dotnet = None;
        if entry.file.game.engine.is_unity() {
            match Connection::attach(pid, DEFAULT_TIMEOUT) {
                Ok((connection, status)) => {
                    let mut shown = lock(&view);
                    shown.plugin_version = Some(status.payload_version);
                    shown.unity_version = Some(status.unity_version);
                    plugin = Some(connection);
                }
                // No plugin in an IL2CPP game: its classes are read from
                // its memory instead.
                Err(IpcError::NotRunning)
                    if outside && entry.file.game.engine == Engine::UnityIl2Cpp =>
                {
                    let (process, modules, reader) = open_outside(&entry, pid)?;
                    dotnet = Some(Dotnet::new(reader));
                    memory = Some(Memory {
                        process,
                        modules,
                        freezes: FreezeList::new(),
                    });
                    lock(&view).outside = true;
                }
                Err(e) => return Err(ipc_text(&e)),
            }
        } else {
            let process = Process::open(pid, Access::ReadWrite).map_err(|e| e.to_string())?;
            if process.is_32_bit() && entry.file.game.engine != Engine::Memory {
                // The engine readers know 64-bit layouts only.
                return Err(zazam_core::Error::Unsupported32Bit { pid }.to_string());
            }
            let modules = process::modules(pid).map_err(|e| e.to_string())?;
            if entry.file.game.engine == Engine::Unreal {
                let exe = &entry.file.game.exe;
                let main = modules
                    .iter()
                    .find(|m| m.name.eq_ignore_ascii_case(exe))
                    .or_else(|| modules.first())
                    .ok_or("Zazam could not see the game's exe in its memory.")?;
                let tables = unreal::locate(&process, main).map_err(|e| e.to_string())?;
                unreal = Some(Unreal {
                    tables,
                    places: HashMap::new(),
                    freezes: BTreeMap::new(),
                    last_lookup: None,
                    snapshot: None,
                });
            }
            let reader = match entry.file.game.engine {
                Engine::Dotnet => Some(NameReader::Clr(ClrReader::start(pid)?)),
                Engine::Source => {
                    let server = modules
                        .iter()
                        .find(|m| m.name.eq_ignore_ascii_case(source::SERVER))
                        .ok_or("The game has not loaded its server.dll yet. Start or load a level, then connect again.")?;
                    // Console variables (host_timescale, the game's speed)
                    // live in these modules.
                    let convar_modules = source::CONVAR_MODULES
                        .iter()
                        .filter_map(|name| {
                            modules
                                .iter()
                                .find(|m| m.name.eq_ignore_ascii_case(name))
                                .cloned()
                        })
                        .collect();
                    Some(NameReader::Source(
                        SourceGame::locate(&process, server)
                            .map_err(|e| e.to_string())?
                            .with_convar_modules(convar_modules),
                    ))
                }
                Engine::Frostbite => {
                    let exe = &entry.file.game.exe;
                    let main = modules
                        .iter()
                        .find(|m| m.name.eq_ignore_ascii_case(exe))
                        .or_else(|| modules.first())
                        .ok_or("Zazam could not see the game's exe in its memory.")?;
                    Some(NameReader::Frostbite(
                        FrostbiteGame::locate(&process, main).map_err(|e| e.to_string())?,
                    ))
                }
                Engine::Creation => {
                    let exe = &entry.file.game.exe;
                    let main = modules
                        .iter()
                        .find(|m| m.name.eq_ignore_ascii_case(exe))
                        .or_else(|| modules.first())
                        .ok_or("Zazam could not see the game's exe in its memory.")?;
                    Some(NameReader::Creation(
                        CreationGame::locate(&process, main).map_err(|e| e.to_string())?,
                    ))
                }
                Engine::Godot => {
                    let exe = &entry.file.game.exe;
                    let main = modules
                        .iter()
                        .find(|m| m.name.eq_ignore_ascii_case(exe))
                        .or_else(|| modules.first())
                        .ok_or("Zazam could not see the game's exe in its memory.")?;
                    Some(NameReader::Godot(
                        GodotGame::locate(&process, main).map_err(|e| e.to_string())?,
                    ))
                }
                Engine::ReEngine => {
                    let game = Arc::new(ReGame::locate(&process).map_err(|e| e.to_string())?);
                    // The first look through the heap takes seconds in a big
                    // game: it starts now, on a thread of its own, so the
                    // cheats find their objects at once when switched on.
                    look_in_background(&game, pid, Pace::Now);
                    Some(NameReader::ReEngine(game))
                }
                _ => None,
            };
            if let Some(reader) = reader {
                dotnet = Some(Dotnet::new(reader));
            }
            memory = Some(Memory {
                process,
                modules,
                freezes: FreezeList::new(),
            });
        }

        let hotkeys = hotkey_states(&entry);
        lock(&view).has_team = entry.file.mods.iter().any(|m| m.team_target.is_some());
        let mut worker = Worker {
            base: entry.clone(),
            team: false,
            entry,
            pid,
            plugin,
            memory,
            unreal,
            dotnet,
            view,
            hotkeys,
            guided: None,
            kept: BTreeMap::new(),
            last_change: None,
            all_off_was_down: false,
            connected_at: Instant::now(),
            last_probe: None,
            left_on: BTreeSet::new(),
            undo: None,
            speed_before: None,
            held: HashMap::new(),
            gains: BTreeMap::new(),
            last_gain_look: None,
        };
        worker.read_sliders();
        worker.check_online();
        Ok(worker)
    }

    fn run(mut self, rx: Receiver<Message>) {
        let mut last_check = Instant::now();
        loop {
            match rx.recv_timeout(TICK) {
                Ok(Message::Job {
                    mod_id,
                    action,
                    reply,
                }) => {
                    let _ = reply.send(self.handle(&mod_id, action));
                }
                Ok(Message::Discover { reply }) => {
                    let _ = reply.send(self.discover());
                }
                Ok(Message::Update(entry)) => self.update(*entry),
                Ok(Message::Team { on, reply }) => {
                    let _ = reply.send(self.set_team(on));
                }
                Ok(Message::AllOff { reply }) => {
                    let _ = reply.send(self.all_off());
                }
                Ok(Message::Undo { reply }) => {
                    let _ = reply.send(self.undo());
                }
                Ok(Message::Guided { cmd, reply }) => {
                    let result = self.guided_cmd(cmd);
                    self.show_guided();
                    let _ = reply.send(result);
                }
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.tick_memory();
            self.tick_unreal();
            self.tick_looks();
            self.tick_dotnet();
            self.poll_hotkeys();
            self.tick_guided();
            self.tick_probe();
            self.tick_gains();
            self.note_left_on();
            if last_check.elapsed() >= CHECK {
                last_check = Instant::now();
                if let Some(reason) = self.check_alive() {
                    let mut view = lock(&self.view);
                    view.active.clear();
                    view.closed_after = self
                        .last_change
                        .take()
                        .filter(|(_, at)| at.elapsed() <= CLOSED_SOON)
                        .map(|(id, _)| id);
                    if let Some(id) = &view.closed_after {
                        crate::applog::line(&format!(
                            "{} closed soon after {id} changed it",
                            self.entry.id
                        ));
                    }
                    view.ended = Some(reason);
                    // Nothing to put back in a game that has closed.
                    crate::leftover::clear();
                    return;
                }
                self.check_online();
            }
        }
        self.put_back();
        crate::leftover::clear();
    }

    /// Keeps the left-on file in step with the cheats that are on, so the
    /// next start can tell if Zazam stopped without switching them off.
    fn note_left_on(&mut self) {
        let active = lock(&self.view).active.clone();
        if active == self.left_on {
            return;
        }
        let names = active
            .iter()
            .map(|id| {
                self.entry
                    .file
                    .mods
                    .iter()
                    .find(|m| &m.id == id)
                    .map_or_else(|| id.clone(), |m| m.name.clone())
            })
            .collect();
        crate::leftover::write(&self.entry.id, &self.entry.file.game.name, names);
        self.left_on = active;
    }

    fn discover(&mut self) -> Result<Vec<Found>, String> {
        if let Some((process, dotnet)) = self.dotnet() {
            return dotnet
                .reader
                .find(process)
                .map(|found| found.into_iter().take(MAX_FOUND).collect());
        }
        if let Some((process, unreal)) = self.unreal() {
            let mut snapshot = unreal.tables.snapshot(process).map_err(|e| e.to_string())?;
            let found = unreal
                .tables
                .discover(process, &mut snapshot)
                .into_iter()
                .take(MAX_FOUND)
                .map(candidate_found)
                .collect();
            return Ok(found);
        }
        let connection = self
            .plugin
            .as_mut()
            .ok_or("Find values works in Unity games with the Zazam plugin.")?;
        connection.set_timeout(DISCOVER_TIMEOUT);
        let reply = connection.request(Command::Discover);
        connection.set_timeout(DEFAULT_TIMEOUT);
        match reply.map_err(|e| ipc_text(&e))?.into_result() {
            Ok(ReplyBody::Found(found)) => Ok(found),
            Ok(_) => Err("The plugin did not send a list of values.".into()),
            Err(e) if e.code == ErrorCode::BadRequest => Err(
                "The Zazam plugin in this game is too old to find values. Press Set up again and restart the game."
                    .into(),
            ),
            Err(e) => Err(remote_text(&e)),
        }
    }

    /// Takes the game's new mod file. Mods that are switched on stay on.
    fn update(&mut self, entry: Entry) {
        if entry.id != self.entry.id {
            return;
        }
        // Keys held now are let go first, so nothing stays changed.
        let held: Vec<String> = self.held.keys().cloned().collect();
        for id in held {
            self.hold_up(&id);
        }
        self.hotkeys = hotkey_states(&entry);
        {
            let mut view = lock(&self.view);
            view.has_team = entry.file.mods.iter().any(|m| m.team_target.is_some());
            // A cheat pointed somewhere new (fixed after a game update) is
            // looked for again before it is marked missing.
            for m in &entry.file.mods {
                let before = self.base.file.mods.iter().find(|b| b.id == m.id);
                if before.is_none_or(|b| b.target != m.target) {
                    view.missing.remove(&m.id);
                }
            }
        }
        self.last_probe = None;
        self.base = entry;
        self.entry = with_team(&self.base, self.team);
    }

    fn set_team(&mut self, on: bool) -> Result<(), String> {
        if on == self.team {
            return Ok(());
        }
        let active: Vec<String> = lock(&self.view).active.iter().cloned().collect();
        for id in active {
            self.handle(&id, Action::Off)?;
        }
        self.team = on;
        self.entry = with_team(&self.base, on);
        lock(&self.view).team = on;
        self.read_sliders();
        Ok(())
    }

    fn find_mod(&self, id: &str) -> Result<Mod, String> {
        self.entry
            .file
            .mods
            .iter()
            .find(|m| m.id == id)
            .cloned()
            .ok_or_else(|| format!("The game has no cheat called {id}."))
    }

    /// Does one change and writes it to the log, so a game that crashes
    /// right after shows in the log which cheat was last changed.
    fn handle(&mut self, mod_id: &str, action: Action) -> Result<(), String> {
        let what = format!("{} {mod_id}: {action:?}", self.entry.id);
        let result = self.handle_now(mod_id, action);
        if result.is_ok() && action != Action::Off {
            self.last_change = Some((mod_id.to_string(), Instant::now()));
            lock(&self.view).missing.remove(mod_id);
        }
        match &result {
            Ok(()) => crate::applog::line(&what),
            Err(e) => crate::applog::line(&format!("{what} failed: {e}")),
        }
        result
    }

    fn handle_now(&mut self, mod_id: &str, action: Action) -> Result<(), String> {
        let m = self.find_mod(mod_id)?;
        if action != Action::Off && !m.local_only {
            let view = lock(&self.view);
            if view.online {
                return Err(view.notice.clone().unwrap_or_else(|| ONLINE.into()));
            }
        }
        match (m.kind, action) {
            (ModKind::Freeze | ModKind::Toggle, Action::On) => {
                let value = m.value.unwrap_or(ModValue::Bool(true));
                self.freeze(&m, value)?;
                lock(&self.view).active.insert(m.id.clone());
            }
            (ModKind::Freeze | ModKind::Toggle, Action::Off) => {
                lock(&self.view).active.remove(&m.id);
                self.unfreeze(&m)?;
            }
            (ModKind::Gain, Action::On) => {
                let now = self
                    .read(&m.target, m.value_type)
                    .ok()
                    .flatten()
                    .and_then(as_number);
                // Unreadable now (still loading): it starts counting once
                // the value can be read.
                self.gains.insert(m.id.clone(), now);
                lock(&self.view).active.insert(m.id.clone());
            }
            (ModKind::Gain, Action::Off) => {
                self.gains.remove(&m.id);
                lock(&self.view).active.remove(&m.id);
            }
            (ModKind::Set, Action::Apply(_)) => {
                let value = m
                    .value
                    .ok_or_else(|| format!("{} has no value to write.", m.name))?;
                let before = self.value_before(&m);
                self.write(&m, value)?;
                self.remember_undo(&m, before);
            }
            (ModKind::Slider, Action::Apply(Some(number))) => {
                let mut number = number;
                if let Some(min) = m.min {
                    number = number.max(min);
                }
                if let Some(max) = m.max {
                    number = number.min(max);
                }
                let before = self.value_before(&m);
                self.write(&m, number_value(number, m.value_type))?;
                lock(&self.view).values.insert(m.id.clone(), number);
                self.remember_undo(&m, before);
            }
            (ModKind::Add | ModKind::Multiply, Action::Apply(_)) => {
                let by = m
                    .value
                    .and_then(as_number)
                    .ok_or_else(|| format!("{} has no number to use.", m.name))?;
                let now = self
                    .read(&m.target, m.value_type)?
                    .and_then(as_number)
                    .ok_or_else(|| format!("{} is not a number in the game.", m.name))?;
                let new = if m.kind == ModKind::Add {
                    now + by
                } else {
                    now * by
                };
                let before = self
                    .value_before(&m)
                    .or(Some(number_value(now, m.value_type)));
                self.write(&m, number_value(new, m.value_type))?;
                self.remember_undo(&m, before);
            }
            _ => return Err(format!("{} does not work that way.", m.name)),
        }
        lock(&self.view).notice = None;
        Ok(())
    }

    fn ipc_target(&self, target: &UnityTarget) -> Target {
        let scope = match target.scope {
            ModScope::Static => Scope::Static,
            ModScope::All => Scope::All,
            ModScope::LocalPlayer => Scope::LocalPlayer,
        };
        let mut ipc = Target::new(&target.class, &target.path, scope);
        if scope == Scope::LocalPlayer
            && let Some(check) = self
                .entry
                .file
                .multiplayer
                .as_ref()
                .and_then(|mp: &Multiplayer| mp.local_check.as_ref())
        {
            ipc.local_check = Some(LocalCheck {
                path: check.path.clone(),
                equals: plain_value(check.equals),
            });
        }
        ipc
    }

    fn request(&mut self, command: Command) -> Result<ReplyBody, String> {
        let connection = self
            .plugin
            .as_mut()
            .ok_or("This game is not connected through the plugin.")?;
        connection
            .request(command)
            .map_err(|e| ipc_text(&e))?
            .into_result()
            .map_err(|e| remote_text(&e))
    }

    fn memory(&mut self) -> Result<&mut Memory, String> {
        self.memory
            .as_mut()
            .ok_or_else(|| "This game's memory is not open.".to_string())
    }

    /// The open process and the .NET reader, for .NET games.
    fn dotnet(&mut self) -> Option<(&Process, &mut Dotnet)> {
        match (&self.memory, &mut self.dotnet) {
            (Some(memory), Some(dotnet)) => Some((&memory.process, dotnet)),
            _ => None,
        }
    }

    /// The open process and the Unreal tables, for Unreal games.
    fn unreal(&mut self) -> Option<(&Process, &mut Unreal)> {
        match (&self.memory, &mut self.unreal) {
            (Some(memory), Some(unreal)) => Some((&memory.process, unreal)),
            _ => None,
        }
    }

    fn freeze(&mut self, m: &Mod, value: ModValue) -> Result<(), String> {
        match &m.target {
            ModTarget::Unity(target) if self.dotnet.is_some() => {
                let (process, dotnet) = self.dotnet().ok_or(NOT_OPEN)?;
                let places = dotnet_places(process, dotnet, target)?;
                if let Some(frozen) = dotnet.freezes.get_mut(&m.id) {
                    frozen.value = value;
                    frozen.refill = m.refill_below;
                } else {
                    let originals = places
                        .iter()
                        .filter_map(|p| Some((*p, unreal::read_value(process, p).ok()?)))
                        .collect();
                    dotnet.freezes.insert(
                        m.id.clone(),
                        DotnetFreeze {
                            class: target.class.clone(),
                            path: target.path.clone(),
                            is_static: target.scope == ModScope::Static,
                            value,
                            keep_each: m.keep_each,
                            refill: m.refill_below,
                            originals,
                        },
                    );
                }
                let Some(frozen) = dotnet.freezes.get(&m.id) else {
                    return Ok(());
                };
                frozen.originals.iter().try_for_each(|(p, before)| {
                    keep_place(process, p, frozen.kept(*before), frozen.refill)
                })
            }
            ModTarget::Unity(target) if self.unreal.is_some() => {
                let (process, unreal) = self.unreal().ok_or(NOT_OPEN)?;
                let places = unreal_places(process, unreal, &target.class, &target.path)?;
                if let Some(frozen) = unreal.freezes.get_mut(&m.id) {
                    // Already on: keep the values from before the first freeze.
                    frozen.value = value;
                    frozen.refill = m.refill_below;
                } else {
                    let originals = places
                        .iter()
                        .filter_map(|p| Some((*p, unreal::read_value(process, p).ok()?)))
                        .collect();
                    unreal.freezes.insert(
                        m.id.clone(),
                        UnrealFreeze {
                            class: target.class.clone(),
                            path: target.path.clone(),
                            value,
                            keep_each: m.keep_each,
                            refill: m.refill_below,
                            originals,
                        },
                    );
                }
                let Some(frozen) = unreal.freezes.get(&m.id) else {
                    return Ok(());
                };
                frozen.originals.iter().try_for_each(|(p, before)| {
                    keep_place(process, p, frozen.kept(*before), frozen.refill)
                })
            }
            ModTarget::Unity(target) => {
                let command = Command::Freeze {
                    target: self.ipc_target(target),
                    value: ipc_value(value, m.value_type),
                    keep_each: m.keep_each,
                    refill_below: m.refill_below,
                };
                // A plugin from before refills refuses the new field.
                let refill = m.refill_below.is_some();
                self.request(command).map(|_| ()).map_err(|e| {
                    if refill && (e == NOT_ACCEPTED || lock(&self.view).plugin_old) {
                        OLD_PLUGIN_REFILL.to_string()
                    } else {
                        e
                    }
                })
            }
            ModTarget::Memory(target) => {
                let location = target.location().map_err(|e| e.to_string())?;
                let bytes = memory_bytes(value, m.value_type)?;
                let refill = m.refill_below.and_then(|percent| {
                    Some(Refill {
                        number: memory_number(m.value_type)?,
                        below: as_number(value)? * percent / 100.0,
                    })
                });
                let memory = self.memory()?;
                match refill {
                    Some(refill) => memory.freezes.refill(
                        &m.id,
                        location,
                        bytes,
                        refill,
                        &memory.modules,
                        &memory.process,
                    ),
                    None => memory.freezes.freeze(
                        &m.id,
                        location,
                        bytes,
                        &memory.modules,
                        &memory.process,
                    ),
                }
                .map_err(|e| e.to_string())
            }
        }
    }

    fn unfreeze(&mut self, m: &Mod) -> Result<(), String> {
        match &m.target {
            ModTarget::Unity(_) if self.dotnet.is_some() => {
                let (process, dotnet) = self.dotnet().ok_or(NOT_OPEN)?;
                if let Some(frozen) = dotnet.freezes.remove(&m.id) {
                    put_back_dotnet(process, &dotnet.reader, &frozen);
                }
                Ok(())
            }
            ModTarget::Unity(_) if self.unreal.is_some() => {
                let (process, unreal) = self.unreal().ok_or(NOT_OPEN)?;
                if let Some(frozen) = unreal.freezes.remove(&m.id) {
                    put_back_freeze(process, &unreal.tables, &frozen);
                }
                Ok(())
            }
            ModTarget::Unity(target) => {
                let command = Command::Unfreeze {
                    target: self.ipc_target(target),
                };
                self.request(command).map(|_| ())
            }
            ModTarget::Memory(_) => {
                let memory = self.memory()?;
                memory
                    .freezes
                    .unfreeze(&m.id, &memory.modules, &memory.process)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
        }
    }

    fn write(&mut self, m: &Mod, value: ModValue) -> Result<(), String> {
        if m.id == crate::library::GAME_SPEED_ID
            && self.plugin.is_none()
            && self.speed_before.is_none()
        {
            self.speed_before = self.read(&m.target, m.value_type).ok().flatten();
        }
        match &m.target {
            ModTarget::Unity(target) if self.dotnet.is_some() => {
                let (process, dotnet) = self.dotnet().ok_or(NOT_OPEN)?;
                dotnet_places(process, dotnet, target)?
                    .iter()
                    .try_for_each(|p| write_place(process, p, value))
            }
            ModTarget::Unity(target) if self.unreal.is_some() => {
                let (process, unreal) = self.unreal().ok_or(NOT_OPEN)?;
                unreal_places(process, unreal, &target.class, &target.path)?
                    .iter()
                    .try_for_each(|p| write_place(process, p, value))
            }
            ModTarget::Unity(target) => {
                let command = Command::Set {
                    target: self.ipc_target(target),
                    value: ipc_value(value, m.value_type),
                };
                self.request(command).map(|_| ())
            }
            ModTarget::Memory(target) => {
                let location = target.location().map_err(|e| e.to_string())?;
                let bytes = memory_bytes(value, m.value_type)?;
                let memory = self.memory()?;
                location
                    .resolve(&memory.modules, &memory.process)
                    .and_then(|address| memory.process.write_bytes(address, &bytes))
                    .map_err(|e| e.to_string())
            }
        }
    }

    /// The value at a target. `Ok(None)` if it is not there right now.
    fn read(&mut self, target: &ModTarget, ty: ModValueType) -> Result<Option<ModValue>, String> {
        match target {
            ModTarget::Unity(target) if self.dotnet.is_some() => {
                let (process, dotnet) = self.dotnet().ok_or(NOT_OPEN)?;
                let places = dotnet_places(process, dotnet, target)?;
                Ok(places
                    .first()
                    .and_then(|p| unreal::read_value(process, p).ok()))
            }
            ModTarget::Unity(target) if self.unreal.is_some() => {
                let (process, unreal) = self.unreal().ok_or(NOT_OPEN)?;
                let places = unreal_places(process, unreal, &target.class, &target.path)?;
                Ok(places
                    .first()
                    .and_then(|p| unreal::read_value(process, p).ok()))
            }
            ModTarget::Unity(target) => {
                let command = Command::Get {
                    target: self.ipc_target(target),
                };
                match self.request(command)? {
                    ReplyBody::Value { value, .. } => Ok(Some(mod_value(value))),
                    _ => Ok(None),
                }
            }
            ModTarget::Memory(target) => {
                let location = target.location().map_err(|e| e.to_string())?;
                let size = memory_size(ty).ok_or("This value type is not for memory.")?;
                let memory = self.memory()?;
                let bytes = location
                    .resolve(&memory.modules, &memory.process)
                    .and_then(|address| memory.process.read_bytes(address, size))
                    .map_err(|e| e.to_string())?;
                Ok(decode_memory(&bytes, ty))
            }
        }
    }

    /// Looks for each cheat that is off in the game now and then: one found
    /// shows the game's value (Edit shows it), one not found after the
    /// grace time is marked missing. Games read by name from outside
    /// (.NET, RE Engine) are left out: looking there takes long.
    fn tick_probe(&mut self) {
        if self.last_probe.is_some_and(|t| t.elapsed() < PROBE) || self.dotnet.is_some() {
            return;
        }
        self.last_probe = Some(Instant::now());
        let active = lock(&self.view).active.clone();
        let mods: Vec<Mod> = self
            .entry
            .file
            .mods
            .iter()
            .filter(|m| !active.contains(&m.id))
            .cloned()
            .collect();
        let mut found = Vec::new();
        let mut missing = Vec::new();
        for m in mods {
            match self.read(&m.target, m.value_type) {
                Ok(Some(value)) => found.push((m.id.clone(), as_number(value))),
                _ => missing.push(m.id.clone()),
            }
        }
        let grace_over = self.connected_at.elapsed() >= PROBE_GRACE;
        let mut view = lock(&self.view);
        for (id, number) in found {
            view.missing.remove(&id);
            if let Some(n) = number {
                view.values.insert(id, n);
            }
        }
        if grace_over {
            view.missing.extend(missing);
        } else if self.last_probe.is_some() {
            // Look again right after the grace time.
            let wait = PROBE_GRACE.saturating_sub(self.connected_at.elapsed());
            self.last_probe = Instant::now()
                .checked_sub(PROBE.saturating_sub(wait))
                .or(self.last_probe);
        }
    }

    /// Shows each slider at the game's current value.
    fn read_sliders(&mut self) {
        let sliders: Vec<Mod> = self
            .entry
            .file
            .mods
            .iter()
            .filter(|m| m.kind == ModKind::Slider)
            .cloned()
            .collect();
        // An RE Engine game's objects come from the last look through its
        // heap, made on a thread of its own: sliders are read from it
        // without looking again, and read again after each new look.
        if let Some((process, dotnet)) = self.dotnet()
            && let NameReader::ReEngine(game) = &dotnet.reader
        {
            let values: Vec<(String, f64)> = sliders
                .iter()
                .filter_map(|m| {
                    let ModTarget::Unity(target) = &m.target else {
                        return None;
                    };
                    let places = game
                        .known_places(process, &target.class, &target.path)
                        .ok()?;
                    let value = unreal::read_value(process, places.first()?).ok()?;
                    Some((m.id.clone(), as_number(value)?))
                })
                .collect();
            let mut view = lock(&self.view);
            view.values.extend(values);
            return;
        }
        for m in sliders {
            if let Ok(Some(number)) = self
                .read(&m.target, m.value_type)
                .map(|v| v.and_then(as_number))
            {
                lock(&self.view).values.insert(m.id.clone(), number);
            }
        }
    }

    fn tick_memory(&mut self) {
        let Some(memory) = &self.memory else {
            return;
        };
        if memory.freezes.is_empty() {
            return;
        }
        let problem = memory
            .freezes
            .tick(&memory.modules, &memory.process)
            .into_iter()
            .next()
            .map(|p| format!("Paused: {}", p.error));
        let mut view = lock(&self.view);
        if view.notice != problem {
            view.notice = problem;
        }
    }

    /// Takes in a new look through an RE Engine game's heap: places looked
    /// up before come from it again, each freeze also keeps the objects that
    /// came since the look it started with (a weapon picked up), and the
    /// sliders are read.
    fn tick_looks(&mut self) {
        let Some((process, dotnet)) = self.dotnet() else {
            return;
        };
        let NameReader::ReEngine(game) = &dotnet.reader else {
            return;
        };
        let looks = game.looks();
        if looks == dotnet.seen_looks {
            return;
        }
        dotnet.seen_looks = looks;
        dotnet.places.clear();
        for frozen in dotnet.freezes.values_mut() {
            let Ok(found) = game.known_places(process, &frozen.class, &frozen.path) else {
                continue;
            };
            for place in found {
                if frozen
                    .originals
                    .iter()
                    .any(|(p, _)| p.address == place.address)
                {
                    continue;
                }
                // The value it had before the freeze is not known; keep what
                // is there now to put back.
                if let Ok(before) = unreal::read_value(process, &place) {
                    frozen.originals.push((place, before));
                    let _ = keep_place(process, &place, frozen.kept(before), frozen.refill);
                }
            }
        }
        self.read_sliders();
    }

    /// Writes every frozen .NET value again. A place whose object moved or
    /// went away is dropped, and the freeze looks for its objects again now
    /// and then.
    fn tick_dotnet(&mut self) {
        let pid = self.pid;
        let Some((process, dotnet)) = self.dotnet() else {
            return;
        };
        if dotnet.freezes.is_empty() {
            show_waiting(&self.view, BTreeSet::new());
            return;
        }
        let Dotnet {
            reader,
            places,
            freezes,
            last_lookup,
            lookup_took,
            turn,
            ..
        } = dotnet;
        let mut missing = false;
        for frozen in freezes.values_mut() {
            frozen
                .originals
                .retain(|(place, _)| reader.still_there(process, place));
            for (place, before) in &frozen.originals {
                let _ = keep_place(process, place, frozen.kept(*before), frozen.refill);
            }
            missing |= frozen.originals.is_empty();
        }
        if missing {
            if let NameReader::ReEngine(game) = reader {
                // The objects come with the next look through the heap, made
                // on a thread of its own and taken in by `tick_looks`. Looks
                // are spaced by how long they take, so the game keeps most of
                // the computer while it waits (on a loading screen).
                let rest = game
                    .last_look_took()
                    .map_or(LOOK_AGAIN, |took| (took * 3).max(LOOK_AGAIN));
                if game.last_look_age().is_none_or(|age| age >= rest) {
                    look_in_background(game, pid, Pace::Background);
                }
            } else if last_lookup
                .is_none_or(|at| at.elapsed() >= DOTNET_LOOKUP.max(*lookup_took * 3))
            {
                // One waiting freeze a turn, as each lookup can read the
                // whole heap and clicks wait for it.
                let waiting: Vec<String> = freezes
                    .iter()
                    .filter(|(_, f)| f.originals.is_empty())
                    .map(|(id, _)| id.clone())
                    .collect();
                let started = Instant::now();
                if let Some(frozen) = freezes.get_mut(&waiting[*turn % waiting.len()])
                    && let Ok(found) =
                        reader.places(process, &frozen.class, &frozen.path, frozen.is_static)
                {
                    for place in &found {
                        // The value it had before is not known any more; keep
                        // what is there now to put back.
                        if let Ok(before) = unreal::read_value(process, place) {
                            frozen.originals.push((*place, before));
                            let _ = keep_place(process, place, frozen.kept(before), frozen.refill);
                        }
                    }
                    places.insert(
                        (frozen.class.clone(), frozen.path.clone(), frozen.is_static),
                        found,
                    );
                }
                *turn = turn.wrapping_add(1);
                *lookup_took = started.elapsed();
                *last_lookup = Some(Instant::now());
            }
        }
        let waiting = freezes
            .iter()
            .filter(|(_, f)| f.originals.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        show_waiting(&self.view, waiting);
    }

    /// Writes every frozen Unreal value again. Objects that went away (a new
    /// level) are dropped, and their freeze looks for the new ones now and
    /// then; the lookup reads every object, so it is not done every tick.
    fn tick_unreal(&mut self) {
        let Some((process, unreal)) = self.unreal() else {
            return;
        };
        if unreal.freezes.is_empty() {
            show_waiting(&self.view, BTreeSet::new());
            return;
        }
        let Unreal {
            tables,
            places,
            freezes,
            last_lookup,
            ..
        } = unreal;
        let mut missing = false;
        for frozen in freezes.values_mut() {
            frozen
                .originals
                .retain(|(place, _)| tables.still_there(process, place));
            for (place, before) in &frozen.originals {
                if let Some(place) = fresh(process, tables, place, &frozen.path) {
                    let _ = keep_place(process, &place, frozen.kept(*before), frozen.refill);
                }
            }
            missing |= frozen.originals.is_empty();
        }
        let due = last_lookup.is_none_or(|at| at.elapsed() >= UNREAL_LOOKUP);
        if missing && due {
            if let Ok(mut snapshot) = tables.snapshot(process) {
                for frozen in freezes.values_mut().filter(|f| f.originals.is_empty()) {
                    let Ok(found) =
                        look_up(process, tables, &mut snapshot, &frozen.class, &frozen.path)
                    else {
                        continue;
                    };
                    for place in &found {
                        if let Ok(before) = unreal::read_value(process, place) {
                            frozen.originals.push((*place, before));
                            let _ = keep_place(process, place, frozen.kept(before), frozen.refill);
                        }
                    }
                    places.insert((frozen.class.clone(), frozen.path.clone()), found);
                }
            }
            *last_lookup = Some(Instant::now());
        }
        let waiting = freezes
            .iter()
            .filter(|(_, f)| f.originals.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        show_waiting(&self.view, waiting);
    }

    /// Switches off every cheat that is on. Each one is tried, also after
    /// one fails; the errors are joined.
    /// The value a one-time change is about to replace. While the same
    /// cheat keeps changing (a slider dragged), Undo keeps the value from
    /// before the first of those changes.
    fn value_before(&mut self, m: &Mod) -> Option<ModValue> {
        if let Some((id, value, at)) = &self.undo
            && id == &m.id
            && at.elapsed() <= UNDO_TOGETHER
        {
            return Some(*value);
        }
        self.read(&m.target, m.value_type).ok().flatten()
    }

    fn remember_undo(&mut self, m: &Mod, before: Option<ModValue>) {
        let Some(before) = before else {
            return;
        };
        self.undo = Some((m.id.clone(), before, Instant::now()));
        lock(&self.view).undo = Some(UndoView {
            mod_id: m.id.clone(),
            name: m.name.clone(),
            before: value_text(before),
        });
    }

    /// Writes back the value from before the last one-time change.
    fn undo(&mut self) -> Result<String, String> {
        let (id, before, _) = self.undo.take().ok_or("There is nothing to undo.")?;
        lock(&self.view).undo = None;
        let m = self.find_mod(&id)?;
        self.write(&m, before)?;
        if m.kind == ModKind::Slider
            && let Some(number) = as_number(before)
        {
            lock(&self.view).values.insert(m.id.clone(), number);
        }
        crate::applog::line(&format!(
            "{} {id}: undone, back to {}",
            self.entry.id,
            value_text(before)
        ));
        Ok(m.name.clone())
    }

    /// Gain cheats: when the game raised a value since the last look, adds
    /// the rise again (`value - 1` times), so money comes in twice as fast.
    fn tick_gains(&mut self) {
        if self.gains.is_empty()
            || self
                .last_gain_look
                .is_some_and(|at| at.elapsed() < GAIN_EVERY)
        {
            return;
        }
        self.last_gain_look = Some(Instant::now());
        let ids: Vec<String> = self.gains.keys().cloned().collect();
        for id in ids {
            let Ok(m) = self.find_mod(&id) else {
                self.gains.remove(&id);
                continue;
            };
            let now = self
                .read(&m.target, m.value_type)
                .ok()
                .flatten()
                .and_then(as_number);
            let before = self.gains.get(&id).copied().flatten();
            let (Some(now), Some(before)) = (now, before) else {
                self.gains.insert(id, now);
                continue;
            };
            let rise = now - before;
            let times = m.value.and_then(as_number).unwrap_or(1.0);
            if rise <= 0.0 || times <= 1.0 || loaded_not_earned(before, rise) {
                self.gains.insert(id, Some(now));
                continue;
            }
            let more = number_value(now + rise * (times - 1.0), m.value_type);
            match self.write(&m, more) {
                Ok(()) => {
                    self.gains.insert(id, as_number(more));
                }
                Err(e) => {
                    self.gains.insert(id, Some(now));
                    crate::applog::line(&format!(
                        "{} {}: gain not added: {e}",
                        self.entry.id, m.id
                    ));
                }
            }
        }
    }

    fn all_off(&mut self) -> Result<(), String> {
        let ids: Vec<String> = lock(&self.view).active.iter().cloned().collect();
        let mut errors = Vec::new();
        for id in ids {
            if let Err(e) = self.handle(&id, Action::Off) {
                errors.push(format!("{id}: {e}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    fn poll_hotkeys(&mut self) {
        let all_off = crate::win::key_down(VK_END)
            && crate::win::key_down(VK_CONTROL)
            && crate::win::key_down(VK_SHIFT);
        if all_off && !self.all_off_was_down {
            let had = !lock(&self.view).active.is_empty();
            let result = self.all_off();
            if had {
                crate::win::hotkey_beep(false);
            }
            if had {
                lock(&self.view).notice = Some(match result {
                    Ok(()) => "All cheats are off (Ctrl+Shift+End).".to_string(),
                    Err(e) => format!("Some cheats did not switch off: {e}"),
                });
            }
        }
        self.all_off_was_down = all_off;
        let keys: Vec<Hotkey> = self.hotkeys.iter().map(|s| s.hotkey).collect();
        let raw: Vec<bool> = keys.iter().map(chord_down).collect();
        let down = resolve_chords(&keys, &raw);
        let mut pressed = Vec::new();
        let mut released = Vec::new();
        for (state, down) in self.hotkeys.iter_mut().zip(down) {
            if down && !state.was_down {
                pressed.push((state.mod_id.clone(), state.role));
            } else if !down && state.was_down && state.role == KeyRole::Hold {
                released.push(state.mod_id.clone());
            }
            state.was_down = down;
        }
        for id in released {
            self.hold_up(&id);
        }
        for (id, role) in pressed {
            let Ok(m) = self.find_mod(&id) else {
                continue;
            };
            if role == KeyRole::Hold {
                self.hold_down(&m);
                continue;
            }
            let up = role == KeyRole::Press;
            let action = match m.kind {
                ModKind::Freeze | ModKind::Toggle | ModKind::Gain => {
                    if lock(&self.view).active.contains(&id) {
                        Action::Off
                    } else {
                        Action::On
                    }
                }
                ModKind::Set | ModKind::Add | ModKind::Multiply => Action::Apply(None),
                ModKind::Slider => {
                    // From the value last read or written, else the middle.
                    let now = lock(&self.view)
                        .values
                        .get(&id)
                        .copied()
                        .or_else(|| match m.value {
                            Some(ModValue::Int(n)) => Some(n as f64),
                            Some(ModValue::Float(n)) => Some(n),
                            _ => Some((m.min.unwrap_or(0.0) + m.max.unwrap_or(0.0)) / 2.0),
                        });
                    let step = if up {
                        m.slider_step()
                    } else {
                        -m.slider_step()
                    };
                    Action::Apply(now.map(|n| n + step))
                }
            };
            match self.handle(&id, action) {
                Ok(()) => {
                    crate::win::hotkey_beep(action != Action::Off);
                    note_key(&self.view, &id, if up { "press" } else { "down" });
                }
                Err(e) => lock(&self.view).notice = Some(format!("{}: {e}", m.name)),
            }
        }
    }

    /// A key to hold went down: an on/off cheat goes on (if it was off), a
    /// slider goes to its hold value. What was there before comes back
    /// when the key is let go.
    fn hold_down(&mut self, m: &Mod) {
        let result = match m.kind {
            ModKind::Freeze | ModKind::Toggle | ModKind::Gain => {
                if lock(&self.view).active.contains(&m.id) {
                    return;
                }
                self.handle_now(&m.id, Action::On)
                    .map(|()| Held::SwitchedOn)
            }
            ModKind::Slider => {
                let Some(hold) = m.hold_value else {
                    return;
                };
                let known = lock(&self.view).values.get(&m.id).copied();
                let before = known.or_else(|| {
                    self.read(&m.target, m.value_type)
                        .ok()
                        .flatten()
                        .and_then(as_number)
                });
                self.write_slider(m, hold).map(|()| Held::Slider(before))
            }
            _ => return,
        };
        match result {
            Ok(held) => {
                self.held.insert(m.id.clone(), held);
                note_key(&self.view, &m.id, "hold");
            }
            Err(e) => lock(&self.view).notice = Some(format!("{}: {e}", m.name)),
        }
    }

    /// A key to hold was let go: put back what [`Self::hold_down`] changed.
    fn hold_up(&mut self, id: &str) {
        let Some(held) = self.held.remove(id) else {
            return;
        };
        let Ok(m) = self.find_mod(id) else {
            return;
        };
        let result = match held {
            Held::SwitchedOn => self.handle_now(id, Action::Off),
            Held::Slider(Some(before)) => self.write_slider(&m, before),
            Held::Slider(None) => Ok(()),
        };
        if let Err(e) = result {
            lock(&self.view).notice = Some(format!("{}: {e}", m.name));
        }
    }

    /// Writes a slider's value within its range, without making it a
    /// change for Undo (a key held for slow motion).
    fn write_slider(&mut self, m: &Mod, number: f64) -> Result<(), String> {
        let mut number = number;
        if let Some(min) = m.min {
            number = number.max(min);
        }
        if let Some(max) = m.max {
            number = number.min(max);
        }
        self.write(m, number_value(number, m.value_type))?;
        lock(&self.view).values.insert(m.id.clone(), number);
        Ok(())
    }

    /// Opens the game's memory for a guided search, also in games Zazam
    /// otherwise reaches through the plugin.
    fn open_memory(&mut self) -> Result<&mut Memory, String> {
        if self.memory.is_none() {
            let process = Process::open(self.pid, Access::ReadWrite).map_err(|e| e.to_string())?;
            let modules = process::modules(self.pid).map_err(|e| e.to_string())?;
            self.memory = Some(Memory {
                process,
                modules,
                freezes: FreezeList::new(),
            });
        }
        self.memory()
    }

    fn guided_cmd(&mut self, cmd: GuidedCmd) -> Result<(), String> {
        match cmd {
            GuidedCmd::Open(id) => {
                let guide = value_names::taxonomy()
                    .guide(&id)
                    .ok_or("Zazam has no such search.")?
                    .clone();
                self.guided = Some(Guided {
                    guide,
                    search: None,
                    hits: Vec::new(),
                    error: None,
                    key_was_down: true,
                    last_hits: Instant::now(),
                });
                Ok(())
            }
            GuidedCmd::Start(number) => self.guided_round(None, number),
            GuidedCmd::Next(answer) => self.guided_round(Some(answer), None),
            GuidedCmd::Use {
                address,
                value_type,
                value,
                freeze,
            } => self.use_found(address, &value_type, value, freeze),
            GuidedCmd::Release(address) => {
                if let Some(kept) = self.kept.remove(&address)
                    && kept.frozen
                    && let Some(memory) = &mut self.memory
                {
                    let _ = memory.freezes.unfreeze(
                        &kept_id(address),
                        &memory.modules,
                        &memory.process,
                    );
                }
                Ok(())
            }
            GuidedCmd::Close => {
                self.guided = None;
                Ok(())
            }
        }
    }

    /// The first search (`answer` is `None`) or one more round.
    fn guided_round(
        &mut self,
        answer: Option<Answer>,
        number: Option<String>,
    ) -> Result<(), String> {
        self.open_memory()?;
        let (Some(memory), Some(state)) = (&self.memory, &mut self.guided) else {
            return Err("Pick what to find first.".into());
        };
        let result = match (answer, &mut state.search) {
            (Some(answer), Some(search)) => search.next(&memory.process, &answer),
            _ => GuidedSearch::start(&memory.process, &state.guide, number.as_deref())
                .map(|search| state.search = Some(search)),
        };
        state.error = result.as_ref().err().map(ToString::to_string);
        state.hits = state
            .search
            .as_ref()
            .map(|s| s.hits(&memory.process, guided::FEW))
            .unwrap_or_default();
        state.last_hits = Instant::now();
        state.key_was_down = true;
        result.map_err(|e| e.to_string())
    }

    /// Keeps a found place at `value`, or writes it once.
    fn use_found(
        &mut self,
        address: usize,
        value_type: &str,
        value: f64,
        freeze: bool,
    ) -> Result<(), String> {
        let ty = guided::hit_type(value_type).map_err(|e| e.to_string())?;
        let text = match ty {
            ValueType::F32 | ValueType::F64 => value.to_string(),
            _ => format!("{}", value.round() as i64),
        };
        let bytes = ty.encode(&text).map_err(|e| e.to_string())?;
        let (label, kind) = self
            .guided
            .as_ref()
            .map(|g| (g.guide.label.clone(), g.guide.kind.clone()))
            .or_else(|| {
                self.kept
                    .get(&address)
                    .map(|k| (k.label.clone(), k.kind.clone()))
            })
            .unwrap_or_else(|| ("Found by playing".into(), "other".into()));
        let memory = self.open_memory()?;
        if freeze {
            memory
                .freezes
                .freeze(
                    &kept_id(address),
                    Location::Address(address),
                    bytes,
                    &memory.modules,
                    &memory.process,
                )
                .map_err(|e| e.to_string())?;
        } else {
            let _ = memory
                .freezes
                .unfreeze(&kept_id(address), &memory.modules, &memory.process);
            memory
                .process
                .write_bytes(address, &bytes)
                .map_err(|e| e.to_string())?;
        }
        let module_offset = memory
            .modules
            .iter()
            .find(|m| address >= m.base && address < m.base + m.size)
            .map(|m| (m.name.clone(), address - m.base));
        self.kept.insert(
            address,
            Kept {
                address,
                value_type: value_type.to_string(),
                value,
                frozen: freeze,
                label,
                kind,
                module_offset,
            },
        );
        Ok(())
    }

    /// The Next key answers a step that needs no number, and the values
    /// of the places left are read again now and then.
    fn tick_guided(&mut self) {
        let Some(state) = &mut self.guided else {
            return;
        };
        let down = crate::win::key_down(NEXT_KEY);
        let pressed = down && !state.key_was_down;
        state.key_was_down = down;
        let expect = match &state.search {
            Some(search) => search.step().expect,
            None if state.guide.start == Start::Unknown => Expect::Same,
            None => Expect::Number,
        };
        if pressed && expect != Expect::Number {
            let answer = match (&state.search, expect) {
                (None, _) => None,
                (_, Expect::Up) => Some(Answer::Up),
                (_, Expect::Down) => Some(Answer::Down),
                (_, Expect::Changed) => Some(Answer::Changed),
                _ => Some(Answer::Same),
            };
            let _ = self.guided_round(answer, None);
            self.show_guided();
            return;
        }
        if state.last_hits.elapsed() >= HITS_EVERY
            && !state.hits.is_empty()
            && let (Some(memory), Some(search)) = (&self.memory, &state.search)
        {
            state.hits = search.hits(&memory.process, guided::FEW);
            state.last_hits = Instant::now();
            self.show_guided();
        }
    }

    /// Puts the guided search and kept values in the view.
    fn show_guided(&mut self) {
        let shown = self.guided.as_ref().map(|state| {
            let (say, expect) = match &state.search {
                Some(search) => (search.step().say.clone(), search.step().expect),
                None => (
                    state.guide.first.clone(),
                    if state.guide.start == Start::Number {
                        Expect::Number
                    } else {
                        Expect::Same
                    },
                ),
            };
            GuidedView {
                guide_id: state.guide.id.clone(),
                label: state.guide.label.clone(),
                kind: state.guide.kind.clone(),
                say,
                expect,
                starting: state.search.is_none(),
                start: state.guide.start,
                use_as: state.guide.use_as,
                tip: state.guide.tip.clone(),
                candidates: state.search.as_ref().map_or(0, GuidedSearch::candidates),
                rounds: state.search.as_ref().map_or(0, GuidedSearch::rounds),
                hits: state.hits.clone(),
                error: state.error.clone(),
                next_key: NEXT_KEY_NAME,
            }
        });
        let kept = self.kept.values().cloned().collect();
        let mut view = lock(&self.view);
        view.guided = shown;
        view.kept = kept;
    }

    /// `Some(reason)` when the session cannot go on.
    fn check_alive(&mut self) -> Option<String> {
        let exe = &self.entry.file.game.exe;
        match process::resolve(&self.pid.to_string()) {
            Ok(info) if info.name.eq_ignore_ascii_case(exe) => {}
            _ => return Some("The game has closed.".into()),
        }
        if let Some(connection) = &mut self.plugin
            && connection.request(Command::Status).is_err()
        {
            return Some("The Zazam plugin in the game stopped answering.".into());
        }
        if let Some(memory) = &mut self.memory
            && let Ok(fresh) = process::modules(self.pid)
        {
            // A DLL that loads late can hold a pointer path's start.
            memory.modules = fresh;
        }
        None
    }

    /// Switches every cheat off while the game is in an online match,
    /// unless the mod file allows cheats for the host and this player hosts.
    fn check_online(&mut self) {
        let Some(mp) = self.entry.file.multiplayer.clone() else {
            return;
        };
        // A co-op game: cheats stay on with friends, whoever hosts.
        if mp.mode == MultiplayerMode::Coop {
            return;
        }
        let Some(check) = mp.in_multiplayer_check else {
            return;
        };
        // A value that cannot be read (a loading screen) changes nothing.
        let Ok(in_match) = self.check_matches(&check) else {
            return;
        };
        // A host check that cannot be read counts as someone else hosting.
        let hosting = in_match
            && mp.mode == MultiplayerMode::HostOnly
            && mp
                .host_check
                .as_ref()
                .is_some_and(|host| self.check_matches(host).unwrap_or(false));
        let online = in_match && !hosting;
        let notice = if mp.mode == MultiplayerMode::HostOnly {
            NOT_HOST
        } else {
            ONLINE
        };
        let was_online = lock(&self.view).online;
        if online && !was_online {
            let active: Vec<String> = lock(&self.view).active.iter().cloned().collect();
            let mut still_on = Vec::new();
            for id in active {
                if let Ok(m) = self.find_mod(&id) {
                    if m.local_only {
                        still_on.push(id);
                    } else {
                        let _ = self.unfreeze(&m);
                    }
                }
            }
            let mut view = lock(&self.view);
            view.active = still_on.into_iter().collect();
            view.online = true;
            view.notice = Some(notice.into());
        } else if !online && was_online {
            let mut view = lock(&self.view);
            view.online = false;
            view.notice = None;
        }
    }

    fn check_matches(&mut self, check: &Check) -> Result<bool, String> {
        let value = self
            .read(&check.target, check.value_type)?
            .ok_or("The value is not there right now.")?;
        Ok(same_value(value, check.equals) != check.not)
    }

    /// Puts every changed value back before the session ends.
    fn put_back(&mut self) {
        if let Some(before) = self.speed_before.take()
            && let Ok(m) = self.find_mod(crate::library::GAME_SPEED_ID)
        {
            let _ = self.write(&m, before);
        }
        let active: Vec<String> = lock(&self.view).active.iter().cloned().collect();
        if let Some(mut connection) = self.plugin.take() {
            for id in &active {
                if let Some(ModTarget::Unity(target)) = self
                    .entry
                    .file
                    .mods
                    .iter()
                    .find(|m| &m.id == id)
                    .map(|m| m.target.clone())
                {
                    let _ = connection.request(Command::Unfreeze {
                        target: self.ipc_target(&target),
                    });
                }
            }
            // Closing the connection makes the plugin put back what set wrote.
            connection.close();
        }
        if let Some((process, dotnet)) = self.dotnet() {
            for frozen in std::mem::take(&mut dotnet.freezes).values() {
                put_back_dotnet(process, &dotnet.reader, frozen);
            }
        }
        if let Some((process, unreal)) = self.unreal() {
            for frozen in std::mem::take(&mut unreal.freezes).values() {
                put_back_freeze(process, &unreal.tables, frozen);
            }
        }
        if let Some(memory) = &mut self.memory {
            let _ = memory
                .freezes
                .unfreeze_all(&memory.modules, &memory.process);
        }
        lock(&self.view).active.clear();
    }
}

/// The places of `class` and `path` in an Unreal game. The last places are
/// used again while their objects are alive, because finding them reads
/// every object of the game.
fn unreal_places(
    process: &Process,
    unreal: &mut Unreal,
    class: &str,
    path: &str,
) -> Result<Vec<Place>, String> {
    let key = (class.to_string(), path.to_string());
    if let Some(places) = unreal.places.get(&key)
        && !places.is_empty()
        && places.iter().all(|p| unreal.tables.still_there(process, p))
    {
        let current: Vec<Place> = places
            .iter()
            .filter_map(|p| fresh(process, &unreal.tables, p, path))
            .collect();
        if !current.is_empty() {
            return Ok(current);
        }
    }
    // Reading every object takes seconds, so a fresh list is used again
    // (connecting looks up the sliders and the online check one after another).
    if !unreal
        .snapshot
        .as_ref()
        .is_some_and(|(at, _)| at.elapsed() < SNAPSHOT_REUSE)
    {
        let snapshot = unreal.tables.snapshot(process).map_err(|e| e.to_string())?;
        unreal.snapshot = Some((Instant::now(), snapshot));
    }
    let Unreal {
        tables, snapshot, ..
    } = unreal;
    let (_, snapshot) = snapshot.as_mut().ok_or(NOT_OPEN)?;
    let places = look_up(process, tables, snapshot, class, path)?;
    unreal.places.insert(key, places.clone());
    Ok(places)
}

/// A value found by name in a game read from outside, as Find values lists it.
fn candidate_found(c: Candidate) -> Found {
    Found {
        value_type: match c.value_kind {
            Kind::Bool { .. } => FoundType::Bool,
            Kind::F32 | Kind::F64 => FoundType::Float,
            _ => FoundType::Int,
        },
        value: c.value.map(plain_value),
        class: c.class,
        path: c.path,
        scope: Scope::All,
        kind: c.kind,
        count: u32::try_from(c.count).unwrap_or(u32::MAX),
        score: c.score,
        max: c.max,
        label: c.label,
    }
}

/// The places of a cheat in a .NET game. The last places are used again
/// while their objects have not moved.
fn dotnet_places(
    process: &Process,
    dotnet: &mut Dotnet,
    target: &UnityTarget,
) -> Result<Vec<Place>, String> {
    let is_static = target.scope == ModScope::Static;
    let key = (target.class.clone(), target.path.clone(), is_static);
    let places = match dotnet.places.get(&key) {
        Some(places)
            if !places.is_empty()
                && places.iter().all(|p| dotnet.reader.still_there(process, p)) =>
        {
            places.clone()
        }
        _ => {
            let places = dotnet
                .reader
                .places(process, &target.class, &target.path, is_static)?;
            dotnet.places.insert(key, places.clone());
            places
        }
    };
    if let NameReader::ReEngine(game) = &dotnet.reader
        && game.last_look_age().is_some_and(|age| age >= LOOK_FRESH)
    {
        look_in_background(game, process.pid(), Pace::Background);
    }
    Ok(places)
}

/// Looks through an RE Engine game's heap on a thread of its own, with its
/// own handle to the game, so the session keeps writing frozen values and
/// answering clicks meanwhile; `tick_looks` takes in what it found. Does
/// nothing while a look runs.
fn look_in_background(game: &Arc<ReGame>, pid: u32, pace: Pace) {
    if game.is_looking() {
        return;
    }
    let game = Arc::clone(game);
    let _ = thread::Builder::new()
        .name("zazam-look".into())
        .spawn(move || {
            if let Ok(process) = Process::open(pid, Access::Read) {
                let _ = game.refresh(&process, pace);
            }
        });
}

/// Puts back the values a .NET freeze changed, where the objects still are.
fn put_back_dotnet(process: &Process, reader: &NameReader, frozen: &DotnetFreeze) {
    if frozen.refill.is_some() {
        // The game moved the value itself; the one from before is stale.
        return;
    }
    for (place, before) in &frozen.originals {
        if reader.still_there(process, place) {
            let _ = write_place(process, place, *before);
        }
    }
}

/// Every live object of `class` (or a class extending it) and where `path` is in it.
fn look_up(
    process: &Process,
    tables: &Tables,
    snapshot: &mut unreal::Snapshot,
    class: &str,
    path: &str,
) -> Result<Vec<Place>, String> {
    let class_address = snapshot.find_class(process, class).ok_or_else(|| {
        format!("The game has no class called {class}. The cheat may need an update for this version of the game.")
    })?;
    let mut places = Vec::new();
    let mut problem = None;
    for object in snapshot.instances_of(process, class_address) {
        match tables.resolve(process, object, path) {
            Ok(place) => places.push(place),
            Err(e) => problem = problem.or(Some(e.to_string())),
        }
    }
    if places.is_empty() {
        return Err(problem.unwrap_or_else(|| NOTHING_NOW.into()));
    }
    Ok(places)
}

/// The mod file with each cheat's team target in place of its own target
/// when `team` is on.
fn with_team(base: &Entry, team: bool) -> Entry {
    let mut entry = base.clone();
    if team {
        for m in &mut entry.file.mods {
            if let Some(target) = m.team_target.clone() {
                m.target = target;
            }
        }
    }
    entry
}

/// Writes `value` at an Unreal place; a bool changes only its own bits.
/// The freeze id of a value kept from a guided search.
fn kept_id(address: usize) -> String {
    format!("guided:{address:x}")
}

fn write_place(process: &Process, place: &Place, value: ModValue) -> Result<(), String> {
    let current = match place.kind {
        Kind::Bool { .. } => process
            .read_bytes(place.address, 1)
            .map_err(|e| e.to_string())?
            .first()
            .copied()
            .unwrap_or(0),
        _ => 0,
    };
    process
        .write_bytes(place.address, &unreal::encode(place.kind, value, current))
        .map_err(|e| e.to_string())
}

/// Writes what a freeze keeps at a place: every time, or with a refill
/// only when the value there has dropped below the percent of it.
fn keep_place(
    process: &Process,
    place: &Place,
    kept: ModValue,
    refill: Option<f64>,
) -> Result<(), String> {
    if let Some(percent) = refill {
        let now = unreal::read_value(process, place).map_err(|e| e.to_string())?;
        if !needs_refill(now, kept, percent) {
            return Ok(());
        }
    }
    write_place(process, place, kept)
}

/// True when `now` has dropped below `percent` of the value it is kept at.
fn needs_refill(now: ModValue, kept: ModValue, percent: f64) -> bool {
    match (as_number(now), as_number(kept)) {
        (Some(now), Some(kept)) => now < kept * percent / 100.0,
        _ => false,
    }
}

/// Puts back the values a freeze changed, on the objects that still exist.
fn put_back_freeze(process: &Process, tables: &Tables, frozen: &UnrealFreeze) {
    if frozen.refill.is_some() {
        // The game moved the value itself; the one from before is stale.
        return;
    }
    for (place, before) in &frozen.originals {
        if tables.still_there(process, place)
            && let Some(place) = fresh(process, tables, place, &frozen.path)
        {
            let _ = write_place(process, &place, *before);
        }
    }
}

/// `place` as it is now. A map entry (`Resources[key]`) moves when the map
/// grows, and writing to the old address would corrupt the game's memory,
/// so such a path is followed again from its object every time.
fn fresh(process: &Process, tables: &Tables, place: &Place, path: &str) -> Option<Place> {
    if path.contains('[') {
        tables.resolve(process, place.object, path).ok()
    } else {
        Some(*place)
    }
}

const VK_END: u32 = 0x23;
const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;

fn as_number(value: ModValue) -> Option<f64> {
    match value {
        ModValue::Bool(_) => None,
        ModValue::Int(i) => Some(i as f64),
        ModValue::Float(f) => Some(f),
    }
}

/// A slider or sum as the mod's value type wants it.
fn number_value(number: f64, ty: ModValueType) -> ModValue {
    match ty {
        ModValueType::Bool => ModValue::Bool(number != 0.0),
        ModValueType::Float | ModValueType::F32 | ModValueType::F64 => ModValue::Float(number),
        ModValueType::Int | ModValueType::U8 | ModValueType::I32 | ModValueType::I64 => {
            ModValue::Int(number.round() as i64)
        }
    }
}

/// A value as the window shows it: whole numbers without decimals.
fn value_text(value: ModValue) -> String {
    match value {
        ModValue::Bool(b) => if b { "on" } else { "off" }.to_string(),
        ModValue::Int(i) => i.to_string(),
        ModValue::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
        ModValue::Float(f) => format!("{:.3}", f)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string(),
    }
}

fn same_value(a: ModValue, b: ModValue) -> bool {
    match (a, b) {
        (ModValue::Bool(x), ModValue::Bool(y)) => x == y,
        _ => match (as_number(a), as_number(b)) {
            (Some(x), Some(y)) => (x - y).abs() < 1e-9,
            _ => false,
        },
    }
}

fn plain_value(value: ModValue) -> Value {
    match value {
        ModValue::Bool(b) => Value::Bool(b),
        ModValue::Int(i) => Value::Int(i),
        ModValue::Float(f) => Value::Float(f),
    }
}

fn mod_value(value: Value) -> ModValue {
    match value {
        Value::Bool(b) => ModValue::Bool(b),
        Value::Int(i) => ModValue::Int(i),
        Value::Float(f) => ModValue::Float(f),
    }
}

/// A mod's value for the plugin, in the form its value type says.
fn ipc_value(value: ModValue, ty: ModValueType) -> Value {
    match (ty, value) {
        (ModValueType::Bool, ModValue::Bool(b)) => Value::Bool(b),
        (ModValueType::Bool, other) => Value::Bool(as_number(other).is_some_and(|n| n != 0.0)),
        (_, ModValue::Bool(b)) => Value::Int(i64::from(b)),
        (ModValueType::Float | ModValueType::F32 | ModValueType::F64, other) => {
            Value::Float(as_number(other).unwrap_or_default())
        }
        (_, other) => Value::Int(as_number(other).unwrap_or_default().round() as i64),
    }
}

/// How a refill reads a memory value of this type, or `None` for a bool.
fn memory_number(ty: ModValueType) -> Option<Number> {
    match ty {
        ModValueType::U8 => Some(Number::U8),
        ModValueType::I32 => Some(Number::I32),
        ModValueType::I64 => Some(Number::I64),
        ModValueType::F32 => Some(Number::F32),
        ModValueType::F64 => Some(Number::F64),
        ModValueType::Bool | ModValueType::Int | ModValueType::Float => None,
    }
}

fn memory_size(ty: ModValueType) -> Option<usize> {
    match ty {
        ModValueType::Bool | ModValueType::U8 => Some(1),
        ModValueType::I32 | ModValueType::F32 => Some(4),
        ModValueType::I64 | ModValueType::F64 => Some(8),
        ModValueType::Int | ModValueType::Float => None,
    }
}

/// A mod's value as the bytes to write into memory (little-endian).
fn memory_bytes(value: ModValue, ty: ModValueType) -> Result<Vec<u8>, String> {
    let number = match value {
        ModValue::Bool(b) => f64::from(u8::from(b)),
        other => as_number(other).unwrap_or_default(),
    };
    let int = number.round();
    Ok(match ty {
        ModValueType::Bool => vec![u8::from(number != 0.0)],
        ModValueType::U8 => vec![int.clamp(0.0, 255.0) as u8],
        ModValueType::I32 => (int.clamp(i32::MIN as f64, i32::MAX as f64) as i32)
            .to_le_bytes()
            .to_vec(),
        ModValueType::I64 => (int as i64).to_le_bytes().to_vec(),
        ModValueType::F32 => (number as f32).to_le_bytes().to_vec(),
        ModValueType::F64 => number.to_le_bytes().to_vec(),
        ModValueType::Int | ModValueType::Float => {
            return Err("Memory cheats need a sized value type like i32 or f32.".into());
        }
    })
}

fn decode_memory(bytes: &[u8], ty: ModValueType) -> Option<ModValue> {
    Some(match ty {
        ModValueType::Bool => ModValue::Bool(*bytes.first()? != 0),
        ModValueType::U8 => ModValue::Int(i64::from(*bytes.first()?)),
        ModValueType::I32 => ModValue::Int(i64::from(i32::from_le_bytes(bytes.try_into().ok()?))),
        ModValueType::I64 => ModValue::Int(i64::from_le_bytes(bytes.try_into().ok()?)),
        ModValueType::F32 => ModValue::Float(f64::from(f32::from_le_bytes(bytes.try_into().ok()?))),
        ModValueType::F64 => ModValue::Float(f64::from_le_bytes(bytes.try_into().ok()?)),
        ModValueType::Int | ModValueType::Float => return None,
    })
}

fn ipc_text(error: &IpcError) -> String {
    // The error's own text already carries the plugin's message.
    error.to_string()
}

/// The app's own text for each error the plugin can answer with.
fn remote_text(error: &RemoteError) -> String {
    match error.code {
        ErrorCode::ClassNotFound => "The game has no class with that name. The cheat may need an update for this version of the game.".into(),
        ErrorCode::MemberNotFound => "That value was not found in the game. The cheat may need an update for this version of the game.".into(),
        ErrorCode::NoInstance => "There is nothing to change right now. Load into the game (not the main menu) and try again.".into(),
        ErrorCode::WrongType => "The game keeps that value in a form Zazam cannot change.".into(),
        ErrorCode::BadRequest => NOT_ACCEPTED.into(),
        ErrorCode::Unauthorized | ErrorCode::UnsupportedProtocol => {
            "The game refused the connection. Update the Zazam plugin with Set up again.".into()
        }
        ErrorCode::Internal | ErrorCode::Unknown => {
            format!("Something went wrong inside the game ({}).", error.message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hotkey_with_more_modifiers_wins_on_the_same_key() {
        let keys: Vec<Hotkey> = ["F1", "Ctrl+F1", "F2", "Shift"]
            .iter()
            .map(|k| k.parse().unwrap())
            .collect();
        // Ctrl+F1 pressed: F1 counts as down too, but only Ctrl+F1 fires.
        assert_eq!(
            resolve_chords(&keys, &[true, true, false, false]),
            vec![false, true, false, false]
        );
        // Sprinting with Shift and pressing F2: both fire.
        assert_eq!(
            resolve_chords(&keys, &[false, false, true, true]),
            vec![false, false, true, true]
        );
    }

    #[test]
    fn a_refill_starts_below_the_percent_of_the_kept_value() {
        assert!(!needs_refill(ModValue::Int(30), ModValue::Int(100), 25.0));
        assert!(!needs_refill(ModValue::Int(25), ModValue::Int(100), 25.0));
        assert!(needs_refill(ModValue::Int(24), ModValue::Int(100), 25.0));
        assert!(needs_refill(
            ModValue::Float(0.4),
            ModValue::Float(2.0),
            25.0
        ));
        assert!(!needs_refill(
            ModValue::Bool(false),
            ModValue::Bool(true),
            25.0
        ));
        assert_eq!(memory_number(ModValueType::F32), Some(Number::F32));
        assert_eq!(memory_number(ModValueType::Bool), None);
    }

    #[test]
    fn a_save_loading_is_not_a_gain() {
        assert!(!loaded_not_earned(0.0, 100.0));
        assert!(loaded_not_earned(0.0, 50_000.0));
        assert!(!loaded_not_earned(10_000.0, 5_000.0));
        assert!(loaded_not_earned(10_000.0, 500_000.0));
    }

    #[test]
    fn undo_shows_values_as_written() {
        assert_eq!(value_text(ModValue::Float(1320.0)), "1320");
        assert_eq!(value_text(ModValue::Float(0.25)), "0.25");
        assert_eq!(value_text(ModValue::Int(-3)), "-3");
        assert_eq!(value_text(ModValue::Bool(true)), "on");
    }

    #[test]
    fn values_follow_the_value_type() {
        assert_eq!(number_value(3.6, ModValueType::Int), ModValue::Int(4));
        assert_eq!(number_value(3.6, ModValueType::F32), ModValue::Float(3.6));
        assert_eq!(number_value(1.0, ModValueType::Bool), ModValue::Bool(true));
        assert_eq!(
            ipc_value(ModValue::Int(100), ModValueType::Int),
            Value::Int(100)
        );
        assert_eq!(
            ipc_value(ModValue::Int(2), ModValueType::Float),
            Value::Float(2.0)
        );
        assert_eq!(
            ipc_value(ModValue::Bool(true), ModValueType::Bool),
            Value::Bool(true)
        );
        assert_eq!(
            ipc_value(ModValue::Int(0), ModValueType::Bool),
            Value::Bool(false)
        );
    }

    #[test]
    fn memory_bytes_round_trip() {
        for (value, ty) in [
            (ModValue::Int(-5), ModValueType::I32),
            (ModValue::Int(1 << 40), ModValueType::I64),
            (ModValue::Int(200), ModValueType::U8),
            (ModValue::Float(2.5), ModValueType::F32),
            (ModValue::Float(-0.125), ModValueType::F64),
            (ModValue::Bool(true), ModValueType::Bool),
        ] {
            let bytes = memory_bytes(value, ty).unwrap();
            assert_eq!(Some(bytes.len()), memory_size(ty));
            assert_eq!(decode_memory(&bytes, ty), Some(value), "{ty:?}");
        }
        assert_eq!(
            memory_bytes(ModValue::Int(300), ModValueType::U8).unwrap(),
            vec![255]
        );
        assert!(memory_bytes(ModValue::Int(1), ModValueType::Int).is_err());
        assert_eq!(decode_memory(&[1, 2], ModValueType::I32), None);
    }

    /// Needs Deep Rock Galactic running: `cargo test -p zazam-app -- --ignored drg`.
    #[test]
    #[ignore]
    fn drg_session_reads_and_freezes() {
        let library = crate::library::Library::load(None);
        let entry = library
            .get(&crate::library::game_id("FSD-Win64-Shipping.exe"))
            .unwrap()
            .clone();
        // The real online check: alone in the Space Rig you are the host.
        let pid = process::resolve("FSD-Win64-Shipping.exe").unwrap().pid;
        let started = Instant::now();
        let session = Session::start(entry, pid, false).unwrap();
        let view = session.view();
        println!("connected in {:?}: {view:?}", started.elapsed());
        let started = Instant::now();
        let result = session.apply("no-heat-or-cold", Action::On);
        println!(
            "freeze: {result:?} in {:?}, notice {:?}",
            started.elapsed(),
            session.view().notice
        );
        thread::sleep(Duration::from_millis(500));
        println!(
            "unfreeze: {:?}",
            session.apply("no-heat-or-cold", Action::Off)
        );
        // Writes the same credits back: proves a write lands without changing anything.
        let started = Instant::now();
        let same = session.view().values["set-credits"];
        println!(
            "credits write: {:?} in {:?}",
            session.apply("set-credits", Action::Apply(Some(same))),
            started.elapsed()
        );
        let values = session.view().values;
        for id in [
            "set-magnite",
            "set-bismor",
            "set-umanite",
            "set-croppa",
            "set-enor-pearl",
            "set-jadiz",
        ] {
            println!("{id} = {:?}", values.get(id));
        }
        let magnite = values["set-magnite"];
        println!(
            "magnite write: {:?}",
            session.apply("set-magnite", Action::Apply(Some(magnite)))
        );
        println!(
            "ammo freeze: {:?}",
            session.apply("infinite-ammo", Action::On)
        );
        thread::sleep(Duration::from_millis(300));
        println!(
            "ammo off: {:?}",
            session.apply("infinite-ammo", Action::Off)
        );
        println!(
            "team on: {:?}, view team {}",
            session.set_team(true),
            session.view().team
        );
        println!(
            "team health: {:?}",
            session.apply("infinite-health", Action::On)
        );
        thread::sleep(Duration::from_millis(300));
        println!(
            "team health off: {:?}",
            session.apply("infinite-health", Action::Off)
        );
        println!("team off: {:?}", session.set_team(false));
        let started = Instant::now();
        let found = session.discover().unwrap();
        println!("found {} values in {:?}", found.len(), started.elapsed());
    }

    #[test]
    fn checks_compare_numbers_loosely() {
        assert!(same_value(ModValue::Int(1), ModValue::Float(1.0)));
        assert!(same_value(ModValue::Bool(false), ModValue::Bool(false)));
        assert!(!same_value(ModValue::Bool(true), ModValue::Int(1)));
    }
}

// The Zazam window. Everything that touches a game is a Rust command; this
// file only shows state and sends the user's clicks.
"use strict";

const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

const LIST_EVERY_MS = 2000;
const SESSION_EVERY_MS = 700;
// After the game starts, BepInEx needs a while before the plugin answers.
const AUTO_CONNECT_EVERY_MS = 4000;
const AUTO_CONNECT_TRIES = 40;

const CATEGORIES = [
  ["player", "Player"],
  ["combat", "Shooting and combat"],
  ["movement", "Movement"],
  ["stealth", "Stealth"],
  ["inventory", "Money and inventory"],
  ["crafting", "Crafting and building"],
  ["vehicles", "Vehicles"],
  ["world", "World"],
  ["stats", "Stats"],
  ["other", "Other"],
];
const ENGINES = {
  "unity-mono": "Unity",
  "unity-il2cpp": "Unity IL2CPP",
  "memory": "Memory",
  "unreal": "Unreal",
  "dotnet": ".NET",
  "source": "Source",
  "frostbite": "Frostbite",
  "re-engine": "RE Engine",
  "godot": "Godot",
  "creation": "Creation",
};

const state = {
  games: [],
  problems: [],
  selected: null,
  detail: null,
  session: null,
  filter: "",
  busy: new Set(),
  pending: new Set(),
  auto: { pid: null, tries: 0, last: 0, error: null },
  sliderDraft: {},
  sort: ["az", "recent"].includes(localStorage.getItem("zazam-sort")) ? localStorage.getItem("zazam-sort") : "cheats",
  // Cheat groups folded away, by category.
  collapsed: new Set(JSON.parse(localStorage.getItem("zazam-collapsed") || "[]")),
  // Games hidden from the library, by scan key.
  hidden: new Set(JSON.parse(localStorage.getItem("zazam-hidden") || "[]")),
  // Pinned cheats per game id.
  pins: JSON.parse(localStorage.getItem("zazam-pins") || "{}"),
  // Cheats right after which the game closed: { gameId: { modId: time } }.
  suspects: JSON.parse(localStorage.getItem("zazam-suspects") || "{}"),
  // Found cheats the user said work: { gameId: [modId] }.
  tested: JSON.parse(localStorage.getItem("zazam-tested") || "{}"),
  // Test cheats: the game being tested now, and every result the user marked
  // ({gameId: {modId: {ok, at}}}), kept on this computer.
  testing: null,
  testResults: JSON.parse(localStorage.getItem("zazam-test-results") || "{}"),
  // Steam's play time and last played per app id.
  play: {},
  // Cheat sets per game: { gameId: [{ name, on: [modId] }] }.
  presets: JSON.parse(localStorage.getItem("zazam-presets") || "{}"),
  // The game's version when cheats were last used: { gameId: build }.
  builds: JSON.parse(localStorage.getItem("zazam-builds") || "{}"),
  // Games that updated since cheats were last used with them (this run).
  updated: new Set(),
  // The last error of each cheat, shown on its card until it works.
  cheatErrors: {},
  // Cheats that just switched on flash until this time.
  flashUntil: {},
  // Hotkeys just pressed in the game light up until this time: { "modId:key": time }.
  pressedUntil: {},
  // The number of the last hotkey press seen, so each press lights up once.
  lastKeySeq: null,
  // Back and forward: earlier pages, and pages gone back from.
  back: [],
  forward: [],
  // The main colour of each game's banner, as "r, g, b": { gameId: rgb }.
  tints: {},
  // Find values: what the game answered, and which ones are ticked.
  finder: { open: false, gameId: null, items: [], groups: [], picked: new Set() },
  // Find by playing: the groups and their searches, and whether the list is open.
  playfind: { open: false, groups: null },
  // Save files: what Find saves found, the open save and its edits, backups.
  saves: null,
  // My games: the games on this computer and what Zazam can do.
  // progress: what the stores said so far while they are read.
  scan: { open: false, loading: false, games: null, filter: "", tab: "all", progress: null },
  // Moddable games: every game with ready-made cheats, owned or not.
  // fresh: games added since the user last opened the page (seen ids are
  // kept in localStorage zazam-moddable-seen).
  moddable: { open: false, filter: "", tab: "all", fresh: new Set() },
  // A game on this computer that is not in Zazam yet, shown with Add.
  preview: null,
};

const KIND_LABELS = {
  god: "God mode", health: "Health", lives: "Lives", money: "Money", stamina: "Stamina",
  needs: "Needs", ammo: "Ammo", speed: "Speed", jump: "Jump", armor: "Armor",
  xp: "Experience", damage: "Damage", carry: "Carry",
  detection: "Detection", visibility: "Visibility", stealth: "Stealth",
};
// Ticked at first: the best value of each kind, up to this many.

const $ = (id) => document.getElementById(id);

function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key === "text") node.textContent = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else if (value === true) node.setAttribute(key, "");
    else node.setAttribute(key, value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

// Zazam's own line icons (24 grid, 2 px stroke). icon(name) draws one.
const ICONS = {
  "player": "<circle cx=\"12\" cy=\"8\" r=\"4\"/><path d=\"M4 21c0-4.4 3.6-7 8-7s8 2.6 8 7\"/>",
  "combat": "<circle cx=\"12\" cy=\"12\" r=\"7\"/><path d=\"M12 2v5M12 17v5M2 12h5M17 12h5\"/><circle cx=\"12\" cy=\"12\" r=\"1\" fill=\"currentColor\"/>",
  "movement": "<path d=\"M13 5l7 7-7 7\"/><path d=\"M4 12h15\"/><path d=\"M4 7h4M4 17h4\"/>",
  "stealth": "<path d=\"M3 12s3.5-6 9-6c1.7 0 3.2.5 4.5 1.3M21 12s-3.5 6-9 6c-1.7 0-3.2-.5-4.5-1.3\"/><path d=\"M4 20L20 4\"/>",
  "inventory": "<circle cx=\"9\" cy=\"9\" r=\"6\"/><path d=\"M15.5 8.6A6 6 0 1 1 9.4 15\"/><path d=\"M9 6.5v5\"/>",
  "crafting": "<path d=\"M15 3l6 6-2.5 2.5-6-6z\"/><path d=\"M13.5 7.5L4 17a2.1 2.1 0 0 0 3 3l9.5-9.5\"/>",
  "vehicles": "<path d=\"M3 16v-4l2.5-5h13L21 12v4\"/><path d=\"M3 16h18\"/><circle cx=\"7.5\" cy=\"17\" r=\"2\"/><circle cx=\"16.5\" cy=\"17\" r=\"2\"/><path d=\"M3 12h18\"/>",
  "world": "<circle cx=\"12\" cy=\"12\" r=\"9\"/><path d=\"M3 12h18\"/><path d=\"M12 3c2.5 2.6 3.7 5.6 3.7 9s-1.2 6.4-3.7 9c-2.5-2.6-3.7-5.6-3.7-9s1.2-6.4 3.7-9z\"/>",
  "stats": "<path d=\"M4 20V10M10 20V4M16 20v-7M21 20H3\"/>",
  "other": "<circle cx=\"5\" cy=\"12\" r=\"1.5\" fill=\"currentColor\"/><circle cx=\"12\" cy=\"12\" r=\"1.5\" fill=\"currentColor\"/><circle cx=\"19\" cy=\"12\" r=\"1.5\" fill=\"currentColor\"/>",
  "search": "<circle cx=\"11\" cy=\"11\" r=\"7\"/><path d=\"M16.5 16.5L21 21\"/>",
  "add": "<path d=\"M12 5v14M5 12h14\"/>",
  "play": "<path d=\"M7 4.5v15l12-7.5z\"/>",
  "check": "<path d=\"M5 12.5l4.5 4.5L19 7.5\"/>",
  "close": "<path d=\"M6 6l12 12M18 6L6 18\"/>",
  "back": "<path d=\"M15 5l-7 7 7 7\"/>",
  "forward": "<path d=\"M9 5l7 7-7 7\"/>",
  "help": "<circle cx=\"12\" cy=\"12\" r=\"9\"/><path d=\"M9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.6.3-1 .9-1 1.6v.6\"/><path d=\"M12 17.5h.01\"/>",
  "bug": "<rect x=\"7\" y=\"7\" width=\"10\" height=\"13\" rx=\"5\"/><path d=\"M12 11v9M7 12H3M21 12h-4M7 17l-3 2M17 17l3 2M7.5 8.5 5 6M16.5 8.5 19 6M9 4.5l1.5 2M15 4.5l-1.5 2\"/>",
  "chat": "<path d=\"M4 5h16v11H9l-5 4z\"/>",
  "idea": "<path d=\"M9 18h6M10 21h4\"/><path d=\"M12 3a6 6 0 0 0-3.5 10.9c.6.5 1 1.2 1 2.1h5c0-.9.4-1.6 1-2.1A6 6 0 0 0 12 3z\"/>",
  "settings": "<circle cx=\"12\" cy=\"12\" r=\"3\"/><path d=\"M12 2.5v3M12 18.5v3M2.5 12h3M18.5 12h3M5.3 5.3l2.1 2.1M16.6 16.6l2.1 2.1M5.3 18.7l2.1-2.1M16.6 7.4l2.1-2.1\"/>",
  "folder": "<path d=\"M3 6.5A1.5 1.5 0 0 1 4.5 5H9l2 2.5h8.5A1.5 1.5 0 0 1 21 9v9.5a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 18.5z\"/>",
  "save": "<path d=\"M5 3h11l4 4v13a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z\"/><path d=\"M8 3v5h7V3M7 21v-7h10v7\"/>",
  "hotkey": "<rect x=\"2.5\" y=\"6\" width=\"19\" height=\"12\" rx=\"2\"/><path d=\"M6 10h.01M10 10h.01M14 10h.01M18 10h.01M8 14h8\"/>",
  "refresh": "<path d=\"M20 11a8 8 0 0 0-14.3-4.3L4 9\"/><path d=\"M4 4v5h5\"/><path d=\"M4 13a8 8 0 0 0 14.3 4.3L20 15\"/><path d=\"M20 20v-5h-5\"/>",
  "blocked": "<rect x=\"5\" y=\"11\" width=\"14\" height=\"10\" rx=\"2\"/><path d=\"M8 11V7a4 4 0 0 1 8 0v4\"/>",
  "live": "<path d=\"M13 2L4 14h7l-1 8 9-12h-7z\"/>",
  "find": "<circle cx=\"10\" cy=\"10\" r=\"6\"/><path d=\"M14.5 14.5L20 20\"/><path d=\"M10 7v6M7 10h6\"/>",
  "home": "<path d=\"M4 11l8-7 8 7\"/><path d=\"M6 9.5V20h12V9.5\"/><path d=\"M10 20v-5h4v5\"/>",
  "sort": "<path d=\"M7 4v16M3.5 16.5L7 20l3.5-3.5\"/><path d=\"M17 20V4M13.5 7.5L17 4l3.5 3.5\"/>",
  "edit": "<path d=\"M4 20h4L19 9l-4-4L4 16z\"/><path d=\"M13.5 6.5l4 4\"/>",
  "pin": "<path d=\"M9 4h6l-1 6 3 3v2H7v-2l3-3z\"/><path d=\"M12 15v6\"/>",
  "info": "<circle cx=\"12\" cy=\"12\" r=\"9\"/><path d=\"M12 11v6\"/><path d=\"M12 7.5h.01\"/>",
  "up": "<path d=\"M12 19V5M6 11l6-6 6 6\"/>",
  "down": "<path d=\"M12 5v14M6 13l6 6 6-6\"/>",
  "hold": "<circle cx=\"12\" cy=\"12\" r=\"8\"/><circle cx=\"12\" cy=\"12\" r=\"3\"/>",
  "chevron": "<path d=\"M6 9l6 6 6-6\"/>",
  "grid": "<rect x=\"4\" y=\"4\" width=\"6.5\" height=\"6.5\" rx=\"1.5\"/><rect x=\"13.5\" y=\"4\" width=\"6.5\" height=\"6.5\" rx=\"1.5\"/><rect x=\"4\" y=\"13.5\" width=\"6.5\" height=\"6.5\" rx=\"1.5\"/><rect x=\"13.5\" y=\"13.5\" width=\"6.5\" height=\"6.5\" rx=\"1.5\"/>",
  "stack": "<path d=\"M12 3l9 4.5-9 4.5-9-4.5z\"/><path d=\"M3 12l9 4.5 9-4.5\"/><path d=\"M3 16.5l9 4.5 9-4.5\"/>",
  "heart": "<path d=\"M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 10c0 5.6-7 10-7 10z\"/>",
  "bolt": "<path d=\"M13 3L5 13h6l-1 8 8-10h-6z\"/>",
  "coin": "<circle cx=\"12\" cy=\"12\" r=\"8\"/><path d=\"M12 8v8M9.5 10.5c0-1.2 1.1-2 2.5-2s2.5.8 2.5 1.8-1 1.5-2.5 1.7-2.5.7-2.5 1.8 1.1 1.7 2.5 1.7 2.5-.8 2.5-2\"/>",
  "file": "<path d=\"M14 3H6.5A1.5 1.5 0 0 0 5 4.5v15A1.5 1.5 0 0 0 6.5 21h11a1.5 1.5 0 0 0 1.5-1.5V8z\"/><path d=\"M14 3v5h5\"/>",
};

function icon(name, size = 16) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", size);
  svg.setAttribute("height", size);
  svg.setAttribute("class", `icon icon-${name}`);
  svg.setAttribute("aria-hidden", "true");
  svg.innerHTML = ICONS[name] || ICONS.other;
  return svg;
}

// ---------- Helpers ----------

// Puts nodes into a container only when they differ from what is there.
// The window redraws several times a second; swapping a button out between
// the mouse going down and up swallows the click, so unchanged parts stay.
function patch(container, nodes) {
  const signature = nodes.map((n) => n.outerHTML).join("");
  if (container.dataset.signature === signature) return;
  container.dataset.signature = signature;
  container.replaceChildren(...nodes);
}

function hash(text) {
  let h = 2166136261;
  for (const c of text) h = Math.imul(h ^ c.codePointAt(0), 16777619);
  return h >>> 0;
}

function monogram(name) {
  const words = name.replace(/[^\p{L}\p{N} ]/gu, " ").split(/\s+/).filter(Boolean);
  if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
  const word = words[0] || name;
  return word.slice(0, 2).toUpperCase();
}

// Tile pictures by `kind:id`: a data URL, null when the game has none,
// or a promise while Zazam reads it.
const art = new Map();
let artRender = 0;

function artFor(kind, id) {
  const key = `${kind}:${id}`;
  const hit = art.get(key);
  if (hit === undefined) {
    art.set(key, invoke("game_art", { kind, id })
      .catch(() => null)
      .then((url) => {
        art.set(key, url);
        // One render for a burst of pictures.
        if (url && !artRender) artRender = setTimeout(() => { artRender = 0; render(); }, 50);
      }));
    return null;
  }
  return typeof hit === "string" ? hit : null;
}

// Game page banners by game id: { image, logo } from Steam's own cache,
// null when Steam has no pictures of the game, or a promise while read.
const banners = new Map();

function bannerFor(kind, id) {
  const key = `${kind}:${id}`;
  const hit = banners.get(key);
  if (hit === undefined) {
    banners.set(key, invoke("game_banner", { kind, id })
      .catch(() => null)
      .then((banner) => {
        banners.set(key, banner);
        if (banner) render();
      }));
    return null;
  }
  return hit && !(hit instanceof Promise) ? hit : null;
}

// The banner at the top of a game's page: the game's own wide picture and
// logo from Steam, else its icon blown up and blurred over colours picked
// from its name, so no game's page starts with an empty box.
function renderHero(game, kind = "game", prefix = "") {
  const banner = bannerFor(kind, game.id);
  const hero = $(`${prefix}hero`);
  const img = $(`${prefix}hero-img`);
  const logo = $(`${prefix}hero-logo`);
  hero.classList.toggle("has-banner", !!banner);
  const hue = hash(game.name) % 360;
  hero.style.setProperty("--a", `hsl(${hue} 55% 34%)`);
  hero.style.setProperty("--b", `hsl(${(hue + 50) % 360} 45% 14%)`);
  const source = banner ? banner.image : artFor(kind, game.id);
  img.hidden = !source;
  img.classList.toggle("blurred", !banner);
  if (source && img.getAttribute("src") !== source) {
    img.classList.remove("shown");
    img.onload = () => {
      img.classList.add("shown");
      // The game's page takes a little of its banner's colour.
      if (banner && kind === "game" && !(game.id in state.tints)) {
        state.tints[game.id] = tintOf(img);
        renderTint();
      }
    };
    img.src = source;
  }
  const logoUrl = banner && banner.logo;
  logo.hidden = !logoUrl;
  if (logoUrl && logo.getAttribute("src") !== logoUrl) logo.src = logoUrl;
  // The logo says the name; the heading stays for screen readers.
  $(`${prefix}game-name`).classList.toggle("visually-hidden", !!logoUrl);
  $(`${prefix}hero-tile`).hidden = !!banner;
}

// The main colour of a picture: its vivid, bright pixels count most, so a
// dark scene with an orange sky gives orange. Brought to a steady
// brightness, so every game's tint is as soft as any other's. Null for a
// grey picture.
function tintOf(img) {
  try {
    const canvas = document.createElement("canvas");
    canvas.width = 48;
    canvas.height = 16;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    ctx.drawImage(img, 0, 0, 48, 16);
    const d = ctx.getImageData(0, 0, 48, 16).data;
    let r = 0, g = 0, b = 0, n = 0;
    for (let i = 0; i < d.length; i += 4) {
      const max = Math.max(d[i], d[i + 1], d[i + 2]);
      const w = (max - Math.min(d[i], d[i + 1], d[i + 2])) * max;
      r += d[i] * w; g += d[i + 1] * w; b += d[i + 2] * w; n += w;
    }
    if (n < 48 * 16 * 400) return null;
    const rgb = [r / n, g / n, b / n];
    const top = Math.max(...rgb);
    return rgb.map((v) => Math.round((v * 220) / top)).join(", ");
  } catch {
    return null;
  }
}

// The open game's colour on the page, when its banner has one.
function renderTint() {
  const main = $("main");
  const game = state.detail;
  const onPage = game && !state.scan.open && !state.moddable.open && !state.preview;
  const rgb = onPage ? state.tints[game.id] : null;
  main.classList.toggle("tinted", !!rgb);
  if (rgb) main.style.setProperty("--game-rgb", rgb);
}

// A game on this computer that is not in Zazam yet: its banner, what Zazam
// can do with it, and Add.
function renderPreview() {
  const game = state.preview && !state.scan.open && !state.moddable.open
    ? (state.scan.games || []).find((g) => g.key === state.preview)
    : null;
  $("preview").hidden = !game;
  if (!game) return;
  $("p-hero-tile").replaceWith(Object.assign(tile(game.name, true, { kind: "scan", id: game.key }), { id: "p-hero-tile" }));
  $("p-game-name").textContent = game.name;
  renderHero({ id: game.key, name: game.name }, "scan", "p-");
  patch($("p-game-chips"), [ENGINE_LABELS[game.engine], STORE_LABELS[game.store]]
    .filter(Boolean).map((c) => el("span", { class: "chip", text: c })));
  const byPlaying = game.status.state === "memory-only";
  $("p-title").textContent = `Add ${game.name} to Zazam`;
  $("p-text").textContent = byPlaying
    ? "This engine keeps no names Zazam can read, so you find cheats by playing: Zazam tells you what to do, step by step."
    : "Zazam reads the game's own names for things like health, ammo and money, and offers them as cheats.";
  const add = $("p-add");
  add.onclick = (e) => addScanned(game, e.currentTarget);
}

// ---------- Back and forward ----------

// The page on screen now, to come back to.
function currentView() {
  if (state.preview) return { page: "preview", key: state.preview };
  if (state.scan.open) return { page: "scan" };
  if (state.moddable.open) return { page: "moddable" };
  if (state.selected) return { page: "game", id: state.selected };
  return { page: "home" };
}

const sameView = (a, b) => !!a && !!b && a.page === b.page && a.id === b.id && a.key === b.key;
let restoring = false;

// Called before moving to another page: the one left goes on the back list.
function remember() {
  if (restoring) return;
  const now = currentView();
  if (sameView(state.back.at(-1), now)) return;
  state.back.push(now);
  if (state.back.length > 50) state.back.shift();
  state.forward = [];
  renderHistory();
}

async function showView(view) {
  restoring = true;
  try {
    if (view.page === "game" && state.games.some((g) => g.id === view.id)) await select(view.id);
    else if (view.page === "scan") await openMyGames();
    else if (view.page === "moddable") openModdable();
    else if (view.page === "preview" && (state.scan.games || []).some((g) => g.key === view.key)) openPreview(view.key);
    else goHome();
  } finally {
    restoring = false;
  }
  renderHistory();
}

function goBack() {
  const view = state.back.pop();
  if (!view) return;
  state.forward.push(currentView());
  showView(view);
}

function goForward() {
  const view = state.forward.pop();
  if (!view) return;
  state.back.push(currentView());
  showView(view);
}

function renderHistory() {
  $("nav-back").disabled = !state.back.length;
  $("nav-forward").disabled = !state.forward.length;
}

// ---------- Feedback ----------

// Opens the feedback menu under `button`: for the open game, a bug report
// and a mod suggestion; for Zazam, feedback and a feature request. Each
// opens a filled-in form on GitHub that the user sends themselves.
function openFeedback(button, general = false) {
  const menu = $("feedback-menu");
  const game = !general && state.detail && !state.scan.open && !state.moddable.open && !state.preview ? state.detail : null;
  const item = (name, text, kind, also) => el("button", {
    class: "menu-item", type: "button", role: "menuitem",
    onclick: async () => {
      menu.hidePopover();
      try {
        if (also) await also();
        await invoke("open_feedback", { kind, gameId: kind === "issue" || kind === "mod" ? game?.id ?? null : null });
      } catch (e) {
        toast(errorText(e), "error");
      }
    },
  }, icon(name, 16), text);
  const action = (name, text, title, run) => el("button", {
    class: "menu-item", type: "button", role: "menuitem", title,
    onclick: () => { menu.hidePopover(); run(); },
  }, icon(name, 16), text);
  menu.replaceChildren(...[
    game ? el("div", { class: "menu-head", text: game.name }) : null,
    game ? item("bug", "Report an issue", "issue", async () => {
      await invoke("report_problem", { gameId: game.id });
      toast("Zazam put a zip with its log on your desktop. Drag it into the report.", "ok");
    }) : null,
    game ? item("add", "Suggest a mod", "mod") : null,
    el("div", { class: "menu-head", text: "Zazam" }),
    item("chat", "Submit feedback", "feedback"),
    item("idea", "Feature request", "idea"),
    el("p", { class: "menu-note", text: "Opens a form on GitHub. You need a GitHub account to send it." }),
    ...(general ? [
      el("div", { class: "menu-line" }),
      action("file", "Report a problem", "Packs Zazam's log and the open game's mod file into one zip on your desktop, ready to send.", reportProblem),
      action("info", "About Zazam", null, openAbout),
    ] : []),
  ].filter(Boolean));
  menu.showPopover();
  const r = button.getBoundingClientRect();
  const w = menu.offsetWidth;
  const h = menu.offsetHeight;
  const left = Math.min(Math.max(8, r.right - w), innerWidth - w - 8);
  const top = r.bottom + 8 + h > innerHeight ? r.top - h - 8 : r.bottom + 8;
  menu.style.left = `${left}px`;
  menu.style.top = `${Math.max(8, top)}px`;
}

async function openAbout() {
  $("about-version").textContent = await invoke("app_version").catch(() => "");
  showUpdate();
  $("about").showModal();
}

async function reportProblem() {
  try {
    const path = await invoke("report_problem", { gameId: state.selected || null });
    toast(`Saved ${path}. Send it along with what happened.`, "ok");
  } catch (e) {
    toast(errorText(e), "error");
  }
}

// Zazam draws its own title bar: the window's buttons are wired here. The
// bar itself drags the window and maximizes on a double click
// (data-tauri-drag-region).
function windowButtons() {
  const win = window.__TAURI__.window?.getCurrentWindow?.();
  if (!win) return;
  const fail = (e) => toast(errorText(e), "error");
  $("win-min").addEventListener("click", () => win.minimize().catch(fail));
  $("win-max").addEventListener("click", () => win.toggleMaximize().catch(fail));
  $("win-close").addEventListener("click", () => win.close().catch(fail));
  const showMax = () => win.isMaximized().then((max) => {
    $("win-max").classList.toggle("maximized", max);
    $("win-max").title = max ? "Restore" : "Maximize";
    $("win-max").setAttribute("aria-label", $("win-max").title);
    document.documentElement.classList.toggle("maximized", max);
  }).catch(() => {});
  showMax();
  win.onResized(showMax).catch(() => {});
}

function goHome() {
  remember();
  state.home = true;
  state.selected = null;
  state.detail = null;
  state.preview = null;
  state.scan.open = false;
  state.moddable.open = false;
  render();
}

function openModdable() {
  remember();
  // New: built-in games not seen on an earlier visit. The first visit
  // sees them all, so nothing is new then.
  const stored = localStorage.getItem("zazam-moddable-seen");
  const seen = new Set(JSON.parse(stored || "[]"));
  const builtIn = state.games.filter((g) => !g.userFile).map((g) => g.id);
  state.moddable.fresh = stored ? new Set(builtIn.filter((id) => !seen.has(id))) : new Set();
  localStorage.setItem("zazam-moddable-seen", JSON.stringify([...new Set([...seen, ...builtIn])]));
  state.moddable.open = true;
  state.scan.open = false;
  state.preview = null;
  state.selected = null;
  state.detail = null;
  state.home = true;
  render();
}

function openPreview(key) {
  remember();
  state.preview = key;
  state.scan.open = false;
  state.moddable.open = false;
  render();
}

function tile(name, large, source) {
  const url = source ? artFor(source.kind, source.id) : null;
  if (url) {
    return el("div", { class: large ? "tile tile-lg tile-art" : "tile tile-art", "aria-hidden": "true" },
      el("img", { src: url, alt: "", draggable: "false" }));
  }
  const node = el("div", { class: large ? "tile tile-lg" : "tile", "aria-hidden": "true", text: monogram(name) });
  const hue = hash(name) % 360;
  node.style.setProperty("--a", `hsl(${hue} 45% 38%)`);
  node.style.setProperty("--b", `hsl(${(hue + 40) % 360} 40% 18%)`);
  return node;
}

// 754 minutes reads as "12.6 h", 40 as "40 min".
function playTime(minutes) {
  if (minutes < 60) return `${minutes} min`;
  const hours = minutes / 60;
  return `${hours < 10 ? hours.toFixed(1) : Math.round(hours).toLocaleString("en-US")} h`;
}

// How long ago a time in seconds since 1970 was, in words.
function ago(seconds) {
  const days = Math.floor((Date.now() / 1000 - seconds) / 86400);
  if (days < 1) return "today";
  if (days < 2) return "yesterday";
  if (days < 30) return `${days} days ago`;
  const months = Math.floor(days / 30);
  if (months < 12) return months === 1 ? "a month ago" : `${months} months ago`;
  const years = Math.floor(days / 365);
  return years <= 1 ? "a year ago" : `${years} years ago`;
}

function formatValue(value) {
  if (value === true) return "on";
  if (value === false) return "off";
  if (typeof value === "number") return Number.isInteger(value) ? value.toLocaleString("en-US") : String(value);
  return "";
}

// `action` adds a button to the toast, like { label: "Undo", run }.
function toast(text, kind = "info", action = null) {
  // The same message once is enough; retries would otherwise pile them up.
  if ([...$("toasts").children].some((t) => t.firstChild?.textContent === text)) return;
  if (kind === "error") invoke("log_error", { text }).catch(() => {});
  const node = el("div", { class: `toast ${kind}` }, el("span", { text }));
  if (action) {
    node.append(el("button", {
      class: "link toast-action", type: "button", text: action.label,
      onclick: () => { node.remove(); action.run(); },
    }));
  }
  $("toasts").append(node);
  setTimeout(() => node.remove(), action ? 10000 : kind === "error" ? 9000 : 5000);
}

function errorText(e) {
  return typeof e === "string" ? e : (e && e.message) || "Something went wrong.";
}

async function busy(key, button, work) {
  if (state.busy.has(key)) return;
  state.busy.add(key);
  button && button.classList.add("busy");
  button && (button.disabled = true);
  try {
    return await work();
  } catch (e) {
    toast(errorText(e), "error");
  } finally {
    state.busy.delete(key);
    // patch() may keep this very button, so undo what busy() did to it.
    if (button) {
      button.classList.remove("busy");
      button.disabled = false;
    }
    render();
  }
}

function selectedGame() {
  return state.games.find((g) => g.id === state.selected) || null;
}

function connectedHere() {
  return !!(state.session && state.detail && state.session.gameId === state.detail.id && !state.session.ended);
}

// ---------- Data ----------

async function refreshList() {
  try {
    const view = await invoke("list_games");
    state.games = view.games;
    state.problems = view.problems;
    const mine = state.games.filter((g) => g.owned);
    if (!state.selected && !state.home && mine.length) {
      const running = mine.find((g) => g.running);
      if (!state.preview && !state.moddable.open) await select((running || mine[0]).id);
      return;
    }
    if (state.detail) {
      const fresh = selectedGame();
      if (fresh) Object.assign(state.detail, fresh);
    }
  } catch (e) {
    console.error(e);
  }
  render();
}

async function refreshSession() {
  try {
    const session = await invoke("session_state");
    if (session && session.ended) {
      if (session.closedAfter) {
        const mod = state.detail?.mods?.find((m) => m.id === session.closedAfter);
        markSuspect(session.gameId, session.closedAfter, true);
        toast(`The game closed right after ${mod ? mod.name : session.closedAfter} changed it. It may have crashed because of it, so the cheat is marked.`, "error");
      } else {
        toast(session.ended, "info");
      }
      state.session = null;
    } else {
      state.session = session;
      notePressedKey(session);
    }
  } catch (e) {
    console.error(e);
  }
  maybeAutoConnect();
  render();
}

// A hotkey pressed in the game since the last look: its key lights up on
// the cheat. The first look only learns the number, so an old press does
// not light up when Zazam opens.
function notePressedKey(session) {
  const key = session?.lastKey;
  if (!key) return;
  const seen = state.lastKeySeq;
  state.lastKeySeq = key.seq;
  if (seen === null || key.seq === seen) return;
  state.pressedUntil[`${key.modId}:${key.key}`] = Date.now() + 700;
  setTimeout(render, 750);
}

async function select(id) {
  // The first game opened by itself at start is no page to go back from.
  if (state.selected || state.scan.open || state.moddable.open || state.preview || state.home) remember();
  state.home = false;
  state.scan.open = false;
  state.moddable.open = false;
  state.preview = null;
  state.selected = id;
  if (state.finder.gameId !== id) state.finder = { open: false, gameId: null, items: [], picked: new Set() };
  if (!state.saves || state.saves.gameId !== id) {
    state.saves = freshSaves(id);
    loadBackups(id).then(render);
  }
  state.sliderDraft = {};
  state.auto = { pid: null, tries: 0, last: 0, error: null };
  try {
    state.detail = await invoke("game_detail", { id });
  } catch (e) {
    state.detail = null;
    toast(errorText(e), "error");
  }
  render();
}

// Setup states in which a game can be played and connected to: the plugin is
// in it, nothing is needed, or Zazam reads it from outside (IL2CPP).
const CONNECTABLE = ["ready", "not-needed", "outside"];

// Connects by itself once the game runs and has the plugin, retrying while
// BepInEx starts up.
function maybeAutoConnect() {
  const game = state.detail;
  if (!game || !game.running || state.session || state.busy.has("attach")) return;
  if (game.antiCheat || !CONNECTABLE.includes(game.setup.state)) return;
  if (state.auto.pid !== game.pid) state.auto = { pid: game.pid, tries: 0, last: 0, error: null };
  if (state.auto.tries >= AUTO_CONNECT_TRIES) return;
  if (Date.now() - state.auto.last < AUTO_CONNECT_EVERY_MS) return;
  state.auto.tries += 1;
  state.auto.last = Date.now();
  connect(null, true);
}

// ---------- Actions ----------

function connect(button, quiet) {
  const id = state.detail.id;
  return busy("attach", button, async () => {
    try {
      state.session = await invoke("attach", { id });
      state.auto.error = null;
      if (!quiet) toast("Connected. Your cheats are ready.", "ok");
    } catch (e) {
      state.auto.error = errorText(e);
      if (!quiet) throw e;
    }
  });
}

// The game runs from another exe in its folder than the one its mod file
// names (an older Zazam may have picked a crash reporter): offer to switch.
function renderExeNote(game) {
  const note = $("exe-note");
  note.hidden = !game.otherExe;
  if (!game.otherExe) return;
  patch(note, [
    el("span", { text: `${game.name} seems to be running as ${game.otherExe}, but Zazam is waiting for ${game.exe}. ` }),
    el("button", {
      class: "link", type: "button", text: `Use ${game.otherExe}`,
      onclick: (e) => busy("switch-exe", e.currentTarget, async () => {
        const id = await invoke("switch_exe", { id: game.id, exeName: game.otherExe });
        await refreshList();
        await select(id);
        toast(`Zazam now uses ${game.otherExe} for ${game.name}.`, "ok");
      }),
    }),
  ]);
}

// Remembers the game's version once cheats are in use, and notes when it
// differs from the last time (the game updated, so cheats may need finding
// again).
function noteBuild(game) {
  const before = state.builds[game.id];
  if (before === game.build) return;
  if (before) state.updated.add(game.id);
  state.builds[game.id] = game.build;
  localStorage.setItem("zazam-builds", JSON.stringify(state.builds));
}

function disconnect(button) {
  return busy("detach", button, async () => {
    await invoke("detach");
    state.session = null;
    // Do not reconnect by itself right after the user disconnected.
    if (state.detail) state.auto = { pid: state.detail.pid, tries: AUTO_CONNECT_TRIES, last: 0, error: null };
    toast("Disconnected. Values are back to normal.");
  });
}

function setup(button) {
  const id = state.detail.id;
  return busy("setup", button, async () => {
    const result = await invoke("setup_game", { id });
    toast(result.message, "ok");
    await refreshList();
  });
}

function removeSetup(button) {
  const id = state.detail.id;
  return busy("remove", button, async () => {
    if (state.session) await invoke("detach");
    state.session = null;
    toast(await invoke("remove_setup", { id }), "ok");
    await refreshList();
  });
}

function locateGame(button) {
  const id = state.detail.id;
  return busy("locate", button, async () => {
    if (await invoke("locate_game", { id })) {
      await refreshList();
      state.detail = await invoke("game_detail", { id });
    }
  });
}

function launch(button) {
  const id = state.detail.id;
  return busy("launch", button, async () => {
    await invoke("launch_game", { id });
    toast("Starting the game…");
  });
}

async function modAction(mod, action, value) {
  const key = `mod:${mod.id}`;
  if (state.pending.has(key)) return;
  // A found cheat that is not tested yet: a value far above the game's own
  // may be a count the game relies on (Fallout Shelter crashed so).
  const gameId = state.session?.gameId;
  const now = state.session?.values?.[mod.id];
  if (gameId && action !== "off" && typeof value === "number" && typeof now === "number" && isExperimental(gameId, mod)
    && Math.abs(value) > Math.max(Math.abs(now) * 10, Math.abs(now) + 100)
    && !confirm(`${mod.name} is ${formatValue(now)} in the game now. This cheat is not tested yet, and a value as big as ${formatValue(value)} can crash a game. Set it anyway?`)) return;
  state.pending.add(key);
  render();
  try {
    state.session = await invoke("mod_action", { modId: mod.id, action, value: value ?? null });
    delete state.cheatErrors[mod.id];
    if (action !== "off") {
      state.flashUntil[mod.id] = Date.now() + 900;
      setTimeout(render, 950);
    }
    if (action === "apply") toast(`${mod.name}: done.`, "ok");
  } catch (e) {
    state.cheatErrors[mod.id] = errorText(e);
    toast(`${mod.name}: ${errorText(e)}`, "error");
  } finally {
    state.pending.delete(key);
    render();
  }
}

// The rank a found value needs to be ticked to add without asking.
const FINDER_SURE = 18;

// How good a found value is as the one cheat for its thing: the finder's
// score, less for a limit (max health) or a value shared by many objects.
function findRank(item) {
  let rank = item.score ?? 0;
  if (item.max) rank -= 30;
  if (item.count > 16) rank -= 4;
  if (!item.kind.startsWith("switch-") && (item.value === null || item.value === undefined)) rank -= 3;
  return rank;
}

// For money and resources, which one: pesetas and spinels are two things,
// CurrPTAS and GameSaveData.PTAS one. The value's own name without words
// like current or count.
function currencyOf(item) {
  if (item.kind !== "money" && item.kind !== "resources") return "";
  const last = item.path.split(".").pop().replace(/k__BackingField/g, "");
  return last
    .replace(/([a-z])([A-Z])/g, "$1 $2")
    .replace(/[^A-Za-z ]/g, " ")
    .toLowerCase()
    .split(/\s+/)
    .filter((w) => w && !["m", "curr", "cur", "current", "count", "amount", "value", "num", "total", "now", "acquired", "last", "loaded", "prev", "previous"].includes(w))
    .join("");
}

// One cheat per thing (one Health, one Money, one of each resource): the
// best ranked value of each kind. The rest are only more candidates.
// A thing the game already has a cheat for keeps that one.
function splitFound(items, groups) {
  const order = new Map((groups || []).map((g, i) => [g.id, i]));
  const byThing = new Map();
  for (const item of items) {
    const key = `${item.kind}|${(item.label || "").toLowerCase()}|${currencyOf(item)}`;
    const list = byThing.get(key) || [];
    list.push(item);
    byThing.set(key, list);
  }
  const best = [];
  const more = [];
  for (const list of byThing.values()) {
    list.sort((a, b) => Number(b.known) - Number(a.known) || findRank(b) - findRank(a));
    best.push(list[0]);
    more.push(...list.slice(1));
  }
  const groupOf = (item) => order.get(item.group) ?? order.size;
  best.sort((a, b) => groupOf(a) - groupOf(b) || Number(a.max) - Number(b.max) || findRank(b) - findRank(a));
  more.sort((a, b) => groupOf(a) - groupOf(b) || findRank(b) - findRank(a));
  return { best, more };
}

function findValues(button) {
  const id = state.detail.id;
  return busy("find", button, async () => {
    toast("Looking through the game… this can take a few seconds.");
    const answer = await invoke("find_values");
    const items = answer.items;
    const { best, more } = splitFound(items, answer.groups);
    // Limits (max health) are offered but not ticked: the value itself is the cheat.
    // Only the sure ones are ticked: a wrong guess can change something the
    // game needs (gravity, an action id) and break it.
    const picked = new Set(best.filter((item) => !item.known && !item.max && findRank(item) >= FINDER_SURE).map((item) => item.index));
    state.finder = { open: true, gameId: id, items, best, more, groups: answer.groups, picked };
    if (!items.length) toast("Nothing found yet. Load into the game itself (not the main menu) and try again.");
  });
}

function removeMod(gameId, mod, button) {
  if (!confirm(`Remove "${mod.name}" from this game's cheats? Its mod file is changed; a built-in one is copied to your mods folder first.`)) return;
  return busy(`remove:${mod.id}`, button, async () => {
    await invoke("remove_mod", { gameId, modId: mod.id });
    state.detail = await invoke("game_detail", { id: gameId });
    toast(`Removed ${mod.name}.`, "ok", { label: "Undo", run: () => undoFileChange(gameId, `${mod.name} is back.`) });
  });
}

// Puts the game's mod file back as it was before the last remove or edit.
function undoFileChange(gameId, done) {
  return busy("undo-file", null, async () => {
    await invoke("undo_file_change", { gameId });
    await refreshList();
    if (state.detail?.id === gameId) state.detail = await invoke("game_detail", { id: gameId });
    render();
    toast(done, "ok");
  });
}

// Puts back the value from before the last one-time change (set, add,
// multiply or slider).
function undoChange(button) {
  return busy("undo", button, async () => {
    const name = await invoke("undo_change");
    state.session = await invoke("session_state");
    state.sliderDraft = {};
    render();
    toast(`${name} is back to how it was.`, "ok");
  });
}

// ---------- Updates ----------

let update = null;

async function checkUpdate() {
  update = await invoke("update_check").catch((e) => ({ error: errorText(e) }));
  showUpdate();
}

function showUpdate() {
  const u = update || {};
  const button = $("update-now");
  button.hidden = !u.available;
  if (u.available) {
    const mb = Math.round((u.available.size || 0) / 1048576);
    button.replaceChildren(icon("down", 15), `Update Zazam (${u.available.build}${mb ? `, ${mb} MB` : ""})`);
    button.title = `A newer ${u.channel} build is out${u.available.published ? `, published ${u.available.published.replace("T", " ").replace("Z", " UTC")}` : ""}. Zazam closes, installs it and starts again.`;
  }
  let text;
  // Only dev builds made by Actions know their build and can update in place.
  document.querySelector(".update-key").hidden = !u.build;
  if (!u.build) text = "New versions come out on GitHub: github.com/Tinkes-Productions/Zazam/releases";
  else if (!u.hasKey) text = `Build ${u.build} (${u.channel || "release"}). Paste a read-only GitHub key below to get new ${u.channel || ""} builds in one click.`;
  else if (u.error) text = `Build ${u.build}. ${u.error}`;
  else if (u.available) text = `Build ${u.build}. A newer build (${u.available.build}) is ready: press Update Zazam on the left.`;
  else text = `Build ${u.build} (${u.channel}). This is the newest build.`;
  $("update-status").textContent = text;
  // The build from before the last update, if Zazam kept it.
  const back = u.previous;
  $("rollback-row").hidden = !back;
  if (back) {
    const when = back.saved ? ` (kept ${new Date(back.saved * 1000).toLocaleDateString()})` : "";
    $("rollback").textContent = `Go back to the previous version, build ${back.build}${when}`;
  }
}

function rollBack(button) {
  const back = update?.previous;
  if (!back) return;
  if (!confirm(`Zazam closes, puts back build ${back.build} from before the last update, and starts again. Every cheat switches off. Go back?`)) return;
  return busy("rollback", button, async () => {
    await invoke("update_rollback");
  });
}

function installUpdate(button) {
  const live = state.session && !state.session.ended && (state.session.active || []).length;
  if (live && !confirm("Zazam closes to update, so every cheat switches off. Update now?")) return;
  return busy("update", button, async () => {
    toast("Downloading the update…");
    await invoke("update_install");
  });
}

// The cheat being edited in the Edit cheat window.
let editing = null;

function openEdit(gameId, mod) {
  editing = { gameId, mod };
  const hasValue = ["set", "freeze", "add", "multiply", "gain"].includes(mod.kind) && typeof mod.value === "number";
  $("edit-name").value = mod.name;
  $("edit-value-row").hidden = !hasValue;
  $("edit-value-label").textContent = mod.kind === "gain" ? "Times as much (2 doubles it)" : "Value";
  $("edit-value").value = hasValue ? String(mod.value) : "";
  const now = state.session?.gameId === gameId ? state.session.values?.[mod.id] : undefined;
  $("edit-now").hidden = !(hasValue && typeof now === "number");
  $("edit-now").textContent = typeof now === "number" ? `In the game now: ${formatValue(now)}` : "";
  // A freeze of a number can refill instead: the value moves as in the
  // normal game and is filled up only when it runs low.
  const canRefill = mod.kind === "freeze" && mod.valueType !== "bool" && (mod.keepEach || (typeof mod.value === "number" && mod.value > 0));
  const refill = $("edit-refill");
  refill.querySelectorAll("option[data-own]").forEach((o) => o.remove());
  if (mod.refillBelow != null && ![...refill.options].some((o) => Number(o.value) === mod.refillBelow)) {
    refill.append(el("option", { value: String(mod.refillBelow), "data-own": "1", text: `Refill below ${formatValue(mod.refillBelow)}%` }));
  }
  refill.value = mod.refillBelow != null ? String(mod.refillBelow) : "";
  $("edit-refill-row").hidden = !canRefill;
  $("edit-refill-hint").hidden = !canRefill;
  $("edit-hotkey").value = mod.hotkey || "";
  const canHold = ["freeze", "toggle", "gain", "slider"].includes(mod.kind);
  $("edit-hold-row").hidden = !canHold;
  $("edit-hold").value = mod.holdHotkey || "";
  $("edit-hold-value-row").hidden = mod.kind !== "slider";
  $("edit-hold-value").value = mod.kind === "slider"
    ? String(mod.holdValue ?? mod.min ?? "")
    : "";
  $("edit-hold-hint").dataset.text = mod.kind === "slider"
    ? "While this key is down, the slider is at the value below. It goes back when you let go."
    : "The cheat is on only while this key is down. A modifier alone (Shift) or a mouse side button works too.";
  $("edit-hold-hint").textContent = $("edit-hold-hint").dataset.text;
  hotkeyClash();
  $("edit-cheat").showModal();
  $("edit-name").select();
}

// Keys this game's other cheats use, upper case. F8 is the Next key of
// Find by playing, so it is never offered.
function usedHotkeys(gameId, exceptId) {
  const used = new Set(["F8"]);
  const mods = state.detail?.id === gameId ? state.detail.mods || [] : [];
  for (const m of mods) {
    if (m.id === exceptId) continue;
    for (const k of [m.hotkey, m.hotkeyDown, m.holdHotkey]) if (k) used.add(k.toUpperCase());
  }
  return used;
}

// The first key no other cheat of the game uses: F1-F12, then Ctrl+F1-F12,
// then Ctrl+Num0-9.
function freeHotkey(gameId, exceptId) {
  const used = usedHotkeys(gameId, exceptId);
  const keys = [];
  for (let i = 1; i <= 12; i++) keys.push(`F${i}`);
  for (let i = 1; i <= 12; i++) keys.push(`Ctrl+F${i}`);
  for (let i = 0; i <= 9; i++) keys.push(`Ctrl+Num${i}`);
  return keys.find((k) => !used.has(k.toUpperCase())) || null;
}

// Says under the hotkey field when another cheat of the game has that key.
function hotkeyClash() {
  if (!editing) return;
  // Who else uses a key: another cheat, Find by playing, or this cheat's
  // other key field.
  const user = (key, ownOther) => {
    if (!key) return null;
    const upper = key.toUpperCase();
    if (upper === "F8") return "Find by playing (Next)";
    if (ownOther && ownOther.toUpperCase() === upper) return "this cheat's other key";
    return (state.detail?.mods || []).find((m) => m.id !== editing.mod.id
      && [m.hotkey, m.hotkeyDown, m.holdHotkey].some((k) => k && k.toUpperCase() === upper))?.name || null;
  };
  const hotkey = $("edit-hotkey").value;
  const hold = $("edit-hold-row").hidden ? "" : $("edit-hold").value;
  const note = $("edit-hotkey-note");
  const holdNote = $("edit-hold-hint");
  const keyOther = user(hotkey, null);
  note.textContent = keyOther ? `${hotkey} is already used by ${keyOther}. Pick another key, or press Free key.` : "Press the keys you want. Backspace clears it.";
  note.classList.toggle("warn", Boolean(keyOther));
  const holdOther = user(hold, hotkey);
  if (holdOther) holdNote.textContent = `${hold} is already used by ${holdOther}. Pick another key to hold.`;
  else if (holdNote.dataset.text) holdNote.textContent = holdNote.dataset.text;
  holdNote.classList.toggle("warn", Boolean(holdOther));
}

// A key press as mod files write hotkeys (F5, Ctrl+Num1), or null. With
// `alone`, a modifier pressed by itself counts too (a key to hold: Shift).
function hotkeyText(e, alone = false) {
  let key = null;
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(e.code)) key = e.code;
  else if (/^Key[A-Z]$/.test(e.code)) key = e.code.slice(3);
  else if (/^Digit[0-9]$/.test(e.code)) key = e.code.slice(5);
  else if (/^Numpad[0-9]$/.test(e.code)) key = `Num${e.code.slice(6)}`;
  else if (alone) {
    const modifier = { Shift: "Shift", Control: "Ctrl", Alt: "Alt" }[e.key];
    if (modifier) {
      const others = [e.ctrlKey && modifier !== "Ctrl" && "Ctrl", e.altKey && modifier !== "Alt" && "Alt", e.shiftKey && modifier !== "Shift" && "Shift"].filter(Boolean);
      return [...others, modifier].join("+");
    }
  }
  if (!key) return null;
  return `${e.ctrlKey ? "Ctrl+" : ""}${e.altKey ? "Alt+" : ""}${e.shiftKey ? "Shift+" : ""}${key}`;
}

// A mouse side button as mod files write it (Mouse4, Ctrl+Mouse5), or null.
function mouseKeyText(e) {
  const key = e.button === 3 ? "Mouse4" : e.button === 4 ? "Mouse5" : null;
  if (!key) return null;
  return `${e.ctrlKey ? "Ctrl+" : ""}${e.altKey ? "Alt+" : ""}${e.shiftKey ? "Shift+" : ""}${key}`;
}

async function saveEdit() {
  if (!editing) return;
  const { gameId, mod } = editing;
  const name = $("edit-name").value.trim();
  if (!name) return toast("A cheat needs a name.", "error");
  const raw = $("edit-value").value;
  const value = $("edit-value-row").hidden || raw === "" ? null : Number(raw);
  if (value !== null && !Number.isFinite(value)) return toast("The value must be a number.", "error");
  if (value !== null && isExperimental(gameId, mod)) {
    const now = state.session?.gameId === gameId ? state.session.values?.[mod.id] : undefined;
    if (typeof now === "number" && Math.abs(value) > Math.max(Math.abs(now) * 10, Math.abs(now) + 100)
      && !confirm(`${mod.name} is ${formatValue(now)} in the game now. This cheat is not tested yet, and a value as big as ${formatValue(value)} can crash a game. Save it anyway?`)) return;
  }
  const hotkey = $("edit-hotkey").value || null;
  const holdHotkey = $("edit-hold-row").hidden ? null : $("edit-hold").value || null;
  const rawHold = $("edit-hold-value").value;
  const holdValue = $("edit-hold-value-row").hidden || rawHold === "" ? null : Number(rawHold);
  if (holdValue !== null && !Number.isFinite(holdValue)) return toast("The value to hold must be a number.", "error");
  if (holdHotkey && mod.kind === "slider" && holdValue === null) return toast("Pick the value the slider has while the key is down.", "error");
  const refillBelow = $("edit-refill-row").hidden || $("edit-refill").value === "" ? null : Number($("edit-refill").value);
  await busy("edit", $("edit-save"), async () => {
    await invoke("edit_mod", { gameId, modId: mod.id, edit: { name, value, hotkey, holdHotkey, holdValue, refillBelow } });
    state.detail = await invoke("game_detail", { id: gameId });
    $("edit-cheat").close();
    editing = null;
    const on = state.session?.gameId === gameId && state.session.active?.includes(mod.id);
    const changed = (value !== null && value !== mod.value) || refillBelow !== (mod.refillBelow ?? null);
    toast(on && changed
      ? `Saved. ${name} is on: switch it off and on again to use the new value.`
      : `Saved ${name}.`, "ok", { label: "Undo", run: () => undoFileChange(gameId, `${mod.name} is as it was.`) });
  });
}

function addFound(button) {
  const id = state.detail.id;
  const indexes = [...state.finder.picked];
  return busy("add-found", button, async () => {
    const path = await invoke("add_found", { indexes });
    state.finder = { open: false, gameId: null, items: [], best: [], more: [], groups: [], picked: new Set() };
    state.detail = await invoke("game_detail", { id });
    toast(`Added ${indexes.length} cheat${indexes.length === 1 ? "" : "s"}. Saved in ${path}. Edit that file to rename them or share it.`, "ok");
  });
}

// ---------- Rendering ----------

// Polls re-render often. Wait while the user drags a slider or types a
// value, so the control is not reset under them.
let dragging = false;
document.addEventListener("pointerdown", (e) => { dragging = e.target instanceof HTMLInputElement && e.target.type === "range"; });
document.addEventListener("pointerup", () => { dragging = false; render(); });

function render() {
  const active = document.activeElement;
  const typing = active instanceof HTMLInputElement && ["number", "search", "password"].includes(active.type) && active.id !== "search";
  if (dragging || typing) return;
  renderList();
  renderGame();
  renderPreview();
  renderScan();
  renderModdable();
}

const STORE_LABELS = { steam: "Steam", epic: "Epic Games", ea: "EA app", ubisoft: "Ubisoft Connect" };

const MADE_FROM = { demo: "Made from the demo", "dedicated-server": "Made from the free server" };
const ENGINE_LABELS = { "unity-mono": "Unity", "unity-il2cpp": "Unity IL2CPP", unreal: "Unreal", dotnet: ".NET", source: "Source", frostbite: "Frostbite", "re-engine": "RE Engine", godot: "Godot", creation: "Creation", other: "Other engine" };

// Lists the games every store installed on this computer. Reads local files only.
async function scanGames(button) {
  await busy("scan", button, async () => {
    state.scan.open = true;
    state.moddable.open = false;
    state.scan.loading = true;
    state.scan.progress = null;
    render();
    try {
      state.scan.games = sameGamesOnce(await invoke("scan_games"));
    } finally {
      state.scan.loading = false;
      render();
    }
  });
}

// My games: opens the list, scanning the first time only (Scan again
// scans anew).
async function openMyGames(button) {
  remember();
  // Already read, or being read at start: the page shows the list or how
  // the reading goes.
  if (state.scan.games || state.scan.loading) {
    state.scan.open = true;
    state.moddable.open = false;
    render();
    return;
  }
  await scanGames(button);
}

async function addScanned(game, button) {
  await busy(`scan-add-${game.key}`, button, async () => {
    const id = await invoke("add_scanned_game", { key: game.key });
    // It is one of your games now, no longer one to add.
    game.status = { state: "ready", game_id: id };
    await refreshList();
    toast(`${game.name} added.`);
    await select(id);
  });
}

const SCAN_TABS = [
  { id: "all", title: "All" },
  { id: "ready", title: "Cheats ready" },
  { id: "find-values", title: "Find cheats" },
  { id: "memory-only", title: "By playing" },
  { id: "blocked", title: "Blocked" },
  { id: "software", title: "Software" },
  { id: "hidden", title: "Hidden" },
];

// Games the user hid from the library, by scan key (the game's folder).
function isHidden(game) {
  return state.hidden.has(game.key);
}

// A game shown in the library and the sidebar: not software Steam lists
// as an application or tool, and not hidden by the user.
function inLibrary(game) {
  return !game.software && !isHidden(game);
}

function inTab(tab, game) {
  if (tab === "hidden") return isHidden(game);
  if (tab === "software") return game.software && !isHidden(game);
  return inLibrary(game) && (tab === "all" || game.status.state === tab);
}

function setHidden(game, hide) {
  if (hide) state.hidden.add(game.key);
  else state.hidden.delete(game.key);
  localStorage.setItem("zazam-hidden", JSON.stringify([...state.hidden]));
  toast(hide ? `${game.name} is hidden. Find it under Hidden in My games.` : `${game.name} is back in your games.`);
  render();
}

// Only what sets a game apart gets a mark on its cover: most games are
// found by playing, so that says nothing there.
const STATUS_PILLS = {
  "ready": "Cheats ready",
  "find-values": "Find cheats",
  "blocked": "Blocked",
};

// What Zazam can do with a game, under its cover.
function coverWhat(game) {
  const s = game.status;
  if (s.state === "ready") {
    const mine = state.games.find((g) => g.id === s.game_id);
    return mine?.modCount ? `${mine.modCount} cheats` : "Cheats ready";
  }
  if (s.state === "find-values") return "Find values";
  if (s.state === "blocked") return "Anti-cheat";
  return "Find by playing";
}

// One game installed from two stores (Brawlhalla on Steam and on Ubisoft
// Connect) is one cover: the copy Zazam can do the most with, and both
// stores under it.
function sameGamesOnce(games) {
  const rank = ["ready", "find-values", "memory-only", "blocked"];
  const byName = new Map();
  for (const game of games) {
    const name = game.name.trim().toLowerCase();
    const kept = byName.get(name);
    if (!kept) {
      byName.set(name, { ...game, stores: [game.store] });
      continue;
    }
    if (!kept.stores.includes(game.store)) kept.stores.push(game.store);
    if (rank.indexOf(game.status.state) < rank.indexOf(kept.status.state)) {
      byName.set(name, { ...game, stores: kept.stores });
    }
  }
  return [...byName.values()];
}

// One game on the wall: its tall cover from Steam (or its name on colours
// picked from it), what Zazam can do with it, and where a click goes.
function coverCard(game) {
  const s = game.status;
  const url = artFor("scan-cover", game.key);
  const hue = hash(game.name) % 360;
  const open = s.state === "ready" ? () => select(s.game_id)
    : s.state === "blocked" ? null
    : () => openPreview(game.key);
  const art = url
    ? el("img", { src: url, alt: "", draggable: "false" })
    : el("span", { class: "cover-name", text: game.name });
  const card = el("button", {
    class: `cover cover-${s.state}`, type: "button", disabled: !open,
    title: s.state === "blocked" ? s.reason : undefined,
    onclick: open || undefined,
  },
    el("span", { class: "cover-art", "aria-hidden": "true" }, art),
    STATUS_PILLS[s.state] ? el("span", { class: `pill pill-${s.state}`, text: STATUS_PILLS[s.state] }) : null,
  );
  if (!url) {
    card.style.setProperty("--a", `hsl(${hue} 42% 30%)`);
    card.style.setProperty("--b", `hsl(${(hue + 40) % 360} 38% 14%)`);
  }
  const hidden = isHidden(game);
  const hide = el("button", {
    class: "cover-hide", type: "button",
    title: hidden ? "Show in your games again" : "Hide from your games",
    "aria-label": hidden ? `Show ${game.name} again` : `Hide ${game.name}`,
    onclick: () => setHidden(game, !hidden),
  }, icon(hidden ? "add" : "close", 14));
  return el("li", { class: "cover-item" }, card, hide,
    el("span", { class: "cover-title", text: game.name }),
    el("span", { class: "cover-sub", title: ENGINE_LABELS[game.engine] || "", text: `${coverWhat(game)} · ${(game.stores || [game.store]).map((st) => STORE_LABELS[st] || st).join(" + ")}` }));
}

function renderScan() {
  const section = $("scan");
  section.hidden = !state.scan.open;
  if (!state.scan.open) return;
  const groups = $("scan-groups");
  const games = state.scan.games || [];
  const filter = state.scan.filter.trim().toLowerCase();
  const named = games.filter((g) => !filter || g.name.toLowerCase().includes(filter));
  patch($("scan-tabs"), SCAN_TABS.flatMap((t) => {
    const count = named.filter((g) => inTab(t.id, g)).length;
    if (!count && (t.id === "software" || t.id === "hidden") && state.scan.tab !== t.id) return [];
    return el("button", {
      class: "tab", type: "button", role: "tab",
      "aria-selected": state.scan.tab === t.id ? "true" : "false",
      onclick: () => { state.scan.tab = t.id; renderScan(); },
    }, t.title, el("span", { class: "count", text: String(count) }));
  }));
  if (state.scan.loading && !state.scan.games) {
    patch(groups, scanLoading());
    return;
  }
  if (!games.length) {
    patch(groups, [el("p", { class: "muted", text: "Zazam found no games from Steam, Epic Games, the EA app or Ubisoft Connect on this computer." })]);
    return;
  }
  const order = ["ready", "find-values", "memory-only", "blocked"];
  const shown = named
    .filter((g) => inTab(state.scan.tab, g))
    .sort((a, b) => order.indexOf(a.status.state) - order.indexOf(b.status.state) || a.name.localeCompare(b.name));
  patch(groups, shown.length
    ? [el("ul", { class: "cover-wall" }, shown.map(coverCard))]
    : [el("p", { class: "muted", text: "No games match." })]);
}

// While the stores are read: a bar, each store as it is done, and grey
// covers where the games will be.
function scanLoading() {
  const p = state.scan.progress || { stores: {}, done: 0, total: 0 };
  const order = ["steam", "epic", "ea", "ubisoft"];
  const storesDone = order.filter((st) => st in p.stores).length;
  // The stores are the first fifth of the work, the games the rest.
  const share = p.total ? 0.2 + 0.8 * (p.done / p.total) : 0.2 * (storesDone / order.length);
  const now = order.find((st) => !(st in p.stores));
  const chips = order.map((st) => {
    const done = st in p.stores;
    const text = done ? `${STORE_LABELS[st]} · ${p.stores[st]}` : STORE_LABELS[st];
    return el("span", { class: done ? "done" : st === now ? "now" : "" }, text);
  });
  if (p.total) chips.push(el("span", { class: "now" }, `Checking games ${p.done} of ${p.total}`));
  const covers = Array.from({ length: 12 }, () => el("li", { class: "cover-item", "aria-hidden": "true" },
    el("div", { class: "cover skel" }), el("div", { class: "skel skel-line" }), el("div", { class: "skel skel-line short" })));
  // Inline styles are not allowed (CSP): the width goes through the CSSOM.
  const fill = el("span");
  fill.style.width = `${Math.round(Math.max(share, 0.04) * 100)}%`;
  return [
    el("div", { class: "scan-loading", role: "status", "aria-label": "Reading your games" },
      el("div", { class: "scan-bar" }, fill),
      el("div", { class: "scan-stores" }, chips)),
    el("ul", { class: "cover-wall" }, covers),
  ];
}

const MODDABLE_TABS = [
  { id: "all", title: "All" },
  { id: "new", title: "New" },
  { id: "yours", title: "Your games" },
  { id: "other", title: "Not in your library" },
  { id: "help", title: "Help test" },
];

// The icons on a Moddable games cover, by what the cheats change.
const FEATURE_ICONS = {
  health: ["heart", "Health"], stamina: ["bolt", "Stamina, hunger and the like"], ammo: ["combat", "Ammo"],
  money: ["coin", "Money"], speed: ["movement", "Speed"], items: ["inventory", "Items and resources"],
};

// Games read from outside need nothing installed; Unity Mono games need
// Set up once (BepInEx and the Zazam plugin).
function easeOf(game) {
  return game.engine === "unity-mono"
    ? { cls: "ease-setup", text: "Set up once", tip: "Zazam puts its plugin into the game once (Set up)." }
    : { cls: "ease-ready", text: "No setup", tip: "Zazam reads the game from outside: nothing to install." };
}

// One game with ready-made cheats on the Moddable games wall. A click opens
// its page, which lists the cheats even when the game is not here.
function moddableCard(game) {
  const url = artFor("game-cover", game.id);
  const hue = hash(game.name) % 360;
  const art = url
    ? el("img", { src: url, alt: "", draggable: "false" })
    : el("span", { class: "cover-name", text: game.name });
  const ease = easeOf(game);
  const isNew = state.moddable.fresh.has(game.id);
  const card = el("button", {
    class: `cover cover-mod ${game.owned ? "cover-ready" : "cover-other"}`, type: "button",
    onclick: () => select(game.id),
  },
    el("span", { class: "cover-art", "aria-hidden": "true" }, art),
    game.owned ? el("span", { class: "pill pill-ready", text: "Yours" }) : null,
    isNew ? el("span", { class: "pill pill-new", text: "New" }) : null,
    el("span", { class: `ease ${ease.cls}`, title: ease.tip, text: ease.text }),
    (game.features || []).length
      ? el("span", { class: "features" }, ...game.features.map((f) => el("span", { class: "feature", title: FEATURE_ICONS[f][1], "aria-label": FEATURE_ICONS[f][1] }, icon(FEATURE_ICONS[f][0], 14))))
      : null,
  );
  if (!url) {
    card.style.setProperty("--a", `hsl(${hue} 42% 30%)`);
    card.style.setProperty("--b", `hsl(${(hue + 40) % 360} 38% 14%)`);
  }
  const count = `${game.modCount} cheat${game.modCount === 1 ? "" : "s"}`;
  return el("li", { class: "cover-item" }, card,
    el("span", { class: "cover-title", text: game.name }),
    el("span", { class: "cover-sub", text: `${ENGINE_LABELS[game.engine] || ""} · ${count} · ${game.verifiedCount ? "tested" : game.madeFrom === "demo" ? "from the demo" : "untested"}` }));
}

function renderModdable() {
  const section = $("moddable");
  section.hidden = !state.moddable.open;
  if (!state.moddable.open) return;
  const filter = state.moddable.filter.trim().toLowerCase();
  // Ready-made cheats only: a game the user added themselves is in the sidebar.
  const games = state.games.filter((g) => !g.userFile && (!filter || g.name.toLowerCase().includes(filter)));
  const inTab = (tab, g) => {
    switch (tab) {
      case "new": return state.moddable.fresh.has(g.id);
      case "yours": return !!g.owned;
      case "other": return !g.owned;
      case "help": return !!g.owned && g.verifiedCount < g.modCount;
      default: return true;
    }
  };
  patch($("moddable-tabs"), MODDABLE_TABS.flatMap((t) => t.id === "new" && !state.moddable.fresh.size && state.moddable.tab !== "new" ? [] : el("button", {
    class: "tab", type: "button", role: "tab",
    "aria-selected": state.moddable.tab === t.id ? "true" : "false",
    onclick: () => { state.moddable.tab = t.id; renderModdable(); },
  }, t.title, el("span", { class: "count", text: String(games.filter((g) => inTab(t.id, g)).length) }))));
  const shown = games
    .filter((g) => inTab(state.moddable.tab, g))
    .sort((a, b) => (b.owned - a.owned) || a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
  patch($("moddable-groups"), shown.length
    ? [el("ul", { class: "cover-wall" }, shown.map(moddableCard))]
    : [el("p", { class: "muted", text: "No games match." })]);
}

// The sidebar's order: games with cheats first, or all A to Z.
// How many recently played games show above the full list.
const RECENT_COUNT = 5;

const SORTS = { cheats: "Games with cheats first", recent: "Last played first", az: "A to Z" };
const SORT_NEXT = { cheats: "recent", recent: "az", az: "cheats" };

// When Steam says a game was last played, in seconds since 1970 (0: never).
function lastPlayed(steamAppId) {
  return (steamAppId && state.play[steamAppId]?.lastPlayed) || 0;
}

// A small square icon for the sidebar: the game's own icon, or its initials.
function miniIcon(name, kind, id) {
  const url = artFor(`${kind}-icon`, id);
  if (url) return el("span", { class: "mini mini-art", "aria-hidden": "true" }, el("img", { src: url, alt: "", draggable: "false" }));
  const node = el("span", { class: "mini", "aria-hidden": "true", text: monogram(name) });
  const hue = hash(name) % 360;
  node.style.setProperty("--a", `hsl(${hue} 45% 38%)`);
  node.style.setProperty("--b", `hsl(${(hue + 40) % 360} 40% 18%)`);
  return node;
}

// Every game in one list: the ones with cheats, and every other game on
// this computer Zazam can work with (open one to add it).
function renderList() {
  const list = $("game-list");
  $("nav-home").setAttribute("aria-current", !state.selected && !state.preview && !state.scan.open && !state.moddable.open ? "page" : "false");
  $("scan-games").setAttribute("aria-current", state.scan.open ? "page" : "false");
  $("nav-moddable").setAttribute("aria-current", state.moddable.open ? "page" : "false");
  const filter = state.filter.trim().toLowerCase();
  const matches = (name) => !filter || name.toLowerCase().includes(filter);
  // Built-in cheats for games the user does not have wait under Moddable games.
  const rows = state.games.filter((g) => g.owned).map((g) => ({ name: g.name, added: true, game: g }));
  for (const g of state.scan.games || []) {
    if ((g.status.state === "find-values" || g.status.state === "memory-only") && inLibrary(g)) rows.push({ name: g.name, added: false, game: g });
  }
  $("game-count").textContent = rows.length ? String(rows.length) : "";
  const byName = (a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
  const byRecent = (a, b) => (lastPlayed(b.game.steamAppId) - lastPlayed(a.game.steamAppId)) || byName(a, b);
  rows.sort(state.sort === "az" ? byName : state.sort === "recent" ? byRecent : (a, b) => (b.added - a.added) || byName(a, b));
  const row = ({ added, game: g }) => {
    if (added) {
      const live = state.session && state.session.gameId === g.id && !state.session.ended;
      const status = live ? "Cheats live" : g.running ? "Running" : setupLabel(g.setup);
      return el("li", {},
        el("button", {
          class: "game-row", type: "button", title: `${g.name}: ${status}`,
          "aria-current": g.id === state.selected && !state.scan.open ? "true" : "false",
          onclick: () => (g.id !== state.selected || state.scan.open) && select(g.id),
        },
          miniIcon(g.name, "game", g.id),
          el("span", { class: "name", text: g.name }),
          live || g.running ? el("span", { class: `dot ${live ? "dot-live" : "running"}` }) : null));
    }
    const how = g.status.state === "memory-only" ? "find cheats by playing" : "Zazam can look for cheats";
    return el("li", {},
      el("button", {
        class: "game-row other", type: "button", title: `${g.name}: not added yet, ${how}`,
        "aria-current": g.key === state.preview ? "true" : "false",
        onclick: () => openPreview(g.key),
      },
        miniIcon(g.name, "scan", g.key),
        el("span", { class: "name", text: g.name }),
        el("span", { class: "add-mark", "aria-hidden": "true" }, icon("add", 14))));
  };
  const items = rows.filter((r) => matches(r.name)).map(row);
  // The last few games played, above the full list (not while searching,
  // nor when the list is already sorted by last played).
  if (!filter && state.sort !== "recent") {
    const recent = rows.filter((r) => lastPlayed(r.game.steamAppId) > 0).sort(byRecent).slice(0, RECENT_COUNT);
    if (recent.length) {
      items.unshift(
        el("li", { class: "list-head", text: "Recent" }),
        ...recent.map(row),
        el("li", { class: "list-head", text: "All" }));
    }
  }
  if (!items.length && rows.length) items.push(el("li", { class: "list-empty", text: "No game matches." }));
  for (const problem of state.problems) items.push(el("li", { class: "list-empty", text: `Skipped ${problem}` }));
  if (state.scan.loading && !state.scan.games) {
    items.push(el("li", { class: "list-empty list-loading", text: "Looking for your other games…" }));
  } else if (!rows.length) {
    items.push(el("li", { class: "list-empty", text: "No games yet. Add a game or a mod file to get started." }));
  }
  patch(list, items);
}

function setupLabel(setup) {
  switch (setup.state) {
    case "ready": return "Ready";
    case "not-needed": return "Ready";
    case "outside": return "Ready";
    case "needs-setup": return "Needs setup";
    case "not-found": return "Not found";
    default: return "Cannot set up";
  }
}

function renderGame() {
  renderTint();
  const game = state.detail;
  const elsewhere = state.scan.open || state.moddable.open || !!state.preview;
  $("empty").hidden = !!game || elsewhere;
  $("game").hidden = !game || elsewhere;
  if (!game) return;

  const live = connectedHere();
  $("hero-tile").replaceWith(Object.assign(tile(game.name, true, { kind: "game", id: game.id }), { id: "hero-tile" }));
  $("game-name").textContent = game.name;
  renderHero(game);
  const chips = [ENGINES[game.engine] || game.engine, game.exe];
  if (game.steamAppId) chips.push("Steam");
  const played = game.steamAppId ? state.play[game.steamAppId] : null;
  if (played?.minutes) chips.push(`${playTime(played.minutes)} played`);
  if (played?.lastPlayed) chips.push(`Last played ${ago(played.lastPlayed)}`);
  if (game.userFile) chips.push("Your mod file");
  if (!game.owned) chips.push("Not in your library");
  if (game.madeFrom) chips.push(MADE_FROM[game.madeFrom]);
  if (!game.userFile) chips.push(game.verifiedCount ? `${game.verifiedCount} of ${game.modCount} tested in the game` : "Not tested in the game yet");
  if (live && state.session.unityVersion) chips.push(`Unity ${state.session.unityVersion}`);
  patch($("game-chips"), chips.map((c) => el("span", { class: "chip", text: c })));
  $("live").classList.toggle("off", !live);
  $("live-text").textContent = live ? "Cheats live" : "Not connected";

  renderSteps(game, live);

  const oldPlugin = live && state.session.pluginOld
    ? "This game still runs an older Zazam plugin. Start the game again to use the new one (Refill needs it)."
    : null;
  const notice = live && (state.session.notice || oldPlugin);
  $("notice").hidden = !notice;
  $("notice").className = state.session && state.session.online ? "notice warn" : "notice";
  $("notice").textContent = notice || "";
  renderExeNote(game);
  if (live && game.build && game.mods.length) noteBuild(game);
  const updateNote = state.updated.has(game.id)
    ? "This game has updated since you last used these cheats. If one does nothing now, press Find values (or Find by playing) to find it again."
    : null;
  const versionText = [game.versionNote, updateNote].filter(Boolean).join(" ");
  $("version-note").hidden = !versionText;
  $("version-note").textContent = versionText;

  renderCheats(game, live);
  renderFinder(game, live);
  renderPlayfind(game, live);
  renderSaves();

  $("multiplayer-note").hidden = !game.hasMultiplayer;
  $("multiplayer-note").textContent = game.coOp
    ? "Cheats work in single player and in co-op with friends, also in a friend's game. Never use them in competitive online play."
    : "This game's cheats switch off by themselves when it goes online.";
  $("game-meta").textContent = `Cheats by ${game.author}.${game.path ? ` Game: ${game.path}` : ""}`;
  const installed = game.setup.state === "ready" || game.setup.state === "needs-setup"
    || (game.setup.state === "outside" && game.setup.bepinex);
  $("remove-setup").hidden = !installed || game.engine === "memory";
}

function step(n, title, status, text, ...actions) {
  return el("li", { class: `step ${status}` },
    el("div", { class: "step-top" },
      el("span", { class: "step-num" }, status === "done" ? icon("check", 14) : status === "blocked" ? "!" : String(n)),
      el("span", { class: "step-title", text: title })),
    el("div", { class: "step-text", text }),
    actions.length ? el("div", { class: "step-actions" }, ...actions) : null);
}

function renderSteps(game, live) {
  // Zazam refuses to connect to a game with anti-cheat: say so up front
  // instead of after the player has started the game.
  if (game.antiCheat) {
    patch($("steps"), [step(1, "Blocked", "blocked",
      `${game.name} comes with ${game.antiCheat}. Zazam does not connect to games with anti-cheat, because anti-cheat can ban the accounts that use cheats.`,
      el("button", { class: "ghost", type: "button", text: "Open game folder",
        onclick: () => invoke("open_game_folder", { id: game.id }).catch((e) => toast(errorText(e), "error")) }))]);
    return;
  }
  const setupState = game.setup.state;
  const ready = CONNECTABLE.includes(setupState);
  const steps = [];

  // 1. Set up.
  if (setupState === "not-needed") {
    steps.push(step(1, "Set up", "done", "Nothing to install. Zazam works with this game's memory directly."));
  } else if (setupState === "ready") {
    steps.push(step(1, "Set up", "done", "The Zazam plugin is installed in the game."));
  } else if (setupState === "outside") {
    // An IL2CPP game: read from outside, the plugin only adds a few cheats.
    const { canSetUp, bepinex, detail } = game.setup;
    const more = detail ? ` ${detail}`
      : canSetUp ? " Set up adds the Zazam plugin for the few cheats that need it, like game speed." : "";
    steps.push(step(1, "Set up", bepinex && !canSetUp ? "current" : "done",
      `Nothing to install: Zazam reads this game from outside.${more}`,
      ...(canSetUp ? [el("button", { class: "ghost", type: "button", onclick: (e) => setup(e.currentTarget), text: "Set up game" })] : [])));
  } else if (setupState === "needs-setup") {
    steps.push(step(1, "Set up", "current",
      "One click installs BepInEx and the Zazam plugin into the game folder. You can remove them again at any time.",
      el("button", { class: "primary", type: "button", onclick: (e) => setup(e.currentTarget), text: "Set up game" })));
  } else if (setupState === "not-found") {
    steps.push(step(1, "Set up", "current",
      `Zazam could not find ${game.exe}. Start the game once, or show Zazam where it is.`,
      el("button", { class: "ghost", type: "button", onclick: (e) => locateGame(e.currentTarget), text: "Locate game…" })));
  } else {
    steps.push(step(1, "Set up", "blocked", game.setup.detail || "Zazam cannot set up this game.",
      el("button", { class: "ghost", type: "button", text: "Open game folder",
        onclick: () => invoke("open_game_folder", { id: game.id }).catch((e) => toast(errorText(e), "error")) }),
      el("button", { class: "ghost", type: "button", onclick: (e) => locateGame(e.currentTarget), text: "Wrong exe?" })));
  }

  // 2. Start the game.
  if (game.running) {
    steps.push(step(2, "Start the game", "done", `${game.name} is running.`));
  } else {
    steps.push(step(2, "Start the game", ready ? "current" : "",
      ready ? "Start the game. Zazam connects by itself when it is running." : "Set the game up first.",
      el("button", { class: ready ? "primary" : "ghost", type: "button", disabled: !ready && !game.steamAppId, onclick: (e) => launch(e.currentTarget), text: "Play" })));
  }

  // 3. Connect.
  if (live) {
    const plugin = state.session.outside ? "Read from outside, no plugin. "
      : state.session.pluginVersion ? `Plugin ${state.session.pluginVersion}. ` : "";
    steps.push(step(3, "Connect", "done", `${plugin}Switch cheats on below.`,
      el("button", { class: "ghost", type: "button", onclick: (e) => disconnect(e.currentTarget), text: "Disconnect" })));
  } else if (state.session && state.session.gameId !== game.id) {
    steps.push(step(3, "Connect", "", "Zazam is connected to another game. Connecting here disconnects that one.",
      el("button", { class: "ghost", type: "button", disabled: !game.running || !ready, onclick: (e) => connect(e.currentTarget, false), text: "Connect" })));
  } else if (game.running && ready) {
    const waiting = state.busy.has("attach") || state.auto.tries < AUTO_CONNECT_TRIES;
    const loading = setupState === "outside" ? "Waiting for the game to load…" : "Waiting for the game to load Zazam…";
    const text = state.auto.error
      ? (waiting ? `${loading} ${state.auto.error}` : state.auto.error)
      : "Connecting to the game…";
    steps.push(step(3, "Connect", "current", text,
      el("button", { class: "primary", type: "button", onclick: (e) => connect(e.currentTarget, false), text: "Connect now" })));
  } else {
    steps.push(step(3, "Connect", "", "Happens by itself once the game is running."));
  }
  patch($("steps"), steps);
}

function renderCheats(game, live) {
  const container = $("cheats");
  container.classList.toggle("locked", !live);
  $("cheats-hint").textContent = live
    ? (state.session.online ? "Paused while online." : "Hotkeys work while you play. Ctrl+Shift+End switches all off.")
    : "Connect to the game to use these.";
  renderPresets(game, live);
  const anyOn = live && (state.session.active || []).length > 0;
  const undo = live ? state.session.undo : null;
  $("undo").hidden = !undo;
  if (undo) {
    $("undo-name").textContent = undo.name;
    $("undo").title = `Put ${undo.name} back to ${undo.before} (Ctrl+Z)`;
    $("undo").disabled = state.busy.has("undo");
  }
  $("all-off").hidden = !anyOn;
  $("all-off").disabled = state.busy.has("all-off");
  renderTestBar(game, live);
  const team = live && state.session.hasTeam;
  $("team").hidden = !team;
  if (team) {
    $("team-input").checked = !!state.session.team;
    $("team-input").disabled = state.busy.has("team") || !!state.session.online;
    $("team").title = "On: health and the other player cheats cover everyone in your game. Works when you play alone or host.";
  }
  const pinned = new Set((state.pins[game.id] || []).filter((id) => game.mods.some((m) => m.id === id)));
  const groups = [];
  const group = (key, label, iconName, mods) => {
    const open = !state.collapsed.has(key);
    groups.push(el("section", { class: open ? "" : "folded" },
      el("h3", { class: "group-title" },
        el("button", {
          class: "group-toggle", type: "button", "aria-expanded": open ? "true" : "false",
          onclick: () => toggleGroup(key),
        }, icon(iconName, 14), label, el("span", { class: "count", text: String(mods.length) }), icon("chevron", 14))),
      open ? el("div", { class: "group" }, ...mods.map((m) => cheatRow(m, live, game.id, pinned.has(m.id)))) : null));
  };
  if (pinned.size) group("pinned", "Pinned", "pin", [...pinned].map((id) => game.mods.find((m) => m.id === id)));
  for (const [key, label] of CATEGORIES) {
    const mods = game.mods.filter((m) => m.category === key && !pinned.has(m.id));
    if (mods.length) group(key, label, key, mods);
  }
  if (!groups.length) {
    const hint = game.engine === "memory"
      ? (live ? "No cheats yet. Find them by playing below." : "No cheats yet. Start the game and connect, then find cheats by playing.")
      : live
        ? "No cheats yet. Load into the game itself (not the main menu) and press Find values."
        : "No cheats yet. Connect to the game, load into it, and press Find values.";
    groups.push(el("p", { class: "hint", text: hint }));
  }
  patch(container, groups);
}

// ---------- Presets ----------

// Cheats a preset can switch: the ones that stay on (freeze and toggle).
const SWITCHED = ["freeze", "toggle", "gain"];

function renderPresets(game, live) {
  const box = $("presets");
  const list = state.presets[game.id] || [];
  const active = live ? state.session.active : [];
  const canSave = live && game.mods.some((m) => SWITCHED.includes(m.kind) && active.includes(m.id));
  box.hidden = !list.length && !canSave;
  if (box.hidden) return;
  const busyNow = state.busy.has("preset");
  const same = (p) => {
    const on = game.mods.filter((m) => SWITCHED.includes(m.kind) && active.includes(m.id)).map((m) => m.id).sort();
    return live && JSON.stringify(on) === JSON.stringify([...p.on].sort());
  };
  const chips = list.map((p, i) => el("span", { class: `preset ${same(p) ? "current" : ""}` },
    el("button", {
      type: "button", text: p.name, disabled: !live || busyNow,
      title: live ? `Switch on: ${p.on.map((id) => game.mods.find((m) => m.id === id)?.name).filter(Boolean).join(", ") || "nothing"}. Everything else goes off.` : "Connect to the game first.",
      onclick: () => applyPreset(game, p),
    }),
    el("button", {
      class: "preset-remove", type: "button", title: `Delete ${p.name}`, "aria-label": `Delete preset ${p.name}`,
      onclick: () => removePreset(game.id, i),
    }, icon("close", 12))));
  patch(box, [
    el("span", { class: "label", text: "Presets" }),
    ...chips,
    canSave ? el("button", { class: "ghost small", type: "button", text: "Save as preset", onclick: () => savePreset(game) }) : null,
  ].filter(Boolean));
}

function savePreset(game) {
  const active = state.session?.active || [];
  const on = game.mods.filter((m) => SWITCHED.includes(m.kind) && active.includes(m.id)).map((m) => m.id);
  const name = (prompt("Name this preset (for example Relaxed or Everything):", "") || "").trim();
  if (!name) return;
  const list = (state.presets[game.id] || []).filter((p) => p.name !== name);
  list.push({ name: name.slice(0, 30), on });
  state.presets[game.id] = list;
  localStorage.setItem("zazam-presets", JSON.stringify(state.presets));
  toast(`Saved ${name}: ${on.length} cheat${on.length === 1 ? "" : "s"}.`, "ok");
  render();
}

function removePreset(gameId, index) {
  const list = state.presets[gameId] || [];
  const p = list[index];
  if (!p || !confirm(`Delete the preset ${p.name}?`)) return;
  list.splice(index, 1);
  state.presets[gameId] = list;
  localStorage.setItem("zazam-presets", JSON.stringify(state.presets));
  render();
}

// Switches the preset's cheats on and every other switched cheat off.
async function applyPreset(game, preset) {
  if (state.busy.has("preset")) return;
  state.busy.add("preset");
  render();
  try {
    const active = () => state.session?.active || [];
    for (const m of game.mods.filter((m) => SWITCHED.includes(m.kind))) {
      const want = preset.on.includes(m.id);
      if (want !== active().includes(m.id)) await modAction(m, want ? "on" : "off");
    }
    toast(`${preset.name} is on.`, "ok");
  } finally {
    state.busy.delete("preset");
    render();
  }
}

function toggleGroup(key) {
  if (state.collapsed.has(key)) state.collapsed.delete(key);
  else state.collapsed.add(key);
  localStorage.setItem("zazam-collapsed", JSON.stringify([...state.collapsed]));
  render();
}

// A cheat Find values made, that the user has not said works yet.
function isExperimental(gameId, mod) {
  return /^Found by (Zazam|playing)/.test(mod.description || "") && !(state.tested[gameId] || []).includes(mod.id);
}

// Looks for a broken cheat's value under a new name (health that became
// _health after a game update) and offers to point the cheat there.
function findFix(gameId, mod, button) {
  return busy(`fix:${mod.id}`, button, async () => {
    toast(`Looking for ${mod.name} under a new name…`);
    const fix = await invoke("find_fix", { gameId, modId: mod.id });
    if (fix.class && fix.path) {
      const now = fix.value != null ? ` (${formatValue(fix.value)} now)` : "";
      if (!confirm(`${mod.name} looks for ${fix.old}, which the game does not have now. Zazam found ${fix.class}.${fix.path}${now}. Use it for this cheat?`)) return;
      await invoke("use_fix", { gameId, modId: mod.id, class: fix.class, path: fix.path, isStatic: fix.isStatic });
      state.detail = await invoke("game_detail", { id: gameId });
      if (state.session?.missing) state.session.missing = state.session.missing.filter((id) => id !== mod.id);
      toast(`${mod.name} uses ${fix.class}.${fix.path} now.`, "ok", { label: "Undo", run: () => undoFileChange(gameId, `${mod.name} is as it was.`) });
    } else if (fix.stillThere) {
      toast(`${mod.name} is in the game under its own name, so nothing needs fixing. Load into the game and switch it on.`, "ok");
    } else {
      toast(`Zazam found nothing with the same name. Press Find values to look for ${mod.name} again.`, "error");
    }
  });
}

function markTested(gameId, modId) {
  state.tested[gameId] = [...new Set([...(state.tested[gameId] || []), modId])];
  localStorage.setItem("zazam-tested", JSON.stringify(state.tested));
  markSuspect(gameId, modId, false);
}

function markSuspect(gameId, modId, on) {
  const marks = { ...(state.suspects[gameId] || {}) };
  if (on) marks[modId] = Date.now();
  else delete marks[modId];
  state.suspects[gameId] = marks;
  localStorage.setItem("zazam-suspects", JSON.stringify(state.suspects));
  render();
}

function togglePin(gameId, modId) {
  const pins = new Set(state.pins[gameId] || []);
  if (pins.has(modId)) pins.delete(modId);
  else pins.add(modId);
  state.pins[gameId] = [...pins];
  localStorage.setItem("zazam-pins", JSON.stringify(state.pins));
  render();
}

function renderFinder(game, live) {
  const canFind = live && game.engine !== "memory";
  const button = $("find-values");
  button.hidden = !canFind;
  button.disabled = state.busy.has("find");
  button.classList.toggle("busy", state.busy.has("find"));
  const open = canFind && state.finder.open && state.finder.gameId === game.id;
  $("finder").hidden = !open;
  if (!open) return;
  const row = (item) => {
    const box = el("input", {
      type: "checkbox", "aria-label": item.cheatName, disabled: item.known,
      onchange: (e) => {
        if (e.currentTarget.checked) state.finder.picked.add(item.index);
        else state.finder.picked.delete(item.index);
        $("finder-add").disabled = !state.finder.picked.size;
      },
    });
    box.checked = state.finder.picked.has(item.index);
    const where = `${item.class}.${item.path}${item.isStatic ? " (static)" : ""}${item.count > 1 ? ` · ${item.count} objects` : ""}`;
    const value = item.value === undefined || item.value === null ? "" : `Now ${formatValue(item.value)}`;
    return el("li", { class: `found ${item.known ? "known" : ""}`, "data-picked": String(box.checked) },
      el("label", { class: "found-pick" }, box,
        el("div", {},
          el("div", { class: "cheat-name" }, item.cheatName,
            el("span", { class: "chip", text: item.kindLabel || KIND_LABELS[item.kind] || item.kind.replace(/^switch-/, "") })),
          el("div", { class: "cheat-meta", text: item.known ? `${where} · already a cheat` : where }))),
      el("span", { class: "found-value", text: value }),
      item.known ? null : el("button", { class: "link small", type: "button", text: "Make cheat…", title: "Pick its name, kind and hotkey yourself", onclick: () => openNewCheat(game, item) }));
  };
  const best = (state.finder.best || []).map(row);
  if (!best.length) best.push(el("li", { class: "list-empty", text: "Nothing found. Load into the game itself (not the main menu) and press Find values again." }));
  patch($("finder-list"), best);
  const more = state.finder.more || [];
  $("finder-more").hidden = !more.length;
  $("finder-more-title").textContent = `More candidates (${more.length})`;
  patch($("finder-more-list"), more.map(row));
  patch($("finder-groups"), coverage(state.finder.groups || [], true));
  $("finder-add").disabled = !state.finder.picked.size || state.busy.has("add-found");
}

// ---------- Find by playing ----------

// What each group of cheats has: found by name (✓), or searches that find
// it by playing. `found` false shows everything as still to find.
function coverage(groups, named) {
  if (!groups.length) return [];
  const rows = groups.map((g) => el("div", { class: "cov-group" },
    el("div", { class: "cov-name", text: g.name }),
    el("ul", { class: "cov-wants" }, g.wants.map((w) => el("li", { class: `cov-want ${w.found ? "found" : ""}` },
      el("span", { class: "cov-mark", text: w.found ? "✓" : "·" }),
      el("span", { class: "cov-label", text: w.label }),
      w.found ? null : el("span", { class: "cov-guides" },
        w.guides.length
          ? w.guides.map((guide) => el("button", { class: "link small", type: "button", text: guide.label, title: "Find it by playing", onclick: (e) => openGuide(guide.id, e.currentTarget) }))
          : el("span", { class: "muted", text: named ? "Not found by name" : "Not yet by playing" })))))));
  const note = named
    ? "Not everything is in every game. When the game has something that was not found by name, find it by playing."
    : "This game's values have no names Zazam can read, so you find them by playing: Zazam tells you what to do, step by step.";
  return [el("p", { class: "hint", text: note }), ...rows];
}

async function loadGuides() {
  if (!state.playfind.groups) state.playfind.groups = await invoke("value_guides");
  return state.playfind.groups;
}

async function openGuide(id, button) {
  await busy("guided", button, async () => {
    state.session = await invoke("guided_search", { arg: { step: "open", guide: id } });
    state.playfind.open = true;
  });
  render();
}

async function guidedStep(arg, button) {
  await busy("guided", button, async () => {
    if (arg.step === "start" || arg.step === "number") toast("Searching the game's memory… this can take a few seconds.");
    state.session = await invoke("guided_search", { arg });
  });
  render();
}

async function saveFound(kept, button) {
  await busy(`save-found-${kept.address}`, button, async () => {
    const id = state.detail.id;
    const path = await invoke("save_found", { address: kept.address });
    state.detail = await invoke("game_detail", { id });
    toast(`Saved as a cheat in ${path}.`, "ok");
  });
  render();
}

const hex = (n) => `0x${n.toString(16).toUpperCase()}`;

// The value a found place is kept at or set to, to start from.
function suggestedValue(g, hit) {
  switch (g.useAs) {
    case "zero": return 0;
    case "slider": return Math.round(hit.value * 2 * 100) / 100 || 10;
    case "set": return hit.valueType.startsWith("f") ? 99999 : 999999;
    default: return hit.value;
  }
}

function hitRow(g, hit) {
  const input = el("input", { type: "number", step: "any", value: String(suggestedValue(g, hit)), "aria-label": "Value", class: "hit-value" });
  const use = (freeze) => (e) => guidedStep({ step: "use", address: hit.address, valueType: hit.valueType, value: Number(input.value), freeze }, e.currentTarget);
  return el("li", { class: "found" },
    el("div", {},
      el("div", { class: "cheat-name", text: `Now ${formatValue(hit.value)}` }),
      el("div", { class: "cheat-meta", text: `${hex(hit.address)} · ${hit.valueType}` })),
    el("span", { class: "hit-actions" }, input,
      el("button", { class: "primary small", type: "button", text: "Keep", title: "Keep it at this value while you play", onclick: use(true) }),
      el("button", { class: "ghost small", type: "button", text: "Set once", onclick: use(false) })));
}

function renderPlayfind(game, live) {
  const section = $("playfind");
  const g = live && state.session.guided;
  // Games without names always offer it; others from Find values' list.
  const memoryGame = game.engine === "memory";
  const show = live && (g || (memoryGame || state.playfind.open));
  $("play-find").hidden = !live || memoryGame || !!g;
  section.hidden = !show;
  if (show) {
    if (g) renderGuided(g);
    else renderGuideList();
  }
  renderKept(game, live);
}

function renderGuideList() {
  $("playfind-title").textContent = "Find by playing";
  $("playfind-intro").textContent = "Pick what to find. Zazam tells you what to do in the game, and finds the value from how it changes. Works in any game.";
  const groups = state.playfind.groups;
  if (!groups) {
    loadGuides().then(render).catch((e) => toast(errorText(e), "error"));
    patch($("playfind-body"), [el("p", { class: "muted", text: "Loading…" })]);
    return;
  }
  patch($("playfind-body"), coverage(groups, false));
}

function renderGuided(g) {
  $("playfind-title").textContent = `Find by playing: ${g.label}`;
  $("playfind-intro").textContent = g.tip || "";
  const working = state.busy.has("guided");
  const body = [];
  body.push(el("p", { class: "guided-say", text: g.say }));
  if (g.expect === "number") {
    const input = el("input", { type: "number", step: "any", class: "guided-number", "aria-label": "The number the game shows" });
    const go = (e) => {
      if (input.value === "") return toast("Type the number the game shows.", "error");
      guidedStep(g.starting ? { step: "start", number: input.value } : { step: "number", number: input.value }, e.currentTarget);
    };
    input.addEventListener("keydown", (e) => { if (e.key === "Enter") go(e); });
    body.push(el("div", { class: "guided-row" }, input,
      el("button", { class: "primary", type: "button", disabled: working, text: g.starting ? "Search" : "Next", onclick: go })));
  } else {
    const arg = g.starting ? { step: "start" } : { step: g.expect === "up" ? "up" : g.expect === "down" ? "down" : g.expect === "changed" ? "changed" : "same" };
    body.push(el("div", { class: "guided-row" },
      el("button", { class: "primary", type: "button", disabled: working, text: g.starting ? "Start" : "Next", onclick: (e) => guidedStep(arg, e.currentTarget) }),
      el("span", { class: "hint" }, "or press ", el("span", { class: "keycap", text: g.nextKey }), " in the game")));
  }
  if (working) body.push(el("p", { class: "muted", text: "Searching…" }));
  if (g.error) body.push(el("p", { class: "notice warn", text: g.error }));
  if (!g.starting) {
    const left = g.candidates;
    const status = left === 0
      ? "Nothing left. The value may be kept another way: start over, or try the other search for it."
      : g.hits.length
        ? `${left} place${left === 1 ? "" : "s"} left. Try them: Keep one and see if it works in the game.`
        : `${left.toLocaleString("en-US")} places still possible after ${g.rounds + 1} round${g.rounds ? "s" : ""}. Keep going.`;
    body.push(el("p", { class: "hint", text: status }));
  }
  if (g.hits.length) body.push(el("ul", { class: "finder-list" }, g.hits.map((hit) => hitRow(g, hit))));
  body.push(el("div", { class: "finder-actions" },
    el("button", { class: "ghost", type: "button", text: "Start over", onclick: () => openGuide(g.guideId) }),
    el("button", { class: "link", type: "button", text: "Close", onclick: (e) => { state.playfind.open = false; guidedStep({ step: "close" }, e.currentTarget); } })));
  patch($("playfind-body"), body);
}

function renderKept(game, live) {
  const kept = (live && state.session.kept) || [];
  $("kept").hidden = !kept.length;
  if (!kept.length) return;
  patch($("kept-list"), kept.map((k) => {
    const canSave = game.engine === "memory" && k.moduleOffset;
    return el("div", { class: "cheat on" },
      el("div", {},
        el("div", { class: "cheat-name", text: k.label }),
        el("div", { class: "cheat-meta", text: `${k.frozen ? "Kept at" : "Set to"} ${formatValue(k.value)} · ${k.moduleOffset ? `${k.moduleOffset[0]}+${k.moduleOffset[1].toString(16).toUpperCase()}` : `${hex(k.address)} (this session only)`}` })),
      el("div", { class: "control" },
        canSave ? el("button", { class: "ghost small", type: "button", text: "Save as cheat", onclick: (e) => saveFound(k, e.currentTarget) }) : null,
        k.frozen ? el("button", { class: "link small", type: "button", text: "Stop", onclick: (e) => guidedStep({ step: "release", address: k.address }, e.currentTarget) }) : null));
  }));
}

// Zazam's own game speed slider (library.rs GAME_SPEED_ID).
const GAME_SPEED_ID = "zazam-game-speed";

function cheatRow(mod, live, gameId, isPinned) {
  const on = live && state.session.active.includes(mod.id);
  const pending = state.pending.has(`mod:${mod.id}`);
  const waiting = on && !!state.session.waiting?.includes(mod.id);
  const missing = live && !on && !!state.session.missing?.includes(mod.id);
  const error = state.cheatErrors[mod.id];
  const flash = (state.flashUntil[mod.id] ?? 0) > Date.now();
  // Game speed is the engine's own setting: read from outside, Zazam cannot
  // reach it in a Unity game.
  const needsPlugin = live && !!state.session.outside && mod.id === GAME_SPEED_ID;
  const disabled = !live || pending || needsPlugin || (state.session && state.session.online && !on && !mod.localOnly);
  const keys = [];
  // A key just pressed in the game sinks and lights up for a moment.
  const cap = (key) => `keycap${(state.pressedUntil[`${mod.id}:${key}`] ?? 0) > Date.now() ? " pressed" : ""}`;
  if (mod.kind === "slider") {
    if (mod.hotkey) keys.push(el("span", { class: cap("press"), title: `Raises it by ${formatValue(mod.step)}` }, icon("up", 12), mod.hotkey));
    if (mod.hotkeyDown) keys.push(el("span", { class: cap("down"), title: `Lowers it by ${formatValue(mod.step)}` }, icon("down", 12), mod.hotkeyDown));
  } else if (mod.hotkey) {
    keys.push(el("span", { class: cap("press"), title: "Hotkey" }, icon("hotkey", 12), mod.hotkey));
  }
  if (mod.holdHotkey) {
    const title = mod.kind === "slider"
      ? `Hold it: ${formatValue(mod.holdValue)} while it is down, back after`
      : "Hold it: on only while it is down";
    keys.push(el("span", { class: `${cap("hold")} hold`, title }, icon("hold", 12), mod.holdHotkey));
  }
  const note = mod.note
    ? el("span", { class: "note", tabindex: "0", role: "note", "aria-label": mod.note, "data-tip": mod.note }, icon("info", 14))
    : null;
  const experimental = gameId && isExperimental(gameId, mod);
  const badge = experimental
    ? el("span", { class: "badge experimental", title: "Found by Zazam and not tested yet. Try it with care, then mark it as working." }, "Experimental")
    : null;
  const mine = gameId && state.testResults[gameId]?.[mod.id];
  const verified = mod.verified && !badge
    ? el("span", { class: "badge verified", title: `Tried in the real game on ${mod.verified} and it worked` }, "Tested")
    : null;
  const mark = mine && state.testing !== gameId
    ? el("span", { class: `badge ${mine.ok ? "mine-ok" : "mine-bad"}`, title: `You marked this on ${new Date(mine.at).toLocaleDateString()}` }, mine.ok ? "Works for you" : "Broken for you")
    : null;
  const name = el("div", { class: "cheat-name" }, el("span", { class: "cheat-title", text: mod.name }), badge, verified, mark, note, ...keys);
  const suspect = gameId && state.suspects[gameId]?.[mod.id];
  const status = pending
    ? el("div", { class: "cheat-status busy-status", text: "Looking for it in the game…" })
    : suspect && !on
      ? el("div", { class: "cheat-status error-status" }, icon("close", 12),
        "The game closed right after this changed it. Use it with care. ",
        el("button", { class: "link", type: "button", text: "It was fine", onclick: () => markSuspect(gameId, mod.id, false) }))
    : needsPlugin
      ? el("div", { class: "cheat-status missing-status" },
        state.detail?.setup?.canSetUp
          ? "Needs the Zazam plugin in this game: press Set up game, then start the game again."
          : "Needs the Zazam plugin, which this game cannot use yet.")
    : error
      ? el("div", { class: "cheat-status error-status" }, icon("close", 12), error)
      : waiting
        ? el("div", { class: "cheat-status waiting-status" }, el("span", { class: "dot waiting" }), "Waiting for the game to load it")
        : missing
          ? el("div", { class: "cheat-status missing-status", title: "Zazam looks for it again every minute." },
            "Not found in the game right now. If it stays like this while you play, a game update may have renamed it. ",
            // Memory cheats have no name to look for.
            state.detail?.engine !== "memory"
              ? el("button", { class: "link", type: "button", text: "Find it again", onclick: (e) => findFix(gameId, mod, e.currentTarget) })
              : null)
          : null;
  const works = experimental && !pending
    ? el("button", { class: "link works", type: "button", text: "It works", title: "Mark this cheat as tested", onclick: () => markTested(gameId, mod.id) })
    : null;
  const testMarks = gameId && state.testing === gameId && live ? testButtons(gameId, mod, mine) : null;
  const info = el("div", {}, name,
    mod.description ? el("div", { class: "cheat-desc", text: mod.description }) : null,
    status || el("div", { class: "cheat-meta" }, metaText(mod), works ? " · " : null, works),
    testMarks);
  const classes = ["cheat", on && "on", waiting && "waiting", error && !pending && "failed", pending && "working", flash && "flash", missing && "missing"].filter(Boolean).join(" ");
  const pin = gameId
    ? el("button", {
      class: `pin ${isPinned ? "pinned" : ""}`, type: "button",
      title: isPinned ? "Unpin" : "Pin to the top", "aria-label": isPinned ? `Unpin ${mod.name}` : `Pin ${mod.name} to the top`,
      onclick: () => togglePin(gameId, mod.id),
    }, icon("pin", 15))
    : null;
  // Zazam's own cheats (game speed) are not in the mod file: they can be
  // edited (that writes them in), not removed.
  const own = mod.id.startsWith("zazam-");
  const edit = gameId
    ? el("button", {
      class: "pin edit", type: "button", title: "Edit name, value or hotkey", "aria-label": `Edit ${mod.name}`,
      onclick: () => openEdit(gameId, mod),
    }, icon("edit", 14))
    : null;
  // A cheat that is on stays: switch it off first, so the game gets its value back.
  const remove = gameId && !on && !own
    ? el("button", {
      class: "pin remove", type: "button", title: "Remove this cheat", "aria-label": `Remove ${mod.name}`,
      onclick: (e) => removeMod(gameId, mod, e.currentTarget),
    }, icon("close", 14))
    : null;
  return el("div", { class: classes }, info, el("div", { class: "control" }, control(mod, on, disabled, pending), pin, edit, remove),
    pending ? el("div", { class: "cheat-progress", "aria-hidden": "true" }) : null);
}

// ---------- Test cheats ----------

function testButtons(gameId, mod, mine) {
  const mark = (ok) => el("button", {
    class: `ghost small ${mine && mine.ok === ok ? "on-mark" : ""}`, type: "button",
    "aria-pressed": mine && mine.ok === ok ? "true" : "false",
    onclick: () => setTestResult(gameId, mod.id, mine && mine.ok === ok ? null : ok),
  }, ok ? "Works" : "Broken");
  return el("div", { class: "test-marks" }, mark(true), mark(false));
}

function setTestResult(gameId, modId, ok) {
  const results = { ...(state.testResults[gameId] || {}) };
  if (ok === null) delete results[modId];
  else results[modId] = { ok, at: Date.now() };
  state.testResults[gameId] = results;
  localStorage.setItem("zazam-test-results", JSON.stringify(state.testResults));
  // A found cheat that works is not experimental any more.
  if (ok) markTested(gameId, modId);
  else render();
}

// ---------- New cheat ----------

// Engines whose values have names (memory games are found by playing).
function canNameCheats(game) {
  return game.engine !== "memory";
}

function openNewCheat(game, item) {
  const found = state.finder.gameId === game.id ? [...(state.finder.best || []), ...(state.finder.more || [])] : [];
  const from = $("new-from");
  patch(from, [el("option", { value: "", text: found.length ? "Type it yourself" : "Type it yourself (press Find values for a list)" }),
    ...found.map((f) => el("option", { value: String(f.index), text: `${f.cheatName}: ${f.class}.${f.path}${f.value != null ? ` (now ${formatValue(f.value)})` : ""}` }))]);
  from.onchange = () => fillFromFound(found.find((f) => String(f.index) === from.value));
  $("new-name").value = "";
  $("new-class").value = "";
  $("new-path").value = "";
  $("new-scope").value = "all";
  $("new-kind").value = "freeze";
  $("new-type").value = "int";
  $("new-value").value = "";
  $("new-min").value = "0";
  $("new-max").value = "100";
  $("new-category").value = "player";
  $("new-hotkey").value = freeHotkey(game.id) || "";
  $("new-error").textContent = "";
  from.value = item ? String(item.index) : "";
  if (item) fillFromFound(item);
  newCheatRows();
  $("new-cheat-dialog").showModal();
  (item ? $("new-name") : $("new-class")).focus();
}

function fillFromFound(item) {
  if (!item) return;
  $("new-name").value = item.cheatName || "";
  $("new-class").value = item.class;
  $("new-path").value = item.path;
  $("new-scope").value = item.isStatic ? "static" : "all";
  const v = item.value;
  if (typeof v === "boolean") {
    $("new-kind").value = "toggle";
  } else if (typeof v === "number") {
    $("new-type").value = Number.isInteger(v) ? "int" : "float";
    $("new-value").value = String(v);
    $("new-max").value = String(Math.max(100, Math.abs(v) * 10));
  }
  newCheatRows();
}

// Shows the fields the picked kind uses.
function newCheatRows() {
  const kind = $("new-kind").value;
  $("new-type-row").hidden = kind === "toggle";
  $("new-value-row").hidden = kind === "toggle" || kind === "slider";
  $("new-range-row").hidden = kind !== "slider";
}

async function saveNewCheat(event) {
  event.preventDefault();
  const game = state.detail;
  if (!game) return;
  const kind = $("new-kind").value;
  const num = (id) => ($(id).value.trim() === "" ? null : Number($(id).value));
  const cheat = {
    name: $("new-name").value.trim(),
    category: $("new-category").value,
    class: $("new-class").value.trim(),
    path: $("new-path").value.trim(),
    scope: $("new-scope").value,
    kind,
    valueType: kind === "toggle" ? "bool" : $("new-type").value,
    value: kind === "toggle" || kind === "slider" ? null : num("new-value"),
    min: kind === "slider" ? num("new-min") : null,
    max: kind === "slider" ? num("new-max") : null,
    hotkey: $("new-hotkey").value.trim() || null,
  };
  if ((kind === "freeze" || kind === "set") && cheat.value === null) {
    $("new-error").textContent = "Give the value to keep or set.";
    return;
  }
  try {
    await invoke("add_cheat", { gameId: game.id, cheat });
    $("new-cheat-dialog").close();
    await refreshList();
    state.detail = await invoke("game_detail", { id: game.id });
    render();
    toast(`${cheat.name} added. Switch it on to try it.`, "ok", { label: "Undo", run: () => undoFileChange(game.id, `${cheat.name} is gone again.`) });
  } catch (e) {
    $("new-error").textContent = errorText(e);
  }
}

function renderTestBar(game, live) {
  $("new-cheat").hidden = !canNameCheats(game);
  const button = $("test-cheats");
  button.hidden = !live || !game.mods.length;
  const testing = state.testing === game.id;
  button.textContent = testing ? "Stop testing" : "Test cheats";
  button.prepend(icon("check", 15));
  const bar = $("test-bar");
  bar.hidden = !testing;
  if (!testing) return;
  const results = state.testResults[game.id] || {};
  const marked = game.mods.filter((m) => results[m.id]).length;
  const missing = live ? (state.session.missing || []).length : 0;
  patch(bar, [
    el("span", { class: "grow" },
      `Testing ${game.name}: switch each cheat on in the game, then mark it Works or Broken. ${marked} of ${game.mods.length} marked`,
      missing ? `, ${missing} not found in the game by Zazam itself.` : "."),
    el("button", { class: "ghost small", type: "button", text: "Show report", onclick: () => showTestReport(game) }),
    el("button", { class: "link small", type: "button", text: "Clear marks", onclick: () => {
      if (!confirm(`Clear every Works and Broken mark for ${game.name}?`)) return;
      delete state.testResults[game.id];
      localStorage.setItem("zazam-test-results", JSON.stringify(state.testResults));
      render();
    } }),
  ]);
}

// A plain text report of one game's test: the game, its version, Zazam's
// version and each cheat's result. Nothing about the user.
async function showTestReport(game) {
  const results = state.testResults[game.id] || {};
  const missing = new Set(connectedHere() ? state.session.missing || [] : []);
  const version = await invoke("app_version").catch(() => "");
  const day = new Date().toISOString().slice(0, 10);
  const lines = [
    `Zazam test: ${game.name} (${game.exe}, ${ENGINES[game.engine] || game.engine})`,
    `Game build: ${game.build || "unknown"} · Zazam ${version || "?"} · ${day}`,
    "",
  ];
  let works = 0;
  let broken = 0;
  for (const mod of game.mods) {
    const r = results[mod.id];
    const error = state.cheatErrors[mod.id];
    if (r?.ok) works += 1;
    if (r && !r.ok) broken += 1;
    const mark = r ? (r.ok ? "OK  " : "BAD ") : missing.has(mod.id) ? "GONE" : "--  ";
    const why = !r?.ok && error ? `: ${error}` : missing.has(mod.id) ? ": not found in the game" : "";
    lines.push(`${mark} ${mod.name} (${mod.id})${why}`);
  }
  lines.push("", `${works} work, ${broken} broken, ${game.mods.length - works - broken} not tried.`);
  $("test-report-text").value = lines.join("\n");
  $("test-report").showModal();
}

function metaText(mod) {
  const v = formatValue(mod.value);
  switch (mod.kind) {
    case "freeze":
      if (mod.refillBelow != null) {
        const below = `${formatValue(mod.refillBelow)}%`;
        return mod.keepEach || !v ? `Refills when under ${below}` : `Refills to ${v} when under ${below}`;
      }
      return mod.keepEach || !v ? "Keeps the value it has" : `Keeps it at ${v}`;
    case "toggle": return "On or off";
    case "set": return v ? `Sets it to ${v}` : "Sets the value";
    case "add": return `Adds ${v}`;
    case "multiply": return `Multiplies by ${v}`;
    case "gain": return `Gets ${v}× as much while on`;
    case "slider": return `Pick a value${mod.min != null && mod.max != null ? ` from ${formatValue(mod.min)} to ${formatValue(mod.max)}` : ""}`;
    default: return "";
  }
}

function control(mod, on, disabled, pending) {
  switch (mod.kind) {
    case "freeze":
    case "toggle":
    case "gain": {
      const input = el("input", {
        type: "checkbox", role: "switch", "aria-label": mod.name, disabled,
        onchange: (e) => modAction(mod, e.currentTarget.checked ? "on" : "off"),
      });
      input.checked = on;
      return el("label", { class: `switch ${pending ? "pending" : ""}` }, input, el("span", { class: "track" }));
    }
    case "slider":
      return slider(mod, disabled, pending);
    case "add":
    case "multiply":
    case "set": {
      const label = mod.kind === "add" ? `+${formatValue(mod.value)}` : mod.kind === "multiply" ? `×${formatValue(mod.value)}` : "Apply";
      return el("button", { class: `small ${pending ? "busy" : ""}`, type: "button", disabled, onclick: () => modAction(mod, "apply"), text: label });
    }
    default:
      return el("span", { class: "hint", text: "Not supported yet" });
  }
}

function slider(mod, disabled, pending) {
  const isFloat = ["float", "f32", "f64"].includes(mod.valueType);
  const min = mod.min ?? 0;
  const max = mod.max ?? 100;
  const step = isFloat ? Math.max((max - min) / 1000, 0.001) : 1;
  const fromGame = state.session && state.session.values ? state.session.values[mod.id] : undefined;
  const current = state.sliderDraft[mod.id] ?? fromGame ?? (typeof mod.value === "number" ? mod.value : min);

  const range = el("input", { type: "range", min, max, step, disabled, "aria-label": mod.name });
  const number = el("input", { type: "number", min, max, step, disabled, "aria-label": `${mod.name} value` });
  range.value = String(current);
  number.value = String(current);
  const draft = (value) => {
    state.sliderDraft[mod.id] = Number(value);
    range.value = String(value);
    number.value = String(value);
  };
  range.addEventListener("input", (e) => draft(e.currentTarget.value));
  number.addEventListener("change", (e) => draft(e.currentTarget.value));
  const apply = el("button", {
    class: `small ${pending ? "busy" : ""}`, type: "button", disabled,
    onclick: () => modAction(mod, "apply", Number(number.value)),
    text: "Apply",
  });
  // The game's value is part of what patch() compares, so a change in the
  // game redraws the slider; the user's own dragging does not.
  return el("div", { class: "slider", "data-game-value": fromGame === undefined ? "" : String(fromGame) }, range, number, apply);
}

// ---------- Save files ----------

const SAVE_KINDS = {
  money: "Money", xp: "Experience", level: "Level", "skill-points": "Skill points",
  health: "Health", lives: "Lives", stamina: "Stamina", ammo: "Ammo",
  resources: "Resources", reputation: "Reputation",
};
// Values listed at most when all are shown; the filter finds the rest.
const SAVE_ALL_LIMIT = 300;
const SAVE_FILES_SHOWN = 12;

function freshSaves(gameId) {
  return {
    gameId, scan: null, allFiles: false, open: null, backups: [], showBackups: false,
    // Folded away by default: the cheats work on the running game.
    expanded: false,
  };
}

function savesHere() {
  return state.saves && state.detail && state.saves.gameId === state.detail.id;
}

function sourceLabel(source) {
  if (source.type === "prefs") return "PlayerPrefs";
  return source.path.split(/[\\/]/).pop();
}

function sameSource(a, b) {
  return !!a && !!b && a.type === b.type && (a.path || a.key) === (b.path || b.key);
}

function timeText(ms) {
  if (!ms) return "";
  const d = new Date(ms);
  return d.toLocaleString(undefined, { year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

function sizeText(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

async function loadBackups(id) {
  try {
    const list = await invoke("save_backups", { id });
    if (savesHere()) state.saves.backups = list;
  } catch (e) {
    console.error(e);
  }
}

function findSaves(button) {
  const id = state.detail.id;
  return busy("saves-find", button, async () => {
    const scan = await invoke("save_scan", { id });
    if (!savesHere()) state.saves = freshSaves(id);
    state.saves.scan = scan;
    await loadBackups(id);
    if (!scan.files.length && !scan.prefs) {
      toast("Zazam found no saves for this game. Play until it saves once, or choose the file yourself.");
    }
  });
}

function openSave(source, button, password) {
  const id = state.detail.id;
  return busy("saves-open", button, async () => {
    const view = await invoke("save_open", { id, source, password: password || null });
    if (!savesHere()) state.saves = freshSaves(id);
    state.saves.open = { source, view, password: password || null, edits: {}, showAll: false, filter: "" };
    $("saves-filter").value = "";
    if (!view.unsupported && !view.fields.length) toast("This save has no numbers or switches to change.");
  });
}

function pickSave(button) {
  return busy("saves-pick", button, async () => {
    const path = await invoke("save_pick_file");
    if (path) {
      await openSave({ type: "file", path }, null);
    }
  });
}

// The value an edit box holds, as the save stores it, or null if it is not one.
function editValue(field, text) {
  if (field.value.type === "bool") return { type: "bool", value: !!text };
  const n = Number(String(text).trim());
  if (String(text).trim() === "" || !Number.isFinite(n)) return null;
  if (field.value.type === "int") return Number.isInteger(n) ? { type: "int", value: n } : null;
  return { type: "float", value: n };
}

function setEdit(field, raw) {
  const open = state.saves.open;
  const value = editValue(field, raw);
  if (value && value.value === field.value.value) delete open.edits[field.index];
  else open.edits[field.index] = raw;
}

function applySave(button) {
  const id = state.detail.id;
  const open = state.saves.open;
  const edits = [];
  for (const [index, raw] of Object.entries(open.edits)) {
    const field = open.view.fields[Number(index)];
    const value = field && editValue(field, raw);
    if (!value) {
      toast(`${field ? field.label : "A value"}: ${field && field.value.type === "int" ? "enter a whole number." : "enter a number."}`, "error");
      return;
    }
    edits.push({ index: field.index, path: field.path, value });
  }
  if (!edits.length) return;
  return busy("saves-apply", button, async () => {
    const result = await invoke("save_write", { id, source: open.source, edits, password: open.password });
    toast(result.message, "ok");
    await openSave(open.source, null, open.password);
    await loadBackups(id);
  });
}

function restoreBackup(backup, button) {
  const id = state.detail.id;
  return busy(`restore:${backup.id}`, button, async () => {
    toast(await invoke("save_restore", { id, backup: backup.id }), "ok");
    await loadBackups(id);
    const open = state.saves.open;
    if (open) {
      await openSave(open.source, null, open.password);
    }
  });
}

function saveValueRow(field) {
  const open = state.saves.open;
  const edited = Object.prototype.hasOwnProperty.call(open.edits, field.index);
  const raw = edited ? open.edits[field.index] : field.value.value;
  let input;
  if (field.value.type === "bool") {
    input = el("input", {
      type: "checkbox", "aria-label": field.label,
      onchange: (e) => { setEdit(field, e.currentTarget.checked); renderSaves(); },
    });
    input.checked = !!raw;
  } else {
    input = el("input", {
      type: "number", step: field.value.type === "int" ? "1" : "any", value: String(raw), "aria-label": field.label,
      oninput: (e) => { setEdit(field, e.currentTarget.value); renderSavesActions(); },
      onchange: () => renderSaves(),
    });
  }
  const was = edited ? `Was ${formatValue(field.value.value)} · ` : "";
  return el("div", { class: `save-value ${edited ? "edited" : ""}` },
    el("div", {},
      el("div", { class: "cheat-name" }, field.label,
        field.kind ? el("span", { class: "chip", text: SAVE_KINDS[field.kind] || field.kind }) : null),
      el("div", { class: "cheat-meta", text: `${was}${field.path}` })),
    el("label", {}, input));
}

function renderSavesActions() {
  const open = savesHere() && state.saves.open;
  const count = open ? Object.keys(open.edits).length : 0;
  const running = state.detail && state.detail.running;
  $("saves-actions").hidden = !open || !open.view.fields.length;
  $("saves-apply").disabled = !count || state.busy.has("saves-apply") || !!running;
  $("saves-apply").textContent = count ? `Save ${count} change${count === 1 ? "" : "s"}` : "Save changes";
  $("saves-discard").hidden = !count;
  $("saves-apply-hint").textContent = state.detail && state.detail.running
    ? `Close ${state.detail.name} first: a running game writes its own copy back over the save.`
    : "Zazam backs up the save first.";
}

function renderSaves() {
  const game = state.detail;
  if (!game) return;
  const here = savesHere();
  const scan = here && state.saves.scan;
  const open = here && state.saves.open;
  const expanded = here && state.saves.expanded;
  $("saves-toggle").setAttribute("aria-expanded", String(!!expanded));
  $("saves-body").hidden = !expanded;
  $("saves-find").hidden = !expanded;
  $("saves-find").textContent = scan ? "Look again" : "Find saves";
  $("saves-find").classList.toggle("busy", state.busy.has("saves-find"));

  // The files Zazam found.
  const files = [];
  if (!scan) {
    files.push(el("p", { class: "hint", text: "Press Find saves. Zazam looks where games usually keep saves: the mod file's save folder, AppData, Documents, Saved Games, Steam Cloud and the game's own folder." }));
  } else {
    const rows = [];
    if (scan.prefs) {
      const source = { type: "prefs", key: scan.prefs.key };
      rows.push(el("li", {}, el("button", {
        class: "save-file", type: "button", "aria-current": String(sameSource(open && open.source, source)),
        onclick: (e) => openSave(source, e.currentTarget),
      }, el("div", { class: "grow" },
        el("div", { class: "name", text: "PlayerPrefs" }),
        el("div", { class: "sub", text: `${scan.prefs.count} values in ${scan.prefs.key}` })))));
    }
    const shown = state.saves.allFiles ? scan.files : scan.files.slice(0, SAVE_FILES_SHOWN);
    for (const file of shown) {
      const source = { type: "file", path: file.path };
      rows.push(el("li", {}, el("button", {
        class: "save-file", type: "button", "aria-current": String(sameSource(open && open.source, source)),
        title: file.path, onclick: (e) => openSave(source, e.currentTarget),
      }, el("div", { class: "grow" },
        el("div", { class: "name", text: file.name }),
        el("div", { class: "sub", text: `${sizeText(file.size)} · ${file.folder}` })),
      el("span", { class: "when", text: timeText(file.modified * 1000) }))));
    }
    if (rows.length) files.push(el("ul", { class: "save-files" }, ...rows));
    else files.push(el("p", { class: "hint", text: "No saves found. Play until the game saves once, or choose the file yourself." }));
    const actions = [];
    if (scan.files.length > SAVE_FILES_SHOWN && !state.saves.allFiles) {
      actions.push(el("button", { class: "link", type: "button", text: `Show all ${scan.files.length} files`, onclick: () => { state.saves.allFiles = true; renderSaves(); } }));
    }
    actions.push(el("button", { class: "link", type: "button", text: "Choose a save file…", onclick: (e) => pickSave(e.currentTarget) }));
    if (scan.folders.length) {
      actions.push(el("span", { class: "fine", title: scan.folders.map((f) => `${f.path}: ${f.why}`).join("\n"), text: `Looked in ${scan.folders.length} folder${scan.folders.length === 1 ? "" : "s"}.` }));
    }
    files.push(el("div", { class: "saves-row" }, ...actions));
  }
  patch($("saves-files"), files);

  // The open save.
  $("saves-editor").hidden = !open;
  if (open) {
    const view = open.view;
    const head = [el("div", { class: "saves-row" },
      el("h3", { text: sourceLabel(open.source) }),
      view.format ? el("span", { class: "chip", text: view.format }) : null,
      open.source.type === "file" ? el("button", { class: "link", type: "button", text: "Show in folder", onclick: () => invoke("save_show", { path: open.source.path }).catch((e) => toast(errorText(e), "error")) }) : null,
      el("button", { class: "link", type: "button", text: "Close", onclick: () => { state.saves.open = null; renderSaves(); } }))];
    if (view.unsupported) head.push(el("div", { class: view.needsPassword ? "notice warn" : "notice info", text: view.unsupported }));
    patch($("saves-editor-head"), head);
    $("saves-password").hidden = !view.needsPassword;

    const suggested = view.fields.filter((f) => f.kind);
    patch($("saves-suggested"), suggested.length
      ? [el("h3", { class: "group-title", text: "Looks worth changing" }), el("div", { class: "save-values" }, ...suggested.map(saveValueRow))]
      : view.fields.length ? [el("p", { class: "hint", text: "Zazam did not spot money, experience or levels by name. Look through all values below." })] : []);

    const all = view.fields.length;
    $("saves-all-head").hidden = !all;
    $("saves-toggle-all").textContent = open.showAll ? `Hide all values` : `Show all ${all} values`;
    $("saves-filter").hidden = !open.showAll;
    if (open.showAll) {
      const filter = open.filter.trim().toLowerCase();
      const matching = view.fields.filter((f) => !filter || f.path.toLowerCase().includes(filter) || formatValue(f.value.value).includes(filter));
      const rows = matching.slice(0, SAVE_ALL_LIMIT).map(saveValueRow);
      const more = matching.length > SAVE_ALL_LIMIT ? [el("p", { class: "hint", text: `${matching.length - SAVE_ALL_LIMIT} more. Filter to find them.` })] : [];
      patch($("saves-all"), rows.length ? [el("div", { class: "save-values" }, ...rows), ...more] : [el("p", { class: "hint", text: "No value matches." })]);
    } else {
      patch($("saves-all"), []);
    }
  }
  renderSavesActions();

  // Backups.
  const backups = here ? state.saves.backups : [];
  const parts = [];
  if (backups.length) {
    parts.push(el("div", { class: "saves-row" },
      el("button", { class: "link", type: "button", text: state.saves.showBackups ? "Hide backups" : `Backups (${backups.length})`, onclick: () => { state.saves.showBackups = !state.saves.showBackups; renderSaves(); } })));
    if (state.saves.showBackups) {
      parts.push(el("ul", { class: "backups" }, ...backups.map((b) => el("li", { class: "backup" },
        el("div", { class: "grow" },
          el("div", { text: `${timeText(b.created)} · ${b.original.split(/[\\/]/).pop()}` }),
          el("div", { class: "cheat-meta", text: b.note })),
        el("button", { class: "small", type: "button", disabled: !!game.running, title: game.running ? "Close the game first." : "Put this save back", text: "Restore", onclick: (e) => restoreBackup(b, e.currentTarget) }),
        el("button", { class: "link", type: "button", text: "Open", onclick: () => invoke("save_show_backup", { id: game.id, backup: b.id }).catch((e) => toast(errorText(e), "error")) })))));
    }
  }
  patch($("saves-backups"), parts);
}

// ---------- What's new ----------

// Newest first. Add an item with a new id when a change is worth telling;
// each one shows once, in the first start after the update that brings it.
const WHATS_NEW = [
  { id: "more-blocked", text: "Zazam now knows more anti-cheat (EA anti-cheat in Battlefield and EA Sports games, Anti-Cheat Expert, GameGuard, XIGNCODE3 and others) and more competitive and online-only games, and leaves them alone." },
  { id: "title-bar", text: "Zazam has its own title bar with the back and forward buttons and the search. All games is now called My games and Moddable games the Cheat library. Settings and Help sit at the bottom of the sidebar; Help reports a problem, sends feedback or opens About." },
  { id: "brand-look", text: "A new look: Zazam starts with its banner in your theme's colour, pages have faint lightning bolts and bigger headings, and a game's page takes a little of its banner's colour. The connection badge is a bolt that beats while cheats are live, and a hotkey pressed in the game lights up on its cheat. My games shows each store as it is read. Back and forward buttons (or Alt+Left/Right and the mouse's side buttons). The ? button on a game's page reports an issue, suggests a mod or sends feedback through a form on GitHub." },
  { id: "unreal-batch-1", text: "Ready-made cheats for 10 Unreal games: ASTRONEER, Grounded, Destroy All Humans!, Lightyear Frontier, Minecraft Dungeons, RoboCop: Rogue City, Scorn, One-armed cook, CODE VEIN and RV There Yet?. No Set up needed. Zazam also reads newer Unreal Engine 5 games now (like Subnautica 2). Made from the games' code and not tested in the games yet." },
  { id: "ktane", text: "Ready-made cheats for Keep Talking and Nobody Explodes (no strikes, strikes allowed). Made from the game's code and not tested in the game yet." },
  { id: "spacelines", text: "Ready-made co-op cheats for Spacelines from the Far Out - Captain's Prologue (bank and wallet money, reputation). Made from the game's code and not tested in the game yet." },
  { id: "coop-batch-3", text: "Ready-made cheats for Bread & Fred (the game's own assist options, speed, rope length; off in time trials), Ghost Watchers (money, immortal, speed) and Hobo: Tough Life (cash, health, hunger, warmth, stamina). Made from the games' code and not tested in the games yet." },
  { id: "coop-batch-2", text: "Ready-made co-op cheats for IQ Under Construction (speed, jump, gravity), Fears to Fathom - Scratch Creek (speed, jump) and SCP: Escape Together (god mode, health, speed; only in your own lobby). Made from the games' code and not tested in the games yet." },
  { id: "coop-batch-1", text: "Ready-made co-op cheats for PEAK (health, stamina, every affliction), Muck (health, stamina, hunger, speed; off in Versus), Stranded Deep (health, hunger, thirst, oxygen), Smithworks (gold, level timer), Dodgy Deliveries (money; off in the team-against-team mode) and Supermarket Together (money, franchise points; as host). Made from the games' code and not tested in the games yet." },
  { id: "new-cheat", text: "New cheat on a game's page: make your own cheat from a value Find values found (or a class and name you know), as a switch, a kept value, a slider or a one-time set, with its own hotkey. No mod file editing." },
  { id: "moddable-icons", text: "Cheat library covers show what the cheats change (health, stamina, ammo, money, speed, items), whether the game needs Set up once or nothing at all, and a New tab for games added since your last look." },
  { id: "test-cheats", text: "Test cheats on a game's page: mark each cheat Works or Broken while you play, then copy a short report. Cheats tried in the real game carry a Tested mark, and Cheat library has a Help test tab with your games that still need it." },
  { id: "roomy-sidebar", text: "More room for your games in the sidebar: settings, the mods folder, Report a problem and About are small buttons at the bottom now. Theme, hotkey sounds and the logs folder are under Settings." },
  { id: "moddable", text: "The sidebar shows only your own games. Every game with ready-made cheats is under Cheat library, with yours marked; Zazam tells which are yours from the game stores' files on this computer and sends nothing anywhere." },
  { id: "scam-friends", text: "Ready-made cheats for Scam With Your Friends (health, money) in its co-op modes; they switch off in the competitive mode. Made from the game's code and not tested in the game yet." },
  { id: "lethal-cw", text: "Ready-made cheats for Lethal Company (health, stamina, no insanity, jump, shotgun shells, credits) and Content Warning (health, stamina, oxygen, money), in co-op too. Made from the games' code and not tested in the games yet." },
  { id: "co-op", text: "Cheats now work in co-op games with friends, also when you join a friend's game: R.E.P.O., Valheim, Terraria, Raft, Sons Of The Forest, Stardew Valley, Deep Rock Galactic and more. Competitive online games stay out." },
  { id: "batch-15", text: "Ready-made cheats for The Red Lantern (health, warmth, food, bullets, medpacks), The Last Veggies (health, coins), Zomborg (health, money) and Sir Brante (the game's own god mode). Made from the games' code and not tested in the games yet." },
  { id: "lancaster-tadpole", text: "Ready-made cheats for The Lancaster Leak - Crisis At Call Center (health, invisible, battery) and Tadpole Tales (health in every form). Made from the games' code and not tested in the games yet." },
  { id: "defender-elysian", text: "Ready-made cheats for The Defender: Farm and Castle 2 (gold, castle, health) and The Elysian Field (immortal, health). Made from the games' code and not tested in the games yet." },
  { id: "summoneer-spacecrew", text: "Ready-made cheats for Summoneer (invincible) and Space Crew: Legendary Edition (crew health, credits, ship hull). Made from the games' code and not tested in the games yet." },
  { id: "batch-13", text: "Ready-made cheats for Shadow Tactics (immortal heroes, health), SnowBall FPS (health, money) and SuchArt (money). Made from the games' code and not tested in the games yet." },
  { id: "rcg-rwby", text: "Ready-made cheats for River City Girls (god mode, special, money, XP) and RWBY: Arrowfell (Lien, skill points, longer invulnerability). Made from the games' code and not tested in the games yet." },
  { id: "pankapu", text: "Ready-made cheats for Pankapu: life points, action points and longer invulnerability after a hit. Made from the game's code and not tested in the game yet." },
  { id: "paw-paw-paw", text: "Ready-made cheats for Paw Paw Paw: invulnerable, health and energy. Made from the game's code and not tested in the game yet." },
  { id: "batch-10", text: "Ready-made cheats for Moonlighter (god mode), Legendary Hoplite (coins, level points), Juice Galaxy (energy, juice, speed) and Lost in Anomaly (health, invisible, battery). Made from the games' code and not tested in the games yet." },
  { id: "batch-9", text: "Ready-made cheats for Graveyard Keeper (energy, health, sanity, money, gratitude), House Flipper (money) and Happy's Humble Burger Farm (god mode, health, energy, unseen, money). Made from the games' code and not tested in the games yet." },
  { id: "dote", text: "Ready-made cheats for Dungeon of the ENDLESS: add Food, Industry, Science and Dust. Made from the game's code and not tested in the game yet." },
  { id: "going-under", text: "Ready-made cheats for Going Under (invincible, health, coins) and ENDLESS Zone (ammo). Made from the games' code and not tested in the games yet." },
  { id: "batch-7", text: "Ready-made cheats for Blasphemous, Desktop Dungeons, Car Mechanic Simulator 2018, Die in the Dungeon: Origins, Chamber Survival and Cursedland. Made from the games' code and not tested in the games yet." },
  { id: "asleep-ampersat", text: "Ready-made cheats for Asleep: Ato 1 (life, stamina, sanity, never paranoid), and Ampersat now also has gold, XP and perk credits. Made from the games' code and not tested in the games yet." },
  { id: "batch-6", text: "Ready-made cheats for Hand Simulator: Survival, BABBDI, Ampersat and Ultimate Epic Battle Simulator: health, survival needs, ammo, invulnerability and invisibility. Made from the games' code and not tested in the games yet." },
  { id: "hand-sim-horror", text: "Ready-made cheats for Hand Simulator: Horror: health, energy and no burning. Made from the game's code and not tested in the game yet." },
  { id: "terraria-hm", text: "Ready-made cheats for Terraria (god mode, life, mana, breath, max life and mana) and Haunted Memories (health, stamina). Made from the games' code and not tested in the games yet." },
  { id: "sons-forest", text: "Ready-made cheats for Sons Of The Forest: the game's own god mode, infinite energy, no survival needs and one-hit tree cutting. Made from the game's code and not tested in the game yet." },
  { id: "longdark-raft", text: "Ready-made cheats for The Long Dark (god mode, health, food, water, rest, warmth, sprint stamina) and Raft (always healthy). Made from the games' code and not tested in the games yet." },
  { id: "subnautica-bz", text: "Ready-made cheats for Subnautica: Below Zero: food, water, oxygen and the game's own fast build, scan, grow and hatch and unlock doors. Made from the game's code and not tested in the game yet." },
  { id: "long-drive-911", text: "Ready-made cheats for The Long Drive (health, food, water) and 911 Operator (money). Made from the games' code and not tested in the games yet." },
  { id: "electrician-baldi", text: "Ready-made cheats for Electrician Simulator (money, experience, level) and Baldi's Basics Classic Remastered (invincible, stamina). Made from the games' code and not tested in the games yet." },
  { id: "bridge-constructor", text: "Ready-made cheats for Bridge Constructor: unlimited budget, unlock all levels and credits. Made from the game's code and not tested in the game yet." },
  { id: "crab-valheim-rift", text: "Ready-made cheats for Another Crab's Treasure (god mode, health, speed), Valheim (god mode, stamina; off on other people's servers) and Rift of the NecroDancer (diamonds, unlock all levels). Made from the games' code and not tested in the games yet." },
  { id: "kerbal", text: "Ready-made cheats for Kerbal Space Program's career: funds, science and reputation. Made from the game's code and not tested in the game yet." },
  { id: "the-forest", text: "Ready-made cheats for The Forest: health, stamina, energy, hunger, thirst, sanity, flashlight battery and speed. Made from the game's code and not tested in the game yet." },
  { id: "construction-simulator", text: "Ready-made cheats for Construction Simulator: company and personal money, XP, skill points and infinite fuel. Made from the game's code and not tested in the game yet." },
  { id: "thief-3", text: "Ready-made cheats for Thief Simulator 3: First Loot: no detection, the game's own ghost cheat, calm pedestrians, money, skill points, experience, carry weight and health. Made from the game's code and not tested in the game yet." },
  { id: "it-specialist-thief-vr2", text: "Ready-made cheats for IT Specialist Simulator (stamina, stop time, experience, level, reputation, speed) and Thief VR: Legacy of Shadow (god mode, speed, jump). Made from the games' code and not tested in the games yet." },
  { id: "schedule-one", text: "Ready-made cheats for Schedule I: health, stamina, cash, bank balance, XP, police ignore you, speed, jump, gravity and the clock. Made from the game's code and not tested in the game yet." },
  { id: "barotrauma", text: "Ready-made cheats for Barotrauma's single-player campaign: god mode, an indestructible submarine, marks and talent points. Made from the game's code and not tested in the game yet." },
  { id: "thief-vr-boxroom", text: "Ready-made cheats for Thief Simulator VR (no detection, calm residents, money, skill points) and BOXROOM (unlock all items, no placing cooldown, stop time, speed). They were made from the games' code and are not tested in the games yet." },
  { id: "stardew-buckshot", text: "Ready-made cheats for Stardew Valley (gold, energy, health, stop time, Qi gems, casino coins) and Buckshot Roulette (infinite charges, dealer on 1 charge, sawed-off every shot)." },
  { id: "fallout-shelter", text: "Fallout Shelter has its own cheats now: caps, food, power, water, Stimpaks, RadAway, lunchboxes and Nuka-Cola Quantum. Find values also looks deeper and reads a game's resource tables, and cheats it once made that never worked are taken out of your mod files." },
  { id: "themes", text: "Five new themes to pick at the bottom of the sidebar: Ember, Abyss, Sakura, Forest and OLED black. Or pick One colour and choose any colour: the whole window is made from it." },
  { id: "unity6-setup", text: "Set up works in Unity 2022.3 and Unity 6 IL2CPP games too, with a newer BepInEx, so game speed works there as well." },
  { id: "il2cpp-outside", text: "Unity IL2CPP games work without Set up: nothing is installed in the game, Zazam reads it from outside. Find values, health, money and the other cheats work; game speed still needs Set up." },
  { id: "godot-speed", text: "Game speed works in Godot 4 games too (Buckshot Roulette and other games made with GDScript)." },
  { id: "source-speed", text: "Game speed works in Source games too (Half-Life 2, Garry's Mod), and a game read from outside gets its own speed back when Zazam closes." },
  { id: "rollback", text: "If an update is broken, About can go back to the version you had before it." },
  { id: "find-it-again", text: "A cheat that a game update broke has a Find it again link: Zazam looks for its value under the new name (health that became _health) and fixes the cheat with one click." },
  { id: "refill", text: "Refill: a cheat that keeps health or ammo can instead let it go down as in the normal game and fill it back up when it drops below 10, 25 or 50%. Pick it with the pencil." },
  { id: "gain", text: "Money x2: Find values also adds a cheat that multiplies the money, resources or experience the game gives you while it is on. Spending still costs the normal amount." },
  { id: "hold-keys", text: "Keys to hold: a cheat can be on only while you hold a key, and Game speed drops to slow motion while you hold its key. Pick the key with the pencil. Shift alone and the mouse side buttons work too." },
  { id: "undo", text: "Undo (or Ctrl+Z) puts back a value that a cheat just changed. A removed or edited cheat can be brought back from its message too." },
  { id: "standard-keys", text: "Cheats that Find values adds get the same keys in every game: F1 health, F2 ammo, F3 money, F4 no reload." },
  { id: "anti-cheat-page", text: "A game with anti-cheat says so on its page before you start it. Zazam never connects to those games." },
  { id: "game-speed", text: "Game speed slider in every Unity and Unreal game: slow motion or fast forward." },
  { id: "free-key", text: "Edit a cheat: Free key picks a hotkey no other cheat has, and a key that is taken is pointed out." },
  { id: "left-on", text: "If Zazam closes while cheats are on, it tells you next time which ones were left on." },
  { id: "presets", text: "Presets: save the cheats you have on under a name and switch them all with one click." },
  { id: "hotkey-sounds", text: "Hotkeys beep (rising on, falling off). Turn it off with Hotkey sounds on the left." },
  { id: "game-updated", text: "Zazam says when a game has updated, and strikes through cheats it can no longer find." },
  { id: "all-off", text: "All off switches every cheat off. Ctrl+Shift+End does the same in the game." },
  { id: "edit-cheat", text: "The pencil on a cheat changes its name, value and hotkey." },
  { id: "report", text: "Report a problem (bottom left) puts the logs in a zip on your desktop." },
];
const SEEN_KEY = "zazam-seen-news";

// Unseen items, newest first. A new user has seen everything: the list is
// for people who used an older Zazam.
function unseenNews() {
  const saved = localStorage.getItem(SEEN_KEY);
  if (saved === null) {
    const usedBefore = ["zazam-builds", "zazam-pins", "zazam-tested", "zazam-hidden"].some((k) => localStorage.getItem(k) !== null);
    if (!usedBefore) {
      markNewsSeen();
      return [];
    }
    return WHATS_NEW;
  }
  let seen;
  try { seen = new Set(JSON.parse(saved)); } catch { seen = new Set(); }
  return WHATS_NEW.filter((n) => !seen.has(n.id));
}

function markNewsSeen() {
  localStorage.setItem(SEEN_KEY, JSON.stringify(WHATS_NEW.map((n) => n.id)));
}

function showNews(items) {
  if (!items.length) return;
  patch($("news-list"), items.map((n) => el("li", { text: n.text })));
  $("news").showModal();
}

// Cheats the last run left on come first, then what is new.
async function showStartNotes() {
  const left = await invoke("left_on").catch(() => null);
  if (left?.cheats?.length) {
    const when = left.at ? ` (${new Date(left.at * 1000).toLocaleString()})` : "";
    $("left-on-text").textContent = `Zazam closed${when} while these cheats were on in ${left.gameName}:`;
    patch($("left-on-list"), left.cheats.map((c) => el("li", { text: c })));
    $("left-on").addEventListener("close", () => showNews(unseenNews()), { once: true });
    $("left-on").showModal();
    return;
  }
  showNews(unseenNews());
}

// ---------- Start ----------

// ---------- Themes ----------

/** The colour the "One colour" theme starts from. */
const THEME_COLOR = "#8e1b3a";
/** The CSS variables a theme sets (see :root in styles.css). */
const THEME_VARS = ["--bg", "--bg-rgb", "--rail", "--panel", "--panel-2", "--line", "--line-2", "--text", "--muted", "--faint", "--zap", "--zap-rgb", "--zap-ink", "--zap-glow"];

/** Shows a theme. "custom" builds the whole window from one colour. */
function applyTheme(theme, color) {
  const root = document.documentElement;
  root.dataset.theme = theme;
  $("theme-color").hidden = theme !== "custom";
  for (const name of THEME_VARS) root.style.removeProperty(name);
  if (theme !== "custom") return;
  for (const [name, value] of Object.entries(oneColourTheme(color))) root.style.setProperty(name, value);
}

/**
 * Every colour of a theme from one colour: dark surfaces in its hue, and the
 * colour itself as the accent, made lighter until it stands out from the
 * background (at least 4.5:1, like the text). Greys stay grey.
 */
function oneColourTheme(hex) {
  const [h, s0] = hexToHsl(/^#[0-9a-f]{6}$/i.test(hex) ? hex : THEME_COLOR);
  const s = Math.min(s0, 0.65);
  const tone = (sat, light) => hslToHex(h, s * sat, light);
  const bg = tone(0.85, 0.075);
  let [, as, al] = hexToHsl(hex);
  let zap = hslToHex(h, as, al);
  while (contrast(zap, bg) < 4.5 && al < 0.92) { al += 0.02; zap = hslToHex(h, as, al); }
  const ink = contrast("#ffffff", zap) >= 4.5 ? "#ffffff" : tone(0.6, 0.06);
  const rgb = (c) => [1, 3, 5].map((i) => parseInt(c.slice(i, i + 2), 16)).join(", ");
  return {
    "--bg": bg, "--bg-rgb": rgb(bg),
    "--rail": tone(0.85, 0.09),
    "--panel": tone(0.75, 0.12),
    "--panel-2": tone(0.75, 0.145),
    "--line": tone(0.6, 0.19),
    "--line-2": tone(0.6, 0.25),
    "--text": tone(0.2, 0.95),
    "--muted": tone(0.22, 0.7),
    "--faint": tone(0.2, 0.62),
    "--zap": zap, "--zap-rgb": rgb(zap), "--zap-ink": ink,
    "--zap-glow": `rgba(${rgb(zap)}, 0.2)`,
  };
}

function hexToHsl(hex) {
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
  const max = Math.max(r, g, b), min = Math.min(r, g, b), l = (max + min) / 2;
  if (max === min) return [0, 0, l];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  const h = max === r ? (g - b) / d + (g < b ? 6 : 0) : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return [h * 60, s, l];
}

function hslToHex(h, s, l) {
  const k = (n) => (n + h / 30) % 12;
  const a = s * Math.min(l, 1 - l);
  const f = (n) => l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)));
  return "#" + [0, 8, 4].map((n) => Math.round(f(n) * 255).toString(16).padStart(2, "0")).join("");
}

/** WCAG contrast ratio of two #rrggbb colours. */
function contrast(a, b) {
  const lum = (c) => {
    const [r, g, bl] = [1, 3, 5].map((i) => {
      const v = parseInt(c.slice(i, i + 2), 16) / 255;
      return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
  };
  const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}

// ---------- Start-up banner ----------

// The banner waits for the theme (so it starts in the right colours),
// shows its short intro at least, and leaves once the game list is ready.
const SPLASH_MIN_MS = 1200;
const splash = { shownAt: 0, ready: false, after: null };

function splashGo() {
  const box = $("splash");
  if (!box || box.classList.contains("go")) return;
  box.classList.add("go");
  splash.shownAt = Date.now();
  if (splash.ready) splashReady();
}

function splashReady() {
  splash.ready = true;
  const box = $("splash");
  if (!box || !box.classList.contains("go") || box.classList.contains("out")) return;
  const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const wait = reduced ? 0 : Math.max(0, SPLASH_MIN_MS - (Date.now() - splash.shownAt));
  setTimeout(() => {
    box.classList.add("out");
    box.setAttribute("aria-hidden", "true");
    setTimeout(() => {
      box.remove();
      splash.after?.();
      splash.after = null;
    }, reduced ? 50 : 600);
  }, wait);
}

function start() {
  // Should the theme never answer, the banner still comes and goes.
  setTimeout(splashGo, 600);
  setTimeout(splashReady, 8000);
  $("search").addEventListener("input", (e) => {
    state.filter = e.currentTarget.value;
    renderList();
  });
  $("add-mod-file").addEventListener("click", (e) => busy("add", e.currentTarget, async () => {
    const id = await invoke("add_mod_file");
    if (id) {
      toast("Added. The game is in your list now.", "ok");
      await refreshList();
      await select(id);
    }
  }));
  $("open-mods-folder").addEventListener("click", () => invoke("open_mods_folder").catch((e) => toast(errorText(e), "error")));
  $("open-settings").addEventListener("click", () => $("settings").showModal());
  $("new-cheat").prepend(icon("add", 15));
  $("new-cheat").addEventListener("click", () => state.detail && openNewCheat(state.detail));
  $("new-kind").addEventListener("change", newCheatRows);
  $("new-form").addEventListener("submit", saveNewCheat);
  $("new-cancel").addEventListener("click", () => $("new-cheat-dialog").close());
  $("test-cheats").addEventListener("click", () => {
    const id = state.detail?.id;
    state.testing = state.testing === id ? null : id;
    render();
  });
  $("test-report-copy").addEventListener("click", async () => {
    const text = $("test-report-text");
    try {
      await navigator.clipboard.writeText(text.value);
      toast("Copied.", "ok");
    } catch {
      text.select();
      toast("Select all and copy with Ctrl+C.", "info");
    }
  });
  $("update-now").addEventListener("click", (e) => installUpdate(e.currentTarget));
  $("rollback").addEventListener("click", (e) => rollBack(e.currentTarget));
  $("update-key-save").addEventListener("click", (e) => busy("update-key", e.currentTarget, async () => {
    await invoke("update_key", { key: $("update-key-input").value });
    $("update-key-input").value = "";
    $("update-status").textContent = "Checking…";
    await checkUpdate();
    toast(update?.error ? update.error : "Key saved.", update?.error ? "error" : "ok");
  }));
  checkUpdate();
  setInterval(checkUpdate, 60 * 60 * 1000);
  $("news").addEventListener("close", markNewsSeen);
  $("open-news").addEventListener("click", () => { $("about").close(); showNews(WHATS_NEW); });
  // After the start-up banner, so no dialog opens on top of it.
  splash.after = showStartNotes;
  $("open-logs-folder").addEventListener("click", () => invoke("open_logs_folder").catch((e) => toast(errorText(e), "error")));
  $("remove-setup").addEventListener("click", (e) => removeSetup(e.currentTarget));
  $("find-values").addEventListener("click", (e) => findValues(e.currentTarget));
  $("edit-form").addEventListener("submit", (e) => { e.preventDefault(); saveEdit(); });
  $("edit-cancel").addEventListener("click", () => { $("edit-cheat").close(); editing = null; });
  $("edit-hotkey").addEventListener("keydown", (e) => {
    if (e.key === "Tab" || e.key === "Escape" || e.key === "Enter") return;
    e.preventDefault();
    if (e.key === "Backspace" || e.key === "Delete") { e.currentTarget.value = ""; hotkeyClash(); return; }
    const text = hotkeyText(e);
    if (text) { e.currentTarget.value = text; hotkeyClash(); }
  });
  $("edit-hold").addEventListener("keydown", (e) => {
    if (e.key === "Tab" || e.key === "Escape" || e.key === "Enter") return;
    e.preventDefault();
    if (e.key === "Backspace" || e.key === "Delete") { e.currentTarget.value = ""; hotkeyClash(); return; }
    const text = hotkeyText(e, true);
    if (text) { e.currentTarget.value = text; hotkeyClash(); }
  });
  for (const id of ["edit-hotkey", "edit-hold"]) {
    // Side buttons would go back and forward in the window; here they are keys.
    $(id).addEventListener("mousedown", (e) => {
      const text = mouseKeyText(e);
      if (!text) return;
      e.preventDefault();
      e.currentTarget.value = text;
      e.currentTarget.focus();
      hotkeyClash();
    });
    $(id).addEventListener("auxclick", (e) => { if (e.button === 3 || e.button === 4) e.preventDefault(); });
  }
  $("edit-free-key").addEventListener("click", () => {
    if (!editing) return;
    const key = freeHotkey(editing.gameId, editing.mod.id);
    if (!key) return toast("Every suggested key is taken. Press a key yourself.", "error");
    $("edit-hotkey").value = key;
    hotkeyClash();
  });
  $("undo").addEventListener("click", (e) => undoChange(e.currentTarget));
  document.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey && !e.shiftKey && !e.altKey && e.code === "KeyZ")) return;
    if (e.target.closest("input, textarea, select, dialog")) return;
    if (!connectedHere() || !state.session.undo) return;
    e.preventDefault();
    undoChange($("undo"));
  });
  $("all-off").addEventListener("click", (e) => busy("all-off", e.currentTarget, async () => {
    state.session = await invoke("all_off");
    toast("All cheats are off.", "ok");
  }));
  $("finder-add").addEventListener("click", (e) => addFound(e.currentTarget));
  $("finder-close").addEventListener("click", () => { state.finder.open = false; render(); });
  $("play-find").addEventListener("click", () => { state.playfind.open = !state.playfind.open; render(); });
  $("show-mod-file").addEventListener("click", () => state.detail && invoke("show_mod_file", { id: state.detail.id }).catch((e) => toast(errorText(e), "error")));
  $("saves-find").addEventListener("click", (e) => findSaves(e.currentTarget));
  $("team-input").addEventListener("change", (e) => {
    const on = e.currentTarget.checked;
    busy("team", null, async () => {
      state.session = await invoke("set_team", { on });
      toast(on ? "Cheats now cover the whole team. Switch them on again." : "Cheats now cover only you. Switch them on again.", "ok");
    });
  });
  $("saves-toggle").addEventListener("click", () => {
    if (!savesHere()) return;
    state.saves.expanded = !state.saves.expanded;
    renderSaves();
  });
  $("saves-apply").addEventListener("click", (e) => applySave(e.currentTarget));
  $("saves-discard").addEventListener("click", () => { if (savesHere() && state.saves.open) state.saves.open.edits = {}; renderSaves(); });
  $("saves-toggle-all").addEventListener("click", () => {
    const open = savesHere() && state.saves.open;
    if (open) open.showAll = !open.showAll;
    renderSaves();
  });
  $("saves-filter").addEventListener("input", (e) => {
    const open = savesHere() && state.saves.open;
    if (!open) return;
    open.filter = e.currentTarget.value;
    renderSaves();
  });
  const tryPassword = (button) => {
    const open = savesHere() && state.saves.open;
    if (open) openSave(open.source, button, $("saves-password-input").value);
  };
  $("saves-password-try").addEventListener("click", (e) => tryPassword(e.currentTarget));
  $("saves-password-input").addEventListener("keydown", (e) => { if (e.key === "Enter") tryPassword($("saves-password-try")); });
  $("add-game").addEventListener("click", (e) => busy("add-game", e.currentTarget, async () => {
    const id = await invoke("add_game");
    if (id) {
      toast("Added. Set it up, start it, then press Find values to get cheats.", "ok");
      await refreshList();
      await select(id);
    }
  }));

  $("scan-games").addEventListener("click", (e) => openMyGames(e.currentTarget));
  $("nav-home").addEventListener("click", goHome);
  $("game-feedback").addEventListener("click", (e) => openFeedback(e.currentTarget));
  $("open-help").addEventListener("click", (e) => openFeedback(e.currentTarget, true));
  windowButtons();
  $("nav-back").addEventListener("click", goBack);
  $("nav-forward").addEventListener("click", goForward);
  // The mouse's own back and forward buttons, and Alt+Left / Alt+Right.
  window.addEventListener("mouseup", (e) => {
    if (e.button === 3) { e.preventDefault(); goBack(); }
    if (e.button === 4) { e.preventDefault(); goForward(); }
  });
  window.addEventListener("keydown", (e) => {
    if (!e.altKey || e.ctrlKey || e.shiftKey) return;
    if (e.key === "ArrowLeft") { e.preventDefault(); goBack(); }
    if (e.key === "ArrowRight") { e.preventDefault(); goForward(); }
  });
  renderHistory();
  const showSort = () => {
    const next = SORT_NEXT[state.sort];
    $("sort-games").title = `${SORTS[state.sort]}. Click for ${SORTS[next].toLowerCase()}.`;
    $("sort-games").setAttribute("aria-label", $("sort-games").title);
  };
  $("sort-games").append(icon("sort", 14));
  showSort();
  $("sort-games").addEventListener("click", () => {
    state.sort = SORT_NEXT[state.sort];
    localStorage.setItem("zazam-sort", state.sort);
    showSort();
    render();
  });
  $("empty-all").addEventListener("click", (e) => openMyGames(e.currentTarget));
  $("empty-add").addEventListener("click", () => $("add-game").click());
  $("scan-again").addEventListener("click", (e) => scanGames(e.currentTarget));
  $("scan-close").addEventListener("click", () => { remember(); state.scan.open = false; render(); });
  $("nav-moddable").addEventListener("click", openModdable);
  $("moddable-close").addEventListener("click", () => { remember(); state.moddable.open = false; render(); });
  $("moddable-filter").addEventListener("input", (e) => { state.moddable.filter = e.currentTarget.value; renderModdable(); });
  $("scan-filter").addEventListener("input", (e) => { state.scan.filter = e.currentTarget.value; renderScan(); });

  // Icons in front of the fixed buttons.
  for (const [id, name] of [["nav-home", "home"], ["scan-games", "grid"], ["nav-moddable", "stack"], ["empty-all", "grid"], ["empty-add", "add"], ["add-game", "add"], ["add-mod-file", "file"], ["open-settings", "settings"], ["open-help", "help"], ["game-feedback", "help"], ["nav-back", "back"], ["nav-forward", "forward"], ["scan-again", "refresh"], ["find-values", "find"], ["play-find", "play"]]) {
    $(id)?.prepend(icon(name, 15));
  }
  // The theme (Dark, Midnight, Ember, Abyss, Sakura, Forest, OLED black or
  // One colour), saved in Zazam's settings.
  invoke("get_hotkey_sound").then((on) => { $("hotkey-sound").checked = on; }).catch(() => {});
  $("hotkey-sound").addEventListener("change", (e) => {
    invoke("set_hotkey_sound", { on: e.currentTarget.checked }).catch((err) => toast(String(err), "error"));
  });
  Promise.all([invoke("get_theme"), invoke("get_theme_color").catch(() => THEME_COLOR)]).then(([theme, color]) => {
    $("theme").value = theme;
    $("theme-color").value = color;
    applyTheme(theme, color);
  }).catch(() => {}).finally(splashGo);
  $("theme").addEventListener("change", (e) => {
    applyTheme(e.currentTarget.value, $("theme-color").value);
    invoke("set_theme", { theme: e.currentTarget.value }).catch((err) => toast(String(err), "error"));
  });
  // The window follows the picker while it is dragged; the colour is saved
  // once it is chosen.
  $("theme-color").addEventListener("input", (e) => applyTheme("custom", e.currentTarget.value));
  $("theme-color").addEventListener("change", (e) => {
    invoke("set_theme_color", { color: e.currentTarget.value }).catch((err) => toast(String(err), "error"));
  });
  refreshList().finally(splashReady);
  // How far the stores are read, for the loading page.
  window.__TAURI__.event?.listen("scan-progress", ({ payload: step }) => {
    const p = state.scan.progress || (state.scan.progress = { stores: {}, done: 0, total: 0 });
    if (step.step === "store") p.stores[step.store] = step.games;
    else if (step.step === "games") Object.assign(p, { done: step.done, total: step.total });
    if (state.scan.open && state.scan.loading) renderScan();
  }).catch(() => {});
  // The sidebar lists every game on this computer from the start: the
  // stores' own files are read once in the background (nothing is sent).
  state.scan.loading = true;
  state.scan.progress = null;
  invoke("play_stats").then((play) => { state.play = play || {}; render(); }).catch(() => {});
  invoke("scan_games")
    .then((games) => { state.scan.games = sameGamesOnce(games); })
    .catch((e) => console.error(e))
    .finally(() => { state.scan.loading = false; render(); });
  refreshSession();
  setInterval(refreshList, LIST_EVERY_MS);
  setInterval(refreshSession, SESSION_EVERY_MS);
}

start();

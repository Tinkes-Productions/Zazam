<p align="center">
  <img src="images/readme/banner.png" alt="Zazam: game cheats in one click. Single player, co-op, free." width="100%">
</p>

<p align="center">
  <a href="https://github.com/Tinkes-Productions/Zazam/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/Tinkes-Productions/Zazam?style=flat-square&color=f2ff2e&labelColor=14120a&label=release"></a>
  <a href="https://github.com/Tinkes-Productions/Zazam/releases"><img alt="Downloads" src="https://img.shields.io/github/downloads/Tinkes-Productions/Zazam/total?style=flat-square&color=f2ff2e&labelColor=14120a"></a>
  <img alt="Windows 10 and 11" src="https://img.shields.io/badge/Windows-10%20%7C%2011-f2ff2e?style=flat-square&labelColor=14120a">
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-f2ff2e?style=flat-square&labelColor=14120a"></a>
  <img alt="Made with Rust" src="https://img.shields.io/badge/made%20with-Rust-f2ff2e?style=flat-square&labelColor=14120a">
</p>

<p align="center">
  <b>Pick a game, flip a switch.</b><br>
  Infinite health, money, ammo, speed and more, alone or in co-op with friends.<br>
  Free, with nothing to set up by hand.
</p>

<p align="center">
  <a href="https://github.com/Tinkes-Productions/Zazam/releases/latest"><b>Download Zazam</b></a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#games">Games</a> ·
  <a href="#make-your-own">Make your own</a> ·
  <a href="#fair-play">Fair play</a>
</p>

> **Early beta.** Zazam works, but many of its ready-made cheats have not been tried in every game yet. Cheats that someone has tried carry a **Tested** mark. If one doesn't work, press **Help → Report a problem** in the app.

<br>

<img src="images/readme/headers/one-click.png" alt="One click. One key." width="100%">

### Cheats at the flip of a switch

Open a game in Zazam, start it, and switch cheats on in the window or with a hotkey while you play.

- **Keep it full:** health, stamina or ammo stay where you want them.
- **Set it once:** money, resources or experience jump to the amount you choose.
- **Slide it:** run speed, jump height or game speed, up and down with a key.
- **Hold a key:** slow motion, or a cheat that is on only while the key is down.
- **All off** (Ctrl+Shift+End) switches every cheat off and gives the game its own values back.

<br>

<img src="images/readme/headers/co-op.png" alt="Co-op with friends" width="100%">

### Cheats that stay on with friends

In co-op games, cheats keep working whether you host or join a friend. They change your own player, so your friends keep playing their normal game.

Competitive online games are left out, and Zazam never connects to a game that runs anti-cheat.

<br>

<a id="games"></a>
<img src="images/readme/headers/games.png" alt="100+ games ready" width="100%">

### Ready-made cheats, and your games found for you

Zazam finds the games on your computer (Steam, Epic Games, EA app and Ubisoft Connect) and lists the ones with ready-made cheats in the sidebar.

**Cheat library** shows every game Zazam has cheats for. Your own games are marked, each cover shows what its cheats change, and you can see whether a game needs a one-time **Set up** or nothing at all.

Supported engines: Unity (Mono and IL2CPP), Unreal Engine 4 and 5, .NET, Source, Frostbite, RE Engine and Godot 4. 64-bit games work, and so do 32-bit Unity games.

<br>

<img src="images/readme/headers/find-values.png" alt="Find values" width="100%">

### No cheats for your game yet?

**Find values** reads the game's own names for things like health, ammo and money, and offers them as cheats.

For games whose names can't be read, **Find by playing** takes over: change a value in the game (spend some money, take a hit), and Zazam narrows it down step by step.

<br>

<a id="make-your-own"></a>
<img src="images/readme/headers/new-cheat.png" alt="Make your own" width="100%">

### Your own cheats, without code

Press **New cheat** on a game's page to make a cheat from a value Zazam found, or from a class and name you already know. Pick what it does and give it a hotkey.

Cheats live in small JSON *mod files* in `%APPDATA%\Zazam\mods`, which you can share with others. A mod file holds names and numbers only, never programs. The format is described in [schema/mod.schema.json](schema/mod.schema.json), and every ready-made mod file is in [examples](examples).

<br>

<a id="get-started"></a>
<img src="images/readme/headers/get-started.png" alt="Get started" width="100%">

### Three steps

1. **Download** the installer from [Releases](https://github.com/Tinkes-Productions/Zazam/releases/latest) and run it. Zazam isn't code-signed yet, so Windows may warn about an *unknown publisher*. Choose **More info → Run anyway**.
2. **Pick a game.** Unity Mono games need **Set up** once: Zazam adds BepInEx and its small plugin to the game folder, and **Remove** takes them out again. Every other game is read from outside and needs nothing.
3. **Play.** Zazam connects on its own when the game starts. Switch your cheats on and have fun.

Switching a cheat off (or pressing **All off**) gives the game its own value back. The save editor makes a backup before it changes a save.

<br>

<a id="fair-play"></a>
<img src="images/readme/headers/fair-play.png" alt="Fair play" width="100%">

### Cheat where it's fun for everyone

- Use Zazam on your own, or in co-op with friends who are in on it.
- Never use it in competitive online games, ranked modes or games with leaderboards. Those games are left out, and games with anti-cheat (Easy Anti-Cheat, BattlEye and others) are refused.
- Online games can ban accounts for cheating. Zazam is made for games you own and play for fun.

<br>

## Privacy

Zazam only reads files on your own computer: the game stores' lists of your games, and the games themselves. It has no account and sends nothing about you anywhere. It contacts Steam's public store and image servers to get game covers (it sends only a game's name or Steam ID). Once an hour it asks GitHub whether a newer Zazam version is out, and it downloads one only when you press Update.

## Build from source

You need Windows, [Rust](https://rustup.rs) and the [.NET SDK](https://dotnet.microsoft.com/download) 6 or later.

```powershell
# The app, the command-line tool, both plugins, zazam-clr and the installer:
powershell -ExecutionPolicy Bypass -File scripts/build-installer.ps1
```

The installer lands in `target\release\bundle\nsis`. Building it also needs [Node.js](https://nodejs.org) (for the Tauri bundler).

## License

Zazam is released under the MIT license, see [LICENSE](LICENSE). It uses BepInEx (LGPL 2.1, downloaded into a Unity game when you press Set up), Tauri (MIT or Apache 2.0), ClrMD (MIT) and the Archivo font (SIL Open Font License 1.1).

Zazam is not affiliated with any game or game store it works with. Game names belong to their owners.

# Changing values in any game

The memory commands work in every 64-bit game (Unity, Unreal, own engines)
with nothing installed in the game. Start the game first, then run the
commands in a terminal. `zazam` means `target\release\zazam.exe`.

Zazam refuses games with anti-cheat. Use this only in single player or on
your own servers.

## Example: health

1. Look at your HP in the game, for example 100, and start a search:

   ```powershell
   zazam find Game.exe 100
   ```

   If the game shows a bar instead of a number, start with
   `zazam find Game.exe --unknown --type f32`.

2. Take some damage, so the HP changes, for example to 85. Then narrow the
   search down:

   ```powershell
   zazam next 85
   ```

   With a bar, use `zazam next --decreased`. Repeat until only a few
   addresses are left.

3. Change the value, or keep it fixed until you press Enter:

   ```powershell
   zazam write Game.exe 0x1E2C054A728 999
   zazam freeze Game.exe 0x1E2C054A728 100
   ```

   `freeze` puts the old value back when it stops.

If nothing matches, the game probably keeps the value as a decimal number:
start over with `--type f32`.

## Making it work after a restart

The address changes every time the game starts. To find a lasting route to
the value, look for a pointer path (`game.exe+1A2B0 --offsets 10,8`) and
turn its start into a pattern that also survives game updates:

```powershell
zazam signature Game.exe game.exe+1A2B0 --offsets 10,8
```

It prints `--aob` patterns and ready-made `read`, `write` and `freeze`
commands. The same pattern and offsets go into a mod file
(`engine: "memory"`), so others can use the mod without searching.

## Unity games

In Unity games, values can also be read and changed by name
(`PlayerHealth.health`) with the Zazam plugin, so no searching is needed.
`zazam setup Game.exe` installs it. It works out by itself which kind of
Unity game it is:

- Mono games (a `<Game>_Data\Managed` folder) get BepInEx 5 and
  `Zazam.MonoPayload.dll`.
- IL2CPP games (a `GameAssembly.dll`, like The Long Dark) get BepInEx 6 and
  `Zazam.Il2CppPayload.dll`. The first start after setup takes a minute or
  more, because BepInEx reads the game's classes once. Only 64-bit games.

The commands (`attach`, `get`, `set`) are the same for both.

## Unreal Engine games

Unreal Engine 4 and 5 games keep a list of every object and a
table of names in memory. `zazam unreal` finds both from outside the game,
without game-specific patterns and without installing anything:

```
zazam unreal FSD-Win64-Shipping.exe --top 15
zazam unreal FSD-Win64-Shipping.exe --class PlayerCharacter
zazam unreal FSD-Win64-Shipping.exe --fields PlayerHealthComponent
```

The first lists the classes with the most objects, the second lists objects
by class name, and the third shows a class's fields with their offsets,
types and the values in the first live object (class defaults are skipped).
Tested with Deep Rock Galactic (UE 4.27): the tables were found in half a
second, and the whole run over 260 000 objects took under 5 seconds.

`zazam unreal FSD-Win64-Shipping.exe --top 0 --find` lists the values the
app's Find values would suggest. Fields of the engine's own classes
(`/Script/Engine`, `/Script/CoreUObject` and other engine modules) are left
out, because every game has them and they are never the player's health or
money. In Deep Rock Galactic the run takes about 13 seconds and finds, for
example, `FSDSaveGame.Credits` and `PlayerHealthComponent.Damage`.

In the app, an Unreal game works like a Unity game without the plugin: mod
files use `"engine": "unreal"` and Unity-style targets (`class`, a `path`
of field names joined with dots, `scope` always `all`). Zazam reads and
writes the values from outside. A freeze writes its value every 50 ms. When
the objects go away (a new level), the freeze is paused, looks for the new
objects every 3 seconds, and puts old values back only on the objects they
came from. For Unreal games `%GAMEDIR%` in `saveDir` is the project folder
above `Binaries\Win64`, where the `Saved` folder is.

A path can look up one entry of a map field with `Field[key]`. The key is
a number, or a GUID written as four 8-digit hex groups, like
`Resources.OwnedResources[76D8DEAA-407D226C-D1AF3280-1E56638D]` (Magnite in
Deep Rock Galactic). `zazam unreal <game> --fields <Class>` shows what is
inside struct and map fields, with each map's keys and values. A map moves
in memory when it grows, so Zazam follows a path with a key again from its
object before every write instead of keeping the address.

Find values looks up to three structs deep and into maps of numbers. A
value is offered on the class that declares it (`AmmoDrivenWeapon.AmmoCount`
covers every gun). A map key that is a GUID is named after the object whose
ID field holds the same GUID, and an object key after the object itself. The
name is the object's `Title` text when it has one (`Enor Pearl`), or else
its asset name without the tags (`RES_CARVED_Magnite` is `Magnite`).

Engine classes are skipped, but the player's movement is in the engine's
`CharacterMovementComponent`. Find values adds those fields on their own
(walk, crouch, swim and fly speed, acceleration, jump height, air control,
gravity and the number of jumps) through `LocalPlayer` and
`PlayerController.Character`, so only the player on this computer changes,
not enemies or other players.

A cheat can also have a `teamTarget`: the same value for every player, like
`PlayerHealthComponent.Damage` for every player's health. When the player
plays alone or hosts, the "Whole team" switch uses those instead. Only the
host's game decides other players' values, so this does nothing when
someone else hosts. Switching it on or off switches every cheat off first,
so no value stays changed on the wrong players. A cheat marked
`"localOnly": true` changes a value that is only on this computer, like
money in the player's own save. It keeps working online and when someone
else hosts, because other players never see it.

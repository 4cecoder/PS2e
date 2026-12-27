# User guide

[Docs index](README.md)

| | |
|---|---|
| **This page covers** | The window, menus, controls, save states and discs |
| **Read it when** | You want to play or look at a game by hand |

## Running a game

```
ps2e [--bios <path>] [--disc <image>]
```

A disc image is a raw ISO of 2048-byte sectors. 2352-byte CD images are not
supported — the PS2 titles this targets are DVDs.

## The window

| Screen | What it is for | How to open it |
|---|---|---|
| Games | Every disc you have played, with a picture of where you left it | Start without `--disc`, or the house icon |
| Game | The game, with the whole window to itself | Pick a game, drop an image on the list, or use `--disc` |
| Pause menu | Save and load state, change disc, restart | Esc |
| Settings | Display, sound, controls and cheats | The gear icon |
| Debug tools | Memory, registers and console text beside the game | The `< >` icon |

Move the pointer over the game to show the bar with the icons and the speed.
It hides again after two seconds.

A gamepad works in the menus too: the d-pad moves, cross selects and circle
goes back. The guide button opens the pause menu.

### Discs

- **Start without a disc** runs the BIOS browser.
- **Change disc** opens the drive, asks for an image and closes the drive on
  it. The console is not reset, so a multi-disc game can ask for its next
  disc. The drive takes a few seconds to identify a disc, as on hardware.
- **Restart** is a power cycle. The disc and memory card stay in.
- Right-click a game to remove it from the list. The image is not deleted.

The list is `library.toml` and the pictures are in `covers/`, both next to
`config.toml`.

### Debug tools

Only the page on screen is fed by the emulator, so the others cost nothing.
While a text field there has focus it takes the keyboard, so typing an address
does not press pad buttons. Esc, or a click on the game, gives it back.

## Controls

| Keys | |
|---|---|
| Arrows | D-pad |
| Z / X / S / D | Cross / Circle / Square / Triangle |
| W / E / R / U | L1 / L2 / R1 / R2 |
| 1 / 3 | L3 / R3 |
| V / C | Start / Select |
| F5 / F9 | Save / load state |
| Esc | Pause menu, or back |
| F11 / F12 | Fullscreen / screenshot |

A gamepad drives the same pad in parallel with the keyboard, so either can
press any button. It is picked up automatically when one is plugged in.

Settings > Controls > Change keys opens a controller diagram with a box against
every button: click one and press a key to bind it. A key bound to two
buttons is outlined in red, which is allowed but rarely meant. OK writes
the bindings back and they persist with the rest of the settings.

The pad and the save/load shortcuts are also rebindable by hand; see the
`[keys]`, `[pad]` and `[hotkeys]` tables under
[Configuration](CONFIGURATION.md). Fullscreen and screenshot are fixed.

F12 writes a PNG into `screenshots/` next to `config.toml`.

Save states snapshot the whole machine to `state0.sst` next to
`config.toml`, or wherever `state` points, zstd-compressed (about 13 MiB of
a 40 MiB image, and roughly 0.4 s to write, which the machine pauses for).
The BIOS, disc image and memory card are not part of a state and carry over
on load; a state saved with a different BIOS loads with a warning in the
log.

## Installing a release

These builds come from the original project and do not contain this fork's
additions.

The [releases page](https://github.com/yuias/PS2e/releases) has a `.zip` for
Windows (x86-64) and a `.dmg` for macOS 14.2 or later (Apple silicon), each
holding `ps2e`, `ps2ctl` and this documentation. Those builds do not have this
fork's ARM recompilers, so on a Mac build the fork from source.

The macOS binaries are not notarized, so macOS refuses to open them at first.
Copy them out of the disk image and clear the quarantine flag:

```
xattr -d com.apple.quarantine ps2e ps2ctl
```

## See also

- [Configuration](CONFIGURATION.md): settings and key bindings
- [Cheats](CHEATS.md): pnach files and the memory scanner

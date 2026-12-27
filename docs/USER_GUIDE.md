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

Without `--disc` the BIOS browser runs. The machine starts running as soon
as the window opens.

"Insert disc..." in the Emulation menu swaps the disc the way the console
does: the drive opens, the file picker comes up, and the drive closes on
whatever was picked — cancelling puts the old disc back. Emulation never
stops, so a multi-disc title can change discs where it asks you to, and
from the browser the console picks the new disc up and boots it on its own.
It takes the drive a few seconds to spin a disc up and identify it, as it
does on hardware. "Boot disc..." is the same thing plus a power cycle, for
starting a disc over.

The window shows the display, with a menu bar for run control and a status
bar underneath. Emulation covers run/pause, step, reset (a power cycle; the
disc, memory card and mechacon NVRAM stay in), the two disc commands,
save/load state and screenshots; View toggles fullscreen, the
side pane and the TTY console, and sizes the window to a 720p or 1080p
display; Help lists the current key bindings.

Settings live in the side pane on the right, which has four pages behind a
row of tabs: Settings (display scaler, aspect ratio, deinterlacer, field
order, internal 2x rendering, master volume, keyboard bindings), Cheats
(the disc's pnach, one switch per cheat -- see [docs/CHEATS.md](CHEATS.md)),
Memory (a RAM viewer and the cheat-value scanner, which can turn a hit
into a cheat) and Registers (both CPUs' register files). Only the
page on screen is fed by the emulator, so the two behind it cost nothing,
and the whole pane can be closed from the View menu. The pane's width and
whether it opens are remembered in `config.toml`.

View > Display size resizes the *window* until the display itself is 720 or
1080 pixels tall, at whatever aspect ratio is selected, so a window dragged
to some arbitrary size can be put back to a known one. The side pane and the
TTY panel keep their size across it; only the display grows or shrinks. A
window too big for the desktop is whatever the window manager makes of it.

The window's own size is remembered across runs, so a display size picked
here comes back on the next launch along with it. Fullscreen is not saved.

While a text field in the pane has focus it takes the keyboard, so typing an
address does not also press the pad buttons those keys are bound to. Esc, or
a click on empty pane, hands the keyboard back.

The status bar names the image in the drive, and the window title carries the
disc's boot serial ("PS2e - SLPS-25418"): a PS2 disc has no printable game
title on it, so the serial stands in for one.

| Keys | |
|---|---|
| Arrows | D-pad |
| Z / X / S / D | Cross / Circle / Square / Triangle |
| W / E / R / U | L1 / L2 / R1 / R2 |
| 1 / 3 | L3 / R3 |
| V / C | Start / Select |
| F5 / F9 | Save / load state |
| F11 / F12 | Fullscreen (Esc leaves) / screenshot |

A gamepad drives the same pad in parallel with the keyboard, so either can
press any button. It is picked up automatically when one is plugged in.

Settings > Input > Keyboard opens a controller diagram with a box against
every button: click one and press a key to bind it. A key bound to two
buttons is outlined in red, which is allowed but rarely meant. OK writes
the bindings back and they persist with the rest of the settings.

The pad and the save/load shortcuts are also rebindable by hand; see the
`[keys]`, `[pad]` and `[hotkeys]` tables under
[Configuration](CONFIGURATION.md). Fullscreen and screenshot are fixed.

A screenshot writes the displayed frame as `screenshot_<epoch>.bmp` in the
working directory. Headless `--screenshot` picks its encoding from the
extension instead, so it writes the same BMP for a `.bmp` path and a PNG
for `.png`.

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
holding `ps2e`, `ps2ctl` and this documentation. The recompilers are x86-64
only, so the macOS build interprets all three processors and is slower.

The macOS binaries are not notarized, so macOS refuses to open them at first.
Copy them out of the disk image and clear the quarantine flag:

```
xattr -d com.apple.quarantine ps2e ps2ctl
```

## See also

- [Configuration](CONFIGURATION.md): settings and key bindings
- [Cheats](CHEATS.md): pnach files and the memory scanner

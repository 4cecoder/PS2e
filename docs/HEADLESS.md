# Headless mode

[Docs index](README.md)

| | |
|---|---|
| **This page covers** | Runs of a fixed length with no window |
| **Read it when** | You want a repeatable run for a regression check |

```
ps2e --cycles <n> [--disc <image>] ...
```

Runs without a window for the given number of EE cycles and exits, printing
the kernel and game TTY output as it appears. This is the bring-up and
regression path: a screenshot from a fixed cycle count is bit-identical run
to run, which is what changes get checked against.

| Flag | |
|---|---|
| `--cycles N` | EE cycles to run, then exit |
| `--press` | Hold a pad button, `<button>@<cycle>[-<cycle>]`, repeatable |
| `--insert` | Open the drive and close it on a new image, `<path>@<cycle>` |
| `--save-state <p>@<n>` | Write a save state at that cycle |
| `--load-state <p>` | Start from a save state instead of the reset vector |
| `--screenshot <p>` | Final framebuffer as `.bmp` or `.png`, by extension |
| `--screenshot-every N` | Also write `<stem>_<n>.<ext>` every N cycles |
| `--ui-shots <dir>` | Not headless: opens every screen of the window, writes a PNG of each, exits |
| `--wav <p>` | Write the SPU2 output as a 48 kHz stereo WAV |
| `--dump <dir>` | EE/IOP RAM, GS VRAM, VU1 and SPU2 dumps after the run |
| `--memcard <p>` | Card image to load and persist |
| `--cheats` | Apply `<disc>.pnach` next to the image |
| `--watch` | Log writers of `<ee\|iop>:<addr>[,<len>]`, repeatable |
| `--log <filter>` | Tracing filter, e.g. `info,ps2_core::tty=debug` |
| `--no-jit` | Interpret EE, VU1 and IOP instead of recompiling them |
| `--gs-inline` | Render on the emulation thread, no GS worker |
| `--internal-2x` | Render internally at 2x |
| `--region <r>` | Video timing until `SetGsCrt`, `ntsc` (default) or `pal` |

`--window` opens the window even when `--cycles` is given. `--watch` steps
the interpreter so it can compare bytes between instructions, which is slow;
the frames it produces still match the recompilers'.

Every cycle count takes digits, `_` separators or e-notation, so `13e9`,
`13_000_000_000` and `13000000000` are the same number. `--cycles` is a
duration, but the cycles in `--press`, `--insert` and `--save-state` are
read off the machine's own counter — which a save state carries, so from
`--load-state` they are positions in that state's timeline, not offsets
from the start of the run.

`--region` only sets the refresh and horizontal-blank rates the machine
starts with. Software owns the CRTC from there: the kernel's `SetGsCrt`
programs SMODE1's `CMOD` field, and an NTSC BIOS does so during its own
boot, so this is a pre-boot default rather than a way to force 50 Hz --
running a PAL BIOS is. It is also not what software *detects* as the
console's region, which comes from the BIOS image's ROMVER.

## See also

- [Command-line control](CLI.md): decide each step as you go
- [Debugger](DEBUGGER.md): attach LLDB or GDB

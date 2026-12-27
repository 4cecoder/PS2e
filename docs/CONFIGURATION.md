# Configuration

[Docs index](README.md)

| | |
|---|---|
| **This page covers** | Every setting in `config.toml` |
| **Read it when** | You want to change a default or rebind a key |

`config.toml` is searched at `<exe_dir>/config/config.toml`, then
`~/.config/PS2e/config.toml`. A commented template is generated on first
run. CLI flags override the file.

```toml
bios = "path/to/bios.bin"   # falls back to assets/SCPH-50000.bin
region = "ntsc"             # video timing before SetGsCrt: ntsc | pal
volume = 0.5                # master volume, 0.0..1.0
memcard = "memcard0.ps2"    # blank until the BIOS browser formats it
state = "state0.sst"        # save state; next to config.toml by default
scaler = "sharp"            # nearest | linear | sharp | lanczos
aspect = "4:3"              # 4:3 | 16:9 | native
deinterlace = "bwdif"       # weave | bob | blend | adaptive | adaptivedebug
                            # | bwdif ("yadif" parses but is not in the menu)
swap_fields = false         # flip which rows each field lands on
internal_2x = false         # true 2x edges on 3D geometry
cheats = false              # apply <disc>.pnach next to the disc image
                            # (which of its cheats are off: cheats.toml)
tools = false               # show the debug tools at startup
tools_width = 460.0         # and the width they open at
window_width = 1024.0       # window size at the last exit, in egui points
window_height = 768.0

[keys]                      # digital pad; egui key names
cross = "Z"
start = "V"

[pad]                       # same pad from a gamepad; gilrs button names
cross = "South"
start = "Start"

[hotkeys]                   # frontend shortcuts
save_state = "F5"
load_state = "F9"
```

Key names are the ones egui reports: letters and digits as themselves
(`"X"`, `"1"`), arrows as `"Up"`/`"Down"`/`"Left"`/`"Right"`, plus
`"Enter"`, `"Backspace"`, `"Space"`, `"F1"`..`"F35"`. Omitted buttons keep
their defaults, and an unrecognized name falls back to the default with a
warning in the log.

Gamepad names are the `gilrs` ones: `"South"`/`"East"`/`"North"`/`"West"`
for the action pad, `"DPadUp"`..`"DPadRight"`,
`"LeftTrigger"`/`"LeftTrigger2"` and the right-hand pair, `"Start"`,
`"Select"`, `"LeftThumb"`/`"RightThumb"`, `"Mode"`, `"C"`, `"Z"`.

Settings changed from the menus are written back when the window closes,
which replaces the template's comments with the plain values.

## See also

- [User guide](USER_GUIDE.md): the same settings in the menus

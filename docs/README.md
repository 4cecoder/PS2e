# Docs index

Each page does one job. Start with the row that matches your task.

## Use the emulator

| Page | What it answers |
|---|---|
| [User guide](USER_GUIDE.md) | How do I install it, run a disc, and use the window and save states? |
| [Configuration](CONFIGURATION.md) | What does each setting do, and how do I rebind keys? |
| [Cheats](CHEATS.md) | How do I use pnach cheats and find values in memory? |
| [Limitations](LIMITATIONS.md) | What does not work yet? |

## Inspect a game

| Page | What it answers |
|---|---|
| [Agent workflow](AGENT_WORKFLOW.md) | What are the steps, from first boot to comparing a port? |
| [Parity workflow](PARITY_WORKFLOW.md) | Where does my port first differ from the original game? |
| [Command-line control](CLI.md) | What can `ps2ctl` do? |
| [Headless mode](HEADLESS.md) | How do I make a fixed, repeatable run? |
| [Debugger](DEBUGGER.md) | How do I attach LLDB or GDB? |

## Change the emulator

| Page | What it answers |
|---|---|
| [Engineering rules](RULES.md) | What must every change do before it is accepted? |
| [Architecture](ARCHITECTURE.md) | How is the code organized, and why? |
| [Fork notes](FORK_NOTES.md) | What does this fork add to yuias/PS2e, and is it proven? |
| [Hardware notes](hw-notes.md) | How does the real hardware behave, and how do we know? |

## Words used in these pages

| Term | Meaning |
|---|---|
| EE | Emotion Engine, the PS2's main processor |
| IOP | The second processor. It handles discs, sound, pads and memory cards |
| GS | Graphics Synthesizer, the chip that draws the picture |
| VU0, VU1 | Vector units, used for 3D math |
| VIF | The interface that unpacks data into a vector unit |
| SIF | The link between the EE and the IOP |
| DMA | Copying memory without the processor doing it |
| Savestate | A snapshot of the whole machine that can be loaded later |
| Lockstep | The emulator advances only when told to |

# AI-Agent & Automated Reverse-Engineering Workflow

[Docs index](README.md)

`PS2e` includes a deterministic, lockstep control protocol (`ps2e --control-port <port>`) and a zero-dependency Rust CLI (`ps2ctl`) designed so both developers and AI agents can boot, inspect, debug, checkpoint, and visually verify **any** PlayStation 2 game without fragile GUI automation.

Run `ps2ctl --agent-guide` at any time to print a compact quick-reference playbook directly to stdout.

## Core Loop (Zero to 1:1 Verification)

### 1. Launch Headless Lockstep Session
```bash
ps2e --bios /path/to/bios.bin --disc /path/to/game.iso --control-port 9002 &
ps2ctl --wait 15 state json
```
- `--wait <secs>` retries until the control port is accepting connections (no shell `sleep` loops needed).
- `state json` returns a single-line JSON object (`ee_pc`, `iop_pc`, `cycles`, `frames`, `vblanks`, `region`, `field_hz`, `held`, `tray`).

### 2. Boot Once, Checkpoint Savestates, Iterate in Milliseconds
Use `until frame changed max <n>v` to advance past BIOS/logo/loading screens automatically without guessing frame counts, then save zstd-compressed checkpoints (or in-memory `@0`..`@15` slots):
```bash
ps2ctl --batch <<'EOF'
until frame changed max 900v
frame captures/title.png
seq start:10v none:60v cross:10v none:120v
savestate states/main_menu.ps2state
frame captures/main_menu.png
EOF
```
Every subsequent run reloads `states/main_menu.ps2state` in milliseconds and executes deterministically in lockstep.

### 3. Diagnose Hangs & Hardware State Without GDB
```bash
ps2ctl regs ee             # EE PC, COP0 (status/cause/epc), HI/LO, all 32 GPRs
ps2ctl regs iop            # IOP PC, COP0, all 32 GPRs
ps2ctl regs hw             # INTC, DMAC, VIF0/1 stall/CHCR, GIF, SIF flags/FIFOs
ps2ctl tty                 # EE/IOP kernel & game printf output
ps2ctl peek ee 00100000 64 # Side-effect-free memory dump
```

### 4. Discover & Track Game State in RAM
```bash
ps2ctl scan start ee 4 exact 100
ps2ctl run 60v
ps2ctl scan filter decreased
ps2ctl scan list 20
ps2ctl until ee <hexaddr> 4 changed max 300v
```

### 5. Pure-Rust 1:1 Visual Diff (No Python Needed)
Compare a PS2 ground-truth capture against a native port screenshot directly via `ps2ctl diff`:
```bash
ps2ctl diff captures/ps2_scene.png captures/native_scene.png captures/diff_heatmap.png
# Output:
# {"width":512,"height":448,"mae_rgb":4.210,"psnr_db":31.42,"diff_pct":1.85}
```
The optional 3rd argument writes a 4x amplified RGB error heatmap PNG so visual mismatches are immediately obvious.

### 6. Check a Port Function by Function
Record what a function does in the game, run the same inputs through the port,
and ask for the first difference. See the [parity workflow](PARITY_WORKFLOW.md).

## Debugging without GDB

Breakpoints, write watchpoints and stepping run on the same machinery as the
gdb stub, driven from the control port. They are available while no gdb
client is attached.

```bash
ps2ctl break add ee 00181078            # also pc/ra/sp, or a symbol name
ps2ctl watch add ee 00200000 4 w        # write watch; DMA writers are named
ps2ctl run 5v                           # stops at a hit and says why
# stopped reason=watch core=ee pc=0x... ra=0x... addr=0x00200000 old=0x0 new=0x5 writer_pc=0x... cycle=...
ps2ctl continue max 2v                  # always bounded: stops or reports 'limit'
ps2ctl step ee 10                       # n instructions
ps2ctl finish ee max 1v                 # until return to the entry ra, sp restored
ps2ctl until pc ee 00181100 max 30v
ps2ctl run 5v json                      # one-line JSON with the same fields
```

While breakpoints or watchpoints exist, or `finish`/`until pc` is running, the
EE runs single-issue and one instruction at a time, which is slower and
changes cycle timing against a free run. Read watchpoints are not supported:
the bus has no read hook.

Symbols and code reading, also over the control port:

```bash
ps2ctl sym load game.elf             # ELF32 .symtab, or an nm / ld map / 'addr name' file
ps2ctl break add ee main+0x10        # symbols work wherever an address does
ps2ctl sym 001810a8                  # -> 0x001810a8 loadModule+0x30
ps2ctl disasm pc 12                  # EE: MIPS III, MMI, COP0/1/2 (VU0 macro); .word if unknown
ps2ctl bt                            # HEURISTIC stack walk from prologue scans
```

`bt` reads the code for `addiu sp,sp,-N` and `sd ra,off(sp)`; it is wrong for
functions that move sp conditionally or dynamically and for tail calls. Every
reply that lists frames says so. The symbol table is shared by both cores, so
load IOP module symbols only when you are debugging the IOP.

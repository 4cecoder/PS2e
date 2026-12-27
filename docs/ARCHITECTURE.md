# PS2e Architecture

[Docs index](README.md)

PS2 (PlayStation 2) emulator in Rust. Follows the structure and philosophy of
the sibling project PS1e: lightweight, component-oriented like the real
hardware, and designed as a bring-up/verification tool for the custom BIOS
reimplementation project (`PS2BiosRebuild`).

## In short

- `ps2-core` is the machine. It does not know about windows, files or sockets.
- `ps2-app` is the program around it: the window, headless mode and the
  `ps2ctl` control port.
- `ps2-debug` lets LLDB and GDB attach.
- The interpreters define correct behaviour. The recompilers must match
  them.
- The EE and IOP advance together in small steps, so every run can be
  repeated exactly.

| Section | What it answers |
|---|---|
| [Goals](#goals) | What is PS2e for? |
| [Workspace layout](#workspace-layout) | Which crate does what? |
| [Component map](#component-map-ps2-core) | Which file holds which part of the machine? |
| [Decisions](#decisions) | Why is it built this way? |
| [Milestones](#milestones) | What is finished? |

## Goals

- Lightweight and fast native app (Windows/macOS/Linux).
- Components mirror the real hardware and own their own state.
- Rich debug logging in debug builds — the emulator doubles as the primary
  debug environment for the custom BIOS (no existing PS2 emulator has strong
  enough debug tooling for that).
- LLDB attach for game debugging (`ps2-debug`, one gdb-remote port per core).
- Future: a wasm build with an HTML5 front-end driving the platform-independent
  core.

## Workspace layout

| Crate       | Role                                                                  |
| ----------- | --------------------------------------------------------------------- |
| `ps2-core`  | Platform-independent emulator core. No windowing, graphics API or I/O dependencies; wasm-safe. |
| `ps2-app`   | Native front-end (the `ps2e` binary): headless CLI for bring-up (`--cycles`, screenshots, `--press` scripting, `--watch`, dumps, save states), a lockstep automation port driven by the `ps2ctl` client (`--control-port`), and an eframe/wgpu window with keyboard and gilrs gamepad input, cpal audio and a TOML config (default without `--cycles` or `--control-port`, forced with `--window`). |
| `ps2-debug` | gdb-remote debug stub (LLDB first-class), EE and IOP targets on separate TCP ports. `--debug-ee <port>` / `--debug-iop <port>`; `--wait-debugger` holds at the reset vector until attach. |

Planned crates:

| Crate       | Role                                                        |
| ----------- | ----------------------------------------------------------- |
| `ps2-wasm`  | wasm bindings for a browser front-end.                       |

## Component map (ps2-core)

```
ps2-core/src/
├── lib.rs        # Ps2System: EE + IOP interleave (8:1), JIT chains to the next due event, idle skipping, save states, power cycle
├── bus.rs        # Both memory maps, MMIO dispatch, EE/IOP DMA, INTC/DMAC, CDVD + mechacon NVRAM, SIO2, TLB, TTY and kputs capture
├── cheats.rs     # pnach patches, grouped by [Name] section, applied at vblank through the debugger's poke path
├── sif.rs        # SIF mailboxes/flags/control + SIF0/SIF1 FIFOs
├── timers.rs     # EE timers (lazy counts, compare interrupts)
├── gif.rs        # GIF tag parser (packed/reglist/image) feeding the GS
├── vif.rs        # VIF0/VIF1 command parser and UNPACK expansion into VU memory
├── vu1.rs        # VU micro interpreter: VU1, VU0 micro mode and VU0 macro mode
├── vu1_jit/      # VU1 recompiler, cached per microprogram image
├── jit_arena.rs  # RWX bump arena shared by the three recompilers
├── prof.rs       # `profile` feature: TSC scopes, instruction/PC histograms
├── ee/
│   ├── mod.rs    # R5900 interpreter (128-bit GPRs, MMI, COP2 macro, branch delay slots)
│   ├── cop0.rs   # Status/Cause/EPC, exceptions, ERET, interrupt gating
│   ├── fpu.rs    # COP1 (non-IEEE single-precision; host f32 approximation for now)
│   ├── issue.rs  # Dual-issue cost model, shared by the interpreter and the JIT
│   └── jit/      # recompiler: block cache (mod.rs), emit_x64.rs, emit_a64.rs, bus helpers
├── iop/
│   ├── mod.rs    # R3000A interpreter (load delay slots, PS1-style COP0)
│   └── jit/      # IOP recompiler: short directly-linked blocks, ending at any non-RAM access
├── ipu/
│   ├── mod.rs    # MPEG-2 macroblock decoder: registers, both FIFOs, bit reader, every command
│   ├── vlc.rs    # The variable-length code tables
│   └── pixel.rs  # IDCT and colour conversion
├── gs/
│   ├── front.rs  # EE-side GS: privileged registers, CSR/IMR, command stream to the worker, deinterlace compositing
│   ├── mod.rs    # Registers, vertex kick, IMAGE/local transfers, VRAM accessors, scanout, internal 2x
│   ├── layout.rs # Hardware page/block/column addressing for every pixel format
│   ├── canvas.rs # VRAM as a canvas the row-banded worker pool can share
│   ├── clut.rs   # The 1 KB CLUT buffer and TEX0's CLD semantics
│   └── raster.rs # Triangle/sprite rasterization, texture row cache, mipmaps, fog, fast row loops, blending
└── spu2/
    ├── mod.rs    # Registers, transfer engine, ADMA ring, MMIX routing, mixer
    ├── voice.rs  # ADPCM decode, Gaussian interpolation, ADSR envelopes
    └── reverb.rs # Reverb unit (nocash formula at 24 kHz over ESA..EEA)
```

Not yet split out: a full 10-channel `dmac/` — the channels live in `bus.rs`,
and SIF2 is still a stub. Scheduling is a due-time table (`Bus::timers_due`,
`Timers::next_event`, `Spu2::next_due`) that bounds idle jumps and JIT chains
rather than an event queue; timers, deferred DMA and SPU2 completions still
fire from the catch-up tick.

## Decisions

### CPU execution

**Choice:** Interpreters (`match`-based) as the reference; recompilers
for the EE (`ee/jit/`), the IOP (`iop/jit/`) and VU1 (`vu1_jit/`) behind the
`jit` feature. Each has a shared block cache (`mod.rs`) and one emitter per
host: `emit_x64.rs` and `emit_a64.rs`. All write code through
`jit_arena.rs`, which also handles Apple silicon's write protection. `build.rs`
lists the hosts each recompiler supports

**Why:** The interpreters stay authoritative and wasm-safe. The EE recompiler
translates blocks that keep registers in the `Cpu` struct, calls back into the
interpreter for anything it does not translate, and ends blocks at control flow
so exceptions/branches keep the interpreter's semantics; a chain of linked
blocks runs to the next due event, then the IOP/timers/vblank advance by the
same cycles. The IOP recompiler ends a block at any access that leaves IOP RAM.
Both cores skip stepping while spinning in their kernel idle loops (only an
interrupt can move them). `--no-jit` interprets all three; the debugger always
steps the interpreters.

### GS rendering

**Choice:** Software rasterizer over VRAM in the hardware page/block/column
layout (`gs/layout.rs`), on a worker thread behind `GsFront` (`threads`
feature)

**Why:** Accuracy and debuggability first, same as PS1e. The real layout
matters: games pack CLUTs and overlay formats in ways a linear model breaks.
Everything the EE can observe (CSR/IMR, SIGNAL/FINISH, display registers) is
decided on the EE side at enqueue time, so the worker only owns VRAM and stays
deterministic. wgpu only uploads the final framebuffer.

### BIOS

**Choice:** LLE only, SCPH-50000 as the reference image

**Why:** The emulator must faithfully run the original BIOS so it can validate
the reimplemented one. No HLE hooks in the execution path.

### TTY observation

**Choice:** Watch writes to the EE SIO TXFIFO (0x1000F180)

**Why:** The kernel's debug output channel. Pure observation, no effect on
execution — safe for BIOS bring-up.

### Bus design

**Choice:** Concrete fields + address `match` dispatch, no traits

**Why:** Simplicity and speed; avoids generics. Same as PS1e.

### EE↔IOP timing

**Choice:** Alternating slices at the 8:1 clock ratio (EE 294.912 MHz : IOP
36.864 MHz) as the reference; under the recompilers the EE runs a linked chain
to the next due event and the IOP/timers/vblank replay the same span, and with
both cores idle the machine jumps to that event

**Why:** Simple and deterministic, and bit-identical to the interpreter's
interleave, which `iop_jit_diff.rs` checks instruction by instruction.

### Address translation

**Choice:** KSEG0/1 fold, real EE TLB for mapped segments with a 1024-entry
translation cache and a one-page instruction-fetch cache

**Why:** Games map their own pages; the caches keep the common case at a
compare and a load.

### Cycle counting

**Choice:** 1 cycle per EE issue group: an 8-byte-aligned, hazard-free
ALU(+load/store) couple dual-issues (`ee/issue.rs`), everything else is 1
cycle/instruction

**Why:** The R5900 pairs most integer ops; without this, fixed CPU delay loops
(PS2LOGO's boot pacing) ran ~2x long. The model is position-based (aligned
couples only, reset across control flow) so JIT block seams cannot split a
pair, and one pure function serves both the interpreter and the JIT — the
bit-identical-frames protocol depends on both counting alike. Memory wait
states still unmodeled.

### Profiling

**Choice:** `--features profile`: rdtsc scope accounting per subsystem plus
EE/IOP instruction and PC histograms;
`crates/ps2-core/examples/{gs,ee,iop}_bench.rs`

**Why:** Sampling profilers need elevation on the development box; the scopes
answer "which subsystem" and the histograms "which loop" cheaply.

### Logging

**Choice:** `tracing` with per-component targets (`ps2_core::ee::cpu`,
`ps2_core::tty`, …)

**Why:** Fine-grained runtime filtering through `--log`. No static max-level
feature is configured, so a release build still pays the filter check.

### Unimplemented ops/MMIO

**Choice:** EE: log at `error` and panic. IOP: raise Reserved Instruction, as
hardware does. VU1: warn once per opcode and run the slot as a nop. MMIO: warn
once per register and shadow.

**Why:** On the EE, silently continuing past an unknown instruction corrupts
state, and a loud stop with context is the iteration loop. The IOP's own kernel
reports the exception, which is the more useful instrument; a VU1 pair we
cannot decode carries nothing that stopping would recover.

### Save states

**Choice:** `serde` + `postcard` over the component structs, versioned by
`STATE_VERSION` in `lib.rs` and bumped whenever a serialized layout changes;
the front-end wraps the blob in a zstd frame

**Why:** Host-owned assets stay outside the state and are carried across a load
by one path (`Ambient`): the BIOS by fingerprint, and the disc, memory card and
NVRAM because rolling back storage the guest has already written through would
corrupt it.

### Debugger

**Choice:** PS1e `psx-debug` design: polled TCP, no threads, `pump(&mut sys,
budget)`; one gdb-remote port per core instead of gdb multiprocess extensions

**Why:** The cores are lock-stepped 8:1, so halting either target halts the
whole machine and per-core ports keep the single-thread protocol LLDB already
speaks. EE registers are presented as 64-bit GPR/LO/HI (low halves; MMI upper
halves, LO1/HI1, SA not exposed) under a `mips64el` triple so doubleword ops
disassemble. Write watchpoints (`Z2`) are polled per instruction against a byte
snapshot — slow but exact, and they catch DMA writes too. DMA writes are
attributed to their engine in the stop reply. Debugger memory access goes
through side-effect-free `peek8`/`poke8`; MMIO whose read is a plain load of
state (GS privileged registers, timers, DMAC, INTC, SIF) is served, FIFOs and
handshakes are refused.

## Milestones

| # | Milestone | Status |
|---|---|---|
| 1 | EE bring-up | Done |
| 2 | IOP and SIF | Done |
| 3 | DMAC, GIF and GS | Done |
| 4 | CDVD and ELF loading | Done |
| 5 | VU, VIF, IPU, SPU2 and pads | Mostly done |
| 6 | Front-end and speed | In progress |

### Details

1. **EE bring-up** *(done)* — R5900 interpreter + bus + BIOS load; runs
   SCPH-50000 through full kernel init to the DECI2 manager banner.
2. **IOP + SIF** *(done)* — R3000A core, SIF mailboxes/flags + SIF0/SIF1
   DMA, EE/IOP interrupts and timers. Cooperative boot completes: IOP
   modules load, SIF RPC works, EELOAD restarts the kernel into OSDSYS.
3. **DMAC + GIF + GS** *(done)* — software rasterizer (hardware VRAM
   layout, bilinear filtering, a CLUT buffer modelling TEX0's CLD,
   mipmap level selection, fog, integer pixel pipeline), GIF paths 1-3,
   VIF0/VIF1 with real UNPACK, VU1 and VU0 micro mode, VU0 macro mode,
   real EE TLB, scanout with field doubling. The OSD renders end to end
   (browser, system configuration, version screens).
   `ps2-debug` was pulled forward from milestone 6 and is done: attach,
   halt, registers, memory, breakpoints, single-step, polled write
   watchpoints on both cores.
4. **CDVD + ELF loading** *(done)* — osdconfig/NVRAM/RTC, memory card
   (MagicGate replies), 2048-byte-sector ISO streaming, disc key,
   DEC-SET, PS2LOGO → LoadExecPS2 → EELOAD → game ELF.
5. **VU/VIF/IPU/SPU2/pads** *(mostly done)* — SIO2 pads and cards, SPU2
   voices (Gaussian-interpolated) / ADMA / MMIX routing / reverb with
   WAV capture and live cpal output; Amagami (SLPS-25918) is playable
   through its title, menus, name entry and prologue, and its streamed
   music reaches the output bit-exact (`tools/adxcmp.py`). The IPU
   decodes MPEG-2 macroblocks through to pixels and full-motion video
   plays. Not yet: VU1 timing (the flag pipeline and the integer branch
   hazard are modelled, Q/P latency and running alongside the EE are
   not), SPU2 sweep volumes (approximated as full volume), IPU `PACK`
   to 4-bit indexed output.
6. **Front-end and speed** *(in progress)* — Front-end *(done)*:
   eframe/wgpu window with keyboard and gilrs gamepad input (rebindable;
   the gamepad also drives both analog sticks and the menus), a game list
   with covers, a pause menu, settings with a per-cheat page, debug tools
   (a memory viewer with a cheat-value scanner that can keep a hit as a
   cheat, both register files, console text), save states (postcard + zstd), disc
   swapping through the drive tray, pnach cheats applied at vblank, F11
   fullscreen, BMP and PNG screenshots, window size and 720p/1080p
   display presets persisted in `config.toml`, a GPU display scaler
   (sharp / Lanczos / linear / nearest), selectable deinterlacing of
   field-buffer output (weave / bob / blend / motion-adaptive / yadif /
   bwdif, composited at vblank on the GS thread; FIELD=1 is the top
   field, with a swap option), internal 2x rendering, a PAL/NTSC
   pre-boot region, and audio rate control that slows playback instead
   of starving when the machine lags. Speed: recompilers for the
   EE (block linking, chains run to the next due event), the IOP and
   VU1; GS on a worker thread with the queue run across a rayon pool in
   two-row bands, which is what makes the small-triangle rushes
   parallel; idle-loop skipping on both cores that jumps straight to the
   next due bus tick or vblank (the periodic tick itself runs only when
   a timer, SPU2 sample or deferred DMA completion is due); IMAGE
   uploads streamed as one command per run; and specialised rasterizer
   row loops (flat fills, textured MODULATE sprites with fixed-point u,
   incremental triangle spans, SSE2 modulate/blend/16-bit bilinear) for
   the setups the game and the OSD actually draw, and texture row-cache
   fills that skip the per-texel wrap and move column pairs as u64 loads
   (the fills were the OSD's single largest GS cost). **The throughput
   figures below are obsolete** — they were taken before the IOP and VU1
   recompilers, the banded GS batch and the IPU landed, and have not been
   retaken. On an idle box the OSD's blur-heavy boot screens ran at about
   real time (3G cycles in 10.0 s vs the 10.2 s a console takes; their
   slowness is what starved the audio buffer during the boot chime) and
   the game at ~3.5x. The EE dual-issues aligned, hazard-free instruction
   couples (`ee/issue.rs`, one pure cost model shared by the interpreter
   and the JIT so frames stay bit-identical between them); PS2LOGO's delay
   loops run at the hardware's 4 cycles per iteration and every
   CPU-bound boot phase takes ~20-35% fewer cycles. The "missing"
   PS-mark/PS2-logo boot fades turned out to be the OSD's first-boot
   sequence, gated on the NVRAM "initialized" flag; the mechacon NVRAM
   is now backed by `<bios>.nvm` (PCSX2's layout), so a fresh file boots
   like a new console into the setup wizard and the saved settings
   persist (docs/hw-notes.md). Next: re-measure the small-triangle
   rushes now that the batch is banded across the pool, and the wasm
   front-end.

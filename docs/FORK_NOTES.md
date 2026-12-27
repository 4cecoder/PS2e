# Fork notes

[Docs index](README.md)

| | |
|---|---|
| **This page covers** | What this fork adds to [yuias/PS2e](https://github.com/yuias/PS2e), and why |
| **Read it when** | You maintain PS2e, or want to know if a change is proven |

PS2e is yuias's work. This fork follows its `main` and adds tools for people
who port or decompile PS2 games. Take anything here that is useful.

**Evidence** says how we know a hardware claim is true:

- **Documented**: a public reference says so.
- **Observed**: we saw a real game or the BIOS do it.
- **Inferred**: it follows from other code or facts. Treat it as unproven.

## Summary

| Change | Touches the core? | Evidence | Status |
|---|---|---|---|
| [Debugger commands](#1-debugger-commands) | No | Tests | Kept |
| [Recomp tools](#2-recomp-tools) | A small hook, off by default | Tests | Kept |
| [Timer overflow interrupt](#3-timer-overflow-interrupt) | Yes | Documented | Kept |
| [24-bit SIF1 tag size](#4-24-bit-sif1-tag-size) | Yes | Documented | Kept |
| [VIF row-offset modes](#5-vif-row-offset-modes-stmod) | Yes | Inferred | Kept, needs a hardware check |
| [ARM recompilers](#6-arm-recompilers) | Yes | Tests | Kept |
| [Timer flags need their interrupt enabled](#7-timer-flags-need-their-interrupt-enabled) | Yes | Observed | Kept |
| [VU branch after a run of writes](#8-vu-branch-after-a-run-of-writes) | Yes | Observed | Kept |
| [VU constant and divide timing](#9-vu-constant-and-divide-timing) | Yes | Observed | Kept |
| [Faster software drawing](#10-faster-software-drawing) | Yes, same pixels | Tests | Kept |
| [16-bit frames and Z buffers](#11-16-bit-frames-and-z-buffers) | Yes | Documented | Kept |
| [Voice loop address](#12-voice-loop-address) | Yes | Observed | Kept |
| [Window design](#13-window-design) | No | Pictures | Kept |
| [Palette lost in a flush](#14-palette-lost-in-a-flush) | Yes | Test | Kept |
| [Speed on Apple silicon](#15-speed-on-apple-silicon) | No | Measured | Kept |
| Timer interrupt on every match | Yes | Contradicted | **Dropped** |
| EE access to `0x1D000000` | Yes | One write seen | **Not included** |
| Tests, hooks and docs | No | | Kept |

## Changes

### 1. Debugger commands

- **What:** `ps2ctl` gains `break`, `watch`, `continue`, `step`, `finish`,
  `until pc`, `disasm`, `sym` and `bt`.
- **Why:** a script can find what wrote a value without attaching gdb.
- **How:** the gdb server's breakpoint code moved to
  `crates/ps2-debug/src/breaks.rs`. The gdb server and `ps2ctl` both use it.
- **Test:** `cargo test -p ps2-debug && cargo test -p ps2-app dbg`
- **Limits:** no read watchpoints. The EE runs one instruction at a time while
  a breakpoint is set, so timing differs from a free run. `bt` is a guess.

### 2. Recomp tools

- **What:** `capture fn`, `compare`, `cov`, `trace calls`, `memsnap`, `dump`.
- **Why:** they show the first call where a port differs from the game.
- **How:** `crates/ps2-core/src/probe.rs` watches the EE and never writes to
  the machine. When off, it costs one pointer test per step.
- **Test:** `cargo test -p ps2-core --test probe && cargo test -p ps2-app`
- **Limits:** the interpreter runs while a tool is on, which is slower.
- **Guide:** [Parity workflow](PARITY_WORKFLOW.md)

### 3. Timer overflow interrupt

- **What:** a timer overflow raises an interrupt when its flag goes from 0
  to 1. Compare already worked this way.
- **Evidence:** documented in ps2tek.
- **See also:** change 7, which settles when the flag is set.
- **Test:** `cargo test -p ps2-core timers`

### 4. 24-bit SIF1 tag size

- **What:** the size in an IOP SIF1 tag uses 24 bits. The top byte is ignored.
- **Evidence:** documented in ps2tek. No game was seen to need it.
- **Test:** `cargo test -p ps2-core iop_sif1_tag_size_is_24_bits`

### 5. VIF row-offset modes (STMOD)

- **What:** `UNPACK` can add the row registers to the data.
- **Evidence:** ps2tek names the mode but not the arithmetic. The arithmetic
  is inferred from reading PCSX2. No code was copied.
- **Not known:** what hardware does on fill writes. We add nothing there.
- **Test:** `cargo test -p ps2-core stmod`

### 6. ARM recompilers

- **What:** the EE, IOP and VU1 recompilers also run on 64-bit ARM.
- **Why:** Apple silicon had only the interpreters, too slow for games.
- **How:** the block caches are shared. The x86-64 code moved to `emit_x64.rs`
  and `emit_a64.rs` is new.
- **Test:** `cargo test -p ps2-core --features jit,threads`

### 7. Timer flags need their interrupt enabled

- **What:** a timer sets its compare or overflow flag only while that interrupt
  is enabled.
- **Evidence:** observed. 007 Nightfire waited forever at LOADING before this.
- **Test:** `cargo test -p ps2-core timers`

### 8. VU branch after a run of writes

- **What:** a VU branch sees an integer register as it was before the whole run
  of writes in front of it, not only the last one.
- **Evidence:** observed. In Ed, Edd n Eddy a vertex loop never ended, so the
  first level was a black screen. See the [hardware notes](hw-notes.md).
- **Test:** `cargo test -p ps2-core --features jit vu1_jit`

### 9. VU constant and divide timing

- **What:** an `I`-bit constant reaches the next pair, not the one beside it.
  A divide's result reaches `Q` after 7 cycles (13 for `RSQRT`), not at once.
- **Evidence:** observed. Without these, Ed, Edd n Eddy draws no ground, sky or
  characters, then draws them with every triangle stretched. See the
  [hardware notes](hw-notes.md).
- **Test:** `cargo test -p ps2-core --features jit vu1`

### 10. Faster software drawing

- **What:** fogged triangles, 4-bit textures and frames with only their alpha
  masked use the fast row loops. An upload flushes the queue only when it
  touches memory the queue uses. Triangle setup divides in 64 bits.
- **Why:** 3D scenes used the slow per-pixel path. The first level of Ed, Edd n
  Eddy went from 10 to 15 frames per second on a 32-thread PC.
- **Evidence:** the output is byte for byte the same.
  `row_loops_match_the_per_pixel_pipeline` compares the loops, and
  `uploads_between_draws_do_not_change_the_picture` compares the queue.
- **Test:** `cargo test -p ps2-core gs::`
- **Limits:** still far from full speed in 3D scenes. Drawing on the GPU is the
  next step.

### 11. 16-bit frames and Z buffers

- **What:** drawing to a `PSMCT16`, `PSMCT16S`, `PSMZ16` or `PSMZ16S` buffer
  uses 16-bit pixels at 16-bit addresses.
- **Why:** they were drawn as 32-bit. 007 Nightfire copies each finished frame
  to a 16-bit buffer, so its 3D scenes were coloured noise.
- **Test:** `cargo test -p ps2-core sixteen_bit`
- **Limits:** no dithering, and only the per-pixel path draws them.

### 12. Voice loop address

- **What:** starting a sound voice keeps the loop address (`LSAX`) written
  before it. It was overwritten with the voice's start address.
- **Why:** a music driver starts the first half of its buffer with `LSAX` on
  the second half. The first half looped on itself, and the driver, which waits
  to see the second half playing, did not refill it. The title music of *Ed,
  Edd n Eddy: The Mis-Edventures* repeated its first second for 29 seconds.
- **Test:** `cargo test -p ps2-core a_loop_address_written_before_key_on`

### 13. Window design

- **What:** a game list, a full-window picture, a pause menu and a settings
  window replace the menu bar, status bar and side pane. The debug tools open
  beside the game when asked for.
- **Where:** `ps2-app/src/ui/` (one file per screen), `theme.rs`, `library.rs`.
- **Check:** `ps2e --disc <image> --ui-shots <dir>` writes a picture of every
  screen.
- **Font:** Inter, under the SIL Open Font License in `assets/inter/`.

### 14. Palette lost in a flush

- **What was wrong:** queueing a primitive can draw the queue first. That
  freed the block the new primitive's palette was already in, and the next
  palette was written over it. The primitive was drawn in the wrong colours.
- **Fix:** a flush keeps the blocks; they are freed only when no primitive
  can refer to one.
- **Where:** `gs/raster.rs`, `ClutPool`.
- **Check:** `a_palette_survives_the_flush_its_own_primitive_causes`.

### 15. Speed on Apple silicon

Every step gives the same picture as before (frame hashes compared).

| Change | Where |
|---|---|
| Workers draw while the GS thread decodes the next primitives | `gs/lanes.rs` |
| Depth is tested before the texture is read | `gs/raster.rs`, `fast_tri_row` |
| VIF1 and XGKICK take whole blocks instead of single words | `vif.rs`, `gif.rs` |
| Divides, conversions, MAX, MINI, CLIP and flag tests are translated | `vu1_jit/emit_a64.rs` |
| Flags are computed only where something can read them | `vu1_jit/shared.rs`, `flag_uses` |
| 48 VU1 programs stay translated instead of 8 | `vu1_jit/mod.rs` |
| The emulator and drawing threads ask for the fast cores | `thread_priority.rs` |

- **Measured:** 300 frames of the first yard in The Mis-Edventures on an M1:
  360 to 238 billion instructions, system time 9 s to 1.7 s. On an x86-64
  machine limited to 8 cores: 15 to 24 frames per second.
- **Check:** `random_flag_programs_agree`, `quadwords_match_single_words`.

## Answers to the review of pull request 1

Thank you for the review. It was right on every point below.

| Review point | Answer |
|---|---|
| `STATE_VERSION` was not raised | Correct. We use your version 13. |
| VIF0 could stall forever | Correct. We use your fix (329a0cc). |
| Timer interrupts on every match | Correct. ps2tek documents the 0-to-1 rule, so ours was dropped. Nightfire runs without it. We could not reproduce the stall it was meant to fix. |
| EE access to `0x1D000000` needs a source | Correct. We only saw the BIOS write `0x20` to `0x1D000040`, so it is not included. |
| The status bar would freeze on a still picture | Correct. We use your version (092c76f). |
| The channel test needed updating | Correct. We use your update (c076f8d). |
| `SLICE` should stay at 1 ms | Correct. It is 1 ms. |

You later added the ARM drawing code from that pull request (fc32370). Thank
you. The fork now tests it on Linux ARM for every core change.

## Keeping up with upstream

1. Merge `yuias/PS2e` `main` with a merge commit. Do not squash it, or the
   next merge conflicts again.
2. Run the full tests.
3. Update this page if upstream now has one of these changes.

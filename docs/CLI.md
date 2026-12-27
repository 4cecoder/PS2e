# Command-line control (`ps2ctl`)

[Docs index](README.md)

| | |
|---|---|
| **This page covers** | Driving the emulator one step at a time from a shell, script or AI agent |
| **Read it when** | You are testing, reverse engineering or checking a port |

```
ps2e --control-port 9002 [--disc <image>] [--load-state <path>]
```

The emulator runs in lockstep: it advances only when commanded, so every
observation is deterministic and an operator can look at the result of one
step before choosing the next. `ps2ctl` sends one command per invocation
over TCP:

```
ps2ctl run 20s                # advance (frames by default; s/c suffixes)
ps2ctl run 3v                 # three vblanks, stopping just past the edge
ps2ctl run to 158e9           # advance to an absolute EE cycle
ps2ctl press circle 30        # hold buttons for 30 frames, then release
ps2ctl seq cross:2v none:1v cross:2v  # two taps in one round trip
ps2ctl until 00100000 1 eq 3 max 600v  # run until a byte becomes 3 (checked per vblank)
ps2ctl input set up           # hold until changed; applied during run
ps2ctl input clear            # release everything held
ps2ctl frame shot.png         # dump the display, .png or .bmp
ps2ctl frameb png             # the same frame over the socket, base64
ps2ctl vram v.bin             # dump the raw 4 MiB of GS VRAM
ps2ctl peek 00100000 64       # hex dump EE memory (side-effect-free)
ps2ctl peek iop 00010000 16   # the IOP's bus view instead
ps2ctl peekb 00100000 65536   # base64, up to the full 32 MiB EE RAM
ps2ctl peekm 00100000:64 00200000:16  # one base64 line per range
ps2ctl scan start 4 exact 100 # find every 4-byte value 100 in EE RAM
ps2ctl scan filter decreased  # narrow to candidates whose value dropped
ps2ctl scan list              # '<addr> <value> <previous>' per hit, hex
ps2ctl poke 00100000 deadbeef # write RAM
ps2ctl disc open              # open the tray, keeping the disc in it
ps2ctl disc close game.iso    # close it on a new image (or bare: the old one)
ps2ctl tty                    # kernel/IOP TTY since the last call
ps2ctl cheat list             # pnach sections, and the master switch
ps2ctl cheat apply on         # nothing applies until this is on
ps2ctl cheat on 0             # toggle one section (in memory only)
ps2ctl savestate s.st         # snapshot; loadstate restores it
ps2ctl savestate @3           # in-memory slot; loadstate @3 restores it
ps2ctl reset                  # power cycle; disc and card stay in
ps2ctl state                  # pcs, cycle, frame, vblanks, region, held, tray
ps2ctl quit
```

## Find a bug

```
ps2ctl break add ee 00181078        # stop when the EE reaches this address
ps2ctl watch add ee 00200000 4      # stop when these 4 bytes change
ps2ctl continue max 60v             # run until a stop, or 60 vblanks
ps2ctl step ee 10                   # run 10 instructions
ps2ctl finish                       # run until this function returns
ps2ctl disasm pc 12                 # show the code here
ps2ctl sym load game.map            # use names instead of addresses
ps2ctl bt                           # who called this (a guess)
```

## Compare a port with the game

```
ps2ctl capture fn 001a2b3c count 200 out game.jsonl max 600v
ps2ctl compare game.jsonl port.jsonl     # first call that differs
ps2ctl cov start                         # record which code runs
ps2ctl cov stop
ps2ctl cov save menu.cov
ps2ctl cov diff idle.cov menu.cov        # code that only ran in the menu
ps2ctl trace calls start out calls.jsonl # record who calls what
ps2ctl memsnap save @0                   # then: memsnap diff @0 live
ps2ctl dump elf-overlay 00100000:4096 code.elf  # open in Ghidra
```

The steps are in the [parity workflow](PARITY_WORKFLOW.md). These tools use the
interpreter while they are on, so the machine runs slower.

`ps2ctl help` lists the full command set.

A typical loop: `press`/`run` → `frame`/`peek`/`tty` → decide → repeat, with
`savestate`/`loadstate` for branching exploration. The control port and the
debugger can be active simultaneously; execution commands are refused while
a debugger is attached. Replies are written whole, however large; a client
that stops reading is dropped after five seconds. `vblanks=` in `state`
counts vblank-unit advances made by this session (`run`, `press`, `seq` and
`until` with `v`), not the machine's field count, and it is not reset by
`loadstate` or `reset`.

This is a separate mode from the `--cycles` batch run, not a modifier on it:
a scripted `--press circle@150e9` and a client deciding when to press cannot
both own the machine, so the batch-only flags are refused alongside
`--control-port`. The cycle counts are the same ones the batch flags take,
so a number read off `state` goes straight into a `--press` or
`--save-state` recipe. A press still lands on the same frame either way, so
a sequence worked out here reproduces as a batch run.

## See also

- [Agent workflow](AGENT_WORKFLOW.md): the same commands as a step-by-step loop
- [Parity workflow](PARITY_WORKFLOW.md): find where a port first differs
- [Headless mode](HEADLESS.md): fixed-length runs

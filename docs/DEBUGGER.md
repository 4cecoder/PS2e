# Debugger (LLDB and GDB)

[Docs index](README.md)

| | |
|---|---|
| **This page covers** | Attaching LLDB or GDB to either CPU |
| **Read it when** | You want an interactive source-level style debugger |

```
ps2e --cycles <n> --debug-ee 9000 --debug-iop 9001 --wait-debugger
```

Each core gets its own port and its own stub, speaking the gdb-remote serial
protocol with LLDB as the primary client; plain GDB works too.
`--wait-debugger` holds execution at the reset vector until a client
attaches, and needs one of the two ports. Halting either core halts the
whole machine — the two run in lockstep. `--watch` is the cheaper way to
answer "who wrote this address" and is refused alongside either port.

```
(lldb) gdb-remote localhost:9000
(lldb) breakpoint set --address 0x00082080
(lldb) continue
```

Registers (read and write), memory read/write, software breakpoints,
single-stepping and interrupt are supported, along with write watchpoints,
which are polled per instruction and so catch DMA writes too; read and
access watchpoints are not. EE registers are 64-bit on the wire (mips64el);
the IOP is the PS1-style 32-bit layout. Disassembly requires an LLVM build
that includes the Mips target.

## See also

- [Command-line control](CLI.md): scripted inspection with `ps2ctl`

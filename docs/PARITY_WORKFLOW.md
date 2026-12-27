# Parity workflow for decomp and recomp ports

[Docs index](README.md)

PS2e records what the original code does, and `ps2ctl compare` tells you
where your port first stops agreeing with it. No GUI, no debugger.

## Loop

1. Boot to the scene that calls the function and save a state
   (`savestate`, `loadstate`).
2. Capture the function's calls:

   ```
   ps2ctl capture fn 0x001a2b3c count 200 mem a0+0x10:64 mem 0x00400000:256 \
       out oracle.jsonl max 600v
   ```

   `mem` ranges are read on entry and again at the matching return. A range
   is `<addr>:<len>` or `<reg>+<off>:<len>` (the register's value at entry,
   so `a0+0x10:64` follows the pointer the call was given). Calls are
   matched by return address and stack pointer, so recursion and nested
   calls work. A call that never returns is written with `"out":null`.
   `max` is the longest the run may take (`v` vblanks, `s` seconds, `c`
   cycles); `count` stops it earlier.
3. In your port's test harness, read each call's `in`, set up the port,
   call it, and write one line per call in the same schema (below), leaving
   out whatever you cannot or need not reproduce.
4. Compare:

   ```
   ps2ctl compare oracle.jsonl actual.jsonl
   ```

   Exit 0: match. 1: diverged. 2: bad input. `json` as the last argument
   gives one line of JSON. The first divergence is reported with its call
   index, field, byte offset, expected and actual values (and as f32 where
   that is plausible) and the call's inputs.

While a capture, `cov` or `trace calls` is armed the EE runs on the
interpreter, not the recompiler, and the machine behaves exactly as without
it (same cycles, memory and frames). The interpreter and the recompiler
schedule the IOP slightly differently, so cycle counts after a `run` can
differ between the two modes; captures taken with either agree.

## File format

JSON Lines, UTF-8, schema `ps2-fn-oracle`, version 1. All numbers that are
machine values are hex strings, so C, C++ and Rust can emit them with
`printf("0x%x")`. Readers accept any hex length (up to 128 bits) and plain
JSON integers.

Line 1 (header, optional in `actual`):

```
{"schema":"ps2-fn-oracle","v":1,"engine":"ps2e","fn":"0x80100000",
 "mem":[{"id":0,"expr":"a2+0:8","len":8}]}
```

One line per call:

```
{"v":1,"idx":0,"depth":0,
 "in": {"cycle":3,
        "regs":{"a0":"0x...","a1":..,"a2":..,"a3":..,"t0":..,"t1":..,"t2":..,"t3":..,
                "sp":..,"gp":..,"ra":..},          // 128-bit, 32 hex digits
        "fpr":{"f0":"0x3f800000", ... "f31":..},   // bit patterns
        "fcr31":"0x01000001",
        "mem":[{"id":0,"addr":"0x80200000","len":8,"data":"0000000000000000"}]},
 "out":{"cycle":7,
        "regs":{"v0":"0x...","v1":"0x..."},
        "fpr":{"f0":"0x00000000"},
        "mem":[{"id":0,"addr":"0x80200000","len":8,"data":"0700000000000000"}]}}
```

- `idx` is the entry order; calls are written in return order, so a
  recursive call's inner calls come first. Compare pairs calls by `idx` (by
  line position when `idx` is missing).
- `depth` is the number of open calls of the function at entry.
- `data` is bytes in memory order, lowercase hex. `"data":null` marks a
  range that was not readable.
- `compare` checks what `expected` has in `out` (`regs`, `fpr`, `mem` by
  `id`). `in` is only echoed. Addresses (`addr`) are never compared, so a
  port may use its own pointers.

## What compare does and does not claim

- Exact by default. Anything in `expected.out` that `actual` leaves out is
  listed under `NOT COMPARED` and is never counted as a match. If nothing at
  all could be compared, the exit code is 2.
- The report starts with `MATCH` only when every recorded field was compared.
  Otherwise it starts with `MATCH, PARTIAL`, and `complete` is `false` in the
  JSON. Both exit 0, so a script that needs a full check should test
  `complete`.
- A call missing from either side is a divergence. So is a port call written
  with `"out":null` (it did not return) when the original returned.
- Relaxations are explicit, repeatable, and printed in every report
  (`comparison: RELAXED`, and under `tolerances`, `ignored`, `masks` in the
  JSON):
  - `--tol <field>=<abs>[/<rel>]`: read as f32 (a register's low 32 bits, an
    FPR, or `mem<id>` as an array of f32).
  - `--ignore <field>` or `--ignore mem<id>:<lo>-<hi>` (byte offsets).
  - `--mask <field>=0x<bits>`: compare only those bits, e.g.
    `--mask v0=0xffffffff` for a 32-bit port against the 64-bit sign-extended
    register.

## Other commands for finding the function

`cov`, `trace calls`, `memsnap` and `dump` are listed by `ps2ctl help`.

## Example

`docs/examples/parity/adder.expected.jsonl` is a capture of a three-
instruction function (`*a2 = a0 + a1; return a0 + a1`) made with the command
above. `crates/ps2-app/tests/parity_example.rs` replays it through a correct
port and one that returns `a0 + a1 + 1` when `a0 > 10`; the first matches
(exit 0), the second diverges at call 1 on `out.regs.v0` (exit 1).

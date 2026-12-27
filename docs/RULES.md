# Engineering rules

[Docs index](README.md)

These rules keep the emulator correct and easy to check. They are short on
purpose, in the manner of safety-critical coding rules.

**Shall** means required. **Should** means expected unless the change explains
why not.

## Summary

| Rule | In one line |
|---|---|
| [1](#rule-1-test-first) | Write the failing test first |
| [2](#rule-2-show-the-evidence) | Say how you know what the hardware does |
| [3](#rule-3-same-input-same-result) | The same input gives the same result |
| [4](#rule-4-interpreter-and-recompiler-agree) | Interpreter and recompiler agree |
| [5](#rule-5-tools-only-observe) | Debug tools do not change the game |
| [6](#rule-6-every-wait-has-a-limit) | Every wait has a limit |
| [7](#rule-7-fail-clearly) | Fail clearly |
| [8](#rule-8-version-the-savestate) | Version the savestate |
| [9](#rule-9-one-change-one-purpose) | One change, one purpose |
| [10](#rule-10-no-game-data) | No game data in the repository |

## Rule 1: Test first

A behaviour change shall come with a test that fails without it and passes with
it. Existing tests shall not be weakened to make a change pass.

**Why:** a test that never failed has not proved anything.

## Rule 2: Show the evidence

A change to hardware behaviour shall name its evidence and label it:

| Label | Meaning |
|---|---|
| Observed | Seen in a running game or BIOS, with steps to repeat it |
| Documented | Stated in a source you have read, with the location |
| Inferred | A reasoned guess. Say what would confirm it |

Findings shall be written in [Hardware notes](hw-notes.md). Code shall not be
copied from emulators under an incompatible license.

**Why:** a fix for one game can break another. The next reader must be able to
judge how strong the reason was.

## Rule 3: Same input, same result

Two runs with the same BIOS, disc and input shall reach the same state at the
same cycle.

**Why:** a bug that can be repeated can be fixed.

## Rule 4: Interpreter and recompiler agree

A change to a processor shall give the same result in the interpreter and in
every recompiler (x86-64 and 64-bit ARM). The interpreter is the reference.

**Why:** a difference would make bugs depend on the machine. The random-program
tests (`ee_jit_diff`, `iop_jit_random`, `vu1_jit`) compare the two and need no
BIOS.

## Rule 5: Tools only observe

Reading, tracing and capturing shall not change the emulated machine. A command
that does change it, such as `poke`, shall say so in its help text.

**Why:** a measurement that changes the game cannot be used to check a port.

## Rule 6: Every wait has a limit

A command that runs until something happens shall take a maximum and stop
there.

**Why:** scripts cannot notice that they are stuck.

## Rule 7: Fail clearly

An error shall say what failed and where. Unsupported hardware shall be
reported, not silently ignored.

**Why:** a silent failure shows up later, far from its cause.

## Rule 8: Version the savestate

A change to saved data shall increase `STATE_VERSION`.

**Why:** otherwise an old savestate loads as wrong data instead of being
refused.

## Rule 9: One change, one purpose

A commit shall do one thing, and its message shall say why. Unrelated changes
shall be separate.

**Why:** small changes can be reviewed, reverted and reused on their own.

## Rule 10: No game data

BIOS images, discs, savestates, captures and game code shall not be committed.
Tests shall use small programs written for the test.

**Why:** that material belongs to its owners, and tests must run for everyone.

## Set up the hooks

```
brew install lefthook   # or see https://lefthook.dev
lefthook install
```

| When | What it checks | Time |
|---|---|---|
| Commit | No game data, no conflict markers, no broken doc links | About a second |
| Push | Tests of the crates you changed | Minutes, or nothing for docs |

## What the pipeline runs

The files you change decide how much is tested.

| You changed | Tests that run |
|---|---|
| Only docs | Link check |
| The app, `ps2ctl` or tools | Link check and quick tests on Linux |
| The emulated machine (`ps2-core`), the debugger or dependencies | All of the above, and deep tests: Linux ARM, Windows, and the core with its recompiler and threads switched off |

The rules are in `tools/ci_scope.sh`. The pipeline has no BIOS, so run this
yourself after changing the IOP or its recompiler:

```
cargo test --release -p ps2-core --features jit --test iop_jit_diff -- --ignored
```

## Keep builds fast and small

| Do this | Why |
|---|---|
| Install [sccache](https://github.com/mozilla/sccache) and set the two lines below | Every checkout and branch reuses compiled dependencies |
| Test one crate: `cargo test -p ps2-core --features jit,threads` | Skips the window and graphics code, which is most of the build |
| Run `tools/clean_builds.sh` now and then | Lists build directories by size. `--apply` deletes those unused for a week |

In `~/.cargo/config.toml`, with a size limit so the cache cannot fill the disk:

```toml
[build]
rustc-wrapper = "sccache"

[env]
SCCACHE_CACHE_SIZE = "10G"
```

## Before you submit

- [ ] `cargo test --workspace --locked` passes on ARM and on x86-64.
- [ ] The new test failed before the change.
- [ ] Hardware claims are in [Hardware notes](hw-notes.md) with a label.
- [ ] New commands are in `ps2ctl help` and in
      [Command-line control](CLI.md).
- [ ] Comments follow the [comment style](../AGENTS.md#comment-style).

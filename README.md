# PS2e

PS2e is a PlayStation 2 emulator written in Rust. It runs games, and it lets
you inspect a running game from the command line.

This repository is a fork of [yuias/PS2e](https://github.com/yuias/PS2e), which
is the original project. The fork adds command-line tools for people who
decompile, recompile or port PS2 games.

**You must supply your own PS2 BIOS image (4 MiB) and disc images.** Neither is
included.

## Quick start

1. Install a recent stable Rust toolchain.
2. Build:

   ```
   cargo build --release
   ```

3. Run a game:

   ```
   target/release/ps2e --bios <bios.bin> --disc <game.iso>
   ```

The build makes two programs in `target/release/`:

| Program | Purpose |
|---|---|
| `ps2e` | The emulator |
| `ps2ctl` | Controls a running `ps2e` from a shell or script |

## Find what you need

| I want to | Read |
|---|---|
| Play a game | [User guide](docs/USER_GUIDE.md) |
| Change a setting or a key | [Configuration](docs/CONFIGURATION.md) |
| Control the emulator from a script | [Command-line control](docs/CLI.md) |
| Reverse engineer a game or check a port | [Agent workflow](docs/AGENT_WORKFLOW.md) |
| Attach LLDB or GDB | [Debugger](docs/DEBUGGER.md) |
| Change the emulator's code | [Engineering rules](docs/RULES.md) |
| See every page | [Docs index](docs/README.md) |

## Know before you start

- The recompilers are x86-64 only. On ARM, including Apple silicon, PS2e
  interprets all three processors and is slower.
- Some hardware is incomplete. See [Limitations](docs/LIMITATIONS.md).
- Ready-made builds are on the
  [original project's releases page](https://github.com/yuias/PS2e/releases).
  They do not contain this fork's additions. See
  [Installing a release](docs/USER_GUIDE.md#installing-a-release).

## License

MIT. See [LICENSE](LICENSE).

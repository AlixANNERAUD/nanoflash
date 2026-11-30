# Nano 33 BLE example

A firmware for the Arduino Nano 33 BLE (nRF52840). It does nothing: it shows how a firmware gets
its memory layout from nanoflash, and how Cargo flashes it. The tutorial [Flash and monitor a Nano
33 BLE with cargo run](../../docs/src/tutorials/cargo-run-nano-33-ble.md) walks through it.

| File | Role |
| --- | --- |
| `Cargo.toml` | Names the board in `[package.metadata.nanoflash]`, and depends on `cortex-m-rt` and `panic-halt`. |
| `board/manifest.toml` | The board manifest. It lists no image: the runner supplies the ELF file. |
| `board/layout.toml` | The layout of the flash: Arduino's bootloader in the first 64 KiB, the application after it, from `0x10000`. |
| `deny.toml` | The `cargo-deny` configuration of the example. |
| `build.rs` | `Build::package().memory("RAM", 0x2000_0000, 256 * 1024).generate()`: writes the constants of the layout and the whole `memory.x` that `cortex-m-rt` includes. |
| `src/main.rs` | Includes the constants and loops forever. |
| `.cargo/config.toml` | The target `thumbv7em-none-eabihf` and the runner `nanoflash run`. |

- The firmware has no `memory.x` of its own, and `nanoflash` refuses one: the build script when it
  runs, and the linker at every link.
- `src/main.rs` has `#![forbid(unsafe_code)]`. The `unsafe` that `#[cortex_m_rt::entry]` expands to
  does not count, because the lint ignores code that a macro of another crate writes.
- The package is not a member of the workspace of the repository, because it builds for a
  microcontroller and has its own `Cargo.lock` and its own target directory.
- The `Cargo.lock` of the package records the version of the path dependency `nanoflash`. A release
  of the library changes that version, and the next build of the example updates the lockfile.
  `mise run example` does not pass `--locked` for this reason.
- The example uses the path dependency `nanoflash = { path = "../../crates/nanoflash", features = ["build"] }`,
  so that CI builds the library of the same commit. In your own firmware, use the crates.io
  version: `nanoflash = { version = "0.1", features = ["build"] }`.

## Build

```console
$ cargo build --release
```

From the root of the repository, `mise run example` builds the firmware and checks that its ELF
file starts at the offset of the `application` partition and fits its size. CI runs the same task.
Nothing in the repository runs `cargo run` on a board.

## Flash

Attach the board and install the command from crates.io:

```console
$ cargo install --locked nanoflash-cli
$ cargo run --release
```

Cargo builds the firmware and hands the ELF file to `nanoflash run`, which restarts the board into
its bootloader, writes the application through SAM-BA, restarts the board into the application and
shows its serial output. Add `-- --no-monitor` to flash only. Press the reset button of the board
twice if the touch at 1200 baud does not start its bootloader.

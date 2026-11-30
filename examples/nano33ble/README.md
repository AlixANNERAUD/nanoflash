# Nano 33 BLE example

A firmware for the Arduino Nano 33 BLE (nRF52840). It does nothing: it shows how a firmware gets
its memory layout from nanoflash, and how Cargo flashes it.

- `Cargo.toml` names the board in `[package.metadata.nanoflash]`.
- `board/manifest.toml` is the board manifest. It lists no image: the runner supplies the ELF file.
- `board/layout.toml` is the layout of the flash: Arduino's bootloader in the first 64 KiB, the
  application after it, from `0x10000`.
- `build.rs` writes the constants of the layout and the whole `memory.x` that `cortex-m-rt`
  includes. The firmware has no `memory.x` of its own, and `nanoflash` refuses one: the build script
  when it runs, and the linker at every link.
- `src/main.rs` includes the constants and loops forever. It has `#![forbid(unsafe_code)]`:
  the `unsafe` that `#[cortex_m_rt::entry]` expands to does not count, because the lint ignores
  code that a macro of another crate writes.
- The package is a separate package, not a member of the workspace of the repository, because it
  builds for a microcontroller and has its own `Cargo.lock` and its own target directory.
- `.cargo/config.toml` sets the target `thumbv7em-none-eabihf` and the runner `nanoflash run`.

The `Cargo.lock` of the package records the version of the path dependency `nanoflash`. A release
of the library changes that version, and the next build of the example updates the lockfile.
`mise run example` does not pass `--locked` for this reason.

## Build

```console
$ cargo build --release
```

From the root of the repository, `mise run example` builds the firmware and checks that its ELF
file starts at the offset of the `application` partition and fits its size.

## Flash

Attach the board and install the command. Nothing is on crates.io yet, so install it from the
repository until the first registry release:

```console
$ cargo install --locked --git https://github.com/AlixANNERAUD/nanoflash nanoflash-cli
```

Then run:

```console
$ cargo run --release
```

Cargo builds the firmware and hands the ELF file to `nanoflash run`. `nanoflash run` restarts the
board into its bootloader, writes the application through SAM-BA, restarts the board into the
application and shows its serial output. Add `-- --no-monitor` to flash only.

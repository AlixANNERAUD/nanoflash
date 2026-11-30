# nanoflash

[![crates.io](https://img.shields.io/crates/v/nanoflash.svg)](https://crates.io/crates/nanoflash)
[![docs.rs](https://img.shields.io/docsrs/nanoflash)](https://docs.rs/nanoflash)
[![CI](https://github.com/AlixANNERAUD/nanoflash/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/AlixANNERAUD/nanoflash/actions/workflows/ci.yml)
[![codecov](https://codecov.io/github/AlixANNERAUD/nanoflash/graph/badge.svg)](https://codecov.io/github/AlixANNERAUD/nanoflash)
[![vulnerabilities](https://vulnerabilites.anneraud.fr/badges/864dab79c27abd0a2dea60dda6c2755f.svg)](https://vulnerabilites.anneraud.fr/public/f6b4cbfa68cfc88ebcb7f3b4b9457939)
[![License: MIT OR Apache-2.0](https://img.shields.io/crates/l/nanoflash.svg)](#licence)
[![MSRV](https://img.shields.io/crates/msrv/nanoflash.svg)](https://github.com/AlixANNERAUD/nanoflash/blob/main/crates/nanoflash/Cargo.toml)

Lay out flash and write firmware to microcontroller boards of any vendor, through one API:
natively (Rust library and `nanoflash` command) and in the browser (WebAssembly, an npm package
and a drop-in web component).

- **One layout file** per board (TOML): flash size and named partitions with a role. nanoflash
  computes offsets, checks alignment, overlap and size, reports the headroom of every partition,
  and writes the table each family needs (Espressif partition table, MBR, linker regions).
- **One board manifest**: protocol, chip, layout, images, reset sequence, optional SHA-256.
  Existing [esp-web-tools](https://esphome.github.io/esp-web-tools/) manifests work unchanged.
- **One asynchronous engine per protocol**, the same natively and in the browser: Espressif ROM
  bootloader, SAM-BA (Arduino's bossac dialect), the STK500v1, STK500v2 and AVR109 bootloaders
  of Arduino's AVR boards, then USB DFU, UF2, CMSIS-DAP and Nordic serial DFU.
- **Binary, Intel HEX and ELF images** (`.hex`, as Arduino, PlatformIO and `objcopy` write them;
  ELF files by content, with the `elf` feature), for every protocol.
- **Project-agnostic**: no operating system or signing scheme is built in; callers supply them
  through hooks.

> **Status:** layout checks and the table writers (Espressif, MBR, linker regions and constants)
> are available, in the library and in the `nanoflash` command, and so is flashing, natively and
> in the browser: Espressif chips (ESP32, -S2, -S3, -C2, -C3, -C5, -C6, -H2, -P4) through their
> ROM loader, through Arduino's SAM-BA bootloaders the Arduino Nano 33 BLE (nRF52840) and the
> Arduino SAMD21 boards (such as the MKR WiFi 1010), and through their STK500 and AVR109
> bootloaders Arduino's AVR boards: the Uno, Nano and Pro Mini (ATmega328P, STK500v1), the Mega
> 2560 (STK500v2) and the Leonardo, Micro and Pro Micro (ATmega32U4, AVR109). The flashing is
> verified against recorded transcripts, Espressif's QEMU (ESP32 and ESP32-C3), arduino/BOSSA's
> emulated SAM-BA bootloader and the Arduino STK500 bootloaders emulated by simavr. The command
> also shows the serial output of a board (`monitor`, with defmt decoding), flashes and then
> monitors a firmware as a Cargo runner (`run`, `cargo nanoflash`), and a firmware gets its
> `memory.x` from the layout in its `build.rs`. The browser
> package ([`web/`](web/README.md)) flashes the same chips over Web Serial, through a TypeScript
> API and a `<nanoflash-button>` web component, tested in Node against a mocked port; it is not
> published on npm yet. The release workflow attaches the binaries of the command to its GitHub
> releases (see [Install](#install)), and the crates are not published on crates.io yet. The other protocols come next. See
> [`docs/design.md`](docs/design.md) and [`docs/prior-art.md`](docs/prior-art.md).

## Install

The command `nanoflash` and its twin `cargo-nanoflash` come in three forms: an archive from
GitHub Releases, a build from the source, and (once the crates are published) a download
through `cargo binstall`. The crates are not on crates.io yet, and the npm package is not on
npm yet.

### Archives from GitHub Releases

Each release of the command (the tag `nanoflash-cli-vX.Y.Z`) has one archive for each of six
targets. No release of the command exists yet: the links in this section work after the first
one.

| Target | System | Archive |
| --- | --- | --- |
| `x86_64-unknown-linux-musl` | Linux, Intel or AMD 64-bit | `nanoflash-x86_64-unknown-linux-musl.tar.gz` |
| `aarch64-unknown-linux-musl` | Linux, Arm 64-bit | `nanoflash-aarch64-unknown-linux-musl.tar.gz` |
| `x86_64-apple-darwin` | macOS, Intel | `nanoflash-x86_64-apple-darwin.tar.gz` |
| `aarch64-apple-darwin` | macOS, Apple silicon | `nanoflash-aarch64-apple-darwin.tar.gz` |
| `x86_64-pc-windows-msvc` | Windows, Intel or AMD 64-bit | `nanoflash-x86_64-pc-windows-msvc.zip` |
| `aarch64-pc-windows-msvc` | Windows, Arm 64-bit | `nanoflash-aarch64-pc-windows-msvc.zip` |

The Linux binaries are static: they run on every distribution. The Windows binaries need no
Visual C++ redistributable.

The archive names have no version. This URL always gives the archive of the latest release of
the command:

```text
https://github.com/AlixANNERAUD/nanoflash/releases/latest/download/nanoflash-<target>.tar.gz
```

For a given version, replace `latest/download` with `download/nanoflash-cli-vX.Y.Z`.

Each archive holds one directory, `nanoflash-<target>`. The directory holds `nanoflash`,
`cargo-nanoflash`, `README.md`, `LICENSE-MIT` and `LICENSE-APACHE`. Download, check and unpack
the archive of a Linux host, then copy both commands to a directory of your `PATH`:

```console
$ base=https://github.com/AlixANNERAUD/nanoflash/releases/latest/download
$ curl -fsSLO "$base/nanoflash-x86_64-unknown-linux-musl.tar.gz"
$ curl -fsSLO "$base/nanoflash-x86_64-unknown-linux-musl.sha256"
$ sha256sum -c nanoflash-x86_64-unknown-linux-musl.sha256
nanoflash-x86_64-unknown-linux-musl.tar.gz: OK
$ tar -xzf nanoflash-x86_64-unknown-linux-musl.tar.gz
$ install -m 755 nanoflash-x86_64-unknown-linux-musl/nanoflash \
    nanoflash-x86_64-unknown-linux-musl/cargo-nanoflash ~/.local/bin/
$ nanoflash --version
```

Each archive has a checksum file with the same name and the extension `.sha256`. The command
`sha256sum -c` (`shasum -a 256 -c` on macOS) reads it and needs the archive in the same
directory. On Windows, download, check and unpack the archive with PowerShell. The checksum file
holds the hash in lower case and `Get-FileHash` prints it in upper case, so the comparison
ignores case (`-eq` does):

```console
> $base = "https://github.com/AlixANNERAUD/nanoflash/releases/latest/download"
> $name = "nanoflash-x86_64-pc-windows-msvc"
> Invoke-WebRequest "$base/$name.zip" -OutFile "$name.zip"
> Invoke-WebRequest "$base/$name.sha256" -OutFile "$name.sha256"
> (Get-FileHash "$name.zip" -Algorithm SHA256).Hash -eq (Get-Content "$name.sha256").Split(" ")[0]
True
> Expand-Archive "$name.zip" -DestinationPath .
```

The checksum file comes from the same release as the archive, so it detects a damaged
download only. To check where an archive came from, verify its build provenance with the
GitHub command line:

```console
$ gh attestation verify nanoflash-x86_64-unknown-linux-musl.tar.gz --repo AlixANNERAUD/nanoflash
```

Each release also has one software bill of materials per target, `nanoflash-<target>.cdx.json`
(CycloneDX 1.5, JSON). It lists the crates that the command depends on for that target.

**macOS.** The binaries are not signed and not notarised: that needs a paid Apple Developer
account. A browser marks the downloaded archive with the quarantine attribute, and macOS then
refuses to run the binaries. Remove the attribute from the unpacked directory (Apple silicon,
then Intel):

```console
$ xattr -dr com.apple.quarantine nanoflash-aarch64-apple-darwin
$ xattr -dr com.apple.quarantine nanoflash-x86_64-apple-darwin
```

An archive that `curl` downloads has no quarantine attribute.

**Linux.** A user needs the permission to open a serial port. On Debian, Ubuntu and Fedora the
group `dialout` has it. On Arch Linux the group is `uucp`. Add yourself to the group, then log
in again:

```console
$ sudo usermod -aG dialout "$USER"
```

### From the source

The command is not on crates.io yet. Until the first registry release, install it from the
repository. This builds both commands for the host:

```console
$ cargo install --locked --git https://github.com/AlixANNERAUD/nanoflash nanoflash-cli
```

After the first registry release, `cargo install --locked nanoflash-cli` does the same from
crates.io, and `cargo binstall nanoflash-cli` downloads the archive of the release that
matches the host instead of building. The metadata for that is in
[`crates/nanoflash-cli/Cargo.toml`](crates/nanoflash-cli/Cargo.toml). Neither command works
before the crate is on crates.io.

## Layout file

```toml
# layouts/esp32-s3-8mb.toml
[flash]
size = "8 MiB"
alignment = "4 KiB"          # default alignment of every partition
base-address = 0x0           # where flash is mapped, for the linker writer

[[partition]]
name = "bootloader"
role = "bootloader"
offset = 0x0
size = "32 KiB"

[[partition]]
name = "partition-table"
role = "partition-table"
offset = 0x8000
size = "4 KiB"

[[partition]]
name = "nvs"
role = "custom"
size = "24 KiB"
espressif = { type = "data", subtype = "nvs" }   # per-family attributes

[[partition]]
name = "application"
role = "firmware"
size = "3 MiB"
alignment = "64 KiB"

[[partition]]
name = "storage"
role = "storage"
filesystem = "littlefs"       # informative; drives the Espressif subtype
size = "remaining"            # shares what is left; see growing sizes below
```

A layout can also take the flash size from the chip and let partitions grow with it:

```toml
[flash]
size = "detect"                # read from the chip when flashing
minimum = "4 MiB"              # what offline tools resolve against

# in a partition: at least 1 MiB, three shares of the free space, at most 8 MiB
size = { minimum = "1 MiB", grow = 3, maximum = "8 MiB" }
```

Partitions that grow share the free space by weight (`remaining` is `{ minimum = 0, grow = 1 }`),
in steps that keep the partitions after them aligned. With `size = "detect"`, `flash` resolves the
layout again for the flash the chip reports and writes the partition table of that size.

## Check a layout

```console
$ nanoflash layout check layouts/esp32-s3-8mb.toml
flash 8 MiB (0x800000), unallocated 4 KiB
name             role             offset    end       size      image  headroom
bootloader       bootloader       0x0       0x8000    32 KiB    -      -
partition-table  partition-table  0x8000    0x9000    4 KiB     -      -
nvs              custom           0x9000    0xf000    24 KiB    -      -
application      firmware         0x10000   0x310000  3 MiB     -      -
storage          storage          0x310000  0x800000  5056 KiB  -      -
```

Pass `--image application=firmware.bin` to see the headroom of a partition, and `--json` for
one JSON document. `nanoflash layout write <layout> --format espressif|mbr|linker|constants
--output <file>` writes a table, linker regions or constants.

A layout with `size = "detect"` is checked for its minimum flash size. To preview a larger chip,
pass `--flash-size` (to `layout check` and `layout write`; a fixed layout refuses it, and so does
a size below the minimum). The report then shows the minimum and the growth of the partitions
that grow, and lists the partitions that move with the flash size. Images are still checked
against the partition sizes on the minimum flash, as `flash` does, so `--flash-size` changes
only the offsets, sizes and headroom shown:

```console
$ nanoflash layout check layouts/esp32-s3-detect.toml --flash-size "8 MiB"
flash 8 MiB (0x800000), minimum 4 MiB (0x400000), unallocated 60 KiB
name             role             offset    end       size      minimum  growth     image  headroom
...
storage          storage          0x320000  0x800000  4992 KiB  0 B      +4992 KiB  -      -
```

## Board manifest

A manifest lists the boards a project supports, how to reset them and what to write, in TOML or
in JSON with the same keys:

```toml
# boards/esp32-s3.toml
[[board]]
identifier = "esp32-s3-devkitc"            # selected with --board-identifier
name = "ESP32-S3-DevKitC"
protocol = "espressif"
chip = "esp32-s3"
layout = "../layouts/esp32-s3-8mb.toml"   # paths are relative to the manifest
reset = "espressif-usb-serial-jtag"       # or espressif-classic, none, { custom = [...] }
application-devices = [{ vendor = 0x303a, product = 0x1001 }]

[[board.image]]
partition = "bootloader"                  # or offset = 0x0
path = "../build/bootloader.bin"
sha256 = "d67c656e01756650d77717b0839985a056ec28ffe174601d690fc407a2ceffca"   # optional

[[board.image]]
partition = "application"
path = "../build/application.bin"

[[board.erase]]                           # optional: erased before writing
partition = "nvs"
```

The partition table is generated from the layout and written with the images, unless an image
replaces it. An [esp-web-tools](https://esphome.github.io/esp-web-tools/) manifest (JSON with
`builds` and `parts`) is accepted as is: one board per build, no layout.

Every image and erase entry is read and checked (digest, alignment, overlap, partition size,
flash size, address range) before anything is erased; once connected, they must also fit the
flash the chip reports.

## Flash a board

```console
$ nanoflash flash --board boards/esp32-s3.toml
connecting
writing at 0x0
writing at 0x8000
writing at 0x10000
verifying
resetting
flashed esp32-s3-devkitc (esp32-s3, 8 MiB)
  0x0  bootloader  21 KiB
  0x8000  partition-table  3 KiB
  0x10000  application  812 KiB
verified
```

An Espressif board can take an ELF file as the image of its application partition. The
`nanoflash` command turns it into an application image with espflash 4.7 (`image build` does the
same). The partition must have the role `firmware` or `update`, and the image goes at a multiple
of 0x10000, not below 0x10000. The command writes a temporary file in the temporary directory
of the system (`TMPDIR` on Unix) and removes it.
Other programs that use the library must provide the conversion themselves.

A board behind Arduino's SAM-BA bootloader flashes the same way: nanoflash touches the sketch's
port at 1200 baud, waits for the bootloader's port, writes and checks the images with CRC-16, then
resets into the application. Its `chip` is `nrf52840` (Nano 33 BLE), or `samd21g18a`,
`samd21j18a` or `samd21e18a` (Arduino SAMD21 boards); the bootloader at the start of flash is
never written.

```console
$ nanoflash flash --board hardware/nano33ble/manifest.toml
connecting
writing at 0x10000
verifying
resetting
flashed arduino-nano-33-ble (nrf52840, 1 MiB)
  0x10000  application  84 KiB
verified
```

The SAMD21 bootloader erases from the lowest image to the end of flash before writing: what was
stored after it is gone, and nanoflash warns about it, naming the partitions it took.

Arduino's AVR boards take the `.hex` the Arduino IDE builds. The protocol is `stk500v1` (Uno,
Nano, Pro Mini: a pulse on DTR resets them into Optiboot or the older ATmegaBOOT), `stk500v2`
(Mega 2560, its wiring bootloader) or `avr109` (Leonardo, Micro, Pro Micro: a 1200-baud touch
starts Caterina, which shows up on its own port); manifests may also name the first two
`arduino` and `wiring`, as Arduino's `boards.txt` does. Pages are written whole and read back
to check them; the bootloader at the top of the flash is never written.

```console
$ nanoflash flash --board hardware/uno/manifest.toml
connecting
writing at 0x0
verifying
resetting
flashed arduino-uno-r3 (atmega328p, 32 KiB)
  0x0  application  300 B
verified
```

The Mega 2560's bootloader erases one page per page programmed, in order from 0x0, and never
above 0x3C000: its images must start at 0x0 and follow each other, unless `--erase-all` erased
every page first.

The port is the only one that suits the board, or `--port`. `--erase-all` erases the flash
first, from the lowest offset the bootloader writes to the end (a protected bootloader stays; on
AVR, pages are programmed with `0xFF` up to where the bootloader starts), `--no-verify` skips
the MD5, CRC-16 or read-back checks, `--baud-rate` changes the speed (460800 through a UART
bridge by default; the rate of the bootloader on STK500, where STK500v1 tries 115200 then 57600 and STK500v2 uses 115200 only; the
SAM-BA and AVR109 bootloaders ignore it), `--json` prints one JSON document.
The exit code is 0 on success, 1 for an input error, 2 for a device or connection error and 3
when the flash does not read back as written.

```console
$ nanoflash detect --port /dev/ttyACM0
protocol espressif
chip esp32-s3
flash 8 MiB
usb 303a:1001
secure download mode no
$ nanoflash image build --board boards/esp32-s3.toml --fill --output flash.bin
wrote 8388608 bytes to flash.bin
```

A board whose layout has `size = "detect"` is checked against the minimum of the layout before
connecting, image sizes included, then placed again for the flash the chip reports: images and
erase entries that name a partition follow it, the partition table is generated for that size,
and nanoflash warns about what grew or moved. Images and erase entries given by offset, Intel HEX
and ELF images and a manifest image of the partition table cannot follow the chip, and are
refused when they touch a partition that moves or, for the table, when any partition grows or
moves. On an Espressif board, build the bootloader for this flash size or with flash size
detection (one bootloader per flash size): the chip refuses a bootloader header that names more flash than it has.

```console
$ nanoflash flash --board boards/esp32-s3-detect.toml
...
warning: the chip has 0x800000 bytes of flash, more than the minimum of 0x400000 of the layout, so partitions grew: "storage" from 0xe0000 to 0x4e0000 bytes; the bootloader image must be built for this flash size or with flash size detection
flashed esp32-s3-devkitc-detect (esp32-s3, 8 MiB)
```

`nanoflash image build` merges the images of a board into one flash image, `0xFF` between
them, and `nanoflash layout check <layout> --manifest <manifest>` shows the headroom of the
images a manifest writes. For a layout with `size = "detect"`, `image build` builds for the
minimum flash size (a merged image cannot follow the chip), and `--fill` pads to it; pass
`--flash-size "16 MiB"` to build for another size: the partition table is generated for it, the
images go where their partitions then are, and `--fill` pads to it.

## Watch the serial output

```console
$ nanoflash monitor --board hardware/nano33ble/manifest.toml
monitoring /dev/ttyACM0 at 115200 baud; Ctrl-C quits
connected to /dev/ttyACM0
boot
```

`nanoflash monitor` shows what the application of a board writes to its serial port. The port is
`--port`, else the only one that suits the board (`--board` gives its USB identities), else the
only USB serial port. The port opens at 115200 baud: `--baud-rate` changes it. The notes go to
standard error and the output of the board goes to standard output, byte for byte.

- **Line mode** (default): each line of standard input goes to the board with `\n` at its end.
  When standard input ends, the monitor goes on showing the output.
- **Raw mode** (`--raw`): standard input must be a terminal. Each key goes to the board as the
  terminal encodes it, without waiting for the end of the line. The terminal goes back to its
  state when the command ends.
- Ctrl-C quits in both modes, and the exit code is 0.
- `--reset` first resets the board into its application through its bootloader. It needs the
  protocol of the board, so pass `--board`, or use a port with a known USB identity.
- The monitor sets DTR and RTS after it opens a port: both cleared for an Espressif board and for
  a UART bridge, and DTR set for an Arduino board, because its sketch waits for DTR.
- `--baud-rate 1200` is refused for a board that restarts into its bootloader at that rate.
- When the board leaves (a reset, or a sketch that restarts the USB device), the monitor waits up
  to 30 s for the same device and opens it again. If the device does not come back, the exit code
  is 2. Exit code 1 is an input error, such as `--raw` without a terminal.

`--json` prints one JSON object per line of output, each with its time (RFC 3339, UTC), and
`connected`, `disconnected` and `error` events. A failure is the last line.

```console
$ nanoflash monitor --port /dev/ttyACM0 --json
{"timestamp":"2026-11-24T09:30:01.250Z","event":"connected","port":"/dev/ttyACM0"}
{"timestamp":"2026-11-24T09:30:01.412Z","line":"boot"}
{"timestamp":"2026-11-24T09:30:09.870Z","event":"disconnected"}
```

### Decode defmt frames

`--elf <file>` decodes the defmt frames that the firmware writes among its text. The file is the
ELF file of the firmware: its `.defmt` section holds the table of the format strings. The firmware
frames each defmt frame as `esp-println` does: the two bytes `ff 00`, the frame, and one byte
`00`. The frame uses the `rzcobs` encoding, the default of defmt, which never contains a `00` byte.

```console
$ nanoflash monitor --board boards/esp32-s3.toml --elf target/xtensa-esp32s3-none-elf/release/firmware
boot
[INFO ] temperature 21 (src/main.rs:12)
```

- A frame is shown on its own line: `[INFO ] message (file:line)`. The location is shown only when
  the ELF file has debug information for the statement. The timestamp of the firmware, if it
  defines one, comes first.
- With `--json`, a frame is a record `{"timestamp":..,"defmt":{"level":"info","message":"..","device_timestamp":null,"location":{"file":"..","line":12,"module":".."}}}`.
  `location` is `null` without debug information. The text before a frame is emitted first, as a
  line with `"complete":false` when it has no line feed.
- A frame that cannot be decoded (a statement that the table does not have, or damaged bytes) is
  shown as `[MALFORMED defmt frame]`, and as the event `malformed_defmt_frame` with `--json`.
- When the device leaves, a frame that was not finished is malformed. The text after the device
  comes back is not hidden.
- Without `--elf`, the bytes of a frame are text. `--elf` with a file that has no defmt table, or
  that uses the `raw` encoding, is an input error. `nanoflash run` decodes the frames by itself
  when its image is an ELF file with a defmt table; when the table cannot be used, `run` writes a
  note on standard error and does not decode.

Limits:

- The framing finds a frame by its first bytes. A `ff 00` in plain text (output at another baud
  rate, a binary dump) starts a frame: the bytes up to the next `00` are not text. A text-only
  firmware may print no `00`, so its output is hidden until a `00` byte comes, and the monitor
  shows one `[MALFORMED defmt frame]`.
- A frame is at most 4096 bytes. A longer frame is malformed, and the bytes up to the next `00`
  are dropped.
- `defmt-decoder` 1.2.0, the crate that decodes the frames, can end the process on bytes that
  claim a very long slice of `Format` values (`{=[?]}`): it asks for the memory of the whole count
  before it reads any element, and the monitor cannot catch that. See
  [issue 8](https://github.com/AlixANNERAUD/nanoflash/issues/8). When the process ends this way,
  the terminal stays in raw mode, because the end skips the code that restores it. Run `reset`
  (or `stty sane`) to restore the terminal.

## Flash and monitor with cargo run

`nanoflash run` is a runner for Cargo. It writes the firmware that Cargo built to the board,
then shows what the firmware writes to its serial port, as `nanoflash monitor` does. Name the
board in the `Cargo.toml` of the firmware, and add the runner to `.cargo/config.toml`:

```toml
# Cargo.toml
[package.metadata.nanoflash]
board = "boards/nano33ble.toml"     # the board manifest, relative to this Cargo.toml
# board-identifier = "arduino-nano-33-ble"   # the board of the manifest, when it has several
```

```toml
# .cargo/config.toml
[target.thumbv7em-none-eabihf]
runner = "nanoflash run"
```

Then `cargo run --release` builds, flashes and monitors:

```console
$ cargo run --release
flashed arduino-nano-33-ble (nrf52840, 1 MiB)
  0x10000  application  64 KiB
verified
hello from the sketch
```

Cargo gives the ELF file to the runner. The arguments after `--` in `cargo run -- ...` are
options of `nanoflash run`.

The table `[package.metadata.nanoflash]` takes the keys `board` (required) and `board-identifier`
(optional); other keys are refused. The path in `board` is relative to the directory of the
`Cargo.toml` that holds it, so `cargo run` works from any directory of the package. Commands
that take `--board` (`flash`, `monitor`, `run`, `image build`) use the board of the package when
you do not pass it, and `--board-identifier` replaces the one of the metadata. `layout check`
without a layout file checks the layout of that board, with its images (the `--image` arguments
replace them); with `--manifest` and no layout file, it checks the layout of the board of that
manifest. `monitor` works without a board: a `Cargo.toml` with no metadata is not an error there.

The package is found like this:

1. The `Cargo.toml` that `CARGO_MANIFEST_PATH` names, else the one in `CARGO_MANIFEST_DIR`.
   Cargo sets both for the runner (`CARGO_MANIFEST_PATH` only in recent versions).
2. Else the nearest `Cargo.toml` from the working directory upwards.

The first `Cargo.toml` found decides. A virtual workspace, a package without the table, and a
`Cargo.toml` above one that has no table, all name no board; the message names the `Cargo.toml`
that was read. The metadata of `[workspace.metadata.nanoflash]` is not read.

- The image replaces the application image of the board. With a layout, this is the image of
  the one partition with the role `firmware` (by name or by offset); the image is added when the
  manifest has none. Without a layout, it is the only image of the board. A layout with no
  `firmware` partition or with several, a manifest with several images for the `firmware`
  partition, and a board without layout that lists no image or several images, are refused with
  a message that says what to do. A manifest with several boards needs
  `--board-identifier`.
- The image is an ELF file (found by its content), a binary or an Intel HEX file. Its digest is
  not checked: the file changes at every build.
- The board is not reset a second time. `flash` resets it into the application, and the
  monitor opens the device of the application, `application-devices` of the board, and waits up
  to 30 s for it. `--baud-rate` is the baud rate of the serial output and `--flash-baud-rate`
  is the baud rate of flashing (`--baud-rate` of `nanoflash flash`).
- When the image is an ELF file with a defmt table, `run` decodes the defmt frames of the
  output, as `nanoflash monitor --elf` does (see [Decode defmt frames](#decode-defmt-frames)).
- `--no-monitor` only flashes. The output is then the output of `nanoflash flash`.
- `--erase-all`, `--no-verify`, `--port`, `--raw` and `--progress` have the meaning they have
  for `flash` and `monitor`. `--raw` needs a terminal on standard input, and the command checks
  that before it flashes.
- `--json` prints the monitor as JSON lines, and the first line is the event `flashed` with the
  report of the flash (the same report as `flash --json`). With `--no-monitor`, it prints the
  one document of `flash --json`.

```console
$ nanoflash run firmware.elf --board boards/nano33ble.toml --json
{"timestamp":"2026-11-30T09:30:01.250Z","event":"flashed","report":{"board":"arduino-nano-33-ble",...}}
{"timestamp":"2026-11-30T09:30:03.011Z","event":"connected","port":"/dev/ttyACM0"}
{"timestamp":"2026-11-30T09:30:03.412Z","line":"hello from the sketch"}
```

### `cargo nanoflash`

[Install](#install) the command. The archives and the installation from the source give two
commands: `nanoflash` and `cargo-nanoflash`. Cargo runs the second one as a subcommand, so `cargo nanoflash <arguments>` does the same as
`nanoflash <arguments>`, with the same output and the same exit code:

```console
$ cargo nanoflash flash
$ cargo nanoflash monitor --baud-rate 9600
$ cargo nanoflash layout check
```

Cargo passes the name `nanoflash` as the first argument to `cargo-nanoflash`, and the command
drops it. `cargo-nanoflash flash` without that name works too. `cargo nanoflash` does not set the
Cargo variables, so it finds the package from the working directory (see above).

`cargo nanoflash flash` only flashes. It does not build the firmware: `cargo run` builds with
the target, the profile and the features that Cargo knows, and hands the ELF file to the runner.
To flash without `cargo run`, build first, and name the built ELF file as an image of the
board manifest, for example `../target/thumbv7em-none-eabihf/release/firmware`:

```console
$ cargo build --release && cargo nanoflash flash
```

## Use the layout in a firmware

Enable the `build` feature in the build dependencies of the firmware:

```toml
[build-dependencies]
nanoflash = { git = "https://github.com/AlixANNERAUD/nanoflash", features = ["build"] }
```

Until the first registry release, the dependency comes from the repository. `Build::package`
and `Build::memory` exist in no published version. After the release, use
`nanoflash = { version = "0.1", features = ["build"] }`.

```rust
// build.rs
fn main() {
    nanoflash::build::generate("layouts/board.toml").unwrap();
}
```

```rust
// src/main.rs: FLASH_SIZE, and a module per partition with OFFSET, SIZE and ADDRESS
// (see below for layouts that detect the flash size)
include!(concat!(env!("OUT_DIR"), "/nanoflash_layout.rs"));
```

The build script also writes `nanoflash_memory.x`, the `MEMORY` regions of the layout, to
`OUT_DIR` and adds that directory to the linker search path.

### The layout of the board of the package

Name the board once, in the `Cargo.toml` of the firmware:

```toml
[package.metadata.nanoflash]
board = "boards/board.toml"
```

`board` is a board manifest (TOML or JSON, told apart by its content, as for the `nanoflash`
command), relative to the `Cargo.toml`. The `layout` of its board is the layout file, relative to
the manifest. Without `board-identifier`, all boards of the manifest must use
the same layout. `Build::package()` reads that layout, so `build.rs` does not repeat the path.
`generate` prints `cargo:rerun-if-changed` for the manifest and for the layout.

```rust
// build.rs
fn main() {
    nanoflash::build::Build::package().generate().unwrap();
}
```

### Do not keep a `memory.x`

The linker script of `cortex-m-rt` (`link.x`) starts with `INCLUDE memory.x`, and it uses the
regions `FLASH` and `RAM`. `Build::memory` adds the regions that are not partitions, such as the
RAM, and writes the whole `memory.x` to `OUT_DIR`:

```rust
// build.rs
fn main() {
    nanoflash::build::Build::package()
        .memory("RAM", 0x2000_0000, 256 * 1024)
        .generate()
        .unwrap();
}
```

The text is one `MEMORY` block: the regions of `nanoflash_memory.x`, then the regions given. The
firmware has no `memory.x` of its own. Five rules apply:

- A `-Tnanoflash_memory.x` argument does not work. `link.x` includes a file named `memory.x`, so
  the regions must be in a file with that name on the linker search path.
- The linker looks in its working directory first. Cargo runs it from the workspace root for a
  member of a workspace, and from the package directory for a package that is in no workspace. A
  `memory.x` in that directory would be linked instead of the generated file. `generate` fails
  with an error that names the file when `memory` was called and a `memory.x` is in the workspace
  root or in the package directory. Remove the file. Without `memory`, nothing changes.
- Cargo reruns a build script only when a file that it names changes, and a `memory.x` that did not
  exist at the last run cannot be named. A `memory.x` that you add after a build is therefore not
  seen by `generate`. For this case, `generate` also prints a `cargo:rustc-link-arg-bins` argument
  with the linker script `nanoflash_memory_guard.x`. The generated `memory.x` defines the symbol
  `__nanoflash_memory_x`, and the guard reads it. At the next link, the link fails when another
  `memory.x` was linked: rust-lld reports `nanoflash_memory_guard.x:5: symbol not found:
  __nanoflash_memory_x`, and GNU ld reports the same symbol as unresolved in an expression.
  Remove the other `memory.x`. Cargo links again only when the package changes, so the failure
  can wait for your next edit.
- Call `memory` only when the linker script of the runtime includes `memory.x`, as the `link.x` of
  `cortex-m-rt` does. The guard goes to every binary of the package, so a binary that does not
  link the generated `memory.x`, such as a binary for the host in the same package, fails with
  the same `symbol not found: __nanoflash_memory_x`. Put such a binary in another package.
- Another `memory.x` on the linker search path can win over the generated file. Some HAL crates
  write their own `memory.x` to their output directory when a feature is on, such as the
  `memory-x` feature of `embassy-stm32` and of `stm32-metapac`. Which file wins depends on the
  order of the search directories, and nanoflash cannot check it. Turn the feature off when you
  call `memory`.

`OUT_DIR` persists between builds. When `memory` is not called, `generate` removes the `memory.x`
that an earlier build left there, so a firmware that dropped the call does not link the old regions.

A region given to `memory` must have a valid name (ASCII letters, digits and `_`, not starting with
a digit), must be given once, and must not have the name of a region of the layout (`FLASH` for the
firmware partition, the name of any other partition in upper case, or its `linker` region): the
build fails and names the region.

The old way still works when the layout holds every region that the firmware needs. Keep a
`memory.x` in the directory where the linker runs (the workspace root, or the package directory
without a workspace) that includes the generated regions, and do not call `memory`:

```
INCLUDE nanoflash_memory.x
```

With `size = "detect"`, the files describe what the firmware can count on with any flash, so they
are written for the minimum flash of the layout (the build script does it, and the writers refuse
a layout resolved for a larger flash):

- `FLASH_MINIMUM_SIZE` replaces `FLASH_SIZE`.
- A partition that grows with the flash (a `remaining` or `{ grow }` size in the last segment)
  has `MINIMUM_SIZE` instead of `SIZE`: its size on the minimum flash, which is the least it has
  on any device. It is at least the `minimum` its layout declares, and more when the minimum
  flash leaves it room (the report of `layout check` shows the declared minimum, the constants
  the size on the minimum flash). Its linker region has that length.
- A partition that moves with the flash (it comes after a growing partition and has no fixed
  offset) has no `OFFSET` and no `ADDRESS`, and no linker region, because no value is right on
  every device. A firmware that uses them fails to compile or to link instead of writing at the
  wrong place. A partition that does both has `MINIMUM_SIZE` only.
- The other partitions keep `OFFSET`, `SIZE` and `ADDRESS`.

## Example firmware

[`examples/nano33ble`](examples/nano33ble) is a firmware for the Arduino Nano 33 BLE that uses
the pieces above. It is a package of its own (it has its own `[workspace]` and `Cargo.lock`),
with these files:

| File | Role |
| --- | --- |
| `Cargo.toml` | Names the board in `[package.metadata.nanoflash]`, and depends on `cortex-m-rt` and `panic-halt`. |
| `board/manifest.toml`, `board/layout.toml` | The board manifest, and the layout of its flash: Arduino's bootloader in the first 64 KiB, the application after it. |
| `build.rs` | `Build::package().memory("RAM", 0x2000_0000, 256 * 1024).generate()`: writes the constants of the layout and the whole `memory.x`. The firmware keeps no `memory.x`. |
| `src/main.rs` | Includes the constants and loops forever. |
| `.cargo/config.toml` | The target `thumbv7em-none-eabihf` and the runner `nanoflash run`. |

```console
$ cd examples/nano33ble
$ cargo build --release          # links with the generated memory.x
$ cargo run --release            # writes the ELF file to the board through SAM-BA
```

`cargo run` needs a board attached and the `nanoflash` command installed. Press the reset button
of the board twice if the touch at 1200 baud does not start its bootloader. Nothing in the
repository runs `cargo run` on a board: `mise run example` builds the firmware and checks, with
`nanoflash layout check --image application=<ELF file>`, that the ELF file starts at the offset
of the `application` partition (`0x10000`) and fits its size. CI runs the same task.

### Move a firmware from bossac to `nanoflash run`

A firmware that Cargo flashes with a runner that calls `objcopy` and `bossac` can use
`nanoflash run` instead. The runner takes the ELF file, so the conversion is not needed.

1. Add a board manifest and a layout file (copy the ones of the example), and name the manifest
   in `[package.metadata.nanoflash]`.
2. List the USB identities that the board has. The application and the bootloader have
   different ones, and the touch at 1200 baud moves the board from the first to the second:

   ```toml
   [[board]]
   identifier = "arduino-nano-33-ble"
   protocol = "samba"
   chip = "nrf52840"
   layout = "layout.toml"
   reset = "touch-1200"
   # The application of a firmware with its own USB identity, and the Arduino sketch.
   application-devices = [{ vendor = 0x1209, product = 0x0001 }, { vendor = 0x2341, product = 0x805a }]
   bootloader-devices = [{ vendor = 0x2341, product = 0x005a }]
   ```

3. Replace the runner in `.cargo/config.toml` with `nanoflash run`. When the serial port of the
   application speaks a binary protocol and not text, the monitor would show garbage and keep
   the port open. Use `nanoflash run --no-monitor`, which only flashes.

## Browser support

The browser package flashes over Web Serial, which only Chromium-based browsers implement
(Chrome, Edge, Opera...), on a secure origin (`https:` or `localhost`); so does WebUSB, for the
protocols that will need it. Elsewhere, use the `nanoflash` command, which flashes the same
manifests. See [`web/README.md`](web/README.md) for the package and its component.

The flasher page <https://alixanneraud.github.io/nanoflash/> flashes a board from a manifest that
you give as an `https:` URL or as files on your computer. A workflow deploys it after each push
to `main` that changes the browser package. The page shows the version and the commit that it was
built from.

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.

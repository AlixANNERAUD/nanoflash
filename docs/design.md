# nanoflash design

## Intent

Every microcontroller family ships its own flashing tool (esptool or espflash, dfu-util, bossac,
picotool, probe-rs) with its own partition format, and web flashing exists only per vendor.
nanoflash **lays out flash and writes firmware** for boards of any vendor through **one API**,
natively (Rust library and command line) and in the browser (WebAssembly, an npm package and a
drop-in web component).

It is project-agnostic: it knows nothing about any operating system or signing scheme. It reads
the image formats that flashing needs (binary, Intel HEX and ELF) and nothing else. For an
Espressif chip, the command line also builds the application image of an ELF file with `espflash`
(see Approaches considered). Callers bring signing and other formats through documented hooks.

## Goals, non-goals, anti-goals

Goals:

- One vendor-neutral TOML **layout file** per board: flash size and named partitions with a
  role. nanoflash resolves offsets, checks them, reports headroom and writes each family's table.
- One vendor-neutral **board manifest**: protocol, chip, layout, images, reset sequence, hashes.
  The esp-web-tools manifest is accepted as is.
- One **asynchronous** code path for every backend, running natively and in WebAssembly over a
  transport trait.
- Backends, in order: Espressif ROM loader, SAM-BA (with Arduino's bossac dialect), the
  STK500v1, STK500v2 and AVR109 bootloaders of Arduino's AVR boards, USB DFU, UF2, then
  CMSIS-DAP and Nordic serial DFU.
- Binary, Intel HEX and ELF images for every backend.
- A `build` crate so firmware `build.rs` scripts read the same layout file (single source of
  truth).
- CI-friendly command line: clear errors, `--json`, no prompts unless asked.

Non-goals:

- Building firmware, or vendor image formats beyond what flashing needs.
- Signing, encryption, secure boot provisioning (verification is a caller hook).
- A debugger.
- Browsers without Web Serial or WebUSB (Firefox, Safari): the command line is the fallback.

Anti-goals (would make this a failure even if it works):

- Two engines per protocol (one native, one in the browser) that drift apart.
- A WebAssembly bundle that ships every backend to flash one board.
- Code ported from a copyleft implementation (esptool.py is GPL-2.0-or-later).
- Interactive prompts or ambiguous output in CI.

## Constraints

- Stable Rust, edition 2024. `core` is `no_std` + `alloc`. No `unsafe` without a `SAFETY:`
  comment.
- Licence MIT OR Apache-2.0 for every crate. No code is ported from implementations under other
  licences; they serve as behaviour references only.
- Identifiers, documentation and messages spell words out (`device`, `directory`,
  `configuration`) unless an external API forces otherwise.
- Conventional commits; tooling as in the author's other crates: mise, mbx (mr-boxington),
  release-plz, cargo-deny, codecov, a PR title check and the nanobom SBOM upload.
- Web Serial and WebUSB are Chromium-only.
- Distribution channels: git tags and GitHub releases (archives of the command for six targets,
  with a checksum, a software bill of materials and a build provenance attestation per target),
  then crates.io and npm. Nothing is published to crates.io or npm until the author enables it
  after the hardware check (`docs/releasing.md`). The archives hold every binary of
  `nanoflash-cli` and have no version in their names, so one URL always gives the latest
  command. `cargo binstall` reads `[package.metadata.binstall]` of `nanoflash-cli` and downloads
  the same archives once the crate is on crates.io. The macOS binaries are not signed. There is
  no container image.
- Futures are not `Send`: browser APIs are single-threaded, so every trait is designed for a
  single-threaded executor.

## Approaches considered

For the backends the choice was between reusing existing tools and writing our own code; see
[`prior-art.md`](prior-art.md) for the survey.

| Approach | Trade-off | Outcome |
| --- | --- | --- |
| **A. Reuse protocol libraries where they run asynchronously over our transport; write the missing loop ourselves** | One engine per protocol on both platforms; some code of our own (Espressif loop, SAM-BA) | **Chosen** |
| B. Wrap the existing tool per platform (espflash natively, esptool-js in the browser; bossac natively) | Least code, but two engines per protocol, tests cover only one, no SAM-BA in the browser | Rejected (anti-goal) |
| B'. For SAM-BA, BOSSA everywhere (`cxx` natively, BOSSA compiled to WebAssembly with Chromium's JSPI in the browser) | Reuses BOSSA, but needs a C++ toolchain, a second WebAssembly module with JavaScript glue, and makes the crate BSD-3-Clause | Rejected by the author in favour of our own code |
| C. Make the upstream tools asynchronous first (espflash, probe-rs), then build on them | Best for the ecosystem, but blocked on maintainers' major-version decisions | Deferred: offered upstream once our loop has run on hardware |

Per backend, choosing for the smallest codebase, simplicity and portability (dependencies count
as code: they weigh on the WebAssembly bundle and on `no_std`):

| Backend or writer | Reused | Ours |
| --- | --- | --- |
| Espressif ROM loader | `miniz_oxide` (compression), `md-5` | SLIP framing, commands, a ~40-line chip table copied from `espflash` (MIT OR Apache-2.0, attributed), asynchronous loop, reset sequences, orchestration. No flasher stub at first: the ROM already supports compressed writes and MD5, the stub is only a speed-up and can come later. The ESP32 is written uncompressed: its ROM programs a whole 32 KiB inflate window after every compressed image (seen in Espressif's QEMU). |
| SAM-BA | none usable in the browser | our own code, written from the protocol (Microchip's SAM-BA documentation, observed bootloader behaviour); BOSSA (BSD-3-Clause) is a behaviour reference only, no code ported |
| STK500v1, STK500v2, AVR109 (Arduino AVR) | none: no crate is `no_std`, asynchronous over our transport and permissively licensed (see [`prior-art.md`](prior-art.md)) | our own code, written from Atmel's application notes AVR061, AVR068 and AVR109 and from observing the bootloaders; avrdude, Optiboot, ATmegaBOOT, the wiring bootloader and Caterina (GPL) are behaviour references only, no code ported |
| Intel HEX | `ihex` as a test-only dependency, to read the fixture back | a decoder of about 300 lines: `ihex` needs `std` |
| Espressif partition table | `md-5` | ~100 lines: 32-byte entries and the MD5 row. `esp-idf-part` (needs `std`, `regex`, `deku`) is a test-only dependency to read our output back. |
| MBR | none | ~50 lines: four 16-byte entries and the signature. `mbrman` is a test-only dependency. |
| USB DFU (later) | `dfu-core` (`no_std`, sans-I/O) | glue to the USB transport, DfuSe |
| UF2 (later) | none (the format is a 32-byte header) | encoder, family identifiers, drive handling |
| CMSIS-DAP (later) | `probe-rs` natively; in the browser, to be decided when scheduled | glue |

`espflash` as a dependency was considered (it builds for WebAssembly without its serial feature),
but it would bring `regex`, `deku`, `object` and `esp-idf-part` into the bundle for about 40 lines
of constants, so the constants are copied instead.

The command line is the exception, and only for one task: it uses `image_format` of `espflash`
4.7 (without its serial port code) to build the ESP-IDF application image of an ELF file
(`crates/nanoflash-cli/src/espressif_image.rs`). The library and the WebAssembly modules do not
depend on `espflash`. The command line writes a temporary partition table with `esp-idf-part`
and passes its path to `espflash`, which takes it as a file. With no bootloader path,
`espflash` reads the header of its bundled bootloader for the flash mode and frequency of the
application header. The command line therefore links all the bundled bootloaders, about 750 KB.
nanoflash never writes them to a device.

CMSIS-DAP in the browser would today mean DAPjs next to probe-rs, which is two engines (an
anti-goal). The choice between that exception and waiting for an asynchronous probe-rs (or
contributing it) is made when the backend is scheduled.

## Architecture

### Crates

Three crates in one workspace, plus the npm package. Fewer crates means one version to release,
no glue between crates, and features instead of crate boundaries for what a firmware or a web
page leaves out.

| Crate | Role |
| --- | --- |
| `nanoflash` (`crates/nanoflash`) | The library, `no_std` + `alloc` by default. Modules: `layout` (model, resolution, checks, report), `manifest` (board manifest, esp-web-tools conversion), `transport` (traits), `table` (writers), `flash` (orchestration, Intel HEX, ELF), `espressif`, `samba`, `avr`, `touch` (the 1200-baud touch SAM-BA and AVR109 share), `build` (constants and `memory.x` for `build.rs`), `cargo` (the board that `[package.metadata.nanoflash]` names), `native` and `web` (transports), `testing` (transcript replay and recording). |
| `nanoflash-cli` (`crates/nanoflash-cli`) | The `nanoflash` command and its twin `cargo-nanoflash` (`cargo nanoflash`). Both binaries call `main_with` of the library of the crate, which holds all the code (`#[doc(hidden)]`: the command is the interface). |
| `nanoflash-web` (`crates/nanoflash-web`) | `wasm-bindgen` bindings, built once per backend into separate WebAssembly modules. |

Features of `nanoflash` (every one only adds):

| Feature | Enables | Needs `std` |
| --- | --- | --- |
| `toml`, `json` | parsing layouts and manifests | no |
| `espressif`, `samba`, `avr` (STK500v1, STK500v2 and AVR109) | backends | no |
| `table-espressif`, `table-mbr`, `table-linker` | writers | no |
| `flash` | the backend interface, image preparation and checks, shared by every protocol (implies `toml`, `table-espressif`) | no |
| `elf` | reading ELF images (implies `flash`) | no |
| `build` | helpers for `build.rs` (implies `toml`, `json`, `table-linker`, `cargo`) | yes |
| `cargo` | the board of a Cargo package, read from its `Cargo.toml` (implies `toml`) | yes |
| `native` | `serialport` transport, port listing | yes |
| `web` | Web Serial transport over hand-written `wasm-bindgen` bindings (no `web_sys_unstable_apis` flag needed downstream) | no |
| `testing` | transcript replay and recording transports | no |

The USB transport (`nusb`) arrives with the first USB backend (DFU); deliverables 1 to 4 only use
serial ports.

The npm package (`web/` at the repository root) holds the TypeScript API, the backend loader and
the `<nanoflash-button>` web component.

### Layout file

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
size = "remaining"            # shares what is left with the other growing partitions
```

- Sizes and offsets are integers or strings with a unit (`"4 KiB"`, `"8 MiB"`, `"0x1000"`).
- The flash size is a size, or `"detect"` with a `minimum` (`size = "detect"`, `minimum = "4 MiB"`):
  offline tools (`layout check`, `layout write`, `build`) resolve the layout against the minimum,
  and `flash` resolves it again against the flash the chip reports.
- A partition size is a size, `"remaining"`, or a table `{ minimum = "1 MiB", grow = 3, maximum =
  "2 MiB" }`: at least `minimum`, plus a share of the free space weighted by `grow` (a whole number
  from 1, default 1), up to `maximum` (optional). `remaining` is `{ minimum = 0, grow = 1 }`.
- Roles: `bootloader`, `partition-table`, `firmware`, `update` (with `slot = <n>`), `storage`,
  `crash-record`, `custom`. `partition-table` is added to the list of roles from the brief,
  because table writers need to know where their table goes.
- Per-family attributes live in a table named after the family (`espressif`, `mbr`, `gpt`,
  `linker`) and override what the role implies.

**Resolution** keeps the file order. Partitions with a fixed offset stay where they are; the
others go at the first offset after the previous partition that satisfies their alignment.
Resolution and checks fail on: duplicate names, zero sizes, misaligned fixed offsets, overlaps,
exceeding the flash size, a `remaining` left without space, fixed offsets that descend in a
`detect` layout, a `maximum` below its `minimum`, a growing `firmware` or `update` partition, a
partition whose role needs a fixed offset placed after one that grows with the flash, a flash
below the minimum of the layout, roles a writer cannot express. Each error names the partitions and the addresses involved.

**Growth.** Partitions place first at their minimum size; the free space is then shared:

- R1 *Segments.* Every partition with a fixed offset starts a segment of the file order; a segment
  ends where the next one starts, the last one at the end of the flash. Growth only fills the free
  space at the end of its own segment, so only the last segment depends on the flash size. In a
  `detect` layout, fixed offsets ascend in file order, so that no partition lies above the last
  segment as it grows; a layout with a fixed flash size keeps any order.
- R2 *Steps.* The share of a `{ grow }` partition is a multiple of the largest of its alignment
  and the alignments of the partitions after it in its segment, so these move by whole multiples
  of their alignment and need no new padding.
- R3 *`remaining`* grows in steps of the largest alignment of the partitions after it, or of one
  byte when it is the last of its segment: alone at the end of a segment it fills to the byte, as
  before.
- R4 *Sharing.* The free space is shared by weight, each share rounded down to its step; a
  `maximum` holds a share and what it leaves goes to the others; the rounding remainder stays
  unallocated. Several `remaining` partitions share like `{ grow = 1 }`, and the partitions after a
  growing one are pushed towards the end of its segment. Every layout valid before growing sizes
  resolves exactly as before.
- R5 *Roles.* `firmware` and `update` never take the table form (their images are built for a
  size). They may be `remaining` where that size does not depend on the device: a fixed flash
  size, or a segment that ends at a fixed offset. In a `detect` layout, a `bootloader`,
  `partition-table`, `firmware` or `update` partition whose offset would move with the flash is
  refused.
- R6 *Dependence.* In a `detect` layout, a partition *grows with the flash* when it is
  `remaining` or `{ grow }` in the last segment, unless its `maximum` keeps it below one step
  above its minimum; it *moves with the flash* when it is in the last segment, has no fixed offset
  and comes after a partition that grows with the flash.

**Report:** for each partition its offset, end, size and, when images are known (from a
manifest), the image size and the headroom left (bytes and percent); plus the unallocated flash.
For a layout whose flash size is detected, the report also gives `minimum_flash_size`, and each
partition gives its `minimum_size` (the minimum the layout declares, 0 for `remaining`), its
`growth` (the bytes above it), and whether it `grows_with_flash` or `moves_with_flash`. An image
larger than its partition is an error. Human output is a table; `--json` gives the same data.

### Table writers

| Writer | Output | Notes |
| --- | --- | --- |
| `espressif` | Binary partition table (ours, checked against `esp-idf-part` and `gen_esp32part.py`), placed at the `partition-table` partition | Role mapping: `firmware` to `app/factory`, `update` slot n to `app/ota_n`, `storage` to `data` with a subtype from `filesystem`, `crash-record` to `data/coredump`; `custom` needs explicit `espressif` attributes. Update slots require an `otadata` partition. |
| `mbr` | 512-byte MBR (ours, checked against `mbrman` and `sfdisk`) | For SD cards and disk images; sector size 512, partition types from attributes or the role |
| `gpt` (later) | Protective MBR, primary and backup GPT (`gpt_disk_types`) | Type GUIDs from attributes; deterministic disk and partition GUIDs from a seed for reproducible images |
| `linker` | `memory.x` regions or Rust constants | For families with no on-flash table (an nRF52840 behind a bootloader whose application starts at a fixed address) |

### File system images

Later, a `FileSystemImageWriter` trait builds an image of a given size from a list of files, with
FAT (`fatfs`) and LittleFS (`littlefs2`, native only) behind features. Nothing depends on it: a manifest image may target a `storage` partition with a caller-supplied image,
which is padded to the partition and checked to fit.

### `build` feature

```rust
// build.rs of a firmware
fn main() {
    nanoflash::build::generate("layouts/board.toml").unwrap();   // into OUT_DIR
}
```

Generated:

```rust
pub mod application { pub const OFFSET: u32 = 0x10000; pub const SIZE: u32 = 0x300000; }
pub const FLASH_SIZE: u32 = 0x800000;
```

It prints `cargo:rerun-if-changed` for the layout and fails the build with the same errors as
`layout check`. `Build::layout(path)` and `Build::package()` are the two sources of the layout
(`generate(path)` is `Build::layout(path).generate()`). `Build::package()` reads
`[package.metadata.nanoflash]` of the `Cargo.toml` in `CARGO_MANIFEST_DIR` (the `cargo` feature),
takes the layout of the board manifest it names, and prints `cargo:rerun-if-changed` for that
manifest too. A manifest whose boards use different layouts needs `board-identifier`.

The `linker` writer produces `nanoflash_memory.x`, the `MEMORY` block of the layout. `link.x` of
`cortex-m-rt` starts with `INCLUDE memory.x` and uses the regions `FLASH` and `RAM`, so a
`-Tnanoflash_memory.x` argument cannot replace the `memory.x` of the firmware: the file must be
named `memory.x` and be on the linker search path. `Build::memory(name, origin, length)` adds a
region that is not a partition (the RAM), and `generate` writes the whole `memory.x` (the regions of
the layout, then the regions given) to `OUT_DIR`, which `generate` puts on the search path.
Three checks protect it, and one limit is not checked:

- The linker looks first in its working directory. Cargo runs `rustc`, and so the linker, from the
  workspace root for a package under it (`path_args` in Cargo), and from the package directory
  otherwise, so a `memory.x` in the workspace root would win over the generated file. `generate`
  refuses a `memory.x` in the workspace root and in the package directory when `memory` was called
  (`BuildError::MemoryScriptShadowed`). It finds the workspace root with the walk of the `cargo`
  module (`workspace_root`: a `[workspace]` table in the `Cargo.toml` itself, `package.workspace`,
  or the nearest ancestor with a `[workspace]` table), without a `cargo metadata` process. Without
  `memory`, a `memory.x` that includes `nanoflash_memory.x` works as before.
- That check runs only when the build script runs. A build script that prints `rerun-if-changed`
  is rerun only when a listed path changes. A path that does not exist counts as changed on every
  build, and a directory is scanned with `target/` in it, so the script cannot list the two
  `memory.x` paths or the directories without rebuilding the firmware on every build. Instead,
  `generate` writes `nanoflash_memory_guard.x` to `OUT_DIR` when `memory` was called and prints
  `cargo:rustc-link-arg-bins=-T<that file>`. The `memory.x` of nanoflash ends with
  `__nanoflash_memory_x = 1;`, and the guard is `ASSERT(__nanoflash_memory_x == 1, "...")`. The
  guard reads the marker and does not test `DEFINED(__nanoflash_memory_x)`: rust-lld evaluates
  `DEFINED` in the order of the scripts on the command line, and the build script of a firmware
  prints `-Tlink.x` after `generate`, so `DEFINED` fails a correct link. A read of the marker
  gives the same result in every order, in rust-lld (measured with the `link.x` of `cortex-m-rt`
  0.7, without `flip-link`) and in GNU ld (measured on test scripts). When another `memory.x` was
  linked, the marker does not exist: both linkers then fail and name the symbol and the line of
  the guard, not the message of the assertion. The message and a comment in the guard explain the
  symbol. The link runs again only when the package changes, so a `memory.x` added after a build
  fails the next link, not the next `cargo build` without a change. `Build::package()`
  prints `rerun-if-changed` for the `Cargo.toml` of the package too, so a change of `board =`
  reruns the script. `Build::layout(path)` lists only the layout file. A package that does not call `memory` gets neither the marker nor the guard, and
  `generate` removes a guard of an earlier build. `cargo:rustc-link-arg-bins` reaches every
  binary of the package, so `memory` requires that every binary links the generated `memory.x`
  (through the `link.x` of `cortex-m-rt` or a script that includes it). A binary for the host in
  the same package, or a runtime whose script does not include `memory.x`, fails to link and
  names the marker. Such a binary belongs in another package.
- Another `memory.x` on the search path is not checked. HAL crates with a `memory-x` feature
  (`embassy-stm32`, `stm32-metapac`) write one to their own output directory, and the order of the
  search directories decides which file wins. The documentation says to turn that feature off.
- A region given to `memory` is refused when its name is not valid (`TableError::InvalidRegionName`,
  the rule of the `linker.region` attribute), when an earlier region given has the same name
  (`TableError::RepeatedRegion`), or when it has the name of a region of the layout
  (`TableError::DuplicateRegion`).

In a layout that detects the flash size, the constants and regions state what holds on every
device, so both writers need the layout resolved for its minimum flash and refuse another
(`TableError::NotAtMinimum`); `build` resolves the minimum itself. Only the values written decide
between `u32` and `u64`.

- **R7 Constants.** `FLASH_SIZE` becomes `FLASH_MINIMUM_SIZE`. A partition that grows with the
  flash gets `MINIMUM_SIZE` instead of `SIZE`: its size on the minimum flash, the least it has on
  any device, since shares never shrink when the flash grows. That is the size the author's
  layout gives it on the minimum flash, so it is at least the declared minimum of the layout (the
  `minimum_size` of the report is the declared minimum, `MINIMUM_SIZE` the size on the minimum
  flash). A partition that moves with the flash gets no `OFFSET` and no `ADDRESS`, so a firmware
  that uses them fails to compile instead of writing at the wrong place. A partition that does
  both has `MINIMUM_SIZE` and no `OFFSET`: moving wins for placement, growing for size. Others
  keep `SIZE`, so the constants of a fixed layout are unchanged.
- **R8 Linker regions.** A partition that grows with the flash keeps a region of its size on the
  minimum flash, preceded by a comment: every byte of that region belongs to the partition on
  every device, and the linker never places anything past it. A partition that moves with the
  flash gets no region, a comment says so: no fixed `ORIGIN` is right on every device, and a
  missing region fails the link loudly. This holds for a partition that also grows.

### Transports

```rust
pub trait SerialPort {
    /// Waits up to `timeout`; returns 0 when nothing arrived.
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, TransportError>;
    async fn write(&mut self, data: &[u8]) -> Result<(), TransportError>;
    async fn set_baud_rate(&mut self, baud_rate: u32) -> Result<(), TransportError>;
    async fn set_signals(&mut self, signals: Signals) -> Result<(), TransportError>; // DTR, RTS
    async fn sleep(&mut self, duration: Duration);
    fn identity(&self) -> Option<UsbIdentity>; // vendor, product, serial number
}

/// Finds or reopens a port, for resets that re-enumerate (1200-baud touch, USB-Serial-JTAG).
pub trait PortProvider {
    type Port: SerialPort;
    async fn open(&mut self, filter: &DeviceFilter, baud_rate: u32, timeout: Duration) -> Result<Self::Port, TransportError>;
}
```

The brief asked for one transport trait with USB control requests too. USB devices get their own
trait (control and bulk transfers, over `nusb` natively and in the browser) with the first USB
backend, DFU; no device is both a serial port and a raw USB device. A `PortProvider` is added
because the touch reset makes the bootloader appear as a new device. Timeouts are part of `read` so `no_std` backends need no timer of their own.

In the browser, a re-enumerated device is only reachable without a user gesture if permission
was granted earlier. The web component asks for the application and bootloader identities of the
board in one `requestPort` filter list; when the bootloader device was never granted, it shows a
second button ("Select the board in bootloader mode") instead of failing.

### Backends

```rust
pub trait Backend {
    async fn connect(&mut self) -> Result<ChipInformation, Error>;      // reset into bootloader, detect
    async fn erase(&mut self, region: Region) -> Result<(), Error>;
    async fn write(&mut self, segments: &[Segment<'_>], progress: &mut dyn Progress) -> Result<(), Error>;
    async fn verify(&mut self, segments: &[Segment<'_>], progress: &mut dyn Progress) -> Result<(), Error>;
    async fn reset_to_application(&mut self) -> Result<(), Error>;
    // The whole flash in the order `flash` sends it, before the first erase; `Ok` by default.
    fn check_plan(&self, erase_all: Option<Region>, erases: &[Region], segments: &[Segment<'_>]) -> Result<(), Error>;
}
```

The facade dispatches over an enum of the enabled backends (`async fn` in traits is not
object-safe). Each backend detects the chip when the protocol allows, checks it against the
manifest, writes, verifies (MD5 on Espressif, CRC through `Z` on SAM-BA, read-back otherwise, as on AVR),
and resets into the application.

### What `flash` writes and erases (builder's calls, to be confirmed)

- It writes exactly the images the manifest lists, plus the partition table generated from the
  layout when the layout has a `partition-table` partition and no manifest image targets it. A
  manifest image targeting that partition wins, and `layout check` warns when it differs from the
  generated table; in a `detect` layout where partitions grow or move with the flash, such an
  image is refused (`partition-table-image-for-detected-flash`): no fixed table fits every chip.
- *Resolution at connect.* Before connecting, a `detect` layout is resolved for its minimum and
  every input is checked against it, image sizes included: an image larger than its partition on
  the minimum is refused, even for a chip with more flash. Every prepared image remembers how it
  was placed (by partition, by offset, or the generated table), and every erase entry the
  partition it names. Right after `connect`, before any check against the chip and any erase,
  the layout is resolved again for the flash the chip reports (R10): a chip below the minimum
  fails with `flash-too-small`; a chip that reports no size (secure download mode, an unknown
  flash identifier) keeps the minimum with a `flash-size-not-detected` warning; a chip of exactly
  the minimum changes nothing; a larger chip moves the images and erase entries that name a
  partition to where it now is, generates the partition table again for that size, and runs the
  checks of the plan again. Then come the checks against the chip (`writable_from`,
  `writable_to`, erases to the end of flash) and the backend's `check_plan`, on the new places.
- *Inputs tied to an offset* (R9). An image or an erase entry given by offset, an Intel HEX
  image, and an ELF image decoded into flat segments (the addresses of the last two are in the
  file, even when the manifest names its partition) may not
  overlap a partition that moves with the flash (`fixed-offset-on-moving-partition`): it would
  stay where the partition was on the minimum. This is checked before connecting against the
  minimum, and again after resolving for the chip, since a partition that moves by a whole step
  can cover what was the unallocated end of the flash on the minimum. Images and erase entries
  that name a partition follow it.
- *Warnings of a `detect` layout.* `partitions-grew` names each partition larger than on the
  minimum, with both sizes; on the Espressif protocol it adds that the bootloader image must be
  built for that flash size or with flash size detection, since ESP-IDF applications use the
  flash size of the bootloader header, which nanoflash does not patch. `partitions-moved` names
  each partition that starts elsewhere than on the minimum, whose data written by a firmware for
  another flash size is not where the layout now puts it. `flash-size-not-detected` says the
  minimum was kept. Each is also sent as a progress message when it happens. The report lists the
  warnings of preparing the images, then these, then `erases-to-end`, then
  `not-verified-in-secure-download-mode`.
- *The bootloaders and a `detect` layout.* The layout describes the whole flash the chip
  reports. On AVR that size includes the bootloader at the top, so a partition that grows to the
  end of the flash covers it: an erase entry or an image that reaches into it is refused by the
  `writable_to` check, before any erase. On the SAMD21, erase entries must end at the end of
  flash: a partition that grows in steps or up to a `maximum` may stop short of it on a larger
  chip, and an erase entry for it is then refused before any erase; a lone `remaining` at the end
  of the layout fills to the end of the flash on every chip.
- It erases only the regions it writes (rounded to the erase unit), except on the SAMD21 (see
  below). `--erase-all` (and `eraseAll: true` in the JavaScript API) erases the flash first, from
  the lowest offset the bootloader writes (`writable_from`, which `connect` reports) to the end:
  a bootloader the chip protects, such as SAM-BA's, is never erased. Data partitions such as NVS
  or storage are not touched unless an image or an erase entry targets them, again except on the
  SAMD21.
- On SAM-BA, Arduino's `X` command depends on the chip:
  - nRF52840 (Nano 33 BLE): `X` erases nothing; each write erases the 4 KiB pages it programs,
    and an erase entry or `--erase-all` writes `0xFF` over its pages.
  - SAMD21: `X` erases from its address to the end of flash. Writing erases from the lowest
    written address to the end of flash, so everything stored after the lowest image, data
    partitions included, is gone; nanoflash says so in its progress messages and adds an
    `erases-to-end` warning to the report, naming the partitions of the layout it erased that no
    image is written to. Erase entries must end at the end of flash, and images are written in
    order of offset.
- On AVR (STK500v1, STK500v2, AVR109), the bootloaders have no usable chip erase (Optiboot
  ignores it, Arduino never sends it): "erased" means "programmed with `0xFF`". Optiboot,
  ATmegaBOOT and Caterina erase each page as they program it; an erase entry or `--erase-all`
  programs `0xFF` over its pages. The bootloader sits at the top of the flash, which `connect`
  reports as `writable_to` (`0x7E00` on an Uno with Optiboot): nothing at or above it is
  written, and `--erase-all` stops at `writable_to`, or at the bootloader partition of the
  layout above the application when it starts lower (the Nano's layout keeps 2 KiB for the old
  bootloader, while Optiboot takes 512 bytes).
- The wiring bootloader of the Mega 2560 (STK500v2) erases one page per page programmed, at an
  erase address of its own that starts at 0x0 and moves one page on each time, wherever the
  programmed page goes, and erases nothing from its `APP_END`, 0x3C000 (16 KiB under the end of
  flash, twice its 8 KiB). So `writable_to` is 0x3C000, and before the first erase or write the
  backend replays that address over the whole flash (`--erase-all`, the erase entries, then the
  images in order of offset): images must start at 0x0 and follow each other, and an erase entry
  must start at 0x0, unless `--erase-all` erased every page first. A flash that breaks the order
  is refused before anything is written.
- It does not initialise `otadata` and does not patch the Espressif bootloader header (flash
  size, mode, frequency): both are image formats, which nanoflash leaves to the caller. A
  manifest that wants `otadata` reset lists an image for it, or an `erase` entry for its
  partition.

### Choosing a backend before detection

- The protocol comes from the manifest. One manifest may mix protocols (for example an ESP32-S3
  and an nRF52840 variant of the same product); the USB identity of the selected port, matched
  against each board's `application-devices` and `bootloader-devices`, picks the board first;
  chip detection then picks among the boards of that protocol.
- Ports that identify nothing (USB to UART bridges such as CP210x or CH34x) are matched against
  the boards whose reset sequence fits a bridge (`espressif-classic`); when several protocols
  remain, `flash` stops with an error listing them, and `--board-identifier` settles it.
- `detect()` without a manifest uses a built-in table of known identities (Espressif `0x303a`,
  Arduino `0x2341`, Raspberry Pi `0x2e8a`, ST `0x0483` in DFU mode...) to pick the backend, and
  requires `--protocol` otherwise. It never probes several protocols on the same port, because
  each probe resets the board differently.
- Arduino's AVR boards share the vendors of its SAM-BA boards, so the table lists their products
  from Arduino's `boards.txt` before the vendor rule: the Uno (`2341:0043`, `2341:0001`,
  `2a03:0043`, `2341:0243`, `2341:006a`) speaks STK500v1, the Mega 2560 (`2341:0010`,
  `2341:0042` and their `2a03` and `02xx` variants) STK500v2, and the Leonardo, Micro and other
  ATmega32U4 boards (`2341:8036` with the sketch, `2341:0036` in Caterina, and their kin, with
  Adafruit's and SparkFun's) AVR109. A Nano or a Pro Mini sits behind a serial bridge (FTDI,
  CH340) that tells nothing: the manifest's board without devices, or `--protocol`, decides. The
  protocols may be named `arduino` (STK500v1) and `wiring` (STK500v2), as in `boards.txt`.
- In the browser, only the module of the chosen backend is loaded, so the 250 KiB budget holds
  for `detect()` too.

Native transports wrap `serialport`'s blocking calls in `async fn`s: the command line runs one
flash at a time on a single-threaded executor, where this is harmless. Library users embedding
nanoflash in a multi-threaded runtime run it on a dedicated thread (documented).

### Board manifest

TOML or JSON (same schema through `serde`):

```toml
# boards/arduino-nano-33-ble.toml
[[board]]
identifier = "arduino-nano-33-ble"
name = "Arduino Nano 33 BLE"
protocol = "samba"
chip = "nrf52840"
layout = "../layouts/nano33ble.toml"
reset = "touch-1200"
application-devices = [{ vendor = 0x2341, product = 0x805a }]
bootloader-devices = [{ vendor = 0x2341, product = 0x005a }]

[[board.image]]
partition = "application"          # or offset = 0x10000
path = "firmware.bin"              # relative to the manifest, or a URL
sha256 = "9f86d0..."               # optional
```

- A manifest may list several boards; when it does, `flash` picks the one whose chip matches
  what the backend detects (as esp-web-tools does with `chipFamily`), or the one named by
  `--board-identifier`.
- Reset sequences are named: `espressif-classic` (DTR/RTS through a UART bridge),
  `espressif-usb-serial-jtag`, `touch-1200`, `uf2-touch-1200`, `none`, or `custom` with a list of
  steps (`{ dtr = true, rts = false, wait = "100 ms" }`).
- An **esp-web-tools manifest** (JSON with `builds[].chipFamily`) is detected and converted on
  load: protocol `espressif`, chip from `chipFamily`, images from `parts` at their offsets, no
  layout (offsets only), reset chosen from `serialType` or the detected port. Only the fields
  that affect flashing are honoured; `new_install_prompt_erase` maps to the erase option of the
  web component. Improv Wi-Fi provisioning and `home_assistant_domain` are ignored. `ESP8266` builds are rejected with a clear error: ESP8266 is not in
  scope and espflash no longer supports it.
- Hooks supplied by the caller: `ImageSource` (fetch bytes; files natively, `fetch` in the
  browser), `ImageVerifier` (called after SHA-256, for signatures or anything else),
  `Progress` (events: stage, bytes done and total).
- **Intel HEX images** (`.hex`, `.ihex`, by extension) are decoded in `prepare` for every protocol,
  after the SHA-256 check and the verifier, which see the file as read. The image is the span from
  the lowest to the highest address, `0xFF` in the gaps. Its lowest address is an address of the
  memory map: it must equal the offset of the image plus the `base-address` of the flash of the
  layout. `.eep` files (EEPROM) are refused.
- **ELF images** are found by their content (the magic `7f 45 4c 46`), whatever their name, and
  decoded in `prepare` after the SHA-256 check, the verifier and the `.eep` refusal. The check
  for ELF content comes before the check for the `.hex` extension. A file named `.elf` that is not an ELF file is refused.
  This needs the `elf` feature (`object`); without it, an ELF image is refused with
  `ElfNotEnabled`. For every protocol but Espressif, the image is the `PT_LOAD` segments that
  have file data, at their physical address (`p_paddr`, where `.data` is stored in the flash),
  from the lowest to the highest byte with `0xFF` in the gaps, as an Intel HEX image. The bytes
  that a segment has only in memory (`.bss`) are not written. The segments must not overlap and
  must lie in the flash window, from the `base-address` of the layout for the size of its flash
  (without a layout, from 0 for the address limit of the protocol, spanning at most 32 MiB). The
  lowest address must equal the offset of the image plus the `base-address`, as for Intel HEX
  (`misplaced-elf`). The segments of an AVR file from `0x800000` (the data, EEPROM, fuse and
  lock spaces of avr-gcc) are not written and are named in an `elf-segments-not-written`
  warning; this applies to the three AVR protocols and to any file whose machine is AVR.

  On the Espressif protocol the bootloader boots application images, not flat segments. The
  ELF file is checked, then the image source builds its application image through
  `ImageSource::application_image`; the default refuses (`application-image`). The file may go
  only to a `firmware` or `update` partition, or by offset to a board without layout, or to an
  offset that starts such a partition (`elf-not-an-application`), at a multiple of `0x10000`
  and not below it (`misaligned-application-image`). The check runs again after the layout is
  resolved for the chip. The image is placed by its partition, not by its addresses: it
  follows a `detect` layout like a binary image, and R9 does not apply to it.

  The `nanoflash` command builds the image with `espflash` 4.7. It writes a partition table with
  one `factory` application partition, at the offset and with the size of the partition of the
  layout, to a temporary file in the temporary directory of the system (`TMPDIR` on Unix, `TMP`
  or `TEMP` on Windows), and removes the file afterward. A panic of `espflash` on a malformed ELF file becomes an error. The
  library, the web package and other programs that use the library refuse, because they provide
  no `application_image`.

### Command line

```
nanoflash layout check [<layout>] [--manifest <manifest>] [--board-identifier <id>] [--flash-size <size>] [--json]
nanoflash layout write <layout> --format espressif|mbr|gpt|linker --output <file> [--flash-size <size>]
nanoflash image build [--board <manifest>] [--board-identifier <id>] [--flash-size <size>] --output image.bin
nanoflash flash [--board <manifest>] [--port <port>] [--board-identifier <id>] [--no-verify] [--json]
nanoflash detect --port <port> [--protocol <protocol>] [--json]
nanoflash monitor [--port <port>] [--board <manifest>] [--board-identifier <id>] [--baud-rate <rate>] [--raw] [--reset] [--elf <file>] [--json]
nanoflash run <image> [--board <manifest>] [--port <port>] [--no-monitor] [--board-identifier <id>] [--baud-rate <rate>] [--flash-baud-rate <rate>] [--erase-all] [--no-verify] [--raw] [--progress <format>] [--json]
```

- `--board` is optional on `flash`, `image build`, `monitor` and `run`. Without it, the board is
  the one that `[package.metadata.nanoflash]` of the `Cargo.toml` of the package names: `board`
  (the path of a board manifest, relative to the directory of that `Cargo.toml`) and
  `board-identifier` (optional; `--board-identifier` replaces it). Unknown keys are refused. The
  `Cargo.toml` is the one that `CARGO_MANIFEST_PATH` names, else the one in `CARGO_MANIFEST_DIR`
  (Cargo sets both for the runner of `cargo run`, and keeps the working directory), else the
  nearest one from the working directory upwards. The first one found decides: a virtual
  workspace or a package without the table names no board, and the error names that `Cargo.toml`
  and the table to add. No table of the workspace is read. `monitor` accepts that there is no
  board, unless `--board-identifier` is given. `layout check` without a layout file checks the
  layout of that board, with the images of its manifest (or the `--image` arguments); with
  `--manifest` and no layout file, the layout of the board of that manifest. Boards of a manifest
  that use different layouts need `--board-identifier`.
- `cargo-nanoflash` is the same command under the name Cargo looks for to run a subcommand. Cargo
  runs `cargo-nanoflash nanoflash <arguments>`; the binary drops the first argument when it is
  exactly `nanoflash`, once, then runs the command. Run directly, without that name, it behaves
  alike. The output, the errors and the exit codes are those of `nanoflash`, `--help`,
  `--version` and a bad option with `--json` included, because both binaries call the same
  function. Cargo sets no variable for a subcommand, so the package is found from the working
  directory. `cargo nanoflash flash` only flashes: building would mean finding the target, the
  profile and the binary that `cargo run` already knows, so a firmware is built first
  (`cargo build --release && cargo nanoflash flash`), and a manifest image names the built ELF
  file. An argument that is not Unicode text is an input error on every platform but Unix, where
  arguments are bytes, as for a path.
- `image build` merges the images into one flat file padded with `0xFF` (or the layout's disk
  image for MBR and GPT). For a `detect` layout it builds for the minimum flash size, since a
  merged image cannot follow the chip, and `--fill` pads to that size; `--flash-size` builds for
  another size (table, image offsets and padding).
- `--flash-size` resolves a `detect` layout for that size (an error on a fixed layout or below
  the minimum). The `check` report adds the `minimum` and `growth` columns when a partition
  grows, and a line naming the partitions that move with the flash size. Images are always
  checked against the sizes on the minimum flash, which is what `flash` enforces before
  connecting, so `--flash-size` changes the offsets, sizes and headroom shown, not what is
  accepted.
- Errors go to standard error with the cause chain and a hint; exit codes: 0 success, 1 user or
  input error, 2 device or transport error, 3 verification failure.
- `--json` prints one JSON document on standard output (and progress as JSON lines on standard
  error with `--progress json`).
- No prompts; `--port` is required when more than one candidate port exists.
- A hidden `--record <file>` flag records a transcript from real hardware for the test suite.
- `monitor` shows what the application of a board writes to its serial port, and sends what the
  user types. It is in `nanoflash-cli` and not in the library, because it needs a clock, a
  terminal and threads, and it must not reach the WebAssembly modules. The port is `--port`,
  else the only port that suits the board (its `application-devices`), else the only USB serial
  port. The port opens at 115200 baud, then at `--baud-rate`. `--baud-rate 1200` is refused for a
  board whose reset is a 1200-baud touch, because that rate makes the sketch restart into its
  bootloader. After it opens a port, the monitor sets DTR and RTS: both cleared for an Espressif
  board and for a port whose USB identity is not an Arduino one (a UART bridge may drive the
  reset and boot pins of an ESP32), and DTR set for the others, because Arduino sketches wait for
  DTR before they print. A port that refuses the lines (a pseudo-terminal) only gets a note.
  Without `--raw`, the monitor sends each line of standard input with `\n` at its end, and end of
  input stops only the input. With `--raw`, standard input must be a terminal: the monitor sends
  each key as a terminal encodes it, and restores the terminal when it ends. Ctrl-C quits in both
  modes (a signal quits too, also in raw mode). `--reset` first resets the board into its
  application through its bootloader, with the protocol of the board (or of the USB identity of
  the port), so that it works for every protocol. When the device leaves, the monitor waits up to
  30 s for the same device (the `application-devices` of the board, else the exact USB identity of
  the port, else the same path) and opens it again; if it does not return, the exit code is 2.
  With `--json`, standard output has one compact JSON object per line, each with a `timestamp`
  (RFC 3339, UTC, milliseconds): `{"timestamp":..,"line":".."}` (`"complete":false` is added for
  output that ended without a line feed), and the events `connected` (with the `port`),
  `disconnected` and, for a failure, `error` (with `errors`). Notes go to standard error.
- `monitor --elf <file>` decodes the defmt frames among the text of the port, with
  `defmt-decoder` (a dependency of the CLI only). The decoder (`monitor/defmt.rs`) reads the
  table of the `.defmt` section and the locations of the DWARF information. It accepts the
  `rzcobs` encoding only: a frame in `rzcobs` never contains a `00` byte, so a frame can be
  found in a byte stream. The framing is the one of `esp-println`: the bytes `ff 00`, the frame,
  and the byte `00`. A plain stream of frames (`defmt-serial`) is not supported. Every other byte
  is text. The decoder is a state machine over the bytes, so a frame may span several reads, and
  the pieces do not depend on how the reads split the bytes (a property test checks it). A byte
  `ff` at the end of a read is kept until the next read decides. Each frame is decoded by a new
  stream decoder, under `catch_unwind` (`guard.rs`): a panic or an error gives a malformed frame.
  When the device leaves or the monitor ends, the decoder ends its stream (`finish`): the kept
  byte is text, and an unfinished frame is malformed, so half a frame of the old connection does
  not hide the text of the new one. In human mode, a frame is `[INFO ] message (file:line)` on its
  own line (after a line feed if a line is open), and `[MALFORMED defmt frame]` when it cannot be
  decoded. With `--json`, a frame is `{"timestamp":..,"defmt":{"level":..,"message":"..",
  "device_timestamp":..,"location":{"file":..,"line":..,"module":..}}}` (`location` is `null`
  without debug information) and a malformed frame is the event `malformed_defmt_frame`; the
  unfinished line is emitted before a frame, so the order of the output is kept. `run` decodes
  the frames when its image is an ELF file with a defmt table; a table that it cannot use gives a
  note, not an error, because the user did not ask for decoding. `monitor --elf` with a file that
  has no table is an input error.

  Limits of the decoder:
  - A `ff 00` in plain text starts a frame, as the framing cannot tell it from a real one. The
    bytes up to the next `00` are not text. A frame is at most 4096 bytes: a longer frame is
    malformed, and the decoder drops the bytes up to the next `00`. A firmware that prints text
    only (no `00` byte) loses its output after a stray `ff 00` until the next `00`.
  - The limit of 4096 bytes bounds the nesting of the formats in a frame, which `defmt-decoder`
    decodes recursively without a depth limit. A frame of more than 64 bytes is decoded on a
    thread with a stack of 64 MiB (the system fills it only when it is used), because a frame
    of 4096 bytes can nest about 3000 levels and overflows a smaller stack in a build without
    optimisation. If the thread cannot start, the frame is malformed.
  - `defmt-decoder` 1.2.0 can still abort the process: it reads the count of a `{=[?]}` argument
    from the frame and allocates the memory for that count before it reads an element. A count
    of `0xffffffff` fails the allocation, and Rust ends the process: `catch_unwind` does not
    catch it. A pre-parser of the frame would be needed to prevent it. It is tracked in
    https://github.com/AlixANNERAUD/nanoflash/issues/8. When it happens, the terminal stays in raw
    mode, because the end skips the `Drop` of the console that restores it.
  - The tests do not cover the `file`, `line` and `module` of a frame: they need DWARF
    information in the fixture, and a hand-written one is long. The conversion is a copy of the
    fields of `defmt-decoder`.
- `run` is a runner for Cargo: `runner = "nanoflash run"` in `.cargo/config.toml`, with the board
  in `[package.metadata.nanoflash]` (`runner = "nanoflash run --board boards/nano33ble.toml"` also
  works, with a path relative to the directory of `cargo run`). Cargo appends the executable it
  built, then the arguments after `--`,
  so the image is a positional argument and the options may come before or after it. It flashes
  the image, then runs the monitor. The image replaces the application image of the board: with
  a layout, the image that targets the single partition with the role `firmware` (by its name or
  by its offset), added when there is none; without a layout, the only image of the board. The
  new image targets the partition by name, has the absolute path of the file and has no digest.
  Several boards need `--board-identifier`. A layout with no `firmware` partition or with
  several, a manifest with several images for the `firmware` partition (`flash` refuses them
  too, because they overlap), and a board without layout that lists no image or several images,
  are input errors that name the board, the partitions and the offsets. The device is the one
  that `flash` finds (the application and bootloader devices of the board). `flash` resets the board into its
  application, so the monitor does not reset it again: it opens the `application-devices` of
  the board, else the exact USB identity that the port had before flashing (not the identity of
  the bootloader), else the path of the port when it has no USB identity (a port that does
  not leave and come back under another name), and waits up to 30 s. When `run` starts with
  the board already in its bootloader and the board lists no `application-devices`, the
  identity is the one of the bootloader, and the application never matches it: the monitor
  waits 30 s and fails. List the `application-devices` of the board to avoid it. The monitor
  starts after the flash, so the terminal is in raw mode only then, and `--raw` without a terminal is refused before anything is
  flashed. Progress goes to standard error as for `flash`. Without `--json`, the report of the
  flash is printed as `flash` prints it, then the monitor output follows. With `--json`, the
  first line is `{"timestamp":..,"event":"flashed","report":{..}}`, with the report of
  `flash --json`. With `--no-monitor`, the output is exactly that of `flash`, one document
  with `--json`. `--baud-rate` is the baud rate of the monitor and `--flash-baud-rate` the one
  of flashing. When the image is an ELF file with a `.defmt` section, the monitor of `run` decodes
  the defmt frames as `monitor --elf` does.

### Web layer

- `nanoflash-web` builds one WebAssembly module per backend (feature per backend, built by
  `wasm-bindgen-cli`), each containing `core` and that backend only.
- The npm package `nanoflash` exposes `prepare(manifestUrl)`, whose `flash(options)` asks for the
  port inside the click, `detect()`, layout functions, and `loadBackend(protocol)`, which imports
  the right module dynamically once the board is known.
- `<nanoflash-button manifest="manifest.json">`: a custom element with progress, error and
  unsupported-browser states, styled through CSS custom properties and parts.
- Budget: the core and one backend stay under 250 KiB of gzipped WebAssembly; CI measures each
  module and fails above the budget.
- The flasher page `web/flasher` (outside the npm package) is a page around `<nanoflash-button>`.
  The workflow `pages.yml` deploys it to GitHub Pages after each push to `main` that changes the
  web package, the library or the WebAssembly crate, and when started by hand. `mise run pages`
  assembles the site in `target/pages` after the size check of every module, so a module over the
  budget stops the deployment. The site hosts no firmware: the user gives a manifest as an
  `https:` URL (with a confirmation that names its origin) or as files on the computer.
- UF2 in the browser writes through the File System Access API: the user picks the board's drive
  once.

## Testing

- **Transcripts:** a text format, one event per line: `>` bytes from the host, `<` bytes from
  the device (hexadecimal), `!` line changes, baud rate changes, waits, re-enumerations, `#`
  comments. the `testing` feature provides a replay transport that fails on any divergence, and a
  recording transport behind `--record`.
- **Sources of transcripts:** Espressif's QEMU (ESP32 and ESP32-C3 in download mode) in CI;
  arduino/BOSSA's SAM-BA emulator for SAM-BA; simavr (GPL-3.0, installed or downloaded at test
  time, never committed or distributed) running Optiboot, ATmegaBOOT and the Mega 2560's wiring
  bootloader from ArduinoCore-avr, through `hardware/simavr/run.sh` (`mise run test-simavr`);
  recordings from real boards added as they are made. Hand-written transcripts cover error
  paths (timeouts, bad checksums, wrong chip).
- **Property tests** (`proptest`): resolution never yields overlap or misalignment and keeps
  fixed offsets; every writer round-trips through a parser: `esp-idf-part` and ESP-IDF's
  `gen_esp32part.py` in CI, `mbrman` and `sfdisk --dump`, `gpt` and `sgdisk` for GPT.
- **WebAssembly:** the backends and the core build for `wasm32-unknown-unknown` in CI;
  replay tests run the WebAssembly modules in Node against a transcript-driven Web Serial mock; the hardware check in a browser is in `hardware/README.md`.
- **Hardware in the loop (optional):** `hardware/` describes the boards attached to a runner;
  `mise run test-hardware` flashes, verifies and checks the board booted (a known string on its
  serial port). Tests are `#[ignore]`d unless `NANOFLASH_HARDWARE` is set; a
  `workflow_dispatch` job targets a self-hosted runner with the `nanoflash-hardware` label.

## Deliverables

One pull request each, stacked:

1. This design and the prior art report, licence files.
2. Workspace and tooling; `nanoflash` (layout model, resolution, checks, manifest model,
   traits); the Espressif, MBR and `linker` writers (the `build` feature's `memory.x` and the
   nRF52840 case need the last one); the `build` feature; `nanoflash layout check` and
   `layout write` (its `--format` lists the writers that exist); all tested. GPT and the file
   system images come after deliverable 4.
3. Transports (native and web); the Espressif backend; `flash`, `detect` and `image build`; the
   npm package and web component for Espressif. Flashing a real ESP32-S3 over USB-Serial-JTAG,
   natively then over Web Serial, needs a board attached; until then the pull request states it
   is verified against transcripts and QEMU only.
4. The SAM-BA backend for the Arduino Nano 33 BLE, under the same hardware caveat. Arduino's
   SAMD bootloaders speak the same dialect (`X`, `Y`, `Z`), so their family data comes along,
   tested against transcripts only.
5. The AVR backend (STK500v1, STK500v2, AVR109) for the Arduino Uno, Nano, Mega 2560 and
   Leonardo, with Intel HEX images for every protocol and an `avr` WebAssembly module; tested
   against transcripts and simavr, with the boards in the hardware in the loop.
6. The Rust toolchain: ELF images, `nanoflash monitor` and `nanoflash run` (a Cargo runner), the
   board in `[package.metadata.nanoflash]`, `cargo nanoflash`, the `build` feature writing a
   whole `memory.x`, and the example firmware `examples/nano33ble`, which CI builds for
   `thumbv7em-none-eabihf` and checks against its layout. Tested against transcripts; flashing a
   board with `cargo run` needs a board attached.
7. Release binaries: release-plz in git-only mode, the archives, checksums, SBOMs and
   provenance of the command on its GitHub release, the install instructions in `README.md` and
   the `[package.metadata.binstall]` metadata. Tested by dry runs of `binaries.yml`; the first
   real release has not happened yet.

Afterwards, in this order unless reprioritised: GPT writer and file system images, USB DFU, UF2,
CMSIS-DAP, Nordic serial DFU.

## Left to the builder

- Exact names and shapes of error types, progress events and JSON output fields.
- Whether `uf2_block` is used or replaced by a few lines of our own.
- The MSRV: the lowest stable version all dependencies accept, checked in CI.
- The transcript file extension and the precise grammar, within the format above.

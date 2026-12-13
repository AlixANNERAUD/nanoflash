# AGENTS.md

Guidance for coding agents working on this repository. This is the only agent instruction file.

## What this repository is

nanoflash is a vendor-neutral Rust toolkit to lay out flash and write firmware to microcontroller
boards of any vendor, through one API: natively (library and `nanoflash` command) and in the
browser (WebAssembly). One layout file (TOML) per board gives the flash size and the named
partitions with a role; nanoflash computes offsets, checks alignment, overlap and size, reports
the headroom of every partition, and writes the table each family needs. See `README.md` and the
guide in `docs/src` (`SUMMARY.md` lists its pages: tutorials, how-to guides, reference and
explanation). The design is in `docs/src/explanation/design-decisions.md`.

| Crate | Role |
| --- | --- |
| `nanoflash` (`crates/nanoflash`) | The library, `no_std` with `alloc`: a facade that only re-exports the modules of the crates of the library below, each at its path (`nanoflash::layout`, `nanoflash::espressif`, ...). Features: `toml`, `json`, `table-espressif`, `table-mbr`, `table-linker`, `flash`, `espressif`, `espressif-stub`, `samba`, `avr`, `uf2`, `dfu`, `elf`, `testing`, `native`, `build`, `cargo`, `web`; each adds the crates it needs. |
| `nanoflash-layout` (`crates/nanoflash-layout`) | `layout`, `quantity`, `table`, `transport`, `manifest` (`no_std`; features `toml`, `json`, `table-espressif`, `table-mbr`, `table-linker`). The transport is here because a manifest holds its types: the serial traits (`SerialPort`, `PortProvider`) and the USB traits (`UsbDevice`, `UsbProvider`, `ControlRequest`, `TransportError::Stall`, `UsbFilter`, a `DeviceFilter` with an optional interface (`InterfaceFilter`: a class, and a subclass and a protocol when set; `UsbInterface`, `InterfaceFilter` and `UsbFilter` are `#[non_exhaustive]` with constructors), so that `0483:*` skips an ST-Link when the filter asks for DFU and the DFU mode (protocol 2) is told from the runtime interface (protocol 1); `check_control_length` refuses a length above 65535 for every transport: control transfers only; the backend reads the descriptors itself with `GET_DESCRIPTOR`). `manifest` also has the `#[doc(hidden)]` functions `erase_unit` and `address_limit` (the erase unit and the address limit of each protocol): they sit next to `Protocol`, so that their `match` stays exhaustive. |
| `nanoflash-backend` (`crates/nanoflash-backend`) | `backend` (without `Backends`), `error`, `touch` (feature `touch`) (`no_std`; feature `elf`). The facade does not re-export `touch`. |
| `nanoflash-espressif`, `nanoflash-samba`, `nanoflash-avr` (`crates/nanoflash-<backend>`) | One backend each, re-exported as `nanoflash::espressif`, `nanoflash::samba`, `nanoflash::avr` (`no_std`). The feature `stub` of `nanoflash-espressif` (`espressif-stub` of the facade) embeds Espressif's flasher stubs, the binaries in `crates/nanoflash-espressif/stub/` (esp-flasher-stub v1.4.1, Apache-2.0 OR MIT; `hardware/stub/update.sh` writes them and checks their digests). The backend loads a stub into RAM with `MEM_BEGIN`, `MEM_DATA` and `MEM_END` (`src/stub.rs`) and reads through it with `READ_FLASH` (`src/stub/read.rs`: packets of 4096 bytes, each acknowledged, commands of at most 256 KiB, the 16-byte MD5 digest of the stub checked, up to 3 tries); `read_flash` uses it by default, and the option `no_stub` (`EspressifOptions`, `BackendOptions`, `nanoflash read --no-stub`) keeps the ROM read. The ESP32-P4, a stub that does not start (progress message, then a reset and a new connection, then the ROM read; it needs reset lines), an ESP32-S3 with secure boot (flag bit 0 of `GET_SECURITY_INFO`, then the ROM read) and the ROM read keep the old behaviour; writes and erases always use the ROM (`return_to_rom` resets the chip first). The load uses blocks of 0x800 bytes on a chip with USB-OTG (ESP32-S2, ESP32-S3) when the port is its USB-OTG device or has no USB identity, else 0x1800. A stub read leaves the stub running: the application restarts only with a hardware reset sequence, else `reset_to_application` returns `Error::StubStillRuns` (the warning `reset-failed`). No WebAssembly module enables the feature. |
| `nanoflash-uf2` (`crates/nanoflash-uf2`) | `uf2` (`no_std`, no backend dependency): the UF2 file format. `encode` writes blocks of 256 bytes at addresses that are multiples of 256, with the family identifier, the end of the last block of a segment filled with `0xFF`. `decode` reads the files of other tools (any payload size up to 476 bytes, "not main flash" blocks skipped, other families skipped, a duplicate block accepted, any other overlap refused). The table of families (`family_for_chip`; `chip = "uf2:0x12345678"` names a family that the table has not; `Family::includes_chip` tells whether a chip such as `samd21g18a` belongs to a family) gives each family its identifier, its flash base address, its erase unit (8 KiB on the SAMD51, 4 KiB on the others), `pads_to_unit` (true for the RP2040 and the SAMD51, which lose the bytes around a block: the boot ROM of the RP2040 erases the sector of a block at the first block of each group of 16 block numbers, and the SAMD51 erases a block of 8 KiB at the first row that differs; false for the nRF52, the SAMD21 and TinyUF2, whose bootloaders keep the bytes that the file does not hold, and for a family given as a number) and its addressing: `Memory` (the address of a block is an address of the memory map) or `Application` (TinyUF2 on the Espressif chips writes the partition `ota_0` only, and the file holds one image at address 0). The identifiers come from `uf2families.json` of the UF2 specification. `BootloaderInformation::parse` reads `INFO_UF2.TXT` (the first line, `Model`, `Board-ID`; at most 4096 bytes) and `chip()` maps the start of the `Board-ID` to a chip (`RPI-RP2` to `rp2040`, `ESP32S3-...` to `esp32-s3`). The traits `Volume` (read and write a file, `is_present`, `sleep`) and `VolumeProvider` (`find`) are the drive of the bootloader: a directory natively, an in-memory drive in `nanoflash-testing`. UF2 is outside the `Backend` trait: a UF2 bootloader reboots after the last block of one file, so there is no sequence of erase, write and verify. `uf2-decode` (development dependency) reads the files that the encoder writes. Our own encoder and decoder replace `uftwo` (MPL-2.0, its writer needs `std`, its functions can panic) and `uf2_block` (one release in 2020). |
| `nanoflash-dfu` (`crates/nanoflash-dfu`) | `dfu` (`no_std`, over `UsbDevice` and `UsbProvider`; feature `dfu` of the facade; it enables the feature `dfu` of `nanoflash-backend`, which adds `Error::Dfu { message, class }`, so that the text of every DFU error is made in this crate): the USB DFU engine, DFU 1.1 and DfuSe. `descriptor.rs` walks a configuration descriptor (at most 4 DFU interfaces and 16 alternate settings, every length checked) and reads the DFU functional descriptor and the string descriptors. `layout.rs` parses a DfuSe memory layout string (`@Internal Flash  /0x08000000/04*016Kg,...`) into regions of runs of pages (at most 8 regions and 64 runs, checked arithmetic, every region inside the 32-bit address space, no overlap, no string indexing; it never keeps one entry per page); `request.rs` has the requests (`DFU_DNLOAD`, `DFU_UPLOAD`, `DFU_GETSTATUS`, `DFU_CLRSTATUS`, `DFU_ABORT`, `DFU_DETACH`), the decoding of the status (6 bytes exactly, codes that DFU does not define are errors), `wait_for` and `to_idle`: a wait sleeps the least of `bwPollTimeout` (24 bits, up to 4.6 hours), `MAXIMUM_POLL` (5 s) and what is left of its `Budget` (time and number of status requests: 2 s and 64 for a block, 30 s and 256 for the erase of a page, 10 s and 64 for the manifestation), and never under `MINIMUM_POLL` (5 ms), and `to_idle` clears an error or aborts a transfer at most 3 times; `page_at` finds the page of an address and `first_writable_stretch` the first writable range. `fetch.rs` reads the configuration descriptor and the strings with `GET_DESCRIPTOR`. `backend.rs` has `DfuBackend` over `UsbDevice` and `UsbProvider` and `DfuOptions` (`alternate`: `AlternateSelector::Setting` or `Name`, `expected_chip`, `bootloader_devices`, `base_address`). `connect` (`backend/connect.rs`) takes a device that is in the DFU mode, or detaches an application that has a run-time interface (`DFU_DETACH` with `min(wDetachTimeOut, 1000)`, then a bus reset unless `bitWillDetach`, then it waits 10 s for a device with the interface fe/01/02 and the vendor and the product of the application, or `bootloader_devices`); a host that cannot reset the bus (Windows) gets an error that asks for the DFU mode by hand and never loops, and the reset `none` never detaches. It picks the alternate setting (the option, else the first DfuSe memory named `Flash` that holds `base_address`, 0x08000000 by default, else the first setting of a DFU 1.1 device), takes the region of the flash (its start must be `base_address`), reports its size and the first stretch of writable pages (`writable_from`, `writable_to`), selects the setting and brings the device to `dfuIDLE`. `check_plan` (`backend/plan.rs`) refuses, before anything is erased, an image that does not start on a page, an erase entry that does not cover whole pages, anything outside the first stretch of writable pages (`BelowWritableFlash`, `AboveWritableFlash`) or outside the memory, and two images that share a page (the backend erases the last page of an image whole); a DFU 1.1 device takes one image at offset 0 and no erase entry. `erase` (`backend/write.rs`, the commands are in `backend/dfuse.rs`) sends the DfuSe erase command for each page of the region, never the command that erases the whole memory, and keeps the pages that it erased and did not write (`Blank`), so that `--erase-all` and a write do not erase a page twice; a page that the layout string does not mark as erasable is an error. `write` checks the plan again, then for each image erases its pages (a page that the layout string does not mark as erasable is not erased, because writes only clear bits there), sets the address pointer to the start of the image and sends blocks of the transfer size from block 2, with a new address pointer when the 16-bit block number ends; the address of a block is the pointer plus `(block - 2) * transfer size`. `reset_to_application` sets the address pointer to the start of the flash, sends an empty `DFU_DNLOAD` and asks for the status once: the device resets, so an error of that request is not a failure, and a status other than OK is. On a DFU 1.1 device (`backend/download.rs`) `write` sends the one image in blocks from number 0, then an empty block, then waits for the manifestation (`dfuIDLE` when the device is manifestation tolerant, else `dfuMANIFEST-WAIT-RESET`, and an error of the status request is accepted when `bitWillDetach` is set), and `reset_to_application` sends a bus reset, except to a device that is not manifestation tolerant and detaches itself; a host that cannot reset the bus gets an error that asks to unplug the board. `verify` and `read` (`backend/upload.rs`) read with `DFU_UPLOAD`: a DfuSe device from the address pointer (set pointer, `DFU_ABORT`, blocks from 2, an abort and a new pointer when the 16-bit block number ends), a DFU 1.1 device from its start (blocks from 0, the last block is short); a stall of an upload says that the read protection may be on, and the engine never removes it. `can_verify` is false when the device cannot upload, or when a DFU 1.1 device is not manifestation tolerant (it waits for a bus reset after the download); `verify` and `read` then refuse with `ReadNotSupported`. `DfuBackend` implements `Backend`, with inherent methods of the same names. A status error names the DfuSe status (`errVERIFY` says that a page was not erased) and what the engine was doing. The engine is our own code: `dfu-core` is a development dependency that checks the simulator, not a dependency of the engine (`docs/src/explanation/design-decisions.md`). It has no `git_tag_name` in `release-plz.toml`, like `nanoflash-uf2`, until a tag contains it. |
| `nanoflash-flash` (`crates/nanoflash-flash`) | `flash` (with `uf2`: `image_build_uf2`, which builds the UF2 file of a board, `flash_uf2`, which finds the drive, chooses the board by the `Board-ID` of `INFO_UF2.TXT`, checks everything, encodes, decodes the file again and compares it with the plan, writes `NANOFLASH.UF2` and waits for the drive to go away, `Error::Uf2` with its class, and `Warning::NotVerifiedUf2`, `Warning::Uf2WriteEndedWithError`: the report has `verified: false`; the plan is in `uf2_build.rs` and is built once (`flash_uf2` encodes the plan that it checked), and an erase entry is blocks of `0xFF`; the plan of a family with `pads_to_unit` ends every segment on the erase unit, padded with `0xFF`, and checks that no gap that the padding fills (between two pieces of a segment, or after the last one) reaches another partition of the layout; the other families get segments that end on the 256-byte block, whose segments start on the block, and the same gap check uses the block (the end of the last block is `0xFF`; an error says "block" and "overwritten with 0xFF" for them, and "erase unit" and "erased" for the padded ones; the merge joins a piece that starts inside the padding of a segment or at its end, and the base address must be a multiple of the unit); a family given as a number (`Family::given_as_number`) takes one segment; the plan checks, before anything is written, that every segment starts on its unit (the erase unit with `pads_to_unit`, else the block; `prepare` keeps the 4 KiB check of whole images), that an erase entry starts and ends on it even inside the padding of a segment, that an Espressif image is in the partition `ota_0` (role `update`, slot 0) and that a layout has the base address of the family; a UF2 input image keeps the regions that its file holds in `PreparedImage::data_regions` (always present, `None` without UF2 regions; the struct is `non_exhaustive`), so that the gaps of the file are not written; the write error that counts as accepted is `Uf2Error::Flush` only, a flush that fails after every byte was handed over and the drive went away. `Error::Uf2`, `Warning::NotVerifiedUf2`, `Warning::Uf2WriteEndedWithError` and `SourceFormat::Uf2` exist only with the feature `uf2` (`Error::Uf2` with the feature `uf2` of `nanoflash-backend`), so that the WebAssembly modules without UF2 stay small), `backend` (the module of `nanoflash-backend` plus `Backends`, which needs every backend), `MemorySource` (`no_std`; features `espressif`, `samba`, `avr`, `elf`, `uf2`). With `uf2`, `prepare` reads UF2 images (by the first magic number or the name `.uf2`): a file of the memory map becomes `SourceFormat::Uf2`, the flat image from its lowest address, which must be the base address of the flash plus the placement; a file of an `Application` family (Espressif) is a binary image from address 0. Without the feature, a UF2 image is refused with `ImageRejected`. |
| `nanoflash-native`, `nanoflash-web-serial` (`crates/nanoflash-native`, `crates/nanoflash-web-serial`) | The transports, re-exported as `nanoflash::native` (`std`) and `nanoflash::web` (`no_std`). The feature `uf2` of `nanoflash-native` adds `NativeVolume` and `NativeVolumeProvider`, the drive of a UF2 bootloader as a directory: the FAT mounts of `/proc/self/mounts` on Linux, `/Volumes` on macOS, the drive letters on Windows, or one directory given with `at`; it polls every 250 ms and mounts nothing. |
| `nanoflash-native-usb` (`crates/nanoflash-native-usb`) | The USB transport of the host over `nusb` 0.2 (Apache-2.0 OR MIT, no C code, no feature: its calls block with `.wait()`), re-exported as `nanoflash::native_usb` (feature `native-usb`, `std`): `NativeUsbDevice`, `NativeUsbProvider` (waits for a device every 100 ms up to the timeout, in `open_within`, and skips a device whose interfaces do not match the filter) and `list_devices`. On Windows a control transfer needs a claimed interface, except `GET_DESCRIPTOR` (`route`), and `reset` is not supported. The crate never detaches a kernel driver. It has no `git_tag_name` in `release-plz.toml`, like `nanoflash-uf2`, until a tag contains it. |
| `nanoflash-testing` (`crates/nanoflash-testing`) | Transcripts, re-exported in `nanoflash::testing`, which adds `MemorySource` with `flash` (`no_std`). USB transcripts (`UsbTranscript`, text format in `docs/src/explanation/testing.md`) have `replay_usb` and `record_usb`; they share the parser helpers of the serial format, and a recording writes an `Io` error as `! timeout`. The feature `uf2` (the facade feature `uf2` enables it with `testing`) adds `FakeVolume` and `FakeVolumeProvider`, a UF2 drive in memory: `INFO_UF2.TXT`, a file written, a drive that leaves when it has the file, a failure while it is there, an error when it leaves. The feature `dfu` (the facade feature `dfu` enables it with `testing`) adds `DfuSimulator`, `DfuConfiguration`, `Fault`, `Operation`, `SimulatedDevice` and `SimulatedProvider` (`src/dfu/`): a USB DFU device in memory, a `UsbDevice` and a `UsbProvider` over one model with the descriptors, the DFU 1.1 state machine and a virtual clock that moves only when the host sleeps (a device that writes is busy until the clock reaches the end of the write). It appears as the application with a run-time interface (protocol 1) or in the DFU mode (protocol 2); a detach or a bus reset makes it appear again with a new generation (a bus reset after a manifestation starts the new firmware, also on a manifestation tolerant device), and a handle of an older generation fails with `Disconnected`. `DfuConfiguration::stm32f411()` is the system bootloader of an STM32F411 (DfuSe, four memories with their layout strings, blocks of 2048 bytes, `bitWillDetach`): the commands of block 0 (set address pointer, erase of a page, mass erase, read unprotect, get commands), the address pointer, the write at `pointer + (block - 2) * transfer size` that only clears bits (a page that was not erased gives `errVERIFY`), the upload and the leave command (the status request after it fails, because the device left). The result of the work of a busy device shows when it ends, as on the real device. `Fault` lists stalls, a device that stays busy, the largest poll timeout, a device that leaves during the manifestation, a short status, a DFU device that never appears, a failed set pointer, erase or write with a chosen status, a read-protected device and a device that answers before it leaves; `without_reset` models Windows; a layout string can be hostile (`AlternateSetting::named`). The simulator has its own memory model and no dependency on `nanoflash-dfu`, so that the tests of the engine check it against an independent model. |
| `nanoflash-build` (`crates/nanoflash-build`) | `build` (feature `build`) and `cargo` (`std`). |
| `nanoflash-cli` (`crates/nanoflash-cli`) | The `nanoflash` command: `layout check`, `layout write`, `flash`, `read` (`--no-stub` keeps the ROM read on Espressif), `detect`, `image build` (`--format` `binary` or `uf2`), `monitor`, `run`. `read` and `run` refuse a board with the protocol `uf2`. The crate enables the feature `espressif-stub` of the facade. `flash` writes through a drive (`--volume DIRECTORY`, or a manifest whose boards all have the protocol `uf2`; `src/volume.rs`): with the reset `uf2-touch-1200` and no drive yet, it touches the serial port and waits up to 10 seconds. Its code is the library of the crate (`src/lib.rs`, `main_with`); the binaries `nanoflash` (`src/main.rs`) and `cargo-nanoflash` (`src/bin/cargo-nanoflash.rs`, the Cargo subcommand: it drops a leading `nanoflash` argument) only call it. `run --remote` (the default feature `remote`; `src/remote.rs` and the HTTP client `src/remote/client.rs`) creates a run on a hardware test server with the image, follows its output and resumes it after a cut, forwards its standard input to the run (the lines; with `--raw`, the bytes as they come, or the keys of a terminal that `src/remote/terminal.rs` reads in raw mode, with the query parameter `raw=true`), and cancels the run on a signal or when it cannot follow the output any more. It prints the records of the run. The client uses ureq with the TLS provider `ring` (the crate `rustls` with the feature `ring`, not aws-lc-rs, which needs cmake). `ring` is the only crate that may build C code: the step "Check that no crate builds C code for the target, except ring" of `binaries.yml` fails when another crate depends on `cc`, or when any crate depends on `cmake` or `pkg-config`, for a release target. The same workflow installs the C compiler that `ring` needs (`musl-gcc` for the musl targets, `clang` for aarch64-pc-windows-msvc). |
| `nanoflash-web` (`crates/nanoflash-web`) | The WebAssembly modules of the browser package (`publish = false`): `core` (layouts), one module per backend feature (`espressif`, `samba`, `avr`) that adds `flash` and `detect`, and `uf2` that adds `buildUf2` (no serial transport: a browser cannot write to the drive of a UF2 bootloader, so the page offers the file as a download). |
| `nanoflash-server` (`crates/nanoflash-server`) | The hardware test server, binary `nanoflash-server` (`publish = false`, `release = false` in `release-plz.toml`): axum behind a hyper accept loop (hyper on tokio) that takes an image over HTTP and runs `nanoflash run --json` on one board of its configuration. A run is a resource: `POST /targets/{name}/runs` creates it (the old `POST /targets/{name}/run` answers `410`), and `GET /runs`, `GET /runs/{identifier}`, `GET /runs/{identifier}/output` (`from`, `follow`, a keep-alive empty line every 15 s), `POST /runs/{identifier}/input` and `POST /runs/{identifier}/cancel` use it. The query parameter `raw` of the creation (`true` or `false`) gives the command `--raw`, and the run object shows it. Errors are RFC 9457 problem details. The runs are in a run store in memory (`store.rs`), their images and output files `output.ndjson` in `<state-directory>/runs/<identifier>/` (deleted at start; retention by `run-retention`, by `run-storage-size` with 4096 bytes for each finished run, and by a count of 1024 finished runs; `maximum-output-size` for one run), with one worker task for each target (`worker.rs`) that takes the queued runs, runs them and recovers the board. Its tests start the binary with `tests/fake-nanoflash` as the command, and `tests/nanoflash.rs` (`harness = false`) runs it with the real `nanoflash` in replay mode: that test program is its own command. The contract of its HTTP interface is `openapi.json` (committed; `nanoflash-server openapi` prints it, `tests/openapi.rs` checks that the server serves it, `mise run pages` publishes it at `test-server/openapi.json`): the client `nanoflash run --remote` depends on it. Reference: `docs/src/reference/test-server-api.md`. Guide: `docs/src/how-to/run-a-hardware-test-server.md`. `schemas/stream-records.schema.json` is the JSON Schema of the lines of the output (written by hand, part of the OpenAPI document): `tests/nanoflash.rs` checks it against the records of the real `nanoflash` in replay mode, and `tests/records.rs` checks the file itself. |

The browser package is the npm package `nanoflash` in `web/`: TypeScript (`strict`), ES modules,
no runtime dependency, the `<nanoflash-button>` component in `web/src/button.ts`, `buildUf2` and
`downloadUf2` in `web/src/uf2.ts`, a demo in `web/demo`, the flasher page in `web/flasher` (outside
the package), and Node tests over a mocked Web Serial port in `web/test`. `mise run web-wasm`
builds the modules into `web/src/wasm`.
`mise run pages` assembles the site in `target/pages`: the mdBook guide of `docs/` (`mise run docs`)
at the root, with `sitemap.xml` and `robots.txt`, and the flasher page in `flasher/`
(`pages-serve` serves it at `http://localhost:8000/`, the page at `/flasher/`). `docs/theme/head.hbs`
adds the search-engine tags of the guide (the social preview image is `docs/src/images/social-preview.png`). `docs/site.mjs` writes the canonical address and the description of each page, the script that sends old flasher links from the root page to `flasher/`, and the sitemap.
`.github/workflows/pages.yml` deploys the site to GitHub Pages after each push to `main` that
changes the guide, the web package, the library or the WebAssembly crate. The
repository must use "GitHub Actions" as the source of GitHub Pages; see
`docs/src/how-to/release-and-publish.md`.

The example firmware `examples/nano33ble` is a standalone package (its own `[workspace]`,
`Cargo.lock` and target) for `thumbv7em-none-eabihf`. It shows the board in
`[package.metadata.nanoflash]`, the `build` feature writing a whole `memory.x`, and `cargo run` with
the runner `nanoflash run`. `mise run example` (and the CI job `example`) builds it without
`--locked` (its lockfile records the version of the path dependency `nanoflash`, which a release
raises) and checks with `layout check --image` that its ELF file fits the `application`
partition. It has no `memory.x`: `Build::generate` refuses one when the build script runs, and
the linker refuses one at every link (`nanoflash_memory_guard.x`). The `example` task checks the
second refusal. It builds `nanoflash-cli` from the source, not from a release.

Modules of the library (the crate of each one is in the table above):

| Module | Role |
| --- | --- |
| `layout`, `table`, `quantity` | Layout files, their resolution and report, the table writers. |
| `manifest` | Board manifests (TOML, JSON) and esp-web-tools manifests (`json`). |
| `transport` | The `SerialPort`, `PortProvider`, `UsbDevice` and `UsbProvider` traits, `DeviceFilter`, transport errors. |
| `backend`, `error` | The `Backend` trait (`connect`, `erase`, `write`, `verify`, `read` into a `ReadSink`, `reset_to_application`), progress events, the errors and their class (`flash`). AVR, SAM-BA (SAMD21) and Espressif read; the SAM-BA backend of the nRF52840 refuses with `ReadNotSupported`, and so does the Espressif backend of a chip in secure download mode. `flash::read` refuses before it connects when the manifest already tells (the nRF52840). |
| `flash` | Board selection, image preparation and checks (Intel HEX images decoded for every protocol, ELF images decoded into flat segments, or built into Espressif application images by the image source (`elf`)), the flash, read and detect orchestration, `image_build` (`flash`). |
| `espressif` | The ROM loader backend: SLIP, commands, chip table, resets, writes, reads with `READ_FLASH_SLOW` (64 bytes for each command, whole words, chunks of 64 KiB checked with `SPI_FLASH_MD5` and read again up to 3 times), and the loading of a flasher stub into RAM (`espressif`; the stubs themselves with `espressif-stub`). The read uses the stub by default (`espressif-stub`); `no_stub` keeps the ROM read. |
| `touch` | The 1200-baud touch that SAM-BA and AVR109 share, and the bootloader device to wait for after it (`samba`, `avr` or `uf2`; in `nanoflash-backend`, not re-exported; with `uf2`, `nanoflash::flash` re-exports `touch_for_volume` and `VOLUME_TIMEOUT_AFTER_TOUCH`: the touch of `uf2-touch-1200`, which opens no port after it). |
| `samba` | The SAM-BA backend of Arduino's bootloaders (Nano 33 BLE, SAMD21 boards): the ASCII commands with Arduino's `X`, `Y` and `Z`, the chip families, writes and CRC-16 checks (`samba`). |
| `avr` | The AVR backend of Arduino's boards: the chip table, the commands of the STK500v1 (Optiboot, ATmegaBOOT), STK500v2 (Mega 2560) and AVR109 (Caterina) bootloaders, page writes and read-back checks, and the Mega 2560's erase order (`avr`). |
| `native` | The host serial port over `serialport` (`native`, needs `std`). |
| `native_usb` | The host USB transport over `nusb` (`native-usb`, needs `std`). |
| `web` | The serial port of the browser over Web Serial, and the provider that finds a device again among the granted ports (`web`, `no_std`, through `wasm-bindgen` and `js-sys`, without `web-sys`). |
| `testing` | Transcript replay and recording for serial and USB sessions, `MemorySource` (`testing`). |
| `build` | Constants and linker regions for a firmware's `build.rs`, from a layout file or from the board of the package, and a whole `memory.x` (`build`, needs `std`). |
| `cargo` | The board that `[package.metadata.nanoflash]` of a `Cargo.toml` names: finding the package from the Cargo variables or the working directory, reading the metadata, the layout of a board manifest (`cargo`, needs `std`). |

Releases: release-plz (`release.yml`, git-only mode) creates the tags `vX.Y.Z` and
`nanoflash-cli-vX.Y.Z` and their GitHub releases. The crates of the library have one version
(`version_group = "nanoflash"` in `release-plz.toml`); the crates behind the facade get no tag, no
GitHub release and no changelog of their own, and the facade has no semver check
(`cargo-semver-checks` does not follow re-exports from other crates; `crates/nanoflash/tests/api.rs`
guards its paths per feature). These crates find their last release from the tag of `nanoflash`
(`git_tag_name = "v{{ version }}"`; see `docs/src/how-to/release-and-publish.md`, "The crates of
the library"). For the command, `release.yml` calls
`binaries.yml`, which builds `nanoflash-<target>.tar.gz` (`.zip` on Windows) for six targets with
a checksum and a build provenance attestation, and one SBOM per target. `binaries.yml` also runs
by hand as a dry run. The metadata `[package.metadata.binstall]` in `crates/nanoflash-cli/Cargo.toml`
names these archives, so its `pkg-url` and `bin-dir` must follow every change of their names or of
their directory. `docs/src/how-to/release-and-publish.md` describes the release, and
`docs/src/reference/release-archives.md` the assets. The first also tells how to publish to
crates.io and npm.

Release-plz publishes nothing to a registry. The workflow `publish.yml` publishes a release by
hand: `gh workflow run publish.yml --ref main -f tag=vX.Y.Z` (inputs `tag`, `crates`, `npm`). It
runs only from `main` in the repository of the owner and checks the tag against the version. The
job `crates` runs `cargo publish --workspace --locked` with the secret `CARGO_REGISTRY_TOKEN`. The
job `npm` has no token: npm trusted publishing lets `publish.yml` stage `web/` (with provenance)
and nothing else, and a maintainer approves the staged version on npmjs.com. release-plz does not
change `web/package.json`: after release-plz writes the release pull request, a step of
`release.yml` sets the version of the library in it (and, without the secret
`RELEASE_PLZ_TOKEN`, starts the CI on the branch). The crates
`nanoflash` and `nanoflash-cli` and the npm package `nanoflash` are published since version 0.1.0.

Device sessions are tested by replaying transcripts (`crates/nanoflash/tests/transcripts`; the
transcripts of `nanoflash monitor` and `nanoflash run` are in `crates/nanoflash-cli/tests/transcripts`);
`hardware/qemu/run.sh` flashes Espressif's QEMU and reads the flash back (through the ROM with `--no-stub`, and on the ESP32-C3 through the flasher stub, 260 KiB included), `hardware/samba-emulator/run.sh` flashes and reads
arduino/BOSSA's emulated SAM-BA bootloader with nanoflash and bossac, `hardware/simavr/run.sh`
(`mise run test-simavr`) flashes and reads Optiboot, ATmegaBOOT and the Mega 2560's bootloader
running in simavr (GPL-3.0, fetched into `target/` at test time, never committed) and records
their transcripts, and `docs/src/how-to/run-hardware-tests.md` describes the emulators and the boards in
the loop.

## Invariants

- Licence `MIT OR Apache-2.0` on every crate; authors `Alix ANNERAUD <alix@anneraud.fr>`.
- `crates/nanoflash` and every crate of the library except `nanoflash-native`,
  `nanoflash-native-usb` and `nanoflash-build` are `#![no_std]`. Each of these crates except the
  facade, which only re-exports, has `extern crate alloc`. Only the `build`, `cargo`, `native`
  and `native-usb` features enable `std`. The library must build for `thumbv7em-none-eabihf` and
  `wasm32-unknown-unknown` with every no_std feature.
- The facade only re-exports: no public path or feature of `nanoflash` changes when code moves
  between the crates behind it. Each crate behind it has the version of `nanoflash`, the
  `[workspace.package]` fields, `[lints] workspace = true`, a README and docs.rs metadata, and
  depends on the other crates with `path` and `version`. When another crate of the library needs
  a private item of a module that the facade re-exports, the item becomes public with
  `#[doc(hidden)]`, so that the interface of `nanoflash` does not grow.
- `#![forbid(unsafe_code)]` in every crate, the example firmware `examples/nano33ble` included.
  The `unsafe` that `#[cortex_m_rt::entry]` expands to does not count: the lint ignores code
  that a macro of another crate writes.
- No panics on any input or device answer: checked arithmetic for every offset and size
  (`u64`), no indexing that can fail, no `unwrap` outside tests, fallible allocation for buffers
  sized by the input.
- Every loop that waits on a device is bounded: attempt counts, inactivity timeouts passed to
  `SerialPort::read` (the library has no clock), byte budgets.
- Nothing is erased before every input is checked: images and erase entries are read and checked
  (digest, alignment, overlap, partition, layout and protocol range) before connecting when the
  board is known, and against the flash the chip reports before the first erase.
- What `connect` reports is checked before the first erase too: every image and erase entry
  starts at or after `writable_from` and ends at or before `writable_to` (an AVR bootloader at
  the top of the flash is never written; `--erase-all` stops there), when the bootloader
  `erases_to_end`, every erase entry ends at the end of flash, and the backend's `check_plan`
  accepts the whole flash in the order it is sent (the Mega 2560's erase order).
- On AVR, "erased" means "programmed with `0xFF`": the bootloaders have no usable chip erase.
- No code from BOSSA, avrdude, Optiboot, Caterina, the Arduino bootloaders or simavr is copied:
  they are a behaviour reference or a test tool only (facts, values and command sequences), and
  every file of `crates/nanoflash-avr/src/` that states such facts says so in its first comment. Bootloader images
  and simavr are fetched into `target/` at test time, never committed.
- Public traits with `async fn` carry `#[allow(async_fn_in_trait)]`; no `Send` bound (browser
  APIs are single-threaded).
- Spell words out in identifiers, docs and messages (`device`, `directory`, `configuration`),
  unless an external format forces otherwise.
- Every WebAssembly module of the browser package is at most 256000 bytes once compressed with
  `gzip -9`; `mise run web-size` (and CI) fails above it.
- Never use em or en dashes in any text; use hyphens or commas.
- Conventional commits; no co-author lines.
- Features only add; never gate code on the absence of a feature. `default = []`. The one allowed
  pattern is a refusal when a feature is missing. `Backends::new` does it with arms behind
  `#[cfg(feature = ...)]` and a last arm without a gate that returns `ProtocolNotEnabled` (the arm
  is always there, because `Protocol` is `#[non_exhaustive]`). The ELF images in `prepare` do it
  (`ElfNotEnabled`) with a function that has a `#[cfg(feature = ...)]` body and a
  `#[cfg(not(feature = ...))]` body that returns the error.
- Layouts with `size = "detect"`: fixed offsets ascend in file order (only the last segment
  depends on the flash). Offline outputs (`layout check`, constants, linker regions, `build`,
  `image build` without `--flash-size`) resolve at the minimum, and the constants and linker
  writers refuse any other size (`NotAtMinimum`). Before connecting, inputs are checked at the
  minimum (image sizes included). After `connect`, and before any check against the chip or any
  erase, the layout is resolved again for the reported flash, partition-named images and erase
  entries are placed again, the table is regenerated and every plan check runs again. Anything
  tied to an offset (offset images and erases, Intel HEX, ELF decoded into flat segments, a manifest
  table image) never sits on
  a partition that moves.
- Every error message names the partitions and addresses involved; addresses print as `0x`
  hexadecimal.

## Before pushing

Run `mise run check` (format, clippy, tests, cross builds) and `mise run deny`. `mise run features`
tests each crate of the library alone. After a change to
the `build` or `cargo` features, to `nanoflash-build` or to `examples/nano33ble`, also run
`mise run example`. After a change to the browser package, the `web` feature, a no_std crate of
the library (each one is in a WebAssembly module) or `nanoflash-web`, also run `mise run web`
(builds the modules, checks their size, type-checks the package and runs its Node tests). After a
change to `web/flasher` or `docs/`, also run `mise run pages` (it assembles the site in
`target/pages`).

Releases run in git-only mode: they create tags and GitHub releases, and publish nothing to
crates.io or npm. Only `publish.yml` publishes, by hand, and only from `main`. See
`docs/src/how-to/release-and-publish.md`. No other workflow passes `CARGO_REGISTRY_TOKEN`, and
`publish.yml` passes it to the steps of one job only. The job `npm` of `publish.yml` has
`id-token: write`, which trusted publishing on npm needs, and no secret.

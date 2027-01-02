# Design decisions

This page records what nanoflash aims for, what it leaves out, and the approaches that were
considered. [Prior art and licences](prior-art.md) has the survey of existing tools behind these
choices.

## Goals

- One vendor-neutral TOML layout file per board: flash size and named partitions with a role.
  nanoflash resolves offsets, checks them, reports headroom and writes the table of each family.
- One vendor-neutral board manifest: protocol, chip, layout, images, reset sequence, digests. The
  esp-web-tools manifest is accepted as it is.
- One asynchronous code path for every backend, running natively and in WebAssembly over a
  transport trait.
- Backends, in order: Espressif ROM loader, SAM-BA (with the Arduino dialect of bossac), the
  STK500v1, STK500v2 and AVR109 bootloaders of Arduino's AVR boards, USB DFU,
  PICOBOOT for the RP2040 and the RP2350 and the serial bootloader of the STM32 (all three done, in
  the command and in the browser, checked against a simulator only), then CMSIS-DAP (in the command only) and Nordic serial DFU. UF2 bootloaders are a copy step, not a backend.
- Binary, Intel HEX and ELF images for every backend.
- A `build` feature, so that the `build.rs` of a firmware reads the same layout file: one source of
  truth.
- A command line for CI: clear errors, `--json`, no prompts.

## Non-goals

- Building firmware, or vendor image formats beyond what flashing needs.
- Signing, encryption and secure boot provisioning. Verification is a hook of the caller.
- A debugger.
- Browsers without the transport that a board needs (Safari has neither, Firefox has no WebUSB). The
  command line is the alternative.

## Anti-goals

These would make nanoflash a failure even if it worked:

- Two engines per protocol (one native, one in the browser) that drift apart.
- A WebAssembly bundle that ships every backend to flash one board.
- Code ported from a copyleft implementation (esptool is GPL-2.0-or-later).
- Interactive prompts or ambiguous output in CI.

## Constraints

- Stable Rust, edition 2024. The library is `no_std` with `alloc`.
- Two minimum supported Rust versions. The library crates need Rust 1.88 (`rust-version` in
  `[workspace.package]`). The floor is `sha2` 0.11, the newest release, which needs 1.88. The
  command `nanoflash-cli` needs Rust 1.95, because `espflash` 4.7 needs it. The packages that are
  not published (`nanoflash-server`, `nanoflash-web`, `nanoflash-usb-gadget` and the example
  firmware) declare 1.95 too, so that one toolchain builds all of them. The minimum follows the
  newest releases of the dependencies. The project does not pin an old release of a dependency to
  reach a lower minimum. `.cargo/config.toml` sets `incompatible-rust-versions` to `allow`, so
  that `cargo update` selects the newest release even when it needs more than the declared
  version. `mise run msrv` updates the lockfiles of the workspace and of the example firmware to
  the newest releases, builds with both versions and restores the lockfiles at the end, so a
  dependency update that needs a newer Rust makes it fail.
- Licence MIT OR Apache-2.0 for every crate. No code is ported from implementations under other
  licences. They serve as behaviour references only.
- Identifiers, documentation and messages spell words out (`device`, `directory`,
  `configuration`) unless an external API forces otherwise.
- Conventional commits. The tooling is the same as in the author's other crates: mise, mbx
  (mr-boxington), release-plz, cargo-deny, codecov, a pull request title check and the nanobom SBOM
  upload.
- Web Serial exists in Chromium-based browsers and in Firefox 151 or later. WebUSB exists in
  Chromium-based browsers only.
- Futures are not `Send`: browser APIs are single-threaded, so every trait is designed for a
  single-threaded executor.
- The library never panics on an input or a device answer, bounds every wait on a device, and
  forbids `unsafe` code. [Invariants](../reference/library.md#invariants) lists these rules.
- Distribution channels: git tags and GitHub releases first (archives of the command, with a
  checksum, a software bill of materials and a build provenance attestation for each target, see
  [Release archives](../reference/release-archives.md)), then crates.io and npm. release-plz publishes nothing to a registry. The workflow `publish.yml`
  publishes a release to crates.io by hand, after the hardware check. It only stages the npm
  package, through npm trusted publishing with no token, and a maintainer approves the staged
  version with two-factor authentication. The crates and the npm package are published since
  version 0.1.0. The archives hold every binary of `nanoflash-cli` and have
  no version in their names, so one URL always gives the latest command. `cargo binstall` reads
  `[package.metadata.binstall]` of `nanoflash-cli` and downloads the same archives. The macOS binaries are not signed. There is no container image.

## Approaches considered

For the backends, the choice was between reusing existing tools and writing new code.

| Approach | Trade-off | Outcome |
| --- | --- | --- |
| **A. Reuse protocol libraries where they run asynchronously over our transport; write the missing loop** | One engine per protocol on both platforms; some code of our own (Espressif loop, SAM-BA, AVR) | **Chosen** |
| B. Wrap the existing tool per platform (espflash natively, esptool-js in the browser; bossac natively) | Least code, but two engines per protocol, tests cover only one, no SAM-BA in the browser | Rejected (anti-goal) |
| B'. For SAM-BA, BOSSA everywhere (`cxx` natively, BOSSA compiled to WebAssembly with Chromium's JSPI in the browser) | Reuses BOSSA, but needs a C++ toolchain, a second WebAssembly module with JavaScript glue, and makes the crate BSD-3-Clause | Rejected in favour of our own code |
| C. Make the upstream tools asynchronous first (espflash, probe-rs), then build on them | Best for the ecosystem, but blocked on the major-version decisions of their maintainers | Deferred for espflash. Closed for probe-rs, see below |

For each backend, the choice favours the smallest codebase, simplicity and portability.
Dependencies count as code: they weigh on the WebAssembly bundle and on `no_std`.

| Backend or writer | Reused | Ours |
| --- | --- | --- |
| Espressif ROM loader | `miniz_oxide` (compression), `md-5` | SLIP framing, commands, a chip table of about 40 lines copied from `espflash` (MIT OR Apache-2.0, attributed), the asynchronous loop, reset sequences, orchestration. Writes and erases use no flasher stub: the ROM already supports compressed writes and MD5. Reads use the stub (feature `espressif-stub`, loaded into RAM) because the ROM read (`READ_FLASH_SLOW`) is slow; `--no-stub` and the chips without a stub keep the ROM read. The ESP32 is written uncompressed: its ROM programs a whole 32 KiB inflate window after every compressed image (seen in Espressif's QEMU). |
| SAM-BA | none usable in the browser | Our own code, written from the protocol (Microchip's SAM-BA documentation, observed bootloader behaviour). BOSSA (BSD-3-Clause) is a behaviour reference only. No code is ported. |
| STK500v1, STK500v2, AVR109, JTAG2UPDI | none: no crate is `no_std`, asynchronous over our transport and permissively licensed | Our own code, written from Atmel's application notes AVR061, AVR068 and AVR109 and from observing the bootloaders. avrdude, the jtag2updi firmware, Optiboot, ATmegaBOOT, the wiring bootloader and Caterina (GPL) are behaviour references only. No code is ported. |
| Intel HEX | `ihex` as a test-only dependency, to read the fixture back | A decoder of about 300 lines: `ihex` needs `std`. |
| Espressif partition table | `md-5` | About 100 lines: 32-byte entries and the MD5 row. `esp-idf-part` (needs `std`, `regex`, `deku`) is a test-only dependency that reads the output back. |
| MBR | `mbrman` (optional, feature `table-mbr`): the header and entry structures and the byte layout of the 512-byte record | About 130 lines: the choice of the entries, the checks and the CHS and LBA values. A test reads the output back with `mbrman`. |
| STM32 serial bootloader | none: no maintained `no_std` crate over an asynchronous serial trait fits | The commands, the chip table and the backend in `nanoflash-stm32-serial`, written from AN3155, AN2606 and the reference manuals. stm32flash (GPL-2.0-or-later) and stm32loader (GPL-3.0) are behaviour references only. |
| USB DFU | `dfu-core` as a test-only reference, not at run time (see "USB devices" below) | The DFU 1.1 and DfuSe engine in its own `no_std` crate, over the USB transport traits. |
| PICOBOOT | none: the crates on crates.io need `std` or libusb (see "PICOBOOT" below) | The commands, the recovery after an error and the backend in `nanoflash-picoboot`, over the USB transport traits. The boot ROMs of the RP2040 and of the RP2350 and picotool (BSD-3-Clause) are behaviour references only. |
| UF2 | none: `uftwo` is MPL-2.0, its writer needs `std` and its functions can panic; `uf2_block` has one release, from 2020. `uf2-decode` is a test-only dependency that reads our files back. | Encoder, decoder, family table, `INFO_UF2.TXT` reader and drive traits in `nanoflash-uf2`. TinyUF2, the Adafruit nRF52 bootloader and the Pico SDK are behaviour references only. |
| CMSIS-DAP (later) | `probe-rs` natively; none in the browser | Glue in the command. |

Two small tasks use a crate instead of code of our own. `thiserror` (without `std`) writes the
`Display` and `Error` implementations of the error types of the library. `percent-encoding` encodes
the path and the query of the requests of `run --remote`.

Three choices of the STM32 serial backend are not obvious:

- **No mass erase.** It would erase the partitions that the layout keeps. The backend erases pages.
- **No change of the protections.** To remove the read protection erases the whole flash, and a
  protection is a choice of the owner of the board. STM32CubeProgrammer does it.
- **`Go` to start the application.** A serial adapter has no standard way to reset the chip or to
  set BOOT0, and `Go` needs neither. The next reset still follows BOOT0.

`espflash` as a dependency was considered: it builds for WebAssembly without its serial feature.
But it would bring `regex`, `deku`, `object` and `esp-idf-part` into the bundle for about 40 lines
of constants, so the constants are copied instead.

The command line is the exception, for one task only. It uses `image_format` of `espflash` 4.7
(without its serial port code) to build the ESP-IDF application image of an ELF file
(`crates/nanoflash-cli/src/espressif_image.rs`). The library and the WebAssembly modules do not
depend on `espflash`. The command line writes a temporary partition table with `esp-idf-part` and
passes its path to `espflash`, which takes it as a file. With no bootloader path, `espflash` reads
the header of its bundled bootloader for the flash mode and frequency of the application header.
The command line therefore links all the bundled bootloaders, about 750 KB. nanoflash never writes
them to a device.

CMSIS-DAP is planned for the command only, through the `probe-rs` crate. On 2026-11-30 the browser
route through probe-rs was judged a dead end: its WebAssembly build is several MB, over the limit
of 256000 bytes of a module, and upstream did not take the proposed changes. DAPjs in the browser
would be a second engine next to probe-rs, which is an anti-goal.

## Transports

The original brief asked for one transport trait with USB control requests too. Serial ports and
raw USB devices stay apart: no device is both, and a serial backend needs no control request. A
`PortProvider` was added because the touch reset makes the bootloader appear as a new device.
Timeouts are part of `read`, so `no_std` backends need no timer of their own.

### USB devices

USB devices get a second family of traits in `nanoflash-layout::transport`: `UsbDevice` and
`UsbProvider`. The traits are additive. No existing path changes.

- The traits carry control transfers: `control_in`, `control_out`, the selection of an interface
  and its alternate setting, a bus reset, `sleep` and the identity. DFU needs nothing else.
- Bulk transfers (`bulk_in`, `bulk_out`, `clear_halt`) came later, for PICOBOOT. They have default
  implementations that fail, so that a transport written before them still compiles. The backend
  finds the addresses of the endpoints in the configuration descriptor, as it finds the
  interfaces. One transfer holds at most 65536 bytes (`check_bulk_length`), and every transport
  refuses a longer one with the same error. The native transport cancels a transfer that does not
  end within its timeout. WebUSB cannot cancel a transfer: the transfer stays pending, and a bulk
  IN transfer that stays pending takes the next data of its endpoint. `has_pending_transfer` tells
  the backend, which then does not try the command again.
- A stalled request is the variant `TransportError::Stall`. A backend can then tell a stall from
  another failure, which a message inside `TransportError::Io` does not allow.
- The backend reads the descriptors itself with standard `GET_DESCRIPTOR` requests. WebUSB does
  not expose the class-specific descriptors, so the browser needs this path anyway. One code path
  serves both platforms, and the descriptor reads appear in the transcripts.
- A USB filter is a device filter and an optional interface class, with an optional subclass and
  protocol. A vendor has devices of several kinds (an ST-Link and the DFU mode of an STM32 chip),
  so a provider checks the interfaces of each candidate and goes on to the next one when they do
  not match. The protocol tells the runtime interface of DFU from its mode interface, which stay
  listed with one identity for a short time after a detach. The three new types are
  `#[non_exhaustive]` with constructors, so that a later field is an addition. `DeviceFilter`
  stays as it is, because serial users build it with a struct literal.
- Every transfer has a timeout argument, as `SerialPort::read` has. The library has no clock.
- A bus reset is not possible on Windows: `nusb` does not support it under WinUSB. A backend
  must not rely on `reset`. A DFU detach for a device without `bitWillDetach` needs a reset, so on
  Windows the backend asks the user to unplug the board and plug it in again. It never loops.
- Natively, `nanoflash-native-usb` implements the traits over `nusb` (Apache-2.0 OR MIT, no C
  code, no system library). `rusb` needs libusb, whose licence (LGPL-2.1) and C build would
  complicate the release archives. `nusb` is also asynchronous.
- In the browser, `nanoflash-web-usb` implements the traits over WebUSB with hand-written
  bindings, as `nanoflash-web-serial` does for Web Serial. The WebUSB backend of `nusb` is not
  used: it needs `web-sys`, `std` and the compiler flag `--cfg=web_sys_unstable_apis`.
- WebUSB has no timeout for a transfer and no way to cancel one. The transport races each
  promise against a timer. After a timeout the transfer stays pending in the browser, and the
  transport reports an `Io` error. The device still gets that transfer, and later transfers wait
  behind it on the control endpoint. The DFU engine stops at the first timeout.
- A WebUSB provider finds a device again among the devices that the page was granted
  (`navigator.usb.getDevices()`), because a page cannot open a device that the user did not
  choose. A device that appears with another vendor or product identifier (the DFU mode of an
  STM32 chip) is a new device for the browser. The provider then reports `NotGranted`, and the
  page asks the user to choose the device in a click. Chromium keeps a permission only for a
  device that has a serial number: a device without one loses its permission when it
  enumerates again, even with the same identity.
- A WebUSB transport claims the interface of a request lazily. WebUSB refuses a class request to
  an interface that the page has not claimed, and `DFU_DETACH` goes out before the engine selects
  an interface. The transport claims the interface of such a request first.
- The browser package has one WebAssembly module `dfu` for both DFU 1.1 and DfuSe, a separate
  module `picoboot`, and a separate module `flip`, and no browser `read`: the first need is to
  flash, and the modules stay below the size limit. The modules take a `USBDevice`, where the
  serial modules take a `SerialPort`. The module `dfu` has about 200 bytes left under the limit of
  256000 bytes (compressed with `gzip -9`), so a browser `read` needs size work or a module of its
  own first.
- `Prepared` carries the USB filters (`usbFilters`, `usbBootloaderFilters`) next to the serial
  filters, because a page must call `requestDevice` before its first `await`. A manifest with
  serial boards and USB boards needs a `boardIdentifier`, a port or a device (`transport-required`),
  because the page cannot ask for the right kind of device without it. `<nanoflash-button>` has
  none of the three, so it refuses such a manifest when it loads.
- DfuSe gives no chip identifier. `detect` reports the chip `stm32` and the flash size of the
  layout string, and a flash trusts the chip of the manifest. The documentation says so, and the
  code does not guess a chip from a memory size.
- USB transcripts have their own format in `nanoflash-testing`. A serial transcript is a stream of
  bytes. A USB transcript is a list of transfers. The `Event` enum of the serial format is not
  extended.

### DFU and UF2

- The DFU engine is our own code, in its own `no_std` crate. `dfu-core` cannot be the engine at
  run time. Its asynchronous mode needs `std` and `Send` futures. Its waits have no bound. Its
  DfuSe parser needs `std`, can panic on a device answer and allocates without limit. It has no
  upload, no leave command and no abort. `dfu-core` is a test-only reference: a test drives a
  simulated device through it and compares the result.
- The DFU engine erases the last page of an image whole, because a DfuSe device erases by page. An
  image of one partition can therefore erase the start of the next partition, when both are in the
  same page. On the STM32F411, the sector of 128 KiB at 0x20000 holds the end of an `application`
  partition of 0x20000 + 64 KiB and the start of a `storage` partition at 0x30000. The engine
  refuses an image that shares a page with another image (`check_plan`), and it cannot see the
  partitions that have no image. The orchestration of `flash_usb` checks this after `connect`: it
  asks the backend for the page that it erases for the last byte of each image (`erased_page_at`),
  and refuses a layout in which a partition starts at or after the end of the image and before the
  end of that page, because writing the image erases that start. The error names both partitions,
  the page and its addresses, and nothing is erased before it. A partition that starts at the end
  of the page is safe. The check is a private trait of `nanoflash-flash` (`Session`), not a method
  of `Backend`: only DFU has pages that the host cannot choose, and `Backend` stays as it is.
  `--erase-all` skips the check, because it erases every writable page.
- `detect_usb` resets a device into its application only when it detached the application to
  identify it. A board that the user put in the DFU mode (the button BOOT0) stays there. When
  `connect` detached an application and then cannot use the device (for example, the layout has no
  flash at its `base-address`), it tries once to start the application again, and the failure of
  that attempt is a message.
- UF2 stays outside the `Backend` trait, as the section "UF2 is an image format and a copy step"
  below says.

### PICOBOOT

- The engine is our own code, in the `no_std` crate `nanoflash-picoboot`. `picoboot-rs` 0.3 needs
  `rusb`, and so libusb, a C library. `picoboot` 0.4 with `picoboot-nusb` 0.1 has no C code, but it
  needs `std`, its transport waits with blocking calls, and it detaches kernel drivers. A browser
  cannot run it, and a second engine for the browser is an anti-goal.
- PICOBOOT is a backend of the `Backend` trait, and the drive of BOOTSEL mode is not used. PICOBOOT
  has an erase, a write, a read and a start of the application, so nanoflash can verify what it
  wrote. The drive has none of these.
- One backend for the RP2040 and the RP2350: the erase, the write and the read are the same commands.
  The version of the boot ROM tells the chip. The RP2040 has no `GET_INFO` and no `REBOOT2`: the
  backend reports no identifier for it, and starts its application with `REBOOT`.
- The boot ROM of the RP2040 takes every flash address below its RAM, but the flash commands that it
  sends have 24 bits of address. An erase or a write after 16 MiB does not reach its address, and
  the boot ROM says that it is good. The backend stops at 16 MiB.
- The boot ROM of the RP2040 ends a refused erase as if it were good. The backend checks the sectors
  and the addresses before the command, and reads the sectors back after it. The check of the images
  is not enough: `--erase-all` and an erase entry also erase sectors that no image writes.
- The protocol `uf2` stays for the RP2040. The drive needs no driver on Windows, and an application
  can start it with a 1200-baud touch.
- The engine sends `EXIT_XIP` before the first command and after each reset of the interface. The
  datasheet says that this command does nothing on the RP2350. In the source of both boot ROMs it
  connects the flash again and ends an abort of the flash. The configuration of the device sets this
  abort, and so does `INTERFACE_RESET` while a command is in progress. Until it ends, an erase and a
  write do nothing or a part of their work and end with `PICOBOOT_OK`, and a read gives zeros.
- The engine reads the version of the boot ROM before it takes the exclusive access. This access
  makes the drive of the board refuse each write until a release or a reset of the interface, and
  closing the device does neither. A device that nanoflash does not know keeps its drive.
  `detect_picoboot` releases the access at the end.
- The boot ROM does not tell the size of the flash, and the backend reports none. It does not guess
  one: a wrong size would pass the checks. The layout gives it. On the RP2350, `GET_INFO` tells
  `FLASH_DEVINFO`, the limit of the addresses, which is 16 MiB when nobody wrote it in the OTP memory. The backend reports
  it as `writable_to`, because as a size it would make a `detect` layout grow to 16 MiB.
- Before the first erase the backend compares the flash with itself, to find a chip that is smaller
  than the plan. It compares 16 sectors at a distance of each power of two. A repeat counts only when
  the same 16 sectors also repeat at each larger power of two up to 16 MiB, so that two slots with
  the same image are not one. Sectors of one repeated byte are no evidence.
- After a good write to an RP2350, the engine sends `REBOOT2` with the type `FLASH_UPDATE` and the lowest address
  that it wrote, as the drive of the boot ROM does. With the type `NORMAL`, a chip with two slots
  could start the old one. The address of no slot gives a normal start. After an error, or when
  nothing was written, the type is `NORMAL`.
- A command that fails halts both endpoints. The engine reads the status of the command, clears the
  halts, resets the interface, sends `EXIT_XIP` and takes the exclusive access again. It tries a
  command again, at most 3 times in all, only when the status does not tell a failure. Each command
  that it repeats gives the same result when it runs twice. A browser cannot cancel a transfer that
  passed its timeout, and that transfer would take the end of the next try: the engine then stops at
  the first timeout. `REBOOT` and `REBOOT2` are sent once.
- The transports send no `SET_INTERFACE` for an interface that has one alternate setting. USB 2.0
  (9.4.10) allows a device to stall this request, and the boot ROM of the RP2350 does. Linux ignores
  the stall, and other hosts can report it.
- `detect_usb` knows the boot ROM by its USB identity. The OTP memory can change this identity, so
  `detect_picoboot` takes any device and finds the interface by its class (`0xFF`, subclass 0,
  protocol 0).
- The error `not-usb-protocol` exists only with the features `dfu`, `picoboot` and `flip`, so
  that the other WebAssembly modules do not grow.
- A UF2 file for the RP2350 names an architecture. nanoflash cannot tell which one the chip runs, so
  it takes a file with one image family and refuses a file with several. It also refuses a file with
  an image and blocks of the family data: the reader takes one family, and the data would be lost.

In the browser, a device that comes back under another USB identity is reachable without a user
gesture only if permission was granted earlier. The web component asks for the application and
bootloader identities of the board in one `requestPort` filter list. When the bootloader device was
never granted, it shows a second button ("Select the board in bootloader mode") instead of failing.

The facade dispatches over an enum of the enabled backends, because `async fn` in traits is not
object-safe.

## Roles and table writers

The roles are `bootloader`, `partition-table`, `firmware`, `update`, `storage`, `crash-record` and
`custom`. `partition-table` was added to the roles of the brief, because table writers need to know
where their table goes. Per-family attributes live in a table named after the family and override
what the role implies.

A GPT writer (protective MBR, primary and backup GPT, with `gpt_disk_types`, type GUIDs from
attributes and deterministic GUIDs from a seed for reproducible images) comes later. So does a
`FileSystemImageWriter` trait that builds a FAT (`fatfs`) or LittleFS (`littlefs2`, native only)
image of a given size from a list of files. Nothing depends on it: a manifest image may target a
`storage` partition with an image that the caller supplies, which is checked to fit.

## The monitor is not in the library

`nanoflash monitor` is in `nanoflash-cli` and not in the library, because it needs a clock, a
terminal and threads, and it must not reach the WebAssembly modules. [The serial monitor and
defmt](monitor.md) explains how it works.

## Sessions: a clock and a regular expression engine

A scripted session sends text and waits for a pattern with a time limit. This needs two things
that the library did not have.

**A clock.** The library has no clock: `SerialPort::read` takes a time limit for one read, and the
backends count reads. A limit for a wait for a pattern is different. A device can send text that
does not match, so every read returns data at once, and the number of reads says nothing about the
time. The session needs the time that passed. The choices were:

- A method `now` on `SerialPort`. Rejected: every port, replay port and recording port would have
  to implement it, and a port is not the owner of the time.
- A time source in the crates, such as `std::time::Instant` or the `web-time` crate. Rejected: the
  library is `no_std`, and the browser has its own clock.
- A small trait `Clock` in `nanoflash::transport`, which the caller gives. Chosen. The host has
  `SystemClock`, the browser has `BrowserClock` (`performance.now()`, through `js-sys`, with no
  `web-sys`), and the tests have `VirtualClock`. The virtual clock moves only when the fake device
  waits, so the tests of time limits and quiet times are fast and do not depend on the speed of
  the machine. A session stops with `ClockStopped` when a port returns no data 1000 times while
  the clock does not move, so a wrong pair of port and clock cannot make a wait endless.

**A regular expression engine.** The brief was to reuse a reliable crate. The crate `regex-lite`
is the smallest, but its version 0.1.9 has a compile error without `std` (`'std' is currently a
required feature`). The crate `regex-automata` builds without `std`, builds no C code, and its
`meta` engine is the engine of the `regex` crate. The session enables `alloc`, `syntax`, `meta`,
the Pike VM, the bounded backtracker and the lazy DFA, and no Unicode feature. The lazy DFA keeps
the search of a buffer of 64 KiB fast when a device sends a lot of text. Without the Unicode
tables the classes are ASCII classes, which suit prompts and logs, and the pattern matches bytes,
so text that is not UTF-8 cannot make a search fail.

**The module of the browser.** The session is the module `session` of the browser package. It has a
crate of its own, `nanoflash-web-session`, and not a feature of `nanoflash-web`. The modules of
`nanoflash-web` all export the layout functions. The first try, `session` as a feature of that
crate, gave a module of 286171 bytes once compressed, over the budget of 256000 bytes. The module
of the new crate has no layout code and is 186066 bytes. A page that does not use a session does
not load it.

The page calls one method at a time on the object of the module, because a method that waits holds
the object. The class `Session` of the package queues the calls, so that a page can call
`send`, `expect` and `send` again without waiting, and the calls run in the order made. A call that
fails does not stop the calls after it.

**Where the session code is.** `Session` is generic over `SerialPort` and `Clock` and works in the
browser and on the host. The monitor of the command already owns the port and its loop, so the
command cannot hand the port to a `Session`. The rules of a match are in `Receiver`, a type that
does no input or output and reads no clock. `Session` and the command both use it, so the rules of
`expect` and of the quiet helper are the same in the library and in `nanoflash run --expect`.

### Scripted sessions in the command

`nanoflash monitor --expect <file>` and `nanoflash run --expect <file>` run a script. The choices
were these.

- **In the monitor loop, not in a new command.** The monitor already owns the port, the reconnect
  after a device left, the end conditions, the JSON records and the replay of transcripts. A
  `session` command would copy all of it. `run` needs the script after the flash, which only the
  monitor of `run` knows.
- **A small line format, not TOML or JSON.** A script is mostly texts with escapes (`"root\r"`) and
  regular expressions (`'login: $'`). A line format with single quotes without escapes and double
  quotes with escapes needs no second level of quoting. The parser reads the whole file before a
  device is touched, and names the line of every error.
- **The state machine has no input, output or clock.** `Driver` gets the bytes and the time and
  answers `Wait`, `Send`, `Passed` or `TimedOut`. The monitor loop does the input and output. The
  tests of the parser and of the driver need no device, and the quiet time is tested at the
  millisecond. The driver uses `Receiver` of `nanoflash::session`, so the command and the library
  have one set of rules for a match, a stale prompt and the bound of the buffer.
- **The exit code 5 is reused.** A step that does not finish means that the device did not do what
  the run waited for, as when an `--until` text does not appear. A new code would make every CI job
  that reads the codes learn a new case with the same meaning. The result record tells the step.
- **The keyboard is off.** A key from the keyboard between two steps could reach the device in the
  middle of a prompt. With `--expect` the console reads no standard input, and a signal still stops
  the run (exit code 6).
- **`--fail-on` wins.** A line with a `--fail-on` text ends the run before the script reads the
  text. A script cannot hide a failure text from the run.
- **The record `sent` has the step and a number, not the bytes.** A script can hold a password, and
  the output of a CI job is kept. The number still tells the length of a password. The result record shows the received text instead, at most 512 bytes, because
  that text is what a person needs to see why a step did not finish.
- **An answer needs an empty read.** The host can be busy between two reads, for example while its
  output is blocked. The time that passes then is not a silence of the device. So an `answer` step
  sends only after a read that returned no data.
- **A reconnect keeps the step and its time limit.** A board that resets again and again must not
  keep a step running for ever, so the limit counts from the start of the step. The text of the old
  connection is discarded, because its prompt is gone.
- **Replay time.** A replayed session has no clock. Each read that returns no data counts as 20 ms,
  for the time limits of the steps and for `--timeout`, so a transcript that holds `! timeout`
  lines tests a quiet time exactly and the tests do not depend on the speed of the machine.

## Roadmap

The work came in stacked deliverables, one pull request each:

1. The design, the prior art report, the licence files.
2. Workspace and tooling; the layout model, resolution, checks, manifest model and traits; the
   Espressif, MBR and `linker` writers; the `build` feature; `layout check` and `layout write`.
3. Transports (native and web); the Espressif backend; `flash`, `detect` and `image build`; the npm
   package and web component for Espressif.
4. The SAM-BA backend for the Arduino Nano 33 BLE. Arduino's SAMD bootloaders speak the same
   dialect (`X`, `Y`, `Z`), so their family data came along, tested against transcripts only.
5. The AVR backend (STK500v1, STK500v2, AVR109) for the Arduino Uno, Nano, Mega 2560 and Leonardo,
   with Intel HEX images for every protocol and an `avr` WebAssembly module, tested against
   transcripts and simavr.
6. The Rust toolchain: ELF images, `nanoflash monitor`, `nanoflash run`, the board in
   `[package.metadata.nanoflash]`, `cargo nanoflash`, the `build` feature writing a whole
   `memory.x`, and the example firmware `examples/nano33ble`.
7. Release binaries: release-plz in git-only mode, and the archives, checksums, SBOMs and provenance
   of the command on its GitHub release. Tested by dry runs of `binaries.yml`. The first real
   release has not happened yet.

Next, in this order unless the order changes: the GPT writer and file system images, CMSIS-DAP,
Nordic serial DFU. USB DFU and PICOBOOT are done in the library, the command and the browser
(WebUSB), and checked against a simulator only. FLIP is done in the library, the command and the
browser, tested on a Mega 2560 Rev3 board through the command and in a Chromium-based browser,
and against hardware transcripts through a mocked WebUSB device. UF2 is done in the library and
the command. In the browser it
builds a file for a download. Writing it through the File System Access API (the user picks the
drive once) needs tests on hardware first.

### UF2 is an image format and a copy step

UF2 is outside the `Backend` trait. A UF2 bootloader restarts after the last block of one file,
so a second `write` finds no drive, `verify` has nothing to read and there is no erase. A backend
would have to hold the segments in `write` and copy them in `reset_to_application`, after a
`verify` that does nothing. That hides the real sequence from the report. nanoflash has instead the
image format (`nanoflash-uf2`: encoder, decoder, family table, `INFO_UF2.TXT` reader) and one
function, `flash_uf2`, that checks everything, builds the file, decodes it again and compares it
with the plan, and only then writes it. The drive that goes away means that the bootloader took
every block: the report says `accepted`, `verified` is `false`, and a warning tells why. An error
of the write after the drive went away counts as accepted, because Linux reports an input/output
error when a device leaves during the flush.

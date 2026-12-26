# Prior art and licences

What already exists for flashing and partitioning microcontrollers, natively and in the browser,
and what nanoflash reuses, contributes to or writes itself. Surveyed on 2026-11-22; versions and
licences come from crates.io, npm and the projects' repositories on that date.

## Summary

- No Rust or WebAssembly project unifies several bootloader protocols behind one API, and none
  unifies partition layouts across vendors. The closest, probe-rs, only drives debug probes.
- Every web flasher covers one vendor or one protocol (esptool-js, esp-web-tools, webdfu, DAPjs).
- The building blocks exist and are permissively licensed: `espflash` (without its serial port
  layer), `dfu-core`, `nusb` (now with a WebUSB backend), `mbrman`, `gpt_disk_types`,
  `esp-idf-part`, `uf2_block`.
- Some protocols have no reusable Rust implementation: the Espressif ROM loader over an
  asynchronous transport, SAM-BA, and the STK500v1, STK500v2 and AVR109 bootloaders of Arduino's
  AVR boards. nanoflash writes those, using `espflash`, BOSSA and avrdude as references. See
  [Design decisions](design-decisions.md) for the choices that follow from this survey.

## Multi-protocol flashers

| Project | Scope | Licence | Notes |
| --- | --- | --- | --- |
| [probe-rs](https://github.com/probe-rs/probe-rs) 0.32.0 | Debug probes: CMSIS-DAP, ST-Link, J-Link, ESP USB-JTAG, WCH-Link | MIT OR Apache-2.0 | No ROM serial loaders, SAM-BA, DFU or UF2. Synchronous. Its WebAssembly build is several MB, far above the limit of 256000 bytes of a nanoflash module, and the proposed changes for asynchronous probes ([pull request #2958](https://github.com/probe-rs/probe-rs/pull/2958)) were not taken upstream. The CMSIS-DAP layer is not a separate crate. |
| [esptool-js](https://github.com/espressif/esptool-js) 0.7.1 | Espressif ROM loader over Web Serial (and WebUSB for CH34x bridges) | Apache-2.0 | Espressif only. |
| [esp-web-tools](https://github.com/esphome/esp-web-tools) 10.5.2 | Install button and manifest on top of esptool-js | Apache-2.0 | Espressif only. Its manifest format is accepted by nanoflash. |
| [Adafruit WebSerial ESPTool](https://github.com/adafruit/Adafruit_WebSerial_ESPTool) | Espressif over Web Serial | MIT | Espressif only. |
| [webdfu](https://github.com/devanlai/webdfu) | USB DFU over WebUSB | ISC | Unmaintained since 2021. |
| [DAPjs](https://github.com/ARMmbed/dapjs) | CMSIS-DAP over WebUSB | MIT | JavaScript. |
| [Arduino Cloud Agent](https://github.com/arduino/arduino-create-agent) | Native helper that runs bossac, avrdude... for the browser | AGPL-3.0 | Not a web flasher; not reused. |
| [espflash-wasm](https://github.com/georgik/espflash-wasm) | Experiment running espflash in the browser | MIT OR Apache-2.0 | Last change in 2023. |
| [ESP32 Bit Pirate web tools](https://geo-tp.github.io/ESP32-Bit-Pirate/web-tools/) | esptool-js, STM32 AN3155, avrdude in WebAssembly | various | Several separate tools on one page, not one API. |

## Per protocol

### Espressif ROM serial bootloader

- [espflash](https://github.com/esp-rs/espflash) 4.7.0, MIT OR Apache-2.0 (relicensed in
  [#224](https://github.com/esp-rs/espflash/issues/224)). Supports ESP32, C2, C3, C5, C6, C61, H2,
  H21, H4, P4, S2, S3 and S31.
  - Its `Connection` and `Flasher` are synchronous and bound to the concrete `serialport` types;
    they only exist behind the `serialport` feature. There is no custom transport and Web Serial
    is asynchronous only, so they cannot run in the browser.
  - Without that feature the crate still provides the `command` module (encoding of every loader
    command), `target::Chip` (chip detection values, register addresses, write sizes, eFuse
    fields) and the flasher stubs. **We built it for `wasm32-unknown-unknown` with
    `default-features = false`: it compiles.** Its dependencies (`regex`, `deku`, `object`,
    `esp-idf-part`) weigh on the WebAssembly bundle; this is measured before committing to it.
  - [Issue #1091](https://github.com/esp-rs/espflash/issues/1091) asks for user-supplied serial
    ports; the maintainer put it on hold but would consider a contribution for a future major
    version. [PR #834](https://github.com/esp-rs/espflash/pull/834) (no_std with `embedded-io`)
    is open and inactive since 2025-07.
- [esptool](https://github.com/espressif/esptool) 5.6.0 (Python) is **GPL-2.0-or-later**:
  nanoflash does not port from it.
- [esp-flasher-stub](https://github.com/espressif/esp-flasher-stub) is Apache-2.0 OR MIT; the
  stubs can be redistributed.
- The protocol is documented by Espressif:
  [serial protocol](https://docs.espressif.com/projects/esptool/en/latest/esp32/advanced-topics/serial-protocol.html).

**Decision:** write our own asynchronous loader over nanoflash's transport trait: SLIP framing,
commands, reset sequences, orchestration, written from Espressif's protocol documentation with
`espflash` and esptool-js as references. Copy the few chip constants we need (detection values,
about 40 lines) from `espflash` with attribution (MIT OR Apache-2.0) rather than depending on it:
its dependency tree would dominate the WebAssembly bundle for those few lines. Use the ROM loader
for writes (the ROM supports compressed writes and MD5); reads use the flasher stub, which is
much faster than the ROM read. Offer the transport design upstream on #1091 once it has proven
itself.

The `nanoflash` command uses one more part of `espflash` 4.7: `image_format`, to turn an ELF file
into an ESP-IDF application image. That code is large and changes with each chip, and it needs no
transport, so it is reused natively and not rewritten. The library and the browser package do not
use it.

### SAM-BA and the bossac dialect

- [BOSSA](https://github.com/shumatech/BOSSA) 1.9.1 and the active
  [arduino/BOSSA](https://github.com/arduino/BOSSA) fork (1.9.1-arduino6): **BSD-3-Clause**.
  The reference implementation is
  [`Samba.cpp`](https://github.com/arduino/BOSSA/blob/master/src/Samba.cpp): ASCII commands
  `N#`, `V#`, `O/o/W/w/S/R/G`, plus the Arduino extensions advertised as `[Arduino:XYZ...]` in
  the version string: `X` (erase), `Y` (write buffer to flash), `Z` (CRC), `I` (identify chip),
  `K` (reset). arduino/BOSSA ships a SAM-BA emulator in its tests.
- The SAMD bootloader of
  [ArduinoCore-samd](https://github.com/arduino/ArduinoCore-samd/tree/master/bootloaders/zero) is
  LGPL-2.1 (device side; not vendored).
- **Arduino Nano 33 BLE** ([ArduinoCore-mbed boards.txt](https://github.com/arduino/ArduinoCore-mbed/blob/main/boards.txt)):
  `upload.tool=bossac`, `use_1200bps_touch=true`, `wait_for_upload_port=true`, VID `0x2341`,
  PIDs `0x005a`, `0x805a`, `0x015a`, `0x025a`; upload command `bossac -U -i -e -w file.bin -R`.
  arduino/BOSSA identifies `nRF52840-QIAA` through `I`. The bootloader itself is distributed as a
  binary only ([issue #90](https://github.com/arduino/ArduinoCore-mbed/issues/90)).
- Rust: only [`bossa`](https://github.com/kiibohd/BOSSA), C++ bindings through `cxx`, native
  only, last changed in 2023.

**Decision:** write our own SAM-BA implementation in Rust from the protocol (the command set
with the Arduino extensions, the nRF52 and SAMD families of Arduino's bootloaders, and the
1200-baud touch), with BOSSA as a behaviour reference only: no code is ported, so the crate stays
MIT OR Apache-2.0. A binding to BOSSA works natively only: its serial I/O is blocking C++ with
exceptions, so running it in the browser would need a separate C++ to WebAssembly build and
Chromium's JSPI to suspend on Web Serial. That would mean a second toolchain and module to replace
about 700 lines of Rust.

### STK500 and AVR109 (Arduino's AVR boards)

Surveyed on 2026-11-23. Arduino's `boards.txt` (ArduinoCore-avr) uploads every AVR board with
avrdude: `upload.protocol=arduino` (STK500v1: Optiboot on the Uno, ATmegaBOOT on the old Nano and
Pro Mini), `wiring` (STK500v2: the Mega 2560's bootloader) or `avr109` (Caterina on the
Leonardo, Micro and other ATmega32U4 boards, after a 1200-baud touch).

- The protocols are documented by Atmel: application notes AVR061 (STK500 communication
  protocol), AVR068 (STK500v2) and AVR109 (self-programming).
- [avrdude](https://github.com/avrdudes/avrdude): **GPL-2.0-or-later**, C, the reference
  uploader. nanoflash does not port from it.
- Rust crates: none fits. [ravedude](https://crates.io/crates/ravedude) 0.3.0 (MIT OR
  Apache-2.0, avr-hal) runs the avrdude binary; [avrisp](https://crates.io/crates/avrisp) 0.3.1
  (BSD-2-Clause, `no_std`) holds the SPI instructions of in-system programming, not the
  bootloaders' serial protocols; [avr-boot](https://crates.io/crates/avr-boot) 0.3.2 (MIT) is
  for firmware that programs its own flash. Nothing speaks STK500v1, STK500v2 or AVR109 over an
  asynchronous transport, natively or in the browser.
- The bootloaders run on the board and are behaviour references only: Optiboot (GPL-2.0),
  ATmegaBOOT and the wiring bootloader of the Mega 2560 (GPL-2.0-or-later, `stk500boot.c` in
  ArduinoCore-avr), and Caterina, derived from LUFA's CDC bootloader. The wiring bootloader
  erases one page per page programmed, in order from 0x0, and never from 0x3C000 (its
  `APP_END`): nanoflash follows that order.
- [simavr](https://github.com/buserror/simavr): **GPL-3.0**, an AVR simulator; it runs the
  bootloaders from ArduinoCore-avr in `mise run test-simavr`, as a test tool installed or
  downloaded at test time, never committed or distributed with nanoflash.
- Intel HEX, the format of Arduino's images: [ihex](https://crates.io/crates/ihex) 3.0.0 (MIT
  OR Apache-2.0) needs `std`; nanoflash decodes it itself (`no_std`, fallible allocation) and
  uses `ihex` in its tests.

**Decision:** write the three protocols in Rust from Atmel's application notes and from
observing the bootloaders (and avrdude) on simavr and on boards, sharing the 1200-baud touch
with SAM-BA: no code is ported from avrdude, Optiboot, ATmegaBOOT, the wiring bootloader,
Caterina or simavr, and each file of `crates/nanoflash-avr/src/` says so in its first comment.

### USB DFU

- [dfu-core](https://crates.io/crates/dfu-core) 0.11.1: MIT OR Apache-2.0, `#![no_std]`,
  sans-I/O (`DfuIo` trait), synchronous and `async` modes, DfuSe memory layouts.
- [dfu-nusb](https://crates.io/crates/dfu-nusb) 0.2.0 (async, on nusb 0.2) and
  [dfu-libusb](https://crates.io/crates/dfu-libusb) 0.6.2: same licence.
- [webdfu](https://github.com/devanlai/webdfu): ISC, JavaScript, unmaintained.

**Decision:** write the DFU engine in nanoflash and use `dfu-core` as a test-only reference.
`dfu-core` cannot meet three invariants of the project:

- Its asynchronous mode needs `std` and `Send` futures. Browser futures are not `Send`.
- Its status loop has no attempt count, and it sleeps the full `bwPollTimeout`, up to 2^24
  milliseconds. Every wait in nanoflash is bounded.
- Its DfuSe layout parser needs `std`, multiplies sizes without a check, indexes a string slice
  and stores one entry for each page that the device announces.

It also has no `DFU_UPLOAD`, no leave command and no `DFU_ABORT`, and it erases pages inside
`download`, which does not fit the `erase` and `check_plan` steps of the `Backend` trait.
`dfu-nusb` is not used for the same reasons and because it needs `smol` or `tokio`.

### UF2

- Specification: [microsoft/uf2](https://github.com/microsoft/uf2) (MIT); family identifiers in
  [`uf2families.json`](https://github.com/microsoft/uf2/blob/master/utils/uf2families.json).
  RP2040 `0xe48bff56`, absolute `0xe48bff57`, data `0xe48bff58`, RP2350 Arm secure `0xe48bff59`,
  RP2350 RISC-V `0xe48bff5a`, RP2350 Arm non-secure `0xe48bff5b`; they match
  [pico-sdk `boot/uf2.h`](https://github.com/raspberrypi/pico-sdk/blob/master/src/common/boot_uf2_headers/include/boot/uf2.h).
- Crates: [uf2_block](https://crates.io/crates/uf2_block) 0.1.0 (MIT OR Apache-2.0),
  [uf2-decode](https://crates.io/crates/uf2-decode) 0.2.0 (MIT),
  [uftwo](https://crates.io/crates/uftwo) 0.3.0 (MPL-2.0, not used).
- [picotool](https://github.com/raspberrypi/picotool) 2.3.1: BSD-3-Clause.

- [TinyUF2](https://github.com/adafruit/tinyuf2) 0.36.0 (MIT): a behaviour reference for the
  Espressif chips: the partition table of its 8 MiB release, the family numbers, `INFO_UF2.TXT`
  and the entry by GPIO0. No code is taken from it.

**Decision:** encode and decode blocks ourselves (`nanoflash-uf2`, `no_std`, no panics, fallible
allocation). `uf2-decode` reads our files back in the tests only. Native writes copy the file
onto the mounted drive. The browser builds the file for a download: a directory picker on the
drive (File System Access API) needs tests on hardware first.

### PICOBOOT

- [picotool](https://github.com/raspberrypi/picotool) 2.3.1 (BSD-3-Clause, C++, libusb): the tool of
  Raspberry Pi. A behaviour reference only.
- [picoboot-rs](https://crates.io/crates/picoboot-rs) 0.3.1 (MIT OR Apache-2.0): over `rusb`, which
  needs libusb.
- [picoboot](https://crates.io/crates/picoboot) 0.4.0 with
  [picoboot-nusb](https://crates.io/crates/picoboot-nusb) 0.1.0 (MIT OR Apache-2.0): over `nusb`, no
  C code. It needs `std`, its bulk transfers block, and it detaches kernel drivers.

**Decision:** write the engine in nanoflash (`nanoflash-picoboot`, `no_std`), from the RP2350
datasheet and from observing the source of the boot ROM. No code is ported.

### CMSIS-DAP and Nordic serial DFU (later)

- The `probe-rs` crate, in the command only. There is no CMSIS-DAP route in the browser: on
  2026-11-30 the browser route through probe-rs was judged a dead end, because its WebAssembly
  build is several MB, over the limit of 256000 bytes of a module, and upstream did not take the
  proposed changes. DAPjs (MIT, JavaScript) would be a second engine, which is an anti-goal.
- Nordic serial DFU: no Rust implementation surveyed in depth; to be revisited when the backend
  is scheduled.

## Partition tables and file system images

| Need | Crate | Licence | `no_std` |
| --- | --- | --- | --- |
| Espressif partition table | [esp-idf-part](https://crates.io/crates/esp-idf-part) 0.6.0 | MIT OR Apache-2.0 | no (CSV, regex, deku) |
| MBR | [mbrman](https://crates.io/crates/mbrman) 0.7.0 | MIT OR Apache-2.0 | yes (new in 0.7) |
| GPT | [gpt_disk_types](https://crates.io/crates/gpt_disk_types) 0.16.1 | MIT OR Apache-2.0 | yes |
| GPT (reading, tests) | [gpt](https://crates.io/crates/gpt) 4.1.0 | MIT | no |
| FAT image | [fatfs](https://crates.io/crates/fatfs) 0.3.6 | MIT | 0.4 (unreleased) |
| LittleFS image | [littlefs2](https://crates.io/crates/littlefs2) 0.8.1 | MIT OR Apache-2.0 | yes, but wraps C (`littlefs2-sys`) |

`esp-idf-part` needs `std`, and the Espressif table (32-byte entries plus an MD5 row) is a small
fixed format, so nanoflash writes it itself, `no_std`. The MBR writer builds the record with the
structures of `mbrman`, which is `no_std`. Tests use `esp-idf-part`, `mbrman`, ESP-IDF's
`gen_esp32part.py` and `sfdisk` to read the output back. LittleFS image building stays native
only (C toolchain); the browser accepts an image built elsewhere.

## Transports

| Need | Native | Browser |
| --- | --- | --- |
| Serial | [serialport](https://crates.io/crates/serialport) 4.10.1 (MPL-2.0, used as a dependency, never copied) | `web-sys` Web Serial (behind `web_sys_unstable_apis`); no maintained wrapper crate, so nanoflash writes a thin one. serialport's Web Serial work ([#165](https://github.com/serialport/serialport-rs/issues/165), [PR #224](https://github.com/serialport/serialport-rs/pull/224) closed) did not land. |
| USB | [nusb](https://crates.io/crates/nusb) 0.2.9 (Apache-2.0 OR MIT, no C code) | WebUSB with bindings that nanoflash writes by hand. The WebUSB backend of nusb ([#199](https://github.com/kevinmehall/nusb/pull/199), since 0.2.6) needs `web-sys`, `std` and `--cfg=web_sys_unstable_apis`, so it is not used. |
| Mass storage (UF2) | `std::fs` | File System Access API |

Chromium-based browsers implement Web Serial and WebUSB, and Firefox implements Web Serial since
version 151; the command line is the fallback everywhere else.

## esp-web-tools manifest

Documented at [esphome.github.io/esp-web-tools](https://esphome.github.io/esp-web-tools/), types
in [`src/const.ts`](https://github.com/esphome/esp-web-tools/blob/main/src/const.ts):

- top level: `name`, `version`, `home_assistant_domain?`, `funding_url?`,
  `new_install_prompt_erase?`, `new_install_skip_erase?` (deprecated),
  `new_install_improv_wait_time?`, `builds[]`;
- build: `chipFamily` (`ESP32`, `ESP32-C2`, `ESP32-C3`, `ESP32-C5`, `ESP32-C6`, `ESP32-C61`,
  `ESP32-H2`, `ESP32-P4`, `ESP32-S2`, `ESP32-S3`, `ESP8266`), `parts[]` with `path` (relative to
  the manifest, or a URL) and `offset`, and `serialType?` (`cdc` or `uart`, in the code only).

## Licences of reference implementations

| Reference | Licence | How nanoflash uses it |
| --- | --- | --- |
| espflash | MIT OR Apache-2.0 | reference for the loader; chip constants copied with attribution |
| esptool-js | Apache-2.0 | reference for reset sequences in the browser |
| esptool (Python) | GPL-2.0-or-later | **not used** |
| esp-flasher-stub | Apache-2.0 OR MIT | stubs, for reads |
| BOSSA, arduino/BOSSA | BSD-3-Clause | behaviour reference, no code ported |
| ArduinoCore-samd bootloader | LGPL-2.1 | protocol reference only, not vendored |
| avrdude | GPL-2.0-or-later | behaviour reference only, no code ported |
| Optiboot | GPL-2.0 | behaviour reference only (on the board), no code ported |
| ATmegaBOOT, the wiring bootloader (ArduinoCore-avr) | GPL-2.0-or-later | behaviour reference only (on the board), no code ported |
| Caterina (ArduinoCore-avr) | derived from LUFA | behaviour reference only (on the board), no code ported |
| simavr | GPL-3.0 | test tool only, installed or downloaded at test time, never distributed |
| ihex | MIT OR Apache-2.0 | test-only dependency |
| dfu-core | MIT OR Apache-2.0 | dependency |
| microsoft/uf2 | MIT | specification and family identifiers |
| pico-sdk | BSD-3-Clause | family identifiers (cross-check) |
| pico-bootrom-rp2040, pico-bootrom-rp2350, picotool | BSD-3-Clause | behaviour reference for PICOBOOT, no code ported |
| probe-rs | MIT OR Apache-2.0 | dependency (later) |
| DAPjs | MIT | **not used** |
| serialport | MPL-2.0 | dependency only |
| Arduino Cloud Agent | AGPL-3.0 | **not used** |

nanoflash itself is licensed MIT OR Apache-2.0.

## What could go upstream

- **espflash:** an asynchronous transport trait (issue #1091), once nanoflash's loop has run on
  hardware. This would let espflash itself run in the browser.
- **probe-rs:** nothing. The route through asynchronous probes for WebUSB (#2958) is closed.
- **esp-idf-part:** `no_std` support, so the Espressif writer can move next to the others.

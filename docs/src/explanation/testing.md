# How nanoflash is tested

A flashing tool fails on hardware, where tests are slow and boards are few. nanoflash therefore
tests every device session without a board first, then checks the same paths against emulators and
real boards.

## Transcripts

A transcript is a text file with one event per line:

| Prefix | Event |
| --- | --- |
| `>` | Bytes from the host, in hexadecimal. |
| `<` | Bytes from the device, in hexadecimal. |
| `!` | Line changes, baud rate changes, parity changes (`! parity even`), waits, re-enumerations. |
| `#` | A comment. |

The `testing` feature provides a replay transport that fails on any divergence, and a recording
transport behind the hidden `--record <file>` flag of the command. The transcripts of the library
are in `crates/nanoflash/tests/transcripts`. The transcripts of `nanoflash monitor` and
`nanoflash run` are in `crates/nanoflash-cli/tests/transcripts`.

### USB transcripts

A USB session has its own format, because it is a list of transfers and not a stream of bytes.
The first line is `! identity` with the vendor, the product and the serial number of the device.
The other lines are:

| Line | Event |
| --- | --- |
| `> in <kind> <recipient> <request> <value> <index> len <length>` | A control transfer that reads. |
| `> out <kind> <recipient> <request> <value> <index> <data>` | A control transfer that writes. |
| `<` and bytes | The answer to the transfer before it. It can have no byte. |
| `> bulk-in <endpoint> len <length>` | A bulk transfer that reads from the IN endpoint at this address, with a buffer of at most 65536 bytes. |
| `> bulk-out <endpoint> <data>` | A bulk transfer that writes to the OUT endpoint at this address. No data is a zero-length packet. |
| `> clear-halt <endpoint>` | The clear of the halt of the endpoint at this address. |
| `> select <interface> <alternate>` | The claim of an interface and the choice of its alternate setting. |
| `> reset` | A reset of the device on the bus. |
| `! stall`, `! timeout`, `! disconnect` | The call before the line fails: a transfer, a clear of a halt, a selection or a reset. |
| `! sleep <milliseconds>` | A wait. |
| `! reopen <vendor>:<product> [serial] [class=<class>[/<subclass>[/<protocol>]] ...]` | The next open of the provider gives this device, with these interfaces. The device must match the filter of the open, interface included. A part that the word omits counts as 0 in a replay, and a recording writes only the parts that its filter has. |
| `! open-fails not-found`, `! open-fails not-granted` | The next open fails. |

The kind is `standard`, `class` or `vendor`. The recipient is `device`, `interface`, `endpoint` or
`other`. The request is one byte in hexadecimal. The value and the index are 16-bit numbers in
hexadecimal. The address of an endpoint is one byte in hexadecimal, with bit 7 set for an IN
endpoint (`84`). The data of `out` and `bulk-out` uses the tokens of the serial format: bytes,
quoted texts, `..` and `..N`. A transcript without bulk lines is valid as before. `replay_usb` in the `testing` feature gives a device and a provider that fail on any
divergence. `record_usb` wraps a device and its provider and writes the transcript of the session.
It writes the bytes that the host sent, not wildcards. It writes a transfer that fails with an
`Io` error as `! timeout`, because the trait gives a timeout that error. `nanoflash flash`, `read`
and `detect` record a USB session with `--record` and replay one with `--replay`, for a board with
the protocol `dfu`, `picoboot` or `flip`. `detect --replay` finds the kind of the session in the
file, and the USB identity of the device gives the protocol.

The unit tests are in the crate of each module. The integration tests of the library stay in the
facade (`crates/nanoflash/tests`), with the transcripts, boards, layouts and images that the unit
tests of the other crates also read.

### Timed devices

A transcript has no time: an event comes after the event before it. A test of a time limit or of
a quiet time needs to tell when the device sends. With the feature `session`, `nanoflash-testing`
has `TimedPort`, a serial port with a list of events, each at a time of a `VirtualClock`: the
device sends bytes, the device leaves, or the device answers a text that the host wrote, after a
delay. The clock moves only when the host waits. A read that finds no byte moves it by the whole
time limit of the read, and a read that finds a byte due within the limit moves it to that time. A
test of a device that boots for 2 seconds and prints its prompt twice takes no real time, and a
slow machine cannot change its result. `TimedPort` records each write with the time, so a test
tells when and how often the host answered.

The command has no virtual clock in a transcript test. A replayed monitor session counts time in
reads that return no data: each one is 20 ms (`monitor::READ_TIMEOUT`). A line `! timeout` in a
transcript is one such read.

## Sources of transcripts

- **Espressif's QEMU** (ESP32 and ESP32-C3 in download mode), in CI.
- **arduino/BOSSA's SAM-BA emulator**, for SAM-BA.
- **simavr** (GPL-3.0, installed or downloaded at test time, never committed or distributed)
  running Optiboot, ATmegaBOOT and the wiring bootloader of the Mega 2560 from ArduinoCore-avr.
- **The STM32 serial simulator** (`Stm32SerialSimulator` in the feature `stm32-serial` of
  `nanoflash-testing`), the bootloader of AN3155 in memory: its commands, its parity, pages that an
  erase clears, the protections and the reset lines. It does not depend on the engine. The
  transcripts in `crates/nanoflash/tests/transcripts/stm32-serial` come from it, and their first
  lines say that they were not recorded on hardware. Nobody has tested this protocol on a real
  board.
- **The DFU simulator** (`DfuSimulator` in the feature `dfu` of `nanoflash-testing`), a USB DFU
  device in memory with its own memory model and a virtual clock. The USB transcripts in
  `crates/nanoflash/tests/transcripts/dfu` come from it. Their first lines say that they were not
  recorded on hardware: they show that the engine and the simulator agree, and they do not show
  that a real STM32 answers the same. Set `NANOFLASH_UPDATE_TRANSCRIPTS=1` to write them again
  with `cargo test -p nanoflash --features dfu,testing --test dfu_transcripts`. The same
  simulator also runs as a USB gadget of the Linux kernel, so that the command reaches it through
  the native USB transport and a real kernel (the script `hardware/usb-gadget/run.sh`, which needs
  root).
- **The PICOBOOT simulator** (`PicobootSimulator` in the feature `picoboot` of `nanoflash-testing`), the
  boot ROM of an RP2040 or an RP2350 in memory. It has its own model of the commands, of the flash and of the
  halts, and it does not depend on the engine. It follows the source of the boot ROM: the abort of the
  flash, the exclusive access that locks the drive, the limit of `FLASH_DEVINFO` on the
  RP2350, the erase that the RP2040 refuses without telling it, and an address after the end of the
  chip that wraps to its start. The transcripts in
  `crates/nanoflash/tests/transcripts/picoboot` come from it, and their first lines say that they
  were not recorded on hardware. Nobody has tested PICOBOOT on a real board. Set
  `NANOFLASH_UPDATE_TRANSCRIPTS=1` to write them again with
  `cargo test -p nanoflash --features picoboot,testing --test picoboot_transcripts`.
- **The FLIP simulator** (`FlipSimulator` in the feature `flip` of `nanoflash-testing`), an
  ATmega16U2 in FLIP DFU mode. It models the Arduino bootloader (`FlipConfiguration::atmega16u2()`)
  and the Atmel factory bootloader of doc7618 (`FlipConfiguration::atmega16u2_atmel()`), their
  descriptors, DFU state, protection and faults. The transcripts in
  `crates/nanoflash/tests/transcripts/flip` were recorded on a Mega 2560 Rev3 ATmega16U2 with the
  Arduino DFU bootloader; they are not generated by the simulator and are replayed by
  `cargo test -p nanoflash --features flip,testing --test flip_transcripts` and
  `cargo test -p nanoflash-cli --test flip`. The Atmel factory bootloader has been tested with the
  simulator only.
- **Recordings from real boards**, added as they are made.
- **Hand-written transcripts** for error paths: timeouts, bad checksums, a wrong chip.

[Run the hardware tests](../how-to/run-hardware-tests.md) describes each emulator and the boards.

## Property tests

`proptest` checks that resolution never yields overlap or misalignment and keeps fixed offsets.
Every writer round-trips through a parser: `esp-idf-part` and ESP-IDF's `gen_esp32part.py` in CI
for the Espressif table, `mbrman` and `sfdisk --dump` for the MBR.

## WebAssembly

The backends and the library build for `wasm32-unknown-unknown` in CI. Replay tests run the
WebAssembly modules in Node against a Web Serial mock (`mock-serial.mjs`) or a WebUSB mock
(`mock-usb.mjs`) that a transcript drives. The USB mock plays the DFU and PICOBOOT
transcripts of the simulators and the FLIP transcripts recorded on a Mega 2560 Rev3 ATmega16U2
through a `USBDevice`, so that the modules `dfu`, `picoboot` and `flip` and the WebUSB transport
run the same sessions as the command. The check in a real
browser is manual: see [Run the hardware
tests](../how-to/run-hardware-tests.md#check-the-browser-package).

## Hardware in the loop

`hardware/` describes the boards attached to a runner. `mise run test-hardware` flashes, verifies
and checks that the board booted (a known string on its serial port). The tests are `#[ignore]`d
unless `NANOFLASH_HARDWARE` is set. A `workflow_dispatch` job targets a self-hosted runner with the
`nanoflash-hardware` label.

# Run the hardware tests

This page is for contributors. Four checks run the flashing path against something other than a
transcript: Espressif's QEMU, arduino/BOSSA's SAM-BA emulator and Arduino's AVR bootloaders in
simavr (no board needed), and real boards attached to a machine. Two manual checks cover the
monitor, the Cargo runner and the browser package. [How nanoflash is
tested](../explanation/testing.md) explains where these checks fit.

The files are in the directory `hardware/` of the repository.

## QEMU

`mise run test-qemu` runs `hardware/qemu/run.sh esp32` and `hardware/qemu/run.sh esp32c3` on an
x86-64 or AArch64 Linux machine with libslirp (Debian: `libslirp0`). For each chip the script

1. downloads Espressif's QEMU release pinned in `QEMU_RELEASE` (from
   https://github.com/espressif/qemu/releases) into `target/qemu/` (or `$QEMU_DIRECTORY`), and
   refuses an archive without the SHA-256 digest pinned in the script,
2. starts it in UART download mode with its serial port on a pseudo-terminal (`-serial pty`),
3. flashes the manifest `hardware/qemu/<chip>.toml` (the fixture images, a 4 MiB layout, no reset)
   and records the traffic: the ESP32 at 115200 baud, since the emulated ESP32 stops answering
   after `CHANGE_BAUDRATE`, the ESP32-C3 at 460800 baud,
4. stops QEMU, builds the expected image with `nanoflash image build --fill` and compares it with
   the emulated flash (`cmp`),
5. starts QEMU again on that flash, reads the application image with `nanoflash read --no-stub`
   (the ROM command `READ_FLASH_SLOW`) and compares the bytes with the expected image, then does
   the same for a range that starts inside a word. On the ESP32-C3 it also reads the first range
   through the flasher stub (the default), a range that starts and ends inside a word, and a range
   of 260 KiB that takes two stub commands. The stub of the ESP32 starts in this QEMU but sends no
   greeting, so the ESP32 reads through the ROM only. The stub reads use no reset sequence,
   because the pseudo-terminal of QEMU has no modem control lines. Each read has its own QEMU
   session: a command that ends leaves the ROM loader to run the application, which is not valid,
   and the loader does not answer after that,
6. replays the recordings with `--replay`, which must succeed: the recorder and the replayer agree
   on the traffic of the real ROM.

The `qemu` job of `.github/workflows/ci.yml` runs this and is allowed to fail: it is not a
required check. If the emulated ROM cannot run a step (for example the flash identifier), record
the step here.

When Espressif publishes a new release, update `QEMU_RELEASE`, `QEMU_VERSION` and the four
digests (from the `checksum.sha256` asset of the release) in the script, and check the flags against the `esp32` and `esp32c3` pages of
https://github.com/espressif/esp-toolchain-docs/tree/main/qemu (the strap modes `0x0f` and
`0x02` select the UART download mode).

## SAM-BA emulator

`mise run test-samba-emulator` runs `hardware/samba-emulator/run.sh` on Linux or macOS with git,
python3, make and a C++ compiler (no package to install, no root). The script

1. fetches https://github.com/arduino/BOSSA at the commit pinned in `BOSSA_COMMIT` into
   `target/samba-emulator/BOSSA` (or `$SAMBA_EMULATOR_DIRECTORY/BOSSA`), refuses a checkout at
   another commit, and builds `bossac` (`make` prints `wx-config: not found`: only the graphical
   BOSSA needs wxWidgets). BOSSA is BSD-3-Clause: it is only built and run as a test tool, and
   none of its code is in this repository,
2. runs `hardware/samba-emulator/emulate.py`, which starts BOSSA's emulated Arduino Nano 33 BLE
   bootloader (`tests/samba.py`) on a pseudo-terminal for each scenario and prints `<name> ok`
   or `<name> FAILED: <why>`:
   - `nanoflash`: flashes `hardware/samba-emulator/nano33ble.toml` (the fixture application at
     `0x10000`, no reset, no USB identity) and records the traffic; the flash holds the image and
     `0xFF` elsewhere, the emulator saw `X` first and `K` last,
   - `same-flash-as-bossac`: flashes a 154600-byte image with nanoflash, and with
     `bossac -U -i -e -w -v <image> -R` on a fresh emulator; the images are identical in both
     flashes, and so is everything outside the last page. The rest of the last page differs:
     nanoflash pads it with `0xFF`, bossac with `0x00`,
   - `crc-mismatch`: the emulator corrupts one byte; exit code 3, `verification-failed`, then
     `K`,
   - `no-bootloader`: the emulator never answers; exit code 2, `no-bootloader`, nothing written,
   - `below-the-application`: an image at `0x0`; exit code 1, `below-writable-flash`, nothing
     erased or written,
   - `read-a-samd21`: `nanoflash read` of a range from an emulated SAMD21 bootloader that has the
     `R` command (`hardware/samba-emulator/samd21.toml`; its flash holds pseudo-random bytes). The
     file holds the bytes of the emulator, and the emulator saw one `R` command of at most 63
     bytes at a time,
   - `read-checks-what-it-reads`: the emulator corrupts the reply of one `R` command; exit code 3,
     `read-checksum-mismatch`, no output file,
   - `read-is-refused-before-connecting`: the manifest names the Nano 33 BLE (nRF52840), so the
     refusal comes before the connection; exit code 1, `read-not-supported`, no output file, and
     the emulator sees no command and no reset,
   - `read-is-refused-on-the-nrf52840`: a manifest with two boards (`pair.toml`) cannot tell the
     chip beforehand, so the board connects; the emulated Nano 33 BLE bootloader has no `R`
     command; exit code 1, `read-not-supported`, no output file, the emulator saw no `R` and the
     board was reset. The emulator models the missing command after the binary of the bootloader
     (see [Back up the flash](back-up-the-flash.md#why-the-nano-33-ble-cannot-read)): it proves
     what nanoflash does, not what the board does,
   - `read-keeps-an-existing-file`: without `--force`, an existing output file stays and the
     emulator sees no command,
3. replays the recording with `--replay`, which must succeed. It also replays the recordings of
   the read scenarios.

`crates/nanoflash/tests/transcripts/samba/recorded/emulator-nano33ble.transcript` and the
`emulator-samd21-read` and `emulator-nano33ble-read` files in the same directory are copies of
the recordings, replayed by `cargo test`.

The `samba-emulator` job of `.github/workflows/ci.yml` runs this and is allowed to fail: BOSSA is
fetched from GitHub, and the emulator is not the real bootloader. If it fails while nanoflash did
not change, first check whether the emulator or bossac changed. To move to a newer BOSSA, update
`BOSSA_COMMIT` (and the commit named in the first line of the copied transcript), run the task,
read the new `tests/samba.py` for changed commands, then copy
`target/samba-emulator/nano33ble.transcript` over the recorded transcript, keeping its first
comment line.

## simavr

`mise run test-simavr` runs `hardware/simavr/run.sh` on Linux with curl and a C compiler. It
flashes three of Arduino's STK500 bootloaders, run unmodified by simavr 1.6. The script

1. downloads `optiboot_atmega328.hex` (the Uno's Optiboot), `ATmegaBOOT_168_atmega328.hex` (the
   old Nano bootloader) and `stk500boot_v2_mega2560.hex` (the Mega 2560's wiring bootloader) from
   https://github.com/arduino/ArduinoCore-avr at the commit pinned in `ARDUINO_AVR_COMMIT` into
   `target/simavr/` (or `$SIMAVR_DIRECTORY`),
2. finds simavr's headers and static libraries through pkg-config (`libsimavr-dev` installed),
   or else, on Debian or Ubuntu without root, fetches the package with `apt-get download
   libsimavr-dev` and unpacks it into `target/simavr/root`; it stops with `install
   libsimavr-dev (Debian, Ubuntu)` when neither works,
3. builds `hardware/simavr/harness.c` against them into `target/simavr/harness`. The harness
   loads the bootloader at the top of a blank flash, runs it at 16 MHz and no faster than wall
   time (Optiboot's one-second watchdog would otherwise expire between two commands), puts UART0
   on a pseudo-terminal under `/dev/pts` (not simavr's `/tmp/simavr-uart0` link), presses the
   reset button while the application is blank (Optiboot otherwise jumps to it), and writes the
   flash to a file when the bootloader starts the application,
4. for each scenario, flashes `hardware/simavr/<board>.toml` (the AVR fixture application, the
   board's layout, no reset, no USB identity) through the pseudo-terminal and records the
   traffic, waits for the application to start, compares the flash below the bootloader with
   `nanoflash image build --fill`, and replays the recording with `--replay`:
   - `optiboot`: an ATmega328P with Optiboot, `uno.toml`, `0x7E00` bytes,
   - `atmegaboot`: an ATmega328P with ATmegaBOOT, `nano.toml` with `--baud-rate 57600` (simavr
     ignores the host's baud rate, so this checks the explicit rate and the 2 KiB bootloader),
     `0x7800` bytes,
   - `mega2560`: an ATmega2560 with the wiring bootloader, `mega2560.toml`, `0x3E000` bytes,
5. prints `<name>: flashed, flash content identical, transcript replayed` for each,
6. for each of four read scenarios, loads the application hex file into the flash of the emulated
   chip (an optional fourth argument of the harness), reads a range with `nanoflash read`, and
   compares the file with the flash that the harness dumps, byte for byte:
   - `optiboot-read`: `--address 0x7d40 --size 0x100` (the range ends in Optiboot),
   - `optiboot-read-partition`: `--partition bootloader` of `uno.toml`,
   - `atmegaboot-read`: `--address 0x7740 --size 0x100` with `--baud-rate 57600`,
   - `mega2560-read`: `--address 0x3df40 --size 0x200`,

   then replays each recording with `--replay`, which must give the same file.

The emulator cannot check the DTR reset pulse (a pseudo-terminal has none), the fallback from
115200 to 57600 baud (any rate works) nor Caterina (USB): the transcripts of
`crates/nanoflash/tests/transcripts/avr/` and the boards cover those.

`crates/nanoflash/tests/transcripts/avr/recorded/simavr-{optiboot,atmegaboot,mega2560}.transcript`
and the `simavr-*-read*` files (the transcripts and the bytes that the read must give) are copies
of the recordings, replayed by `cargo test`. Caterina has no emulator: a transcript that is
written by hand covers its read.

simavr (GPL-3.0-or-later) and the bootloaders (GPL) are only downloaded or installed and run:
none of their code is in this repository, the harness is written from simavr's public headers,
and the harness binary, which links simavr statically, is never distributed.

The `simavr` job of `.github/workflows/ci.yml` runs this after `apt-get update`, without
installing simavr: the script fetches `libsimavr-dev` (about 136 KB) with `apt-get download`.
Installing the package instead would pull mesa and LLVM through `libsimavrparts1` (about 240 MB on
a bare Ubuntu), which the statically linked harness does not need.
It is allowed to fail: the images come from GitHub and simavr is not the chip. If it fails while
nanoflash did not change, first check whether simavr (the package version) or the pinned images
changed. To move to a newer ArduinoCore-avr, update `ARDUINO_AVR_COMMIT` (and the commit named in
the first line of each recorded transcript), delete `target/simavr/*.hex`, run the task, and
copy `target/simavr/<name>.transcript` over the recorded transcripts, keeping their first
comment line.

## Real boards

Firmware is never committed. Build ESP-IDF's `hello_world` example for the ESP32-S3:

```sh
cd $IDF_PATH/examples/get-started/hello_world
idf.py set-target esp32s3 build
mkdir -p <repository>/hardware/esp32-s3/firmware
cp build/bootloader/bootloader.bin build/hello_world.bin <repository>/hardware/esp32-s3/firmware/
```

Leave the default console configuration: the USB-Serial-JTAG secondary console must stay enabled,
or the text `Hello world!` never reaches the port. `hardware/*/firmware/` is ignored by git.

On the machine the boards are attached to, copy `hardware/boards.example.toml` to
`hardware/boards.toml` (ignored by git) and fill one `[[board]]` per board: its `name`, the
`manifest` (relative to the file), the serial `port` (the stable
`/dev/serial/by-id/...` path) and the text `expect`ed on the port after a flash. Then run:

```sh
mise run test-hardware
```

For each board the test flashes with `--record target/hardware/<name>-flash.transcript`, checks
the report is verified, reads the port for up to 15 seconds until `expect` appears, and runs
`nanoflash detect` with `--record target/hardware/<name>-detect.transcript`, which must name the
chip of the manifest. Transcripts worth keeping go next to the others in
`crates/nanoflash/tests/transcripts/<protocol>/` (the QEMU recordings are
`espressif/flash-esp32-qemu.transcript`, `espressif/flash-esp32c3-qemu.transcript` and the
`espressif/read-*-qemu.transcript` files; the emulator's is `samba/recorded/emulator-nano33ble.transcript`).

The test is `#[ignore]`d: `cargo test` skips it, and it does nothing unless `NANOFLASH_HARDWARE`
names the boards file.

### Arduino Nano 33 BLE

Build the hello sketch (it prints `Hello world!` on the USB serial port every 500 ms):

```sh
arduino-cli core install arduino:mbed_nano
arduino-cli compile --fqbn arduino:mbed_nano:nano33ble \
  --output-dir hardware/nano33ble/firmware hardware/nano33ble/hello
```

This gives `hardware/nano33ble/firmware/hello.ino.bin`, linked at `0x10000`, which
`hardware/nano33ble/manifest.toml` flashes. Then add the `arduino-nano-33-ble` entry of
`hardware/boards.example.toml` to `hardware/boards.toml`.

What a flash does: a 1200-baud touch on the sketch (`2341:805a`), up to 15 seconds for the
bootloader (`2341:005a`) to appear, then `N#`, `V#`, `I#`, `X`, buffered `S`/`Y` writes per
4 KiB, `Z` (checksum) per 4 KiB, and `K#` (reset). If no bootloader appears, double-tap the reset
button (the orange LED pulses) and pass the bootloader's port. The test reopens the port for 15
seconds, which covers the sketch coming back after `K#`; its `detect` touches the sketch again.

The commands that replace bossac are in [Migrate from esptool, bossac or
avrdude](migrate.md#from-bossac-nano-33-ble-samd21).

### Arduino AVR boards

One sketch serves the four boards: `hardware/avr-hello/avr-hello.ino` prints `Hello world!` at
115200 baud every 500 ms. Build it for each board you own; the hex file stays out of git
(`hardware/*/firmware/` is ignored):

```sh
arduino-cli core install arduino:avr
arduino-cli compile --fqbn arduino:avr:uno --output-dir hardware/uno/firmware hardware/avr-hello
arduino-cli compile --fqbn arduino:avr:nano:cpu=atmega328 --output-dir hardware/nano/firmware hardware/avr-hello
arduino-cli compile --fqbn arduino:avr:mega:cpu=atmega2560 --output-dir hardware/mega2560/firmware hardware/avr-hello
arduino-cli compile --fqbn arduino:avr:leonardo --output-dir hardware/leonardo/firmware hardware/avr-hello
```

Use `arduino:avr:nano:cpu=atmega328old` for a Nano with the old bootloader (57600 baud).
nanoflash reads the `avr-hello.ino.hex` that arduino-cli writes (the manifests name
`firmware/avr-hello.ino.hex`). Then add the entries of `hardware/boards.example.toml` for the boards
you own to `hardware/boards.toml`; the test passes `--protocol` from the manifest to `detect`, so
Nano clones whose USB bridge has no known identity are detected too.

What a flash does:

- Uno, Nano (STK500v1): a DTR pulse resets the board into its bootloader, then sync (`GET_SYNC`),
  signature check, page writes, read-back and leave (the application starts). The Nano tries
  115200 baud, then 57600.
- Mega 2560 (STK500v2): the same pulse, then `CMD_SIGN_ON`, signature check, page writes
  (`CMD_PROGRAM_FLASH_ISP`), read-back and leave.
- Leonardo (AVR109): a 1200-baud touch makes the sketch reset into Caterina, which shows up as a
  new serial port; nanoflash waits up to 7 seconds for it (Caterina itself stays in the
  bootloader for only 8 seconds). Then the `S` identifier, signature (`s`), block writes,
  read-back, and `E` to leave.

The Mega 2560 limits its application to `0x0..0x3C000` and the order of its images
(`hardware/mega2560/layout.toml`): see [What `flash` erases](../explanation/checks-before-erase.md#avr).

When the bootloader does not answer, press the reset button just before flashing (the Uno's
bootloader only listens for about a second after a reset). On the Leonardo, press reset once
(the LED pulses) and pass the bootloader's port within 8 seconds.

Recording: `test-hardware` records `target/hardware/<name>-flash.transcript`. Copy the ones worth
keeping into `crates/nanoflash/tests/transcripts/avr/recorded/`, with a first comment line naming
the board and its bootloader, and add a replay to the list of `replays_the_simavr_recordings`.

The commands that replace avrdude are in [Migrate from esptool, bossac or
avrdude](migrate.md#from-avrdude-uno-nano-mega-2560-leonardo).

### Hardware workflow

`.github/workflows/hardware.yml` (`Hardware`, started by hand with `workflow_dispatch`) runs
`mise run test-hardware` on a runner labelled `self-hosted` and `nanoflash-hardware`. Register
the runner on the machine that has the boards, and build the firmware and write
`hardware/boards.toml` in its checkout before a run.

## Check the monitor and the runner

`mise run test-hardware` flashes boards only. Nothing in the loop runs `nanoflash monitor`,
`nanoflash run` or an ELF image. Check them by hand with the Arduino Nano 33 BLE and the hello
sketch above, before a registry release:

1. Run `nanoflash monitor --board hardware/nano33ble/manifest.toml`. Expect `Hello world!` lines
   and exit with Ctrl-C. Then run it with `--reset`: the board restarts through its bootloader
   and the lines come back. Run it with `--raw` and type a key.
2. From `examples/nano33ble`, run `cargo run --release`. Expect the flash report, the restart
   of the board and its serial output. The example prints nothing, so the check is that the
   command flashes and keeps the monitor open. Add `-- --no-monitor` to flash only.
3. Run `nanoflash monitor --elf <ELF file with defmt>` on a firmware that uses defmt, and check
   that the frames are decoded.
4. Run `nanoflash flash` with an ELF file as the image of the manifest, on one Espressif board
   and one SAM-BA board.

## Check the browser package

The browser package (`web/`) is checked by hand against a board:

1. Build the firmware as above.
2. `mise run web-demo` serves the repository root on port 8000 and prints
   `http://localhost:8000/web/demo/?manifest=/hardware/esp32-s3/manifest.json` (the manifest
   `hardware/esp32-s3/manifest.json` is the JSON twin of `manifest.toml`); open it in Chrome or Edge.
3. Press Install, pick the `USB JTAG/serial debug unit` port, and wait for `done`.
4. Confirm `Hello world!` with `nanoflash detect --port <port>` and a serial terminal.

For the Nano 33 BLE, build its firmware as above and run `mise run web-demo` with
`?manifest=/hardware/nano33ble/manifest.json` (the JSON twin of its `manifest.toml`), pick the
Nano's port, then answer the second button with the bootloader's port (`2341:005a`) when Chrome
asks. The page asks for it once: Chrome remembers the grant, and the next Install finds the
bootloader by itself.

For the AVR boards, build their firmware as above and run `mise run web-demo` with
`?manifest=/hardware/uno/manifest.json`, then `?manifest=/hardware/leonardo/manifest.json`
(answer the second button with the Leonardo bootloader's port).

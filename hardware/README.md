# Hardware in the loop

This directory holds the emulator scripts, the board manifests and the board list of the hardware
tests. The steps are in the guide: [Run the hardware
tests](../docs/src/how-to/run-hardware-tests.md).

| Path | Content |
| --- | --- |
| `qemu/` | `run.sh` flashes Espressif's QEMU (ESP32, ESP32-C3) in download mode: `mise run test-qemu`. |
| `samba-emulator/` | `run.sh` flashes arduino/BOSSA's emulated SAM-BA bootloader with nanoflash and bossac: `mise run test-samba-emulator`. |
| `stub/` | `update.sh` downloads Espressif's flasher stubs (esp-flasher-stub), checks their digests and writes them to `crates/nanoflash-espressif/stub/`: `mise run stub-update`. |
| `simavr/` | `run.sh` flashes Optiboot, ATmegaBOOT and the Mega 2560's bootloader in simavr: `mise run test-simavr`. |
| `usb-gadget/` | `run.sh` runs nanoflash against a software USB DFU device that the Linux kernel shows through `dummy_hcd` and FunctionFS (needs root once): `mise run test-usb-gadget`. |
| `esp32-s3/`, `nano33ble/`, `uno/`, `nano/`, `mega2560/`, `leonardo/` | The layout and the board manifest (TOML, and its JSON twin for the browser) of each board in the loop. Each manifest names `firmware/`, which you build and which git ignores. |
| `nano33ble/hello`, `avr-hello/` | The sketches that print `Hello world!` for the boards. |
| `boards.example.toml` | Copy it to `boards.toml` (ignored by git) to list the attached boards: `mise run test-hardware`. |

## Build the firmware of the boards

Firmware is never committed. `hardware/*/firmware/` is ignored by git.

- **ESP32-S3:** build ESP-IDF's `hello_world` example and copy `bootloader.bin` and
  `hello_world.bin` to `hardware/esp32-s3/firmware/`. Leave the default console configuration.
- **Nano 33 BLE:** `arduino-cli compile --fqbn arduino:mbed_nano:nano33ble --output-dir
  hardware/nano33ble/firmware hardware/nano33ble/hello`.
- **AVR boards:** `arduino-cli compile --fqbn <board> --output-dir hardware/<board>/firmware
  hardware/avr-hello`, with the FQBN of each board.

The exact commands are in [Run the hardware tests](../docs/src/how-to/run-hardware-tests.md#real-boards).

# Hardware validation

This page tells how far each protocol and board of nanoflash is proven. It uses only what the
repository, its pull requests and its issues record. An empty cell means that there is no record.

## Levels

| Level | Meaning |
| --- | --- |
| Implemented | The code is in nanoflash. |
| Simulator or recording | Automatic tests run it against an emulator, a simulator or a recorded session. A simulator that nanoflash wrote shows that the two agree, not that a device does the same. |
| Compared with the specification | A record shows a comparison of a device or of nanoflash with the document of the protocol. |
| Tested on hardware | A person ran nanoflash on a physical board and recorded it. |

The levels are independent: a board can be tested on hardware without a recorded comparison.

## Protocols and boards

| Protocol | Board or chip | Implemented | Simulator or recording | Compared with the specification | Tested on hardware |
| --- | --- | --- | --- | --- | --- |
| `espressif` | ESP32 | yes | Espressif's QEMU | | yes |
| `espressif` | ESP32-C3 | yes | Espressif's QEMU | | |
| `espressif` | ESP32-S3 | yes | Test sessions (`transcripts/espressif`) | | yes |
| `espressif` | ESP32-S2, C2, C5, C6, H2, P4 | yes | | | |
| `samba` | Arduino Nano 33 BLE | yes | Emulator of arduino/BOSSA | | yes |
| `samba` | SAMD21 boards | yes | Emulator of arduino/BOSSA | | |
| `stk500v1` | Arduino Uno | yes | simavr with the Arduino bootloader | | yes |
| `stk500v1` | Arduino Nano | yes | simavr with the Arduino bootloader | | |
| `stk500v2` | Arduino Mega 2560 | yes | simavr with the Arduino bootloader | | yes |
| `avr109` | Arduino Leonardo, Micro | yes | Test sessions (`transcripts/avr`) | | |
| `stm32-serial` | STM32 serial bootloader (AN3155) | yes | Simulator of nanoflash | | |
| `dfu` | STM32 system bootloader (DfuSe) | yes | Simulator of nanoflash, also as a USB gadget of Linux | | |
| `picoboot` | RP2040, RP2350 | yes | Simulator of nanoflash | | |
| `flip` | ATmega16U2, Arduino DFU bootloader | yes | Simulator of nanoflash and sessions recorded on a board | [#61](https://github.com/AlixANNERAUD/nanoflash/issues/61) | yes |
| `flip` | ATmega16U2, Atmel factory bootloader | yes | Simulator of nanoflash | | |
| `uf2` | Boards with a UF2 bootloader | yes | A directory or a drive in memory | | |

[Testing](../explanation/testing.md) describes the emulators, the simulators and the sessions. The
source of each protocol crate names the documents and the bootloader sources that it comes from.

## Hardware tests

| Board | Chip | Bootloader | Transport | Operating system | nanoflash | Record |
| --- | --- | --- | --- | --- | --- | --- |
| Arduino Mega 2560 Rev3, USB bridge | ATmega16U2 | Arduino DFU bootloader | USB (FLIP), from the command | | Before release 0.3.3 | [#66](https://github.com/AlixANNERAUD/nanoflash/pull/66), [#71](https://github.com/AlixANNERAUD/nanoflash/pull/71) |
| The same board | ATmega16U2 | Arduino DFU bootloader | WebUSB, a Chromium-based browser | | Before release 0.3.3 | [#74](https://github.com/AlixANNERAUD/nanoflash/pull/74) |
| Arduino Nano 33 BLE | nRF52840 | Arduino SAM-BA bootloader | USB serial port | Linux | The change of [#12](https://github.com/AlixANNERAUD/nanoflash/pull/12), released in 0.1.2 | [#12](https://github.com/AlixANNERAUD/nanoflash/pull/12) |
| Arduino Uno | ATmega328P | | | | | [README](https://github.com/AlixANNERAUD/nanoflash#status) |
| Arduino Mega 2560 | ATmega2560 | | | | | [README](https://github.com/AlixANNERAUD/nanoflash#status) |
| WT32-SC01 | ESP32 | ROM loader | | | | [README](https://github.com/AlixANNERAUD/nanoflash#status) |
| WT32-SC01 Plus | ESP32-S3 | ROM loader | | | | [README](https://github.com/AlixANNERAUD/nanoflash#status) |

The operations that ran:

| Board | detect | read | erase | write | verify | restore | return after a reset |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Mega 2560 Rev3, ATmega16U2, command | yes | yes | yes | yes | yes | yes | yes |
| Mega 2560 Rev3, ATmega16U2, browser | yes | | yes | yes | yes | yes | yes |
| Arduino Nano 33 BLE | | | | yes | yes | | yes |
| Arduino Uno | | | | | | | |
| Arduino Mega 2560 | | | | | | | |
| WT32-SC01 | | | | | | | |
| WT32-SC01 Plus | | | | | | | |

## Report a test

A report of a failure is as useful as a report of a success. Use a board whose flash you can lose,
or whose original firmware you can put back.

1. Read the guide of your board in [Flash a board](../how-to/flash-a-board.md) and write its
   manifest, here `board.toml`.
2. Run these commands in order and keep their output. Replace `/dev/ttyACM0` with your port.

   ```console
   $ nanoflash --version
   $ nanoflash detect --port /dev/ttyACM0
   $ nanoflash read --board board.toml --port /dev/ttyACM0 --output backup.bin
   $ nanoflash flash --board board.toml --port /dev/ttyACM0
   ```

   A USB board (`dfu`, `picoboot` or `flip`) has no port: leave `--port` out, and use
   `detect --protocol <protocol>`. An STM32 over its serial bootloader needs `--port` and
   `detect --protocol stm32-serial`. A UF2 board has no `detect` and no `read`, and the Nano 33 BLE
   has no `read`: see [Back up the flash](../how-to/back-up-the-flash.md).
3. Check that your application runs after the flash.
4. To test a restore, flash the original firmware again and check that it runs. [Back up the
   flash](../how-to/back-up-the-flash.md) tells what a backup can restore.
5. [Open a new issue](https://github.com/AlixANNERAUD/nanoflash/issues/new) for each board. Put the
   board and the protocol in its title, for example `Hardware test: Blue Pill, stm32-serial`. Write
   in the issue:

   - the board and its chip;
   - the bootloader and the transport (USB, UART bridge, WebUSB);
   - the operating system;
   - each command and its whole output, the version included;
   - whether the application ran after the flash and after the restore.

The maintainer adds the result to the tables of this page, with a link to the issue, and then
closes the issue of a successful test. The issue of a failure stays open until the problem is
corrected.

> **Caution.** Remove serial numbers from what you paste: the output of `detect`, port paths under
> `/dev/serial/by-id` and USB listings can contain them. Do not attach a backup or a recorded
> session: they can contain your data.

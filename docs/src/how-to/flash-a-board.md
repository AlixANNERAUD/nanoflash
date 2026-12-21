# Flash a board

## Flash with a manifest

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

nanoflash checks every image before it erases anything, writes the images and the partition table,
checks what it wrote, and resets the board into its application.

- **Port.** nanoflash uses the only port that suits the board. When several ports suit it, pass
  `--port`.
- **Board.** In a Cargo package with `[package.metadata.nanoflash]`, `--board` is optional. When
  the manifest has several boards and the device cannot tell, pass `--board-identifier`.
- **Speed.** `--baud-rate` changes the speed (460800 through a UART bridge by default). USB-Serial-JTAG
  boards and the ESP32-C2 stay at 115200 baud: see [Espressif](../reference/supported-boards.md#espressif).
- **Verification.** `--no-verify` skips the MD5, CRC-16 or read-back checks.
- **Scripts.** `--json` prints one JSON document. The exit code is 0 on success, 1 for an input
  error, 2 for a device or connection error and 3 when the flash does not read back as written.

## Flash several boards at the same time

Give `--port` once for each board, or `--all-ports` to take every serial port whose USB identity
suits the board of the manifest:

```console
$ nanoflash flash --board boards/esp32-s3.toml --port /dev/ttyUSB0 --port /dev/ttyUSB1
/dev/ttyUSB0: connecting
/dev/ttyUSB1: connecting
...
/dev/ttyUSB1: error: the board did not answer SYNC after 4 resets: check the port and the cable, or hold BOOT (GPIO0) while pressing RESET
...
/dev/ttyUSB0: flashed esp32-s3-devkitc (esp32-s3, 8 MiB)
/dev/ttyUSB0:   0x0  bootloader  21 KiB
/dev/ttyUSB0:   0x8000  partition-table  3 KiB
/dev/ttyUSB0:   0x10000  application  812 KiB
/dev/ttyUSB0: verified
/dev/ttyUSB0: passed
/dev/ttyUSB1: failed
1 of 2 boards flashed
```

Each board has its own checks and its own result: the failure of one board does not stop the
others. The result of a board is printed when its session ends, and a summary comes at the end.
The exit code is the highest one of the failed boards, or 0. With `--json`, the document has one
entry for each port.

> **Caution.** `--all-ports` writes to each selected board that has the chip of the manifest, also
> when it is a different product. A USB identity names a bridge or a chip, not your product: every
> ESP32-S3, ESP32-C3 and ESP32-C6 on USB-Serial-JTAG is `303a:1001`. Unplug the other boards, or
> pass `--port` for each board. With `--erase-all`, the whole flash of each board is erased.

- **What `--all-ports` takes.** Every port whose USB identity is in `application-devices` or
  `bootloader-devices` of the board. nanoflash prints the list before it opens the first port. It
  also resets another device with such an identity, and refuses it before the first erase when its
  chip is not the one of the board. A converter with two ports, such as an FT2232 or a CP2105, gives
  two ports with one identity: `--all-ports` takes both, and one of them fails.
- **Which boards.** Boards with the protocol `espressif`, `stk500v1`, `stk500v2` or
  `stm32-serial` (each already in its bootloader), and `samba` or
  `avr109` boards with `reset = "none"`. A reset at 1200 baud starts a bootloader with another USB
  identity, which nanoflash cannot tell from the one of another board, so the command refuses it.
  It also refuses USB and UF2 boards.
- **A board that leaves the bus.** When a reset makes the board come back, nanoflash takes the
  port with the same USB serial number, also on another path. A board without a serial number of
  its own fails: a port path does not prove which board is behind it. Flash such a board alone.
- **Ctrl-C** stops all the sessions at once. The results already printed stay. A board whose
  session did not end can be partly written: flash it again.

This is tested with recorded sessions and fake ports, not yet with several real boards.

## Find out what is attached

```console
$ nanoflash detect --port /dev/ttyACM0
protocol espressif
chip esp32-s3
flash 8 MiB
usb 303a:1001
secure download mode no
```

Pass `--protocol` when the USB identity of the port does not tell, for example a Nano clone behind a
CH340 bridge.

## Flash an Espressif ELF file

An Espressif board can take an ELF file as the image of its application partition. The command
turns it into an application image with espflash 4.7.

- The partition must have the role `firmware` or `update`.
- The image goes at a multiple of `0x10000`, not below `0x10000`.
- The command writes a temporary file in the temporary directory of the system (`TMPDIR` on Unix)
  and removes it.

Other programs that use the library must provide the conversion themselves.

## Flash an Arduino Nano 33 BLE or SAMD21 board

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

nanoflash touches the port of the sketch at 1200 baud, waits for the port of the bootloader, writes
and checks the images with CRC-16, then resets into the application. The bootloader at the start
of the flash is never written.

If the touch does not start the bootloader, press the reset button of the board twice (the orange
LED pulses) and pass the port of the bootloader.

The SAMD21 bootloader erases more than it writes. [What `flash` erases](../explanation/checks-before-erase.md#sam-ba) describes it.

## Flash an Arduino AVR board

Arduino's AVR boards take the `.hex` file that the Arduino IDE builds.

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

- **Uno, Nano, Pro Mini** (`stk500v1`): a pulse on DTR resets them into Optiboot or the older
  ATmegaBOOT. nanoflash tries 115200 baud, then 57600. Pass `--baud-rate 57600` for a Nano with the
  old bootloader to skip the first try.
- **Mega 2560** (`stk500v2`): its bootloader limits the order of the images. See [What `flash`
  erases](../explanation/checks-before-erase.md#avr).
- **Leonardo, Micro, Pro Micro** (`avr109`): a 1200-baud touch starts Caterina on its own port.
- **Nano Every** (`jtag2updi`): a 1200-baud touch starts the programming firmware of its USB bridge,
  on the selected port. Even with a custom reset, nanoflash does not search for another port
  with the same USB identity. There is no bootloader: the whole 48 KiB of flash is writable.

When the bootloader does not answer, press the reset button just before flashing: the bootloader of
the Uno listens for only about a second after a reset. On the Leonardo, press reset once (the LED
pulses) and pass the port of the bootloader within 8 seconds.

Pages are written whole and read back. The bootloader at the top of the flash is never written.

## Flash an STM32 over its serial bootloader

Set BOOT0 to 1, press reset, then flash through a serial adapter. See [Flash an STM32 over its
serial bootloader](flash-an-stm32-over-serial.md).

## Flash a chip with more flash than the layout

A board whose layout has `size = "detect"` is checked against the minimum of the layout before
connecting, then placed again for the flash that the chip reports:

```console
$ nanoflash flash --board boards/esp32-s3-detect.toml
...
warning: the chip has 0x800000 bytes of flash, more than the minimum of 0x400000 of the layout, so partitions grew: "storage" from 0xe0000 to 0x4e0000 bytes; the bootloader image must be built for this flash size or with flash size detection
flashed esp32-s3-devkitc-detect (esp32-s3, 8 MiB)
```

- Images and erase entries that name a partition follow it, and the partition table is generated
  for the reported size.
- Images and erase entries given by offset, Intel HEX and ELF images and a manifest image of the
  partition table cannot follow the chip. They are refused when they touch a partition that moves,
  or for the table, when any partition grows or moves.
- On an Espressif board, build the bootloader for this flash size or with flash size detection (one
  bootloader per flash size). The chip refuses a bootloader header that names more flash than it
  has.

## Related

- [Erase the flash](erase-the-flash.md)
- [Build one flash image](build-a-flash-image.md)
- [Command line](../reference/command-line.md#nanoflash-flash)
- [Checks before the first erase](../explanation/checks-before-erase.md)

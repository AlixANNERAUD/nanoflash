# Flash an STM32 over its serial bootloader

The ROM of an STM32 has a bootloader that speaks a serial protocol (AN3155 of
STMicroelectronics) on USART pins of the chip. nanoflash writes, checks and reads the flash
through a USB serial adapter. The protocol is `stm32-serial`. The example board is the Blue Pill
with an STM32F103C8.

> **Status.** nanoflash checks this backend against a simulator of the bootloader and against
> transcripts that the simulator made. It has not flashed a real board. Test with a board that you
> can recover, and report what you see.

## Serial bootloader or USB DFU

- Use `stm32-serial` for an STM32F103, whose ROM has no USB bootloader, and for any board that
  you connect with a serial adapter.
- Use [USB DFU](flash-a-dfu-board.md) for a chip whose ROM has a USB bootloader, such as the
  STM32F411 of the WeAct Black Pill. It needs no adapter.

The [supported boards](../reference/supported-boards.md#stm32-serial-bootloader-an3155) lists the
chips. The STM32F42x, F43x, F469 and F479 are not supported.

## Connect the adapter

Use a USB serial adapter with 3.3 V logic levels. Power the board, and connect:

| Adapter | STM32 |
| --- | --- |
| TX | PA10 (RX of USART1) |
| RX | PA9 (TX of USART1) |
| GND | GND |

The bootloader of most chips listens on USART1. AN2606 of STMicroelectronics gives the pins of
each chip.

## Start the bootloader

1. Set BOOT0 to 1.
2. Set BOOT1 to 0.
3. Press the reset button.

A Blue Pill has a jumper for each of BOOT0 and BOOT1.

## Check the connection

```console
$ nanoflash detect --port /dev/ttyUSB0 --protocol stm32-serial
connecting
note: the device ID 0x410 is the one of stm32f101, stm32f102, stm32f103: the bootloader does not tell them apart
note: the board stays in its bootloader
protocol stm32-serial
chip stm32f103
flash 128 KiB
usb 1a86:7523
secure download mode no
```

The output depends on the chip and on the adapter. `detect` does not start the application, so you
can flash next without a reset.

The bootloader gives a device identifier, which several chips share. `chip` is the name of the
family, such as `stm32f103`, not the part number.

## Write the manifest and the layout

The [examples](https://github.com/AlixANNERAUD/nanoflash/tree/main/examples/stm32-serial-boards)
hold the manifest and the layout of the Blue Pill.

```toml
[[board]]
identifier = "blue-pill"
protocol = "stm32-serial"
chip = "stm32f103c8"
layout = "blue-pill.layout.toml"
reset = "none"

[[board.image]]
partition = "application"
path = "firmware.bin"
```

- `chip` is the family (`stm32f103`) or a part number that starts with it (`stm32f103c8`).
- The board lists no USB device, because any adapter suits. Give the port with `--port` when the
  host has several.
- The layout must set `base-address = 0x0800_0000` in `[flash]`.
- The chip erases whole pages: 1 KiB or 2 KiB on the STM32F1, and sectors of 16 KiB to 128 KiB on
  the STM32F4. Every image starts on a page, and an erase entry covers whole pages. Two images
  cannot share a page. nanoflash refuses a layout in which another partition starts in the last
  page of an image.
- An STM32F103C8 has 64 KiB of flash in its data sheet. A chip can report more, as in the output
  above. The layout of the example uses 64 KiB only.

## Flash

```console
$ nanoflash flash --board examples/stm32-serial-boards/blue-pill.toml --port /dev/ttyUSB0
connecting
note: the device ID 0x410 is the one of stm32f101, stm32f102, stm32f103: the bootloader does not tell them apart
erasing 0x0..0x400
writing at 0x0
verifying
resetting
flashed blue-pill (stm32f103, 128 KiB)
  0x0  application  300 B
verified
```

nanoflash erases the pages of each image, checks the start of each erased page, writes blocks of
256 bytes, reads them back and starts the application with the `Go` command of the bootloader.
It never sends the command that erases the whole chip. `--erase-all` erases every page up to the
size of the flash. `--baud-rate` sets another rate than 115200.

Then set BOOT0 to 0. The `Go` command does not reset the chip, and BOOT0 still selects what the
next reset starts. To run nanoflash again, set BOOT0 to 1 and press reset.

When nanoflash refuses a flash before it erases, it starts the application too. After a failure
that follows an erase or a write, the board stays in its bootloader, because the flash can be
incomplete. Flash it again.

`nanoflash run` flashes the board and then monitors the same port. It shows the output of an
application that prints on the USART of the adapter.

## Back up the flash

```console
$ nanoflash read --board examples/stm32-serial-boards/blue-pill.toml --port /dev/ttyUSB0 --output backup.bin
```

`read` uses `--partition`, or `--address` with `--size`, as for the other protocols. It starts the
application at the end. A chip with read protection refuses the read.

## Reset the board with DTR and RTS

Some boards connect the lines DTR and RTS of the adapter to the reset pin and to BOOT0. Then the
manifest can start the bootloader with a `custom` reset. The steps depend on the circuit of the
board. This example is for a circuit in which DTR, when set, holds the reset and RTS, when set,
puts BOOT0 to 1:

```toml
reset = { custom = [
  { dtr = true, rts = true, wait = "100 ms" },
  { dtr = false, rts = true, wait = "100 ms" },
] }
```

`true` asserts a line. The level of the pin depends on the adapter and on the circuit.
[Reset sequences](../reference/board-manifest.md#reset-sequences) gives the syntax. The monitor
keeps both lines cleared for a board with the protocol `stm32-serial`. On a circuit in which RTS,
when set, holds the reset and DTR, when set, puts BOOT0 to 1, the monitor can start the boot
loader on Linux and macOS: it clears RTS while DTR is still set.

## Troubleshooting

- **No bootloader answers.** Check BOOT0 (1) and BOOT1 (0), then press reset. Check that TX and RX
  are crossed, that GND is connected, and that the adapter is on the pins of the bootloader. The
  bootloader keeps the first baud rate until the next reset, so press reset after you change
  `--baud-rate`.
- **The bootloader refuses a command, or stops to answer.** Check the wires, reset the board into
  its bootloader and try again. A lower `--baud-rate` can help with long wires.
- **Read protection.** nanoflash connects and `detect` works. It refuses to read, erase, write and
  start the flash. It does not remove the protection, because that erases the whole flash. Use
  STM32CubeProgrammer.
- **Write protection.** The bootloader reports no error for a protected page. nanoflash finds it
  when the page is not blank after its erase, or when the verification fails. It reads only the
  first 256 bytes of an erased page, so an erase entry or `--erase-all` can miss a protected page
  that starts with blank bytes. It does not remove the protection. Use STM32CubeProgrammer.
- **A clone or an unknown chip.** nanoflash refuses a device identifier that it does not know
  (`unknown-chip`). A clone can give the identifier of an STM32 and behave in another way.
  nanoflash is not tested on clones.

## Flash from the browser

The browser package flashes the board over Web Serial, with the same manifest in JSON. The user
chooses the port of the adapter, and starts the bootloader by hand first.

```html
<script type="module">import "nanoflash/button";</script>
<nanoflash-button manifest="firmware/manifest.json" label="Install"></nanoflash-button>
```

The package has no `read`. See [Use the browser package](use-the-browser-package.md).

# Back up the flash

`nanoflash read` copies the flash of a device into a file. Use it before you flash a board, to keep
what the board holds now.

## Read the whole flash

```console
$ nanoflash read --board boards/uno.toml --output backup.bin
connecting
reading 0x0..0x8000
resetting
read flash 0x0..0x8000 (32 KiB) of arduino-uno-r3 (atmega328p) to backup.bin
```

nanoflash connects to the bootloader, reads the flash, and resets the board into its application.
The bootloader area is part of the flash, so it is part of the file.

- **File.** `--output` is required. nanoflash writes the bytes to a temporary file in the same
  directory and renames it when the read is complete. A failed read leaves no file. When the file
  exists, nanoflash refuses before it connects. Pass `--force` to replace it.
- **Port and board.** The options are those of [`flash`](flash-a-board.md): `--port`, `--board`,
  `--board-identifier` and `--baud-rate`.
- **Scripts.** `--json` prints one JSON document. The exit code is 0 on success, 1 for an input
  error (also a protocol that cannot read), 2 for a device or connection error and 3 when the
  device contradicts its own checksum.

## Read a part of the flash

Read one partition of the layout of the board:

```console
$ nanoflash read --board boards/uno.toml --partition bootloader --output bootloader.bin
```

Or read a range:

```console
$ nanoflash read --board boards/uno.toml --address 0x7e00 --size 512 --output bootloader.bin
```

`--partition` and `--address` exclude each other. `--address` needs `--size`, and `--size` needs
`--address`. A layout with `size = "detect"` is placed for the flash that the chip reports before
nanoflash reads a partition. A range must end at or before the end of the flash. On AVR, a range
needs no alignment: nanoflash reads whole pages and keeps the bytes that you asked for.

## What each protocol reads

| Protocol | Reads | How |
| --- | --- | --- |
| `stk500v1`, `stk500v2`, `avr109` | The whole flash, the bootloader included. | One read command for each page. |
| `samba`, SAMD21 chips | The whole flash, the bootloader included. | The `R` command, 63 bytes at a time. A CRC-16 (`Z`) of every block of 4 KiB checks the bytes. |
| `samba`, `nrf52840` (Nano 33 BLE) | Nothing. | The bootloader has no command that reads the flash. Read it with a debug probe. |
| `espressif` | Nothing yet. | Read it with `espflash read-flash` or `esptool read-flash`. |

The command refuses a protocol that cannot read with the error kind `read-not-supported`, before it
sends a read command. The board is reset into its application all the same.

### Speed

The speed depends on the number of commands, because each command waits for its answer.

- **AVR.** One command reads one page: 128 bytes on an Uno and on a Leonardo, 256 bytes on a Mega 2560. The whole flash of an Uno takes 256 reads.
- **SAMD21.** One `R` command reads at most 63 bytes, because the bootloader answers with a longer
  block wrongly. A SAMD21G18A with 256 KiB of flash takes about 4200 `R` commands and 64 `Z`
  commands.

These are counts of commands. No throughput was measured on a real board. The tests run against
emulated bootloaders (see [Run the hardware tests](run-hardware-tests.md)), and a real board
answers at the speed of its serial link.

### The check of the SAMD21

The bootloader of the SAMD21 can answer a read with bytes that are not its flash, for example when
it is protected. After every block of 4 KiB, nanoflash asks the bootloader for the CRC-16 of the
same range and compares it with the CRC-16 of the bytes that it received. When they differ, it
stops with the error kind `read-checksum-mismatch`, nothing of that block is written, and no file
is left. Try again and check the cable.

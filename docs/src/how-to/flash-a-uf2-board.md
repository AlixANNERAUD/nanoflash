# Flash a UF2 board

A UF2 bootloader shows the board as a USB drive. You copy one file to the drive, and the board
restarts with the new firmware. nanoflash builds that file from the images of a board manifest and
copies it to the drive. It works for the Raspberry Pi Pico (RP2040), the Adafruit Feather nRF52840,
SAMD boards with a UF2 bootloader, and boards with an ESP32-S2, ESP32-S3, ESP32-S31 or ESP32-P4 that
run TinyUF2. nanoflash can also write a [Raspberry Pi Pico](flash-an-rp2040-board.md) through the
PICOBOOT interface of its boot ROM, and then reads the flash back to verify it. For a Raspberry Pi
Pico 2 (RP2350), see [Flash an RP2350 board](flash-an-rp2350-board.md) instead.

A UF2 board differs from the other boards in three ways:

- The board has no serial session. nanoflash does not erase, write and read back: it writes one
  file. The bootloader restarts the board after the last block, so the drive goes away.
- nanoflash cannot read back what it wrote. The report says `accepted by the bootloader`, not
  `verified`, and `verified` is `false` in the JSON document. The drive that goes away is the only
  sign that every block arrived.
- `--erase-all` is refused. A UF2 file writes only the blocks that it holds. An erase entry of the
  manifest becomes blocks of `0xFF`. What the bootloader does with the bytes around a block
  depends on the family, as the limits below explain.

## Write the manifest

Give the board the protocol `uf2` and the chip of the board. The chip selects the UF2 family. The
[examples](https://github.com/AlixANNERAUD/nanoflash/tree/main/examples/uf2-boards) have a
Raspberry Pi Pico, a Feather nRF52840 and an ESP32-S3 with TinyUF2.

```toml
[[board]]
identifier = "raspberry-pi-pico"
protocol = "uf2"
chip = "rp2040"
reset = "none"

[[board.image]]
offset = 0x0
path = "firmware.bin"
```

- The offset is from the start of the flash. nanoflash adds the base address of the flash: the
  `base-address` of the layout, or the address of the family without a layout (`0x10000000` for the
  RP2040).
- A chip that the table does not know needs the number of its family:
  `chip = "uf2:0x12345678"`. The numbers are in
  [uf2families.json](https://github.com/microsoft/uf2/blob/master/utils/uf2families.json).
  nanoflash does not know how the bootloader of such a family erases flash, so it refuses a file
  with more than one segment and names the addresses of the segments. It also cannot check that
  the bootloader keeps the rest of the last unit after the image: the bootloader can erase it, and
  nanoflash does not pad it.
- Every image starts on 4 KiB. A segment of the file starts on the erase unit of the family for
  the RP2040 and the SAMD51 (4 KiB and 8 KiB), and on the block of 256 bytes for the other
  families. nanoflash refuses an image or an erase entry that starts elsewhere, before it writes
  anything. An erase entry also has a size that is a multiple of the erase unit, and it starts
  on the unit even when it follows an image in the same unit.
- The RP2040 and the SAMD51 lose the bytes around a block, so nanoflash pads each segment with
  `0xFF` to the end of its last erase unit. The RP2040 boot ROM decides whether to erase from the
  number of the block: it has one bit for each group of 16 block numbers, and at the first block
  of a group it erases the 4 KiB sector of the address of that block. A segment that ends inside
  a sector would make the next segment share a group of block numbers, and the sector of the
  next segment would not be erased. The SAMD51 bootloader erases a whole block of 8 KiB at the
  first row that differs. With a layout, nanoflash refuses a file whose padding reaches another
  partition, at the end of a segment or in a gap inside it, and names both partitions. End the
  image on the unit, or move the partition.
- The other families keep the bytes that the file does not hold, so nanoflash does not pad their
  segments to the erase unit. The Adafruit bootloader of the nRF52840 and the nRF52833, and
  TinyUF2 on the ESP32 chips, read a page into a cache, patch the block in and write the page
  back. The SAMD21 bootloader erases and writes one row of 256 bytes for each block. On every
  family the bootloader writes whole blocks of 256 bytes, so the rest of the last block of a
  segment is `0xFF` in the file and on the board. With a layout, nanoflash refuses a segment
  whose last block reaches another partition.
- A family with a non-zero base address (the RP2040) needs a layout with the same `base-address`,
  or no layout. nanoflash refuses another base address.
- On the ESP32 chips the file holds one image, and TinyUF2 writes it to the partition `ota_0`.
  When the board has a layout, the image must be in the partition with the role `update` and the
  slot 0, and nanoflash refuses any other partition.
- The reset `none` means that you enter the bootloader yourself. The reset `uf2-touch-1200` makes
  nanoflash touch the serial port of the running firmware at 1200 baud. Use it only when the
  firmware restarts into the bootloader at that rate.

## Flash through the drive

Put the board in its UF2 bootloader. The Pico needs the BOOTSEL button held while you plug it in.
The Feather needs two presses of the reset button.

```console
$ nanoflash flash --board boards/pico.toml
connecting
writing at 0x0
resetting
warning: a UF2 bootloader restarts after it takes the file, so nothing was read back: ...
flashed raspberry-pi-pico (rp2040)
  0x0  image at 0x0  40 KiB
accepted by the bootloader (a UF2 bootloader cannot be read back)
```

When every board of the manifest has the protocol `uf2`, `flash` writes through a drive. The
command finds the drive among the FAT drives that the system mounted: it keeps the ones that have
a file `INFO_UF2.TXT`, and it waits up to 2 seconds for one to appear.

- **Several drives.** When two drives have an `INFO_UF2.TXT`, pass `--volume <directory>`.
- **No drive.** The error says how to enter the bootloader. On Linux without a desktop, mount the
  drive yourself: `udisksctl mount -b /dev/disk/by-label/RPI-RP2`. nanoflash mounts nothing.
- **The board.** The `Board-ID` of `INFO_UF2.TXT` names the chip (`RPI-RP2` is the RP2040, a
  `Board-ID` that starts with `ESP32S3-` is the ESP32-S3). With several boards in the manifest,
  nanoflash takes the one of that chip, or you pass `--board-identifier`.
- **The 1200-baud touch.** With `reset = "uf2-touch-1200"` and no drive, the command touches the
  serial port of the board (`--port`, or the application devices of the manifest), then waits up
  to 10 seconds for the drive.
- **The drive stays.** When the drive is still there 10 seconds after the copy, the command fails:
  the bootloader did not take the file. Check the family and the addresses of the images.

## Build the file without a board

```console
$ nanoflash image build --board boards/pico.toml --format uf2 --output pico.uf2
wrote 81920 bytes to pico.uf2
```

Copy `pico.uf2` to the drive yourself. The browser package builds the same file for a download:
see [`buildUf2`](../reference/browser-api.md).

## Use a UF2 file as an image

CircuitPython and MicroPython ship their firmware as `.uf2` files. Name the file in the manifest
as any other image. nanoflash reads the file when it starts with the UF2 magic number or has the
name extension `.uf2`, skips the blocks of other families, and refuses overlapping blocks that
hold different data. The file works for every protocol: nanoflash turns it into the image that it
describes. A file of the memory map must start at the base address of the flash plus the offset of
the image. The file must be for the chip of the board: nanoflash refuses a file for another
family. The image works through a UF2 drive too.

A UF2 file can have gaps between its blocks. Through a UF2 drive, nanoflash copies only the blocks
of the file, so a gap stays as it is on the board. There are two exceptions. On every family, the
rest of the last block of 256 bytes of a segment is `0xFF`. On the RP2040 and the SAMD51, the part
of a gap that lies inside the last erase unit of a segment is padded with `0xFF`, because the
bootloader loses it. For every other protocol the image is flat, and nanoflash writes all the
gaps as `0xFF`.

## Check TinyUF2 on an ESP32-S3-DevKitC-1

TinyUF2 is an open source bootloader of Adafruit for the ESP32-S2, ESP32-S3, ESP32-S31 and
ESP32-P4. It keeps
itself in the partition `uf2` (a factory application) and writes every UF2 file to the partition
`ota_0`. The manifest `examples/uf2-boards/esp32-s3-tinyuf2.toml` has two boards: one installs
TinyUF2 through the ROM loader of the chip, the other writes an application through the drive.

nanoflash has not run these steps on a board. The text states which facts come from where, and
which results you must check.

### What you need

- An ESP32-S3-DevKitC-1. TinyUF2 publishes one archive for this board, built for 8 MiB of flash
  (`partitions-8MB.csv`). A board with 16 MiB or 32 MiB of flash runs it too, and the flash beyond
  8 MiB stays unused. nanoflash refuses only a chip that has less flash than the layout.
- The USB cable on the port labelled `USB`, the one of the chip. The other port is a serial bridge.
- A way into the ROM loader by hand. nanoflash resets the board into the ROM loader by itself
  only when the current firmware shows the USB-Serial-JTAG port `303a:1001`. A board with other
  firmware, TinyUF2 itself (`303a:7002`) included, does not. Hold BOOT, press RESET, then release
  BOOT: the chip is in the ROM loader and shows `303a:1001`. Do this when a command of steps 2, 3
  or 7 cannot find the port.
- The archive `tinyuf2-espressif_esp32s3_devkitc_1-0.36.0.zip` of the
  [TinyUF2 release 0.36.0](https://github.com/adafruit/tinyuf2/releases/tag/0.36.0), unpacked into
  `examples/uf2-boards/tinyuf2/`. The manifest holds the SHA-256 digest of each file that it uses,
  so nanoflash refuses another release.

### 1. Check the files offline

```console
$ nanoflash layout check --manifest examples/uf2-boards/esp32-s3-tinyuf2.toml \
    --board-identifier esp32-s3-tinyuf2
$ nanoflash image build --board examples/uf2-boards/esp32-s3-tinyuf2.toml \
    --board-identifier esp32-s3-tinyuf2-install --output install.bin
$ cmp install.bin examples/uf2-boards/tinyuf2/combined.bin
```

The `cmp` command prints nothing: the image that nanoflash builds from the manifest is the file
`combined.bin` of the release, byte for byte. The partition table that nanoflash writes for the
layout is the file `partition-table.bin` of the release. The command
`nanoflash image build --format uf2` on the board `esp32-s3-tinyuf2` gives a file that equals
`blinky.uf2` of the release.

### 2. Back up the flash

```console
$ nanoflash read --board examples/uf2-boards/esp32-s3-tinyuf2.toml \
    --board-identifier esp32-s3-tinyuf2-install --output backup.bin
```

The command reads the whole flash that the chip reports, with the ROM command `READ_FLASH_SLOW`,
which returns 64 bytes for each command: 131072 commands for 8 MiB. The time is that number
times the round trip of one command over the USB, which nobody has measured on this board. The
estimate of about 7 minutes is computed from the speed of a serial bridge at 460800 baud. This
board uses the USB-Serial-JTAG port, to which the baud rate does not apply, so the real time can
differ much. The time doubles on a board with 16 MiB of flash, and quadruples with 32 MiB. The
backup is the way back to the state that the board had before. Keep it.

### 3. Install TinyUF2

```console
$ nanoflash flash --board examples/uf2-boards/esp32-s3-tinyuf2.toml \
    --board-identifier esp32-s3-tinyuf2-install
```

The command writes the bootloader at `0x0`, the partition table at `0x8000`, the initial
`otadata` at `0xe000` and TinyUF2 at `0x410000`. These are the offsets of the file `flash_args` of
the release. It verifies the writes with MD5 and resets the board.

Expected: the board starts TinyUF2, because no application exists yet, and the drive `S3DKC1BOOT`
appears (`UF2_VOLUME_LABEL` of the board in TinyUF2). The USB identity changes from `303a:1001`
to `303a:7002`.

### 4. Read the drive

Mount the drive if the system does not. Print its file `INFO_UF2.TXT`:

```console
$ cat /run/media/$USER/S3DKC1BOOT/INFO_UF2.TXT
```

Expected: a line `Board-ID: ESP32S3-DevKitC-v1.1`. nanoflash uses the start of that line to find the
chip `esp32-s3`. If the line differs, stop and send the text to the maintainers.

### 5. Write an application through the drive

```console
$ nanoflash flash --board examples/uf2-boards/esp32-s3-tinyuf2.toml \
    --board-identifier esp32-s3-tinyuf2
```

nanoflash writes the file `NANOFLASH.UF2`: one image from address 0 for the family
`0xc47e5767`. TinyUF2 writes it to `ota_0` and sets `ota_0` as the boot partition.

Expected:

- The command prints `accepted by the bootloader` and exits with 0.
- The drive goes away within 10 seconds.
- The board restarts and runs `blinky.uf2`, the test application of TinyUF2: the RGB LED blinks
  twice in orange (the value `cc6600`), then pauses.
- TinyUF2 drives the RGB LED on GPIO38, as the board v1.1 has it. The board v1.0 has it on GPIO48,
  so on a board v1.0 the LED stays dark, and you cannot see the colours of this text. Check the
  drive and the USB identity instead.

If the drive stays, the command fails after 10 seconds. Write down the output and the state of the
LED.

### 6. Enter the bootloader again

TinyUF2 starts the application when it finds one. To get the drive back on this board:

1. Press the RESET button.
2. Wait until the RGB LED is purple.
3. Press the BOOT button (GPIO0) within about 0.5 seconds after the reset. TinyUF2 looks at the
   button for 500 ms (`UF2_DETECTION_DELAY_MS`) and shows the purple colour during that time.

Do not hold BOOT while you press RESET: that starts the ROM loader of the chip, not TinyUF2. After
step 3, the drive appears again and you can repeat step 5 with your own `.bin` or `.uf2` file: put
its path in the image of the board `esp32-s3-tinyuf2`.

### 7. Go back to the normal state

Choose one of these ways.

- **Remove TinyUF2.** Hold BOOT, press RESET, then release BOOT: the chip is in its ROM loader
  (`303a:1001`). Restore the backup with a board that writes it at offset 0:

  ```toml
  [[board]]
  identifier = "esp32-s3-restore"
  protocol = "espressif"
  chip = "esp32-s3"
  reset = "espressif-usb-serial-jtag"
  application-devices = [{ vendor = 0x303a, product = 0x1001 }]
  bootloader-devices = [{ vendor = 0x303a, product = 0x1001 }]

  [[board.image]]
  offset = 0x0
  path = "backup.bin"
  ```

  ```console
  $ nanoflash flash --board restore.toml
  ```

  The two device lines let nanoflash find the port. Without them, pass `--port` with the serial
  port of the chip.

- **Keep TinyUF2.** Write your own firmware through the drive (step 6). TinyUF2 stays in `uf2`,
  and `idf.py flash` or a write of the whole flash removes it, as the README of TinyUF2 says.

### What to report

For every step, write down the command, its output and what the board did. These results settle
the questions that the tests cannot: the text of `INFO_UF2.TXT`, the time that the drive needs to
appear and to go away, and whether the file copy ends without an error on your system.

### Sources

All facts about TinyUF2 are from its release 0.36.0 (published on 2026-10-29), the source tree at
https://github.com/adafruit/tinyuf2, and its release archive. nanoflash contains no code from it.

| Fact | File of TinyUF2 |
| --- | --- |
| Partition table of 8 MiB: `ota_0` at `0x10000` (2048 KiB), `uf2` at `0x410000` | `ports/espressif/partitions-8MB.csv` |
| Offsets of the four files of the release | `flash_args` in the release archive |
| USB identity `303a:7002`, `Board-ID` `ESP32S3-DevKitC-v1.1`, volume `S3DKC1BOOT` | `ports/espressif/boards/espressif_esp32s3_devkitc_1/board.h` |
| Entry with GPIO0, UF2 file at address 0, writes to `ota_0` | `ports/espressif/README.md` |
| Family of the ESP32-S3 `0xc47e5767` | `uf2families.json` of the [UF2 specification](https://github.com/microsoft/uf2) |
| The test application and its colour | `apps/blinky/src/blinky.c` |
| LED on GPIO38 (v1.1) or GPIO48 (v1.0), button on GPIO0 | `ports/espressif/boards/espressif_esp32s3_devkitc_1/board.h` |
| Detection time of 500 ms and the purple colour | `ports/espressif/bootloader_components/main/bootloader_start.c` |
| Supported chips (ESP32-S2, ESP32-S3, ESP32-S31, ESP32-P4), family numbers | `ports/espressif/README.md` |

# Flash a UF2 board

A UF2 bootloader shows the board as a USB drive. You copy one file to the drive, and the board
restarts with the new firmware. nanoflash builds that file from the images of a board manifest and
copies it to the drive. It works for the Raspberry Pi Pico (RP2040), the Adafruit Feather nRF52840,
SAMD boards with a UF2 bootloader, and ESP32 boards that run TinyUF2.

A UF2 board differs from the other boards in three ways:

- The board has no serial session. nanoflash does not erase, write and read back: it writes one
  file. The bootloader restarts the board after the last block, so the drive goes away.
- nanoflash cannot read back what it wrote. The report says `accepted by the bootloader`, not
  `verified`, and `verified` is `false` in the JSON document. The drive that goes away is the only
  sign that every block arrived.
- `--erase-all` is refused. A UF2 file writes only the blocks that it holds. An erase entry of the
  manifest becomes blocks of `0xFF`.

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
the image. The image works through a UF2 drive too.

## Check TinyUF2 on an ESP32-S3-DevKitC-1

TinyUF2 is an open source bootloader of Adafruit for the ESP32-S2, ESP32-S3 and ESP32-P4. It keeps
itself in the partition `uf2` (a factory application) and writes every UF2 file to the partition
`ota_0`. The manifest `examples/uf2-boards/esp32-s3-tinyuf2.toml` has two boards: one installs
TinyUF2 through the ROM loader of the chip, the other writes an application through the drive.

nanoflash has not run these steps on a board. The text states which facts come from where, and
which results you must check.

### What you need

- An ESP32-S3-DevKitC-1 with 8 MiB of flash. A board with another flash size needs the archive and
  the layout of that size. TinyUF2 keeps one release archive for each board.
- The USB cable on the port labelled `USB`, the one of the chip. The other port is a serial bridge.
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

The read takes about 7 minutes (computed from the speed of the ROM command `READ_FLASH_SLOW`).
The backup is the way back to the state that the board had before. Keep it.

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
  twice, then pauses.

If the drive stays, the command fails after 10 seconds. Write down the output and the state of the
LED.

### 6. Enter the bootloader again

TinyUF2 starts the application when it finds one. To get the drive back on this board:

1. Press the RESET button.
2. Wait until the RGB LED is purple.
3. Press the BOOT button (GPIO0).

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

  [[board.image]]
  offset = 0x0
  path = "backup.bin"
  ```

  ```console
  $ nanoflash flash --board restore.toml
  ```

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
| The test application | `apps/blinky/src/blinky.c` |

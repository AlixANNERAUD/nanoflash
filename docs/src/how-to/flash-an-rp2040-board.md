# Flash a Raspberry Pi Pico (RP2040)

The RP2040 is the chip of the Raspberry Pi Pico, the Pico W and many other boards. When the chip is
in BOOTSEL mode, its boot ROM speaks PICOBOOT, a USB protocol of Raspberry Pi. nanoflash erases,
writes and checks the flash through it, from the command line and from the browser. Only the command
line can save the flash to a file (`read`).

> **Status.** nanoflash checks the PICOBOOT backend against a simulator of the boot ROM and against
> transcripts that the simulator made. Nobody has tested it on a real board. The commands, the USB
> identity and the memory map come from the source of the boot ROM. Test with a board that you can
> recover, and report what you see.

A bad flash does not lock an RP2040: the boot ROM is read-only, and the button BOOTSEL always starts
it.

## PICOBOOT or the drive

BOOTSEL mode also shows a drive that takes UF2 files. nanoflash can use both:

| | Protocol `picoboot` | Protocol `uf2` |
| --- | --- | --- |
| Check after the write | Reads the flash back and compares it. | None: the board accepts the file. |
| `read` and `--erase-all` | Yes | No |
| Browser | Writes the flash over WebUSB. | Builds a file that the user copies to the drive. |
| Entry without a button | No | Yes, when the application supports the 1200-baud touch. |

This guide is for `picoboot`. For the drive, see [Flash a UF2 board](flash-a-uf2-board.md).

## Write the manifest and the layout

Give the board the protocol `picoboot` and the chip `rp2040`. The
[examples](https://github.com/AlixANNERAUD/nanoflash/tree/main/examples/picoboot-boards) hold the
manifest and the layout of the Raspberry Pi Pico.

```toml
[[board]]
identifier = "raspberry-pi-pico"
protocol = "picoboot"
chip = "rp2040"
layout = "raspberry-pi-pico.layout.toml"
reset = "none"
bootloader-devices = [{ vendor = 0x2e8a, product = 0x0003 }]

[[board.image]]
partition = "application"
path = "firmware.uf2"
```

```toml
[flash]
size = "2 MiB"
alignment = "4 KiB"
base-address = 0x1000_0000

[[partition]]
name = "application"
role = "firmware"
offset = 0
size = "1536 KiB"

[[partition]]
name = "storage"
role = "storage"
size = "512 KiB"
```

- **The size.** The boot ROM does not tell the size of the flash. The Raspberry Pi Pico has 2 MiB,
  and other boards have up to 16 MiB: read it in the documentation of the board. nanoflash refuses a
  flash that repeats itself before the end of what it erases and writes. This check has
  [limits](flash-an-rp2350-board.md#the-size-of-the-flash). They are the same for both chips, but the
  RP2040 always permits the reads.
- **The base address.** `base-address` must be `0x1000_0000`, the address of the flash in the memory
  map of the RP2040.
- **The sectors.** PICOBOOT erases sectors of 4 KiB. Every image starts on a sector, and nanoflash
  refuses a layout in which another partition starts in the last sector of an image.
- **The reset.** `none` is the only reset that the protocol accepts, and the default one.

The image is a binary, UF2, Intel HEX or ELF file. The browser package does not read ELF files.
nanoflash reads the blocks of the family RP2040 (`0xe48bff56`) of a UF2 file, and refuses the file of
another chip. The first address of the image is `0x10000000` plus the offset of the image. A build
for the RAM is refused.

The boot ROM starts an application only when the first 256 bytes of the flash are a second stage
bootloader with a correct checksum. The Pico SDK and the Rust crate `rp2040-boot2` give one.
nanoflash does not check it: a flash without it is verified, and the board goes back to BOOTSEL
mode.

## Enter BOOTSEL mode

Hold the button BOOTSEL while you plug the board in, then release the button. The board shows the
USB device `2e8a:0003`. Check that the host sees it:

```console
$ nanoflash detect --protocol picoboot
connecting
note: found an RP2040, revision B2; the boot ROM does not tell the size of the flash
protocol picoboot
chip rp2040
flash unknown
writable to 0x1000000
usb 2e8a:0003
```

`writable to` is the end of the flash addresses of the RP2040, 16 MiB, not the size of the flash
chip. `detect` writes nothing. The board stays in BOOTSEL mode, and its drive takes files.

## Flash

```console
$ nanoflash flash --board examples/picoboot-boards/raspberry-pi-pico.toml
connecting
note: found an RP2040, revision B2; the boot ROM does not tell the size of the flash
erasing 0x0..0x1000
writing at 0x0
verifying
resetting
flashed raspberry-pi-pico (rp2040, unknown flash size)
  0x0  application  300 B
verified
```

The options, the exclusive access to the drive and the transcripts are the same as for the RP2350:
see [Flash an RP2350 board](flash-an-rp2350-board.md#flash). These points are different:

- **The erase.** The boot ROM of the RP2040 does not tell that an erase failed. nanoflash reads the
  sectors back after each erase command, and stops when a byte is not `0xFF`.
- **The reset.** nanoflash asks the boot ROM to start the application with the command `REBOOT`.
  When that fails after a good flash, the report has the warning `reset-failed`: unplug the board and
  plug it in again.
- **One slot.** The RP2040 has no partition table and no `REBOOT2`, so the point "Two slots" does not
  apply.
- **A refused command.** The status `PICOBOOT_NOT_PERMITTED` does not exist on the RP2040.
- **Several boards.** The boot ROM makes the USB serial number from its own version, so two chips of
  one revision have the same one. `--usb-device` cannot tell them apart: plug one board at a time.
- **The other chip.** nanoflash reads the version of the boot ROM before the first erase, and refuses
  the flash when the chip of the board entry is not the connected chip. It cannot tell that a binary,
  Intel HEX or ELF file is a build for the other chip.

`run` refuses the board: the boot ROM has no serial port. To read the flash, use `read` as for the
[RP2350](flash-an-rp2350-board.md#back-up-the-flash).

## Flash from the browser

The browser package flashes the board over WebUSB, with the same manifest in JSON. The user puts the
board in BOOTSEL mode, clicks and chooses the device. The board keeps its USB identity until the end
of the flash, so there is no second click.

```html
<script type="module">import "nanoflash/button";</script>
<nanoflash-button manifest="firmware/manifest.json" label="Install"></nanoflash-button>
```

The browsers, the options and the hint of the button are the same as for the
[RP2350](flash-an-rp2350-board.md#flash-from-the-browser).

## Give access to the device

**Linux.** A normal user cannot open the device. Add a rule that gives access, for example in
`/etc/udev/rules.d/50-rp2040.rules`:

```text
SUBSYSTEM=="usb", ATTRS{idVendor}=="2e8a", ATTRS{idProduct}=="0003", TAG+="uaccess"
```

Reload the rules with `sudo udevadm control --reload-rules && sudo udevadm trigger`, then unplug the
board and plug it in again in BOOTSEL mode.

**Windows.** The boot ROM of the RP2040 does not have the descriptors that make Windows load the
WinUSB driver, unlike the boot ROM of the RP2350. Install WinUSB for the PICOBOOT interface, `RP2
Boot (Interface 1)`, with [Zadig](https://zadig.akeo.ie/). Leave the interface 0 as it is: it is the
drive. The browser needs this driver too. Nobody checked these steps with nanoflash.

**macOS.** No driver and no rule is necessary.

# Flash an RP2350 board

The RP2350 has a boot ROM that speaks PICOBOOT, a USB protocol of Raspberry Pi, when the chip is in
BOOTSEL mode. The board shows a USB device, not a serial port, and nanoflash erases, writes and
reads the flash through it. The example board is the Raspberry Pi Pico 2.

> **Status.** nanoflash checks the PICOBOOT backend against a simulator of the boot ROM and against
> transcripts that the simulator made. Nobody has tested it on a real board. The commands, the USB
> identity and the memory map come from the RP2350 datasheet and from the source of the boot ROM.
> Test with a board that you can recover, and report what you see.

An RP2350 board differs from the other boards in four ways:

- The device is a USB device. `flash`, `read` and `detect` find it by its USB identity, not by a
  serial port. `--usb-device` replaces `--port`.
- You start BOOTSEL mode by hand. nanoflash cannot restart an application into BOOTSEL mode.
- The boot ROM does not tell the size of the flash. The layout gives it, and nanoflash cannot always
  find an error in it (see [The size of the flash](#the-size-of-the-flash)).
- BOOTSEL mode also shows a drive that takes UF2 files. nanoflash does not use this drive. It reads
  a UF2 file and writes its content through PICOBOOT, then reads the flash back to verify it.

`run` refuses an RP2350 board. The boot ROM has no serial port, so nanoflash cannot watch the
application. The RP2040 has PICOBOOT too, but nanoflash refuses it: write an RP2040 through its
drive, see [Flash a UF2 board](flash-a-uf2-board.md).

## Write the manifest and the layout

Give the board the protocol `picoboot` and the chip `rp2350`. The
[examples](https://github.com/AlixANNERAUD/nanoflash/tree/main/examples/picoboot-boards) hold the
manifest and the layout of the Pico 2.

```toml
[[board]]
identifier = "raspberry-pi-pico-2"
protocol = "picoboot"
chip = "rp2350"
layout = "raspberry-pi-pico-2.layout.toml"
reset = "none"
bootloader-devices = [{ vendor = 0x2e8a, product = 0x000f }]

[[board.image]]
partition = "application"
path = "firmware.uf2"
```

```toml
[flash]
size = "4 MiB"
alignment = "4 KiB"
base-address = 0x1000_0000

[[partition]]
name = "application"
role = "firmware"
offset = 0
size = "3 MiB"

[[partition]]
name = "storage"
role = "storage"
size = "1 MiB"
```

- `bootloader-devices` lists the USB identity of the board in BOOTSEL mode: `2e8a:000f`. The OTP
  memory of the chip can give the boot ROM another identity. List that one instead.
- `base-address` must be `0x1000_0000`, the address of the flash in the memory map of the RP2350.
  nanoflash refuses a layout with another address before it opens the PICOBOOT interface. The
  offsets of the layout are from the start of the flash.
- PICOBOOT erases sectors of 4 KiB. Every image starts on a sector, and an erase entry covers whole
  sectors. nanoflash erases the last sector of an image whole, so it refuses a layout in which
  another partition starts in that sector.
- The boot ROM lets PICOBOOT use the first 16 MiB of flash, unless the OTP memory of the chip
  (`FLASH_DEVINFO`) gives another size. nanoflash reads that limit when it connects, and refuses an
  image or an erase entry that ends after it.
- `none` is the only reset that the protocol accepts, and the default one.
- A manifest with a USB board and serial boards needs `--board-identifier`.

## Images

| Image | What nanoflash does |
| --- | --- |
| Binary | Writes it as it is. |
| UF2 | Reads the blocks of the one image family of the file: Arm secure `0xe48bff59`, RISC-V `0xe48bff5a` or Arm non-secure `0xe48bff5b`. A file without an image family (the families absolute `0xe48bff57` and data `0xe48bff58`) is read whole. |
| Intel HEX, ELF | Decodes it, as for the other protocols. The browser package does not read ELF files. |

- nanoflash refuses a UF2 file with images for several families. The boot ROM of the drive writes
  the image of the architecture that runs, and nanoflash cannot tell which one runs.
- nanoflash refuses a UF2 file that has blocks of the family data beside an image. Put the data in a
  file of its own.
- nanoflash skips the block that the build tools put first in a UF2 file for the RP2350 (the
  family absolute, at `0x10ffff00`, with a tag that tells the boot ROM to ignore it). The block is
  for the erratum RP2350-E10 of the chip, and it is not a part of the firmware.
- The first address of the image is `0x10000000` plus the offset of the image. A build for the RAM
  is refused.
- The gaps between the parts of the image are written as `0xFF`.
- The boot ROM starts an application only when its first 4 KiB hold an image definition block. The
  Pico SDK and the Rust crates for the RP2350 can add this block. nanoflash does not check it: a
  flash without it is verified, and the board goes back to BOOTSEL mode.

## Enter BOOTSEL mode

Hold the button BOOTSEL while you plug the board in, then release the button. The board shows the
USB device `2e8a:000f`. Check that the host sees it:

```console
$ nanoflash detect --protocol picoboot
connecting
note: found an RP2350, revision A2, chip identifier 0x5aa5c3d200040927; the boot ROM does not tell the size of the flash
protocol picoboot
chip rp2350
flash unknown
writable to 0x1000000
usb 2e8a:000f
```

`writable to` is the limit of the boot ROM, not the size of the flash chip. `detect` writes nothing,
and the board stays in BOOTSEL mode. At the end `detect` releases the exclusive access to the flash,
so the drive of the board takes files again. For a board with another USB
identity, pass `--protocol picoboot --usb-device VENDOR:PRODUCT`.

## Flash

```console
$ nanoflash flash --board examples/picoboot-boards/raspberry-pi-pico-2.toml
connecting
note: found an RP2350, revision A2, chip identifier 0x5aa5c3d200040927; the boot ROM does not tell the size of the flash
erasing 0x0..0x1000
writing at 0x0
verifying
resetting
flashed raspberry-pi-pico-2 (rp2350, unknown flash size)
  0x0  application  300 B
verified
```

- **The device.** nanoflash uses the only USB device that the board lists. When several devices
  match, pass `--usb-device VENDOR:PRODUCT:SERIAL`, with the numbers in hexadecimal. When none
  matches, the error lists the USB devices that the host found.
- **The drive.** nanoflash takes the exclusive access to the flash, so that the boot ROM refuses the
  writes of the drive. Do not copy a file to the drive during a flash. The drive takes files again
  when nanoflash releases the access or when the board restarts.
- **The erase.** nanoflash erases the sectors of each image, at most 64 KiB for each command.
  `--erase-all` erases the flash that the layout describes, and needs a layout.
- **The verify.** nanoflash reads the flash back and compares it. `--no-verify` skips the read.
- **The reset.** At the end nanoflash asks the boot ROM to start the application (`REBOOT2`). When
  that fails after a good flash, the report has the warning `reset-failed`: unplug the board and
  plug it in again. A failed flash also tries to start the application, and keeps the error.
- **Two slots.** After a good flash the start is a flash update, with the lowest address that
  nanoflash wrote. On a chip whose partition table has an A/B pair, the boot ROM then prefers the
  slot that starts at that address, and can erase the first sector of the other slot, so that the
  other slot does not start again. After a write to slot A, it erases slot B only when B has a newer
  version. After a write to slot B, it erases slot A when A has the same version or a newer one. Two
  images without a version have the same version. An image of the type "try before you buy" can start
  too, and the erase then waits until the image confirms itself. On a chip without a partition table,
  the start is a normal one.
- **A refused command.** The error names the command, the address and the status of the boot ROM.
  `PICOBOOT_NOT_PERMITTED` has three possible causes: the address is after the limit of the boot
  ROM, the partition table of the chip does not permit the access, or the OTP memory or the secure
  boot configuration does not permit it. The boot ROM checks each sector and each page, so an earlier
  part of the flash can be erased or written already.
- **A trace.** `--record <file>` writes the USB transfers of the session to a transcript, and
  `--replay <file>` plays one back without a device.

## The size of the flash

The flash is a chip next to the RP2350, and the boot ROM does not tell its size. nanoflash uses the
size of the layout. Read the size in the documentation of the board. A layout with
`size = "detect"` stays at its minimum, with the warning `flash-size-not-detected`.

A flash chip ignores the address bits that it does not have, so an address after its end is an
address at its start. A layout that is too large can make nanoflash write over the start of the
flash. Before the first erase, nanoflash reads the flash and compares it with itself at each power
of two, from 64 KiB to the end of what it erases and writes. It refuses the flash when the chip
repeats itself, and the error gives the size of the layout and the size at which the chip repeats.

This check has limits:

- **An erased chip.** It shows nothing, and the flash goes on. The verify can find the error later,
  after the write.
- **A chip with little data.** nanoflash compares 16 sectors for each size. When each of
  them holds one repeated byte, as an erased sector does, the check shows nothing, even if other
  sectors hold data.
- **A chip with the same data in both halves.** It looks like a chip of half its size, and nanoflash
  refuses it. Erase the chip, then try again.
- **A chip that does not permit the reads.** nanoflash says so in a message and goes on.

## Back up the flash

```console
$ nanoflash read --board examples/picoboot-boards/raspberry-pi-pico-2.toml --output backup.bin
```

`read` uses the same options as for the other protocols: `--partition`, or `--address` with
`--size`. Without them it reads the flash that the layout describes. It starts the application at
the end.

## Flash from the browser

The browser package flashes an RP2350 board over WebUSB, with the same engine compiled to
WebAssembly. It takes the same manifest, in JSON, and reads binary, Intel HEX and UF2 images.

```html
<script type="module">import "nanoflash/button";</script>
<nanoflash-button manifest="firmware/manifest.json" label="Install"></nanoflash-button>
```

- **One click.** The user puts the board in BOOTSEL mode, clicks and chooses the device. The board
  keeps its USB identity until the end of the flash, so there is no second click.
- **`detect`.** `detect({ protocol: "picoboot" })` asks the user for a device, by default
  `2e8a:000f` or `2e8a:0003`. The second one is an RP2040: the error says to write it through its
  drive.
- **The options.** `baudRate` is refused: a USB device has none. There is no `read`.
- **The browsers.** WebUSB exists in Chrome, Edge and Opera, on a secure origin (`https:` or
  `localhost`). Firefox and Safari do not have it: use the command. A page in an iframe needs
  `allow="usb"`.
- **Tested.** The Node tests of the package replay the transcripts of the simulator through a mocked
  `USBDevice`. Nobody has flashed an RP2350 board from a browser yet.
- **The button hint.** When the device chooser closes without a device, `<nanoflash-button>` shows
  a short hint to enter bootloader mode. Set the `bootloader-hint` attribute to replace or
  translate the text, or set it to `""` to hide the hint.

## Linux: udev rule

A normal user cannot open the device. Add a rule that gives access, for example in
`/etc/udev/rules.d/50-rp2350.rules`:

```text
SUBSYSTEM=="usb", ATTRS{idVendor}=="2e8a", ATTRS{idProduct}=="000f", TAG+="uaccess"
```

Reload the rules with `sudo udevadm control --reload-rules && sudo udevadm trigger`, then unplug
the board and plug it in again in BOOTSEL mode. With a system that has no `uaccess` support, use
`MODE="0660", GROUP="<group>"` with a group that you are in. The rule is for the browser too.
nanoflash claims the PICOBOOT interface only and never detaches a kernel driver.

## Windows and macOS

The source of the boot ROM has the descriptors that make Windows load the WinUSB driver for the
PICOBOOT interface, so no driver should be necessary. Nobody checked this with nanoflash. If the
host cannot open the device, install WinUSB for the PICOBOOT interface with
[Zadig](https://zadig.akeo.ie/), and leave the interface of the drive as it is. macOS needs no driver
and no rule.

## Check against the simulator

The tests replay the transcripts in `crates/nanoflash/tests/transcripts/picoboot` and run the engine
against a simulator with its own model of the boot ROM. The first lines of each transcript say that
it was not recorded on hardware. When you test on a board, record a session with `--record` and
compare the answers of the device with the transcripts.

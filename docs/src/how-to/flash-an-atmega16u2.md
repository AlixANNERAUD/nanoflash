# Flash an ATmega16U2 over FLIP

The ATmega16U2 is the USB-to-serial bridge of many Arduino boards, such as the Mega 2560 Rev3 and
the Uno Rev3. Its USB DFU bootloader speaks FLIP v1, the protocol of Atmel doc7618, not DFU 1.1
with DfuSe. The board shows a USB device, not a serial port, and nanoflash can read, erase, write
and verify the bridge firmware through it. The example board is the Mega 2560 Rev3 USB bridge.

> **Status.** nanoflash has flashed, read and restored a Mega 2560 Rev3 ATmega16U2 that runs the
> Arduino DFU bootloader, from the command and from the browser package over WebUSB. The Atmel
> factory bootloader of doc7618 is covered by the simulator only. ATmega8U2 and ATmega32U2 are not
> supported yet.

A FLIP board differs from the other boards in five ways:

- The device is a USB device. `flash`, `read` and `detect` find it by its USB identity, not by a
  serial port. `--usb-device` replaces `--port`.
- You enter the DFU mode by hand. nanoflash cannot reset an application into this bootloader, so
  the only reset is `none`.
- FLIP has no page erase, only a full chip erase. The chip erase clears the 12 KiB application
  region at `0x0..0x3000`; the 4 KiB bootloader at `0x3000..0x4000` is never erased or written.
- A write erases the application region first. A failed erase, write or verification leaves the
  board in its bootloader instead of starting a partly written application.
- `run` refuses an ATmega16U2, because the bootloader has no serial port and nanoflash cannot watch
  the application.

## Write the manifest and the layout

Give the board the protocol `flip` and the chip `atmega16u2`. The
[examples](https://github.com/AlixANNERAUD/nanoflash/tree/main/examples/flip-boards) hold the
manifest and the layout of the Mega 2560 Rev3 USB bridge.

```toml
[[board]]
identifier = "arduino-mega2560-usb-bridge"
name = "Arduino Mega 2560 Rev3 USB bridge (ATmega16U2)"
protocol = "flip"
chip = "atmega16u2"
layout = "arduino-mega2560-usb-bridge.layout.toml"
reset = "none"
application-devices = [{ vendor = 0x2341, product = 0x0042 }]
bootloader-devices = [{ vendor = 0x03eb, product = 0x2fef }]

[[board.image]]
partition = "application"
path = "firmware.hex"
```

```toml
[flash]
size = "16 KiB"
alignment = "128 B"

[[partition]]
name = "application"
role = "firmware"
offset = 0
size = "12 KiB"

[[partition]]
name = "bootloader"
role = "bootloader"
offset = 0x3000
size = "4 KiB"
```

- `bootloader-devices` lists the USB identity of the board in FLIP DFU mode: `03eb:2fef`. The
  application of the Arduino firmware usually shows `2341:0042` (`Generic CDC`); a custom
  application can show another identity in `application-devices`.
- `reset = "none"` is the only value that the protocol `flip` accepts.
- The ATmega16U2 has 16 KiB of flash: a 12 KiB application region at 0 and a 4 KiB bootloader at
  `0x3000`. The alignment is the 128-byte write page of the chip.
- Every image starts at 0 and ends at or before `0x3000`; only one image at 0 is accepted. An erase
  entry must cover the whole application region `0x0..0x3000`.
- The chip erase clears the whole 12 KiB application region, so a layout with another partition in
  that region that no image writes is refused before the first erase. `--erase-all` is limited to
  that region and never reaches the bootloader.
- A layout without a bootloader partition is accepted as long as nothing reaches `0x3000`.

## Enter the DFU mode

On a Mega 2560 Rev3, short the RESET pad of the ATmega16U2 to GND, connect the USB cable, and
release the short. The ATmega16U2 starts its DFU bootloader and the board shows the USB device
`03eb:2fef`. The RESET button of the Mega 2560 resets the main ATmega2560, not the ATmega16U2.

Check that the host sees the device:

```console
$ nanoflash detect --protocol flip
connecting
protocol flip
chip atmega16u2
flash 16 KiB
writable to 0x3000
usb 03eb:2fef
```

`detect` writes nothing and leaves the board in DFU mode. It prints no line about secure download
mode. `--protocol flip` looks for the only device `03eb:2fef`; `--usb-device 03eb:2fef` also works.
A FLIP board with the Atmel factory bootloader (interface protocol `00`) has read protection from
the first connection, so a read fails until a full chip erase. The Arduino bootloader
(interface protocol `02`) allows reads before an erase.

## Back up the firmware first

The first `flash` erases the USB bridge firmware of the board. Without this firmware, the board has
no serial port. Read it into a file before you flash:

```console
$ nanoflash read --board examples/flip-boards/arduino-mega2560-usb-bridge.toml \
    --partition application --output backup.bin
```

`read` starts the application at the end, so enter the DFU mode again before you flash. `read`
supports `--partition` and `--address` with `--size`, including the bootloader region when the
bootloader permits the read.

The Atmel factory bootloader refuses every read before a chip erase, so a backup is not possible
there. Get the official firmware before you flash. It is in the
[`arduino-usbserial`](https://github.com/arduino/ArduinoCore-avr/tree/master/firmwares/atmegaxxu2/arduino-usbserial)
directory of the Arduino core, for example `Arduino-usbserial-atmega16u2-Mega2560-Rev3.hex`. Do
not use a file with `COMBINED` in its name: it also contains the bootloader, and nanoflash refuses
it.

## Flash

```console
$ nanoflash flash --board examples/flip-boards/arduino-mega2560-usb-bridge.toml
connecting
erasing 0x0..0x3000
writing at 0x0
verifying
resetting
flashed arduino-mega2560-usb-bridge (atmega16u2, 16 KiB)
  0x0  application  300 B
verified
```

- **The device.** nanoflash uses the only USB device that the board lists. When several devices
  match, pass `--usb-device VENDOR:PRODUCT:SERIAL`, with the numbers in hexadecimal. When none
  matches, the error lists the USB devices that the host found.
- **The erase.** FLIP has only a full chip erase. The backend sends one chip erase command for
  the whole 12 KiB application region before writing, unless this connection already erased it.
  The bootloader is never erased or written, also with `--erase-all`.
- **The pages.** A page is 128 bytes. The backend pads the last page of an image with `0xFF`,
  aligns it to a 32-byte boundary and adds the 32-byte write header and the 16-byte DFU suffix.
  The download ends with an empty `DFU_DNLOAD`.
- **The verify.** `verify` reads every page back and compares it. `--no-verify` skips the
  read-back. A mismatch is a verification error, and the board stays in its bootloader.
- **A failure.** After a failed erase, write or verification, nanoflash does not start the
  application: the bootloader remains available and you can run `flash` again. An error before the
  erase, such as a refused layout, still starts the application.
- **The reset.** FLIP starts the application with the 5-byte jump command `04 03 01 00 00`
  followed by an empty `DFU_DNLOAD`. The 3-byte watchdog reset form `04 03 00` returned the tested
  ATmega16U2 to DFU mode, so nanoflash does not send it. If the board does not leave its bootloader
  after a good flash, the report has the warning `reset-failed`: unplug the board and plug it in
  again. This also starts the application when the application is valid.
- **The options.** `--port`, `--baud-rate` and `--no-stub` are refused for a FLIP board: its device
  is a USB device. `--record <file>` writes the USB transfers of the session to a transcript, and
  `--replay <file>` plays one back without a device.
- **A mixed manifest.** A manifest with a FLIP board and a serial board asks for
  `--board-identifier`. A USB transcript cannot be replayed for a serial board, and a serial
  transcript cannot be replayed for a FLIP board.

## Restore the firmware

To restore `backup.bin`, use a manifest whose image is `backup.bin` in the `application`
partition, or keep the official or custom firmware as an Intel HEX file and flash that file. On
the tested Arduino bootloader, `read` works before any erase. The Atmel factory bootloader refuses
reads before its first full chip erase, so a read of it fails with a device error that names the
page and the status.

## Flash from the browser

The browser package flashes an ATmega16U2 over WebUSB, with the same engine compiled to
WebAssembly and the same manifest in JSON. It has no `read`: back up the firmware with the command
first.

```html
<script type="module">import "nanoflash/button";</script>
<nanoflash-button manifest="firmware/manifest.json" label="Install"></nanoflash-button>
```

- **One click.** The user puts the ATmega16U2 in FLIP DFU mode by shorting its RESET pad to GND,
  connects USB and releases the short, then clicks and chooses the device. The board stays in DFU
  mode until the flash starts the application, so there is no second click.
- **The device.** The chooser filters the bootloader device `03eb:2fef` from `bootloader-devices`.
  `application-devices` is not used: nanoflash cannot detach an ATmega16U2 that runs its
  application.
- **An empty chooser.** The board runs its application. Enter the DFU mode (see
  [Enter the DFU mode](#enter-the-dfu-mode)), then click again.
- **The platforms.** On Linux, the browser needs the udev rule below. On Windows, it needs the
  WinUSB driver for `03eb:2fef`.
- **`detect`.** `detect({ protocol: "flip" })` asks the user for a device, by default `03eb:2fef`,
  reports `chip atmega16u2`, 16 KiB of flash and `writable to 0x3000`, and leaves the board in DFU
  mode.
- **The options.** `baudRate` is refused: a USB device has none. There is no `read`.
- **The browsers.** WebUSB exists in Chrome, Edge and Opera, on a secure origin (`https:` or
  `localhost`). Firefox and Safari do not have it: use the command. A page in an iframe needs
  `allow="usb"`.
- **Tested.** The Node tests of the package replay the hardware transcripts through a mocked
  `USBDevice`. The module flashed the test image and restored the official firmware on a Mega 2560
  Rev3 ATmega16U2 with the Arduino DFU bootloader in a Chromium-based browser.
- **The button hint.** When the device chooser closes without a device, `<nanoflash-button>` shows
  a short hint to enter bootloader mode. Set the `bootloader-hint` attribute to replace or
  translate the text, or set it to `""` to hide the hint.

## Record and replay a session

```console
$ nanoflash detect --protocol flip --record detect.txt
$ nanoflash flash --board examples/flip-boards/arduino-mega2560-usb-bridge.toml --record flash.txt
$ nanoflash flash --board examples/flip-boards/arduino-mega2560-usb-bridge.toml --replay flash.txt
```

The hardware recordings of the Mega 2560 Rev3 ATmega16U2 used by the tests are in
`crates/nanoflash/tests/transcripts/flip/`. Their first lines say that they were recorded on a
board and were not generated by a simulator. `detect --replay` recognizes a FLIP transcript as a
USB session even without `--protocol`.

## Linux: udev rule

A normal user cannot open the device. Add a rule that gives access, for example in
`/etc/udev/rules.d/50-atmel-flip.rules`:

```text
SUBSYSTEM=="usb", ATTRS{idVendor}=="03eb", ATTRS{idProduct}=="2fef", TAG+="uaccess"
```

Reload the rules with `sudo udevadm control --reload-rules && sudo udevadm trigger`, then unplug
the board and plug it in again. With a system that has no `uaccess` support, use
`MODE="0660", GROUP="<group>"` with a group that you are in. nanoflash never detaches a kernel
driver.

## Windows and macOS

On Windows, install the WinUSB driver for the device `03eb:2fef` with
[Zadig](https://zadig.akeo.ie/). On macOS no driver is needed. If another program holds the device,
close it first.

## Check against the simulator

The tests of nanoflash replay the hardware transcripts in
`crates/nanoflash/tests/transcripts/flip/` with `cargo test -p nanoflash --no-default-features
--features flip,testing --test flip_transcripts`, and the CLI replay tests with `cargo test -p
nanoflash-cli --test flip`. The browser package replays the same transcripts through a mocked
WebUSB device in `web/test/flip.test.mjs`. The FLIP simulator in `nanoflash-testing` has two
configurations: `FlipConfiguration::atmega16u2()` for the Arduino bootloader and
`FlipConfiguration::atmega16u2_atmel()` for the Atmel factory bootloader of doc7618. The hardware
tests used the Arduino bootloader; the Atmel factory bootloader has not been tested on a board.

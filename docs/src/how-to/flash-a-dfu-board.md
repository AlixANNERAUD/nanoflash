# Flash a DFU board

Many STM32 chips have a system bootloader in ROM that speaks USB DFU (Device Firmware Upgrade).
The board shows a USB device, not a serial port, and nanoflash writes the flash through it. The
backend handles DFU 1.1 and the DfuSe extension of STMicroelectronics. The example board is the
WeAct Black Pill with an STM32F411CE.

The ROM of an STM32F103 has no USB bootloader. For that chip, and for a board that you connect
with a serial adapter, see [Flash an STM32 over its serial
bootloader](flash-an-stm32-over-serial.md).

> **Status.** nanoflash checks the DFU backend against a simulator of a DFU device and against
> transcripts that the simulator made. It has not flashed a real board. The USB identity and the
> memory map of the example come from the documentation of STMicroelectronics. Test with a board
> that you can recover, and report what you see.

A DFU board differs from the other boards in four ways:

- The device is a USB device. `flash`, `read` and `detect` find it by its USB identity, not by a
  serial port. `--usb-device` replaces `--port`.
- The flash is erased by page. A DfuSe device erases a whole page (a sector on the STM32F411) for
  each address. nanoflash erases the last page of an image whole, so the end of an image can erase
  the start of the next partition when both are in one page. nanoflash refuses such a layout
  before it erases anything.
- The device may not read its flash back. When it can, `verify` reads the flash and compares it.
  When it cannot, the report says `not verified` and has the warning `not-verified-dfu`.
- nanoflash never removes the read protection of a chip. See
  [Read protection](#read-protection).

`run` refuses a DFU board. The system bootloader has no serial port, so nanoflash cannot watch the
application.

## Write the manifest and the layout

Give the board the protocol `dfu` and the chip of the board. The
[examples](https://github.com/AlixANNERAUD/nanoflash/tree/main/examples/dfu-boards) hold the
manifest and the layout of the Black Pill.

```toml
[[board]]
identifier = "weact-black-pill-f411"
protocol = "dfu"
chip = "stm32f411"
layout = "weact-black-pill-f411.layout.toml"
reset = "none"
bootloader-devices = [{ vendor = 0x0483, product = 0xdf11 }]

[[board.image]]
partition = "application"
path = "firmware.bin"
```

- `bootloader-devices` lists the USB identities that the board has in the DFU mode. The system
  bootloader of an STM32 is `0483:df11`. nanoflash picks the board by this identity when the
  manifest has several boards.
- The layout must set `base-address = 0x0800_0000` in `[flash]`: the address of the flash in the
  memory map of an STM32. The offsets of the layout are from the start of the flash. nanoflash
  looks for the memory of the device that is named `Flash` and holds this address, and refuses a
  device whose flash starts elsewhere.
- Every image and every erase entry starts on a page of the device, and an erase entry covers
  whole pages. Set the alignment of the layout to the smallest page that you write (`16 KiB` on
  the STM32F411). nanoflash refuses an image that does not start on a page before it erases
  anything.
- Put each partition on whole pages. The STM32F411 has sectors of 16 KiB (0x00000 to 0x10000),
  64 KiB (0x10000 to 0x20000) and 128 KiB (0x20000 to 0x80000). A partition `application`
  from `0x20000` to `0x30000` and a partition `storage` at `0x30000` share the sector `0x20000`
  to `0x40000`. Flashing the application would erase the start of `storage`, so nanoflash refuses
  it and names both partitions and the page. Start `storage` at the next sector instead. With
  `--erase-all` nanoflash does not make this check, because every partition is erased anyway.
- The layout must have the flash at the address that the device reports. When it has not (the
  `base-address` is missing, so it is 0), the error says which `base-address` to set, and
  nanoflash tries to start the application again if it had detached it.
- A manifest with a DFU board and other boards needs `--board-identifier`.
- The reset `none` means that the board is in the DFU mode already. nanoflash can also detach an
  application that has a DFU run-time interface (the protocol `0x01`): it sends `DFU_DETACH`,
  resets the bus and waits up to 10 seconds for a device with `bootloader-devices` or with the
  vendor and the product of the application. On Windows the host cannot reset the bus, so a
  detach fails with an error that asks you to enter the DFU mode by hand.

## Enter the DFU mode

On the Black Pill, hold the button BOOT0, press and release the button NRST, then release BOOT0.
The chip starts its system bootloader and shows the USB device `0483:df11`. Connect the USB port
of the board, not a serial adapter. Other STM32 boards have a BOOT0 jumper or a pin: AN2606 of
STMicroelectronics lists it for each chip.

Check that the host sees the device:

```console
$ nanoflash detect --usb-device 0483:df11
connecting
protocol dfu
chip stm32
flash 512 KiB
usb 0483:df11
```

`detect` shows the size of the flash that the device reports. DFU does not give the chip
identifier, so the chip is `stm32`, and it prints no line about the secure download mode. A board
that is in the DFU mode stays there, so you can flash it next. A device that runs an application
with a DFU run-time interface is detached to be identified, and `detect` then starts its
application again. `--protocol dfu` without `--usb-device` looks for the only device `0483:df11`.

## Flash

```console
$ nanoflash flash --board examples/dfu-boards/weact-black-pill-f411.toml
connecting
erasing 0x0..0x12c
writing at 0x0
verifying
resetting
flashed weact-black-pill-f411 (stm32f411, 512 KiB)
  0x0  application  300 B
verified
```

- **The device.** nanoflash uses the only USB device that the board lists. When several devices
  match, pass `--usb-device VENDOR:PRODUCT:SERIAL`, with the numbers in hexadecimal. When none
  matches, the error lists the USB devices that the host found.
- **The erase.** nanoflash erases the pages of each image, one command for each page. It never
  sends the command that erases the whole chip. `--erase-all` erases the pages of the first
  stretch of writable pages of the flash, one page at a time. A page that the device does not
  mark as erasable is an error.
- **The verify.** `verify` reads the flash back with `DFU_UPLOAD` and compares it. A device that
  cannot upload, or a DFU 1.1 device that waits for a bus reset after the download, gives the
  warning `not-verified-dfu`. `--no-verify` skips the read.
- **The reset.** At the end nanoflash sends the leave command, and the chip starts the new
  firmware. When the board stays in its bootloader after a good flash, the report has the
  warning `reset-failed`: press the reset button. A failed flash also tries to reset the board,
  and keeps the error.
- **A trace.** `--record <file>` writes the USB transfers of the session to a transcript, and
  `--replay <file>` plays one back without a device. A replay of a DFU session needs the board
  manifest as for a real flash. `detect --replay` finds in the file that the transcript is a USB
  session.

## Flash from the browser

The browser package flashes a DFU board over WebUSB. The code is the same engine, compiled to
WebAssembly, and the page gives it a `USBDevice`. The package has the same manifest and the same
layout as the command. It has no `read`: a browser cannot back up the flash.

```html
<script type="module">import "nanoflash/button";</script>
<nanoflash-button manifest="firmware/manifest.json" label="Install"></nanoflash-button>
```

Or from a script:

```ts
import { prepare } from "nanoflash";

const prepared = await prepare("firmware/manifest.json");
button.onclick = async () => {
  const report = await prepared.flash(); // asks for the device inside the click
};
```

- **A click is needed.** `navigator.usb.requestDevice` shows the device chooser only during a user
  gesture. `flash` calls it before its first `await`, and the button does the same. A call from
  a timer or after an `await` fails with `device-request-refused`.
- **One device for each click.** The browser keeps the permission for the device that the user
  chose. A device that appears again with another USB identity is a new device, with no
  permission. This happens when the application detaches into the DFU mode: it changes from
  its own identity (for example `0483:5740`) to `0483:df11`. The page then needs a second click.
  The button shows "Select the board in bootloader mode" (the state `bootloader-permission`),
  and a script gets the error `not-granted` and calls `requestDevice(prepared.usbBootloaderFilters)`.
  A board that is in the DFU mode when the user clicks needs one click only. Chromium keeps a
  permission only for a device that has a serial number. A device without one loses its
  permission when it enumerates again, even with the same identity, so it needs a new click after
  a detach or a bus reset.
- **The manifest.** To detach an application, list its USB identity in `application-devices` and
  the DFU identity in `bootloader-devices`, as for the command. A board with `reset = "none"`
  never detaches.
- **`detect`.** `detect({ protocol: "dfu" })` asks the user for a device, by default
  `0483:df11`, and reports the flash size, the USB identity and the serial number. It reports the
  chip `stm32`: see [Chip identifier](#chip-identifier).
- **The report.** `verified` is `false` and the warning `not-verified-dfu` is present when the
  device cannot upload. `--no-verify` is the option `verify: false`. The option `baudRate` is
  refused: a USB device has none.
- **The browsers.** WebUSB exists in Chrome, Edge and Opera, on a secure origin (`https:` or
  `localhost`). Firefox and Safari do not have it: use the command. A page in an iframe needs
  `allow="usb"`.
- **The platforms.** On Linux the udev rule of the section above applies to the browser too. On
  Windows the browser needs the WinUSB driver for `0483:df11`. To detach an application, it also
  needs WinUSB on the DFU run-time interface of the application (see the Windows section). The
  browser cannot reset the bus of every host: when a reset fails the error asks for the DFU mode
  by hand. On macOS nothing is needed. Chrome on Android has WebUSB, but nanoflash is not tested
  on Android.
- **Tested.** The Node tests of the package replay the transcripts of the simulator through a
  mocked `USBDevice` (`web/test/mock-usb.mjs`). Nobody has flashed a board from a browser yet.

## Chip identifier

DfuSe (AN3156) has no command that returns the chip identifier. nanoflash reads only what the
device lists: the memories of its layout string, the USB identity and the serial number. `detect`
reports the chip `stm32` and the size of the flash, and a flash uses the chip of the manifest.
nanoflash cannot tell an STM32F411 from an STM32F401 through DFU. Check the board and the
`chip` of the manifest yourself, and check the layout against the memory map of the chip.

## Back up the flash

```console
$ nanoflash read --board examples/dfu-boards/weact-black-pill-f411.toml --output backup.bin
```

`read` uses the same options as for the other protocols: `--partition`, or `--address` with
`--size`. DFU needs the device to support `DFU_UPLOAD`. A chip with read protection refuses it.

## Read protection

An STM32 chip can have a level of read protection. At level 1 the system bootloader refuses to
read the flash: an upload stalls, and the status is `errVENDOR`. nanoflash then says that the
read protection may be on. DfuSe has a command that removes the protection, and the chip erases its
whole flash when it runs it. **nanoflash never sends that command.** To remove the protection,
use a tool of the vendor and accept the loss of the flash.

## Linux: udev rule

A normal user cannot open the device. Add a rule that gives access, for example in
`/etc/udev/rules.d/50-stm32-dfu.rules`:

```text
SUBSYSTEM=="usb", ATTRS{idVendor}=="0483", ATTRS{idProduct}=="df11", TAG+="uaccess"
```

Reload the rules with `sudo udevadm control --reload-rules && sudo udevadm trigger`, then unplug
the board and plug it in again. With a system that has no `uaccess` support, use
`MODE="0660", GROUP="<group>"` with a group that you are in (the name differs between
distributions: `plugdev` on Debian, `uucp` on Arch, and so on). nanoflash never detaches a kernel
driver.

## Windows: WinUSB driver

Windows has no driver for the system bootloader of an STM32 that nanoflash can use. Install the
WinUSB driver for the device `0483:df11` with [Zadig](https://zadig.akeo.ie/): enter the DFU mode,
open Zadig, choose the device `STM32 BOOTLOADER` (use "List all devices" if it is missing), choose
`WinUSB` and press "Replace Driver". This replaces the driver of the DFU mode only. It does not
change the driver of an ST-Link, which has another product identifier. STM32CubeProgrammer
may stop seeing the device after this change. Zadig or the Device Manager can put the previous
driver back.

To detach an application, Windows also needs WinUSB on the DFU run-time interface of the
application, not only on `0483:df11`. The application is usually a composite device: it has
other interfaces (a serial port, for example) with their own drivers. Install WinUSB for the
interface that has the class `0xFE`, the subclass 1 and the protocol 1. Zadig lists each
interface of a composite device. nanoflash claims that interface when it sends `DFU_DETACH`.
Without the driver, the claim fails and the error names the interface. You can also enter the
DFU mode by hand and skip the detach.

Windows needs one more rule: **unplug the board and plug it in again** when nanoflash asks for it.
The host cannot reset the USB bus on Windows. nanoflash needs that reset after it detaches an
application that has no `bitWillDetach`, and after a download to a DFU 1.1 device that is not
manifestation tolerant. In both cases the error asks you to enter the DFU mode by hand or to
unplug the board, and nanoflash never loops.

## macOS

No driver and no rule is needed. If another program holds the device, close it first.

## Check against the simulator

The tests of nanoflash replay the transcripts in `crates/nanoflash/tests/transcripts/dfu` and run
the engine against a simulator of an STM32F411 that has its own memory model. The transcripts
carry a note: they were made from the simulator, not recorded on a board. When you test on a board,
record a session with `--record` and compare the answers of the device with the transcripts.

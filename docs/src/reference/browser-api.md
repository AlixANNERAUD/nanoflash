# Browser API

The npm package `nanoflash` exports a TypeScript API with no runtime dependency, and
`nanoflash/button` registers the `<nanoflash-button>` element. [Use the browser
package](../how-to/use-the-browser-package.md) shows how to use them.

## Functions

| Export | Role |
| --- | --- |
| `isSupported(transport?): boolean` | Whether the browser has Web Serial (`"serial"`, the default) or WebUSB (`"usb"`). |
| `prepare(manifestUrl): Promise<Prepared>` | Reads the manifest and starts to load the WebAssembly module. Call it before the click. |
| `detect({ protocol, port?, device?, devices?, onProgress? }): Promise<ChipInformation>` | Tells what chip the device on a port is. Without `port`, asks the user to choose one. With `protocol: "dfu"`, `"picoboot"` or `"flip"`, it takes a USB device (`device`) instead of a port. Without it, it asks the user to choose a device among `devices` (by default the system bootloader of an STM32 chip, `0483:df11`, for `dfu`; the boot ROM of an RP2350 or an RP2040, `2e8a:000f` or `2e8a:0003`, for `picoboot`; and the FLIP DFU bootloader `03eb:2fef` for `flip`). For `dfu`, `devices` is the filter of the chooser and also the list of identities that the backend waits for after a detach (`bootloader-devices`). This is harmless: the backend accepts only a device with an interface in the DFU mode (class `0xFE`, subclass 1, protocol 2), which excludes the application. |
| `requestDevice(filters): Promise<UsbDeviceLike>` | Asks the user to choose a USB device with `navigator.usb.requestDevice`. Call it from a click handler, before any other `await`. A closed chooser rejects with `no-device-chosen`. |
| `requestPort(filters): Promise<SerialPortLike>` | The same for a serial port, with `navigator.serial.requestPort`. |
| `checkLayout(text, images, name?, options?): Promise<LayoutReport>` | Checks a layout. `images` is a list of `{ partition, size }`. |
| `writeLayout(text, format, name?, options?): Promise<Uint8Array>` | Writes a table: `"espressif"`, `"mbr"`, `"linker"` or `"constants"`. |
| `buildUf2(manifestUrl, options?): Promise<Uf2File>` | Builds the UF2 file of a board with the protocol `uf2`: `options.boardIdentifier` names the board and `options.flashSize` the flash size of a `detect` layout. Gives `{ bytes, fileName }`. Uses the module `uf2`, which has no serial transport. |
| `downloadUf2(file): void` | Offers a `Uf2File` as a download. Call it from a click handler. The user copies the file to the drive of the board, because a browser cannot write to it. |
| `openSession(options?): Promise<Session>` | Opens a serial port for a scripted session. Without `options.port`, asks the user to choose one, before its first `await`. Uses the module `session`. See [Sessions](#sessions). |
| `loadBackend(protocol): Promise<BackendModule>` | Imports the WebAssembly module of a protocol. |
| `NanoflashError` | The class of every failure. |
| `camelize`, `fromWasm` | Helpers that turn the values of the library into the types of the package. |

`protocol` is `"espressif"`, `"samba"`, `"stk500v1"`, `"stk500v2"`, `"avr109"`, `"jtag2updi"`,
`"stm32-serial"`, `"dfu"`, `"picoboot"` or `"flip"`. The four AVR protocols share the `avr`
module. The first seven protocols talk to a serial port over Web Serial. `dfu` (the system
bootloader of an STM32 chip), `picoboot` (the boot ROM of an RP2040 or an RP2350) and `flip` (FLIP
v1, the DFU bootloader of an ATmega16U2 USB bridge) talk to a USB device over WebUSB, and the
modules with these names take a `USBDevice` where the other modules take a `SerialPort`.

`stm32-serial` is the serial bootloader in the ROM of an STM32. The user starts it by hand (BOOT0
at 1, then reset) before the flash, and `detect` leaves the board in it. The port uses even parity.

On the Nano Every the 1200-baud touch uses the selected Web Serial port. The browser closes
and reopens that same port at 115200 baud without needing a second permission grant.

## `Prepared`

| Member | Value |
| --- | --- |
| `manifestUrl` | The URL of the manifest. Paths in the manifest are resolved against it. |
| `protocols` | The protocols of the boards. |
| `transports` | How the boards reach the page: `"serial"`, `"usb"` or both. |
| `filters` | Filters for `requestPort`: the devices of the boards that have a serial port. Empty when any of those boards lists none. |
| `bootloaderFilters` | The devices of those boards in their bootloader (`bootloader-devices`). |
| `usbFilters` | Filters for `requestDevice`: the devices of the boards with the protocol `dfu`, `picoboot` or `flip`, `{ vendorId, productId? }`. For `flip`, only `bootloader-devices`: nanoflash cannot detach an ATmega16U2 that runs its application. Empty when any of those boards lists none. |
| `usbBootloaderFilters` | The devices of those boards in their bootloader (`bootloader-devices`). |
| `promptErase` | Whether to offer to erase the whole flash (`prompt-erase`, `new_install_prompt_erase`). |
| `flash(options?): Promise<FlashReport>` | Asks the user to choose a port (or a USB device for a board with the protocol `dfu`, `picoboot` or `flip`), filtered by the devices of the manifest, before its first `await`, then flashes. A manifest with boards of both kinds needs `boardIdentifier`, `port` or `device`: without them the call fails with `transport-required`. |

## `FlashOptions`

| Option | Value |
| --- | --- |
| `port` | The port to use. Without it, the user is asked to choose one. For a board that has a serial port. |
| `device` | The USB device to use, a `USBDevice` of WebUSB. Without it, the user is asked to choose one. For a board with the protocol `dfu`, `picoboot` or `flip`. `port` and `device` together are an error. |
| `boardIdentifier` | The board of the manifest to flash. Without it, the board that the chip is. |
| `eraseAll` | Erase the whole flash first. |
| `verify` | Read back and check what was written. Default `true`. |
| `expectPartitionTable` | Espressif boards: `{ bytes: Uint8Array, offset?: number }`, the partition table that the chip must hold, at `offset` (default `0x8000`). `bytes` is a whole table. The table that a layout generates must be the same one, and is not written. The flash is refused before the first erase with `wrong-partition-table` or `partition-table-unreadable`. See [Keep the partition table of the chip](../explanation/checks-before-erase.md#keep-the-partition-table-of-the-chip). |
| `baudRate` | The baud rate to flash at. USB-Serial-JTAG boards and the ESP32-C2 stay at 115200 baud ([Espressif](supported-boards.md#espressif)). A USB device has none: a board with the protocol `dfu`, `picoboot` or `flip` refuses it. |
| `onProgress(event)` | Receives a `ProgressEvent`: `stage` (`connecting`, `erasing`, `writing`, `verifying`, `resetting`), `offset`, `done` and `total` in bytes. |
| `onMessage(text)` | Receives the notes of the library, and the warnings about the flash size. |

## `FlashReport`

| Field | Value |
| --- | --- |
| `board` | The identifier of the board. |
| `chip` | The `ChipInformation`. |
| `images` | The images written: `label`, `offset`, `size`. |
| `verified` | Whether the flash was read back and checked. |
| `warnings` | A list of warnings, each with a `kind` and the `message` to show. |

Warning kinds and their fields:

| Kind | Fields |
| --- | --- |
| `partition-table-differs` | `partition` |
| `partition-table-not-checked` | `partition` |
| `not-verified-in-secure-download-mode` | |
| `not-verified-dfu` | |
| `reset-failed` | |
| `erases-to-end` | `from`, `to`, `partitions` |
| `partitions-grew` | `flashSize`, `minimumFlashSize`, `partitions` (each `name`, `sizeAtMinimum`, `size`), `protocol` |
| `partitions-moved` | `flashSize`, `minimumFlashSize`, `partitions` (each `name`, `offsetAtMinimum`, `offset`) |
| `flash-size-not-detected` | `minimumFlashSize` |

See [Errors and warnings](errors.md#warnings) for their meaning.

## `ChipInformation`

| Field | Value |
| --- | --- |
| `protocol` | The protocol. |
| `chip` | The chip, such as `esp32-s3`. A DFU device cannot tell its chip: it is the chip that the manifest names for a flash, and `stm32` for `detect`. |
| `flashSize` | The flash size in bytes, or `null` when the chip does not tell, as the RP2040 and the RP2350, or an STM32 whose serial bootloader does not give it. |
| `secureDownloadMode` | Whether an Espressif chip is in secure download mode. |
| `usb` | `{ vendor, product, serialNumber }`, or `null`. |
| `writableFrom` | The lowest offset that the bootloader writes, when it protects the flash below it: `0x10000` on the Nano 33 BLE, `0x2000` on the SAMD21 boards. Nothing below it is written or erased. |
| `writableTo` | The end of the flash that the bootloader writes, where an AVR bootloader starts: `0x7e00` on an Uno. On an RP2040, `0x1000000`. On an RP2350, the limit of the boot ROM (`0x1000000` by default). Nothing at or above it is written. |
| `erasesToEnd` | Whether the bootloader erases from an offset to the end of flash (SAMD21). |

## `LayoutReport`

| Field | Value |
| --- | --- |
| `flashSize` | The flash size that the layout is resolved for. |
| `minimumFlashSize` | The minimum of a layout with `size = "detect"`, else `null`. |
| `unallocated` | The bytes that no partition uses. |
| `partitions` | A list of `PartitionReport`. |

`PartitionReport` has `name`, `role`, `offset`, `end`, `size`, `imageSize`, `headroom`,
`headroomPercent`, and for a `detect` layout `growsWithFlash` and `movesWithFlash` (its size or
offset depends on the chip), `minimumSize` (the minimum that the layout declares, `0` for
`remaining`) and `growth` (the bytes above it).

`LayoutOptions` is the last argument of `checkLayout` and `writeLayout`. `flashSize`, a number of
bytes or a text such as `"16 MiB"`, resolves a layout with `size = "detect"` for that flash
instead of its minimum. On a layout with a fixed size it is a `layout` error, and a size that does
not parse is an `invalid-argument` error. `checkLayout` still checks the images against the
partitions on the minimum flash. For a size above the minimum, `writeLayout` fails with a `table`
error for `linker` and `constants`.

## Sessions

A session sends text to a device and waits for what it answers. It has the rules of
[Sessions](library.md#sessions) of the library: the same engine, compiled to the WebAssembly
module `session`, which is a module of its own (about 186000 bytes once compressed with `gzip
-9`). The module loads when `openSession` runs.

| Option of `openSession` | Value |
| --- | --- |
| `port` | The port to use. Without it, the user is asked to choose one. |
| `baudRate` | The baud rate of the port. Default 115200. |
| `bufferLimit` | The most bytes of received text that the session keeps, from 1 KiB to 16 MiB (a value outside is moved to the nearest). Default 64 KiB. When the device sends more without a match, the oldest bytes are dropped. |

| Method of `Session` | Role |
| --- | --- |
| `send(text): Promise<void>` | Sends the text as UTF-8. |
| `sendBytes(bytes): Promise<void>` | Sends the bytes unchanged. |
| `expect(pattern, { timeoutMs? }): Promise<SessionMatch>` | Waits until the pattern matches the text that the device sent since the last match. The text up to the end of the match leaves the buffer. `timeoutMs` is from 1 to 604800000, default 10000. |
| `answerWhenQuiet(prompt, answer, { quietMs?, timeoutMs? }): Promise<SessionMatch>` | Waits until the device sent no byte for `quietMs` (default 500), counted from the latest of the start of the call and the last byte, then sends `answer`, but only when the last match of `prompt` ends the text that the device sent (white space can follow it). A stale prompt, followed by more text, is not answered: the call waits for a new prompt. All the received text leaves the buffer, so a prompt is never answered twice and an earlier prompt is never answered. |
| `close(): Promise<void>` | Closes the port, after the calls that run. A closed session refuses every call with `session-closed`. |

`SessionMatch` has `before` (the text before the match, since the last match), `matched` and
`groups` (the text of each group, `null` for a group that did not take part).

- The calls run one after the other, in the order made, also when the page does not wait for each
  one. A call that fails does not stop the calls after it.
- A pattern is a string with the syntax of the Rust crate `regex`, and it matches bytes, with
  ASCII classes only. A JavaScript `RegExp` object is not accepted, and the syntax differs from
  the syntax of JavaScript.
- A pattern can match a part of a text that the device has not finished to send. Match a delimiter
  after a value, such as `\r\n`.
  A pattern that is not valid is the error `pattern` (class `input`).
- Between two calls, nobody reads the port: the browser keeps what the device sends, and the next
  call reads it.
- The errors are `NanoflashError` with the `kind` `timeout` (the details name the `pattern`, the
  `timeoutMs` and the `received` text, at most 512 bytes), `disconnected`, `pattern`,
  `transport`, `clock-stopped`, `out-of-memory`, `invalid-argument` (a time that is not a number of milliseconds
  from 1 to 604800000) and `session-closed`. Their class is `device`, except `pattern`,
  `invalid-argument` and `session-closed`, which are `input`.

## `NanoflashError`

| Field | Value |
| --- | --- |
| `kind` | What failed, such as `no-sync`, `verification-failed`, `not-granted`, `disconnected`, `no-device-chosen`. |
| `errorClass` | `input`, `device` or `verification`. |
| `message` | The message to show. |
| `details` | The fields of the library, in camelCase. |
| `during` | What the library was doing, for errors of the port. |
| `flashChanged` | For a failure that the library gave during `flash`: `true` when it sent a command that erases or writes the flash before the failure, `false` when the flash is as it was. `undefined` for another call, for an error that the package raises before the library runs (no port chosen, a manifest that does not load) and after a trap of the module: the last one may have changed the flash. The refusal of `expectPartitionTable` by the package itself has `false`. |
| `raw` | The object that the library threw, as it was. |

See [Errors and warnings](errors.md) for every kind.

A page that writes only an application tells three states apart: `wrong-partition-table` (the
device has another table), `partition-table-unreadable` (the table cannot be checked), and
`flashChanged` (something was written).

## `<nanoflash-button>`

```html
<script type="module">import "nanoflash/button";</script>
<nanoflash-button manifest="firmware/manifest.json" label="Install"></nanoflash-button>
```

Importing `nanoflash` does not register the element. The manifest is a nanoflash or an
esp-web-tools manifest, in JSON.

| Attribute | Value |
| --- | --- |
| `manifest` | The URL of the manifest. |
| `label` | The text of the button. Default `Install`. |
| `erase-all` | Erase the whole flash first. Without it, the element offers a checkbox when the manifest asks for it. |

The element asks for the port inside the click, or for the USB device when the manifest has boards
with the protocol `dfu`, `picoboot` or `flip`. It shows the progress, the notes of the library,
the result with what was not verified and every warning, and the errors. A broken module asks the
user to reload the page. In a browser without Web Serial (or without WebUSB for a board that needs it), it says
so and points to the `nanoflash` command. When the board comes back in its bootloader under another
USB identity, it shows a second button, "Select the board in bootloader mode", which asks for that
port or device. Install stays available beside it, to start over. A manifest with boards of
several protocols that use a serial port works too: the chosen port picks the board. The element
works with one transport at a time. It refuses a manifest with boards of both kinds when it
loads: the state is `error` and the error has the kind `transport-required`. Use `flash` with a
`boardIdentifier` for such a manifest.

| Item | Values |
| --- | --- |
| `data-state` | `unsupported`, `loading`, `ready`, `connecting`, `erasing`, `writing`, `verifying`, `resetting`, `done`, `error`, `bootloader-permission`. |
| Events (bubbling, composed) | `nanoflash-progress` (detail: the progress event), `nanoflash-done` (the report), `nanoflash-error` (the error). |
| CSS custom properties | `--nanoflash-button-background`, `--nanoflash-button-color`, `--nanoflash-button-radius`, `--nanoflash-progress-color`, `--nanoflash-font`. |
| Parts | `button`, `erase`, `progress`, `message`, `bootloader-button`. |

## Bundlers

The WebAssembly modules ship in `dist/wasm` and are loaded relative to the module that imports them
(`new URL("...wasm", import.meta.url)`). Each module (`espressif`, `samba`, `avr` for the three
AVR protocols, `stm32-serial`, `uf2`, `dfu`, `picoboot` and `flip`) is a separate dynamic import, so a bundler loads
only the module of the board that is flashed. If your bundler does not copy `.wasm` files that it finds this way, copy
`node_modules/nanoflash/dist/wasm` next to the chunk.

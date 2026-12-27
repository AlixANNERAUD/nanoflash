# nanoflash

Flash microcontroller boards from a web page, over Web Serial and WebUSB. This is the browser package of
[nanoflash](https://github.com/AlixANNERAUD/nanoflash): the Rust library compiled to WebAssembly,
behind a small TypeScript API with no runtime dependency, and a `<nanoflash-button>` web component.
It lays out the flash of a board and writes `.bin` or Intel HEX (`.hex`) images to:

- Espressif chips (ESP32, ESP32-S2, ESP32-S3, ESP32-C2, ESP32-C3, ESP32-C5, ESP32-C6, ESP32-H2,
  ESP32-P4) through their ROM loader;
- the Arduino Nano 33 BLE and the Arduino SAMD21 boards over SAM-BA;
- the Arduino Uno, Nano and Pro Mini over STK500v1, the Mega 2560 over STK500v2, and the Leonardo,
  Micro and Pro Micro over AVR109;
- STM32 boards in their system bootloader (USB DFU, DfuSe) over WebUSB;
- the STM32F1 (Blue Pill) and most of the STM32F4 in the serial bootloader of their ROM, through a
  USB serial adapter. The user sets BOOT0 to 1 and resets the board;
- the Raspberry Pi Pico (RP2040), the Pico 2 (RP2350) and other boards with these chips in BOOTSEL
  mode (PICOBOOT), over WebUSB.
  This module also reads UF2 images;
- the ATmega16U2 USB bridge of Arduino boards in FLIP DFU mode, over WebUSB.

The DFU, PICOBOOT and STM32 serial modules are tested against simulators only, not on a board. The
FLIP module replays USB transcripts recorded on a Mega 2560 Rev3 ATmega16U2 through a mocked WebUSB
device and was tested in a Chromium-based browser on that board with the Arduino DFU bootloader. The
Atmel factory bootloader is covered by the simulator only.

## Install

```sh
npm install nanoflash
```

Chromium-based browsers (Chrome, Edge, Opera) have Web Serial and WebUSB. Firefox on a
computer has Web Serial since version 151, and no WebUSB. Both need a secure origin (`https:` or
`localhost`). Elsewhere,
use the `nanoflash` command line, which flashes the same manifests.

## Add a flash button

```html
<script type="module">import "nanoflash/button";</script>
<nanoflash-button manifest="firmware/manifest.json" label="Install"></nanoflash-button>
```

The manifest is a nanoflash board manifest or an
[esp-web-tools](https://esphome.github.io/esp-web-tools/) manifest, in JSON.

## Flash from your code

```ts
import { isSupported, prepare, NanoflashError } from "nanoflash";

if (!isSupported()) showMessage("Use Chrome, Edge or Firefox 151 or later, or the command line.");
// Before the click: reads the manifest and starts loading the WebAssembly module.
const prepared = await prepare("/boards/esp32-s3.json");

button.addEventListener("click", async () => {
  try {
    // Asks for the port before its first await, inside the click.
    const report = await prepared.flash({ onProgress: ({ stage, done, total }) => showProgress(stage, done, total) });
    showMessage(`Flashed ${report.board}, verified: ${report.verified}`);
  } catch (error) {
    if (error instanceof NanoflashError) showMessage(`${error.kind}: ${error.message}`);
    else throw error;
  }
});
```

## Script a serial session

`openSession` opens a serial port for a script: send text, wait for a regular expression, and
answer a prompt only when the device is quiet. A separate WebAssembly module, loaded when you call
it.

```ts
import { openSession } from "nanoflash";

// Inside a click handler: asks the user to choose a port.
const session = await openSession({ baudRate: 115200 });
// Answers the last login prompt once, after the device is quiet for 500 ms.
await session.answerWhenQuiet("login: ", "root\r", { quietMs: 500, timeoutMs: 60_000 });
const { matched } = await session.expect("Linux \\S+", { timeoutMs: 5000 });
await session.close();
```

## Documentation

- [Use the browser package](https://alixanneraud.github.io/nanoflash/how-to/use-the-browser-package.html):
  flashing, Arduino boards and the bootloader permission, layouts, errors, bundlers.
- [Browser API](https://alixanneraud.github.io/nanoflash/reference/browser-api.html): every export,
  option, report field, attribute, state, event and style of the component.
- [Add a flash button to a web page](https://alixanneraud.github.io/nanoflash/tutorials/flash-button.html):
  a tutorial.
- [Use the flasher page](https://alixanneraud.github.io/nanoflash/how-to/use-the-flasher-page.html):
  the hosted page in `web/flasher`, which is not part of this package.

## Licence

MIT OR Apache-2.0.

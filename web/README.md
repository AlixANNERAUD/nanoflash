# nanoflash

Flash microcontroller boards from a web page, over Web Serial. This is the browser package of
[nanoflash](https://github.com/AlixANNERAUD/nanoflash): the Rust library compiled to
WebAssembly, behind a small TypeScript API with no runtime dependency. It lays out the flash of
a board and writes firmware to it: Espressif chips, Arduino boards over SAM-BA (the Nano 33 BLE
and the SAMD21 boards), and the Arduino AVR boards (the Uno, Nano and Pro Mini over STK500v1,
the Mega 2560 over STK500v2, the Leonardo, Micro and Pro Micro over AVR109), from `.bin` or
Intel HEX (`.hex`) images.

## Install

```sh
npm install nanoflash
```

## Browser support

Web Serial exists in Chromium based browsers only (Chrome, Edge, Opera), on a secure origin
(`https:` or `localhost`). `isSupported()` tells whether the browser has it. Elsewhere, use the
`nanoflash` command line, which flashes the same manifests from the computer.

## Flash a board

```ts
import { isSupported, prepare, NanoflashError } from "nanoflash";

if (!isSupported()) showMessage("Use a Chromium based browser, or the command line.");
// Before the click: reads the manifest and starts loading the WebAssembly module.
const prepared = await prepare("/boards/esp32-s3.json");
if (prepared.promptErase) showEraseCheckbox();

button.addEventListener("click", async () => {
  try {
    const report = await prepared.flash({
      eraseAll: checkbox.checked,
      onProgress: ({ stage, done, total }) => showProgress(stage, done, total),
      onMessage: (text) => log(text),
    });
    showMessage(`Flashed ${report.board} (${report.chip.chip}), verified: ${report.verified}`);
  } catch (error) {
    if (error instanceof NanoflashError) showMessage(`${error.kind} (${error.errorClass}): ${error.message}`);
    else throw error;
  }
});
```

`prepared.flash` asks the user to choose a port, filtered by the devices of the manifest, then
flashes. A browser shows the port chooser only during a user gesture, and an `await` may end it:
`prepare` the manifest beforehand, and call `prepared.flash` straight from the click handler,
which asks for the port before its first `await`.

`Prepared` has `manifestUrl`, `protocols`, `filters`, `bootloaderFilters` and `promptErase`.
`FlashOptions` are `port`, `boardIdentifier`, `eraseAll`, `verify` (default `true`), `baudRate`,
`onProgress` and `onMessage`. Paths in the manifest are resolved against the manifest URL.

`FlashReport` has `board`, `chip`, `images`, `verified` and `warnings`, each with a `kind` and the
`message` to show, which `onMessage` also receives for the three about the flash size. A layout
with `size = "detect"` is resolved again for the flash the chip reports, before anything is
erased:

- `partitions-grew`: the chip has `flashSize` bytes, more than `minimumFlashSize`; `partitions`
  lists each partition that grew, with `sizeAtMinimum` and `size`. With `protocol` `espressif`,
  the bootloader image must be built for this flash size or with flash size detection.
- `partitions-moved`: likewise, with `offsetAtMinimum` and `offset` for each partition that moved.
- `flash-size-not-detected`: the chip did not tell its flash size (secure download mode, unknown
  flash chip), so the layout stays resolved for its `minimumFlashSize`.

The other kinds are `partition-table-differs`, `partition-table-not-checked`,
`not-verified-in-secure-download-mode` and `erases-to-end`.

A manifest may mix protocols. Then the USB identity of the chosen port, matched against the
`application-devices` and `bootloader-devices` of each board, picks the boards and so the module
to load (with none listed, the boards a serial bridge suits); a port that suits no board fails
with `no-matching-board`, and one that suits boards of several protocols with
`several-protocols`: give `boardIdentifier`.

### Manifests

The browser reads **JSON** manifests: either nanoflash's (the keys of the TOML manifest, with
`board` as an array) or an [esp-web-tools](https://esphome.github.io/esp-web-tools/) manifest.
TOML manifests are for the command line; convert one to JSON with the same keys.

## Detect a chip

```ts
import { detect } from "nanoflash";

const chip = await detect({ protocol: "espressif" });
console.log(chip.chip, chip.flashSize);
```

`protocol` (`"espressif"`, `"samba"`, `"stk500v1"`, `"stk500v2"` or `"avr109"`) names the
protocol, and so the module to load; the three AVR protocols share the `avr` module.
`ChipInformation` has `protocol`, `chip`, `flashSize`, `secureDownloadMode`, `usb`,
`writableFrom` (the lowest offset the bootloader writes, `0x10000` on the Nano 33 BLE, `0x2000`
on the SAMD21 boards: nothing below it is written or erased), `writableTo` (the end of the flash
the bootloader writes, where an AVR bootloader starts: `0x7e00` on an Uno; nothing at or above it
is written) and `erasesToEnd` (the SAMD21 bootloader erases from the first written offset to the
end of flash).

### Arduino boards

An Arduino board running a sketch is reset into its SAM-BA bootloader by opening its port at
1200 baud and clearing DTR; the bootloader then appears as another USB device (the Nano 33 BLE
goes from `2341:805a` to `2341:005a`), which the page has no permission for the first time.
`flash` waits 15 s for it among the granted ports, then fails with `not-granted`. From a
second click, ask for that port with `navigator.serial.requestPort({ filters:
prepared.bootloaderFilters })` (the `bootloader-devices` of the manifest) and call
`prepared.flash({ port })` with it; the component does this with its second button. The browser
keeps the grant, so the next flash finds the bootloader by itself. A board already in its
bootloader (double tap on reset) is flashed as it is.

The Leonardo, Micro and Pro Micro (AVR109) do the same: the touch, then Caterina on its own USB
identity (`2341:8036` becomes `2341:0036` on a Leonardo). Caterina goes back to the sketch 8 s
after the touch, so `flash` waits 5 s for it before it fails with `not-granted`: for the first
grant, press the reset button of the board once and choose its port while the LED pulses; the
component's bootloader-permission text says so when the manifest has an `avr109` board. The
Uno, Nano, Pro Mini and Mega 2560 keep their port: a pulse on DTR resets them into their
bootloader, through the USB serial chip of the board or a serial bridge. A manifest may name the
STK500 protocols by their `boards.txt` names, `arduino` (`stk500v1`) and `wiring` (`stk500v2`).

## Layouts

```ts
import { checkLayout, writeLayout } from "nanoflash";

const text = await (await fetch("/layouts/esp32-s3-8mb.toml")).text();
const report = await checkLayout(text, [{ partition: "application", size: 1_048_576 }]);
const table: Uint8Array = await writeLayout(text, "espressif"); // or "mbr", "linker", "constants"
```

`LayoutReport` has `flashSize`, `minimumFlashSize` (for a layout with `size = "detect"`, else
`null`), `unallocated` and `partitions`. Each `PartitionReport` has `name`, `role`, `offset`,
`end`, `size`, `imageSize`, `headroom`, `headroomPercent`, and for a `detect` layout
`growsWithFlash` and `movesWithFlash` (its size or offset depends on the chip), `minimumSize` (the
minimum the layout declares, `0` for `remaining`) and `growth` (the bytes above it).

`LayoutOptions` is the last argument of both functions. `flashSize`, a number of bytes or a text
such as `"16 MiB"`, resolves a layout with `size = "detect"` for that flash instead of its
minimum; on a layout with a fixed size it is a `layout` error, and a size that does not parse is
an `invalid-argument` error. `checkLayout` still checks the images against the partitions on the
minimum flash, the sizes `flash` enforces before it knows the chip; `flashSize` only changes the
offsets, sizes and headroom shown. The linker regions and Rust constants describe what a firmware
can count on with any flash: for a size above the minimum, `writeLayout` fails with a `table`
error.

```ts
const report = await checkLayout(text, [], "layout.toml", { flashSize: "16 MiB" });
const table = await writeLayout(text, "espressif", "layout.toml", { flashSize: 16_777_216 });
```

## Errors

Every failure is a `NanoflashError` with `kind` (such as `no-sync`, `verification-failed`,
`not-granted`, `disconnected`), `errorClass` (`input`, `device` or `verification`), `message`,
`details` (the fields of the library, in camelCase), `during` and the `raw` object of the library.
When the user closes the port chooser, the kind is `no-port-chosen`; when the browser does not
show it at all, `port-request-refused` (a page in an iframe needs `allow="serial"`, and a
permissions policy may block Web Serial). `not-granted` means that the board came back as a
device the page has no permission for (see the component's bootloader button).

A WebAssembly trap (a bug of nanoflash) is fatal for its module, which cannot be instantiated
again. A layout call runs synchronously and sees the trap at once. `flash` and `detect` run in
microtasks, where a trap is an uncaught exception (the browser logs it) that would leave their
promise pending: while they run, the package listens for uncaught `WebAssembly.RuntimeError`s
(the `error` event of the page, `uncaughtExceptionMonitor` in Node) and rejects the call when one
comes. Either way, the call rejects with kind `module-broken` (class `device`), its port is
closed, and every later call that needs the module fails at once with the same error. Reload the
page.

## Component

`nanoflash/button` registers a `<nanoflash-button>` element that wraps this API (no dependency).
Importing `nanoflash` does not register it.

```html
<script type="module">import "nanoflash/button";</script>
<nanoflash-button manifest="firmware/manifest.json" label="Install"></nanoflash-button>
```

The manifest is ours or an esp-web-tools one, in JSON. Attributes: `manifest`, `label` (default
`Install`) and `erase-all` (erase the whole flash first; without it, the element offers a check
box when the manifest asks for it). The element asks for the port inside the click, shows the
progress and the notes of the library (`onMessage`), the result with what was not verified and
every warning, and the errors (a broken module asks to reload the page), and in a browser
without Web Serial it says so and points to the `nanoflash` command line. When the board comes
back in its bootloader under another USB identity, it shows a second button, "Select the board in
bootloader mode", which asks for that port; Install stays available beside it, to start over.
A manifest with boards of several protocols works too: the chosen port picks the board.

`data-state` on the element is one of `unsupported`, `loading`, `ready`, `connecting`, `erasing`,
`writing`, `verifying`, `resetting`, `done`, `error` and `bootloader-permission`. Events
(bubbling, composed): `nanoflash-progress` (detail: the progress event), `nanoflash-done` (the
report) and `nanoflash-error` (the error). Style it with `--nanoflash-button-background`,
`--nanoflash-button-color`, `--nanoflash-button-radius`, `--nanoflash-progress-color`,
`--nanoflash-font`, and the parts `button`, `erase`, `progress`, `message` and `bootloader-button`.

## Flasher page

`web/flasher` is a page around `<nanoflash-button>`. It is not part of the npm package (`files`
lists `dist` only). It reads a manifest from an `https:` URL (`?manifest=<URL>` or the text
field) or from files on the computer, and it needs a browser with Web Serial.

- A manifest URL of another origin than the page needs a tick in a checkbox. The label shows the
  whole manifest URL, not only its origin: one origin, such as `raw.githubusercontent.com`,
  serves the files of many publishers. The page also shows the boards, and the other origins that
  the manifest loads files from, and the label names them. The page gives the manifest to the
  button only after the tick. The server must allow cross-origin reads
  (`Access-Control-Allow-Origin`), and a redirect to another origin is refused.
- The button receives the manifest that the page fetched, as a `blob:` URL with every path
  resolved against the manifest URL. The manifest is downloaded once, and the button writes the
  text that the page showed.
- Files on the computer need no tick when every path of the manifest names a selected file.
  Exactly one `.json` file is the manifest. The page replaces each relative path of the manifest
  (`layout`, `image[].path`, `parts[].path`) by a `blob:` URL of the selected file with the same
  name (the last segment of the path). Two different paths with one file name are refused with a
  message that names both. The page revokes the `blob:` URLs when the user selects other files.
- A manifest on the computer that names a URL needs the same tick as a manifest URL, and the
  label names every origin of those URLs.
- Other sites can frame the page. GitHub Pages sends no `frame-ancestors` header, and a policy in
  a `meta` element cannot set it. `start.ts` therefore checks `window.top` and refuses to start
  inside a frame. This check is a second defence: the browser still asks the visitor to choose
  the serial port.
- `index.html` works only when `flasher/` (the compiled page), `flasher.css` and `nanoflash/` (the
  package) are served next to it, not from `web/flasher`.
- `index.html` carries a Content Security Policy in a `meta` element. It contains the SHA-256 hash
  of the import map, and `flasher.test.mjs` fails when the hash is wrong. Change the import map
  and the hash together.

### Hosted flasher

GitHub Pages serves the page at <https://alixanneraud.github.io/nanoflash/>. The workflow
`.github/workflows/pages.yml` deploys it after each push to `main` that changes `web/`,
`crates/nanoflash/`, `crates/nanoflash-web/`, `Cargo.toml`, `Cargo.lock`, `mise.toml` or the workflow, and when you start it by
hand. The footer of the page shows the version of `web/package.json` and the commit that the site
was built from (`site.json`).

- `https://alixanneraud.github.io/nanoflash/?manifest=<URL>` puts the URL in the manifest field
  and loads it. The URL must use `https:`. The manifest is on another origin than the page in
  most cases, so the page asks for the tick described above.
- The server of the manifest and of the files that it names must allow cross-origin reads
  (`Access-Control-Allow-Origin`). `raw.githubusercontent.com` and GitHub Pages send it. The
  download URLs of GitHub releases do not.
- Files on the computer need no cross-origin read: the page reads them with the file chooser.
- The site hosts no firmware and no manifest.

`mise run pages` builds the WebAssembly modules, checks their size, builds the package and the
page, and assembles the site in `target/pages`: `index.html`, `flasher.css`, `flasher/` (the
compiled page), `nanoflash/` (the compiled package without type declarations, with `wasm/`) and
`site.json`. `mise run pages-serve` does the same and serves `target/pages` at
`http://localhost:8000/`. Open the page through `pages-serve`: `web/flasher/index.html` alone does
not work, because it needs `flasher.css`, `flasher/` and `nanoflash/` next to it.

`npm run build:flasher` compiles the page to `web/flasher/dist` (git-ignored), after `npm run
build`. The tests of `web/test/flasher.test.mjs` and `web/test/flasher-page.test.mjs` (the trust gate, in a
simulated browser page) import that output, so run `mise run web-test`,
which builds it, and not `npm test` alone, on a fresh checkout.

## Bundlers

The WebAssembly modules ship in `dist/wasm` and are loaded relative to the module that imports
them (`new URL("...wasm", import.meta.url)`). Each module (`espressif`, `samba`, and `avr` for
the three AVR protocols) is a separate dynamic import, so a bundler loads only the module of the
board that is flashed. If your bundler
does not copy `.wasm` files it finds this way, copy `node_modules/nanoflash/dist/wasm` next to the
chunk.

## Licence

MIT OR Apache-2.0.

// The `picoboot` WebAssembly module and the public API over a mocked WebUSB device that follows
// the USB transcripts of crates/nanoflash/tests/transcripts/picoboot. The native tests replay the
// same files (crates/nanoflash/tests/picoboot_transcripts.rs), so the browser path and the native
// path are checked against the same sessions. The simulator made them: no board did.

import assert from "node:assert/strict";
import { posix } from "node:path";
import { afterEach, beforeEach, test } from "node:test";

import { detect, prepare } from "../dist/index.js";
import {
  installFetch,
  installUsbNavigator,
  loadModule,
  repositoryBytes,
  repositoryFile,
} from "./environment.mjs";
import { BOOTSEL_INTERFACES, mockUsb } from "./mock-usb.mjs";

const TESTS = "crates/nanoflash/tests";
const BASE = "https://boards.test/boards";
const MANIFEST = "rp2350-picoboot.json";
const FLASH_OPTIONS = JSON.stringify({ board_identifier: null, erase_all: false, verify: true });

let fetchRecord = null;
let restoreNavigator = null;

beforeEach(() => {
  fetchRecord = installFetch();
});

afterEach(() => {
  restoreNavigator?.();
  restoreNavigator = null;
  fetchRecord?.restore();
  fetchRecord = null;
});

/** Installs a `navigator.usb` whose device follows the transcript `name`. */
function bootsel(name) {
  const text = repositoryFile(`${TESTS}/transcripts/picoboot/${name}.txt`);
  const mock = mockUsb(text, { interfaces: BOOTSEL_INTERFACES });
  restoreNavigator = installUsbNavigator(mock.usb);
  return mock;
}

function manifestText() {
  return repositoryFile(`${TESTS}/boards/${MANIFEST}`);
}

/** Reads the paths of a manifest of `crates/nanoflash/tests/boards`, as a browser would fetch them. */
function boardFile(path) {
  return Promise.resolve(repositoryBytes(posix.join(TESTS, "boards", path)));
}

/** Runs `promise`, which must reject, and gives what it rejected with. */
async function rejection(promise) {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  assert.fail("expected a rejection");
}

test("flashes, verifies and starts the application", async () => {
  const { flash } = await loadModule("picoboot");
  const mock = bootsel("rp2350-flash");
  const stages = new Set();
  const report = await flash(manifestText(), mock.device, FLASH_OPTIONS, boardFile, (event) => {
    if ("stage" in event) stages.add(event.stage);
  });
  assert.equal(report.board, "pico-2");
  assert.equal(report.verified, true);
  assert.deepEqual(report.warnings, []);
  assert.equal(report.chip.chip, "rp2350");
  assert.deepEqual([...stages], ["connecting", "erasing", "writing", "verifying", "resetting"]);
  mock.finish();
  // The module claims the PICOBOOT interface only, and sends no `SET_INTERFACE`: the boot ROM
  // stalls it.
  assert.deepEqual(mock.log, ["open", "claim 1", "close"]);
  assert.equal(mock.device.opened, false);
});

test("a device that leaves before the end of the reboot is flashed", async () => {
  const { flash } = await loadModule("picoboot");
  const mock = bootsel("rp2350-reboot-leaves");
  const report = await flash(manifestText(), mock.device, FLASH_OPTIONS, boardFile, () => {});
  assert.equal(report.verified, true);
  assert.deepEqual(report.warnings, []);
  mock.finish();
});

test("a refused write names the status, and the device is closed", async () => {
  const { flash } = await loadModule("picoboot");
  const mock = bootsel("rp2350-write-refused");
  const error = await rejection(flash(manifestText(), mock.device, FLASH_OPTIONS, boardFile, () => {}));
  assert.equal(error.kind, "picoboot");
  assert.equal(error.class, "device");
  assert.match(error.message, /WRITE at 0x10000000 .*PICOBOOT_NOT_PERMITTED/);
  mock.finish();
  assert.equal(mock.device.opened, false);
});

test("reads the UF2 file of an image", async () => {
  const { flash } = await loadModule("picoboot");
  const mock = bootsel("rp2350-flash");
  // The image of the transcript as two blocks of the family rp2350-arm-s, the second filled.
  const image = repositoryBytes(`${TESTS}/images/rp2350-application.bin`);
  const file = new Uint8Array(1024);
  for (const index of [0, 1]) {
    const view = new DataView(file.buffer, index * 512, 512);
    const words = [0x0a324655, 0x9e5d5157, 0x2000, 0x10000000 + index * 256, 256, index, 2, 0xe48bff59];
    words.forEach((word, position) => view.setUint32(position * 4, word, true));
    file.fill(0xff, index * 512 + 32, index * 512 + 288);
    file.set(image.subarray(index * 256, (index + 1) * 256), index * 512 + 32);
    view.setUint32(508, 0x0ab16f30, true);
  }
  const manifest = manifestText().replace("rp2350-application.bin", "firmware.uf2");
  const read = (path) => (path.endsWith(".uf2") ? Promise.resolve(file) : boardFile(path));
  const report = await flash(manifest, mock.device, FLASH_OPTIONS, read, () => {});
  assert.equal(report.verified, true);
  assert.equal(report.images[0].size, 512);
});

test("detects an RP2350 that the user chose, and leaves it in BOOTSEL mode", async () => {
  const mock = bootsel("rp2350-detect");
  const chip = await detect({ protocol: "picoboot" });
  assert.deepEqual(mock.requests, [
    { filters: [{ vendorId: 0x2e8a, productId: 0x000f }, { vendorId: 0x2e8a, productId: 0x0003 }] },
  ]);
  assert.equal(chip.protocol, "picoboot");
  assert.equal(chip.chip, "rp2350");
  // The boot ROM does not tell the size of the flash.
  assert.equal(chip.flashSize, null);
  mock.finish();
});

test("detects an RP2040", async () => {
  const mock = bootsel("rp2040-detect");
  const chip = await detect({ protocol: "picoboot", device: mock.device });
  assert.equal(chip.chip, "rp2040");
  assert.equal(chip.flashSize, null);
  assert.equal(chip.writableTo, 0x100_0000);
  mock.finish();
});

test("flashes, verifies and starts the application of an RP2040", async () => {
  const { flash } = await loadModule("picoboot");
  const mock = bootsel("rp2040-flash");
  const manifest = repositoryFile(`${TESTS}/boards/rp2040-picoboot.json`);
  const report = await flash(manifest, mock.device, FLASH_OPTIONS, boardFile, () => {});
  assert.equal(report.verified, true);
  assert.equal(report.chip.chip, "rp2040");
  assert.deepEqual(report.warnings, []);
  mock.finish();
});

test("a transfer that stays pending after its timeout is not tried again", async (context) => {
  // The end of the command EXCLUSIVE_ACCESS never comes. The browser keeps the transfer, which
  // would take the end of the next try, so the module reports the timeout and resets the
  // interface.
  const lines = repositoryFile(`${TESTS}/transcripts/picoboot/rp2350-detect.txt`).split("\n");
  const claim = lines.findIndex((line) => line.startsWith("> bulk-out 03 0b d1 1f 43 03 00 00 00 01 01"));
  const text = [
    ...lines.slice(0, claim + 2),
    "! timeout",
    "> in vendor interface 42 0000 0001 len 16",
    "< 03 00 00 00 00 00 00 00 01 01 00 00 00 00 00 00",
    "> clear-halt 84",
    "> clear-halt 03",
    "> out vendor interface 41 0000 0001",
  ].join("\n");
  const mock = mockUsb(text, { interfaces: BOOTSEL_INTERFACES, pendingTimeouts: true });
  restoreNavigator = installUsbNavigator(mock.usb);
  // The timeouts of the module are seconds: let them pass a hundred times faster.
  const { setTimeout: original } = globalThis;
  globalThis.setTimeout = (callback, delay, ...rest) => original(callback, delay / 100, ...rest);
  context.after(() => {
    globalThis.setTimeout = original;
  });
  const error = await rejection(detect({ protocol: "picoboot", device: mock.device }));
  assert.match(error.message, /EXCLUSIVE_ACCESS/);
  assert.doesNotMatch(error.message, /tries/);
  mock.finish();
});

test("a module refuses to detect the protocol of another module", async () => {
  const { detect: detectDevice } = await loadModule("dfu");
  const mock = bootsel("rp2350-detect");
  const options = JSON.stringify({ protocol: "picoboot" });
  const error = await rejection(detectDevice(mock.device, options, () => {}));
  assert.equal(error.kind, "protocol-not-enabled");
});

test("the public API flashes the device that the user chose", async () => {
  const prepared = await prepare(`${BASE}/${MANIFEST}`);
  assert.deepEqual(prepared.protocols, ["picoboot"]);
  assert.deepEqual(prepared.transports, ["usb"]);
  const mock = bootsel("rp2350-flash");
  const report = await prepared.flash();
  assert.deepEqual(mock.requests, [{ filters: [{ vendorId: 0x2e8a, productId: 0x000f }] }]);
  assert.equal(report.verified, true);
  assert.deepEqual(report.images, [{ label: "application", offset: 0, size: 300 }]);
  mock.finish();
});

test("the device picks the module of a manifest with DFU and PICOBOOT boards", async () => {
  const dfu = JSON.parse(repositoryFile(`${TESTS}/boards/stm32f411-dfu.json`)).board;
  const pico = JSON.parse(manifestText()).board;
  const served = globalThis.fetch;
  globalThis.fetch = async (input) =>
    String(input) === `${BASE}/both.json`
      ? new Response(JSON.stringify({ board: [...dfu, ...pico] }))
      : served(input);
  const prepared = await prepare(`${BASE}/both.json`);
  assert.deepEqual(prepared.transports, ["usb"]);
  const mock = bootsel("rp2350-flash");
  const report = await prepared.flash({ device: mock.device });
  assert.equal(report.board, "pico-2");
  mock.finish();
  const unknown = { vendorId: 0x1209, productId: 1, close: async () => {} };
  const error = await rejection(prepared.flash({ device: unknown }));
  assert.equal(error.kind, "no-matching-board");
  assert.match(error.message, /1209:0001/);
});

test("the mock refuses an endpoint of an interface that is not claimed, as WebUSB does", async () => {
  const mock = mockUsb("! identity 2e8a:000f\n> bulk-out 03\n", { interfaces: BOOTSEL_INTERFACES });
  await mock.device.open();
  await assert.rejects(mock.device.transferOut(3, new Uint8Array()), { name: "NotFoundError" });
  await assert.rejects(mock.device.claimInterface(0), { name: "SecurityError" });
  await mock.device.claimInterface(1);
  await mock.device.transferOut(3, new Uint8Array());
  mock.finish();
});

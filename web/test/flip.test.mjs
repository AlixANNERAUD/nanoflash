// The `flip` WebAssembly module and the public API over a mocked WebUSB device that follows the
// USB transcripts recorded on a Mega 2560 Rev3 ATmega16U2. The native tests replay the same files
// (crates/nanoflash/tests/flip_transcripts.rs), so the browser path and the native path are
// checked against the same sessions.

import assert from "node:assert/strict";
import { posix } from "node:path";
import { afterEach, beforeEach, test } from "node:test";

import { NanoflashError, detect, prepare } from "../dist/index.js";
import {
  installFetch,
  installUsbNavigator,
  loadModule,
  repositoryBytes,
  repositoryFile,
} from "./environment.mjs";
import { mockUsb } from "./mock-usb.mjs";

const TESTS = "crates/nanoflash/tests";
const BASE = "https://boards.test/boards";
const MANIFEST = "atmega16u2-flip.json";
const FLASH_OPTIONS = JSON.stringify({ board_identifier: null, erase_all: false, verify: true });

function transcript(name) {
  return repositoryFile(`${TESTS}/transcripts/flip/${name}.txt`);
}

function manifestText() {
  return repositoryFile(`${TESTS}/boards/${MANIFEST}`);
}

/** Reads the paths of a manifest of `crates/nanoflash/tests/boards`, as a browser would fetch them. */
function boardFile(path) {
  return Promise.resolve(repositoryBytes(posix.join(TESTS, "boards", path)));
}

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
  const { flash } = await loadModule("flip");
  const mock = mockUsb(transcript("atmega16u2-flash"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const events = [];
  const report = await flash(manifestText(), mock.device, FLASH_OPTIONS, boardFile, (event) =>
    events.push(event),
  );
  assert.equal(report.board, "mega2560-usb-bridge");
  assert.equal(report.verified, true);
  assert.deepEqual(report.images, [{ label: "application", offset: 0, size: 300 }]);
  assert.deepEqual(report.warnings, []);
  assert.equal(report.chip.protocol, "flip");
  assert.equal(report.chip.chip, "atmega16u2");
  assert.equal(report.chip.flash_size, 16 * 1024);
  assert.equal(report.chip.writable_to, 0x3000);
  assert.deepEqual(report.chip.usb, { vendor: 0x03eb, product: 0x2fef, serial_number: null });
  assert.deepEqual(
    [...new Set(events.filter((event) => "stage" in event).map((event) => event.stage))],
    ["connecting", "erasing", "writing", "verifying", "resetting"],
  );
  // Every transfer of the transcript was made, down to the start command and its lost device.
  mock.finish();
  assert.deepEqual(mock.log, ["open", "claim 0", "close"]);
  assert.equal(mock.device.opened, false);
});

test("detects an ATmega16U2 over WebUSB and leaves it in DFU mode", async () => {
  const mock = mockUsb(transcript("atmega16u2-detect"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const chip = await detect({ protocol: "flip" });
  assert.deepEqual(mock.requests, [
    { filters: [{ vendorId: 0x03eb, productId: 0x2fef }] },
  ]);
  assert.equal(chip.protocol, "flip");
  assert.equal(chip.chip, "atmega16u2");
  assert.equal(chip.flashSize, 16 * 1024);
  assert.equal(chip.writableFrom, null);
  assert.equal(chip.writableTo, 0x3000);
  assert.equal(chip.erasesToEnd, false);
  assert.deepEqual(chip.usb, { vendor: 0x03eb, product: 0x2fef, serialNumber: null });
  mock.finish();
  assert.deepEqual(mock.log, ["open", "claim 0", "close"]);
});

test("detect refuses a device that is not an ATmega16U2", async () => {
  const mock = mockUsb("! identity 03eb:2fee\n");
  restoreNavigator = installUsbNavigator(mock.usb);
  const error = await rejection(detect({ protocol: "flip", device: mock.device }));
  assert.equal(error.kind, "flip");
  assert.equal(error.errorClass, "device");
  assert.match(error.message, /not an ATmega16U2/);
  assert.equal(mock.device.opened, false);
});

test("prepares a FLIP manifest with only its bootloader device", async () => {
  const prepared = await prepare(`${BASE}/${MANIFEST}`);
  assert.deepEqual(prepared.protocols, ["flip"]);
  assert.deepEqual(prepared.transports, ["usb"]);
  // The manifest lists 2341:0042 in application-devices, but nanoflash cannot detach it.
  assert.deepEqual(prepared.usbFilters, [{ vendorId: 0x03eb, productId: 0x2fef }]);
  assert.deepEqual(prepared.usbBootloaderFilters, [{ vendorId: 0x03eb, productId: 0x2fef }]);
  assert.deepEqual(prepared.filters, []);
  assert.deepEqual(prepared.bootloaderFilters, []);
});

test("flashes with the device the user chose in the chooser", async () => {
  const mock = mockUsb(transcript("atmega16u2-flash"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const stages = [];
  const report = await (await prepare(`${BASE}/${MANIFEST}`)).flash({
    onProgress: (event) => stages.push(event.stage),
  });
  assert.deepEqual(mock.requests, [
    { filters: [{ vendorId: 0x03eb, productId: 0x2fef }] },
  ]);
  assert.equal(report.board, "mega2560-usb-bridge");
  assert.equal(report.verified, true);
  assert.deepEqual(report.images, [{ label: "application", offset: 0, size: 300 }]);
  assert.equal(report.chip.protocol, "flip");
  assert.ok(stages.includes("writing"));
  mock.finish();
  assert.equal(mock.device.opened, false);
});

test("a baud rate is refused for a FLIP board", async () => {
  const mock = mockUsb(transcript("atmega16u2-flash"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const error = await rejection(
    (await prepare(`${BASE}/${MANIFEST}`)).flash({ device: mock.device, baudRate: 115200 }),
  );
  assert.ok(error instanceof NanoflashError);
  assert.equal(error.kind, "invalid-argument");
  assert.equal(error.errorClass, "input");
  assert.match(error.message, /baud rate/);
  assert.deepEqual(mock.log, []);
});

test("a module refuses to detect the protocol of another module", async () => {
  const { detect: detectDevice } = await loadModule("dfu");
  const mock = mockUsb(transcript("atmega16u2-detect"));
  const options = JSON.stringify({ protocol: "flip" });
  const error = await rejection(detectDevice(mock.device, options, () => {}));
  assert.equal(error.kind, "protocol-not-enabled");
});

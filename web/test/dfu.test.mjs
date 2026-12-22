// The `dfu` WebAssembly module and the public API over a mocked WebUSB device that follows the USB
// transcripts of crates/nanoflash/tests/transcripts/dfu. The native tests replay the same files
// (crates/nanoflash/tests/dfu_transcripts.rs), so the browser path and the native path are checked
// against the same sessions. The simulator made them: no board did.

import assert from "node:assert/strict";
import { posix } from "node:path";
import { afterEach, beforeEach, test } from "node:test";

import { NanoflashError, detect, isSupported, prepare, requestDevice } from "../dist/index.js";
import {
  fastPolls,
  installFetch,
  installNavigator,
  installUsbNavigator,
  loadModule,
  repositoryBytes,
  repositoryFile,
} from "./environment.mjs";
import { DFU_MODE_INTERFACE, mockUsb } from "./mock-usb.mjs";

const TESTS = "crates/nanoflash/tests";
const BASE = "https://boards.test/boards";
const MANIFEST = "stm32f411-dfu.json";

function transcript(name) {
  return repositoryFile(`${TESTS}/transcripts/dfu/${name}.txt`);
}

function manifestText() {
  return repositoryFile(`${TESTS}/boards/${MANIFEST}`);
}

/** The manifest of a board that runs its application: it is detached into the DFU mode. */
function detachingManifestText() {
  return repositoryFile(`${TESTS}/boards/stm32f411-dfu-detach.json`);
}

/** Reads the paths of a manifest of `crates/nanoflash/tests/boards`, as a browser would fetch them. */
function boardFile(path) {
  return Promise.resolve(repositoryBytes(posix.join(TESTS, "boards", path)));
}

/** The run-time interface of DFU of an application: class 0xfe, subclass 1, protocol 1. */
const RUNTIME_INTERFACE = { interfaceClass: 0xfe, interfaceSubclass: 1, interfaceProtocol: 1 };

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

/** Runs `promise`, which must reject, and gives what it rejected with. */
async function rejection(promise) {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  assert.fail("expected a rejection");
}

test("detects a DFU device over a mocked WebUSB device", async () => {
  const { detect: detectDevice } = await loadModule("dfu");
  const mock = mockUsb(transcript("stm32f411-detect"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const stages = [];
  const chip = await detectDevice(mock.device, JSON.stringify({}), (event) => stages.push(event.stage));
  assert.equal(chip.protocol, "dfu");
  // DFU cannot tell the chip: the module names the family of the bootloader.
  assert.equal(chip.chip, "stm32");
  assert.equal(chip.flash_size, 512 * 1024);
  assert.deepEqual(chip.usb, { vendor: 0x0483, product: 0xdf11, serial_number: "377A35643238" });
  mock.finish();
  assert.deepEqual(mock.log, ["open", "claim 0", "close"]);
  assert.equal(mock.device.opened, false);
  assert.ok(stages.includes("connecting"));
});

test("selects a setting of an interface that has several", async () => {
  const { detect: detectDevice } = await loadModule("dfu");
  // The bootloader of an STM32F411 has four memories, one for each alternate setting.
  const mock = mockUsb(transcript("stm32f411-detect"), { interfaces: [{ ...DFU_MODE_INTERFACE, settings: 4 }] });
  restoreNavigator = installUsbNavigator(mock.usb);
  await detectDevice(mock.device, JSON.stringify({}), () => {});
  mock.finish();
  // With one setting, the other tests see no `select`: a device may stall `SET_INTERFACE` then.
  assert.deepEqual(mock.log, ["open", "claim 0", "select 0 0", "close"]);
});

test("flashes, verifies and leaves the DFU mode", async () => {
  const { flash } = await loadModule("dfu");
  const mock = mockUsb(transcript("stm32f411-flash"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const events = [];
  const report = await flash(manifestText(), mock.device, FLASH_OPTIONS, boardFile, (event) =>
    events.push(event),
  );
  assert.equal(report.board, "black-pill");
  assert.equal(report.verified, true);
  assert.deepEqual(
    report.images.map((image) => [image.label, image.offset, image.size]),
    [["application", 0, 300]],
  );
  assert.deepEqual(report.warnings, []);
  assert.equal(report.chip.chip, "stm32f411");
  assert.deepEqual(
    [...new Set(events.filter((event) => "stage" in event).map((event) => event.stage))],
    ["connecting", "erasing", "writing", "verifying", "resetting"],
  );
  // Every transfer of the transcript was made, down to the leave command.
  mock.finish();
  assert.deepEqual(mock.log, ["open", "claim 0", "close"]);
  assert.equal(mock.device.opened, false);
});

test("a stalled request fails the flash, and the device is closed", async () => {
  const { flash } = await loadModule("dfu");
  const mock = mockUsb(transcript("stm32f411-stall"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const error = await rejection(flash(manifestText(), mock.device, FLASH_OPTIONS, boardFile, () => {}));
  assert.equal(error.class, "device");
  assert.match(error.message, /stall/);
  // The session leaves the DFU mode after the failure, as the transcript says.
  mock.finish();
  assert.equal(mock.device.opened, false);
});

test("waits for a device that stays busy", async () => {
  const { flash } = await loadModule("dfu");
  const mock = mockUsb(transcript("stm32f411-busy"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const report = await flash(manifestText(), mock.device, FLASH_OPTIONS, boardFile, () => {});
  assert.equal(report.verified, true);
  mock.finish();
});

test("detaches an application, then opens the device of the DFU mode again", async () => {
  const { flash } = await loadModule("dfu");
  const mock = mockUsb(transcript("stm32f411-detach-flash"), { interfaces: [RUNTIME_INTERFACE] });
  restoreNavigator = installUsbNavigator(mock.usb);
  const messages = [];
  const report = await flash(detachingManifestText(), mock.device, FLASH_OPTIONS, boardFile, (event) => {
    if ("message" in event) messages.push(event.message);
  });
  assert.equal(report.board, "black-pill");
  assert.equal(report.verified, true);
  mock.finish();
  // `! reopen` made a second `USBDevice` appear with the identity of the DFU mode.
  assert.equal(mock.devices.length, 2);
  assert.equal(mock.devices[1].productId, 0xdf11);
  assert.ok(mock.devices.every((device) => device.opened === false));
  // WebUSB refuses a request to an interface that is not claimed: the transport claims the
  // interface of the application for `DFU_DETACH`.
  assert.deepEqual(mock.log, ["open", "claim 0", "open", "claim 0", "close", "close"]);
  assert.ok(messages.some((message) => /detaching/.test(message)), messages.join("; "));
});

test("a device that was not granted after the detach gives not-granted", async () => {
  // The transcript stops after DFU_DETACH: no device of the DFU mode is ever listed.
  const full = transcript("stm32f411-detach-flash");
  const text = full.slice(0, full.indexOf("! reopen"));
  const { flash } = await loadModule("dfu");
  const mock = mockUsb(text, { interfaces: [RUNTIME_INTERFACE] });
  restoreNavigator = installUsbNavigator(mock.usb);
  const restorePolls = fastPolls();
  let error;
  try {
    error = await rejection(
      flash(detachingManifestText(), mock.device, FLASH_OPTIONS, boardFile, () => {}),
    );
  } finally {
    restorePolls();
  }
  assert.equal(error.kind, "transport");
  assert.equal(error.error.kind, "not-granted");
  assert.match(error.message, /0483:df11/);
  mock.finish();
  assert.equal(mock.device.opened, false);
});

test("the mock refuses a request to an interface that is not claimed, as WebUSB does", async () => {
  const mock = mockUsb("! identity 0483:df11 ABC\n> in class interface 05 0000 0000 len 6\n");
  const setup = { requestType: "class", recipient: "interface", request: 5, value: 0, index: 0x0100 };
  await mock.device.open();
  // The low byte of `index` is the interface number: 0x0100 is the interface 0.
  await assert.rejects(mock.device.controlTransferIn(setup, 6), { name: "InvalidStateError" });
  await assert.rejects(mock.device.controlTransferOut(setup), { name: "InvalidStateError" });
  assert.deepEqual(mock.mismatches, []);
  await mock.device.claimInterface(0);
  await mock.device.controlTransferIn({ ...setup, index: 0 }, 6);
  mock.finish();
});

test("a USB device has no baud rate", async () => {
  const { flash } = await loadModule("dfu");
  const mock = mockUsb(transcript("stm32f411-flash"));
  const options = JSON.stringify({ board_identifier: null, erase_all: false, verify: true, baud_rate: 115200 });
  const error = await rejection(flash(manifestText(), mock.device, options, boardFile, () => {}));
  assert.equal(error.kind, "invalid-argument");
  assert.equal(error.class, "input");
  // The device was never opened: the options are checked first.
  assert.deepEqual(mock.log, []);
});

test("a transfer that the browser refuses to complete is an error, not a hang", async () => {
  const { detect: detectDevice } = await loadModule("dfu");
  // A device that says nothing of its descriptors: the transfer fails with a transfer error.
  const mock = mockUsb("! identity 0483:df11 ABC\n> in standard device 06 0200 0000 len 9\n! timeout\n");
  const error = await rejection(detectDevice(mock.device, JSON.stringify({}), () => {}));
  assert.equal(error.class, "device");
  assert.equal(mock.device.opened, false);
});

test("a device that left is a disconnection", async () => {
  const { detect: detectDevice } = await loadModule("dfu");
  const mock = mockUsb("! identity 0483:df11 ABC\n> in standard device 06 0200 0000 len 9\n! disconnect\n");
  const error = await rejection(detectDevice(mock.device, JSON.stringify({}), () => {}));
  assert.equal(error.kind, "transport");
  assert.equal(error.error.kind, "disconnected");
});

// The public API.

test("isSupported tells Web Serial and WebUSB apart", () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  try {
    Object.defineProperty(globalThis, "navigator", { value: {}, configurable: true });
    assert.equal(isSupported(), false);
    assert.equal(isSupported("serial"), false);
    assert.equal(isSupported("usb"), false);
    restoreNavigator = installUsbNavigator({});
    // Without an argument it tells Web Serial only, as it always did.
    assert.equal(isSupported(), false);
    assert.equal(isSupported("usb"), true);
    assert.equal(isSupported("serial"), false);
    restoreNavigator();
    restoreNavigator = installNavigator([]);
    assert.equal(isSupported(), true);
    assert.equal(isSupported("serial"), true);
    assert.equal(isSupported("usb"), false);
  } finally {
    restoreNavigator?.();
    restoreNavigator = null;
    if (previous === undefined) delete globalThis.navigator;
    else Object.defineProperty(globalThis, "navigator", previous);
  }
});

test("prepares a manifest with a DFU board", async () => {
  const prepared = await prepare(`${BASE}/${MANIFEST}`);
  assert.deepEqual(prepared.protocols, ["dfu"]);
  assert.deepEqual(prepared.transports, ["usb"]);
  assert.deepEqual(prepared.usbFilters, [{ vendorId: 0x0483, productId: 0xdf11 }]);
  assert.deepEqual(prepared.usbBootloaderFilters, [{ vendorId: 0x0483, productId: 0xdf11 }]);
  // No board has a serial port.
  assert.deepEqual(prepared.filters, []);
  assert.deepEqual(prepared.bootloaderFilters, []);
});

test("flashes with the device the user chose in the chooser", async () => {
  const mock = mockUsb(transcript("stm32f411-flash"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const stages = [];
  const report = await (await prepare(`${BASE}/${MANIFEST}`)).flash({
    onProgress: (event) => stages.push(event.stage),
  });
  // `requestDevice` asks for the devices of the manifest, as the first thing the call does.
  assert.deepEqual(mock.requests, [{ filters: [{ vendorId: 0x0483, productId: 0xdf11 }] }]);
  assert.equal(report.board, "black-pill");
  assert.equal(report.verified, true);
  assert.deepEqual(report.chip.usb, { vendor: 0x0483, product: 0xdf11, serialNumber: "377A35643238" });
  assert.deepEqual(report.images, [{ label: "application", offset: 0, size: 300 }]);
  assert.ok(stages.includes("writing"));
  mock.finish();
  assert.equal(mock.device.opened, false);
});

test("flashes with a device that the page already has", async () => {
  const mock = mockUsb(transcript("stm32f411-flash"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const report = await (await prepare(`${BASE}/${MANIFEST}`)).flash({ device: mock.device });
  assert.equal(report.verified, true);
  assert.deepEqual(mock.requests, []);
  mock.finish();
});

test("a closed chooser is no-device-chosen", async () => {
  const mock = mockUsb(transcript("stm32f411-flash"), {
    onRequestDevice: () => {
      throw new DOMException("No device selected.", "NotFoundError");
    },
  });
  restoreNavigator = installUsbNavigator(mock.usb);
  const error = await rejection((await prepare(`${BASE}/${MANIFEST}`)).flash());
  assert.ok(error instanceof NanoflashError);
  assert.equal(error.kind, "no-device-chosen");
  assert.equal(error.errorClass, "input");
});

test("a chooser that the browser refused is device-request-refused", async () => {
  const mock = mockUsb(transcript("stm32f411-flash"), {
    onRequestDevice: () => {
      throw new DOMException("Must be handling a user gesture to show a permission request.", "SecurityError");
    },
  });
  restoreNavigator = installUsbNavigator(mock.usb);
  const error = await rejection(requestDevice([]));
  assert.equal(error.kind, "device-request-refused");
  assert.match(error.message, /user gesture/);
});

test("a browser without WebUSB is unsupported-browser", async () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  Object.defineProperty(globalThis, "navigator", { value: {}, configurable: true });
  try {
    const error = await rejection(requestDevice([]));
    assert.equal(error.kind, "unsupported-browser");
    assert.match(error.message, /WebUSB/);
  } finally {
    if (previous === undefined) delete globalThis.navigator;
    else Object.defineProperty(globalThis, "navigator", previous);
  }
});

test("a baud rate is refused for a DFU board", async () => {
  const mock = mockUsb(transcript("stm32f411-flash"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const error = await rejection(
    (await prepare(`${BASE}/${MANIFEST}`)).flash({ device: mock.device, baudRate: 115200 }),
  );
  assert.equal(error.kind, "invalid-argument");
  assert.equal(error.errorClass, "input");
  assert.match(error.message, /baud rate/);
  assert.deepEqual(mock.log, []);
});

test("a port and a device together are refused", async () => {
  const mock = mockUsb(transcript("stm32f411-flash"));
  const error = await rejection(
    (await prepare(`${BASE}/${MANIFEST}`)).flash({ device: mock.device, port: {} }),
  );
  assert.equal(error.kind, "invalid-argument");
  assert.equal(error.errorClass, "input");
  assert.match(error.message, /not both/);
});

test("detects the device that the user chose", async () => {
  const mock = mockUsb(transcript("stm32f411-detect"));
  restoreNavigator = installUsbNavigator(mock.usb);
  const chip = await detect({ protocol: "dfu" });
  // `detect` asks for the system bootloader of an STM32 chip when it is not told otherwise.
  assert.deepEqual(mock.requests, [{ filters: [{ vendorId: 0x0483, productId: 0xdf11 }] }]);
  assert.equal(chip.chip, "stm32");
  assert.equal(chip.flashSize, 512 * 1024);
  assert.equal(chip.protocol, "dfu");
  mock.finish();
});

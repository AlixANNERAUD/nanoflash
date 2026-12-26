// <nanoflash-button> in Node, over happy-dom, the WebAssembly modules and a mocked Web Serial.

import assert from "node:assert/strict";
import { afterEach, before, beforeEach, test } from "node:test";

import { GlobalRegistrator } from "@happy-dom/global-registrator";

import { fastPolls, installFetch, installNavigator, installUsbNavigator, repositoryFile } from "./environment.mjs";
import { mockPort } from "./mock-serial.mjs";
import { BOOTSEL_INTERFACES, mockUsb } from "./mock-usb.mjs";

const BASE = "https://boards.test/boards";
const NODE_GLOBALS = [
  "ReadableStream",
  "WritableStream",
  "TransformStream",
  "TextEncoder",
  "TextDecoder",
  "Response",
  "Request",
  "Headers",
  "Blob",
];
const MESSAGE_UNSUPPORTED = /Chrome/;

let fetchRecord = null;
let restoreNavigator = null;
let element = null;

before(async () => {
  // The mock port and WebAssembly.instantiateStreaming need Node's own streams and Response.
  const kept = {};
  for (const name of NODE_GLOBALS) kept[name] = globalThis[name];
  GlobalRegistrator.register();
  Object.assign(globalThis, kept);
  await import("../dist/button.js");
});

beforeEach(() => {
  fetchRecord = installFetch();
});

afterEach(() => {
  element?.remove();
  element = null;
  restoreNavigator?.();
  restoreNavigator = null;
  fetchRecord?.restore();
  fetchRecord = null;
});

function transcript(name, protocol = "espressif") {
  return repositoryFile(`crates/nanoflash/tests/transcripts/${protocol}/${name}.transcript`);
}

function dfuTranscript(name) {
  return repositoryFile(`crates/nanoflash/tests/transcripts/dfu/${name}.txt`);
}

function mount(manifest, attributes = {}) {
  element = document.createElement("nanoflash-button");
  element.setAttribute("manifest", `${BASE}/${manifest}`);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  document.body.append(element);
  return element;
}

function events(target, ...names) {
  const seen = [];
  for (const name of names) target.addEventListener(name, (event) => seen.push(event));
  return seen;
}

async function until(predicate, what, milliseconds = 6000) {
  for (let attempt = 0; attempt < milliseconds / 10; attempt += 1) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  assert.fail(`timed out waiting for ${what} (state ${element.dataset.state}: ${element.shadowRoot.querySelector("p").textContent})`);
}

const state = () => element.dataset.state;
const part = (name) => element.shadowRoot.querySelector(`[part~="${name}"]`);
const waitFor = (wanted, milliseconds) =>
  until(() => state() === wanted, `the state ${wanted}`, milliseconds);

test("unsupported without Web Serial", async () => {
  mount("esp32-s3-usb.json");
  await waitFor("unsupported");
  assert.match(part("message").textContent, MESSAGE_UNSUPPORTED);
  assert.equal(part("button").disabled, true);
});

test("ready with its label", async () => {
  restoreNavigator = installNavigator([]);
  mount("esp32-s3-usb.json", { label: "Flash it" });
  await waitFor("ready");
  assert.equal(part("button").textContent, "Flash it");
  assert.equal(part("button").disabled, false);
  assert.equal(part("bootloader-button").hidden, true);
  assert.equal(part("progress").hidden, true);
});

test("offers to erase when the manifest asks", async () => {
  restoreNavigator = installNavigator([]);
  mount("esp-web-tools.json");
  await waitFor("ready");
  assert.equal(part("erase").hidden, false);
  element.remove();
  mount("esp-web-tools.json", { "erase-all": "" });
  await waitFor("ready");
  assert.equal(part("erase").hidden, true);
  element.remove();
  mount("esp32-s3-usb.json");
  await waitFor("ready");
  assert.equal(part("erase").hidden, true);
});

test("flashes and reports done", async () => {
  const { port, finish } = mockPort(transcript("flash-esp32s3-usb"));
  restoreNavigator = installNavigator([port], { onRequestPort: () => port });
  mount("esp32-s3-usb.json");
  const seen = events(element, "nanoflash-progress", "nanoflash-done", "nanoflash-error");
  await waitFor("ready");
  part("button").click();
  await waitFor("done");
  finish();
  assert.match(part("message").textContent, /^Done: esp32-s3-devkitc was written and restarted\.$/);
  const progress = seen.filter((event) => event.type === "nanoflash-progress");
  assert.ok(progress.some((event) => event.detail.stage === "writing"));
  assert.ok(progress.every((event) => event.bubbles && event.composed));
  const done = seen.filter((event) => event.type === "nanoflash-done");
  assert.equal(done.length, 1);
  assert.equal(done[0].detail.verified, true);
  assert.equal(seen.filter((event) => event.type === "nanoflash-error").length, 0);
});

test("requests the port before any await", async () => {
  const { port, finish } = mockPort(transcript("flash-esp32s3-usb"));
  let requestedAt = null;
  restoreNavigator = installNavigator([port], {
    onRequestPort: () => {
      requestedAt = fetchRecord.calls;
      return port;
    },
  });
  mount("esp32-s3-usb.json");
  await waitFor("ready");
  const before = fetchRecord.calls;
  part("button").click();
  assert.equal(requestedAt, before);
  await waitFor("done");
  finish();
});

test("a closed chooser returns to ready", async () => {
  restoreNavigator = installNavigator([]);
  mount("esp32-s3-usb.json");
  const failures = events(element, "nanoflash-error");
  await waitFor("ready");
  part("button").click();
  await new Promise((resolve) => setTimeout(resolve, 50));
  await waitFor("ready");
  assert.equal(part("message").textContent, "");
  assert.equal(failures.length, 0);
});

test("a chooser the browser refused shows the error", async () => {
  restoreNavigator = installNavigator([], {
    onRequestPort: () => {
      throw new DOMException('Access to the feature "serial" is disallowed by permissions policy.', "SecurityError");
    },
  });
  mount("esp32-s3-usb.json");
  const failures = events(element, "nanoflash-error");
  await waitFor("ready");
  part("button").click();
  await waitFor("error");
  assert.match(part("message").textContent, /allow="serial"/);
  assert.equal(part("bootloader-button").hidden, true);
  assert.equal(part("button").disabled, false);
  assert.equal(failures.length, 1);
  assert.equal(failures[0].detail.kind, "port-request-refused");
});

test("asks for the bootloader port when it was never granted", async () => {
  const lost = mockPort(transcript("connect-reopen"));
  const good = mockPort(transcript("flash-esp32s3-usb"));
  const requested = [];
  restoreNavigator = installNavigator([], {
    onRequestPort: (options) => {
      requested.push(options);
      return requested.length === 1 ? lost.port : good.port;
    },
  });
  mount("esp32-s3-usb.json");
  await waitFor("ready");
  part("button").click();
  await waitFor("bootloader-permission");
  assert.equal(part("bootloader-button").hidden, false);
  part("bootloader-button").click();
  await waitFor("done");
  good.finish();
  assert.deepEqual(requested[1], { filters: [{ usbVendorId: 0x303a, usbProductId: 0x1001 }] });
});

test("asks for the Nano 33 BLE bootloader port", async () => {
  // Waits the 15 s the backend gives the bootloader to appear before it says the page has no
  // permission for it.
  const [before, after] = transcript("flash-nano33ble", "samba").split("! reopen 2341:005a\n");
  const sketch = mockPort(before);
  const bootloader = mockPort(`! identity 2341:005a\n${after}`);
  const requested = [];
  restoreNavigator = installNavigator([], {
    onRequestPort: (options) => {
      requested.push(options);
      return requested.length === 1 ? sketch.port : bootloader.port;
    },
  });
  mount("nano33ble.json");
  await waitFor("ready");
  part("button").click();
  await waitFor("bootloader-permission", 30000);
  sketch.finish();
  assert.match(part("message").textContent, /2341:005a/);
  // SAM-BA bootloaders stay until flashed: no hint about catching them.
  assert.doesNotMatch(part("message").textContent, /reset button/);
  assert.equal(part("bootloader-button").hidden, false);
  part("bootloader-button").click();
  await waitFor("done");
  bootloader.finish();
  assert.deepEqual(requested[1], { filters: [{ usbVendorId: 0x2341, usbProductId: 0x005a }] });
  // The bootloader's port is flashed as it is: opened once, no touch.
  assert.deepEqual(bootloader.port.log, ["open 115200", "close"]);
  assert.match(part("message").textContent, /^Done: arduino-nano-33-ble was written and restarted\.$/);
});

test("asks for the Leonardo bootloader port", async () => {
  // Waits the 5 s the backend gives Caterina to appear before it says the page has no permission
  // for it: Caterina goes back to the sketch 8 s after the touch, so the page asks while it still
  // runs, and tells how to restart it.
  const [before, after] = transcript("flash-leonardo", "avr").split("! reopen 2341:0036\n");
  const sketch = mockPort(before);
  const bootloader = mockPort(`! identity 2341:0036\n${after}`);
  const requested = [];
  restoreNavigator = installNavigator([], {
    onRequestPort: (options) => {
      requested.push(options);
      return requested.length === 1 ? sketch.port : bootloader.port;
    },
  });
  mount("leonardo.json");
  await waitFor("ready");
  part("button").click();
  await waitFor("bootloader-permission", 8000);
  sketch.finish();
  assert.match(part("message").textContent, /2341:0036/);
  assert.match(
    part("message").textContent,
    /\nPress the board's reset button once, then choose its port while the LED pulses \(the bootloader stays for 8 seconds\)\.$/,
  );
  assert.equal(part("bootloader-button").hidden, false);
  part("bootloader-button").click();
  await waitFor("done");
  bootloader.finish();
  assert.deepEqual(requested[1], {
    filters: [
      { usbVendorId: 0x2341, usbProductId: 0x0036 },
      { usbVendorId: 0x2a03, usbProductId: 0x0036 },
    ],
  });
  // Caterina's port is flashed as it is: opened once, no touch.
  assert.deepEqual(bootloader.port.log, ["open 115200", "close"]);
  assert.match(part("message").textContent, /^Done: arduino-leonardo was written and restarted\.$/);
});

test("flashes an Uno through its DTR reset", async () => {
  const { port, finish } = mockPort(transcript("flash-uno", "avr"));
  restoreNavigator = installNavigator([port], { onRequestPort: () => port });
  mount("uno.json");
  await waitFor("ready");
  part("button").click();
  await waitFor("done");
  // The transcript checks that DTR is cleared, then set (`setSignals`).
  finish();
  assert.deepEqual(port.log, ["open 115200", "close", "open 115200", "close"]);
  assert.match(part("message").textContent, /^Done: arduino-uno-r3 was written and restarted\.$/);
});

test("asks for any port when the manifest names no bootloader device", async () => {
  const lost = mockPort(transcript("connect-reopen"));
  const requested = [];
  restoreNavigator = installNavigator([], {
    onRequestPort: (options) => {
      requested.push(options);
      if (requested.length === 1) return lost.port;
      throw new DOMException("No port selected by the user.", "NotFoundError");
    },
  });
  mount("esp-web-tools.json");
  const failures = events(element, "nanoflash-error");
  await waitFor("ready");
  part("button").click();
  await waitFor("bootloader-permission");
  part("bootloader-button").click();
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.deepEqual(requested[1], {});
  assert.equal(state(), "bootloader-permission");
  assert.equal(failures.length, 0);
  assert.equal(part("bootloader-button").disabled, false);
});

test("Install starts over after the bootloader chooser was closed", async () => {
  const lost = mockPort(transcript("connect-reopen"));
  const good = mockPort(transcript("flash-esp32s3-usb"));
  let requests = 0;
  restoreNavigator = installNavigator([], {
    onRequestPort: () => {
      requests += 1;
      if (requests === 1) return lost.port;
      if (requests === 2) throw new DOMException("No port selected by the user.", "NotFoundError");
      return good.port;
    },
  });
  mount("esp32-s3-usb.json");
  await waitFor("ready");
  part("button").click();
  await waitFor("bootloader-permission");
  part("bootloader-button").click();
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(requests, 2);
  assert.equal(part("button").disabled, false);
  part("button").click();
  await waitFor("done");
  good.finish();
});

test("loads the manifest once when it is there at connection", async () => {
  restoreNavigator = installNavigator([]);
  const before = fetchRecord.urls.filter((url) => url.endsWith("esp32-s3-usb.json")).length;
  mount("esp32-s3-usb.json");
  await waitFor("ready");
  const after = fetchRecord.urls.filter((url) => url.endsWith("esp32-s3-usb.json")).length;
  assert.equal(after - before, 1);
});

test("a failed manifest leaves the button disabled", async () => {
  restoreNavigator = installNavigator([]);
  mount("missing.json");
  await waitFor("error");
  assert.equal(part("button").disabled, true);
});

test("shows errors", async () => {
  restoreNavigator = installNavigator([]);
  mount("missing.json");
  const failures = events(element, "nanoflash-error");
  await waitFor("error");
  assert.match(part("message").textContent, /missing\.json/);
  assert.equal(failures.length, 1);
});

test("shows the notes while flashing, and what was not verified and the warnings when done", async () => {
  const { loadBackend } = await import("../dist/index.js");
  const backend = await loadBackend("espressif");
  const original = backend.flash;
  let finish = null;
  backend.flash = async (_manifest, _port, _options, _readFile, progress) => {
    progress({ stage: "writing", offset: 0, done: 0, total: 10 });
    progress({ message: "keeping 115200 baud instead of 921600: the bridge refused it" });
    await new Promise((resolve) => {
      finish = resolve;
    });
    return {
      board: "esp32-s3-devkitc",
      chip: { chip: "esp32-s3" },
      images: [],
      verified: false,
      warnings: [
        {
          kind: "not-verified-in-secure-download-mode",
          message: "the chip is in secure download mode: what was written was not verified",
        },
        {
          kind: "partition-table-differs",
          partition: "partition-table",
          message: "the image for the partition \"partition-table\" differs from the layout",
        },
        {
          kind: "erases-to-end",
          from: 0x2000,
          to: 0x40000,
          partitions: ["storage"],
          message:
            'the bootloader erased the flash from 0x2000 to its end at 0x40000 before writing, so what was stored there besides the images is gone, including the partitions "storage"',
        },
      ],
    };
  };
  try {
    const port = { close: async () => {} };
    restoreNavigator = installNavigator([port], { onRequestPort: () => port });
    mount("esp32-s3-usb.json");
    await waitFor("ready");
    part("button").click();
    await until(() => finish !== null && part("message").textContent !== "", "the note");
    assert.equal(state(), "writing");
    assert.equal(
      part("message").textContent,
      "keeping 115200 baud instead of 921600: the bridge refused it",
    );
    finish();
    await waitFor("done");
    assert.equal(
      part("message").textContent,
      [
        "Done: esp32-s3-devkitc was written and restarted, but not verified: the chip is in secure download mode: what was written was not verified.",
        'Warning: the image for the partition "partition-table" differs from the layout.',
        'Warning: the bootloader erased the flash from 0x2000 to its end at 0x40000 before writing, so what was stored there besides the images is gone, including the partitions "storage".',
      ].join("\n"),
    );
  } finally {
    backend.flash = original;
  }
});

// Last: the module it breaks stays broken.
test("an uncaught trap during a flash breaks the module and asks to reload", async () => {
  const { loadBackend } = await import("../dist/index.js");
  const backend = await loadBackend("espressif");
  backend.flash = () => {
    // As a browser reports a trap of a microtask: an error event of the window.
    setTimeout(() => {
      window.dispatchEvent(
        new ErrorEvent("error", { error: new WebAssembly.RuntimeError("unreachable") }),
      );
    }, 10);
    return new Promise(() => {});
  };
  let closed = 0;
  const port = { close: async () => void (closed += 1) };
  restoreNavigator = installNavigator([port], { onRequestPort: () => port });
  mount("esp32-s3-usb.json");
  const failures = events(element, "nanoflash-error");
  await waitFor("ready");
  part("button").click();
  await waitFor("error");
  assert.match(part("message").textContent, /reload the page/);
  assert.equal(failures.length, 1);
  assert.equal(failures[0].detail.kind, "module-broken");
  assert.equal(closed, 1);
});

// A DFU board is a USB device: the page asks for a device with WebUSB.

test("a DFU board is unsupported in a browser with Web Serial only", async () => {
  restoreNavigator = installNavigator([]);
  mount("stm32f411-dfu.json");
  await waitFor("unsupported");
  assert.match(part("message").textContent, /USB/);
  assert.equal(part("button").disabled, true);
});

test("a manifest with serial boards and USB boards is refused when it loads", async () => {
  const serial = JSON.parse(repositoryFile("crates/nanoflash/tests/boards/esp32-s3-usb.json")).board;
  const usb = JSON.parse(repositoryFile("crates/nanoflash/tests/boards/stm32f411-dfu.json")).board;
  const served = globalThis.fetch;
  globalThis.fetch = async (input) =>
    String(input) === `${BASE}/mixed.json`
      ? new Response(JSON.stringify({ board: [...serial, ...usb] }))
      : served(input);
  restoreNavigator = installNavigator([]);
  mount("mixed.json");
  const failures = events(element, "nanoflash-error");
  await waitFor("error");
  assert.match(part("message").textContent, /serial boards only or USB boards only/);
  assert.equal(part("button").disabled, true);
  assert.equal(failures.length, 1);
  assert.equal(failures[0].detail.kind, "transport-required");
});

test("flashes a DFU board with the device the user chose", async () => {
  const mock = mockUsb(dfuTranscript("stm32f411-flash"));
  restoreNavigator = installUsbNavigator(mock.usb);
  mount("stm32f411-dfu.json");
  const seen = events(element, "nanoflash-progress", "nanoflash-done", "nanoflash-error");
  await waitFor("ready");
  assert.equal(part("button").disabled, false);
  part("button").click();
  await waitFor("done");
  mock.finish();
  assert.deepEqual(mock.requests, [{ filters: [{ vendorId: 0x0483, productId: 0xdf11 }] }]);
  assert.match(part("message").textContent, /^Done: black-pill was written and restarted\.$/);
  const done = seen.filter((event) => event.type === "nanoflash-done");
  assert.equal(done.length, 1);
  assert.equal(done[0].detail.verified, true);
  assert.equal(seen.filter((event) => event.type === "nanoflash-error").length, 0);
});

test("flashes an RP2350 in BOOTSEL mode with the device the user chose", async () => {
  const mock = mockUsb(
    repositoryFile("crates/nanoflash/tests/transcripts/picoboot/rp2350-flash.txt"),
    { interfaces: BOOTSEL_INTERFACES },
  );
  restoreNavigator = installUsbNavigator(mock.usb);
  mount("rp2350-picoboot.json");
  await waitFor("ready");
  part("button").click();
  await waitFor("done");
  mock.finish();
  assert.deepEqual(mock.requests, [{ filters: [{ vendorId: 0x2e8a, productId: 0x000f }] }]);
  assert.match(part("message").textContent, /^Done: pico-2 was written and restarted\.$/);
});

test("flashes an ATmega16U2 over FLIP with the device the user chose", async () => {
  const mock = mockUsb(repositoryFile("crates/nanoflash/tests/transcripts/flip/atmega16u2-flash.txt"));
  restoreNavigator = installUsbNavigator(mock.usb);
  mount("atmega16u2-flip.json");
  await waitFor("ready");
  part("button").click();
  await waitFor("done");
  mock.finish();
  assert.deepEqual(mock.requests, [{ filters: [{ vendorId: 0x03eb, productId: 0x2fef }] }]);
  assert.match(part("message").textContent, /^Done: mega2560-usb-bridge was written and restarted\.$/);
});

test("a closed device chooser returns to ready", async () => {
  const mock = mockUsb(dfuTranscript("stm32f411-flash"), {
    onRequestDevice: () => {
      throw new DOMException("No device selected.", "NotFoundError");
    },
  });
  restoreNavigator = installUsbNavigator(mock.usb);
  mount("stm32f411-dfu.json");
  const failures = events(element, "nanoflash-error");
  await waitFor("ready");
  part("button").click();
  await new Promise((resolve) => setTimeout(resolve, 50));
  await waitFor("ready");
  assert.equal(part("message").textContent, "");
  assert.equal(failures.length, 0);
});

test("shows a bootloader hint when the chooser closes for flip and picoboot", async () => {
  for (const [manifest, file, options] of [
    ["atmega16u2-flip.json", "crates/nanoflash/tests/transcripts/flip/atmega16u2-flash.txt", {}],
    [
      "rp2350-picoboot.json",
      "crates/nanoflash/tests/transcripts/picoboot/rp2350-flash.txt",
      { interfaces: BOOTSEL_INTERFACES },
    ],
  ]) {
    let requests = 0;
    const mock = mockUsb(repositoryFile(file), {
      ...options,
      onRequestDevice: () => {
        requests += 1;
        if (requests === 1) throw new DOMException("No device selected.", "NotFoundError");
        return mock.device;
      },
    });
    restoreNavigator = installUsbNavigator(mock.usb);
    mount(manifest);
    const failures = events(element, "nanoflash-error");
    await waitFor("ready");
    part("button").click();
    await until(() => part("message").textContent !== "", "the bootloader hint");
    assert.equal(state(), "ready");
    assert.equal(part("message").getAttribute("role"), "status");
    assert.match(part("message").textContent, /bootloader mode/);
    assert.equal(failures.length, 0);
    // The hint disappears at the next click.
    part("button").click();
    assert.equal(part("message").textContent, "");
    await waitFor("done");
    mock.finish();
    element.remove();
    element = null;
    restoreNavigator();
    restoreNavigator = null;
  }
});

test("asks for the DFU device when the detached application did not show it", async () => {
  // The backend gives the device of the DFU mode 10 s to appear before it says the page has no
  // permission for it; `fastPolls` makes its 40 polls of 250 ms instant. The application has
  // another identity than the DFU mode: the browser lists only what the user chose.
  const full = dfuTranscript("stm32f411-detach-flash");
  const application = mockUsb(full.slice(0, full.indexOf("! reopen")), {
    interfaces: [{ interfaceClass: 0xfe, interfaceSubclass: 1, interfaceProtocol: 1 }],
  });
  const bootloader = mockUsb(dfuTranscript("stm32f411-flash"));
  const requested = [];
  let session = application;
  restoreNavigator = installUsbNavigator({
    getDevices: () => session.usb.getDevices(),
    requestDevice: async (options) => {
      requested.push(options);
      session = requested.length === 1 ? application : bootloader;
      return session.device;
    },
  });
  mount("stm32f411-dfu-detach.json");
  await waitFor("ready");
  const restorePolls = fastPolls();
  try {
    part("button").click();
    await waitFor("bootloader-permission");
  } finally {
    restorePolls();
  }
  assert.equal(part("bootloader-button").hidden, false);
  assert.match(part("message").textContent, /0483:df11/);
  part("bootloader-button").click();
  await waitFor("done");
  application.finish();
  bootloader.finish();
  assert.deepEqual(requested[1], { filters: [{ vendorId: 0x0483, productId: 0xdf11 }] });
});

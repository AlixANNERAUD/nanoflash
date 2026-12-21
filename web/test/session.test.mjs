// Scripted sessions in Node, over the WebAssembly module and a Web Serial port that the test
// drives: the test decides when the device sends text, and reads what the page wrote.

import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";

import { NanoflashError, openSession } from "../dist/index.js";
import { installFetch } from "./environment.mjs";

let fetchRecord = null;

beforeEach(() => {
  fetchRecord = installFetch();
});

afterEach(() => {
  fetchRecord?.restore();
  fetchRecord = null;
});

const sleep = (milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds));

/**
 * A port with a device that the test drives: `say(text)` is what the device sends, `leave()` loses
 * the device, and `written()` is the text that the page wrote.
 */
function devicePort() {
  let controller = null;
  const bytes = [];
  const log = [];
  const encoder = new TextEncoder();
  const readable = new ReadableStream({
    start(c) {
      controller = c;
    },
    cancel() {
      log.push("cancel");
    },
  });
  const writable = new WritableStream({
    write(chunk) {
      bytes.push(...chunk);
    },
  });
  let isOpen = false;
  const port = {
    async open({ baudRate }) {
      isOpen = true;
      log.push(`open ${baudRate}`);
    },
    async close() {
      isOpen = false;
      log.push("close");
    },
    readable,
    writable,
    async setSignals() {},
    getInfo() {
      return {};
    },
  };
  return {
    port,
    log,
    get isOpen() {
      return isOpen;
    },
    say: (text) => controller.enqueue(encoder.encode(text)),
    leave: () => controller.error(new DOMException("The device has been lost.", "NetworkError")),
    written: () => new TextDecoder().decode(new Uint8Array(bytes)),
  };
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

test("expect gives the text before the match, the match and the groups", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port, baudRate: 9600 });
  device.say("boot\r\nversion 1.");
  setTimeout(() => device.say("2 ready\r\n"), 50);
  const found = await session.expect("version (\\d+)\\.(\\d+)(x)?", { timeoutMs: 5000 });
  assert.equal(found.before, "boot\r\n");
  assert.equal(found.matched, "version 1.2");
  assert.deepEqual(found.groups, ["1", "2", null]);
  // The text up to the end of the match left the buffer: the next match starts after it.
  const next = await session.expect("ready", { timeoutMs: 5000 });
  assert.equal(next.before, " ");
  await session.close();
  assert.deepEqual(device.log, ["open 9600", "cancel", "close"]);
});

test("send writes the text and bytes unchanged", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  await session.send("root\r");
  await session.sendBytes(new Uint8Array([0x03, 0xff]));
  assert.deepEqual([...device.written()].map((c) => c.charCodeAt(0)).slice(0, 5), [
    0x72, 0x6f, 0x6f, 0x74, 0x0d,
  ]);
  await session.close();
});

test("a time limit fails with the pattern and the last received text", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  device.say("noise\r\n");
  const error = await rejection(session.expect("login: ", { timeoutMs: 150 }));
  assert.ok(error instanceof NanoflashError);
  assert.equal(error.kind, "timeout");
  assert.equal(error.errorClass, "device");
  assert.equal(error.details.pattern, "login: ");
  assert.equal(error.details.timeoutMs, 150);
  assert.equal(error.details.received, "noise\r\n");
  assert.match(error.message, /login: /);
  assert.match(error.message, /noise/);
  await session.close();
});

test("a pattern that is not valid is an input error", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  const error = await rejection(session.expect("(", { timeoutMs: 100 }));
  assert.equal(error.kind, "pattern");
  assert.equal(error.errorClass, "input");
  await session.close();
});

test("a time limit that is not a number of milliseconds is an input error", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  for (const timeoutMs of [0, -1, Number.NaN, 1e12]) {
    const error = await rejection(session.expect("a", { timeoutMs }));
    assert.equal(error.kind, "invalid-argument");
    assert.equal(error.errorClass, "input");
  }
  await session.close();
});

test("a device that leaves ends the wait with a disconnection", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  device.say("bye\r\n");
  setTimeout(() => device.leave(), 50);
  const error = await rejection(session.expect("never", { timeoutMs: 5000 }));
  assert.equal(error.kind, "disconnected");
  assert.equal(error.details.waitingFor, "never");
  assert.equal(error.details.received, "bye\r\n");
  await session.close();
});

test("a device that boots slowly gets one answer, after its last prompt", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  // A prompt while the device still boots, more boot text, and the prompt again.
  device.say("login: ");
  setTimeout(() => device.say("[1.0] starting services\r\n"), 60);
  setTimeout(() => device.say("[2.0] ready\r\nlogin: "), 180);
  const found = await session.answerWhenQuiet("login: ", "root\r", {
    quietMs: 250,
    timeoutMs: 5000,
  });
  assert.equal(found.matched, "login: ");
  assert.equal(device.written(), "root\r");
  assert.match(found.before, /ready/);
  await session.close();
});

test("a prompt that the device printed twice is answered once", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  device.say("login: ");
  setTimeout(() => device.say("login: "), 60);
  await session.answerWhenQuiet("login: ", "root\r", { quietMs: 200, timeoutMs: 5000 });
  await sleep(400);
  assert.equal(device.written(), "root\r");
  // The text is used up: a second answer waits for a new prompt.
  const error = await rejection(
    session.answerWhenQuiet("login: ", "again\r", { quietMs: 100, timeoutMs: 300 }),
  );
  assert.equal(error.kind, "timeout");
  assert.equal(device.written(), "root\r");
  await session.close();
});

test("a stale prompt is never answered", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  device.say("login: ");
  setTimeout(() => device.say("starting\r\n"), 40);
  const error = await rejection(
    session.answerWhenQuiet("login: ", "root\r", { quietMs: 100, timeoutMs: 500 }),
  );
  assert.equal(error.kind, "timeout");
  assert.equal(device.written(), "");
  await session.close();
});

test("calls made at once run one after the other, in order", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  setTimeout(() => device.say("a b"), 50);
  const results = await Promise.all([
    session.send("1"),
    session.expect("a", { timeoutMs: 5000 }),
    session.send("2"),
    session.expect("b", { timeoutMs: 5000 }),
    session.send("3"),
  ]);
  assert.equal(results[1].matched, "a");
  assert.equal(results[3].before, " ");
  assert.equal(device.written(), "123");
  await session.close();
});

test("a failed call does not stop the calls after it", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  const failed = session.expect("never", { timeoutMs: 100 });
  const sent = session.send("x");
  assert.equal((await rejection(failed)).kind, "timeout");
  await sent;
  assert.equal(device.written(), "x");
  await session.close();
});

test("a closed session refuses every call and closes the port once", async () => {
  const device = devicePort();
  const session = await openSession({ port: device.port });
  await session.close();
  await session.close();
  assert.equal(device.isOpen, false);
  for (const call of [
    () => session.send("a"),
    () => session.sendBytes(new Uint8Array([1])),
    () => session.expect("a"),
    () => session.answerWhenQuiet("a", "b"),
  ]) {
    const error = await rejection(call());
    assert.equal(error.kind, "session-closed");
    assert.equal(error.errorClass, "input");
  }
});

test("the buffer keeps the newest text when the device sends more than the limit", async () => {
  const device = devicePort();
  // The library raises a limit below 1 KiB to 1 KiB.
  const session = await openSession({ port: device.port, bufferLimit: 10 });
  device.say("x".repeat(5000));
  device.say("END");
  const found = await session.expect("END", { timeoutMs: 5000 });
  assert.ok(found.before.length <= 1024, `${found.before.length}`);
  assert.ok(found.before.startsWith("x"));
  await session.close();
});

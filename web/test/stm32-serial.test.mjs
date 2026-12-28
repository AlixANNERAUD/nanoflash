// The STM32 serial module in Node, over a mocked Web Serial port that follows the transcripts.

import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";

import { NanoflashError, detect, loadBackend, prepare } from "../dist/index.js";
import { installFetch, installNavigator, repositoryFile } from "./environment.mjs";
import { mockPort } from "./mock-serial.mjs";

const TESTS = "crates/nanoflash/tests";
const MANIFEST = "https://boards.test/boards/stm32f103-serial.json";

function transcript(name) {
  return repositoryFile(`${TESTS}/transcripts/stm32-serial/stm32f103-${name}.txt`);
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

test("loads the stm32-serial module", async () => {
  const backend = await loadBackend("stm32-serial");
  assert.equal(typeof backend.flash, "function");
  assert.equal(typeof backend.detect, "function");
});

test("prepares a manifest of the serial bootloader", async () => {
  const prepared = await prepare(MANIFEST);
  assert.deepEqual(prepared.protocols, ["stm32-serial"]);
  assert.deepEqual(prepared.transports, ["serial"]);
  // The board lists no device: any serial adapter suits it.
  assert.deepEqual(prepared.filters, []);
});

test("flashes a Blue Pill with the even parity of the bootloader", async () => {
  const { port, finish } = mockPort(transcript("flash"));
  restoreNavigator = installNavigator([port]);
  const report = await (await prepare(MANIFEST)).flash();
  assert.equal(report.board, "blue-pill");
  assert.equal(report.chip.protocol, "stm32-serial");
  assert.equal(report.chip.chip, "stm32f103");
  assert.equal(report.verified, true);
  assert.deepEqual(report.warnings, []);
  assert.ok(port.log.includes("open 115200 even"), port.log.join(", "));
  assert.equal(port.isOpen, false);
  finish();
});

test("the read protection is a device error", async () => {
  const { port, finish } = mockPort(transcript("read-protected"));
  restoreNavigator = installNavigator([port]);
  const prepared = await prepare(MANIFEST);
  await assert.rejects(prepared.flash(), (error) => {
    assert.ok(error instanceof NanoflashError);
    assert.equal(error.kind, "stm32-serial");
    assert.equal(error.errorClass, "device");
    assert.match(error.message, /read protection/);
    return true;
  });
  assert.equal(port.isOpen, false);
  finish();
});

test("detects an STM32 and leaves it in its bootloader", async () => {
  const { port, finish } = mockPort(transcript("detect"));
  const messages = [];
  const chip = await detect({
    protocol: "stm32-serial",
    port,
    onProgress: (event) => messages.push(event.stage),
  });
  assert.equal(chip.chip, "stm32f103");
  assert.equal(chip.protocol, "stm32-serial");
  assert.equal(chip.flashSize, 128 * 1024);
  assert.equal(port.isOpen, false);
  assert.ok(!messages.includes("resetting"), messages.join(", "));
  finish();
});

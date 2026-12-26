// A WebUSB device and `navigator.usb` that follow a USB transcript of
// crates/nanoflash/tests/transcripts, as the replay of the library does, with what differs in a
// browser: `! sleep` lines are skipped (timing is real), `! timeout` is a transfer that fails with
// a `NetworkError`, `! disconnect` is a `NotFoundError` and the device closes, and `! reopen` is
// the next call of `navigator.usb.getDevices()` that lists a new `USBDevice`. `! open-fails`
// lists no device once: a browser does not tell a device that is absent from one without
// permission. The answers of `<` lines are hexadecimal bytes.

import { parseHost, parseIdentity } from "./mock-serial.mjs";

const KINDS = ["standard", "class", "vendor"];
const RECIPIENTS = ["device", "interface", "endpoint", "other"];

function hex(byte) {
  return byte.toString(16).padStart(2, "0");
}

function hexNumber(word, line) {
  if (!/^[0-9a-fA-F]{1,4}$/.test(word ?? "")) {
    throw new Error(`transcript line ${line}: \`${word}\` is not a hexadecimal number`);
  }
  return Number.parseInt(word, 16);
}

/** The interface of a device in the DFU mode: class 0xfe, subclass 1, protocol 2. */
export const DFU_MODE_INTERFACE = { interfaceClass: 0xfe, interfaceSubclass: 1, interfaceProtocol: 2 };

/**
 * The interfaces of the boot ROM of an RP2040 or an RP2350 in BOOTSEL mode: the mass storage of its
 * drive, then PICOBOOT with its two bulk endpoints.
 */
export const BOOTSEL_INTERFACES = [
  { interfaceClass: 0x08, interfaceSubclass: 0x06, interfaceProtocol: 0x50, endpoints: [0x02, 0x81] },
  { interfaceClass: 0xff, interfaceSubclass: 0, interfaceProtocol: 0, endpoints: [0x03, 0x84] },
];

/** `kind recipient request value index` as the setup of WebUSB. */
function parseSetup(words, line) {
  const [kind, recipient, request, value, index] = words;
  if (!KINDS.includes(kind) || !RECIPIENTS.includes(recipient)) {
    throw new Error(`transcript line ${line}: expected a request kind and a recipient`);
  }
  return {
    requestType: kind,
    recipient,
    request: hexNumber(request, line),
    value: hexNumber(value, line),
    index: hexNumber(index, line),
  };
}

/** Whether `left`, the setup of an event, is `right`. The event of a bulk transfer has none. */
function sameSetup(left, right) {
  return left !== undefined && Object.keys(left).every((key) => left[key] === right[key]);
}

function describeSetup(setup) {
  return `${setup.requestType} ${setup.recipient} ${hex(setup.request)} ${setup.value.toString(16).padStart(4, "0")} ${setup.index.toString(16).padStart(4, "0")}`;
}

/** `class=fe/01/02` as an interface, the parts that the word omits are 0. */
function parseInterface(word, line) {
  const match = /^class=([0-9a-fA-F]{1,2})(?:\/([0-9a-fA-F]{1,2}))?(?:\/([0-9a-fA-F]{1,2}))?$/.exec(word);
  if (match === null) throw new Error(`transcript line ${line}: \`${word}\` is not like class=fe/01/02`);
  return {
    interfaceClass: Number.parseInt(match[1], 16),
    interfaceSubclass: match[2] === undefined ? 0 : Number.parseInt(match[2], 16),
    interfaceProtocol: match[3] === undefined ? 0 : Number.parseInt(match[3], 16),
  };
}

/** Reads a USB transcript into its identity and its events, each with its line and text. */
export function parseUsbTranscript(text) {
  let identity = null;
  const events = [];
  text.split(/\r?\n/).forEach((raw, index) => {
    const line = index + 1;
    const trimmed = raw.trim();
    if (trimmed === "" || trimmed.startsWith("#")) return;
    const rest = trimmed.slice(1).trim();
    const words = rest.split(/\s+/).filter((word) => word !== "");
    const event = { line, text: trimmed };
    if (trimmed.startsWith(">")) {
      const [action, ...more] = words;
      if (action === "in") {
        event.kind = "in";
        event.setup = parseSetup(more.slice(0, 5), line);
        if (more[5] !== "len" || !/^[0-9]+$/.test(more[6] ?? "")) {
          throw new Error(`transcript line ${line}: expected \`len\` and a length`);
        }
        event.length = Number(more[6]);
      } else if (action === "out") {
        event.kind = "out";
        event.setup = parseSetup(more.slice(0, 5), line);
        const data = more.slice(5).join(" ");
        event.tokens = data === "" ? [] : parseHost(data, line);
      } else if (action === "select") {
        event.kind = "select";
        event.interface = Number(more[0]);
        event.alternate = Number(more[1]);
      } else if (action === "reset") {
        event.kind = "reset";
      } else if (action === "bulk-in") {
        event.kind = "in";
        event.endpoint = hexNumber(more[0], line);
        if (more[1] !== "len" || !/^[0-9]+$/.test(more[2] ?? "")) {
          throw new Error(`transcript line ${line}: expected \`len\` and a length`);
        }
        event.length = Number(more[2]);
      } else if (action === "bulk-out") {
        event.kind = "out";
        event.endpoint = hexNumber(more[0], line);
        const data = more.slice(1).join(" ");
        event.tokens = data === "" ? [] : parseHost(data, line);
      } else if (action === "clear-halt") {
        event.kind = "clear-halt";
        event.endpoint = hexNumber(more[0], line);
      } else {
        throw new Error(
          `transcript line ${line}: a \`>\` line needs in, out, select, reset, bulk-in, bulk-out or clear-halt`,
        );
      }
    } else if (trimmed.startsWith("<")) {
      event.kind = "answer";
      event.bytes = words.map((word) => {
        if (!/^[0-9a-fA-F]{2}$/.test(word)) {
          throw new Error(`transcript line ${line}: \`${word}\` is not a hexadecimal byte`);
        }
        return Number.parseInt(word, 16);
      });
    } else if (trimmed.startsWith("!")) {
      const [name, ...more] = words;
      switch (name) {
        case "identity":
          if (events.length > 0 || identity !== null) {
            throw new Error(`transcript line ${line}: \`identity\` must be the first event`);
          }
          identity = parseIdentity(more.filter((word) => !word.startsWith("class=")), line);
          return;
        case "sleep":
        case "stall":
        case "timeout":
        case "disconnect":
          event.kind = name;
          break;
        case "reopen": {
          event.kind = "reopen";
          const plain = more.filter((word) => !word.startsWith("class="));
          event.identity = parseIdentity(plain, line);
          event.interfaces = more.filter((word) => word.startsWith("class=")).map((word) => parseInterface(word, line));
          break;
        }
        case "open-fails":
          event.kind = "open-fails";
          break;
        default:
          throw new Error(`transcript line ${line}: unknown directive \`${name}\``);
      }
    } else {
      throw new Error(`transcript line ${line}: a line starts with \`>\`, \`<\`, \`!\` or \`#\``);
    }
    events.push(event);
  });
  return { identity, events };
}

/**
 * A `USBDevice` whose configuration has these interfaces (`interfaceNumber` from 0), each with
 * `settings` alternate settings (1 by default) and the bulk endpoints `endpoints`.
 */
class MockUsbDevice {
  constructor(session, identity, interfaces) {
    this.session = session;
    this.vendorId = identity.vendor;
    this.productId = identity.product;
    this.serialNumber = identity.serialNumber;
    this.opened = false;
    const configuration = {
      configurationValue: 1,
      interfaces: interfaces.map(({ settings = 1, endpoints = [], ...alternate }, number) => ({
        interfaceNumber: number,
        endpoints,
        claimed: false,
        alternates: Array.from({ length: settings }, (_, setting) => ({ alternateSetting: setting, ...alternate })),
      })),
    };
    this.configurations = [configuration];
    this.configuration = configuration;
  }

  async open() {
    this.session.log.push("open");
    this.opened = true;
  }

  async close() {
    this.session.log.push("close");
    this.opened = false;
    for (const entry of this.configuration?.interfaces ?? []) entry.claimed = false;
  }

  async selectConfiguration(value) {
    this.session.log.push(`select-configuration ${value}`);
    this.configuration = this.configurations.find((entry) => entry.configurationValue === value) ?? null;
  }

  async claimInterface(number) {
    this.session.log.push(`claim ${number}`);
    const entry = this.configuration?.interfaces.find((candidate) => candidate.interfaceNumber === number);
    if (entry === undefined) throw new DOMException("The interface number is not valid.", "NotFoundError");
    // Chromium keeps the mass storage interfaces for the system.
    if (entry.alternates[0].interfaceClass === 0x08) {
      throw new DOMException("The requested interface implements a protected class.", "SecurityError");
    }
    entry.claimed = true;
    // The transport selects no setting of an interface that has one, so the claim is the whole
    // `select` of the transcript.
    if (entry.alternates.length === 1) this.session.passSelect(number);
  }

  async selectAlternateInterface(number, alternate) {
    this.session.log.push(`select ${number} ${alternate}`);
    return this.session.call(this, "select", `select ${number} ${alternate}`, (event) => {
      return event.interface === number && event.alternate === alternate;
    });
  }

  async reset() {
    return this.session.call(this, "reset", "reset", () => true);
  }

  /**
   * The rule of WebUSB for a request to an interface: the interface, by the low byte of `index`,
   * must be claimed, else the transfer fails with `InvalidStateError`.
   */
  assertClaimed(setup) {
    if (setup.recipient !== "interface") return;
    const number = setup.index & 0xff;
    const entry = this.configuration?.interfaces.find((candidate) => candidate.interfaceNumber === number);
    if (entry?.claimed !== true) {
      throw new DOMException(`The interface ${number} is not claimed.`, "InvalidStateError");
    }
  }

  /** The rule of WebUSB for an endpoint: it must be in a claimed interface. */
  assertEndpoint(address) {
    const claimed = this.configuration?.interfaces.filter((entry) => entry.claimed) ?? [];
    if (!claimed.some((entry) => entry.endpoints.includes(address))) {
      throw new DOMException("The endpoint is not part of a claimed interface.", "NotFoundError");
    }
  }

  async transferIn(number, length) {
    const address = number | 0x80;
    this.assertEndpoint(address);
    return this.session.call(this, "in", `bulk-in ${hex(address)} len ${length}`, (event) => {
      return event.endpoint === address && event.length === length;
    });
  }

  async transferOut(number, data) {
    this.assertEndpoint(number);
    // WebUSB takes a buffer or a view, also for a packet without data.
    const sent = [...new Uint8Array(data.buffer ?? data, data.byteOffset ?? 0, data.byteLength)];
    return this.session.call(this, "out", `bulk-out ${hex(number)} ${sent.map(hex).join(" ")}`, (event) => {
      return event.endpoint === number && this.session.matches(event.tokens, sent);
    }, sent.length);
  }

  async clearHalt(direction, number) {
    const address = direction === "in" ? number | 0x80 : number;
    this.assertEndpoint(address);
    return this.session.call(this, "clear-halt", `clear-halt ${hex(address)}`, (event) => {
      return event.endpoint === address;
    });
  }

  async controlTransferIn(setup, length) {
    this.assertClaimed(setup);
    return this.session.call(this, "in", `in ${describeSetup(setup)} len ${length}`, (event) => {
      return sameSetup(event.setup, setup) && event.length === length;
    });
  }

  async controlTransferOut(setup, data) {
    this.assertClaimed(setup);
    const sent = data === undefined ? [] : [...new Uint8Array(data.buffer ?? data, data.byteOffset ?? 0, data.byteLength)];
    return this.session.call(this, "out", `out ${describeSetup(setup)} ${sent.map(hex).join(" ")}`, (event) => {
      return sameSetup(event.setup, setup) && this.session.matches(event.tokens, sent);
    }, sent.length);
  }
}

/**
 * A device following `transcriptText`, and the `navigator.usb` that lists it. `finish()` throws
 * naming the first mismatch, or the first event left, sleeps aside.
 *
 * `device` is the first device, with `interfaces` (by default the interface of the DFU mode).
 * `usb` is the object to install as `navigator.usb`: `getDevices()`
 * gives the granted devices (the first one, then the one that a `! reopen` makes appear), and
 * `requestDevice(options)` calls `onRequestDevice(options)` and gives its result, else the first
 * device. With `pendingTimeouts`, a transfer that ends with `! timeout` never settles, as in a
 * browser, which has no timeout and no way to cancel a transfer. `log` holds the calls that are not transfers (`open`, `claim 0`, `select 0 1`,
 * `close`).
 */
export function mockUsb(transcriptText, { interfaces = [DFU_MODE_INTERFACE], onRequestDevice, pendingTimeouts = false } = {}) {
  const { identity, events } = parseUsbTranscript(transcriptText);
  if (identity === null) throw new Error("the transcript has no `! identity` line");
  let next = 0;
  const mismatches = [];
  const log = [];
  const requests = [];

  const current = () => events[next];
  const skipSleeps = () => {
    while (current()?.kind === "sleep") next += 1;
  };

  const session = {
    log,
    // Whether the bytes the host sent are what the tokens say: bytes, and `..N` for any N bytes.
    matches(tokens, sent) {
      let position = 0;
      for (const token of tokens) {
        if (typeof token === "number") {
          if (sent[position] !== token) return false;
          position += 1;
        } else if (typeof token === "object" && token !== null && "count" in token) {
          position += token.count;
          if (position > sent.length) return false;
        } else {
          throw new Error("the mock does not support a bare `..` in a USB transcript");
        }
      }
      return position === sent.length;
    },
    // Passes the event `select <number> 0` when it is the next one.
    passSelect(number) {
      skipSleeps();
      const event = current();
      if (event?.kind === "select" && event.interface === number && event.alternate === 0) next += 1;
    },
    // One call of the device: it must be the next event, of the kind `kind` and accepted by
    // `accepts`; the events that follow tell how it ends. `host` says what the host did.
    call(device, kind, host, accepts, written = 0) {
      return new Promise((resolve, reject) => {
        skipSleeps();
        const event = current();
        if (event === undefined || event.kind !== kind || !accepts(event)) {
          const expected = event === undefined ? "the end of the transcript" : `line ${event.line}: ${event.text}`;
          const failure = `transcript: expected ${expected}, got ${host}`;
          mismatches.push(failure);
          reject(new DOMException(failure, "NetworkError"));
          return;
        }
        next += 1;
        skipSleeps();
        const outcome = current();
        if (kind === "in" && outcome?.kind === "answer") {
          next += 1;
          const bytes = Uint8Array.from(outcome.bytes);
          resolve({ status: "ok", data: new DataView(bytes.buffer) });
        } else if (outcome?.kind === "stall") {
          next += 1;
          resolve({ status: "stall" });
        } else if (outcome?.kind === "timeout") {
          next += 1;
          if (!pendingTimeouts) reject(new DOMException("A transfer error has occurred.", "NetworkError"));
        } else if (outcome?.kind === "disconnect") {
          next += 1;
          device.opened = false;
          reject(new DOMException("The device was disconnected.", "NotFoundError"));
        } else if (kind === "in") {
          resolve({ status: "ok", data: new DataView(new ArrayBuffer(0)) });
        } else if (kind === "out") {
          resolve({ status: "ok", bytesWritten: written });
        } else {
          resolve(undefined);
        }
      });
    },
  };

  const device = new MockUsbDevice(session, identity, interfaces);
  let listed = [device];
  const devices = [device];

  const usb = {
    async getDevices() {
      skipSleeps();
      const event = current();
      if (event?.kind === "open-fails") {
        next += 1;
        return [];
      }
      if (event?.kind === "reopen") {
        next += 1;
        const reopened = new MockUsbDevice(session, event.identity, event.interfaces);
        devices.push(reopened);
        listed = [reopened];
      }
      return [...listed];
    },
    async requestDevice(options) {
      requests.push(options);
      if (onRequestDevice !== undefined) return onRequestDevice(options);
      return listed[0];
    },
  };

  return {
    device,
    devices,
    usb,
    log,
    requests,
    mismatches,
    finish() {
      skipSleeps();
      if (mismatches.length > 0) throw new Error(mismatches[0]);
      const event = current();
      if (event !== undefined) {
        throw new Error(`transcript line ${event.line}: \`${event.text}\` was not reached`);
      }
    },
  };
}

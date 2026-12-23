import { assertUsable, closePort, guard } from "./backend.js";
import { camelize } from "./convert.js";
import { NanoflashError, fromWasm } from "./errors.js";
import { requestPort } from "./flash.js";
import type { SerialPortLike } from "./types.js";

/** What a successful `expect` or `answerWhenQuiet` found. */
export interface SessionMatch {
  /** The text that came before the match, since the last match of the session. */
  readonly before: string;
  /** The text that the pattern matched. */
  readonly matched: string;
  /** The text of each group of the pattern, `null` for a group that did not take part. */
  readonly groups: readonly (string | null)[];
}

/** How `openSession` opens the port. */
export interface SessionOptions {
  /** The port to use; else the user is asked to choose one. */
  port?: SerialPortLike;
  /** The baud rate of the port (default 115200). */
  baudRate?: number;
  /**
   * The most bytes of received text that the session keeps, from 1 KiB to 16 MiB (default 64 KiB).
   * When the device sends more without a match, the oldest bytes are dropped.
   */
  bufferLimit?: number;
}

/** The time limit of `expect` and `answerWhenQuiet`. */
export interface ExpectOptions {
  /** The time limit in milliseconds, from 1 to 604800000 (default 10000). */
  timeoutMs?: number;
}

/** The times of `answerWhenQuiet`. */
export interface AnswerOptions extends ExpectOptions {
  /**
   * How long the device must send no byte during the call before the session answers, in milliseconds (default
   * 500). It must be longer than the longest pause that the device makes while it boots.
   */
  quietMs?: number;
}

/** The time limit that a call has when it gives none, in milliseconds. */
const DEFAULT_TIMEOUT_MS = 10_000;
/** The quiet time that `answerWhenQuiet` has when it gives none, in milliseconds. */
const DEFAULT_QUIET_MS = 500;

/** The part of the generated class that this file uses. */
interface RawSession {
  send(text: string): Promise<void>;
  sendBytes(bytes: Uint8Array): Promise<void>;
  expect(pattern: string, timeoutMs: number): Promise<unknown>;
  answerWhenQuiet(
    prompt: string,
    answer: string,
    quietMs: number,
    timeoutMs: number,
  ): Promise<unknown>;
  close(): Promise<void>;
  free(): void;
}

interface SessionModule {
  default(): Promise<unknown>;
  SerialSession: { open(port: SerialPortLike, options: string): Promise<RawSession> };
}

/** The key of the module in the trap bookkeeping of `backend.ts`. */
const MODULE = "session";

let loading: Promise<SessionModule> | undefined;

// A static import, so that bundlers split the module into a chunk of its own.
function loadModule(): Promise<SessionModule> {
  assertUsable(MODULE);
  if (loading !== undefined) return loading;
  const promise: Promise<SessionModule> = import("./wasm/nanoflash_session.js")
    .then(async (module) => {
      await module.default();
      return module as unknown as SessionModule;
    })
    .catch((error: unknown) => {
      // Not cached: the next call tries again.
      if (loading === promise) loading = undefined;
      throw fromWasm(error);
    });
  loading = promise;
  return promise;
}

function match(value: unknown): SessionMatch {
  return camelize<SessionMatch>(value);
}

/**
 * A scripted session over a serial port: send text, wait for a regular expression, answer a
 * prompt only when the device is quiet. The calls run one after the other, in the order they were
 * made. Between two calls nobody reads the port: the browser keeps what the device sends, and the
 * next call reads it.
 *
 * The patterns are strings with the syntax of the Rust crate `regex`, and they match bytes, with
 * ASCII classes only. A JavaScript `RegExp` is not accepted, and the syntax differs from the
 * syntax of JavaScript.
 */
export class Session {
  readonly #raw: RawSession;
  readonly #port: SerialPortLike;
  /** The end of the calls made so far, so that a call starts when the one before it ended. */
  #tail: Promise<unknown> = Promise.resolve();
  #closed = false;

  /** @internal Use `openSession`. */
  constructor(raw: RawSession, port: SerialPortLike) {
    this.#raw = raw;
    this.#port = port;
  }

  #run<T>(call: () => Promise<T>): Promise<T> {
    const result = this.#tail.then(() => {
      if (this.#closed) {
        throw new NanoflashError("session-closed", "input", "the session is closed");
      }
      return guard(MODULE, [this.#port], call);
    });
    this.#tail = result.catch(() => undefined);
    return result;
  }

  /** Sends `text`, encoded as UTF-8. */
  send(text: string): Promise<void> {
    return this.#run(() => this.#raw.send(text));
  }

  /** Sends `bytes` unchanged. */
  sendBytes(bytes: Uint8Array): Promise<void> {
    return this.#run(() => this.#raw.sendBytes(bytes));
  }

  /**
   * Waits until `pattern` matches the text that the device sent since the last match. The text up
   * to the end of the match leaves the buffer. Rejects with a `NanoflashError` of kind `timeout`
   * (its message names the pattern and shows the last received text), `disconnected`, `pattern`
   * (the pattern is not valid), or `transport`.
   */
  async expect(pattern: string, options: ExpectOptions = {}): Promise<SessionMatch> {
    const timeout = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
    return match(await this.#run(() => this.#raw.expect(pattern, timeout)));
  }

  /**
   * Waits until the device sent no byte for the quiet time, counted from the latest of the start of
   * the call and the last byte, then sends `answer`, but only when the
   * last match of `prompt` ends the text that the device sent (white space may follow it). When
   * the prompt is stale because more text followed it, it waits for a new prompt. It uses up all
   * the received text, so it never answers one prompt twice and never answers an earlier prompt.
   * Use it for a prompt that the device may print more than once or late, such as a login.
   * Returns the match of the prompt.
   */
  async answerWhenQuiet(
    prompt: string,
    answer: string,
    options: AnswerOptions = {},
  ): Promise<SessionMatch> {
    const quiet = options.quietMs ?? DEFAULT_QUIET_MS;
    const timeout = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
    return match(
      await this.#run(() => this.#raw.answerWhenQuiet(prompt, answer, quiet, timeout)),
    );
  }

  /** Closes the port, after the calls that are running. A closed session refuses every call. */
  async close(): Promise<void> {
    if (this.#closed) return;
    this.#closed = true;
    await this.#tail;
    try {
      await guard(MODULE, [this.#port], () => this.#raw.close());
    } catch {
      // The module could not close the port, or trapped: close it from here.
      await closePort(this.#port);
    }
    this.#raw.free();
  }
}

/**
 * Opens a serial port for a scripted session. Without `port`, the user is asked to choose one:
 * call it first in a click handler.
 */
export async function openSession(options: SessionOptions = {}): Promise<Session> {
  assertUsable(MODULE);
  // The first await: a click handler loses its user activation after others.
  const port = options.port ?? (await requestPort([]));
  const module = await loadModule();
  const raw = await guard(MODULE, [port], () =>
    module.SerialSession.open(
      port,
      JSON.stringify({
        baud_rate: options.baudRate ?? 115_200,
        buffer_limit: options.bufferLimit ?? null,
      }),
    ),
  );
  return new Session(raw, port);
}

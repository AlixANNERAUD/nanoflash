import { NanoflashError } from "./errors.js";
import { prepare, requestDevice, requestPort } from "./flash.js";
import type { Prepared } from "./flash.js";
import { isSupported } from "./convert.js";
import type { FlashReport, ProgressEvent, SerialPortLike, TransportKind, UsbDeviceLike } from "./types.js";

const UNSUPPORTED =
  "This browser cannot reach serial ports. Use Chrome, Edge or Firefox 151 or later on a computer, or the nanoflash command line.";

const MIXED_TRANSPORTS =
  "This button needs a manifest with serial boards only or USB boards only. Use the package to flash a manifest with both.";

const UNSUPPORTED_USB =
  "This browser cannot reach USB devices. Use Chrome or Edge on a computer, or the nanoflash command line.";

const STYLE = `
:host { display: inline-block; font-family: var(--nanoflash-font, inherit); }
[hidden] { display: none !important; }
button {
  font: inherit; cursor: pointer; border: 0; padding: 0.6em 1.2em;
  border-radius: var(--nanoflash-button-radius, 6px);
  background: var(--nanoflash-button-background, #1f6feb);
  color: var(--nanoflash-button-color, #ffffff);
}
button:disabled { opacity: 0.5; cursor: not-allowed; }
label { display: block; margin: 0.5em 0; }
progress { display: block; width: 100%; accent-color: var(--nanoflash-progress-color, #1f6feb); }
p { margin: 0.5em 0 0; white-space: pre-line; }
`;

const WORKING = ["connecting", "erasing", "writing", "verifying", "resetting"];

/**
 * How to catch Caterina (AVR109) for a first grant: it goes back to the sketch 8 s after the
 * touch, before the bootloader button can be used.
 */
const CATERINA =
  "press the board's reset button once, then choose its port while the LED pulses (the bootloader stays for 8 seconds).";

/** Shown when the chooser closes without a device for a protocol that cannot reset the board. */
const MANUAL_BOOTLOADER =
  "If the list was empty, enter bootloader mode on the board, then try again.";

/** What the done state says: the board, whether it was verified, and every warning. */
function summary(report: FlashReport): string {
  const unverified = report.warnings.find(
    (warning) =>
      warning.kind === "not-verified-in-secure-download-mode" || warning.kind === "not-verified-dfu",
  );
  const lines = [
    report.verified
      ? `Done: ${report.board} was written and restarted.`
      : `Done: ${report.board} was written and restarted, but not verified: ${unverified?.message ?? "verification was turned off"}.`,
  ];
  for (const warning of report.warnings) {
    if (warning !== unverified) lines.push(`Warning: ${warning.message}.`);
  }
  return lines.join("\n");
}

function chooserClosed(error: unknown): boolean {
  return (
    error instanceof NanoflashError && (error.kind === "no-port-chosen" || error.kind === "no-device-chosen")
  );
}

/** An install button for a manifest: `<nanoflash-button manifest="firmware/manifest.json">`. */
export class NanoflashButton extends HTMLElement {
  static observedAttributes = ["manifest", "label", "erase-all"];

  readonly #button: HTMLButtonElement;
  readonly #erase: HTMLLabelElement;
  readonly #checkbox: HTMLInputElement;
  readonly #progress: HTMLProgressElement;
  readonly #message: HTMLParagraphElement;
  readonly #bootloader: HTMLButtonElement;
  #prepared: Prepared | undefined;
  /** Counts manifest loads, so a late answer for an old manifest is dropped. */
  #generation = 0;
  /** Set once connected, so the attributes present at upgrade do not load the manifest twice. */
  #started = false;

  constructor() {
    super();
    const root = this.attachShadow({ mode: "open" });
    const style = document.createElement("style");
    style.textContent = STYLE;
    this.#button = document.createElement("button");
    this.#button.setAttribute("part", "button");
    this.#erase = document.createElement("label");
    this.#erase.setAttribute("part", "erase");
    this.#checkbox = document.createElement("input");
    this.#checkbox.type = "checkbox";
    this.#erase.append(this.#checkbox, " Erase the whole flash first");
    this.#progress = document.createElement("progress");
    this.#progress.setAttribute("part", "progress");
    this.#progress.max = 100;
    this.#progress.value = 0;
    this.#message = document.createElement("p");
    this.#message.setAttribute("part", "message");
    this.#message.setAttribute("role", "status");
    this.#message.setAttribute("aria-live", "polite");
    this.#bootloader = document.createElement("button");
    this.#bootloader.setAttribute("part", "bootloader-button");
    this.#bootloader.textContent = "Select the board in bootloader mode";
    root.append(style, this.#button, this.#erase, this.#progress, this.#message, this.#bootloader);
    this.#button.addEventListener("click", () => this.#install());
    this.#bootloader.addEventListener("click", () => this.#installWithBootloader());
    this.#refresh();
  }

  connectedCallback(): void {
    this.#started = true;
    void this.#load();
  }

  attributeChangedCallback(name: string): void {
    if (name === "manifest") {
      if (this.#started && this.isConnected) void this.#load();
    } else {
      this.#refresh();
    }
  }

  #render(state: string, message: string): void {
    this.dataset["state"] = state;
    this.#message.textContent = message;
    this.#refresh();
  }

  #refresh(): void {
    const state = this.dataset["state"] ?? "";
    const working = WORKING.includes(state);
    this.#button.textContent = this.getAttribute("label") ?? "Install";
    // Install stays available beside the bootloader button, to start over.
    this.#button.disabled =
      this.#prepared === undefined ||
      !["ready", "done", "error", "bootloader-permission"].includes(state);
    this.#erase.hidden = !(this.#prepared?.promptErase === true) || this.hasAttribute("erase-all");
    this.#checkbox.disabled = working;
    this.#progress.hidden = !working;
    this.#bootloader.hidden = state !== "bootloader-permission";
  }

  async #load(): Promise<void> {
    const generation = ++this.#generation;
    this.#prepared = undefined;
    if (!isSupported("serial") && !isSupported("usb")) {
      this.#render("unsupported", UNSUPPORTED);
      return;
    }
    const manifest = this.getAttribute("manifest");
    if (manifest === null) {
      this.#render("error", "The manifest attribute is missing.");
      return;
    }
    this.#render("loading", "");
    try {
      const prepared = await prepare(manifest);
      if (generation !== this.#generation) return;
      // The button asks for one kind of device. With both, `prepared.flash` would need a board
      // identifier, a port or a device, which the button does not have.
      if (prepared.transports.length > 1) {
        this.#fail(new NanoflashError("transport-required", "input", MIXED_TRANSPORTS));
        return;
      }
      const [transport] = prepared.transports;
      if (transport !== undefined && !isSupported(transport)) {
        this.#render("unsupported", transport === "usb" ? UNSUPPORTED_USB : UNSUPPORTED);
        return;
      }
      this.#prepared = prepared;
      this.#render("ready", "");
    } catch (error) {
      if (generation !== this.#generation) return;
      this.#fail(error);
    }
  }

  /** How the boards of the manifest reach the page: the button works with one transport. */
  #transport(): TransportKind {
    return this.#prepared?.transports[0] ?? "serial";
  }

  #options(chosen?: SerialPortLike | UsbDeviceLike): Parameters<Prepared["flash"]>[0] {
    return {
      ...(chosen === undefined
        ? {}
        : this.#transport() === "usb"
          ? { device: chosen as UsbDeviceLike }
          : { port: chosen as SerialPortLike }),
      eraseAll: this.hasAttribute("erase-all") || this.#checkbox.checked,
      onProgress: (event: ProgressEvent) => {
        this.#progress.value = event.total === 0 ? 0 : (event.done * 100) / event.total;
        // A note stays until the next stage.
        const note = event.stage === this.dataset["state"] ? (this.#message.textContent ?? "") : "";
        this.#render(event.stage, note);
        this.#emit("nanoflash-progress", event);
      },
      onMessage: (text: string) => {
        this.#message.textContent = text;
      },
    };
  }

  /** Runs in the click: `flash` calls `requestPort` before its first await. */
  #install(): void {
    const prepared = this.#prepared;
    if (prepared === undefined) return;
    this.#run(prepared.flash(this.#options()));
  }

  #installWithBootloader(): void {
    const prepared = this.#prepared;
    if (prepared === undefined) return;
    this.#bootloader.disabled = true;
    const usb = this.#transport() === "usb";
    void (usb ? requestDevice(prepared.usbBootloaderFilters) : requestPort(prepared.bootloaderFilters)).then(
      (chosen) => {
        this.#bootloader.disabled = false;
        this.#run(prepared.flash(this.#options(chosen)));
      },
      (error: unknown) => {
        this.#bootloader.disabled = false;
        if (!chooserClosed(error)) this.#fail(error);
      },
    );
  }

  #run(flashing: Promise<FlashReport>): void {
    this.#progress.value = 0;
    this.#render("connecting", "");
    flashing.then(
      (report) => {
        this.#render("done", summary(report));
        this.#emit("nanoflash-done", report);
      },
      (error: unknown) => {
        if (chooserClosed(error)) {
          this.#render("ready", this.#closedChooserHint());
        } else if (error instanceof NanoflashError && error.kind === "not-granted") {
          this.#render("bootloader-permission", this.#permission(error.message));
        } else {
          this.#fail(error);
        }
      },
    );
  }

  /** Hint for a closed chooser on protocols that cannot reset into their bootloader. */
  #closedChooserHint(): string {
    const protocols = this.#prepared?.protocols ?? [];
    if (!protocols.some((protocol) => protocol === "flip" || protocol === "picoboot")) {
      return "";
    }
    return this.getAttribute("bootloader-hint") ?? MANUAL_BOOTLOADER;
  }

  /** What the bootloader-permission state says: `message`, and on AVR109 boards how to catch Caterina. */
  #permission(message: string): string {
    const protocols = this.#prepared?.protocols ?? [];
    if (!protocols.includes("avr109")) return message;
    const hint = protocols.every((protocol) => protocol === "avr109")
      ? `${CATERINA.charAt(0).toUpperCase()}${CATERINA.slice(1)}`
      : `On a Leonardo, Micro or Pro Micro, ${CATERINA}`;
    return `${message}\n${hint}`;
  }

  #fail(error: unknown): void {
    const message = error instanceof Error ? error.message : String(error);
    this.#render("error", message);
    this.#emit("nanoflash-error", error);
  }

  #emit(name: string, detail: unknown): void {
    this.dispatchEvent(new CustomEvent(name, { detail, bubbles: true, composed: true }));
  }
}

if (typeof customElements !== "undefined" && customElements.get("nanoflash-button") === undefined) {
  customElements.define("nanoflash-button", NanoflashButton);
}

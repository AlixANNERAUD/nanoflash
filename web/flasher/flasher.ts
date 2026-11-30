import { isSupported, NanoflashError } from "nanoflash";
import "nanoflash/button";
import {
  boardNames,
  chooseManifest,
  LocalFilesError,
  otherOrigins,
  resolveManifest,
  rewriteManifest,
} from "./local.js";
import { manifestFromQuery, manifestFromText, trustLabel as trustLabelText } from "./source.js";
import type { ManifestSource } from "./source.js";

/** The page is a script on `index.html`: every element it needs has an `id` there. */
function find<T extends HTMLElement>(id: string): T {
  const element = document.getElementById(id);
  if (element === null) throw new Error(`index.html has no element with the id ${id}`);
  return element as T;
}

const page = new URL(location.href);
const urlForm = find<HTMLFormElement>("url-form");
const urlInput = find<HTMLInputElement>("manifest-url");
const filesInput = find<HTMLInputElement>("manifest-files");
const details = find<HTMLElement>("details");
const originLine = find<HTMLElement>("origin-line");
const manifestAddress = find<HTMLElement>("manifest-address");
const origin = find<HTMLElement>("origin");
const otherOriginsLine = find<HTMLElement>("other-origins-line");
const otherOriginsList = find<HTMLElement>("other-origins");
const boardList = find<HTMLUListElement>("boards");
const trustLine = find<HTMLElement>("trust-line");
const trust = find<HTMLInputElement>("trust");
const trustLabel = find<HTMLElement>("trust-label");
const status = find<HTMLElement>("status");
const flashSection = find<HTMLElement>("flash");
const button = find<HTMLElement>("button");
const log = find<HTMLElement>("log");

/** The stages of `data-state` of the button in which it talks to a board. */
const WORKING = ["connecting", "erasing", "writing", "verifying", "resetting"];

/** The `blob:` URLs of the selected files. They are revoked before new ones are made. */
let blobUrls: string[] = [];
/** Counts the choices of a manifest, so a late answer for an old choice is dropped. */
let generation = 0;
/** The manifest URL that the page fetched, for the messages. */
let remote: URL | undefined;
/** Whether a file of the manifest comes from an origin other than the origin of the page. */
let crossOrigin = false;
/** The URL that the button receives once the visitor ticks the checkbox. */
let ready: string | undefined;
/** The last stage that the button reported, so the log shows each stage once. */
let stage = "";

function revokeBlobUrls(): void {
  for (const url of blobUrls) URL.revokeObjectURL(url);
  blobUrls = [];
}

function say(text: string, kind: "error" | "note" | "" = ""): void {
  status.textContent = text;
  status.dataset["kind"] = kind;
}

function note(text: string): void {
  log.textContent += `${text}\n`;
}

/** Hides everything that belongs to the previous manifest, and takes the manifest from the button. */
function reset(): void {
  button.removeAttribute("manifest");
  log.textContent = "";
  stage = "";
  ready = undefined;
  crossOrigin = false;
  flashSection.hidden = true;
  details.hidden = true;
  originLine.hidden = true;
  otherOriginsLine.hidden = true;
  trustLine.hidden = true;
  trust.checked = false;
  boardList.replaceChildren();
  remote = undefined;
  say("");
  revokeBlobUrls();
}

function listBoards(boards: readonly string[]): void {
  if (boards.length === 0) {
    const item = document.createElement("li");
    item.textContent = "none";
    boardList.append(item);
  }
  for (const board of boards) {
    const item = document.createElement("li");
    item.textContent = board;
    boardList.append(item);
  }
  details.hidden = false;
}

/** Gives the manifest to the button, which loads it and shows the install button. */
function useManifest(url: string): void {
  button.setAttribute("manifest", url);
  flashSection.hidden = false;
}

/**
 * Keeps `url` for the button. A manifest that loads files from the site of the page goes to the
 * button at once. Any other manifest waits for the checkbox, because the button loads a manifest
 * as soon as it has the attribute.
 */
function offer(url: string, trusted: boolean, manifest: URL | undefined, origins: readonly string[]): void {
  ready = url;
  if (trusted) {
    useManifest(url);
    return;
  }
  trustLabel.textContent = trustLabelText(manifest, origins);
  trustLine.hidden = false;
}

const CROSS_ORIGIN_RULE =
  "The server of a file must allow cross-origin reads (GitHub Pages and raw.githubusercontent.com do, GitHub release downloads do not), or download the files and select them below.";

function loadFailure(url: URL): string {
  if (url.origin === page.origin) return `This page did not load ${url.href}.`;
  return `This page did not load ${url.href}: ${CROSS_ORIGIN_RULE}`;
}

/** The text of the manifest at `url`, or the message that tells why the page could not read it. */
async function fetchManifest(url: URL): Promise<{ text: string } | { message: string }> {
  try {
    const response = await fetch(url.href, { credentials: "omit" });
    if (!response.ok) return { message: `${url.href} answered with the status ${response.status}.` };
    // The origin that the page shows must be the origin that sends the manifest.
    if (response.redirected && new URL(response.url).origin !== url.origin) {
      return { message: `${url.href} redirects to ${response.url}: enter that URL instead.` };
    }
    return { text: await response.text() };
  } catch {
    return { message: loadFailure(url) };
  }
}

async function chooseUrl(source: Extract<ManifestSource, { kind: "url" }>): Promise<void> {
  const mine = ++generation;
  reset();
  filesInput.value = "";
  urlInput.value = source.url.href;
  const fetched = await fetchManifest(source.url);
  // A later choice owns the page: an earlier answer changes neither the message nor the state.
  if (mine !== generation) return;
  if ("message" in fetched) {
    say(fetched.message, "error");
    return;
  }
  try {
    const boards = boardNames(fetched.text, source.url.href);
    // The button reads the text that the page showed, not a second download of the URL.
    const manifest = resolveManifest(fetched.text, source.url, source.url.href);
    const others = otherOrigins(manifest, source.url, source.url.href);
    const manifestUrl = URL.createObjectURL(new Blob([manifest], { type: "application/json" }));
    blobUrls.push(manifestUrl);
    remote = source.url;
    crossOrigin = others.length > 0 || source.url.origin !== page.origin;
    listBoards(boards);
    manifestAddress.textContent = source.url.href;
    origin.textContent = source.url.origin;
    originLine.hidden = false;
    otherOriginsList.textContent = others.join(", ");
    otherOriginsLine.hidden = others.length === 0;
    offer(manifestUrl, source.trusted, source.url, others);
  } catch (error) {
    if (error instanceof LocalFilesError) say(error.message, "error");
    else throw error;
  }
}

async function chooseFiles(files: readonly File[]): Promise<void> {
  const mine = ++generation;
  reset();
  urlInput.value = "";
  if (files.length === 0) return;
  try {
    const manifestName = chooseManifest(files.map((file) => file.name));
    const manifestFile = files.find((file) => file.name === manifestName);
    if (manifestFile === undefined) return;
    const text = await manifestFile.text();
    if (mine !== generation) return;
    const urls = new Map<string, string>();
    for (const file of files) {
      if (file === manifestFile) continue;
      const url = URL.createObjectURL(file);
      blobUrls.push(url);
      urls.set(file.name, url);
    }
    const { manifest, unused } = rewriteManifest(text, urls, manifestName);
    const boards = boardNames(text, manifestName);
    const manifestUrl = URL.createObjectURL(new Blob([manifest], { type: "application/json" }));
    blobUrls.push(manifestUrl);
    // A file on the computer is the visitor's own. A URL in the manifest is not: it needs the tick.
    // The button reads the paths against the blob: URL of the manifest: check them against it too.
    // A blob: URL has the origin of the page.
    const others = otherOrigins(manifest, new URL(manifestUrl));
    crossOrigin = others.length > 0;
    listBoards(boards);
    otherOriginsList.textContent = others.join(", ");
    otherOriginsLine.hidden = others.length === 0;
    if (unused.length > 0) say(`Selected but not named by the manifest: ${unused.join(", ")}.`, "note");
    offer(manifestUrl, others.length === 0, undefined, others);
  } catch (error) {
    revokeBlobUrls();
    if (error instanceof LocalFilesError) say(error.message, "error");
    else throw error;
  }
}

function choose(source: ManifestSource): void {
  if (source.kind === "none") {
    generation += 1;
    reset();
  } else if (source.kind === "error") {
    generation += 1;
    reset();
    say(source.message, "error");
  } else {
    void chooseUrl(source);
  }
}

urlForm.addEventListener("submit", (event) => {
  event.preventDefault();
  choose(manifestFromText(urlInput.value, page));
});

filesInput.addEventListener("change", () => {
  void chooseFiles(Array.from(filesInput.files ?? []));
});

trust.addEventListener("change", () => {
  if (ready === undefined) return;
  if (trust.checked) {
    useManifest(ready);
  } else {
    button.removeAttribute("manifest");
    flashSection.hidden = true;
  }
});

// The sources and the checkbox stay locked while the button talks to a board.
new MutationObserver(() => {
  const busy = WORKING.includes(button.dataset["state"] ?? "");
  urlInput.disabled = busy;
  filesInput.disabled = busy;
  trust.disabled = busy;
  Array.from(urlForm.querySelectorAll("button")).forEach((control) => {
    control.disabled = busy;
  });
}).observe(button, { attributes: true, attributeFilter: ["data-state"] });

button.addEventListener("nanoflash-progress", (event) => {
  const detail = (event as CustomEvent<{ stage: string }>).detail;
  if (detail.stage !== stage) {
    stage = detail.stage;
    note(stage);
  }
});
button.addEventListener("nanoflash-done", (event) => {
  const detail = (event as CustomEvent<{ board: string; verified: boolean }>).detail;
  stage = "";
  note(`done: ${detail.board}, verified: ${detail.verified}`);
});
button.addEventListener("nanoflash-error", (event) => {
  const error = (event as CustomEvent<unknown>).detail;
  stage = "";
  if (error instanceof NanoflashError && error.kind === "image-source") {
    // The page loaded the manifest itself: this error is a file of the manifest, so keep its message.
    const text = crossOrigin ? `${error.message}. ${CROSS_ORIGIN_RULE}` : `${error.message}.`;
    say(text, "error");
    note(text);
  } else {
    note(`error: ${error instanceof Error ? error.message : String(error)}`);
  }
});

if (!isSupported()) find<HTMLElement>("unsupported").hidden = false;

async function showVersion(): Promise<void> {
  try {
    const response = await fetch("site.json");
    if (!response.ok) return;
    const data: unknown = await response.json();
    if (typeof data !== "object" || data === null) return;
    const { version, commit } = data as { version?: unknown; commit?: unknown };
    if (typeof version === "string" && typeof commit === "string") {
      find<HTMLElement>("version").textContent = `Version ${version}, commit ${commit}`;
    }
  } catch {
    // No site.json in local development: the footer shows no version.
  }
}
void showVersion();

choose(manifestFromQuery(location.search, page));

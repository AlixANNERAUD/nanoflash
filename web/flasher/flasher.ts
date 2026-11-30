import { isSupported, NanoflashError } from "nanoflash";
import "nanoflash/button";
import { boardNames, chooseManifest, LocalFilesError, otherOrigins, rewriteManifest } from "./local.js";
import { manifestFromQuery, manifestFromText } from "./source.js";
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
/** The manifest URL of another origin that waits for the trust checkbox, or is trusted. */
let remote: URL | undefined;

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

function loadFailure(url: URL): string {
  if (url.origin === page.origin) return `This page did not load ${url.href}.`;
  return `This page did not load ${url.href}: the server must allow cross-origin reads (GitHub Pages and raw.githubusercontent.com do, GitHub release downloads do not), or download the files and select them below.`;
}

/** Reads the manifest at `url` as text, or tells why the page could not. */
async function fetchManifest(url: URL): Promise<string | undefined> {
  let response: Response;
  try {
    response = await fetch(url.href, { credentials: "omit" });
  } catch {
    say(loadFailure(url), "error");
    return undefined;
  }
  if (!response.ok) {
    say(`${url.href} answered with the status ${response.status}.`, "error");
    return undefined;
  }
  // The origin that the page shows must be the origin that sends the manifest.
  if (response.redirected && new URL(response.url).origin !== url.origin) {
    say(`${url.href} redirects to ${response.url}: enter that URL instead.`, "error");
    return undefined;
  }
  return response.text();
}

async function chooseUrl(source: Extract<ManifestSource, { kind: "url" }>): Promise<void> {
  const mine = ++generation;
  reset();
  filesInput.value = "";
  urlInput.value = source.url.href;
  const text = await fetchManifest(source.url);
  if (text === undefined || mine !== generation) return;
  let boards: string[];
  let others: string[];
  try {
    boards = boardNames(text, source.url.href);
    others = otherOrigins(text, source.url, source.url.href);
  } catch (error) {
    if (error instanceof LocalFilesError) say(error.message, "error");
    else throw error;
    return;
  }
  remote = source.url;
  listBoards(boards);
  origin.textContent = source.url.origin;
  originLine.hidden = false;
  otherOriginsList.textContent = others.join(", ");
  otherOriginsLine.hidden = others.length === 0;
  if (source.trusted) {
    useManifest(source.url.href);
  } else {
    // The button loads a manifest as soon as it has the attribute: wait for the checkbox.
    trustLabel.textContent = `I trust the firmware of ${source.url.origin}`;
    trustLine.hidden = false;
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
    listBoards(boards);
    if (unused.length > 0) say(`Selected but not named by the manifest: ${unused.join(", ")}.`, "note");
    useManifest(manifestUrl);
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
  if (remote === undefined) return;
  if (trust.checked) {
    useManifest(remote.href);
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

let stage = "";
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
  if (error instanceof NanoflashError && error.kind === "image-source" && remote !== undefined && remote.origin !== page.origin) {
    say(loadFailure(remote), "error");
    note(loadFailure(remote));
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

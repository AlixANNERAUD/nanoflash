// The flasher page in Node, over happy-dom: the trust gate between a manifest and the button.

import assert from "node:assert/strict";
import { File, resolveObjectURL } from "node:buffer";
import { afterEach, before, beforeEach, test } from "node:test";

import { GlobalRegistrator } from "@happy-dom/global-registrator";

import { NanoflashError } from "../dist/index.js";
import { installFetch, repositoryFile } from "./environment.mjs";

const PAGE = "https://alixanneraud.github.io/nanoflash/flasher/";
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
  "URL",
];

/** A manifest of the format of nanoflash with one image on `origin`, and a layout beside it. */
function manifestText(images = ["firmware/application.bin"], layout = "layout.toml") {
  return JSON.stringify({
    board: [
      {
        identifier: "test-board",
        name: "Test board",
        protocol: "espressif",
        chip: "esp32-s3",
        layout,
        image: images.map((path) => ({ partition: "application", path })),
      },
    ],
  });
}

let counter = 0;
let fetchRecord = null;
/** What the page fetched, in order, and the answers: URL to a function that gives a `Response`. */
let answers = new Map();
let requests = [];
let page = null;

before(() => {
  // The page needs Node's own streams, Response and Blob next to the happy-dom document.
  const kept = {};
  for (const name of NODE_GLOBALS) kept[name] = globalThis[name];
  GlobalRegistrator.register({ url: PAGE });
  Object.assign(globalThis, kept);
});

beforeEach(() => {
  fetchRecord = installFetch();
  const files = globalThis.fetch;
  answers = new Map();
  requests = [];
  globalThis.fetch = async (input, init) => {
    const url = typeof input === "string" ? input : (input.url ?? String(input));
    requests.push(url);
    const answer = answers.get(url);
    if (answer !== undefined) return answer();
    if (url.startsWith("blob:")) {
      const blob = resolveObjectURL(url);
      if (blob === undefined) return new Response("gone", { status: 404 });
      return new Response(await blob.text(), { status: 200 });
    }
    return files(input, init);
  };
});

afterEach(() => {
  page?.stop();
  page = null;
  fetchRecord?.restore();
  fetchRecord = null;
});

function serve(url, body, { redirectedTo } = {}) {
  answers.set(url, () => {
    const response = new Response(body, { status: 200 });
    if (redirectedTo !== undefined) {
      Object.defineProperty(response, "redirected", { value: true });
      Object.defineProperty(response, "url", { value: redirectedTo });
    }
    return response;
  });
}

/** Loads the page at `search` with a fresh copy of `index.html` and of `flasher.js`. */
async function openPage(search = "", { top, entry = "flasher" } = {}) {
  const html = repositoryFile("web/flasher/index.html");
  const body = /<body>([\s\S]*)<\/body>/.exec(html)[1];
  window.happyDOM.setURL(`${PAGE}${search}`);
  document.body.innerHTML = body;
  if (top !== undefined) Object.defineProperty(window, "top", { value: top, configurable: true });
  else Object.defineProperty(window, "top", { value: window, configurable: true });
  counter += 1;
  // start.js imports flasher.js once: a query string gives each test its own copy of the page.
  await import(`../flasher/dist/${entry}.js?case=${counter}`);
  const find = (id) => document.getElementById(id);
  page = {
    find,
    button: find("button"),
    trust: find("trust"),
    status: () => find("status").textContent,
    manifest: () => find("button")?.getAttribute("manifest") ?? null,
    stop() {
      document.body.innerHTML = "";
    },
  };
  return page;
}

async function until(predicate, what, milliseconds = 3000) {
  for (let attempt = 0; attempt < milliseconds / 5; attempt += 1) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  assert.fail(`timed out waiting for ${what}`);
}

/** Waits until the page has answered the choice: a checkbox, the button section or a message. */
async function settled() {
  await until(
    () =>
      !page.find("trust-line").hidden || !page.find("flash").hidden || page.status() !== "",
    "an answer of the page",
  );
}

function tick(checked) {
  page.trust.checked = checked;
  page.trust.dispatchEvent(new window.Event("change", { bubbles: true }));
}

function submitUrl(url) {
  page.find("manifest-url").value = url;
  page.find("url-form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
}

function selectFiles(files) {
  const input = page.find("manifest-files");
  Object.defineProperty(input, "files", { value: files, configurable: true });
  input.dispatchEvent(new window.Event("change", { bubbles: true }));
}

const file = (name, text) => new File([text], name);

test("a manifest of another origin needs the tick before the button gets it", async () => {
  const url = "https://boards.test/boards/m.json";
  serve(url, manifestText());
  await openPage(`?manifest=${encodeURIComponent(url)}`);
  await settled();
  assert.equal(page.manifest(), null);
  assert.equal(page.find("flash").hidden, true);
  assert.equal(page.find("trust-line").hidden, false);
  // The label shows the whole URL, and the origin line shows both.
  assert.equal(page.find("trust-label").textContent, `I trust the firmware at ${url}`);
  assert.equal(page.find("manifest-address").textContent, url);
  assert.equal(page.find("origin").textContent, "https://boards.test");

  tick(true);
  assert.match(page.manifest(), /^blob:/);
  assert.equal(page.find("flash").hidden, false);

  tick(false);
  assert.equal(page.manifest(), null);
  assert.equal(page.find("flash").hidden, true);
});

test("a new choice takes the manifest from the button and clears the tick", async () => {
  const first = "https://boards.test/boards/first.json";
  const second = "https://boards.test/boards/second.json";
  serve(first, manifestText());
  serve(second, manifestText(["firmware/other.bin"]));
  await openPage(`?manifest=${encodeURIComponent(first)}`);
  await settled();
  tick(true);
  assert.notEqual(page.manifest(), null);

  submitUrl(second);
  assert.equal(page.manifest(), null);
  assert.equal(page.trust.checked, false);
  await until(() => page.find("trust-label").textContent.includes("second.json"), "the second manifest");
  assert.equal(page.manifest(), null);
  assert.equal(page.find("flash").hidden, true);

  // Another manifest by files takes it too.
  tick(true);
  assert.notEqual(page.manifest(), null);
  selectFiles([]);
  assert.equal(page.manifest(), null);
  assert.equal(page.find("flash").hidden, true);
});

test("a redirect to another origin is refused", async () => {
  const url = "https://boards.test/boards/m.json";
  serve(url, manifestText(), { redirectedTo: "https://evil.example/m.json" });
  await openPage(`?manifest=${encodeURIComponent(url)}`);
  await until(() => page.status() !== "", "the message");
  assert.match(page.status(), /redirects to https:\/\/evil\.example\/m\.json/);
  assert.equal(page.manifest(), null);
  assert.equal(page.find("trust-line").hidden, true);
  assert.equal(page.find("flash").hidden, true);
});

test("a manifest of the page origin needs no tick", async () => {
  serve(`${PAGE}m.json`, manifestText());
  await openPage("?manifest=m.json");
  await settled();
  assert.match(page.manifest(), /^blob:/);
  assert.equal(page.find("trust-line").hidden, true);
  assert.equal(page.find("flash").hidden, false);
});

test("the button gets the manifest that the page fetched, with its paths resolved", async () => {
  const url = "https://boards.test/boards/m.json";
  serve(url, manifestText(["firmware/application.bin"]));
  await openPage(`?manifest=${encodeURIComponent(url)}`);
  await settled();
  tick(true);
  const value = page.manifest();
  assert.match(value, /^blob:/);
  const given = JSON.parse(await resolveObjectURL(value).text());
  assert.equal(given.board[0].layout, "https://boards.test/boards/layout.toml");
  assert.equal(given.board[0].image[0].path, "https://boards.test/boards/firmware/application.bin");
  // One download of the manifest: the button reads the blob, not the URL again.
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(requests.filter((request) => request === url).length, 1);
});

test("a manifest on the computer that names files of another origin needs the tick", async () => {
  await openPage();
  const text = manifestText(["https://cdn.example.net/application.bin", "firmware/boot.bin"], "layout.toml");
  selectFiles([
    file("manifest.json", text),
    file("layout.toml", "x"),
    file("boot.bin", "x"),
  ]);
  await settled();
  assert.equal(page.manifest(), null);
  assert.equal(page.find("flash").hidden, true);
  assert.equal(page.find("trust-line").hidden, false);
  assert.equal(
    page.find("trust-label").textContent,
    "I trust the files that the selected manifest loads from https://cdn.example.net",
  );
  assert.equal(page.find("other-origins").textContent, "https://cdn.example.net");
  assert.equal(page.find("other-origins-line").hidden, false);

  tick(true);
  assert.match(page.manifest(), /^blob:/);
  assert.equal(page.find("flash").hidden, false);

  tick(false);
  assert.equal(page.manifest(), null);
});

test("a manifest on the computer cannot hide another origin in a URL without slashes", async () => {
  for (const path of ["https:evil.example/application.bin", "https:/evil.example/application.bin"]) {
    await openPage();
    const text = manifestText([path, "firmware/boot.bin"], "layout.toml");
    selectFiles([file("manifest.json", text), file("layout.toml", "x"), file("boot.bin", "x")]);
    await settled();
    assert.equal(page.manifest(), null, path);
    assert.equal(page.find("trust-line").hidden, false, path);
    assert.equal(page.find("other-origins").textContent, "https://evil.example", path);
  }
});

test("a manifest on the computer that names only selected files needs no tick", async () => {
  await openPage();
  selectFiles([
    file("manifest.json", manifestText(["firmware/application.bin"])),
    file("layout.toml", "x"),
    file("application.bin", "x"),
  ]);
  await settled();
  assert.match(page.manifest(), /^blob:/);
  assert.equal(page.find("trust-line").hidden, true);
  assert.equal(page.find("flash").hidden, false);
  // The hint is true in each case: it says that a manifest may name a URL.
  assert.match(page.find("files-hint").textContent, /selected files stay on this computer, unless the manifest names a URL/);
});

test("two paths with one file name show a message and no button", async () => {
  await openPage();
  const text = JSON.stringify({
    builds: [
      { chipFamily: "ESP32", parts: [{ path: "esp32/bootloader.bin", offset: 4096 }] },
      { chipFamily: "ESP32-S3", parts: [{ path: "esp32s3/bootloader.bin", offset: 0 }] },
    ],
  });
  selectFiles([file("manifest.json", text), file("bootloader.bin", "x")]);
  await until(() => page.status() !== "", "the message");
  assert.match(page.status(), /esp32\/bootloader\.bin and esp32s3\/bootloader\.bin/);
  assert.equal(page.manifest(), null);
});

test("an older load cannot overwrite the message of a newer choice", async () => {
  const slow = "https://boards.test/boards/slow.json";
  const fast = `${PAGE}fast.json`;
  let fail;
  answers.set(slow, () => new Promise((_resolve, reject) => { fail = reject; }));
  serve(fast, manifestText());
  await openPage(`?manifest=${encodeURIComponent(slow)}`);
  await until(() => fail !== undefined, "the slow request");
  submitUrl(fast);
  await settled();
  assert.match(page.manifest(), /^blob:/);
  fail(new TypeError("network"));
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(page.status(), "");
  assert.match(page.manifest(), /^blob:/);
  assert.equal(page.find("flash").hidden, false);
});

test("a body that fails to read shows a message", async () => {
  const url = "https://boards.test/boards/m.json";
  answers.set(url, () => {
    const response = new Response("x", { status: 200 });
    response.text = () => Promise.reject(new TypeError("connection lost"));
    return response;
  });
  await openPage(`?manifest=${encodeURIComponent(url)}`);
  await until(() => page.status() !== "", "the message");
  assert.match(page.status(), /did not load https:\/\/boards\.test\/boards\/m\.json/);
});

test("a failed image shows the message of the error", async () => {
  const url = "https://boards.test/boards/m.json";
  serve(url, manifestText());
  await openPage(`?manifest=${encodeURIComponent(url)}`);
  await settled();
  tick(true);
  const error = new NanoflashError(
    "image-source",
    "input",
    "could not read https://boards.test/boards/firmware/application.bin: the server answered 404",
  );
  page.button.dispatchEvent(new window.CustomEvent("nanoflash-error", { detail: error }));
  assert.match(page.status(), /firmware\/application\.bin: the server answered 404/);
});

test("the log of an earlier manifest does not stay under the next one", async () => {
  const first = "https://boards.test/boards/first.json";
  serve(first, manifestText());
  serve(`${PAGE}second.json`, manifestText());
  await openPage(`?manifest=${encodeURIComponent(first)}`);
  await settled();
  tick(true);
  page.button.dispatchEvent(new window.CustomEvent("nanoflash-progress", { detail: { stage: "writing" } }));
  assert.match(page.find("log").textContent, /writing/);
  submitUrl(`${PAGE}second.json`);
  assert.equal(page.find("log").textContent, "");
});

test("the page starts when it is not in a frame", async () => {
  serve(`${PAGE}m.json`, manifestText());
  await openPage("?manifest=m.json", { entry: "start" });
  await settled();
  assert.match(page.manifest(), /^blob:/);
});

test("the page refuses to run inside a frame", async () => {
  await openPage("?manifest=https%3A%2F%2Fevil.example%2Fm.json", { top: {}, entry: "start" });
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(page.find("manifest-url"), null);
  assert.equal(requests.length, 0);
  assert.match(document.body.textContent, /cannot run inside a frame/);
  assert.equal(document.querySelector("nanoflash-button"), null);
});

// The flasher page: the manifest sources, the rewriting of local files and the page policy.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { afterEach, beforeEach, test } from "node:test";

import { prepare } from "../dist/index.js";
import {
  boardNames,
  chooseManifest,
  lastSegment,
  LocalFilesError,
  otherOrigins,
  resolveManifest,
  rewriteManifest,
} from "../flasher/dist/local.js";
import { manifestFromQuery, manifestFromText, trustLabel } from "../flasher/dist/source.js";
import { installFetch, installNavigator, repositoryFile } from "./environment.mjs";
import { mockPort } from "./mock-serial.mjs";

const PAGE = new URL("https://alixanneraud.github.io/nanoflash/flasher/");
const HARDWARE = "hardware/esp32-s3/manifest.json";

/** The error that `callback` throws, which must be a `LocalFilesError`. */
function refusal(callback) {
  try {
    callback();
  } catch (error) {
    assert.ok(error instanceof LocalFilesError, String(error));
    return error.message;
  }
  assert.fail("expected a LocalFilesError");
}

test("manifest_from_query", () => {
  assert.deepEqual(manifestFromQuery("", PAGE), { kind: "none" });
  assert.deepEqual(manifestFromQuery("?other=1", PAGE), { kind: "none" });
  assert.deepEqual(manifestFromQuery("?manifest=", PAGE), { kind: "none" });

  const other = manifestFromQuery("?manifest=https://example.org/m.json", PAGE);
  assert.equal(other.kind, "url");
  assert.equal(other.url.href, "https://example.org/m.json");
  assert.equal(other.trusted, false);

  const same = manifestFromQuery("?manifest=m.json", PAGE);
  assert.equal(same.kind, "url");
  assert.equal(same.url.href, "https://alixanneraud.github.io/nanoflash/flasher/m.json");
  assert.equal(same.trusted, true);

  const encoded = manifestFromQuery(`?manifest=${encodeURIComponent("https://example.org/a b.json")}`, PAGE);
  assert.equal(encoded.kind, "url");
  assert.equal(encoded.url.href, "https://example.org/a%20b.json");

  for (const [text, scheme] of [
    ["http://example.org/m.json", "http:"],
    ["data:application/json,{}", "data:"],
    ["blob:https://x/y", "blob:"],
    ["javascript:alert(1)", "javascript:"],
  ]) {
    assert.deepEqual(manifestFromQuery(`?manifest=${encodeURIComponent(text)}`, PAGE), {
      kind: "error",
      message: `The manifest URL must start with https:, not ${scheme}.`,
    });
  }
  assert.deepEqual(manifestFromQuery(`?manifest=${encodeURIComponent("%%")}`, PAGE), {
    kind: "error",
    message: '"%%" is not a URL.',
  });
});

test("manifest_from_text", () => {
  assert.deepEqual(manifestFromText("  ", PAGE), { kind: "none" });
  const source = manifestFromText(" https://example.org/m.json ", PAGE);
  assert.equal(source.kind, "url");
  assert.equal(source.trusted, false);
  assert.deepEqual(manifestFromText("ftp://example.org/m.json", PAGE), {
    kind: "error",
    message: "The manifest URL must start with https:, not ftp:.",
  });
  assert.deepEqual(manifestFromText("https://", PAGE), {
    kind: "error",
    message: '"https://" is not a URL.',
  });
});

test("an http page may read manifests of its own origin", () => {
  const local = new URL("http://localhost:8000/");
  const same = manifestFromText("m.json", local);
  assert.equal(same.kind, "url");
  assert.equal(same.trusted, true);
  assert.equal(manifestFromText("http://example.org/m.json", local).kind, "error");
});

test("rewrites_our_manifest", () => {
  const text = repositoryFile(HARDWARE);
  const urls = new Map([
    ["layout.toml", "blob:test/1"],
    ["bootloader.bin", "blob:test/2"],
    ["hello_world.bin", "blob:test/3"],
  ]);
  const { manifest, unused } = rewriteManifest(text, urls);
  const rewritten = JSON.parse(manifest);
  const board = rewritten.board[0];
  assert.equal(board.layout, "blob:test/1");
  assert.deepEqual(
    board.image.map((image) => image.path),
    ["blob:test/2", "blob:test/3"],
  );
  assert.deepEqual(unused, []);
  board.layout = "layout.toml";
  board.image[0].path = "firmware/bootloader.bin";
  board.image[1].path = "firmware/hello_world.bin";
  assert.deepEqual(rewritten, JSON.parse(text));
});

test("rewrites_esp_web_tools_manifests", () => {
  const text = repositoryFile("crates/nanoflash/tests/boards/esp-web-tools.json");
  const urls = new Map([
    ["bootloader.bin", "blob:test/1"],
    ["application.bin", "blob:test/2"],
  ]);
  const { manifest, unused } = rewriteManifest(text, urls);
  const rewritten = JSON.parse(manifest);
  assert.deepEqual(
    rewritten.builds.map((build) => build.parts.map((part) => [part.path, part.offset])),
    [
      [["blob:test/1", 4096], ["blob:test/2", 65536]],
      [["blob:test/1", 0], ["blob:test/2", 65536]],
      [["blob:test/2", 0]],
    ],
  );
  assert.equal(rewritten.name, "Demo");
  assert.equal(rewritten.new_install_prompt_erase, true);
  assert.deepEqual(unused, []);
});

test("keeps_absolute_urls", () => {
  const text = JSON.stringify({
    board: [{ identifier: "b", image: [{ partition: "application", path: "https://example.org/a.bin" }] }],
  });
  const { manifest, unused } = rewriteManifest(text, new Map());
  assert.equal(JSON.parse(manifest).board[0].image[0].path, "https://example.org/a.bin");
  assert.deepEqual(unused, []);
});

test("missing_and_unused_files", () => {
  const text = repositoryFile(HARDWARE);
  const files = [
    ["layout.toml", "blob:test/1"],
    ["bootloader.bin", "blob:test/2"],
  ];
  assert.equal(
    refusal(() => rewriteManifest(text, new Map(files))),
    "The manifest names firmware/hello_world.bin, but no selected file is named hello_world.bin.",
  );
  const { unused } = rewriteManifest(
    text,
    new Map([...files, ["hello_world.bin", "blob:test/3"], ["notes.txt", "blob:test/4"]]),
  );
  assert.deepEqual(unused, ["notes.txt"]);
});

test("two_paths_with_one_file_name", () => {
  const two = JSON.stringify({
    builds: [
      { chipFamily: "ESP32", parts: [{ path: "esp32/bootloader.bin", offset: 4096 }] },
      { chipFamily: "ESP32-S3", parts: [{ path: "esp32s3/bootloader.bin", offset: 0 }] },
    ],
  });
  const urls = new Map([["bootloader.bin", "blob:test/1"]]);
  assert.equal(
    refusal(() => rewriteManifest(two, urls, "manifest.json")),
    "manifest.json names esp32/bootloader.bin and esp32s3/bootloader.bin: both need a file named bootloader.bin. Select the files of one directory, or use the URL of the manifest.",
  );
  // The same path twice is one file: it stays valid.
  const same = JSON.stringify({
    builds: [
      { chipFamily: "ESP32", parts: [{ path: "esp32/bootloader.bin", offset: 4096 }] },
      { chipFamily: "ESP32-S3", parts: [{ path: "esp32/bootloader.bin", offset: 0 }] },
    ],
  });
  assert.deepEqual(JSON.parse(rewriteManifest(same, urls).manifest).builds[1].parts[0].path, "blob:test/1");
});

test("choose_manifest", () => {
  assert.equal(chooseManifest(["layout.toml", "manifest.json", "a.bin"]), "manifest.json");
  assert.equal(
    refusal(() => chooseManifest(["layout.toml", "a.bin"])),
    "Select exactly one manifest (.json) with its files; selected: layout.toml, a.bin.",
  );
  assert.equal(
    refusal(() => chooseManifest(["one.json", "two.json"])),
    "Select exactly one manifest (.json) with its files; selected: one.json, two.json.",
  );
  assert.equal(
    refusal(() => chooseManifest([])),
    "Select exactly one manifest (.json) with its files; selected: nothing.",
  );
  assert.equal(
    refusal(() => chooseManifest(["manifest.json", "a.bin", "a.bin"])),
    "Two selected files are named a.bin: select one.",
  );
  assert.equal(lastSegment("firmware\\a.bin"), "a.bin");
  assert.equal(lastSegment("../images/a.bin"), "a.bin");
  assert.equal(lastSegment("a.bin"), "a.bin");
});

test("not_json", () => {
  const toml = 'identifier = "uno"\n[[board]]\nname = "Uno"\n';
  assert.equal(
    refusal(() => rewriteManifest(toml, new Map(), "manifest.toml")),
    "manifest.toml is not JSON: the browser reads JSON manifests only (same keys as the TOML manifest).",
  );
  assert.equal(
    refusal(() => boardNames(toml, "manifest.toml")),
    "manifest.toml is not JSON: the browser reads JSON manifests only (same keys as the TOML manifest).",
  );
});

test("lists_the_boards_of_a_manifest", () => {
  assert.deepEqual(boardNames(repositoryFile(HARDWARE), "manifest.json"), [
    "ESP32-S3-DevKitC-1 (esp32-s3-devkitc-1)",
  ]);
  assert.deepEqual(
    boardNames(repositoryFile("crates/nanoflash/tests/boards/esp-web-tools.json"), "manifest.json"),
    ["Demo (ESP32, ESP32-S3, ESP8266)"],
  );
  assert.deepEqual(boardNames("{}", "manifest.json"), []);
});

test("normalises_absolute_urls_without_slashes", () => {
  // A URL with a scheme and no "//" means another host when the button reads it against the blob:
  // URL of the manifest, so the page must see the same host.
  for (const path of ["https:evil.example/a.bin", "https:/evil.example/a.bin", "HTTPS:evil.example/a.bin"]) {
    const text = JSON.stringify({ board: [{ identifier: "b", image: [{ partition: "application", path }] }] });
    const { manifest } = rewriteManifest(text, new Map());
    assert.equal(JSON.parse(manifest).board[0].image[0].path, "https://evil.example/a.bin", path);
    assert.deepEqual(otherOrigins(manifest, new URL("https://alixanneraud.github.io/nanoflash/")), [
      "https://evil.example",
    ]);
  }
});

test("lists_the_origins_that_a_manifest_loads_files_from", () => {
  const text = JSON.stringify({
    board: [
      {
        layout: "layout.toml",
        image: [
          { path: "https://cdn.example.net/a.bin" },
          { path: "https://cdn.example.net/b.bin" },
          { path: "https://boards.example.org/c.bin" },
        ],
      },
    ],
  });
  assert.deepEqual(otherOrigins(text, new URL("https://boards.example.org/m.json")), [
    "https://cdn.example.net",
  ]);
  assert.deepEqual(otherOrigins(repositoryFile(HARDWARE), new URL("https://boards.example.org/m.json")), []);
});

test("origins_of_other_schemes_and_of_relative_paths", () => {
  const manifest = new URL("https://boards.example.org/boards/m.json");
  const text = JSON.stringify({
    board: [
      {
        layout: "../layout.toml",
        image: [
          { path: "data:application/octet-stream;base64,AA==" },
          { path: "blob:https://boards.example.org/1234" },
          { path: "https://cdn.example.net/a.bin" },
        ],
      },
    ],
  });
  // A relative path has the origin of the manifest, not the origin of the page. An opaque origin
  // is listed by its scheme, never as "null". A blob: URL is the page's own file.
  assert.deepEqual(otherOrigins(text, manifest), ["data:", "https://cdn.example.net"]);
});

test("resolves_the_paths_against_the_manifest_url", () => {
  const text = repositoryFile(HARDWARE);
  const base = new URL("https://raw.example.org/user/repository/main/boards/manifest.json");
  const resolved = JSON.parse(resolveManifest(text, base));
  const original = JSON.parse(text);
  assert.equal(resolved.board[0].layout, "https://raw.example.org/user/repository/main/boards/layout.toml");
  assert.deepEqual(
    resolved.board[0].image.map((image) => image.path),
    [
      "https://raw.example.org/user/repository/main/boards/firmware/bootloader.bin",
      "https://raw.example.org/user/repository/main/boards/firmware/hello_world.bin",
    ],
  );
  resolved.board[0].layout = original.board[0].layout;
  resolved.board[0].image.forEach((image, index) => {
    image.path = original.board[0].image[index].path;
  });
  assert.deepEqual(resolved, original);
  assert.deepEqual(otherOrigins(resolveManifest(text, base), base), []);
  assert.equal(refusal(() => resolveManifest("[", base, "m.json")).startsWith("m.json is not JSON"), true);
});

test("trust_label", () => {
  const manifest = new URL("https://raw.githubusercontent.com/user/repository/main/m.json?x=1");
  assert.equal(
    trustLabel(manifest, []),
    "I trust the firmware at https://raw.githubusercontent.com/user/repository/main/m.json?x=1",
  );
  assert.equal(
    trustLabel(manifest, ["https://cdn.example.net", "data:"]),
    "I trust the firmware at https://raw.githubusercontent.com/user/repository/main/m.json?x=1 and the files that it loads from https://cdn.example.net, data:",
  );
  assert.equal(
    trustLabel(undefined, ["https://cdn.example.net"]),
    "I trust the files that the selected manifest loads from https://cdn.example.net",
  );
});

test("manifest_from_query_refuses_look_alike_origins", () => {
  // The same host with another scheme is another origin: refused on an https: page.
  assert.equal(manifestFromQuery("?manifest=http://alixanneraud.github.io/nanoflash/flasher/m.json", PAGE).kind, "error");
  for (const text of ["//example.org/m.json", "/\\example.org/m.json"]) {
    const source = manifestFromQuery(`?manifest=${encodeURIComponent(text)}`, PAGE);
    assert.equal(source.kind, "url", text);
    assert.equal(source.trusted, false, text);
    assert.equal(source.url.origin, "https://example.org", text);
  }
  const relative = manifestFromQuery("?manifest=../other/m.json", PAGE);
  assert.equal(relative.kind, "url");
  assert.equal(relative.trusted, true);
});

test("content_security_policy_allows_the_import_map", () => {
  const html = repositoryFile("web/flasher/index.html");
  const start = html.indexOf('<script type="importmap">');
  assert.notEqual(start, -1);
  const from = start + '<script type="importmap">'.length;
  const map = html.slice(from, html.indexOf("</script>", from));
  const hash = `sha256-${createHash("sha256").update(map).digest("base64")}`;
  const policy = /<meta http-equiv="Content-Security-Policy" content="([^"]*)"/.exec(html);
  assert.notEqual(policy, null);
  assert.ok(policy[1].includes(`'${hash}'`), `the policy lacks '${hash}'`);
  assert.deepEqual(JSON.parse(map), {
    imports: { nanoflash: "./nanoflash/index.js", "nanoflash/button": "./nanoflash/button.js" },
  });
});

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

test("flashes_through_rewritten_urls", async () => {
  const original = repositoryFile("crates/nanoflash/tests/boards/esp32-s3-usb.json");
  const { manifest } = rewriteManifest(
    original,
    new Map([
      ["esp32-s3-8mb.toml", "https://boards.test/layouts/esp32-s3-8mb.toml"],
      ["bootloader.bin", "https://boards.test/images/bootloader.bin"],
      ["application.bin", "https://boards.test/images/application.bin"],
    ]),
  );
  // installFetch serves files only: answer the rewritten manifest from memory, pass the rest on.
  const files = globalThis.fetch;
  globalThis.fetch = async (input) => {
    const url = typeof input === "string" ? input : (input.url ?? String(input));
    if (url === "https://boards.test/rewritten.json") return new Response(manifest, { status: 200 });
    return files(input);
  };
  const { port, finish } = mockPort(
    repositoryFile("crates/nanoflash/tests/transcripts/espressif/flash-esp32s3-usb.transcript"),
  );
  restoreNavigator = installNavigator([port], { onRequestPort: () => port });
  const prepared = await prepare("https://boards.test/rewritten.json");
  const report = await prepared.flash({});
  assert.equal(report.board, "esp32-s3-devkitc");
  assert.equal(report.verified, true);
  assert.equal(report.chip.flashSize, 8388608);
  assert.deepEqual(
    report.images.map((image) => image.label),
    ["bootloader", "partition-table", "application"],
  );
  finish();
  assert.equal(port.isOpen, false);
});

import { assertUsable, guard } from "./backend.js";
import { isRecord } from "./convert.js";
import { fetchManifest, fileReader } from "./flash.js";
import type { Uf2File, Uf2Options } from "./types.js";

type Uf2Module = typeof import("./wasm/nanoflash_uf2.js");

let module: Promise<Uf2Module> | undefined;

function loadUf2(): Promise<Uf2Module> {
  if (module === undefined) {
    const promise: Promise<Uf2Module> = import("./wasm/nanoflash_uf2.js").then(async (loaded) => {
      await loaded.default();
      return loaded;
    });
    promise.catch(() => {
      if (module === promise) module = undefined;
    });
    module = promise;
  }
  return module;
}

/** The identifier of the board that the file is for: the one asked for, else the only one. */
function boardName(text: string, asked: string | undefined): string {
  if (asked !== undefined) return asked;
  try {
    const parsed: unknown = JSON.parse(text);
    const boards = isRecord(parsed) ? parsed["board"] : undefined;
    if (Array.isArray(boards) && boards.length === 1 && isRecord(boards[0])) {
      const identifier = boards[0]["identifier"];
      if (typeof identifier === "string") return identifier;
    }
  } catch {
    // A manifest in TOML: the module reads it, the name stays generic.
  }
  return "firmware";
}

/**
 * Builds the UF2 file of the board that the manifest at `manifestUrl` names. A browser cannot
 * write to the drive of a UF2 bootloader, so the page offers the file as a download (see
 * `downloadUf2`) and tells the user to copy it to the drive. The images are checked as for a
 * flash, and an erase entry of the manifest becomes blocks of `0xFF`.
 */
export async function buildUf2(manifestUrl: string | URL, options: Uf2Options = {}): Promise<Uf2File> {
  const { url, text } = await fetchManifest(manifestUrl);
  assertUsable("uf2");
  const bytes = await guard("uf2", [], async () =>
    (await loadUf2()).buildUf2(
      text,
      JSON.stringify({
        board_identifier: options.boardIdentifier ?? null,
        flash_size: options.flashSize === undefined ? null : String(options.flashSize),
      }),
      fileReader(url),
    ),
  );
  return { bytes, fileName: `${boardName(text, options.boardIdentifier)}.uf2` };
}

/**
 * Offers `file` as a download of the page. Call it from a click handler. It needs a document: it
 * adds a link, clicks it and removes it.
 */
export function downloadUf2(file: Uf2File): void {
  const link = document.createElement("a");
  const address = URL.createObjectURL(new Blob([file.bytes as BlobPart], { type: "application/octet-stream" }));
  link.href = address;
  link.download = file.fileName;
  document.body.append(link);
  link.click();
  link.remove();
  // The download starts at the click; the address can go once the task ends.
  setTimeout(() => URL.revokeObjectURL(address), 0);
}

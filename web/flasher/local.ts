/** A selection of files that the page cannot use. `message` is shown as it is. */
export class LocalFilesError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "LocalFilesError";
  }
}

/** The manifest with its paths replaced, and the selected files that the manifest does not name. */
export interface Rewritten {
  readonly manifest: string;
  readonly unused: readonly string[];
}

/** What follows the last `/` or `\` of `path`. */
export function lastSegment(path: string): string {
  return path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1);
}

/**
 * The name of the manifest among the selected `names`: the one name that ends in `.json`. Two
 * selected files with one name, or any other count of manifests, is an error.
 */
export function chooseManifest(names: readonly string[]): string {
  const seen = new Set<string>();
  for (const name of names) {
    if (seen.has(name)) throw new LocalFilesError(`Two selected files are named ${name}: select one.`);
    seen.add(name);
  }
  const manifests = names.filter((name) => name.toLowerCase().endsWith(".json"));
  const [manifest] = manifests;
  if (manifest === undefined || manifests.length > 1) {
    const selected = names.length === 0 ? "nothing" : names.join(", ");
    throw new LocalFilesError(`Select exactly one manifest (.json) with its files; selected: ${selected}.`);
  }
  return manifest;
}

type JsonObject = Record<string, unknown>;

function isRecord(value: unknown): value is JsonObject {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function parse(text: string, name: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    throw new LocalFilesError(
      `${name} is not JSON: the browser reads JSON manifests only (same keys as the TOML manifest).`,
    );
  }
}

/** Whether `path` is an absolute URL (a scheme of two letters or more; `C:\` is a path). */
function isAbsolute(path: string): boolean {
  return /^[a-zA-Z][a-zA-Z0-9+.-]+:/.test(path);
}

/**
 * Calls `visit(holder, key)` for every key of the manifest that holds a path: `layout` and
 * `image[].path` of every `board` (the format of nanoflash), and `parts[].path` of every entry of
 * `builds` (the format of esp-web-tools).
 */
function forEachPath(manifest: unknown, visit: (holder: JsonObject, key: string) => void): void {
  if (!isRecord(manifest)) return;
  const list = (value: unknown): JsonObject[] => (Array.isArray(value) ? value.filter(isRecord) : []);
  for (const board of list(manifest["board"])) {
    if (typeof board["layout"] === "string") visit(board, "layout");
    for (const image of list(board["image"])) {
      if (typeof image["path"] === "string") visit(image, "path");
    }
  }
  for (const build of list(manifest["builds"])) {
    for (const part of list(build["parts"])) {
      if (typeof part["path"] === "string") visit(part, "path");
    }
  }
}

/**
 * Replaces every relative path of the manifest `text` by the URL of the selected file with the
 * same name (the last segment of the path). `urls` maps the names of the selected files, the
 * manifest excluded, to their URLs. An absolute URL stays. `name` is the name of the manifest file,
 * for the messages.
 */
export function rewriteManifest(
  text: string,
  urls: ReadonlyMap<string, string>,
  name = "The manifest",
): Rewritten {
  const manifest = parse(text, name);
  const used = new Set<string>();
  // The files are found by their last segment: two paths with one last segment need two files.
  const paths = new Map<string, string>();
  forEachPath(manifest, (holder, key) => {
    const path = String(holder[key]);
    if (isAbsolute(path)) {
      // The button reads the path against the blob: URL of the manifest, and the page checks it
      // against the URL of the page. Without "//", the two bases give two hosts
      // ("https:evil.example/a.bin"). The parsed URL has one meaning for both.
      let url: URL;
      try {
        url = new URL(path);
      } catch {
        throw new LocalFilesError(`The manifest names ${path}, which is not a URL.`);
      }
      holder[key] = url.href;
      return;
    }
    const file = lastSegment(path);
    const other = paths.get(file);
    if (other !== undefined && other !== path) {
      throw new LocalFilesError(
        `${name} names ${other} and ${path}: both need a file named ${file}. Select the files of one directory, or use the URL of the manifest.`,
      );
    }
    paths.set(file, path);
    const url = urls.get(file);
    if (url === undefined) {
      throw new LocalFilesError(`The manifest names ${path}, but no selected file is named ${file}.`);
    }
    used.add(file);
    holder[key] = url;
  });
  return {
    manifest: JSON.stringify(manifest),
    unused: [...urls.keys()].filter((file) => !used.has(file)),
  };
}

/**
 * The boards that the manifest `text` lists: `name (identifier)` for each board of the format of
 * nanoflash, `name (chip, chip)` for a manifest of esp-web-tools.
 */
export function boardNames(text: string, name = "The manifest"): string[] {
  const manifest = parse(text, name);
  if (!isRecord(manifest)) return [];
  const names: string[] = [];
  const boards: unknown = manifest["board"];
  for (const board of Array.isArray(boards) ? boards : []) {
    if (!isRecord(board)) continue;
    const identifier = typeof board["identifier"] === "string" ? board["identifier"] : undefined;
    const title = typeof board["name"] === "string" ? board["name"] : identifier;
    if (title === undefined) continue;
    names.push(identifier === undefined || identifier === title ? title : `${title} (${identifier})`);
  }
  const builds: unknown = manifest["builds"];
  if (Array.isArray(builds)) {
    const chips = builds
      .filter(isRecord)
      .map((build) => build["chipFamily"])
      .filter((chip): chip is string => typeof chip === "string");
    const title = typeof manifest["name"] === "string" ? manifest["name"] : "esp-web-tools manifest";
    names.push(chips.length === 0 ? title : `${title} (${chips.join(", ")})`);
  }
  return names;
}

/**
 * The manifest `text` with every path resolved against `base` (the URL of the manifest). The page
 * gives the result to the button as a `blob:` URL, where a relative path has no meaning, and so
 * the button reads exactly the text that the page showed. A path that is not a URL stays as it is.
 */
export function resolveManifest(text: string, base: URL, name = "The manifest"): string {
  const manifest = parse(text, name);
  forEachPath(manifest, (holder, key) => {
    try {
      holder[key] = new URL(String(holder[key]), base).href;
    } catch {
      // A path that is not a URL fails later, when the button reads the file.
    }
  });
  return JSON.stringify(manifest);
}

/**
 * The origins, other than the origin of `base`, that the manifest `text` loads files from: the
 * origin of every path of the manifest, resolved against `base` (the URL of the manifest). An
 * opaque origin (`data:`) is listed by its scheme. A `blob:` URL is a file that the page made.
 */
export function otherOrigins(text: string, base: URL, name = "The manifest"): string[] {
  const manifest = parse(text, name);
  const origins = new Set<string>();
  forEachPath(manifest, (holder, key) => {
    try {
      const url = new URL(String(holder[key]), base);
      if (url.protocol === "blob:") return;
      const origin = url.origin === "null" ? url.protocol : url.origin;
      if (origin !== base.origin) origins.add(origin);
    } catch {
      // A path that is not a URL fails later, when the button reads the file.
    }
  });
  return [...origins];
}

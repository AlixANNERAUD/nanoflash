/** Where the manifest of the flasher page comes from, when it comes from a URL. */
export type ManifestSource =
  | { kind: "none" }
  | { kind: "url"; url: URL; trusted: boolean }
  | { kind: "error"; message: string };

/** Whether `text` has a `%` that no two hexadecimal digits follow. */
function badEscape(text: string): boolean {
  return /%(?![0-9a-fA-F]{2})/.test(text);
}

/**
 * Reads `text` as the URL of a manifest, relative to `page`. Only `https:` is accepted, with one
 * exception: a page served over `http:` (local development) may read its own origin. `trusted` is
 * true when the URL has the origin of `page`: the firmware then comes from the site of the page.
 */
export function manifestFromText(text: string, page: URL): ManifestSource {
  const trimmed = text.trim();
  if (trimmed === "") return { kind: "none" };
  let url: URL;
  try {
    if (badEscape(trimmed)) throw new TypeError("bad escape");
    url = new URL(trimmed, page);
  } catch {
    return { kind: "error", message: `"${trimmed}" is not a URL.` };
  }
  const trusted = url.origin === page.origin;
  if (url.protocol !== "https:" && !(trusted && url.protocol === "http:")) {
    return {
      kind: "error",
      message: `The manifest URL must start with https:, not ${url.protocol}.`,
    };
  }
  return { kind: "url", url, trusted };
}

/** Reads the `manifest` parameter of the query string of `page` (`search` includes the `?`). */
export function manifestFromQuery(search: string, page: URL): ManifestSource {
  const value = new URLSearchParams(search).get("manifest");
  if (value === null) return { kind: "none" };
  return manifestFromText(value, page);
}

/**
 * The text beside the trust checkbox. `manifest` is the URL of a manifest that the page fetched
 * (the whole URL, not only its origin: one origin such as `raw.githubusercontent.com` serves many
 * publishers), and `origins` are the other origins that the manifest loads files from. Without
 * `manifest`, the manifest was selected on the computer.
 */
export function trustLabel(manifest: URL | undefined, origins: readonly string[]): string {
  const list = origins.join(", ");
  if (manifest === undefined) return `I trust the files that the selected manifest loads from ${list}`;
  if (origins.length === 0) return `I trust the firmware at ${manifest.href}`;
  return `I trust the firmware at ${manifest.href} and the files that it loads from ${list}`;
}

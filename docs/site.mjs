// Finishes the site of nanoflash. Two commands:
//
//   node docs/site.mjs canonical <book directory>
//     Changes the address of the source file (page.md) in the canonical and og:url tags that
//     docs/theme/head.hbs writes to the address of the built page (page.html). mdBook copies
//     the first chapter to index.html: that page and the chapter with the same text get the
//     address of the site root. The command also writes the first paragraph of each page, cut
//     at a word boundary to at most 160 characters, in the description, og:description and
//     twitter:description tags (the description of book.toml stays when a page has no
//     paragraph), and adds to index.html the script that sends the old flasher page addresses
//     (a query with "manifest") to the flasher page.
//
//   node docs/site.mjs sitemap <site directory>
//     Writes sitemap.xml and robots.txt. The sitemap lists the canonical address of every HTML
//     page below the directory that has one, so the flasher page is included and pages with a
//     "noindex" tag are not. Crawlers read robots.txt only at the root of the host
//     (https://alixanneraud.github.io/robots.txt), which is not in this repository: the file
//     at /nanoflash/robots.txt is not read. The sitemap must be submitted in the tools of the
//     search engines.

import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, relative, sep } from "node:path";

const SITE = "https://alixanneraud.github.io/nanoflash/";

function htmlFiles(directory) {
  const found = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) found.push(...htmlFiles(path));
    else if (entry.name.endsWith(".html")) found.push(path);
  }
  return found.sort();
}

function canonicalOf(html) {
  const match = /<link rel="canonical" href="([^"]+)"/.exec(html);
  return match ? match[1] : undefined;
}

function mainOf(html) {
  const match = /<main>([\s\S]*)<\/main>/.exec(html);
  return match ? match[1] : undefined;
}

const DESCRIPTION_LIMIT = 160;

// The old address of the flasher page was the root of the site.
const FLASHER_REDIRECT =
  '<script>if (new URLSearchParams(location.search).has("manifest")) location.replace("flasher/" + location.search);</script>';

function decodeEntities(text) {
  const named = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " " };
  return text.replace(/&(?:#x([0-9a-fA-F]+)|#([0-9]+)|([a-z]+));/g, (entity, hexadecimal, decimal, name) => {
    if (name !== undefined) return named[name] ?? entity;
    return String.fromCodePoint(Number.parseInt(hexadecimal ?? decimal, hexadecimal === undefined ? 10 : 16));
  });
}

function escapeAttribute(text) {
  return text.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

// The text of the first paragraph of the page, or undefined. A text that is too long ends at its
// first sentence when that sentence is long enough, and else is cut at a word boundary: an ellipsis
// shows the cut.
function descriptionOf(main) {
  const match = /<p>([\s\S]*?)<\/p>/.exec(main);
  if (!match) return undefined;
  const text = decodeEntities(match[1].replace(/<[^>]*>/g, "")).replace(/\s+/g, " ").trim();
  if (text === "") return undefined;
  if (text.length <= DESCRIPTION_LIMIT) return text;
  const sentences = text.slice(0, DESCRIPTION_LIMIT + 1).match(/^.*?[a-z0-9)`]\.(?= |$)/g);
  if (sentences && sentences[0].length >= 60) return sentences[0];
  const cut = text.slice(0, DESCRIPTION_LIMIT - 1);
  const boundary = cut.lastIndexOf(" ");
  return `${(boundary > 0 ? cut.slice(0, boundary) : cut).replace(/[\s,;:.-]+$/, "")}\u2026`;
}

function withDescription(html, description) {
  const value = escapeAttribute(description);
  return html
    .replace(/(<meta name="description" content=")[^"]*(")/, (_, start, end) => `${start}${value}${end}`)
    .replace(/(<meta property="og:description" content=")[^"]*(")/, (_, start, end) => `${start}${value}${end}`)
    .replace(/(<meta name="twitter:description" content=")[^"]*(")/, (_, start, end) => `${start}${value}${end}`);
}

function canonical(directory) {
  const rootMain = mainOf(readFileSync(join(directory, "index.html"), "utf8"));
  if (rootMain === undefined) throw new Error("index.html has no main element");
  let changed = 0;
  for (const file of htmlFiles(directory)) {
    const html = readFileSync(file, "utf8");
    const source = canonicalOf(html);
    if (source === undefined) continue;
    const address =
      mainOf(html) === rootMain ? SITE : source.replace(/\.md$/, ".html").replace(/\/index\.html$/, "/");
    if (!address.startsWith(SITE) || address.endsWith(".md")) {
      throw new Error(`${file}: unexpected canonical address ${source}`);
    }
    let next = html
      .replace(/(<link rel="canonical" href=")[^"]+(")/, `$1${address}$2`)
      .replace(/(<meta property="og:url" content=")[^"]+(")/, `$1${address}$2`);
    const description = descriptionOf(mainOf(html) ?? "");
    if (description !== undefined) next = withDescription(next, description);
    if (file === join(directory, "index.html")) next = next.replace("</head>", `${FLASHER_REDIRECT}\n</head>`);
    writeFileSync(file, next);
    changed += 1;
  }
  console.log(`canonical addresses written in ${changed} pages`);
}

function sitemap(directory) {
  const addresses = new Set();
  for (const file of htmlFiles(directory)) {
    const address = canonicalOf(readFileSync(file, "utf8"));
    if (address === undefined) continue;
    if (!address.startsWith(SITE) || address.endsWith(".md")) {
      throw new Error(`${relative(directory, file).split(sep).join("/")}: canonical address ${address} is not final`);
    }
    addresses.add(address);
  }
  if (addresses.size === 0) throw new Error("no page has a canonical address");
  const entries = [...addresses].sort().map((address) => `  <url><loc>${address}</loc></url>`);
  writeFileSync(
    join(directory, "sitemap.xml"),
    `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${entries.join("\n")}\n</urlset>\n`,
  );
  writeFileSync(join(directory, "robots.txt"), `User-agent: *\nAllow: /\n\nSitemap: ${SITE}sitemap.xml\n`);
  console.log(`sitemap.xml lists ${addresses.size} pages`);
}

const [command, directory] = process.argv.slice(2);
if (command === "canonical" && directory) canonical(directory);
else if (command === "sitemap" && directory) sitemap(directory);
else {
  console.error("usage: node docs/site.mjs canonical <book directory> | sitemap <site directory>");
  process.exit(2);
}

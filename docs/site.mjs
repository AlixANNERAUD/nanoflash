// Finishes the site of nanoflash. Two commands:
//
//   node docs/site.mjs canonical <book directory>
//     Changes the address of the source file (page.md) in the canonical and og:url tags that
//     docs/theme/head.hbs writes to the address of the built page (page.html). mdBook copies
//     the first chapter to index.html: that page and the chapter with the same text get the
//     address of the site root.
//
//   node docs/site.mjs sitemap <site directory>
//     Writes sitemap.xml and robots.txt. The sitemap lists the canonical address of every HTML
//     page below the directory that has one, so the flasher page is included and pages with a
//     "noindex" tag are not.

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
    const next = html
      .replace(/(<link rel="canonical" href=")[^"]+(")/, `$1${address}$2`)
      .replace(/(<meta property="og:url" content=")[^"]+(")/, `$1${address}$2`);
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

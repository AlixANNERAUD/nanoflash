# Use the flasher page

The flasher page at <https://alixanneraud.github.io/nanoflash/flasher/> flashes a board from a
manifest that you give as an `https:` URL or as files on your computer. Nothing to install: open it
in Chrome, Edge or Opera. The site hosts no firmware and no manifest.

## Flash from files on your computer

1. Open the flasher page.
2. Select the manifest (exactly one `.json` file) and every file that it names: the layout and the
   images.
3. Press Install, choose the port of the board, and wait for `done`.

The page replaces each relative path of the manifest (`layout`, `image[].path`, `parts[].path`) by
the selected file with the same name (the last segment of the path). Two different paths with one
file name are refused with a message that names both. A manifest that names a URL needs the same
confirmation as a manifest URL.

## Flash from a manifest URL

1. Open `https://alixanneraud.github.io/nanoflash/flasher/?manifest=<URL>`, or paste the URL in the
   manifest field. The URL must use `https:`.
2. Read the boards and the origins that the page shows. Tick the checkbox to confirm the source of
   the manifest. The label names the whole manifest URL and every other origin that the manifest
   loads files from.
3. Press Install, choose the port of the board, and wait for `done`.

## Publish a manifest for the flasher page

To give your users a one-click link:

1. Publish the manifest and its files on a server that allows cross-origin reads
   (`Access-Control-Allow-Origin`). `raw.githubusercontent.com` and GitHub Pages send it. The
   download URLs of GitHub releases do not.
2. Do not redirect to another origin: the page refuses it.
3. Use paths relative to the manifest. The page resolves them against the manifest URL.
4. Share `https://alixanneraud.github.io/nanoflash/flasher/?manifest=<URL of your manifest>`.

Your users still confirm the origin of the manifest before anything is flashed. [Browser support
and security](../explanation/browser-security.md#the-flasher-page) explains why.

## Troubleshooting: the page refuses to start

The page refuses to run inside a frame. Open it in its own tab.

## Troubleshooting: which version runs

The footer shows the version of `web/package.json` and the short hash of the commit that the site
was built from.

## Run the flasher page on your computer

```console
$ mise run pages-serve
```

This builds the WebAssembly modules, checks their size, builds the package, the page and the
guide, assembles the site in `target/pages`, and serves it at `http://localhost:8000/`. The
flasher page is at `http://localhost:8000/flasher/`. Open the page through
`pages-serve`: `web/flasher/index.html` alone does not work, because it needs `flasher.css`,
`flasher/` (the compiled page) and `nanoflash/` (the compiled package) next to it.

`mise run pages` only assembles the site in `target/pages`: the guide at the root with
`sitemap.xml` and `robots.txt`, and the flasher page in `flasher/` with `index.html`,
`flasher.css`, `flasher/` (the compiled page), `nanoflash/` (the compiled package without type
declarations, with `wasm/`) and `site.json`.

## Change the flasher page

The page is in `web/flasher`, outside the npm package (`files` lists `dist` only).

- `npm run build:flasher` compiles the page to `web/flasher/dist` (ignored by git), after
  `npm run build`. The tests `web/test/flasher.test.mjs` and `web/test/flasher-page.test.mjs` (the
  trust gate, in a simulated browser page) import that output. On a fresh checkout, run
  `mise run web-test`, which builds it, and not `npm test` alone.
- `index.html` carries a Content Security Policy in a `meta` element. It contains the SHA-256 hash
  of the import map, and `flasher.test.mjs` fails when the hash is wrong. Change the import map and
  the hash together.
- After a change to `web/flasher`, run `mise run pages`.

[Release and publish](release-and-publish.md#flasher-page-on-github-pages) describes the deployment.

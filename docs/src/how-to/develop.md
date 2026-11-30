# Develop and contribute

This page is for contributors. You need [mise](https://mise.jdx.dev), which installs the pinned
tools of `mise.toml`.

```sh
mise install
```

## Before you push

| Change | Run |
| --- | --- |
| Any change | `mise run check` (format, clippy, tests, cross builds for `thumbv7em-none-eabihf` and `wasm32-unknown-unknown`) and `mise run deny` (licences, advisories, bans and sources of the dependencies). |
| The `build` or `cargo` features, or `examples/nano33ble` | `mise run example`: builds the example firmware, checks with `layout check --image` that its ELF file fits the `application` partition, and checks that the linker refuses a `memory.x` that appears after a build. |
| The browser package, the `web` feature or `nanoflash-web` | `mise run web`: builds the WebAssembly modules, checks their size, type-checks the package and runs its Node tests. |
| `web/flasher` | `mise run pages`: assembles the site in `target/pages`. |

Other tasks:

| Task | Role |
| --- | --- |
| `mise run msrv` | Builds the workspace with the minimum supported Rust version (1.95). |
| `mise run features` | Tests the library with each feature combination that matters. |
| `mise run coverage` | Writes the coverage of the workspace to `coverage.lcov`. |
| `mise run package` | Packages every crate as crates.io would, and builds each one from its package. |
| `mise run external-parsers` | Checks the Espressif partition table writer against ESP-IDF's `gen_esp32part.py`. |
| `mise run web-wasm` | Builds the WebAssembly modules into `web/src/wasm`. |
| `mise run web-size` | Fails when a WebAssembly module is above 256000 bytes once compressed with `gzip -9`. |
| `mise run web-test` | Runs the tests of the web package in Node, against a mocked Web Serial port. |
| `mise run web-demo` | Serves the demonstration page at `http://localhost:8000/web/demo/`. |
| `mise run pages-serve` | Serves the flasher site at `http://localhost:8000/`. |
| `mise run test-qemu`, `test-samba-emulator`, `test-simavr`, `test-hardware` | See [Run the hardware tests](run-hardware-tests.md). |

## Rules of the code

- Licence `MIT OR Apache-2.0` on every crate.
- `#![forbid(unsafe_code)]` in every crate, the example firmware included.
- The library is `#![no_std]` with `extern crate alloc`. Only the `build`, `cargo` and `native`
  features enable `std`.
- No panic on any input or device answer, and every loop that waits on a device is bounded.
- Features only add code. `default = []`.
- No code from BOSSA, avrdude, Optiboot, Caterina, the Arduino bootloaders or simavr is copied. They
  are a behaviour reference or a test tool only.
- Spell words out in identifiers, documentation and messages.
- Conventional commits, from which release-plz makes the releases and the changelog.

`AGENTS.md` at the root of the repository has the full list of invariants.

## Write the documentation

The guide is in `docs/src`, in four parts: tutorials, how-to guides, reference and explanation.
`docs/src/SUMMARY.md` lists every page. Use relative links between pages.

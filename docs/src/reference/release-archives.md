# Release archives

Each release of the command (the tag `nanoflash-cli-vX.Y.Z`) has three assets for each of six
targets. [Install nanoflash](../how-to/install.md) shows how to download and check them.

## Targets

| Target | System | Archive |
| --- | --- | --- |
| `x86_64-unknown-linux-musl` | Linux, Intel or AMD 64-bit | `nanoflash-x86_64-unknown-linux-musl.tar.gz` |
| `aarch64-unknown-linux-musl` | Linux, Arm 64-bit | `nanoflash-aarch64-unknown-linux-musl.tar.gz` |
| `x86_64-apple-darwin` | macOS, Intel | `nanoflash-x86_64-apple-darwin.tar.gz` |
| `aarch64-apple-darwin` | macOS, Apple silicon | `nanoflash-aarch64-apple-darwin.tar.gz` |
| `x86_64-pc-windows-msvc` | Windows, Intel or AMD 64-bit | `nanoflash-x86_64-pc-windows-msvc.zip` |
| `aarch64-pc-windows-msvc` | Windows, Arm 64-bit | `nanoflash-aarch64-pc-windows-msvc.zip` |

The Linux binaries are static: they run on every distribution. The Windows binaries need no Visual
C++ redistributable. The macOS binaries are not signed and not notarised: that needs a paid Apple
Developer account.

## Assets

For each target `<target>`:

| Asset | Content |
| --- | --- |
| `nanoflash-<target>.tar.gz` (`.zip` on Windows) | One directory, `nanoflash-<target>`, with every binary of `nanoflash-cli` (`nanoflash` and `cargo-nanoflash`), `README.md`, `LICENSE-MIT` and `LICENSE-APACHE`. |
| `nanoflash-<target>.sha256` | The SHA-256 checksum of the archive, in lower case. |
| `nanoflash-<target>.cdx.json` | The CycloneDX 1.5 software bill of materials (SBOM, JSON) of `nanoflash-cli` for that target. |

The SBOM lists the crates of the dependency graph for that target, without the build dependencies
of build scripts. The list is larger than what the binary links: Cargo merges the features of the
whole workspace, so the crates of the `web` feature (`wasm-bindgen`, `js-sys`,
`wasm-bindgen-futures`) and the procedural macro crates are in it too.

Each archive has a build provenance attestation, which `gh attestation verify` checks.

## URLs

The archive names have no version. This URL always gives the archive of the latest release of the
command:

```text
https://github.com/AlixANNERAUD/nanoflash/releases/latest/download/nanoflash-<target>.tar.gz
```

For a given version, replace `latest/download` with `download/nanoflash-cli-vX.Y.Z`.

`[package.metadata.binstall]` in `crates/nanoflash-cli/Cargo.toml` names these archives, so that
`cargo binstall nanoflash-cli` downloads them. The crate `nanoflash-cli` is on crates.io since
version 0.1.0. The workflow `publish.yml` publishes it (see
[Release and publish](../how-to/release-and-publish.md)).

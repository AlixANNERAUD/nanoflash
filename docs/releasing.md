# Releasing

Releases create git tags and GitHub releases. Releases publish nothing to crates.io or npm.
The sections "Publish to crates.io" and "Publish to npm" tell how to change that.

## How a release happens

1. Every push to `main` runs `.github/workflows/release.yml`. The job `release-plz-pr` opens or
   updates the release pull request (`chore: release vX.Y.Z`). The pull request changes the
   versions and the changelogs of the crates that changed.
2. Merge the release pull request after the checks pass.
3. The push to `main` runs the job `release-plz-release`. release-plz runs in git-only mode
   (`git_only = true` in `release-plz.toml`). It creates two tags and two GitHub releases:
   - `vX.Y.Z` for the library `nanoflash`;
   - `nanoflash-cli-vX.Y.Z` for the command `nanoflash-cli`. This release is marked as the
     latest release.
4. The crate `nanoflash-web` is not released (`release = false`). Its `publish = false` setting
   does not exclude it in git-only mode.
5. The job `release-plz-release` outputs the list of releases (`releases`, a JSON array of
   `package_name`, `prs`, `tag` and `version`).
6. The job `plan` reads that list. When it contains `nanoflash-cli`, the job `binaries` calls
   `.github/workflows/binaries.yml` with the tag of that release. Otherwise `binaries` does not
   run.

The lockfile of the example firmware (`examples/nano33ble/Cargo.lock`) records the version of
the path dependency `nanoflash`. release-plz does not update it. `mise run example` builds the
example without `--locked`, so Cargo updates that entry. Commit the changed lockfile with the
next change of the example.

A tag and a release created with `GITHUB_TOKEN` start no other workflow. A workflow that must
run for a release is called by `release.yml` itself.

## Assets of the release of the command

The release `nanoflash-cli-vX.Y.Z` has no assets for the minutes that `binaries.yml` needs to
build and upload them. `binaries.yml` builds the command for six targets on native runners:
`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-apple-darwin`,
`aarch64-apple-darwin`, `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`.

For each target `<target>`, the release has three assets:

| Asset | Content |
| --- | --- |
| `nanoflash-<target>.tar.gz` (`.zip` on Windows) | The directory `nanoflash-<target>` with every binary of `nanoflash-cli`, `README.md`, `LICENSE-MIT` and `LICENSE-APACHE`. |
| `nanoflash-<target>.sha256` | The SHA-256 checksum of the archive. |
| `nanoflash-<target>.cdx.json` | The CycloneDX 1.5 SBOM of `nanoflash-cli` for that target. It lists the crates of the dependency graph for that target, without the build dependencies of build scripts. The list is larger than what the binary links: Cargo merges the features of the whole workspace, so the crates of the `web` feature (`wasm-bindgen`, `js-sys`, `wasm-bindgen-futures`) and the procedural macro crates are in it too. |

The job `build` attests the build provenance of each archive. Verify an archive with:

```sh
gh attestation verify nanoflash-<target>.tar.gz --repo AlixANNERAUD/nanoflash
gh attestation verify nanoflash-<target>.zip --repo AlixANNERAUD/nanoflash
```

The job `sbom` runs after every `build` job succeeds. It runs `mise run release-sbom`, which
writes the six SBOMs into `target/sbom/`, and uploads them to the release.

The archive names have no version. The URL
`https://github.com/AlixANNERAUD/nanoflash/releases/latest/download/nanoflash-<target>.tar.gz`
gives the archive of the latest release of the command.

### When the assets are missing

When a job of `binaries.yml` fails, the release keeps the assets that were uploaded before the
failure. A run on the tag uses the workflow and the sources of the tag, so it cannot use a fix
made after the tag.

- When the cause is outside the repository (a runner, the network, an outage of GitHub), use
  "Re-run failed jobs" on the run of `release.yml`, or start the workflow again on the tag:

  ```sh
  gh workflow run binaries.yml --ref <tag> -f tag=<tag>
  ```

  `<tag>` is the tag of the release, for example `nanoflash-cli-v0.1.0`. The command must name
  the tag in `--ref`. The provenance names the commit of the run, and the jobs fail when the tag
  is not that commit. Uploads replace the assets that exist.
- When the cause is in the workflow or in the sources, fix it on `main` and release the next
  version.

### Dry run

To build the archives without a release, start the workflow by hand without a tag:

```sh
gh workflow run binaries.yml
```

A dry run builds, tests and packs the six targets. It uploads nothing to a release, writes no
SBOM and attests nothing. It keeps each archive and its checksum as a workflow artifact for
7 days.

## Flasher page on GitHub Pages

`.github/workflows/pages.yml` deploys the flasher page (`web/flasher`) to
`https://alixanneraud.github.io/nanoflash/`. It runs:

- after each push to `main` that changes `web/`, `crates/nanoflash/`, `crates/nanoflash-web/`,
  `Cargo.lock`, `mise.toml` or the workflow;
- when you start it by hand (`gh workflow run pages.yml --ref main`).

The job `build` runs `mise run pages`. That task builds the four WebAssembly modules and runs
`mise run web-size`: the job fails when a module is over 256000 bytes with `gzip -9`. The task
then assembles the site in `target/pages`, and the job uploads it with
`actions/upload-pages-artifact`. The job `deploy` publishes it with `actions/deploy-pages` in the
environment `github-pages`. Runs of the workflow do not overlap, and a running deployment is not
cancelled. Both jobs run only in the repository of the owner.

The page shows the version of `web/package.json` and the short hash of the commit that the site
was built from. The site hosts no firmware and no manifest. The version of the page does not
change the npm package: this workflow publishes nothing to npm.

Enable GitHub Pages once, before the first push that runs the workflow. Without it, the job
`deploy` fails with a 404 error.

1. Open Settings, Pages, and set "Source" to "GitHub Actions". Or run:

   ```sh
   gh api -X POST repos/AlixANNERAUD/nanoflash/pages -f build_type=workflow
   ```

2. Start the workflow: `gh workflow run pages.yml --ref main`.
3. Check that the job `deploy` prints the URL of the page, then open the page in Chrome or Edge.
   The footer shows the version and the commit.

To check the site on the computer, run `mise run pages-serve` and open `http://localhost:8000/`.

## Before the first registry release

Do not publish before the hardware check. A published version cannot be changed. Crates.io
accepts a yank, but not a replacement of the files.

1. Run the hardware check of `hardware/README.md` with the boards of the loop.
2. Fix every failure on `main` and let release-plz propose the next version.
3. Do not merge the release pull request before the check passes.

## Publish to crates.io

Make these two changes in one commit:

1. In `release-plz.toml`, remove the line `git_only = true`.
2. In `.github/workflows/release.yml`, add this line to the `env` of the step "Release" and
   to the `env` of the step "Release PR":

   ```yaml
   CARGO_REGISTRY_TOKEN: ${{ secrets.CARGO_REGISTRY_TOKEN }}
   ```

The repository secret `CARGO_REGISTRY_TOKEN` must exist. release-plz publishes only in a run
that executes `release`. With `release_always = false` this run is the next merge of a release
pull request. That run publishes the version of that pull request, not an older version. To
publish the current versions at once, set `release_always = true` for one push to `main`, then
set it back to `false`.

release-plz publishes `nanoflash` before `nanoflash-cli`, because the command depends on the
library. `cargo binstall nanoflash-cli` works only after the command is on crates.io.

## Publish to npm

No workflow publishes the npm package `nanoflash`. Publish by hand:

1. Check that `version` in `web/package.json` is the version of the release.
2. Run `mise run web`.
3. Run `npm publish` in the directory `web/`.

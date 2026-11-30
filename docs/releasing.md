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
   `package_name`, `prs`, `tag` and `version`). A later change adds the workflow `binaries.yml`.
   That workflow attaches the archives of the command to the release `nanoflash-cli-vX.Y.Z`.
   When one of its jobs fails, run it again by hand:
   `gh workflow run binaries.yml -f tag=nanoflash-cli-vX.Y.Z`. A failed job leaves the latest
   release without assets.

A tag and a release created with `GITHUB_TOKEN` start no other workflow. For this reason
`release.yml` calls the other workflows itself.

## Assets of a release

After `binaries.yml` exists, the release `nanoflash-cli-vX.Y.Z` carries, for each of the six
targets, an archive, a checksum file and a software bill of materials:

- `nanoflash-<target>.tar.gz` (`nanoflash-<target>.zip` on Windows);
- `nanoflash-<target>.sha256`;
- `nanoflash-<target>.cdx.json` (CycloneDX 1.5).

The archive name has no version. The address
`https://github.com/AlixANNERAUD/nanoflash/releases/latest/download/nanoflash-<target>.tar.gz`
always gives the newest command.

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

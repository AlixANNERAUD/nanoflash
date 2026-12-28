# Release and publish

This page is for maintainers. A release creates git tags and GitHub releases. It publishes nothing
to crates.io or npm. A second step, the workflow `publish.yml`, publishes a release to the
registries by hand (see "Publish to crates.io and npm").

## How a release happens

1. Every push to `main` runs `.github/workflows/release.yml`. The job `release-plz-pr` opens or
   updates the release pull request (`chore: release vX.Y.Z`). The pull request changes the
   versions and the changelogs of the crates that changed.
2. Merge the release pull request after the checks pass. Branch protection of `main` requires
   the checks `CI passed` and `Pull request title`. A pull request that release-plz opens with
   `GITHUB_TOKEN` starts no workflow, so `release.yml` starts both checks on its branch each
   time that release-plz opens or updates it. If a check is missing, start it by hand:
   `gh workflow run ci.yml --ref <branch>` and
   `gh workflow run pr-title.yml --ref <branch> -f title="chore: release vX.Y.Z"`.
3. The push to `main` runs the job `release-plz-release`. release-plz runs in git-only mode
   (`git_only = true` in `release-plz.toml`). It creates two tags and two GitHub releases:
   - `vX.Y.Z` for the library: the facade `nanoflash` and the crates behind it (see "The crates
     of the library");
   - `nanoflash-cli-vX.Y.Z` for the command `nanoflash-cli`. This release is marked as the
     latest release.
4. The crate `nanoflash-web` is not released (`release = false`). Its `publish = false` setting
   does not exclude it in git-only mode. The crates behind the facade get no tag and no GitHub
   release.
5. The job `release-plz-release` outputs the list of releases (`releases`, a JSON array of
   `package_name`, `prs`, `tag` and `version`).
6. The job `plan` reads that list. When it contains `nanoflash-cli`, the job `binaries` calls
   `.github/workflows/binaries.yml` with the tag of that release. Otherwise `binaries` does not
   run.
7. To publish the release to crates.io, start `publish.yml` by hand (see "Publish to crates.io
   and npm").

The lockfile of the example firmware (`examples/nano33ble/Cargo.lock`) records the version of
the path dependency `nanoflash`. release-plz does not update it. `mise run example` builds the
example without `--locked`, so Cargo updates that entry. Commit the changed lockfile with the
next change of the example.

A tag and a release created with `GITHUB_TOKEN` start no other workflow. A workflow that must
run for a release is called by `release.yml` itself.

## The crates of the library

The library is the facade `nanoflash` and eighteen crates behind it (`nanoflash-layout`,
`nanoflash-backend`, `nanoflash-espressif`, `nanoflash-samba`, `nanoflash-avr`,
`nanoflash-uf2`, `nanoflash-dfu`, `nanoflash-picoboot`, `nanoflash-flip`,
`nanoflash-stm32-serial`, `nanoflash-flash`,
`nanoflash-session`, `nanoflash-native`, `nanoflash-native-usb`, `nanoflash-web-serial`,
`nanoflash-web-usb`, `nanoflash-testing`, `nanoflash-build`). In `release-plz.toml`:

- They are in the version group `nanoflash` (`version_group`): a change in one of them gives a
  new version to all of them, with the same number.
- The crates behind the facade have no tag, no GitHub release and no changelog of their own
  (`git_tag_enable = false`, `git_release_enable = false`, `changelog_update = false`). The
  changelog of `nanoflash` (`CHANGELOG.md`) includes their changes (`changelog_include`).
- The facade has no semver check (`semver_check = false`). It only re-exports the modules of the
  crates behind it, and `cargo-semver-checks` does not follow re-exports from other crates.
  Against version 0.1.2, the last version before the split, it reports every item as removed,
  and release-plz would then propose 0.2.0. The crates behind the facade keep the semver check.
  The test `crates/nanoflash/tests/api.rs` guards the paths of the facade per feature: it imports
  every public module, type, trait, function and constant of version 0.1.2 behind the smallest
  feature that exposes it. The task `mise run features` runs it with each feature alone.

In git-only mode, release-plz finds the last release of a package from its tag. The crates behind
the facade have no tag of their own, so each of their `[[package]]` entries in `release-plz.toml`
has this line:

```toml
git_tag_name = "v{{ version }}"
```

release-plz then finds their last release from the tag of `nanoflash`. Without this line, every
release of the command also releases the library. The line was added after `v0.1.3`, the first
tag that contains these crates: with an older tag, release-plz stops with `cannot find package`.
`nanoflash-uf2`, `nanoflash-dfu` and `nanoflash-native-usb` got the line after `v0.3.0`, the
first tag that contains them. `nanoflash-session` and `nanoflash-web-usb` got it after `v0.3.1`.
`nanoflash-picoboot` got it after `v0.3.2`, `nanoflash-flip` after `v0.3.3`, and
`nanoflash-stm32-serial` after `v0.3.5`.
A new crate behind the facade gets the line only after the first tag that contains it: while no
tag contains the crate, release-plz stops with `cannot find package`. Add the line immediately after
that tag. Between the tag and this change, release-plz opens a release pull request for the whole
library that contains no new change. Do not merge it.

## Assets of the release of the command

The release `nanoflash-cli-vX.Y.Z` has no assets for the minutes that `binaries.yml` needs to
build and upload them. `binaries.yml` builds the command for six targets on native runners.
[Release archives](../reference/release-archives.md) lists the targets and the three assets of
each target: the archive, its checksum and its software bill of materials.

The job `build` attests the build provenance of each archive. Verify an archive with:

```sh
gh attestation verify nanoflash-<target>.tar.gz --repo AlixANNERAUD/nanoflash
gh attestation verify nanoflash-<target>.zip --repo AlixANNERAUD/nanoflash
```

The job `sbom` runs after every `build` job succeeds. It runs `mise run release-sbom`, which
writes the six SBOMs into `target/sbom/`, and uploads them to the release.

The archive names have no version, so the URL of the latest release does not change. The metadata
`[package.metadata.binstall]` in `crates/nanoflash-cli/Cargo.toml` names these archives: its
`pkg-url` and `bin-dir` must follow every change of their names or of their directory.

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

## Site on GitHub Pages

`.github/workflows/pages.yml` deploys the site to `https://alixanneraud.github.io/nanoflash/`.
The guide (`docs/`, built with mdBook) is the root of the site. The flasher page (`web/flasher`)
is at `https://alixanneraud.github.io/nanoflash/flasher/`. The site has a `sitemap.xml` and a
`robots.txt` at its root (see "Make the sitemap known to search engines"). The workflow runs:

- after each push to `main` that changes `docs/`, `web/`, a crate of the library or
  `crates/nanoflash-web/` (every directory `crates/nanoflash*/` except `crates/nanoflash-cli/`),
  `Cargo.toml`, `Cargo.lock`, `mise.toml` or the workflow;
- when you start it by hand (`gh workflow run pages.yml --ref main`).

The job `build` runs `mise run pages`. That task builds the four WebAssembly modules and runs
`mise run web-size`: the job fails when a module is over 256000 bytes with `gzip -9` (`espressif`:
259000). The task then builds the guide (`mise run docs`) and assembles the site in `target/pages`, and the job
uploads it with
`actions/upload-pages-artifact`. The job `deploy` publishes it with `actions/deploy-pages` in the
environment `github-pages`. Runs of the workflow do not overlap, and a running deployment is not
cancelled. Both jobs run only in the repository of the owner.

The flasher page shows the version of `web/package.json` and the short hash of the commit that the
site was built from (`flasher/site.json`). The site hosts no firmware and no manifest. The version of the page does not
change the npm package: this workflow publishes nothing to npm.

Enable GitHub Pages once, before the first push that runs the workflow. Without it, the job
`deploy` fails with a 404 error.

1. Open Settings, Pages, and set "Source" to "GitHub Actions". Or run:

   ```sh
   gh api -X POST repos/AlixANNERAUD/nanoflash/pages -f build_type=workflow
   ```

2. Start the workflow: `gh workflow run pages.yml --ref main`.
3. Open the URL that the run page shows for the job `deploy`, then open its `flasher/` page in
   Chrome or Edge. The footer of the flasher page shows the version and the commit.

To check the site on the computer, run `mise run pages-serve`. It serves the guide at
`http://localhost:8000/` and the flasher page at `http://localhost:8000/flasher/`.

### Make the sitemap known to search engines

Crawlers read `robots.txt` only at the root of the host, here
`https://alixanneraud.github.io/robots.txt`. That address belongs to another repository, which
does not exist. The file `robots.txt` of this site is at `/nanoflash/robots.txt`, so crawlers do
not read it, and its `Sitemap:` line does not make the sitemap known. Do one of these steps:

- Add the property `https://alixanneraud.github.io/nanoflash/` (a URL prefix) in Google Search
  Console and in Bing Webmaster Tools, and submit `https://alixanneraud.github.io/nanoflash/sitemap.xml`
  in each tool.
- Or create the repository `AlixANNERAUD.github.io` and put a `robots.txt` at its root with the
  line `Sitemap: https://alixanneraud.github.io/nanoflash/sitemap.xml`.

Search Console checks the ownership of the property with an HTML file or a `meta` tag. Neither is
in the site yet.

## Publish to crates.io and npm

release-plz runs in git-only mode, so it never publishes. The workflow
`.github/workflows/publish.yml` publishes a release to the registries. It starts by hand only
(`workflow_dispatch`). The crates `nanoflash` and `nanoflash-cli` have been on crates.io since
version 0.1.0, and the npm package `nanoflash` since version 0.1.0.

### Before you publish

A published version cannot be replaced. Crates.io and npm accept a yank or a deprecation, but not
a change of the files. Before you publish a version:

1. Run the hardware checks of [Run the hardware tests](run-hardware-tests.md) with the boards of
   the loop, including the monitor and run check and the browser check.
2. Fix every failure on `main` and let release-plz propose the next version.
3. Check that `web/package.json` in the release pull request has the new version of the
   library. release-plz does not change `web/package.json`. After release-plz writes the branch,
   `release.yml` sets the version of `crates/nanoflash` in `web/package.json` and
   `web/package-lock.json` and pushes a commit when the version changes. When the repository has
   no secret `RELEASE_PLZ_TOKEN`, a push with the default `GITHUB_TOKEN` starts no other
   workflow, so `release.yml` also starts the CI on the head of the branch.
4. Merge the release pull request only after the checks pass.
5. Wait for `release.yml` to create the release and for `binaries.yml` to upload the archives.
   The command `cargo binstall nanoflash-cli` needs the archives of the release.

### Start the workflow

Start the workflow on the branch `main` and name the tag of the release. A release of the
library has the tag `vX.Y.Z`. A release of the command alone (release-plz raises only the version
of `nanoflash-cli` when only the command changed) has only the tag `nanoflash-cli-vX.Y.Z`:

```sh
gh workflow run publish.yml --ref main -f tag=v0.1.1 -f npm=true
gh workflow run publish.yml --ref main -f tag=nanoflash-cli-v0.1.4
```

The workflow has three inputs:

| Input | Default | Meaning |
| --- | --- | --- |
| `tag` | none | The tag of the release, `vX.Y.Z` or `nanoflash-cli-vX.Y.Z`. The jobs check out this tag and publish its sources. The job `npm` accepts only `vX.Y.Z`. |
| `crates` | `true` | Run the job `crates`: publish the crates of the library and `nanoflash-cli` to crates.io. |
| `npm` | `false` | Run the job `npm`: stage the npm package `nanoflash`. |

Both jobs run only in the repository of the owner, and only when the run starts on `main`. A run
on another branch publishes nothing, so that the secret and the trust of npm never reach the
workflow file of another branch. Runs of the workflow do not overlap, and a running publication is not cancelled.

### The job `crates`

1. Checks the tag. For `vX.Y.Z`, `version` in `crates/nanoflash/Cargo.toml` must be the version
   of the tag. For `nanoflash-cli-vX.Y.Z`, `version` in `crates/nanoflash-cli/Cargo.toml` must be
   the version of the tag. The job fails otherwise.
2. Runs `mise run package`, the same package check as `release.yml`: every crate is packed and
   built from its package.
3. Reads the sparse index of crates.io (`https://index.crates.io`) for each crate that can be
   published. A crate whose version is already on crates.io is excluded. When no crate is left,
   the job ends without a publication.
4. Runs `cargo publish --workspace --locked` with the secret `CARGO_REGISTRY_TOKEN` and one
   `--exclude` for each excluded crate. Cargo publishes the crates in the order of their
   dependencies: `nanoflash-layout`, then `nanoflash-build`, `nanoflash-native`,
   `nanoflash-native-usb`, `nanoflash-testing`, `nanoflash-web-serial`, `nanoflash-web-usb` and
   `nanoflash-backend`,
   then the backend crates, `nanoflash-flash`, `nanoflash` and last `nanoflash-cli`. It skips
   `nanoflash-web` (`publish = false`).

The repository secret `CARGO_REGISTRY_TOKEN` must exist. Because the job skips the versions that
crates.io already has, a run that stops part-way continues where it stopped when you start it
again with the same tag.

The first publication after the split creates ten crate names on crates.io:

- The token must have the scope `publish-new` as well as `publish-update`, and its crate name
  patterns (if it has any) must match the new names.
- crates.io limits the rate of new crate names more than the rate of new versions. When the run
  stops at that limit, wait and start the workflow again with the same tag: it publishes only
  the crates that are still missing. Wait a few minutes before you start it again, so that the
  index shows the crates that the first run published.

### The job `npm`

The job has no token. npm trusted publishing lets the workflow file `publish.yml` of this
repository stage a version of the package `nanoflash`, and nothing else. The trusted publisher is
set in the settings of the package on npmjs.com:

| Field | Value |
| --- | --- |
| Publisher | GitHub Actions |
| Organization or user | `AlixANNERAUD` |
| Repository | `nanoflash` |
| Workflow filename | `publish.yml` |
| Environment name | none |
| Allowed actions | `npm stage publish` only. `npm publish` and `npm dist-tag` are not allowed. |

The publishing access of the package requires two-factor authentication and refuses tokens that
bypass it. A staged version is not public: a maintainer approves it with two-factor
authentication.

The job:

1. Checks that `version` in `web/package.json` is the version of the tag.
2. Runs `mise run web`: builds the WebAssembly modules, checks their size, builds the package and
   runs its tests.
3. Runs `npm stage publish --access public --provenance --ignore-scripts` in `web/`, with npm
   11.21.3: Node 22 comes with npm 10, and `npm stage` needs npm 11.15.0 or later. npm exchanges
   the OpenID Connect token of the run for a short-lived credential and signs the provenance
   statement with it, so the job has the permission `id-token: write`.

Then approve the version. On npmjs.com, open Staged Packages, check the version and its files, and
approve it. The command `npm stage approve <stage-id>` (npm 11.15.0 or later) does the same. The
version gets the dist-tag that `npm stage publish` names, `latest` by default.

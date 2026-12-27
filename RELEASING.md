# Releasing Fieldglass

Operational checklist for cutting a Fieldglass release. The conceptual model
(trunk-based development, prep PRs, tag-triggered publish) lives in
[CONTRIBUTING.md § Pull request workflow](CONTRIBUTING.md#pull-request-workflow);
this doc is the *how*, not the *why*.

Versioning is plain semver, and **every tag is a stable release**. Pre-1.0, a
minor bump (`0.3.0` → `0.4.0`) may break the Rust API; a patch (`0.3.0` →
`0.3.1`) does not. The extension and the nine library crates share the version.

There is no pre-release channel. Fieldglass used one through `0.1.x` — under the
Marketplace's odd/even-minor convention, where the minor digit encodes the
channel — and retired it at `0.2.0`. Encoding the channel in the version number
makes the minor digit meaningless to semver, which matters now that the crates
publish to crates.io, where cargo reads it strictly. If a soak build is ever
wanted, `vsce publish --pre-release` is a per-publish flag; nothing in the
version scheme has to change to use it.

All examples below use `0.1.2` — substitute the version you're cutting.

## Roles

- **Master** — the trunk. Feature PRs land here continuously (see
  CONTRIBUTING.md), and the `vX.Y.Z` tag is placed on a commit here.
- **Prep branch** — `release-prep/X.Y.Z`. A short-lived branch off `master`
  that bumps versions and promotes the CHANGELOG. Its merge commit on `master`
  is the commit that gets tagged. A cloud or agent session can push only
  `claude/` branches, so one opening the prep PR uses
  `claude/release-prep-X.Y.Z` instead.

## 1 — Prep PR

When `master` contains everything you want to ship:

```sh
git fetch origin
git switch -c release-prep/X.Y.Z origin/master
```

Bump versions in lockstep:

| File | What |
|---|---|
| `Cargo.toml` (workspace) | `[workspace.package].version` → new version |
| `crates/fieldglass{,-grib1,-grib2,-netcdf,-zarr,-fetchplan,-napi,-wasm}/Cargo.toml` | internal `version = "=X.Y.Z"` pins to match (`-grib1`, `-grib2`, `-netcdf`, `-zarr` and `-fetchplan` pin `fieldglass-core`; `-grib2` and `-netcdf` also pin `fieldglass-aec`; `-grib2`'s tests pin `-grib1` and `-fetchplan` pins `-zarr`; `fieldglass` pins every crate it can take; `-napi` and `-wasm` pin `fieldglass`). `grep -rn '"=<old>"' --include=Cargo.toml crates` finds them all |
| `extension/package.json` | `version` field |
| `Cargo.lock` | `cargo check --workspace` to refresh |
| `crates/fieldglass-{aec,grib1,grib2,netcdf,zarr,fetchplan,geotiff,bufr}/fuzz/Cargo.lock` | refresh each of the eight — the fuzz crates are excluded from the workspace, so `cargo check --workspace` does **not** touch their locks, yet each lock still records the resolved `fieldglass-*` version. Run `cargo update -w` in each `fuzz/` dir (or `cargo check`) so the committed locks aren't left on the old version. Forgetting is caught by the `nested-lockfiles` pre-commit hook, which refuses the bump commit itself; if hooks are bypassed it fails the **Nested lockfiles in sync** job and blocks the fuzz jobs until fixed. |
| `crates/fieldglass-perf/Cargo.lock` | the same shape and the same hook. The performance harness is its own workspace and takes `fieldglass`, `-aec`, `-core` and `-zarr` by path, so its lock records every `fieldglass-*` version they pull in. Run `cargo update -w` in `crates/fieldglass-perf`. |
| `crates/fieldglass-verify/Cargo.lock` | the same again. `fieldglass-verify` is its own workspace and takes `fieldglass-core` by path, so its lock records core's version. Run `cargo update -w` in `crates/fieldglass-verify`. |
| `extension/package-lock.json` | `cd extension && npm install --package-lock-only` to refresh |

Two versions in the tree deliberately **do not** move with the release, and
both look like omissions if you are sweeping for the old number:

- `crates/fieldglass-napi/package.json` — the napi crate's npm manifest, on its
  own `0.1.0`. It is build tooling for `napi build`, never published (the crate
  carries `publish = false`), and nothing reads its version. Bumping it is
  harmless but meaningless; leaving it alone is correct.
- `rust-j2k = "=X.Y.Z"` in the workspace `Cargo.toml` — an **external**
  dependency that happens to be pinned exactly, not one of ours. It moves only
  when that crate is upgraded, and when it does, the fuzz lockfiles have to
  move with it (see the row above; that skew was #398).

Promote the CHANGELOG in the same commit as the version bump, or before it.
The plan-coverage hook runs when the root `Cargo.toml` changes, and it refuses
a workspace version newer than the plan's baseline while CHANGELOG has no
`## [X.Y.Z]` section.

Promote the CHANGELOG: rename `## [Unreleased]` to `## [X.Y.Z] — YYYY-MM-DD`
(today's date), fix the link references at the bottom of the file, and review
entries one more time for accuracy. Both link edits are easy to forget — do
**both**:

- repoint `[Unreleased]` to compare from the version you're cutting:
  `compare/vX.Y.Z...HEAD`;
- add a new `[X.Y.Z]:` line for the released version:
  `compare/v{prev}...vX.Y.Z`.

A missing `[X.Y.Z]:` line renders the heading as a dead link, and leaving
`[Unreleased]` on the previous base makes its diff span two releases. The
`## [X.Y.Z]` section becomes the GitHub Release body verbatim (the publish
workflow extracts it by heading; see §3), so make sure it reads as user-facing
release notes. A release body must be under 125,000 characters; the workflow's
Release action cuts a longer one short without a warning. Check the
promoted section with:

```sh
python3 tools/release_notes.py --tag vX.Y.Z
```

It prints the section's length and fails if the section is missing, empty or
too long, or if `X.Y.Z` is not the workspace version.

Reconcile the README with what shipped: walk the entries you just promoted and
update any capability statement they contradict — the feature matrix, the
`GRIB2 …` / **Known limitations** bullets, the per-crate table, and the packing
tables. The README ships inside the `.vsix` and drives the Marketplace listing,
so a stale capability list goes out to users.

Re-record the browser bundle-size table in `crates/fieldglass-wasm/README.md`.
Between releases a PR re-records it only once CI reports drift above 1.0%, so
smaller changes add up over a cycle, and this is where they are written down.
Once the prep PR is open (below), open the *Bundle-size gate* step of its
`ci.yml` `wasm` job, and copy each build's measured `.wasm` and gzipped bytes
from the run summary into the table, with a paragraph above it saying what the
cycle added. Use CI's figures, not a local build's: CI builds on the toolchain
the release ships with. Push that as a commit on the prep PR; its next run
then reports 0.0%.

Run the local gates before pushing: both pre-commit stages.

```sh
pre-commit run --all-files
pre-commit run --hook-stage pre-push --all-files
```

The extension's Electron suite (`npm test` in `extension/`) is not part of the
local gate. It needs a display, and CI runs it on the PR. Each release run (§2's dry run and the tag) runs it
again on the release-built Linux module, on VS Code 1.85.0, the oldest version
the extension supports, and on the latest.

Open the prep PR against `master`:

```sh
gh pr create --base master --title "release: prep X.Y.Z"
```

CI must be green before moving on. Enqueue it with `gh pr merge N --merge`.
Once the merge queue merges it, record its merge commit SHA. That exact commit
is what you verify and tag below. `master` is a moving trunk, and the queue can
merge another PR seconds after this one, so everything from here on pins to
that SHA rather than to "master HEAD":

```sh
git fetch origin
RELEASE_SHA=$(gh pr view N --json mergeCommit --jq .mergeCommit.oid)   # the prep merge commit
```

Hold the merge queue from the moment you open the prep PR until the tag is
pushed. The *CHANGELOG entry for shipped changes* check runs only on a pull
request's own run, not in the merge group. A PR queued behind the prep PR
passed the check while `[Unreleased]` still existed, merges cleanly onto the promoted
CHANGELOG, and nothing checks it again, so its line lands under `## [X.Y.Z]`.
Holding the queue means enqueueing nothing else and taking out whatever is
already waiting. List the queue, then dequeue each entry (a PR still waiting on
its checks is only armed for auto-merge, so `gh pr merge N --disable-auto`
undoes that):

```sh
gh api graphql -f query='{repository(owner:"openfieldglass",name:"fieldglass"){mergeQueue(branch:"master"){entries(first:50){nodes{pullRequest{number}}}}}}'
gh api graphql -f query='mutation($id:ID!){dequeuePullRequest(input:{id:$id}){clientMutationId}}' -f id="$(gh pr view N --json id --jq .id)"
```

After the tag, merge `master` into each dequeued PR before you enqueue it
again. The push runs the changelog check again against the promoted CHANGELOG,
and a line that now sits under `## [X.Y.Z]` fails it. Move that line back under
`## [Unreleased]`.

The one PR you do enqueue during the hold is a fix to the release itself, found
after the prep PR merged. It goes in as a normal PR with its own `[Unreleased]`
entry, which the *CHANGELOG entry for shipped changes* check demands of any
change to a shipped file. The
promoted `## [X.Y.Z]` section does not have it, so open a second, CHANGELOG-only
PR that moves the entry from `[Unreleased]` into `[X.Y.Z]`. Merge them one at a
time. Then take `RELEASE_SHA` again from the second PR's merge commit, with the
`gh pr view` command above, because that commit is the one that holds both the
fix and the finished release notes. Rerun §2's dry run on it.

## 2 — Pre-deploy verification

Verify the prep merge commit (`$RELEASE_SHA`), not whatever has landed on
`master` since:

- [ ] **CI green on the prep merge** — `gh run list --branch master --limit 5` and confirm the run for `$RELEASE_SHA`. All of `ci.yml`, `coverage.yml`, `semgrep.yml`, `codeql.yml` and `perf.yml` should pass, and so should `fuzz.yml`, `aec-oracle.yml` and `verify.yml`. Those three run only when certain paths change, and the version bump touches the fuzz crates, `fieldglass-aec` and the verify lock, so the prep merge runs them too.
- [ ] **Release-workflow dry-run** — manually trigger `release.yml` against the prep merge commit. This builds the full six-target `.vsix` matrix without publishing (the publish job is gated on `refs/tags/v*`). A manual run takes a branch or tag name, not a SHA, so point a throwaway branch at the commit first; running it on `master` would build whatever has landed since prep:

  ```sh
  git push origin "$RELEASE_SHA:refs/heads/dry-run/vX.Y.Z"
  gh workflow run release.yml --ref dry-run/vX.Y.Z
  gh run list --workflow=release.yml --event workflow_dispatch --limit 3 --json databaseId,headBranch,headSha,status,conclusion
  ```

  The run's `headSha` must be `$RELEASE_SHA`. Delete the branch after the tag (`git push origin --delete dry-run/vX.Y.Z`).

  Wait for completion, about 10 minutes. The Electron suites take the longest, and the npm job starts only after every check above it is green. Every job below should be green. Every publishing job waits for the checks above the npm job, so on a tag a failure there stops the release before anything goes out. "Build native", "Package .vsix" and "Smoke test native" have six jobs each, with a target in parentheses: the Rust target (`x86_64-unknown-linux-gnu` and so on) for "Build native", and the `.vsix` target (`linux-x64` and so on) for the other two.

  - "Check the release pins" runs `tools/check_binaryen_pin.py`. It fails when `release.yml`'s `RUSTUP_TOOLCHAIN` is missing from the workflow-level `env:`, is not an exact version or differs from `ci.yml`'s, when a `toolchain:` input is anything but `${{ env.RUSTUP_TOOLCHAIN }}`, or there is none, and when the binaryen version or checksum differs between `ci.yml`, `perf.yml` and `release.yml`.
  - "Build native" for each target. Its "Check the pinned Rust is the one in use" and "Check the module was built by the pinned Rust" steps fail if the compiler is not the pinned one. The Linux builds also run "Check the glibc floor", which fails if the module asks for a glibc newer than 2.28, VS Code's own floor. The macOS builds run "Check the macOS floor", which fails if the module needs a newer macOS than VS Code 1.85 runs on: 10.15 for x86_64 and 11.0 for arm64.
  - "Package .vsix" for each target.
  - "Smoke test native" for each target, on a runner of that target's own architecture. It loads the module and decodes a sample of every format. The two Linux jobs also run "Load the packaged module on glibc 2.28", which loads the module from the `.vsix` in a Rocky Linux 8.10 container, whose glibc is 2.28.
  - "Smoke test the packaged extension (linux-x64, VS Code 1.85.0)" and "(linux-x64, VS Code stable)". Each opens and draws a file of every format from the unzipped linux-x64 `.vsix`, and the job fails if the checkout holds a native module of its own. 1.85.0 is the oldest VS Code the extension supports.
  - "Electron suite (VS Code 1.85.0)" and "(VS Code stable)" run the whole extension test suite against the release-built linux-x64 module.
  - "Check release notes": with no tag it checks the workspace version's CHANGELOG section, which must exist, and, if it has content, `## [Unreleased]`, against GitHub's 125,000-character limit. A bad section stops a tag before anything goes out.
  - "Check Marketplace token" runs `vsce verify-pat fieldglass` with the stored `VSCE_PAT`, which GitHub cannot show you, so this is where an expired token turns up.
  - "Publish @fieldglass/wasm to npm" does run, last, once every check above is green. It builds and checks the tarball, including "Check the module was built by the pinned Rust", and uploads it as an artifact. Only its tag check and publish steps are skipped. If any check above fails, this job shows as skipped too. The other two publishing jobs do not wait for it, so on a tag it is the one check here that cannot stop the Marketplace and crates.io publishes.

  - "Publish to Open VSX" runs only while the repository variable `OPENVSX_PUBLISH` is `true`; otherwise it shows as skipped. When it runs, it downloads the six `.vsix` files, checks there are six and fetches the pinned `ovsx`. Its tag check and publish steps wait for a tag. Nothing waits for it, so it cannot stop another channel.

  The "Publish to Marketplace + GitHub Release" and "Publish library crates to crates.io" jobs should appear with a dash (skipped). That's the gate working as designed.

- [ ] **Manual pass over what changed** — [RELEASE-TEST-PLAN.md](RELEASE-TEST-PLAN.md)
  is the per-cycle plan: it is rewritten each release to cover everything that
  landed since the last tag, grouped so each file is opened once. Work it top
  to bottom and record the outcome. The smoke test below is the floor — the
  minimum for a release whose diff is small — not a substitute for the plan
  when the cycle shipped user-facing features.

- [ ] **Probe parity** — `( ulimit -v 12000000; python3 -I tools/probe_parity_sweep.py samples samples/<version> )`
  exits 0, where `<version>` is this cycle's sample folder. It compares 200 seeded
  points per message or slice between the native module and eccodes or xarray, on
  the cell, the value and the mask, and takes about a quarter of an hour. Only the
  exceptions it lists by name (the MRMS -999 sentinel, eccodes' j-consecutive
  lookup) are acceptable; a FAILURES block is a decode or placement bug until it is
  shown to be the oracle's. It needs the pre-commit venv's `python3` and the built
  addon in `extension/bin/` ([RELEASE-TEST-PLAN.md](RELEASE-TEST-PLAN.md) section 0).

- [ ] **Manual smoke test of the dry-run `.vsix`** — download the linux-x64 package from the dry run above (`gh run download <run-id> -n vsix-linux-x64 -D ~/.fg-dry-vsix`) and install it into a user-data and extensions folder of its own ([RELEASE-TEST-PLAN.md](RELEASE-TEST-PLAN.md) section 0, "The dry-run `.vsix`"). Open one fixture from each format there and exercise the user-facing path. Don't use an F5 dev host: it runs every file in `extension/` with an addon built on this machine, and the package is what users install. The dry run's "Smoke test the packaged extension" jobs already open and draw one file per format from it, so this is the visual check on top:
  - GRIB1: render the temperature message in `crates/fieldglass-grib1/tests/fixtures/reduced_gg_n32_smooth.grib1`, which varies from 247.4 to 298.0 K (`reduced_gg_n32.grib1` beside it is one constant value, so it cannot show a difference between Nearest and Bilinear); toggle projection picker (Source / Equirectangular) and resampling (Nearest / Bilinear); confirm the canvas paints and the caption reads correctly on both picker positions.
  - GRIB2: open a simple-packed fixture (`crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2`); confirm message table populates and Render works.
  - NetCDF: open a classic `.nc` (`crates/fieldglass-netcdf/tests/fixtures/netcdf_classic_dummy.nc`); confirm the dataset-metadata view renders dimensions, attributes, and variables.
  - Zarr: *Fieldglass: Open Zarr Store…* on `crates/fieldglass-zarr/tests/fixtures/stores/cf_v2`; confirm a render panel opens and draws a variable.

  The integration tests cover the wire path, but a visual sanity check is the last guard against regressions that only manifest in the UI (CSS, picker wiring, colorbar).

- [ ] **npm trusted publisher, when one is due** — at the first release after
  `@fieldglass/wasm`'s bootstrap, create it now, no more than 2 days before the
  tag (§3 *npm*). At the bootstrap release itself, publish the package by hand
  from this dry run's artifact instead.

- [ ] **Marketplace screenshot fresh** — if the render UI changed materially, refresh `extension/media/screenshot.png`. The Marketplace page loads the README's image from `raw/HEAD/extension/media/screenshot.png` on `master` each time it is viewed, not the copy inside the `.vsix`, so the refresh is a normal PR to `master` and changes the listing as soon as it merges, even the current version's. Land it close to the tag, and before the post-release listing check (#860). The changelog check counts `extension/media/` as shipped, so a refresh after the prep merge needs an `[Unreleased]` entry and the CHANGELOG-only PR described in §1.

## 3 — Tag and publish

When the dry-run is green and the smoke test passes, tag the verified prep
merge commit — `$RELEASE_SHA`, not `master` HEAD. Pinning the SHA means a
feature or Dependabot PR that landed on `master` since prep can't slip into
this release; it simply rides the next one, and the tag reflects exactly what
you verified:

```sh
git tag -a vX.Y.Z "$RELEASE_SHA" -m "vX.Y.Z"
git push origin vX.Y.Z
```

The tag push triggers `release.yml`'s publish path:

- builds all six native targets
- packages six platform-specific `.vsix` files
- extracts and checks this version's release notes (the *Check release notes*
  job); every publish below waits for it
- checks that the stored Marketplace token can still publish (the *Check
  Marketplace token* job); every publish below waits for it too
- publishes to the VS Code Marketplace
- publishes the nine library crates to crates.io, on a **stable tag only** (see
  below)
- publishes the six `.vsix` files to Open VSX, tag-only and only while
  `OPENVSX_PUBLISH` is `true` (see below)
- publishes `@fieldglass/wasm` to npm, also tag-only (see below)
- creates the GitHub Release with the `.vsix` files attached and the release
  notes taken from this version's `## [X.Y.Z]` section of CHANGELOG.md (the
  *Check release notes* job pulls that section by heading — not GitHub's
  auto-generated commit list)

### crates.io

The nine library crates publish to crates.io from the `publish-crates` job, in
dependency order: `fieldglass-aec`, `fieldglass-core`, `-geotiff`, `-bufr`, `-grib1`,
`-grib2`, `-netcdf`, `-zarr`, `-fetchplan`, and the `fieldglass` umbrella last.
`fieldglass-napi` and `fieldglass-wasm` do not: each carries `publish = false`,
since each is a host binding, not a library anyone should depend on (the browser
build reaches users through npm instead; see below).

**Every tag publishes.** A `workflow_dispatch` dry run has no tag, so it skips
this job — the dry run remains free of side effects.

**Every stable release publishes all nine crates, whether or not they changed.**
Each crate pins the workspace crates it takes with `=` (the format crates,
`-geotiff` among them, pin core, `-grib2` and `-netcdf` also pin `fieldglass-aec`, `-fetchplan` pins
`-zarr`, and `fieldglass` pins them all), so their manifests change with every
version bump by construction. That lockstep is deliberate while the API is
pre-1.0; it is not worth the bookkeeping to publish them independently.

**Auth is Trusted Publishing** (OIDC): the job exchanges a GitHub identity token
for a short-lived registry token, so there is no long-lived crates.io secret in
the repo's settings.

**Re-running a failed release is safe.** `cargo publish` errors if a version is
already on crates.io, so the job checks the sparse index first and skips any
crate whose version is already out. A run that died halfway through can simply be
re-run from the Actions UI.

#### First publish: a one-time manual bootstrap

crates.io only lets you configure Trusted Publishing for a crate **that already
exists**, so the very first publish of each crate cannot come from the workflow.
Once, from a maintainer machine, with a scoped API token:

```sh
# Core first: the format crates pin it with `=` and cannot even be packaged
# until it is in the index.
cargo publish -p fieldglass-core
cargo publish -p fieldglass-grib1
cargo publish -p fieldglass-grib2
cargo publish -p fieldglass-netcdf
```

Then, on crates.io, add a Trusted Publishing entry for **each of the four
crates**: repository `openfieldglass/fieldglass`, workflow `release.yml`, environment `crates-io`. After
that the workflow takes over and the token can be revoked.

Until that bootstrap happens, a stable tag's `publish-crates` job will fail on
the first `cargo publish` — nothing else in the release is affected, since the
Marketplace publish and the GitHub Release are separate jobs.

**`fieldglass-aec` needs the same bootstrap once** (ADR-0012 decision 10). The
four crates above were bootstrapped at 0.3.0. `fieldglass-aec` joined the loop
with #762, so at the first stable tag after that merge, before or after the
workflow first fails on it:

```sh
cargo publish -p fieldglass-aec     # with a scoped API token
```

then add its Trusted Publishing entry (repository `openfieldglass/fieldglass`,
workflow `release.yml`, environment `crates-io`) and re-run the `publish-crates` job. It is first in the
loop, so a missed bootstrap fails the job before any other crate goes out, and
the re-run skips whatever is already published.

**`fieldglass-zarr`, `fieldglass-fetchplan` and `fieldglass` need it once too**
(#851). They joined the end of the loop at 0.6.0, in that order. Each pins the
ones before it with `=`, so publish them in that order, once the crates
ahead of them in the loop are on the index at the same version:

```sh
cargo publish -p fieldglass-zarr        # API token with the publish-new scope
cargo publish -p fieldglass-fetchplan
cargo publish -p fieldglass
```

then add a Trusted Publishing entry for each, as above. The simplest order was
to let the tag's `publish-crates` job publish the crates ahead of them and fail on
`fieldglass-zarr`, run the three commands from a clean checkout of the tag, add the
entries, and re-run the job, which then skipped them all. Unlike `fieldglass-aec`,
a missed bootstrap here fails the job *after* those crates are out, so the
failure is partial; the re-run is still safe.

At 0.6.0 this falls in the same release as `fieldglass-aec`'s first publish
(#861), so expect two stops: the first run fails on `fieldglass-aec` before
anything goes out; after its bootstrap the re-run publishes the next four and
fails on `fieldglass-zarr`; after the three commands above a final re-run skips
all eight. `fieldglass-aec` pins nothing, so it can also be published by hand
before the tag, which saves the first stop.

**`fieldglass-geotiff` needs it once, at 0.7.0** (#1980). It joins the loop
right after `fieldglass-core`, which it pins with `=`, so it can be published
only once core 0.7.0 is on the index. At the 0.7.0 tag the `publish-crates`
job publishes `fieldglass-aec` and `fieldglass-core` and fails on
`fieldglass-geotiff`. From a clean checkout of the tag:

```sh
cargo publish -p fieldglass-geotiff     # API token with the publish-new scope
```

then add its Trusted Publishing entry (repository `openfieldglass/fieldglass`,
workflow `release.yml`, environment `crates-io`) before re-running the job, which skips the three
crates already out and publishes the rest. A missed bootstrap fails the job
after aec and core are out, so the failure is partial; the re-run is safe.

**`fieldglass-bufr` needs it once, at 0.7.0** (#1997). It joins the loop right
after `fieldglass-geotiff`, since it pins only `fieldglass-core`, and the
umbrella's `bufr` feature depends on it. Publish it by hand once
`fieldglass-core` 0.7.0 is on the index:

```sh
cargo publish -p fieldglass-bufr        # API token with the publish-new scope
```

then add its Trusted Publishing entry as above (repository
`openfieldglass/fieldglass`, workflow `release.yml`, environment `crates-io`)
before re-running the job. A missed bootstrap fails the job after aec, core and
geotiff are out, and a re-run skips those.

To check all nine package and build before a release, without uploading
anything, run `cargo publish --workspace --dry-run`. Cargo packages every
publishable member and verifies each against the others' packages rather than
crates.io, so it works before a new crate exists there. Run it
on the prep branch after the version bump, when the new version is not on
crates.io yet; that is the case it was checked on (#851).

That check builds only each library. A published crate's tests also have to
build from the `.crate`, which carries only the files under its own directory:
not another crate's fixtures, not its `fuzz/` directory (a separate package),
and no path-only dev-dependency, which cargo strips. So a test reads only files
inside its own crate, and a fixture another crate also needs is copied, not
reached for (#926). `fieldglass` is the exception: its integration tests need
the whole repository and are left out of its package by `exclude`.

The `packaged-crate-tests` job in `ci.yml` checks this on every pull request. It
runs `tools/check_packaged_crate_tests.py`, which packages the publishable
crates, unpacks each outside the repository, points every sibling at its
unpacked copy (so it never tests against a version on crates.io), and runs
`cargo test` there. Run the same script locally with `--allow-dirty` to
reproduce a failure. A crate that enables a feature for its own tests through a
dev-dependency on itself (`fieldglass-core`'s `testing`, the umbrella's `schema`)
loses that line in the package, so the script runs it a second time with those
features on. Nothing extra is needed before a release.

### Open VSX

The `publish-openvsx` job ("Publish to Open VSX") sends the same six `.vsix`
files to Open VSX, the registry VSCodium and other VS Code forks install from.
It waits for the same checks as the Marketplace job, and nothing waits for it,
so a failure here holds back no other channel. It runs only while the
repository variable `OPENVSX_PUBLISH` is `true`.

**Auth is Trusted Publishing.** The job runs in the `open-vsx` environment,
which deploys from `v*` tags only, and `ovsx` trades its identity token for an
Open VSX token that lasts a few minutes. No Open VSX token is stored in the
repo. Trusted publishing cannot create an extension, so the first version
goes up by hand (#2163).

**Re-running a failed release is safe.** The job publishes with
`ovsx publish --skip-duplicate`, which skips a `.vsix` when Open VSX answers
that its version and platform are already published, so a re-run uploads only
what is missing. It does not skip a version Open VSX has received but not yet
activated. That upload fails until the listing shows the version; re-run then.

**A new namespace has to be verified.** Open VSX treats a namespace with no
owner as unverified. An extension that matches one on the VS Code Marketplace,
published by someone without owner rights to the namespace, is held as "under
review" and stays hidden until ownership is verified. The Eclipse Foundation
grants ownership after an issue claiming the namespace on
`EclipseFdn/open-vsx.org`. The `fieldglass` namespace is verified, so this
matters only if the extension moves to a new one.

**A removed version cannot be published again.** Removing a version from Open VSX
(`ovsx unpublish`) is irreversible, and the number stays reserved: only an Open
VSX administrator can purge it. A bad upload therefore means a new version. The
job's "Check the tag matches the packaged version" step refuses to publish a
package whose version differs from the tag, for this reason.

### npm

`@fieldglass/wasm` is the browser build, published from the `publish-wasm-npm`
job. It is one package with two entries, the default one and
`@fieldglass/wasm/full` (the module built with `fetchplan,zarr,bufr`, in the
package's `full/` directory, #1158), each built with `wasm-bindgen --target web`
and `wasm-opt -Oz`; `crates/fieldglass-wasm/pack.sh` assembles both and
`npm pack`s them, and the file list it prints names both. The
Node addon (`fieldglass-napi`) has nothing to do with it and takes no wasm
dependency.

**The version is never typed.** `pack.sh` reads it from the workspace
`Cargo.toml`, and the job then checks it against the tag. The committed
`crates/fieldglass-wasm/npm/package.json` carries a `0.0.0` placeholder, which
`pack.sh` refuses to publish — so there is no second place to bump at release
time. It is not in the version table in §1 for that reason.

**Every tag publishes (except the bootstrap release, below); a
`workflow_dispatch` dry run builds the tarball and does not publish it.** The
dry run still runs the full package check — it installs the tarball into a
throwaway project and decodes a GRIB2 and a NetCDF fixture through it, and
plans a fetch and opens a Zarr store through the full entry — and
uploads the `.tgz` as a run artifact. Every pull request runs
that same check in `ci.yml`, so a broken package fails long before a tag.

**Auth is Trusted Publishing** (OIDC), the same pattern as crates.io: the job
holds `id-token: write`, npm exchanges the identity token for a short-lived one,
and no npm secret is stored in the repo. npm generates the provenance
attestation automatically from that token — `--provenance` is neither passed nor
needed. This requires **npm 11.5.1 or later**, which is newer than the npm that
ships with Node 22, so the job upgrades npm explicitly before publishing.

**Re-running a failed release is safe.** The job asks `npm view` whether the
version is already published and skips if it is.

#### First publish: a one-time manual bootstrap

npm only lets you add a trusted publisher to a package **that already exists**
("Package must exist", in the [`npm trust`
reference](https://docs.npmjs.com/cli/v11/commands/npm-trust)), so the first
publish of `@fieldglass/wasm` cannot come from the workflow. It is the real
release, published by hand from the tarball the workflow built and the dry run
checked. There is no placeholder version (#853).

At the first release that ships the package (0.6.0):

1. **Account.** Turn on two-factor authentication on the npm account (avatar →
   *Account* → *Two-Factor Authentication*). npm requires it to publish and to
   manage trusted publishers.
2. **Scope.** Create the free npm organization `fieldglass` (avatar → *Add
   Organization*, the unlimited-public-packages plan), which is the
   `@fieldglass` scope. If the name is taken, stop: the package has to be
   renamed in `crates/fieldglass-wasm/npm/package.json`, the READMEs,
   `release.yml`, this file and the CHANGELOG before it can ship.
3. **Publish**, once every §2 item has passed and immediately before pushing
   the tag. A published npm version cannot be replaced, so a smoke-test failure
   found after this step would leave npm's `X.Y.Z` different from every other
   channel's. Take the tarball from §2's dry run, and check that the run built
   `$RELEASE_SHA`. `pack.sh` took the version from `Cargo.toml`, so it is
   already `X.Y.Z`, and `package.json` marks it public:

   First find the run and check its commit. Go on only if this prints `same
   commit`:

   ```sh
   gh run list --workflow=release.yml --event workflow_dispatch --limit 3 --json databaseId,headBranch,headSha,conclusion
   [ "$(gh run view <dry-run id> --json headSha -q .headSha)" = "$RELEASE_SHA" ] && echo "same commit"
   ```

   Then download, log in, and publish, one command at a time (`npm login` and
   `npm publish` both prompt):

   ```sh
   gh run download <dry-run id> -n fieldglass-wasm-npm -D /tmp/fieldglass-npm
   npm login                                                   # the account that owns the fieldglass org
   npm whoami
   npm publish /tmp/fieldglass-npm/fieldglass-wasm-X.Y.Z.tgz   # asks for the 2FA code
   npm view @fieldglass/wasm version                           # X.Y.Z
   ```

4. **Tag** as usual. The tag's `publish-wasm-npm` job finds `X.Y.Z` with
   `npm view` and skips the publish, so it needs no trusted publisher yet.

This first version has no npm provenance attestation, because it was not
published from a workflow. Every later one does.

**The trusted publisher is created just before the next release, not now.** A
new trusted-publisher configuration expires if it has not published within
**2 days** ([npm docs](https://docs.npmjs.com/trusted-publishers)), so one made
right after the bootstrap would be dead by the next tag. At the next release,
no more than 2 days before pushing the tag, open the package on npmjs.com →
*Settings* → *Trusted publishing* → *GitHub Actions*, and enter:

- organization `openfieldglass`, repository `fieldglass`;
- workflow filename `release.yml`;
- environment `npm` (only the `publish-wasm-npm` job declares it, and it
  deploys from `v*` tags only);
- **allow `npm publish`**. Configurations created after 2026-09-03 allow only
  `npm stage publish` unless this is ticked. A staged version is not public
  until a maintainer approves it, so the job would succeed with nothing
  installable, and its `npm view` re-run guard cannot rely on seeing it.

npm does not check the configuration when you save it, so a typo shows up only
as an authentication error at publish time. If the tag's run is more than
2 days away after all, delete the configuration and create it again later; an
expired one cannot be edited.

Watch the run:

```sh
gh run list --workflow=release.yml --limit 1
gh run watch
```

## 4 — Post-release verification

- [ ] **GitHub Release created** at `https://github.com/openfieldglass/fieldglass/releases/tag/vX.Y.Z` with six `.vsix` attachments.
- [ ] **CHANGELOG link refs resolve** — `[X.Y.Z]: …/compare/v{prev}...vX.Y.Z` should be live now that the tag exists.
- [ ] **crates.io shows the new version** for all nine library crates — `cargo info fieldglass-core` should report `X.Y.Z`, and likewise for `-grib1`, `-grib2`, `-netcdf`, `fieldglass-aec`, `fieldglass-geotiff`, `fieldglass-zarr`, `fieldglass-fetchplan` and `fieldglass`. `cargo info fieldglass-geotiff` is the one that catches a missed first publish at 0.7.0 (see *crates.io → First publish* above).
- [ ] **docs.rs built every crate** — docs.rs builds each crate on nightly shortly after the publish, so a new rustdoc lint can fail a build that passed here. For each of the nine crates, `curl -s https://docs.rs/crate/<crate>/X.Y.Z/status.json` should print `"doc_status":true`. A 404 page means the build is still queued, so check again in a few minutes. On `"doc_status":false`, read the build log at `https://docs.rs/crate/<crate>/X.Y.Z/builds`. If the failure was docs.rs's own (a timeout, a network error), ask for a rebuild in an issue on `rust-lang/docs.rs`. If the crate caused it (a lint, a feature that does not build on nightly), fix it and ship a patch, because a published `.crate` cannot be changed.
- [ ] **Open VSX shows the new version**, when `OPENVSX_PUBLISH` is `true` — `curl -s https://open-vsx.org/api/fieldglass/fieldglass/latest | jq -r .version` should print `X.Y.Z`. A version Open VSX has received but not activated yet does not show; check again in a few minutes before re-running the job.
- [ ] **npm shows the new version** — `npm view @fieldglass/wasm version` should report `X.Y.Z`. If the trusted publisher is configured for staged publishing, the version sits unapproved until a maintainer approves it from the Versions tab, and `npm view` will not report it until then.
- [ ] **Marketplace listing updated** at `https://marketplace.visualstudio.com/items?itemName=fieldglass.fieldglass` — the new version number, screenshot, and README all reflect what shipped.
- [ ] **Install from Marketplace and round-trip** a real file from each format in a clean VS Code install. The full chain — Marketplace → `.vsix` selection by platform → activation → file open → render — is something only a real install can validate.
- [ ] **Reset the manual test plan** — [RELEASE-TEST-PLAN.md](RELEASE-TEST-PLAN.md)
  describes the cycle that just shipped, so it is stale the moment the tag
  lands. Rewrite it against the new baseline as the next cycle's features
  merge, rather than leaving the previous release's plan in place to be
  mistaken for current. Move its `**Baseline:` line to the new tag only after
  the tag exists: the plan-coverage hook reads that line to decide which
  CHANGELOG sections are still unreleased.
- [ ] **Reset the public API check** — `tools/semver-release-type` holds the bump the next release will be (`patch`, `minor` or `major`) for the *Public API* CI job. It must read `patch` again after this release, so the next cycle starts strict. Change it to `minor` only in the first PR of a minor cycle, the one that deliberately breaks something. Raising the setting (to `minor`) needs the `breaking` label on the PR or the job fails; resetting it to `patch` does not. Any PR that changes the file, in either direction, also needs the `semver-change` label, or the *Semver guard* workflow fails it. A `minor` left in place with no break behind it quietly allows the next one.
- [ ] **Remove `tools/semver-baseline` if this release used one** — it is only for the patch that fixes a shipped break (see *Breaking changes*). Once this tag exists the job can measure against it again, so delete the file in a PR to `master`. That PR touches a guarded file, so it needs the `semver-change` label.
- [ ] **Linked issues already closed** — issues with `Closes #N` in their PR auto-closed when that PR merged to `master`, so this needs no action in the normal case. Just spot-check the CHANGELOG's `Closes #N` references are in fact closed; a still-open one means its PR didn't carry the keyword.

## Breaking changes

A patch never breaks the public API, and a promise in a doc comment counts as
API. The policy, and how to tell a promise from an explanation, is
[ADR-0018](docs/decisions/0018-promises-are-api-explanations-are-not.md).
A break caught on master before the tag is made compatible or reverted there
(see *The Public API job fails* below). These steps are for a break found
after it shipped.

1. **Ship a compatible patch first.** Restore the promise, and put the new
   behavior in a new function, field or type. Deprecating the old item is
   fine. If that can't be done, revert the change. Land it on `master` like any
   other PR, then cut the patch as usual from §1.

   *Public API vs last tag* measures against the latest tag, which is now the
   broken release. Restoring a doc promise, or a fix that only adds API,
   passes as usual. The PR fails only when undoing the break is itself a break
   against the broken tag, such as removing an enum variant the broken release
   added. Only then, and only for that one release, a one-line
   `tools/semver-baseline` file names the last good tag (one `vX.Y.Z` line;
   `#` lines are comments), and the job measures against it and prints the
   baseline it used. A file that names anything else fails the job. The owner
   adds it, and the PR that adds it needs the `semver-change` label. Remove
   the file after the new tag exists (§4), not in the prep PR: until then the
   latest tag is still the broken one. The check stays required; don't merge
   past it by hand.
2. **Say what broke in its CHANGELOG entry.** Name the version that broke and
   what it broke, for example "X.Y.Z changed when `forecast_hours` returns
   `None`; this restores the earlier behavior."
3. **Only then mark the broken version.** A yank or a deprecation with no
   compatible version to move to strands users.
   - crates.io: `cargo yank <crate> --version X.Y.Z` for each crate whose API
     broke, and for each workspace crate that depends on one of those,
     directly or through another, with `=`, since it no longer resolves for a
     new lockfile either. Yanking deletes nothing; existing lockfiles keep
     building.
   - npm: `npm deprecate @fieldglass/wasm@X.Y.Z "<what broke>; use X.Y.Z+1"`.
   - The extension needs no step. The compatible patch is the fix, and VS Code
     updates to it by default.
4. **Redo the change in the next minor.** File it with the `breaking` label in
   the minor milestone.

## When things break

- **Dry-run native build fails on one target** — usually a toolchain drift (windows-arm64 has been the recurring culprit). Fix in a normal feature PR to `master`, re-prep so the fix is in the tagged commit, rerun the dry-run; do not tag until it's green.
- **The *Public API* job fails** — a pull request changed a `pub` item in a published crate in a way a downstream crate can notice, measured against the latest `v*` tag, or against the tag named in `tools/semver-baseline` when that file exists. The job log prints which baseline it used. The job runs `cargo semver-checks` twice, with default features and with all features, so one break can show in both runs. Read the log for `--- failure <lint>:` blocks; each has a `Failed in:` list naming the items and their file and line, and every item on it needs a fix. The job passes cargo-semver-checks the setting one step up while the workspace is 0.x (`patch` becomes `--release-type minor`, `minor` becomes `major`), because cargo treats a 0.x minor bump as the breaking one; from 1.0 it passes the setting unchanged. To reproduce locally, install the tool and toolchain versions pinned in `.github/workflows/semver.yml` and run `cargo semver-checks --workspace --baseline-rev "$(python3 -I tools/semver_ci.py baseline)" --release-type minor --all-features` (use `major` if the setting is `minor`). The script prints the same baseline the job uses: the tag in `tools/semver-baseline` when that file exists, otherwise the latest `vX.Y.Z` tag. The job also passes `--package` for every crate the base branch publishes (`python3 -I tools/semver_ci.py packages <base sha>` prints them). It fails a PR that sets one of those crates to `publish = false`, drops or renames one, takes away its library target, adds `cargo-semver-checks` metadata to any manifest, or makes a `Cargo.toml` a symlink. The job has no exception clause, and it is a required check on `master`. Restore the old behavior and put the new behavior in a new item, or revert the change and re-file it for the next minor milestone. Don't edit `tools/semver-release-type` to get past it; a PR that raises it must carry the `breaking` label. The *Semver guard* workflow fails a PR that touches that file, `tools/semver-baseline`, `tools/semver_ci.py`, `semver.yml` or `semver-guard.yml`, or that has more files than the GitHub API lists, unless it carries the `semver-change` label. The guard also fails a PR whose workflow files give a job the name of a required check (*Public API vs last tag* or *Semver files need the semver-change label*) anywhere but the one job that owns it. A name built from a `${{ }}` expression counts when it could turn into one of those. It also fails a workflow file that is a symlink or is not a regular file in the PR's head commit, or that the guard can't confirm is one, and any workflow change when the runner has no PyYAML. Every workflow job runs on a named runner image, never a `-latest` label. All of them run on `ubuntu-24.04`, the guard and the *semver_ci.py self-test* included, except the release workflow's "Build native" and "Smoke test native" jobs. Both also use `windows-2025-vs2026` and `macos-26`, and "Smoke test native" also uses `ubuntu-24.04-arm`, `windows-11-arm` and `macos-15-intel` (#1868, #1877). So a new runner image can't change results or drop PyYAML unnoticed. The move to a newer Linux image is deliberate (planned for 0.7.0, #1838) and changes all the `ubuntu-24.04` jobs together, after checking that the image has PyYAML. The label never clears a clash the guard can see. It does clear a workflow file the guard can't read, and a clash in such a file, or past a file list the API cut short, is one the guard can't see. The guard can't stop a workflow on a pushed branch from posting a required check's name itself, because GitHub matches a required check by its name, not by the workflow that posts it. Only someone who can push to this repository can do that: the default workflow token is read-only, and no workflow asks for `checks: write` or `statuses: write`. Look closely at a PR that adds either permission. The policy is [ADR-0018](docs/decisions/0018-promises-are-api-explanations-are-not.md) (#1682). The job can't see a changed doc-comment promise or a serialized format, so review still asks about those.
- **A dry-run job fails on a download or network error** — re-run the failed jobs first (`gh run rerun <run-id> --failed`). Re-prep only when a check itself failed.
- **"Check the glibc floor" fails** — the Linux module needs a glibc newer than 2.28, and the error names each version and the symbols that need it. The Linux builds link against the old glibc of napi-rs's cross toolchain only while `--use-napi-cross` is passed and no `CARGO_TARGET_*_LINKER` is set for the target, so check the build step first. Fix in a normal PR to `master`, re-prep so the fix is in the tagged commit, and rerun the dry run. If instead "Load the packaged module on glibc 2.28" fails, the log shows the loader's error from inside the Rocky Linux 8.10 container, with every symbol resolved at load time. Fix that the same way.
- **"Check the macOS floor" fails** — the macOS module records an oldest supported macOS newer than 10.15 (x86_64) or 11.0 (arm64), the macOS VS Code 1.85 runs on. The error names the file and both versions. It moves when a Rust bump changes the default deployment target, or when the build sets `MACOSX_DEPLOYMENT_TARGET`, so look at those first. It also fails when it cannot read a version from the file (no version command, another platform, or a file it cannot parse); the error says which. Fix in a normal PR, re-prep and rerun the dry run.
- **A pinned-Rust check fails** — "Check the release pins", "Check the pinned Rust is the one in use" and "Check the module was built by the pinned Rust" (in "Build native" and in "Publish @fieldglass/wasm to npm") all say that some job would build or did build with a compiler other than `RUSTUP_TOOLCHAIN` in `release.yml`'s workflow-level `env:`. The error names what it found: a version, a `toolchain:` value or, for the "Build native" module check, the rustc commit. A binaryen mismatch between `ci.yml`, `perf.yml` and `release.yml` also fails "Check the release pins" and names the files. The usual cause is a "Set up Rust" step with its own `toolchain:` value, or a pin bump that did not reach `ci.yml`'s wasm job; `tools/check_binaryen_pin.py` says which. Fix in a normal PR, re-prep and rerun the dry run.
- **A smoke test fails** — "Smoke test native" names the target and the check that failed: the module's file name, or a sample of one format that did not load or decoded to the wrong value. A Windows or macOS failure here can be a real defect in code that CI does not run on that platform. "Smoke test the packaged extension" and "Electron suite" open the extension in VS Code under xvfb; their logs show which test failed and on which VS Code version. A failure only on 1.85.0 means the extension or its tests use something VS Code 1.85 lacks: an API, a Node 18 feature or a newer Chromium layout (as #1428 found). The 1.85.0 runs use mocha 11 (the "Use mocha 11 on VS Code 1.85" step), because mocha 12 needs a newer Node than VS Code 1.85 runs extensions on. Fix in a normal PR, re-prep and rerun the dry run.
- **The *npm API and extension contributions vs last tag* job fails** — a pull request removed or narrowed something, or let a returned value become empty (a field that may now be `null`, or a required key made optional), in `crates/fieldglass/schema/api.schema.json` (the types `@fieldglass/wasm` declares), or removed a setting, command id, custom editor or language from `extension/package.json`, compared with the same baseline the *Public API* job prints. Each `::error::` line names the type and field, or the id. Input types are the ones `SENT` in `crates/fieldglass/tests/api_rules.rs` reaches, and the ones the browser host takes as arguments (`unchecked_param_type`, `unchecked_optional_param_type`). A type the host returns and takes back, such as `MessageInfo`, may gain a key only as optional, marked with `x-fieldglass-added-in`. When `tools/semver-release-type` lets the next release break, the job prints the breaks as warnings and passes. To reproduce: `python3 -I tools/check_release_api.py --baseline "$(python3 -I tools/semver_ci.py baseline)"`. It has no exception list. Restore the old shape and add the new one beside it, or move the change to the next minor milestone.
- **Release-notes check fails on the tag** — nothing has been published: every publishing job waits for this check. The error says whether the `## [X.Y.Z]` section is missing, empty, 125,000 characters or longer, or for a version other than the workspace's. A re-run cannot help, because the tag still points at the same CHANGELOG. Fix the section in a PR; then, since no channel has the version yet, delete the tag (`git push origin --delete vX.Y.Z` and `git tag -d vX.Y.Z`; the `release-tags` ruleset blocks deleting `v*` tags, and a repository admin can bypass it) and tag the new merge commit once its dry run passes. A dry run (§2) runs the same check, so this should not reach a tag.
- **Check Marketplace token fails** — `VSCE_PAT` has expired or lost its rights. Nothing has been published, since every publishing job waits for this check. Create a new Azure DevOps token for the account that owns the `fieldglass` publisher (organization *All accessible organizations*, scope *Marketplace: Manage*), check it locally with `npx @vscode/vsce@4.0.0 verify-pat fieldglass`, store it with `gh secret set VSCE_PAT --repo openfieldglass/fieldglass`, and re-run the failed jobs.
- **Tag pushed but the Marketplace publish or the GitHub Release fails** — re-run the failed job from the Actions UI. `vsce publish --skip-duplicate` skips each `.vsix` whose version and platform are already on the Marketplace, so a re-run publishes only what is missing and then creates the Release. Creating the Release again updates it and replaces its assets rather than failing.
- **Open VSX publish fails** — re-run the failed job: `--skip-duplicate` skips each `.vsix` already published, so only the missing ones go up. If the log says a version "currently isn't active", Open VSX has the upload but has not finished storing and scanning it; wait for the listing to show it, then re-run. If the upload succeeds but the version stays hidden for longer than that, it may be held for review because the namespace is unverified (§3 *Open VSX*). A version removed from Open VSX cannot be uploaded again, so a bad upload ships as the next patch.
- **crates.io publish fails partway** — say core went out and `-grib1` failed. Re-run the job: it checks the index and skips what is already published, so it picks up where it stopped. A version that went out *wrongly* cannot be replaced, only yanked (`cargo yank <crate> --version X.Y.Z`), and yanking does not free the version number — the fix ships as the next patch.
- **npm publish fails with an authentication error** — the trusted publisher for `@fieldglass/wasm` is missing, expired (it must publish within 2 days of being created), or configured for a different workflow file. The tarball is still attached to the run as an artifact, so a maintainer can publish it by hand if the release cannot wait; create a fresh configuration before the next tag.
- **npm publish succeeds but `npm i @fieldglass/wasm` cannot find the version** — the trusted publisher was created without *allow `npm publish`*, so the version landed staged. Approve it from the package's Versions tab on npmjs.com, then recreate the configuration with direct publishing allowed. Don't re-run the job before approving: `npm view` cannot see an unapproved version, so the re-run tries to publish it again and fails.
- **crates.io publish fails on the very first stable release** — most likely the Trusted Publishing bootstrap above hasn't been done. The rest of the release (Marketplace, GitHub Release) is unaffected; do the manual bootstrap and re-run the job.
- **A regression slips past CI** — if it's caught after publish but before users adopt, the cleanest fix is a hotfix release (`vX.Y.Z+1`): land the fix on `master` like any other PR, run a fresh prep PR, and tag the new merge commit. Don't retag.
- **Wanting a soak build before a stable one** — there is no pre-release channel any more, so this is a manual step: publish one version with `vsce publish --pre-release` (the flag is per-publish, not a property of the version), let it soak, then publish the *next* version without it. A version number can only be published once, so the promoted build needs its own number. For a one-off, handing out the `.vsix` from the release workflow's artifacts is usually simpler.

## What lives where

| Layer | Doc |
|---|---|
| Branch model + PR rules | [CONTRIBUTING.md](CONTRIBUTING.md) |
| What's shipping in each version | [CHANGELOG.md](CHANGELOG.md) |
| Release procedure (this doc) | RELEASING.md |
| Build/publish automation | [`.github/workflows/release.yml`](.github/workflows/release.yml) |
| Security disclosure | [SECURITY.md](SECURITY.md) |

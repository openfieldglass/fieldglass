# Project conventions

Committed so they reach every session — local, Claude Code on the web, the
GitHub Action, and routines. (User-scoped `~/.claude` memory does **not** carry
over to those, so anything an automated session must follow belongs here.)

Keep this file free of personal data: no names, email addresses, or machine
paths.

## Branching & pull requests
- Trunk-based. Branch off `master` and open PRs against it
  (`gh pr create --base master`). A release is the tagged SHA of the prep merge.
- Cloud / routine sessions may only push to the working branch (or a
  `claude/`-prefixed one); that is compatible with the above.
- Put `Closes #N` in the PR body so merging auto-closes the issue. Don't close
  issues by hand.
- A worker never adds the `no-changelog` label to its own PR. The coordinator
  adds it only to a diff that changes only tests, doc comments or formatting,
  and says so in the PR.
- Don't run `gh issue create` without explicit per-issue approval — draft the
  title and body inline for review first.
- Master merges through GitHub's merge queue. Enqueue a reviewed PR with
  `gh pr merge N --merge`: gh adds it to the queue once its required checks
  pass, and arms auto-merge until then. The queue merges it onto master and
  every PR ahead of it and runs the required checks on that commit, so two PRs
  that each pass alone can't merge into a red master. Don't merge master into a
  branch just to bring it up to date, and don't bypass the queue with
  `--admin`. A PR the queue drops goes back to its author to merge master, fix
  and enqueue again. Low-risk Dependabot PRs are approved by a workflow but
  enqueued by hand, because a queue entry that GITHUB_TOKEN makes starts no
  checks. This replaces the manual re-merge rule from #819 (owner decision on
  #2077, 2026-12-15).

## Owner-dependent issues
Two labels mark issues that cannot be finished by a worker alone.
- `needs-decision`: a choice is open. No one starts until the owner answers in
  an issue comment, then the label is removed. Agents do not take these.
- `needs-judgement`: buildable now, but the owner judges the result after.
  Build everything checkable and attach the evidence (renders, measured
  numbers, before/after). The PR says `Part of #N`, never a closing keyword.
  The issue's last acceptance item is "Owner has judged X", and only the owner
  closes it.
- `deferred` means parked pending user demand. It is not a question.
- A `question(...)` title prefix is an investigation a worker can answer, not a
  question for the owner.
- Owner-only actions (credentials, tagging, publishing) take neither label.
  They live in the release milestone with a `release(...)` title prefix.

## Commits
- Conventional Commits: `feat:`, `fix:`, `docs:`, `chore:`, `ci:`, etc.
- Never write personal data (emails, names, private paths) into tracked files;
  use the repo's configured noreply git identity.

## Versioning
- One workspace version, bumped in lockstep, with `=` pins between the
  workspace crates. The set on crates.io is exactly the set the test suite
  ran; cargo never resolves a combination that was not tested. Publishing an
  unchanged crate is free, so a crate gets a new number even when nothing in
  it changed.
- Revisit at 1.0, or earlier if `core` stabilizes while the storage-convention
  crates (`fetchplan`, `zarr`) still track moving specs, or if a crate gains
  consumers that do not take the rest. Then per-crate versions with
  `release-plz` or `cargo-release`; not before.

### Breaking changes (ADR-0018)
- A patch never breaks the public API. That is every `pub` item in a published
  crate under every feature, `conformance` included, and every **promise** in
  a doc comment: a return contract, the `None` or error conditions, "only X
  lands here", a format documented as stable. An **explanation** of current
  behavior is not API and may be updated to match the code; in a crate
  README, draft the change for the owner. The test: would a
  reasonable caller write code that depends on this sentence?
- A documented rendering of human-readable text (error and refusal messages,
  display labels) is an explanation unless the doc says callers may parse it.
  A field doc that names a fallback value a caller can detect is a promise:
  v0.6.0 `MessageInfo.originating_centre` "or `Centre <n>` when the table has
  no entry" (#1700). A doc that calls its text worded for a refusal, or
  display wording, is an explanation (`ZarrStore::unfetched_for`).
- A validator such as `verify_message` may start refusing, in a patch, input
  that is wrong per the formats it checks, never input that is correct. Its
  CHANGELOG entry says what it now refuses (owner decision, 2026-11-04). The
  case: an ECMWF record whose `type` disagrees with the product template, and
  a wgrib2 `ENS=+n` line on another center's ensemble member whose type is
  coded missing (255), which 0.6.0 did not compare.
- npm `@fieldglass/wasm`: output types may gain fields, input types only
  optional ones; nothing is removed, renamed or narrowed. The conformance
  suite's key set grows with them, and a host must forward new fields. A
  returned value may not become possibly empty: no `T` to `T | null`, and no
  required key made optional. Enum values and `oneOf` variants on returned
  or thrown types may grow, and callers must handle a value they don't know (owner
  decision on #1871, 2026-11-19). `tools/check_release_api.py` fails a
  returned value that becomes possibly empty and passes a new enum value or
  variant. The extension renames or removes no setting key or command id in
  a patch.
- The one exception to all of the above: a memory-safety fix, or a fix for a
  panic on valid input, may break. Its CHANGELOG entry says so.
- At triage, ask whether a change would break or remove an existing `pub`
  item, change a promise, or remove, rename or narrow something in a
  serialized format. If it does, label it `breaking` and put it in a minor
  milestone only. A `breaking` PR stays unmerged until the current patch is
  tagged.
- The *Public API* CI job runs `cargo semver-checks` with default and all
  features. It has no exception clause. Don't raise
  `tools/semver-release-type` to get past it. `tools/semver-baseline` is only
  for the restoring patch of a shipped break (ADR-0018 §5), and only the owner
  adds it; never add it to get past a break found on master. On 0.x the job maps `patch` to
  `--release-type minor`, because the tool applies the value literally. Run it
  locally as `cargo semver-checks --workspace --baseline-rev <last v* tag>
  --release-type minor` (use `major` if `tools/semver-release-type` says
  `minor`), once with `--default-features` and once with
  `--all-features`. Review still asks the promise question of every changed
  doc comment, which the tool can't see.
- A break found on master: make it compatible (restore the promise, put the new
  behavior in a new function, field or type; deprecating the old one is fine),
  or revert it and re-file it as `breaking` for the next minor. Never ship it
  under an exception, and never bump the version to cover it.
- New public types are `#[non_exhaustive]` from the start. Prefer private
  fields with a constructor, and sealed traits.
- A break that already shipped: RELEASING.md "Breaking changes".

## Quality gates (must pass before opening a PR)
Enforced by pre-commit (commit stage) and pre-push:
- `cargo fmt --all -- --check`
- `cargo clippy --all-targets --workspace -- -D warnings`
- `cargo test --workspace`
- `cargo doc --workspace --no-deps --all-features`
- `cargo deny check`
- semgrep (ERROR severity)

Wasm bundle-size table (`crates/fieldglass-wasm/README.md`, gated at 5% by
`tools/check_wasm_bundle_size.py`): re-record it in a PR only when CI's `wasm` job
summary reports more than 1.0% drift from the table for either build. The
release prep PR always re-records it. Either way, copy the measured columns from
that CI summary; never record from a local build, whose toolchain differs from
CI's by about 1% in raw size.
Re-recording small changes on every PR made any two open PRs conflict on the
same lines.

Coverage: Codecov patch target is 70%. Exclude generated / stub / FFI files in
`codecov.yml` rather than writing token tests for them.

The lint levels themselves live in `[workspace.lints]` in the root manifest,
inherited by every member with `lints.workspace = true`. Add lints there, not as
a crate-root `#![deny(...)]`, so `cargo build`, rust-analyzer and a crates.io
reader see the same bar the hook does. That covers `rustdoc` as well as `rust`
and `clippy`: rustdoc's lints are warn-by-default, so a broken doc link is
printed and carried past unless the level is denied in the manifest. All three
tables are required — `tools/check_workspace_lints.py` fails if one is dropped. A member that omits the inheritance line
gets no diagnostic from cargo, so `tools/check_workspace_lints.py` (pre-commit)
asserts it. The same checker holds the list of crates allowed a crate-root
`#![allow(missing_docs)]`, which is the one-line way to opt a whole crate out of
the standard. That list is empty — every public item is documented — so adding
such an attribute means editing the checker, where a reviewer sees it.

**Extension (Electron) tests are off by default in the working loop.**
`@vscode/test-electron` (`npm test` in `extension/`) needs a display and is
heavy, and cloud sandboxes can't run it. CI is the backstop that runs it; the
default local/cloud gate is the Rust gates above plus `tsc --noEmit` and eslint.

## Docs voice (user-facing: the READMEs that ship, CHANGELOG, package.json description)
- These ship to the VS Code Marketplace and release notes. Write plainly and
  succinctly; avoid AI-isms, em-dash pile-ups, and internal jargon.
- Edit within the existing structure. In CHANGELOG, add under `## [Unreleased]`
  only; never rewrite already-released sections.
- The owner makes the edits to a user-facing page: the root README,
  `extension/README.md`, every crate README (crates.io and docs.rs), the npm
  README, CHANGELOG and the package.json description. Draft the change in the
  PR body or the issue for the owner to apply. Three kinds of edit don't need
  the owner:
  - a table entry: a row of the GRIB2 packing modes table (with its summary
    sentence, as that section requires), or measured numbers such as a
    re-recorded wasm bundle-size table;
  - an entry under `## [Unreleased]` in CHANGELOG;
  - an edit the owner asked for in that session.

## American English
- Code, identifiers, comments, docs and UI text use American spelling:
  `color`, `center`, `behavior`, `normalize`, `synthesize`, `recognize`,
  `serialize`, `neighbor`, `gray`, `labeled`, `modeled`, `canceled`.
- An identifier that mirrors a field, key or table from a specification
  keeps the spec's spelling, permanently. WMO's GRIB documents and the eccodes
  keys spell it `centre`, so the GRIB `centre`, `sub_centre`,
  `originating_centre`, `originating_centre_code` and `projection_centre`
  fields, `lookup_centre`, `lookup_sub_centre`, `LocalTableCentre`,
  `LOCAL_TABLE_CENTRES` and eccodes keys such as `originatingCentre`,
  `subCentre` and `projectionCentreFlag` keep `centre`. So do the `metres` of
  a unit phrase, the names in a WMO or third-party table, and a quoted product
  name such as the Scientific Colour Maps. (Owner decision on #1576,
  2026-11-02.)
- The same goes for any identifier that names the GRIB `centre` or
  `sub_centre` field or one of its code values, private ones included:
  constants such as `CENTRE_ECMWF` and `CENTRES`, a `centre: u8` parameter,
  locals, and the public `local_centre` / `localCentre`. (Owner decision on
  #1641, 2026-11-03.)
- The spec spelling stops at the identifier. Prose, comments, docs and UI text
  around it stay American: "the originating center", `originating_centre` in
  code.
- One spec-derived name was published before this rule in American spelling:
  the module `fieldglass_core::center_tables` (0.6.0). It stays until it can
  gain a `centre_tables` name with `center_tables` kept as a deprecated alias.
- Released CHANGELOG sections are left as they shipped.

## GRIB2 packing modes table = single source of truth
The README **GRIB2 packing modes** table — plus the "every registered template"
summary sentence in the paragraph directly above it — are the only places that
state GRIB2 §5 decode coverage. When a template starts or stops decoding, update
**only** that table row, that summary sentence, and `CHANGELOG.md [Unreleased]`.
Every other README mention of §5 packing is deliberately coverage-agnostic and
points at the table; an HTML comment by the table records this rule.

## One fix pattern covers every instance, in one task

When a defect or a change has the same shape in more than one place — two
format crates, several projection arms, every call site of a helper — fix all
of them in one task. Don't file it or split it per crate, per format, or per
module.

Splitting looks tidy and costs real work. The second task inherits the first
one's implementation and must either duplicate it or hoist it, so a refactor
appears that would not have existed otherwise: fixing GRIB1's `j_consecutive`
scanning alone (#542) put the transpose in `fieldglass-grib1`, and the GRIB2
half (#602) then had to move it to `fieldglass-core` before it could reuse it.
Fixed together, the helper is born in the crate it belongs in.

So sweep before you write the fix: search for the pattern by concept, list
every instance, and name in the PR body which ones you covered. An issue that
mentions one instance is not a license to leave the others — an instance left
behind is a bug that outlives its own fix. Split only when an instance really
needs its own oracle, fixture or design decision, and record that reason on the
issue.

## Read the architecture docs before implementing, not at review time

`docs/architecture/` describes the workspace as it is (drift-guarded against
the source). `docs/architecture/planned/` describes it after the open
milestones close. When your issue belongs to one of those milestones, the
planned doc is a **specification**, not background — read the one for what you
are building, during planning:

- `02-trait-seams.md` — method surfaces. It names the methods a planned type
  is expected to have.
- `01-crates.md` — crate boundaries, dependency edges, feature forwarding.
- `03-composition.md` — message parts and the host boundary.
- `04-hosts.md` — what each host does around the Rust.

Names in `planned/` are provisional and the issue wins if they disagree (see
its README), so check both — and prefer a name the codebase already uses over
either.

**Before adding a helper to `core`, search for the capability by concept, not
by the name you would have chosen.** The reusable version is often a *provided
method on a trait* rather than an inherent method on the concrete type, so
looking at the type finds nothing; the `projection/` modules and the napi
crate carry thousands of lines between them. A duplicate there is usually worse than the original,
which has already absorbed the edge cases (poles inside the domain, points off
a projection disc, antimeridian arcs) that a fresh one rediscovers one bug at
a time.

## A format crate stays lightweight

Someone can take *just* `fieldglass-grib2`, or *just* `fieldglass-netcdf`, and
get a professional-grade reader that links nothing the other formats need
(ADR-0010 decision 6). So a shared layer — the array model, the storage seam,
anything else that lands in `core` because two readers ask for it — adds **no
dependency** to `core` and no gated surface a reader did not ask for. JSON
parsing, decompressors and the like live in the crate whose container needs
them, behind a feature if another crate wants only part of it. The check is
`cargo tree -p <format crate>` before and after: a new crate in that tree is a
defect, and the issue should name the command.

## Decode is decoupled from rendering
- A new decode path (a GRIB1 packing, a GRIB2 §5 template, a NetCDF variable)
  needs **no** changes to projection, overlays, or manual bounds. Those run on
  the decoded `Vec<Option<f64>>` field and the grid geometry (GDS), not on the
  packing. Reprojection eligibility keys on grid type and spacing only.
- Exception: outputs that aren't one scalar per grid point (e.g. the GRIB1 true
  `matrixOfValues` form) use their own path, not `decode_message_values`.

## Correctness comes first; reference libraries are oracles
The goal is to decode correctly per the format's specification (WMO FM 92 /
ON388, CCSDS 121.0-B, the HDF5 and NetCDF format documents), wherever one
defines the behavior. eccodes, libaec
and libhdf5 are oracles for checking that, not the definition of correct.
Matching one of them everywhere assumes it has no bugs, and each has shown
some: libaec's encoder writes second-extension codes its own decoder rejects
(#759), and eccodes 2.34.1 writes SIGNED and PAD_RSI flags on CCSDS streams that
are neither, then decodes them wrongly (#756).

- Where a reference agrees with the spec, match it exactly and test against it.
- Where it disagrees, follow the spec. Record the evidence (the spec clause and
  a committed, reproducible case) in the fixture's `NOTICE.md`, the test, and
  the relevant ADR, and list it as a known divergence.
- Don't describe "byte-exact with X" as a goal. Say "correct per the spec,
  matching X wherever X is correct".

## eccodes validation
- GRIB decoders are cross-checked against eccodes (pinned to 2.34.1). The test
  suite needs **no** eccodes at runtime — it uses committed fixtures and
  `.eccodes.ref.json` snapshots, which carry both the metadata keys and a
  value-level block (count, masked count, statistics, sampled points). eccodes is only needed to (re)generate fixtures,
  snapshots, or tables.
- eccodes can decode more packings than it can encode. For the ones it can't
  encode, hand-build a minimal fixture and use eccodes' *decode* as the oracle.
  Record every fixture's provenance in `tests/fixtures/NOTICE.md`.
- The 2.34.1 pin can itself be the bug: when matching a decode fix eccodes
  shipped *after* 2.34.1 (e.g. ECC-2095 in 2.42.0), the pinned version is not a
  valid value oracle for that case — generate the fixture's value oracle with a
  newer eccodes (the `eccodes` PyPI wheel works) and record the version and why
  in `NOTICE.md`. Metadata `.eccodes.ref.json` snapshots stay on the pin.

## Generated data & lookup tables
- Some data (e.g. ECMWF GRIB1 parameter tables) is generated by scripts under
  `tools/`. Regenerate via the script rather than editing the output by hand,
  and keep generated files out of patch coverage in `codecov.yml`.
- Extend WMO ON388 / FM 92 lookup tables in the Rust `tables.rs` files, not at
  the napi or TypeScript layer. napi-rs converts `snake_case` Rust fields to
  `camelCase` automatically.

## Parallel subagents
- When delegating to parallel subagents, use harness-owned worktrees (the Agent
  `isolation: "worktree"` option). Pre-staged `git worktree add` paths are
  rejected by the subagent sandbox.

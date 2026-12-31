#!/usr/bin/env python3
"""The decisions behind the *Public API* check that a PR must not change.

    python3 -I tools/semver_ci.py guard
    python3 -I tools/semver_ci.py baseline
    python3 -I tools/semver_ci.py packages <base commit>
    python3 -I tools/semver_ci.py new <baseline tag>

Always run it with `-I`. Without it Python puts `tools/` first on the module
path, so a PR could add an unguarded `tools/json.py` and change what this
script does without touching it (#1699 review).

**guard** (`.github/workflows/semver-guard.yml`, #1699). `semver.yml` runs on
`pull_request`, so GitHub runs the PR's own copy of it, and a PR could edit
the check to pass. The guard runs on `pull_request_target` instead: GitHub
takes the workflow and this script from the base branch, so a PR cannot
change the copy that judges it. It fails a PR that touches one of `GUARDED`
unless the PR carries the `semver-change` label. A rename or deletion of a
guarded file counts. The label does not make a change safe; it makes it
visible in review. Reads `GH_TOKEN`, `REPO`, `PR_NUMBER`, `CHANGED_FILES` (the
event's count, required) and `LABELS` (a JSON list) from the environment, and lists the
PR's files through the API, every page. The API lists at most 3,000 files; a
PR with more than it returned fails closed.

A path counts as guarded, too, when it could change what a guarded script
runs without editing it (#2657, `import_shadow`): a file or directory beside
a guarded Python script named after a standard-library module or a guarded
sibling, compiled Python there, and a cargo configuration file or a rustup
toolchain file anywhere.

The guard also reads every workflow file the PR adds or changes (#1825), as
the blob the API lists for it, and fails when a job in one of them takes the
name of a required check (`REQUIRED_CHECKS`). Branch protection matches a
required check by name alone, so such a job could pass in the real check's
place. A job counts by its `name:` and by its id, which GitHub uses when
there is no name. A name built from a `${{ }}` expression counts when the
expression could render to a required name. Each name may appear only in the
workflow that owns it, and only once there. Before reading a file it reads
the file's mode from the PR's head commit, one directory tree at a time, and
refuses a symlink or anything else that is not a regular file, and a file
whose mode it cannot read or whose blob is not the one the API listed. A
file that is one plain value, as a symlink's blob often is, is refused too.
The label clears none of these, and never clears a clash the guard can
see. It does clear a workflow file the guard cannot read (too large, not
valid UTF-8, not YAML that PyYAML's safe loader parses, a key
given twice, no mapping of jobs, more than 256 jobs), which otherwise fails
closed, and a clash in such a file, or past a truncated listing, is one it
cannot see. A runner without a working PyYAML fails the guard whenever a
workflow changed, and the label does not clear that.

**baseline** (`semver.yml`). Prints the tag the check measures against. That
is the latest `vX.Y.Z` tag, unless `tools/semver-baseline` exists, in which
case it is the tag named there. The file is for the one patch that fixes a
shipped break (RELEASING.md "Breaking changes", ADR-0018 §5). It must name one
existing `vX.Y.Z` tag; anything else is an error, never a quiet fallback to
the latest tag. The tag goes to stdout, an explanation to stderr.

**packages** (`semver.yml`, #1712). Prints the crates the check must cover,
one per line, and fails when the PR's manifests would weaken the check. The
list is every workspace member the base commit publishes, read from the base
commit's own manifests, not the PR's. The job passes each one to
cargo-semver-checks as `--package` next to `--workspace`. The job fails when
the PR sets a crate on that list to `publish = false`, drops it from the
workspace, renames it, or takes away its library target: the tool skips the
last three without a word, and an un-published crate would drop off the next
PR's base list. Un-publishing or removing a published crate is a release
decision for the owner, and no PR passes with one. It also fails when any
workspace manifest in the PR declares `cargo-semver-checks` metadata
(`[package.metadata.cargo-semver-checks]` or
`[workspace.metadata.cargo-semver-checks]`), which is where the tool reads lint
overrides such as `function_missing = "allow"`, and when any tracked
`Cargo.toml` is a symlink, which could change without the job's path filter
seeing it. Both sides are read with `cargo metadata --no-deps`, the same data
the tool reads; the base tree is checked out by git into a temporary
directory, through a scratch index, and read from there.
Run it from the PR's checkout. The base must be a full commit SHA.

**new** (`semver.yml`, #1980). Prints the crates the PR's checkout publishes
that are not workspace members at the baseline tag, one per line, and the job
passes each as `--exclude`. A crate the tag does not have has no released API
to break, and cargo-semver-checks fails on it rather than skipping it: it
looks the package up in the tag's workspace and stops at "package not found".
`--exclude` wins over the `--package` that `packages` adds, so the crate
drops out until the first tag that ships it, and is checked from then on
without a change here. A crate that is a member at the tag is never listed,
whether or not it published then, so `new` cannot take a released crate out
of the check; renaming or dropping one still fails in `packages`. The tag
must be a `vX.Y.Z` tag, read as `refs/tags/<tag>`. Both sides are read with
`cargo metadata --no-deps`, the tag's tree through the same scratch index as
`packages`.

All four are tested by `tools/test_semver_ci.py`, which `semver.yml` runs in
a job of its own.
"""

from __future__ import annotations

import base64
import json
import os
import re
import subprocess
import sys
import tempfile
from collections.abc import Callable, Iterable
from pathlib import Path

LABEL = "semver-change"

# Every file that decides what the Public API check measures, or that judges
# a change to one of them. This script is here because the workflows run it.
# The npm API checker and its self-test are here too (#1913): that check is
# required, and a PR could otherwise edit the script and its self-test and
# pass the check it changed. The workflow that runs them is here as well
# (#2223), so the steps, flags and baseline source of that job are guarded
# too; it is a file of its own so that the rest of ci.yml is not. The four
# workflows that #2431 made required are here too, for the same reason: a PR
# could otherwise drop a job from a summary's `needs:`, or a path from
# `WATCHED`, and pass the check it changed. So is changelog-required.yml,
# the one workflow that defines the required CHANGELOG check (#1906). The
# self-test is here too (#1906): it is the required check `semver_ci.py
# self-test`, and a PR could otherwise edit it and pass the check it changed.
# The entries after it are every script a required check runs from the PR's
# own checkout, and every script those reach (#2637): a PR could otherwise
# edit one so that its check always passes, with no label. Each is named by
# a step of a `REQUIRED_CHECKS` workflow, run by a guarded shell script, or
# imported by a guarded Python script. The self-test finds them the same way
# and fails when one is missing. It leaves out the test programs those
# workflows run (`crates/*/tests/`), which are code under review like the
# Rust tests, and the hooks pre-commit runs, which `.pre-commit-config.yaml`
# names, not a workflow step.
GUARDED = (
    ".github/workflows/semver.yml",
    ".github/workflows/semver-guard.yml",
    "tools/semver-release-type",
    "tools/semver-baseline",
    "tools/semver_ci.py",
    "tools/check_release_api.py",
    "tools/test_check_release_api.py",
    ".github/workflows/release-api.yml",
    ".github/workflows/perf.yml",
    ".github/workflows/fuzz.yml",
    ".github/workflows/aec-oracle.yml",
    ".github/workflows/verify.yml",
    ".github/workflows/changelog-required.yml",
    "tools/test_semver_ci.py",
    # changelog-required.yml, "CHANGELOG entry for shipped changes"; the
    # checker imports release_notes.py.
    "tools/check_changelog_required.py",
    "tools/test_check_changelog_required.py",
    "tools/release_notes.py",
    # fuzz.yml, "Fuzz lockfiles summary" (job `lockfiles`).
    "tools/check_nested_lockfiles.py",
    "tools/test_check_nested_lockfiles.py",
    # aec-oracle.yml, "AEC oracle summary" (job `oracle`); the oracle imports
    # and runs the fixture builder.
    "tools/aec_oracle.py",
    "tools/build_aec_fixtures.py",
    # verify.yml, "Verify summary" (job `verus`).
    "scripts/verify.sh",
    # perf.yml, "gated cost tiers + report", and every script run.sh runs.
    "crates/fieldglass-perf/run.sh",
    "tools/check_perf_gate.py",
    "tools/fetch_perf_data.py",
    "crates/fieldglass-perf/corpus/generate.py",
    "crates/fieldglass-perf/report.py",
    "crates/fieldglass-perf/wasm/measure.mjs",
    # What the perf job installs and builds with (#2716). perf.yml installs
    # the requirements into the job's Python, and a package can drop a `.pth`
    # file into site-packages that runs in every later Python, `-I` or not.
    # run.sh exports the toolchain file's channel as RUSTUP_TOOLCHAIN, which
    # rustup takes as a path to a toolchain too, and rust-cache runs cargo in
    # the harness directory, where rustup reads the file itself.
    # `import_shadow` takes in every other rustup toolchain file.
    "crates/fieldglass-perf/requirements.txt",
    "crates/fieldglass-perf/rust-toolchain.toml",
    # ci.yml's required jobs: "Published crates' tests from the unpacked
    # .crate", "wasm32 build, bundle size, decode benchmark" (which also runs
    # pack.sh, and build.sh, which perf's run.sh runs too) and "Build
    # extension".
    "tools/check_packaged_crate_tests.py",
    "crates/fieldglass-wasm/build.sh",
    "crates/fieldglass-wasm/pack.sh",
    "tools/check_js_api.py",
    "tools/check_wasm_bundle_size.py",
    "tools/check_native_declarations.py",
    "tools/with-window-manager.sh",
    "extension/scripts/smoke-native.cjs",
    # Not run by a required check's step, but each holds one that is. The
    # verified-kernel checker and its self-test (pre-commit hooks) keep
    # verify.yml's WATCHED list complete and the kernels' `#[path]` includes
    # live; without them a PR could drop an include and "Verify summary"
    # would stay green over fewer proofs. The binaryen pin checker (a hook)
    # holds perf.yml's wasm-opt pin equal to ci.yml's.
    "tools/check_verified_kernels.py",
    "tools/test_check_verified_kernels.py",
    "tools/check_binaryen_pin.py",
    # Absent today; the guard matches the PR's paths, so adding it counts. A
    # root cargo config can set a `runner` for the host target, which
    # replaces what `cargo run --bin measure` in run.sh prints, and that is
    # what check_perf_gate.py judges. `import_shadow` takes in every other
    # cargo configuration file, at any depth.
    ".cargo/config.toml",
)

# Every required check on master, each with the one workflow that may define
# a job by that name. Branch protection matches a required check by its name
# alone, for any GitHub Actions job, so a job of the same name in another
# workflow could pass in its place (#1825, #1906). Only the workflows in
# GUARDED need the label to change; a change to ci.yml, codeql.yml or
# semgrep.yml is checked for clashes like any other workflow.
REQUIRED_CHECKS = {
    "Lint + test via pre-commit": ".github/workflows/ci.yml",
    "Build extension": ".github/workflows/ci.yml",
    # One matrix job, `Analyze (${{ matrix.language }})`, posts both.
    "Analyze (rust)": ".github/workflows/codeql.yml",
    "Analyze (javascript-typescript)": ".github/workflows/codeql.yml",
    "Semgrep SAST": ".github/workflows/semgrep.yml",
    "Public API vs last tag": ".github/workflows/semver.yml",
    "Semver files need the semver-change label": ".github/workflows/semver-guard.yml",
    "wasm32 build, bundle size, decode benchmark": ".github/workflows/ci.yml",
    "Published crates' tests from the unpacked .crate": ".github/workflows/ci.yml",
    "npm API and extension contributions vs last tag": ".github/workflows/release-api.yml",
    "Published crates build on the declared minimum Rust": ".github/workflows/ci.yml",
    "Color range agrees across hosts": ".github/workflows/ci.yml",
    "CHANGELOG entry for shipped changes": ".github/workflows/changelog-required.yml",
    # Required since #2431 (owner decision, 2026-12-27).
    "semver_ci.py self-test": ".github/workflows/semver.yml",
    "gated cost tiers + report": ".github/workflows/perf.yml",
    "Fuzz lockfiles summary": ".github/workflows/fuzz.yml",
    "AEC oracle summary": ".github/workflows/aec-oracle.yml",
    "Verify summary": ".github/workflows/verify.yml",
}
# A larger workflow file is not read, and fails closed. The largest in the
# repository, release.yml, is under 50 KiB.
MAX_WORKFLOW_BYTES = 1024 * 1024
# GitHub's own cap on the jobs in one workflow. More is refused, which also
# bounds the work a file of aliased jobs can make.
MAX_JOBS = 256
# A full git object id, SHA-1 or SHA-256. Always used with `fullmatch`.
SHA = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")

BASELINE_FILE = "tools/semver-baseline"
TAG = re.compile(r"^v(\d+)\.(\d+)\.(\d+)$")

Runner = Callable[[list[str]], str]


def run(cmd: list[str]) -> str:
    """Run a command and return its stdout; raise on a non-zero exit."""
    return subprocess.run(cmd, check=True, capture_output=True, text=True, encoding="utf-8").stdout


# ---------------------------------------------------------------- guard


def fetch_pr_files(repo: str, number: str, runner: Runner = run) -> list[dict]:
    """Every file of a pull request, from every page of the API's listing."""
    out = runner(
        [
            "gh",
            "api",
            "--paginate",
            "--slurp",
            f"repos/{repo}/pulls/{number}/files?per_page=100",
        ]
    )
    pages = json.loads(out)
    if not isinstance(pages, list) or not all(isinstance(p, list) for p in pages):
        raise ValueError("the API did not return a list of pages of files")
    files = [entry for page in pages for entry in page]
    if not all(isinstance(e, dict) for e in files):
        raise ValueError("the API returned a file entry that is not an object")
    return files


def guarded_python_dirs() -> list[str]:
    """Every directory that holds a guarded Python script, as `dir/`."""
    return sorted({path.rpartition("/")[0] + "/" for path in GUARDED if path.endswith(".py")})


GUARDED_PYTHON_DIRS = guarded_python_dirs()
# The module names a guarded script imports from beside itself: the stems of
# the guarded Python scripts, by directory.
GUARDED_MODULES = {
    d: {p[len(d) : -len(".py")].lower() for p in GUARDED if p.endswith(".py") and p.rpartition("/")[0] + "/" == d}
    for d in GUARDED_PYTHON_DIRS
}
STDLIB_MODULES = frozenset(name.lower() for name in sys.stdlib_module_names)
CARGO_CONFIG = re.compile(r"(?:.*/)?\.cargo/config(?:\.toml)?", re.IGNORECASE)
RUST_TOOLCHAIN = re.compile(r"(?:.*/)?rust-toolchain(?:\.toml)?", re.IGNORECASE)
# The endings of a file Python's path finder imports as a module: source
# (`.py`, and `.pyw` on Windows) and extension modules (`.so`, and `.pyd` on
# Windows, each after a tag such as `.cpython-312-x86_64-linux-gnu`). Compiled
# `.pyc` and `.pyo` files are matched on their own. A file or directory
# with any other ending, `tools/types.ts` or `tools/json.d/`, is not a
# module: a package directory is named exactly as its module. A name with no
# dot at all counts, file or directory: a symlink of that name to a
# directory imports as a package, and the PR's file list shows it as a file.
IMPORTABLE_FILE = (".py", ".pyw", ".so", ".pyd")


def import_shadow(path: object) -> str | None:
    """Why `path` could change what a guarded Python script runs without
    editing it (#2657), or None.

    Python looks in a script's own directory first unless it runs with
    `-I`, and a guarded script that imports a sibling adds that directory to
    its path. So a module beside a guarded Python script counts when the
    name before its first dot is a standard-library module
    (`tools/gettext.py`, `tools/json/__init__.py`, `tools/shutil.so`), when it
    is compiled code (`tools/__pycache__/…`, `tools/x.pyc`), or when it takes
    the name of a guarded sibling in another form (`tools/release_notes.so`,
    `tools/release_notes/`), which Python would load first. A module there is
    a file or directory whose name has no dot (a symlink can make either a
    directory), or one whose name has one of the `IMPORTABLE_FILE` endings;
    `tools/types.ts` and `tools/json.d/` are not. Names compare without case.
    A cargo configuration file anywhere in the repository counts too: cargo
    reads `.cargo/config.toml`, or the older `.cargo/config`, from the
    directory it runs in and every parent, and one can set a `runner` or a
    `rustc` wrapper that replaces what a required check builds or runs. So
    does a rustup toolchain file, `rust-toolchain.toml` or `rust-toolchain`,
    anywhere: rustup reads the nearest one to the directory cargo runs in,
    and its `path` key can name any directory as the toolchain, so its
    `cargo` and `rustc` run in place of the real ones (#2716).
    """
    if not isinstance(path, str):
        return None
    if CARGO_CONFIG.fullmatch(path):
        return "a cargo configuration file can change what cargo builds and runs"
    if RUST_TOOLCHAIN.fullmatch(path):
        return "a rustup toolchain file can change which cargo and rustc run"
    for directory in GUARDED_PYTHON_DIRS:
        if not path.startswith(directory):
            continue
        rest = path[len(directory) :]
        top = rest.split("/", 1)[0]
        name = top.split(".", 1)[0].lower()
        if top.lower() == "__pycache__" or top.lower().endswith((".pyc", ".pyo")):
            return f"compiled Python beside a guarded script in {directory} can run in its place"
        if "." in top and not top.lower().endswith(IMPORTABLE_FILE):
            continue
        if name in STDLIB_MODULES:
            return f"it would take the place of the standard-library module '{name}' for a guarded script in {directory}"
        if name in GUARDED_MODULES[directory]:
            return f"Python would load it in place of the guarded module '{name}' in {directory}"
    return None


def guarded_paths(files: Iterable[dict]) -> list[str]:
    """The guarded paths a PR touches, sorted. A rename counts from either end.

    A path counts when it is in `GUARDED` or `import_shadow` names it.
    """
    touched = set()
    for entry in files:
        for key in ("filename", "previous_filename"):
            path = entry.get(key)
            if path in GUARDED or import_shadow(path) is not None:
                touched.add(path)
    return sorted(touched)


def is_workflow(path: object) -> bool:
    """A path GitHub could read as a workflow. Case and depth are ignored,
    which takes in more files than GitHub runs, never fewer."""
    if not isinstance(path, str):
        return False
    lower = path.lower()
    return lower.startswith(".github/workflows/") and lower.endswith((".yml", ".yaml"))


def changed_workflows(files: Iterable[dict]) -> list[dict]:
    """The PR's file entries for workflow files that exist at its head."""
    return [
        e for e in files if is_workflow(e.get("filename")) and e.get("status") != "removed"
    ]


class WorkflowError(Exception):
    """A workflow file cannot be read; the message says why."""


class GuardSetupError(Exception):
    """The guard itself cannot read workflows. No label clears this."""


def fetch_blob(repo: str, sha: object, runner: Runner = run) -> bytes:
    """The bytes of a blob, through the API. Raises WorkflowError."""
    if not isinstance(sha, str) or not SHA.fullmatch(sha):
        raise WorkflowError(f"the API gave no usable blob SHA ({sha!r})")
    try:
        reply = json.loads(runner(["gh", "api", f"repos/{repo}/git/blobs/{sha}"]))
    except (subprocess.CalledProcessError, ValueError) as err:
        raise WorkflowError(f"could not fetch its blob {sha}: {err}") from err
    if not isinstance(reply, dict) or reply.get("encoding") != "base64":
        raise WorkflowError(f"its blob {sha} did not come back base64-encoded")
    size = reply.get("size")
    if type(size) is not int or size < 0:
        raise WorkflowError(f"its blob {sha} has no size")
    if size > MAX_WORKFLOW_BYTES:
        raise WorkflowError(
            f"it is {size} bytes, more than the {MAX_WORKFLOW_BYTES} the guard reads"
        )
    content = reply.get("content")
    if not isinstance(content, str):
        raise WorkflowError(f"its blob {sha} has no content")
    try:
        data = base64.b64decode(content)
    except ValueError as err:
        raise WorkflowError(f"its blob {sha} is not valid base64: {err}") from err
    if len(data) != size:
        raise WorkflowError(f"its blob {sha} decoded to {len(data)} bytes, not {size}")
    return data


class ModeError(Exception):
    """The guard cannot tell how the PR's head stores a file. No label
    clears this: the file may be a symlink."""


# Git's modes for a regular file, plain and executable.
REGULAR_FILE = ("100644", "100755")
SYMLINK = "120000"


class HeadTree:
    """The PR's head commit, read one directory at a time through the API.

    Git keeps a file's mode in its directory's tree, not in the blob, so this
    is how the guard tells a symlink from a regular file: a symlink's blob is
    its target, which can be any text, even a valid workflow.
    """

    def __init__(self, repo: str, number: str, runner: Runner = run) -> None:
        self.repo = repo
        self.number = number
        self.runner = runner
        self.head: str | None = None
        self.trees: dict[str, list[dict]] = {}

    def head_sha(self) -> str:
        if self.head is None:
            try:
                endpoint = f"repos/{self.repo}/pulls/{self.number}"
                pull = json.loads(self.runner(["gh", "api", endpoint]))
            except (subprocess.CalledProcessError, ValueError) as err:
                raise ModeError(f"could not read the PR's head commit: {err}") from err
            head = pull.get("head") if isinstance(pull, dict) else None
            sha = head.get("sha") if isinstance(head, dict) else None
            if not isinstance(sha, str) or not SHA.fullmatch(sha):
                raise ModeError(f"the API gave no usable head commit SHA ({sha!r:.80})")
            self.head = sha
        return self.head

    def entries(self, sha: str) -> list[dict]:
        if sha not in self.trees:
            try:
                reply = json.loads(self.runner(["gh", "api", f"repos/{self.repo}/git/trees/{sha}"]))
            except (subprocess.CalledProcessError, ValueError) as err:
                raise ModeError(f"could not read the tree {sha}: {err}") from err
            if not isinstance(reply, dict) or reply.get("truncated") is not False:
                raise ModeError(f"the API did not return the whole tree {sha}")
            tree = reply.get("tree")
            if not isinstance(tree, list) or not all(isinstance(e, dict) for e in tree):
                raise ModeError(f"the API returned no list of entries for the tree {sha}")
            self.trees[sha] = tree
        return self.trees[sha]

    def lookup(self, path: str) -> tuple[str, str]:
        """(mode, blob SHA) of `path` at the PR's head. Raises ModeError."""
        parts = path.split("/")
        if any(part in ("", ".", "..") for part in parts):
            raise ModeError("its path is not a plain repository path")
        sha = self.head_sha()
        for depth, part in enumerate(parts):
            here = "/".join(parts[: depth + 1])
            found = [e for e in self.entries(sha) if e.get("path") == part]
            if len(found) != 1:
                raise ModeError(f"the head commit has {len(found)} entries at {here}")
            mode, sha = found[0].get("mode"), found[0].get("sha")
            if not isinstance(sha, str) or not SHA.fullmatch(sha):
                raise ModeError(f"the API gave no usable SHA for {here}")
            last = depth == len(parts) - 1
            if not last and (mode != "040000" or found[0].get("type") != "tree"):
                raise ModeError(f"{here} is not a directory at the head commit")
        if not isinstance(mode, str):
            raise ModeError("the API gave no mode for it")
        return mode, sha


def file_mode_refusal(path: str, listed: object, head: HeadTree) -> str | None:
    """Why the guard must refuse `path` before reading it, or None when the
    head stores it as a regular file whose blob is the one the API listed."""
    try:
        mode, sha = head.lookup(path)
    except ModeError as err:
        return (
            f"{path}: the guard cannot tell whether it is a symlink ({err}). "
            "Re-run the check"
        )
    if mode == SYMLINK:
        return (
            f"{path}: it is a symlink, so the guard cannot see the workflow "
            "GitHub would read through it. Make it a regular file"
        )
    if mode not in REGULAR_FILE:
        return f"{path}: it is not a regular file at the head commit (mode {mode}). Make it one"
    if sha != listed:
        return (
            f"{path}: the API listed its blob as {listed!r:.80}, but the head "
            f"commit has {sha}, so the PR may have changed. Re-run the check"
        )
    return None


def load_workflow(data: bytes) -> object:
    """Parse a workflow file with PyYAML's safe loader.

    A key given twice in one mapping, more than one document, and anything
    PyYAML refuses raise WorkflowError. A missing or broken PyYAML raises
    GuardSetupError: that is the runner's fault, not the file's, and must
    not become something the label clears.
    """
    try:
        import yaml

        safe_loader = yaml.SafeLoader
        mapping_node = yaml.MappingNode
        constructor_error = yaml.constructor.ConstructorError
        yaml_error = yaml.YAMLError
    except Exception as err:  # noqa: BLE001 - any failure here is the runner's
        raise GuardSetupError(
            f"the runner's python3 has no working PyYAML ({type(err).__name__}: {err})"
        ) from err

    class StrictLoader(safe_loader):  # type: ignore[misc,valid-type]
        def construct_mapping(self, node, deep=False):  # type: ignore[no-untyped-def]
            # GitHub refuses a mapping with a key twice; PyYAML would keep
            # the last, where a reader keeping the first would see another
            # name. Keys are compared case-folded, which refuses more.
            if isinstance(node, mapping_node):
                seen = set()
                for key_node, _ in node.value:
                    # GitHub refuses a merge key (`<<`) as a syntax error,
                    # and PyYAML copies every merged key into each mapping
                    # that merges it, which a hostile file can multiply.
                    if key_node.tag == "tag:yaml.org,2002:merge":
                        raise constructor_error(
                            None, None, "GitHub does not take merge keys (<<)", key_node.start_mark
                        )
                    key = self.construct_object(key_node, deep=True)
                    folded = key.casefold() if isinstance(key, str) else key
                    try:
                        clash = folded in seen
                        seen.add(folded)
                    except TypeError:
                        continue  # unhashable: the base class refuses it
                    if clash:
                        raise constructor_error(
                            None, None, f"the key {key!r} is given twice", key_node.start_mark
                        )
            return super().construct_mapping(node, deep=deep)

    try:
        # Bytes, so PyYAML takes the encoding from a BOM and refuses
        # anything that is not valid UTF-8 or UTF-16.
        return yaml.load(data, Loader=StrictLoader)  # noqa: S506 - a SafeLoader
    except (yaml_error, RecursionError, ValueError, TypeError) as err:
        raise WorkflowError(f"it is not YAML the guard can parse: {err}") from err


# The tokens of a name template: any text, any run of whitespace or none,
# and (as itself) one literal character.
ANY = object()
SPACE = object()


def name_tokens(name: str) -> list[object]:
    """A job name as a template of everything it could render to.

    A `${{ }}` expression may render to anything. It ends at the first `}}`
    outside a quoted string, taking both `'` and `"` as quotes, and an
    unclosed one runs to the end. GitHub's expressions quote with `'` only,
    so this never ends an expression before GitHub would. A
    literal is case-folded, and a run of whitespace may match any run or
    none. Each of these takes in more than GitHub would render, never less.
    """
    tokens: list[object] = []

    def push(token: object) -> None:
        # ANY takes in any SPACE next to it, and two of either are one.
        if token is SPACE and tokens and tokens[-1] in (SPACE, ANY):
            return
        if token is ANY:
            while tokens and tokens[-1] in (SPACE, ANY):
                tokens.pop()
        tokens.append(token)

    i = 0
    while i < len(name):
        if name.startswith("${{", i):
            push(ANY)
            i += 3
            quote = None
            while i < len(name):
                c = name[i]
                if quote:
                    if c == quote:
                        quote = None
                elif c in "'\"":
                    quote = c
                elif name.startswith("}}", i):
                    i += 1
                    break
                i += 1
            i += 1
            continue
        c = name[i]
        if c.isspace():
            push(SPACE)
        else:
            for folded in c.casefold():
                push(folded)
        i += 1
    return tokens


def could_render_to(tokens: list[object], target: str) -> bool:
    """Whether a name template could render to `target`, case-folded.

    Tracks the set of positions in the target the template can reach, so it
    runs in time linear in the template, whatever a hostile name holds.
    """
    target = target.casefold()
    reach = {0}
    for token in tokens:
        if token is ANY:
            reach = set(range(min(reach), len(target) + 1))
        elif token is SPACE:
            more = set(reach)
            for start in reach:
                j = start
                while j < len(target) and target[j].isspace():
                    j += 1
                    more.add(j)
            reach = more
        else:
            reach = {j + 1 for j in reach if j < len(target) and target[j] == token}
        if not reach:
            return False
    return len(target) in reach


def required_names_matched(name: str) -> list[str]:
    """The required check names that `name` could render to."""
    tokens = name_tokens(name)
    return [check for check in REQUIRED_CHECKS if could_render_to(tokens, check)]


def job_names(doc: object) -> list[tuple[str, str]]:
    """(job id, a name it may run under) for every job in a parsed workflow.

    Each job is listed under its id, which GitHub uses when it has no name,
    and under the value of every key that case-folds to `name`. A job with a
    matrix is listed under each of those followed by MATRIX_SUFFIX as well:
    GitHub posts a matrix job whose name holds no matrix value as the name
    followed by its values in parentheses, as in `Analyze (rust)`. The
    suffix is added whatever the name holds, which takes in more names than
    GitHub posts, never fewer. Raises
    WorkflowError when the file is not a mapping with a mapping of jobs, has
    more than MAX_JOBS jobs, or a job holds a key or name that is not text.
    """
    if not isinstance(doc, dict):
        raise WorkflowError("it is not a mapping")
    jobs_keys = [k for k in doc if isinstance(k, str) and k.casefold() == "jobs"]
    if not jobs_keys:
        raise WorkflowError("it has no `jobs:`")
    found = []
    count = 0
    # Aliased jobs share one mapping; read each mapping once.
    names_of: dict[int, list[str]] = {}
    for jobs_key in jobs_keys:
        jobs = doc[jobs_key]
        if not isinstance(jobs, dict):
            raise WorkflowError("its `jobs:` is not a mapping")
        count += len(jobs)
        if count > MAX_JOBS:
            raise WorkflowError(f"it has more than the {MAX_JOBS} jobs GitHub allows")
        for key, job in jobs.items():
            job_id = str(key)
            found.append((job_id, job_id))
            if not isinstance(job, dict):
                raise WorkflowError(f"job `{job_id}` is not a mapping")
            if id(job) not in names_of:
                names_of[id(job)] = job_name_values(job_id, job)
            found.extend((job_id, name) for name in names_of[id(job)])
            if has_matrix(job):
                for name in (job_id, *names_of[id(job)]):
                    found.append((job_id, name + MATRIX_SUFFIX))
    return found


# What a matrix job's name may gain: its values, in parentheses. The
# expression renders to anything, so the guard reads it as any text.
MATRIX_SUFFIX = " (${{ matrix values }})"


def has_matrix(job: dict) -> bool:
    """Whether a job may run as a matrix. A `strategy` that is not a mapping,
    such as an expression, counts, as does any key that case-folds to
    `strategy` or `matrix`."""
    for field, strategy in job.items():
        if not isinstance(field, str) or field.casefold() != "strategy" or strategy is None:
            continue
        if not isinstance(strategy, dict):
            return True
        for key, matrix in strategy.items():
            if (not isinstance(key, str) or key.casefold() == "matrix") and matrix is not None:
                return True
    return False


def job_name_values(job_id: str, job: dict) -> list[str]:
    """The values of every key in a job that case-folds to `name`."""
    names = []
    for field, value in job.items():
        if not isinstance(field, str):
            raise WorkflowError(f"job `{job_id}` has a key that is not text ({field!r:.60})")
        if field.casefold() != "name" or value is None:
            continue
        if not isinstance(value, (str, int, float)):
            raise WorkflowError(f"job `{job_id}` has a name that is not text")
        names.append(str(value))
    return names


def name_clashes(path: str, doc: object) -> list[str]:
    """Every job in a workflow that takes a required check's name.

    A name may appear in the workflow that owns it, in one job. A file that
    is one plain value, as the blob of a symlink is (its target's path), is
    refused here too: the guard cannot see what GitHub would read through
    it. Raises WorkflowError when the file cannot be read as a workflow.
    """
    if doc is not None and not isinstance(doc, (dict, list)):
        return [
            f"{path}: the file is a single value ({str(doc)!r:.80}), as a "
            "symlink is, so the guard cannot see the workflow GitHub would "
            "read. Make it a regular file"
        ]
    why = (
        "Branch protection matches a required check by name alone, so this "
        "job could pass in the check's place. Rename the job"
    )
    clashes = []
    owned: dict[str, set[str]] = {}
    for job_id, name in job_names(doc):
        for check in required_names_matched(name):
            owner = REQUIRED_CHECKS[check]
            if path == owner:
                owned.setdefault(check, set()).add(job_id)
                continue
            if name.endswith(MATRIX_SUFFIX):
                how = "runs a matrix, so GitHub may post it as"
            elif "${{" not in name:
                how = "is named"
            else:
                how = "has a name that could render to"
            clashes.append(
                f"{path}: job `{job_id}` {how} '{check}', a required check "
                f"that only {owner} may define. {why}"
            )
    for check, ids in sorted(owned.items()):
        if len(ids) > 1:
            jobs = ", ".join(f"`{i}`" for i in sorted(ids))
            clashes.append(
                f"{REQUIRED_CHECKS[check]}: jobs {jobs} all take the name of the "
                f"required check '{check}', which one job may have. {why}"
            )
    return clashes


def check_workflows(
    repo: str, number: str, files: Iterable[dict], runner: Runner = run
) -> tuple[list[str], list[tuple[str, str]]]:
    """(refusals, (path, why) per unreadable file) over the PR's workflows.

    A refusal is a name clash, a workflow that is not a regular file at the
    PR's head, or one whose mode the guard cannot read. No label clears one.
    """
    clashes: list[str] = []
    unreadable: list[tuple[str, str]] = []
    head = HeadTree(repo, number, runner)
    for entry in changed_workflows(files):
        path = entry["filename"]
        refusal = file_mode_refusal(path, entry.get("sha"), head)
        if refusal is not None:
            clashes.append(refusal)
            continue
        try:
            doc = load_workflow(fetch_blob(repo, entry.get("sha"), runner))
            clashes.extend(name_clashes(path, doc))
        except WorkflowError as err:
            unreadable.append((path, str(err)))
    return clashes, unreadable


def guard(
    files: list[dict],
    labels: list[str],
    expected: int | None,
    clashes: Iterable[str] = (),
    unreadable: Iterable[tuple[str, str]] = (),
) -> tuple[bool, list[str]]:
    """Decide the guard. Returns (passes, lines to print).

    `clashes` and `unreadable` come from `check_workflows`. The label clears
    a guarded file, a truncated listing and an unreadable workflow. It never
    clears a clash the guard can see.
    """
    clashes = list(clashes)
    unreadable = list(unreadable)
    labeled = LABEL in labels
    touched = guarded_paths(files)
    truncated = expected is not None and len(files) < expected
    lines = [f"The PR changes {len(files)} file(s)."]
    if truncated:
        lines.append(
            f"The API listed {len(files)} of the PR's {expected} files, so a "
            "guarded file may be among the rest."
        )
    if touched:
        lines.append("Guarded files it touches: " + ", ".join(touched))
        for path in touched:
            why = import_shadow(path)
            if why is not None and path not in GUARDED:
                lines.append(f"{path} counts as guarded: {why}.")
    for path, why in unreadable:
        lines.append(
            f"The guard could not read the workflow {path}: {why}. A job in it "
            "may take a required check's name."
        )
    for clash in clashes:
        lines.append(f"::error::{clash}. The '{LABEL}' label does not clear this.")
    if not touched and not truncated and not unreadable:
        if not clashes:
            lines.append("It touches no guarded file.")
        return not clashes, lines
    if labeled:
        lines.append(
            f"::warning::This PR carries the '{LABEL}' label, so the guard "
            "passes the files above. Review the change to the Public API "
            "check itself, and the job names of any workflow the guard could "
            "not read."
        )
        return not clashes, lines
    named = touched + [path for path, _ in unreadable]
    lines.append(
        "::error::This PR changes how the Public API check works, or may: "
        + ", ".join(named or ["(files the API did not list)"])
        + f". That needs the '{LABEL}' label, which is the owner's call. "
        "Add the label to re-run this check, or drop the change. See "
        "RELEASING.md \"Breaking changes\"."
    )
    return False, lines


def guard_main(env: dict[str, str], runner: Runner = run) -> int:
    try:
        repo = env["REPO"]
        number = env["PR_NUMBER"]
        labels = json.loads(env.get("LABELS") or "[]")
        # Without the event's count a truncated listing would go unnoticed,
        # so a missing or non-integer count is an error, not "unknown".
        expected = int(env["CHANGED_FILES"])
        if expected < 0:
            raise ValueError(f"CHANGED_FILES is negative: {expected}")
    except (KeyError, ValueError) as err:
        print(f"::error::semver guard: bad environment: {err}")
        return 1
    if not isinstance(labels, list):
        print("::error::semver guard: LABELS is not a JSON list")
        return 1
    try:
        files = fetch_pr_files(repo, number, runner)
    except (subprocess.CalledProcessError, ValueError, TypeError) as err:
        print(f"::error::semver guard: could not list the PR's files: {err}")
        return 1
    try:
        clashes, unreadable = check_workflows(repo, number, files, runner)
    except GuardSetupError as err:
        print(
            f"::error::semver guard: {err}, so it cannot read the PR's workflow "
            "files. Fix the guard job's runner. The "
            f"'{LABEL}' label does not clear this."
        )
        return 1
    ok, lines = guard(files, labels, expected, clashes, unreadable)
    print("\n".join(lines))
    return 0 if ok else 1


# ------------------------------------------------------------- baseline


class BaselineError(Exception):
    """The baseline cannot be decided; the message says why."""


def read_baseline_file(text: str) -> str:
    """The tag named in `tools/semver-baseline`. `#` lines are comments."""
    names = [
        line.strip()
        for line in text.splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]
    if len(names) != 1:
        raise BaselineError(
            f"{BASELINE_FILE} must name exactly one tag, found {len(names)} "
            "non-comment lines"
        )
    if not TAG.match(names[0]):
        raise BaselineError(
            f"{BASELINE_FILE} must name a vX.Y.Z tag, got '{names[0]}'"
        )
    return names[0]


def latest_tag(tags: Iterable[str]) -> str | None:
    """The highest vX.Y.Z tag, compared as numbers. Other tags are ignored."""
    versions = []
    for tag in tags:
        m = TAG.match(tag.strip())
        if m:
            versions.append((tuple(int(g) for g in m.groups()), tag.strip()))
    return max(versions)[1] if versions else None


def resolve_baseline(root: Path, runner: Runner = run) -> tuple[str, str]:
    """(tag, where it came from). Raises BaselineError."""
    tags = runner(["git", "-C", str(root), "tag", "--list", "v[0-9]*"]).split()
    path = root / BASELINE_FILE
    if path.exists():
        tag = read_baseline_file(path.read_text(encoding="utf-8"))
        if tag not in tags:
            raise BaselineError(
                f"{BASELINE_FILE} names '{tag}', which is not a tag in this "
                "repository"
            )
        return tag, f"named in {BASELINE_FILE}, in place of the latest tag"
    tag = latest_tag(tags)
    if tag is None:
        raise BaselineError("no vX.Y.Z tag found to use as the baseline")
    return tag, "the latest vX.Y.Z tag"


def baseline_main(root: Path, runner: Runner = run) -> int:
    try:
        tag, source = resolve_baseline(root, runner)
    except BaselineError as err:
        print(f"::error::{err}", file=sys.stderr)
        return 1
    except subprocess.CalledProcessError as err:
        print(f"::error::could not list the tags: {err}", file=sys.stderr)
        return 1
    print(f"Baseline {tag} ({source})", file=sys.stderr)
    print(tag)
    return 0


# ------------------------------------------------------------- packages


# The key cargo-semver-checks reads its configuration from, under
# `[package.metadata]` and `[workspace.metadata]`.
SEMVER_METADATA_KEY = "cargo-semver-checks"
# The target kinds cargo-semver-checks treats as a library it can check.
LIB_KINDS = frozenset({"lib", "rlib", "dylib", "cdylib", "staticlib"})
CRATE_NAME = re.compile(r"^[A-Za-z0-9_-]+$")


class PackagesError(Exception):
    """The crate list cannot be decided; the message says why."""


def cargo_metadata(root: Path) -> dict:
    """`cargo metadata --no-deps` for the workspace at `root`, run from there.

    Run from `root` so that cargo reads that tree's `.cargo/config.toml`, not
    the one in the directory the script was started from.
    """
    try:
        out = subprocess.run(
            ["cargo", "metadata", "--no-deps", "--format-version", "1", "--offline"],
            cwd=root,
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
        ).stdout
    except (OSError, subprocess.CalledProcessError) as err:
        detail = getattr(err, "stderr", "") or ""
        raise PackagesError(f"cargo metadata failed in {root}: {err}\n{detail}") from err
    meta = json.loads(out)
    if not isinstance(meta, dict) or not isinstance(meta.get("packages"), list):
        raise PackagesError(f"cargo metadata in {root} did not list packages")
    return meta


def workspace_members(meta: dict) -> dict[str, dict]:
    """The workspace's own packages, by name."""
    ids = set(meta.get("workspace_members") or [])
    return {p["name"]: p for p in meta["packages"] if p.get("id") in ids}


def is_published(package: dict) -> bool:
    """`publish = false` shows as an empty list; anything else may publish."""
    return package.get("publish") != []


def has_lib(package: dict) -> bool:
    return any(
        kind in LIB_KINDS
        for target in package.get("targets") or []
        for kind in target.get("kind") or []
    )


def semver_metadata(meta: dict) -> list[str]:
    """Every place a workspace manifest declares cargo-semver-checks config."""
    found = []
    # `cargo metadata` puts `[workspace.metadata]` at the top level, as
    # `metadata`; the tool reads the same field.
    workspace = meta.get("metadata")
    if isinstance(workspace, dict) and SEMVER_METADATA_KEY in workspace:
        root = meta.get("workspace_root", "the workspace root")
        found.append(f"[workspace.metadata.{SEMVER_METADATA_KEY}] in {root}/Cargo.toml")
    for name, package in sorted(workspace_members(meta).items()):
        metadata = package.get("metadata")
        if isinstance(metadata, dict) and SEMVER_METADATA_KEY in metadata:
            found.append(
                f"[package.metadata.{SEMVER_METADATA_KEY}] in {name} "
                f"({package.get('manifest_path')})"
            )
    return found


def decide_packages(base: dict, head: dict) -> tuple[bool, list[str], list[str]]:
    """Decide the crate list. Returns (passes, crates to check, lines to print).

    `base` and `head` are `cargo metadata` output for the base commit and the
    PR's checkout.
    """
    base_members = workspace_members(base)
    head_members = workspace_members(head)
    crates = sorted(name for name, p in base_members.items() if is_published(p))
    lines = []
    errors = []
    if not crates:
        errors.append(
            "the base commit publishes no workspace crate, so there is nothing "
            "to check against"
        )
    for name in crates:
        if not CRATE_NAME.match(name):
            errors.append(
                f"the base commit has a crate named '{name}', which is not a "
                "plain crate name"
            )
    lines.append("Crates the base commit publishes, all checked: " + ", ".join(crates))
    for name in crates:
        package = head_members.get(name)
        if package is None:
            errors.append(
                f"{name} is published on the base branch but is not a workspace "
                "member in this PR (dropped from `members`, excluded or "
                "renamed), so cargo-semver-checks would skip it"
            )
            continue
        if has_lib(base_members[name]) and not has_lib(package):
            errors.append(
                f"{name} has a library target on the base branch but none in "
                "this PR, so cargo-semver-checks would skip it"
            )
        if not is_published(package):
            # Checked anyway below, but once merged the next PR's base would
            # no longer list it, so un-publishing must not merge quietly.
            errors.append(
                f"{name} is published on the base branch but `publish = false` "
                "in this PR. Un-publishing a crate is a release decision for "
                "the owner, not something a PR can do on its own"
            )
    for where in semver_metadata(head):
        errors.append(
            f"{where} configures cargo-semver-checks, which can turn its lints "
            "off. No manifest may declare it"
        )
    for error in errors:
        lines.append(f"::error::{error}.")
    return not errors, crates, lines


def extract_tree(root: Path, rev: str, dest: Path) -> None:
    """Write the tree of commit `rev` into `dest/tree`.

    git writes the files itself, through a scratch index in `dest`, so the
    repository's own index and working tree are not touched.
    """
    env = {**os.environ, "GIT_INDEX_FILE": str(dest / "index")}
    for var in ("GIT_DIR", "GIT_WORK_TREE"):
        env.pop(var, None)
    try:
        for cmd in (
            ["read-tree", f"{rev}^{{commit}}"],
            ["checkout-index", "--all", f"--prefix={dest / 'tree'}/"],
        ):
            subprocess.run(
                ["git", "-C", str(root), *cmd], check=True, capture_output=True, env=env
            )
    except (OSError, subprocess.CalledProcessError) as err:
        raise PackagesError(f"could not read the base commit {rev}: {err}") from err


def symlinked_manifests(root: Path) -> list[str]:
    """Tracked `Cargo.toml` paths that are symlinks.

    The job's path filter keys on the path that changed. A manifest that is
    a symlink can change through its target, which the filter does not see.
    """
    try:
        out = subprocess.run(
            ["git", "-C", str(root), "ls-files", "--stage", "-z"],
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
        ).stdout
    except (OSError, subprocess.CalledProcessError) as err:
        raise PackagesError(f"could not list the tracked files: {err}") from err
    found = []
    for record in out.split("\0"):
        if not record:
            continue
        meta, _, path = record.partition("\t")
        name = path.rsplit("/", 1)[-1]
        if meta.split(" ")[0] == "120000" and name.lower() == "cargo.toml":
            found.append(path)
    return sorted(found)


def packages_main(root: Path, base_rev: str) -> int:
    if not SHA.fullmatch(base_rev):
        print(
            f"::error::the base must be a full commit SHA, got '{base_rev}'",
            file=sys.stderr,
        )
        return 1
    try:
        with tempfile.TemporaryDirectory(prefix="semver-base-") as tmp:
            extract_tree(root, base_rev, Path(tmp))
            base = cargo_metadata(Path(tmp) / "tree")
        head = cargo_metadata(root)
        links = symlinked_manifests(root)
    except (PackagesError, ValueError) as err:
        print(f"::error::{err}", file=sys.stderr)
        return 1
    ok, crates, lines = decide_packages(base, head)
    for path in links:
        ok = False
        lines.append(
            f"::error::{path} is a symlink. A manifest must be a regular file, "
            "so that a change to it starts the Public API job."
        )
    print("\n".join(lines), file=sys.stderr)
    if not ok:
        return 1
    print("\n".join(crates))
    return 0


def new_crates(tagged: dict, head: dict) -> list[str]:
    """Crates `head` publishes that are not workspace members in `tagged`.

    Both are `cargo metadata` output: the baseline tag's tree and the PR's
    checkout.
    """
    at_tag = workspace_members(tagged)
    return sorted(
        name
        for name, package in workspace_members(head).items()
        if is_published(package) and name not in at_tag
    )


def new_main(root: Path, tag: str) -> int:
    if not TAG.match(tag):
        print(f"::error::the baseline must be a vX.Y.Z tag, got '{tag}'", file=sys.stderr)
        return 1
    try:
        with tempfile.TemporaryDirectory(prefix="semver-tag-") as tmp:
            extract_tree(root, f"refs/tags/{tag}", Path(tmp))
            tagged = cargo_metadata(Path(tmp) / "tree")
        head = cargo_metadata(root)
    except (PackagesError, ValueError) as err:
        print(f"::error::{err}", file=sys.stderr)
        return 1
    crates = new_crates(tagged, head)
    if crates:
        print(
            f"Not in {tag}, so not checked until a tag ships them: " + ", ".join(crates),
            file=sys.stderr,
        )
        print("\n".join(crates))
    else:
        print(f"Every crate this checkout publishes is in {tag}", file=sys.stderr)
    return 0


def main(argv: list[str]) -> int:
    if argv == ["guard"]:
        return guard_main(dict(os.environ))
    if argv == ["baseline"]:
        return baseline_main(Path.cwd())
    if len(argv) == 2 and argv[0] == "packages":
        return packages_main(Path.cwd(), argv[1])
    if len(argv) == 2 and argv[0] == "new":
        return new_main(Path.cwd(), argv[1])
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

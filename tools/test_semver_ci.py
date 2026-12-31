#!/usr/bin/env python3
"""Self-test for `semver_ci.py`.

    python3 tools/test_semver_ci.py

`semver.yml` runs this on every PR, over the PR's copy of the script. The
guard cases are the ways a PR could change the Public API check (#1699): a
guarded file edited, renamed away, deleted, or hidden past the first page of
a long file list. The workflow job-name cases (#1825) run the real
`guard` command, with a stand-in `gh` serving the PR's files and blobs: a job
that takes a required check's name, spelled every way YAML and `${{ }}`
expressions allow, and workflow files the guard must refuse to read. They
need PyYAML, as the guard does. The baseline cases run against a real git repository with
real tags, since that is what the job reads. The packages cases (#1712) run
the script itself on a real git repository holding a small cargo workspace:
the base commit's manifests against a PR's, for each way a PR's manifests
could turn the check off. They need `cargo` on the path. The #1906 cases
cross-check `REQUIRED_CHECKS` against CONTRIBUTING.md's list of required
checks and the job names in each owning workflow. The #2637 cases find
every repo script the `REQUIRED_CHECKS` workflows run, and fail when one is
not in `GUARDED`. The last cases (#2657) fail when one of them is run
without `-I`, or puts a directory first on its module path, and (#2716)
when a guarded file runs `python3 -`, `-m` or `-c` without `-I`.
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import tomllib
from collections.abc import Callable
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parent))

from semver_ci import (  # noqa: E402
    GUARDED,
    LABEL,
    REQUIRED_CHECKS,
    BaselineError,
    baseline_main,
    fetch_pr_files,
    guard,
    guard_main,
    latest_tag,
    read_baseline_file,
)

# A git hook exports these, and they would point the baseline cases' `git`
# at the outer repository instead of the temporary one.
for var in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
    os.environ.pop(var, None)

failures = 0


def check(name: str, condition: bool, detail: str = "") -> None:
    global failures
    if condition:
        print(f"  ok   {name}")
    else:
        print(f"  FAIL {name}{': ' + detail if detail else ''}")
        failures += 1


def entry(path: str, status: str = "modified", previous: str | None = None) -> dict:
    e = {"filename": path, "status": status}
    if previous is not None:
        e["previous_filename"] = previous
    return e


def pages_of(files: list[dict], size: int = 100) -> list[list[dict]]:
    """Split a file list the way `gh api --paginate --slurp` returns it."""
    return [files[i : i + size] for i in range(0, len(files), size)] or [[]]


def fake_gh(files: list[dict], seen: list[list[str]] | None = None):
    def runner(cmd: list[str]) -> str:
        if seen is not None:
            seen.append(cmd)
        return json.dumps(pages_of(files))

    return runner


def run_guard_main(files: list[dict], labels: list[str], count: int | None = None):
    env = {
        "REPO": "owner/repo",
        "PR_NUMBER": "7",
        "LABELS": json.dumps(labels),
        "CHANGED_FILES": str(len(files) if count is None else count),
    }
    seen: list[list[str]] = []
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        rc = guard_main(env, fake_gh(files, seen))
    return rc, out.getvalue(), seen


print("guard")

rc, out, seen = run_guard_main([entry("crates/fieldglass-core/src/lib.rs")], [])
check("an unrelated file passes", rc == 0, out)
check("it says no guarded file was touched", "no guarded file" in out, out)
check(
    "the file list is fetched from every page, 100 at a time",
    seen
    and seen[0][:4] == ["gh", "api", "--paginate", "--slurp"]
    and seen[0][4] == "repos/owner/repo/pulls/7/files?per_page=100",
    repr(seen),
)

# Written out, so dropping a file from GUARDED fails here rather than
# shrinking the loop below with it.
check(
    "GUARDED is exactly the files the required checks it covers depend on",
    GUARDED
    == (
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
        # The scripts the required checks run (#2637).
        "tools/check_changelog_required.py",
        "tools/test_check_changelog_required.py",
        "tools/release_notes.py",
        "tools/check_nested_lockfiles.py",
        "tools/test_check_nested_lockfiles.py",
        "tools/aec_oracle.py",
        "tools/build_aec_fixtures.py",
        "scripts/verify.sh",
        "crates/fieldglass-perf/run.sh",
        "tools/check_perf_gate.py",
        "tools/fetch_perf_data.py",
        "crates/fieldglass-perf/corpus/generate.py",
        "crates/fieldglass-perf/report.py",
        "crates/fieldglass-perf/wasm/measure.mjs",
        # What the perf job installs and builds with (#2716).
        "crates/fieldglass-perf/requirements.txt",
        "crates/fieldglass-perf/rust-toolchain.toml",
        "tools/check_packaged_crate_tests.py",
        "crates/fieldglass-wasm/build.sh",
        "crates/fieldglass-wasm/pack.sh",
        "tools/check_js_api.py",
        "tools/check_wasm_bundle_size.py",
        "tools/check_native_declarations.py",
        "tools/with-window-manager.sh",
        "extension/scripts/smoke-native.cjs",
        # Hook scripts that hold a guarded gate, and a cargo config that can
        # redirect what the guarded perf harness runs (#2637 review).
        "tools/check_verified_kernels.py",
        "tools/test_check_verified_kernels.py",
        "tools/check_binaryen_pin.py",
        ".cargo/config.toml",
    ),
    repr(GUARDED),
)


def guarded_refusal(path: str, out: str) -> bool:
    """Whether `out` refuses `path` as a guarded file that needs the label."""
    touched = [line for line in out.splitlines() if line.startswith("Guarded files it touches: ")]
    return (
        len(touched) == 1
        and path in touched[0].split(": ", 1)[1].split(", ")
        and f"That needs the '{LABEL}' label" in out
    )


for path in GUARDED:
    rc, out, _ = run_guard_main([entry("README.md"), entry(path)], [])
    check(f"{path} without the label fails as a guarded file", rc == 1 and guarded_refusal(path, out), out)
    check(f"{path}: the failure names the file", path in out and "::error::" in out, out)
    if path.startswith(".github/workflows/"):
        # A workflow is read as well, so it needs the stand-in API; the
        # labeled cases for both run further down, through the real command.
        continue
    rc, out, _ = run_guard_main([entry(path)], ["breaking", LABEL])
    check(f"{path} with the label passes", rc == 0, out)
    check(f"{path}: a labeled pass is flagged for review", "::warning::" in out, out)

# The npm API check (#1871, #1913) is a required check a PR could edit and pass.
# Named here, not drawn from GUARDED, so dropping either file fails these.
for path in ("tools/check_release_api.py", "tools/test_check_release_api.py"):
    rc, out, _ = run_guard_main([entry("README.md"), entry(path)], [])
    check(f"{path} without the label fails", rc == 1 and guarded_refusal(path, out), out)
    rc, out, _ = run_guard_main([entry(path)], [LABEL])
    check(f"{path} with the label passes", rc == 0 and "::warning::" in out, out)
    renamed = {"filename": "tools/elsewhere.py", "previous_filename": path}
    rc, out, _ = run_guard_main([renamed], [])
    check(f"renaming {path} away without the label fails", rc == 1 and guarded_refusal(path, out), out)

rc, _, _ = run_guard_main([entry("tools/semver-release-type")], ["breaking"])
check("the 'breaking' label alone does not satisfy the guard", rc == 1)

rc, out, _ = run_guard_main(
    [entry("tools/old-setting", "renamed", previous="tools/semver-release-type")], []
)
check("a rename away from a guarded path fails", rc == 1, out)
check("the rename's guarded end is named", "tools/semver-release-type" in out, out)

rc, out, _ = run_guard_main(
    [entry(".github/workflows/semver.yml", "renamed", previous=".github/workflows/x.yml")],
    [],
)
check("a rename onto a guarded path fails", rc == 1, out)

rc, out, _ = run_guard_main([entry("tools/semver-baseline", "removed")], [])
check("deleting a guarded file fails", rc == 1, out)

rc, out, _ = run_guard_main([entry("tools/semver-baseline", "added")], [])
check("adding tools/semver-baseline fails", rc == 1, out)

rc, _, _ = run_guard_main([entry(".github/workflows/semver.yml.bak")], [])
check("a path that only starts like a guarded one passes", rc == 0)

rc, _, _ = run_guard_main([entry("sub/tools/semver-release-type")], [])
check("a guarded name in another directory passes", rc == 0)

# A file that changes what a guarded script runs without editing it (#2657).
# Python looks in a script's own directory first unless it runs with -I, and
# the scripts that import a sibling add that directory to their path; cargo
# reads a `.cargo/config.toml` in any directory it runs from. Written out, so
# none of them depends on what the guard computes.
for path, why in [
    ("tools/gettext.py", "a standard-library module name, as a module"),
    ("tools/shutil.py", "the module check_changelog_required.py's argparse reaches"),
    ("tools/json/__init__.py", "a standard-library module name, as a package"),
    ("tools/json/decoder.py", "a file inside such a package"),
    ("tools/Gettext.py", "a standard-library name in another case"),
    ("tools/ctypes.cpython-312-x86_64-linux-gnu.so", "a standard-library name, as an extension module"),
    ("tools/__pycache__/check_js_api.cpython-312.pyc", "a cached compile of a guarded script"),
    ("tools/__pycache__/README", "anything in __pycache__"),
    ("tools/__PyCache__/check_js_api.cpython-312.pyc", "__pycache__ in another case"),
    ("tools/check_js_api.pyc", "a compiled script beside its source"),
    ("tools/anything.PYO", "an optimized compiled module, in capitals"),
    ("tools/release_notes.cpython-312-x86_64-linux-gnu.so", "a guarded sibling as an extension module"),
    ("tools/release_notes/__init__.py", "a guarded sibling as a package"),
    ("crates/fieldglass-perf/json.py", "a standard-library name beside report.py"),
    ("crates/fieldglass-perf/corpus/gettext.py", "a standard-library name beside generate.py"),
    ("crates/fieldglass-perf/corpus/generate/__init__.py", "a guarded script's name as a package"),
    (".cargo/config", "the root cargo config's older name"),
    ("crates/fieldglass-perf/.cargo/config.toml", "a cargo config in a crate"),
    ("crates/fieldglass-core/fuzz/.cargo/config", "a nested cargo config's older name"),
    ("tools/.cargo/config.toml", "a cargo config under tools/"),
    ("rust-toolchain.toml", "a root rustup toolchain file"),
    ("rust-toolchain", "a root rustup toolchain file's older name"),
    ("crates/fieldglass-perf/rust-toolchain", "an older-name toolchain file beside the perf one, which rustup reads first"),
    ("crates/fieldglass-verify/rust-toolchain.toml", "a toolchain file in another crate"),
    ("crates/fieldglass-core/fuzz/Rust-Toolchain.TOML", "a toolchain file in another case"),
    # The forms Python imports as a module, each still matched (#2716).
    ("tools/json.pyw", "a standard-library name as Windows source"),
    ("tools/json.pyd", "a standard-library name as a Windows extension module"),
    ("tools/json.cp312-win_amd64.pyd", "a standard-library name as a tagged Windows extension module"),
    ("tools/json.abi3.so", "a standard-library name as a stable-ABI extension module"),
    ("tools/Json.PY", "a standard-library name with its ending in capitals"),
    ("tools/release_notes.pyd", "a guarded sibling as a Windows extension module"),
    ("tools/json/README.md", "any file in a directory with a standard-library name"),
    ("tools/json", "a standard-library name with no ending, which a symlink to a directory makes a package"),
    ("tools/release_notes", "a guarded sibling's name with no ending"),
    ("crates/fieldglass-perf/corpus/json.abi3.so", "a standard-library name as an extension module beside generate.py"),
]:
    for status in ("added", "modified", "removed"):
        rc, out, _ = run_guard_main([entry("README.md"), entry(path, status)], [])
        check(f"{status} {path} without the label fails ({why})", rc == 1 and guarded_refusal(path, out), out)
    check(f"{path}: the failure says why it counts", f"{path} counts as guarded: " in out, out)
    renamed = {"filename": path, "status": "renamed", "previous_filename": "tools/new_tool.py"}
    rc, out, _ = run_guard_main([renamed], [])
    check(f"renaming an ordinary file to {path} fails", rc == 1 and guarded_refusal(path, out), out)
    rc, out, _ = run_guard_main([entry(path, "added")], [LABEL])
    check(f"{path} with the label passes, flagged for review", rc == 0 and "::warning::" in out, out)

# The perf job's requirements and toolchain file are in GUARDED (#2716).
# Written out, so dropping either from GUARDED fails here as well as in the
# pin above.
for path in ("crates/fieldglass-perf/requirements.txt", "crates/fieldglass-perf/rust-toolchain.toml"):
    rc, out, _ = run_guard_main([entry(path)], [])
    check(f"changing {path} without the label fails", rc == 1 and guarded_refusal(path, out), out)

# What these rules must leave alone: an ordinary new tool, a standard-library
# name away from every guarded script, and names that only contain one.
for path, why in [
    ("tools/check_new_thing.py", "a real new tool with an ordinary name"),
    ("tools/test_check_new_thing.py", "its self-test"),
    ("tools/json_schema.py", "a name that starts with a standard-library name"),
    ("tools/my_json.py", "a name that ends with one"),
    ("tools/release_notes_extra.py", "a name that starts with a guarded sibling's"),
    ("tools/check_js_api_test.txt", "a guarded script's name with more after it"),
    ("crates/fieldglass-core/src/json.rs", "a standard-library name in a Rust crate"),
    ("extension/scripts/json.js", "a standard-library name beside no Python script"),
    ("crates/fieldglass-perf/src/main.rs", "the perf crate's own source"),
    ("crates/fieldglass-perf/wasm/measure.mjs.map", "a file in the perf crate's wasm directory"),
    ("docs/tools/gettext.py", "a standard-library name in another tools/ directory"),
    ("tests/json.rs", "a standard-library name in a top-level directory as long as tools/"),
    ("crates/fieldglass-core/cargo/config.toml", "a config.toml not under .cargo/"),
    ("crates/fieldglass-core/.cargo/config.toml.bak", "a backup beside a cargo config"),
    ("crates/fieldglass-core/.cargo/credentials.toml", "another file under .cargo/"),
    ("tools/pycache/x.pyc", "compiled Python a directory down, in no package"),
    # Not a module Python could import: no importable ending (#2716).
    ("tools/types.ts", "a standard-library name as a TypeScript file"),
    ("tools/check_js_api.md", "a guarded script's name as Markdown"),
    ("tools/json.md", "a standard-library name as Markdown"),
    ("tools/json.py.bak", "a backup of a standard-library-named module"),
    ("tools/json.pyi", "a type stub"),
    ("tools/release_notes.txt", "a guarded sibling's name as text"),
    ("crates/fieldglass-perf/json.txt", "a standard-library name as text beside report.py"),
    ("crates/fieldglass-perf/rust-toolchain.toml.bak", "a backup beside the toolchain file"),
    ("docs/rust-toolchain.md", "a page that only starts like a toolchain file"),
    ("crates/fieldglass-core/my-rust-toolchain.toml", "a name that only ends like one"),
]:
    rc, out, _ = run_guard_main([entry(path, "added")], [])
    check(f"{path} passes ({why})", rc == 0 and "no guarded file" in out, out)

# The guard skips a file beside a guarded script whose ending Python does
# not import (#2716). That is the one place it asks for less, so prove both
# halves. Every ending this interpreter's path finder tries is one the guard
# matches. And each skipped form, planted beside a script run without -I so
# its directory comes first, stays out of `import`: a standard-library name
# still loads the standard library, a sibling's name loads nothing. The same
# body as a `.py` file does take over, so the probe can see a takeover.
from importlib.machinery import all_suffixes  # noqa: E402

from semver_ci import IMPORTABLE_FILE, import_shadow  # noqa: E402

COMPILED = (".pyc", ".pyo")
for suffix in all_suffixes():
    check(f"the guard matches the import ending {suffix}", suffix.lower().endswith(IMPORTABLE_FILE + COMPILED), repr(IMPORTABLE_FILE))
# A form ending in `/` is a directory holding an `__init__.py`.
SKIPPED_FORMS = [".ts", ".md", ".txt", ".json", ".py.bak", ".pyi", ".pyx", ".pth", ".so.1", ".py~", ".d/", ".v2/"]
PROBE = """import json, sys
here = sys.path[0]
if json.__file__.startswith(here):
    raise SystemExit(f"json came from {json.__file__}")
try:
    import release_notes
except ModuleNotFoundError:
    pass
else:
    raise SystemExit(f"release_notes came from {release_notes.__file__}")
"""


def probe_with(form: str) -> subprocess.CompletedProcess:
    with tempfile.TemporaryDirectory() as tmp:
        for stem in ("json", "release_notes"):
            planted = Path(tmp) / f"{stem}{form}"
            if form.endswith("/"):
                planted.mkdir()
                planted = planted / "__init__.py"
            planted.write_text("raise SystemExit(7)\n", encoding="utf-8")
        (Path(tmp) / "probe.py").write_text(PROBE, encoding="utf-8")
        # -E and -s, not -I: the probe's directory must come first on the path.
        return subprocess.run([sys.executable, "-E", "-s", "probe.py"], cwd=tmp, capture_output=True, text=True, encoding="utf-8")


control = probe_with(".py")
check("a planted json.py takes over a script run without -I (the probe sees it)", control.returncode == 7, control.stderr)
# Why a name with no ending is not skipped: git lists a symlink as a file,
# and one named `json` that points at a directory is imported as a package.
with tempfile.TemporaryDirectory() as tmp:
    (Path(tmp) / "elsewhere").mkdir()
    (Path(tmp) / "elsewhere" / "__init__.py").write_text("raise SystemExit(7)\n", encoding="utf-8")
    (Path(tmp) / "here").mkdir()
    (Path(tmp) / "here" / "json").symlink_to("../elsewhere", target_is_directory=True)
    (Path(tmp) / "here" / "probe.py").write_text("import json\n", encoding="utf-8")
    linked = subprocess.run([sys.executable, "-E", "-s", "probe.py"], cwd=Path(tmp) / "here", capture_output=True, text=True, encoding="utf-8")
check("a symlink named json to a directory takes over (so tools/json is not skipped)", linked.returncode == 7, linked.stderr)
for form in SKIPPED_FORMS:
    for stem in ("json", "release_notes"):
        path = f"tools/{stem}{form}" + ("__init__.py" if form.endswith("/") else "")
        check(f"the guard skips {path}", import_shadow(path) is None)
    result = probe_with(form)
    check(f"Python imports no planted file ending {form!r}", result.returncode == 0, result.stdout + result.stderr)

many = [entry(f"crates/c/src/f{i}.rs") for i in range(250)]
rc, out, _ = run_guard_main(many + [entry("tools/semver_ci.py")], [])
check("a guarded file on the third page of 251 fails", rc == 1, out)
check("all 251 files were counted", "251 file(s)" in out, out)
rc, _, _ = run_guard_main(many, [])
check("250 unrelated files pass", rc == 0)

rc, out, _ = run_guard_main(many[:100], [], count=3500)
check("a PR with more files than the API lists fails closed", rc == 1, out)
check("the truncation is explained", "100 of the PR's 3500" in out, out)
rc, out, _ = run_guard_main(many[:99], [], count=100)
check("a listing exactly one file short fails closed", rc == 1, out)
rc, out, _ = run_guard_main(many[:100], [], count=100)
check("a listing exactly as long as the event's count passes", rc == 0, out)
rc, _, _ = run_guard_main(many[:100], [LABEL], count=3500)
check("the label clears a truncated listing", rc == 0)

ok, _ = guard([entry("tools/semver-baseline")], [], None)
check("no event count: the listing is taken as complete", ok is False)

out = io.StringIO()
with contextlib.redirect_stdout(out):
    rc = guard_main({"REPO": "o/r"}, fake_gh([]))
check("a missing PR number is an error", rc == 1, out.getvalue())

out = io.StringIO()
with contextlib.redirect_stdout(out):
    rc = guard_main(
        {"REPO": "o/r", "PR_NUMBER": "1", "LABELS": "{}", "CHANGED_FILES": "0"},
        fake_gh([]),
    )
check("labels that are not a list are an error", rc == 1, out.getvalue())


def failing_gh(cmd: list[str]) -> str:
    raise subprocess.CalledProcessError(1, cmd)


out = io.StringIO()
with contextlib.redirect_stdout(out):
    rc = guard_main(
        {"REPO": "o/r", "PR_NUMBER": "1", "LABELS": "[]", "CHANGED_FILES": "1"},
        failing_gh,
    )
check("an API failure fails the guard", rc == 1, out.getvalue())

check(
    "fetch_pr_files flattens pages in order",
    [e["filename"] for e in fetch_pr_files("o/r", "1", fake_gh(many[:205]))]
    == [e["filename"] for e in many[:205]],
)


def guard_env(changed: str | None) -> dict[str, str]:
    env = {"REPO": "o/r", "PR_NUMBER": "1", "LABELS": "[]"}
    if changed is not None:
        env["CHANGED_FILES"] = changed
    return env


for changed, why in [(None, "missing"), ("", "empty"), ("lots", "not a number"), ("-1", "negative")]:
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        rc = guard_main(guard_env(changed), fake_gh([entry("README.md")]))
    check(
        f"an event file count that is {why} fails closed",
        rc == 1 and "::error::" in out.getvalue(),
        out.getvalue(),
    )

for body, why in [
    ({"message": "Not Found"}, "an error object"),
    ([{"message": "page"}], "a page that is an object"),
    ([["README.md"]], "an entry that is not an object"),
]:
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        try:
            rc = guard_main(guard_env("1"), lambda cmd, b=body: json.dumps(b))
        except Exception as err:  # noqa: BLE001 - a traceback is the failure
            rc = f"raised {type(err).__name__}"
    check(
        f"an API reply that is {why} is a clean error",
        rc == 1 and "::error::" in out.getvalue(),
        f"{rc!r} {out.getvalue()}",
    )


print("guard: workflow job names")

# The real command, `python3 -I tools/semver_ci.py guard`, run as the guard
# job runs it, with a stand-in `gh` first on the PATH. The stand-in serves the
# PR's file listing and each workflow's blob, the two API calls the guard
# makes, from a JSON file, and fails any other call (#1825).
GUARD_SCRIPT = Path(__file__).resolve().parent / "semver_ci.py"
REPO_ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = REPO_ROOT / ".github" / "workflows"
PUBLIC_API = "Public API vs last tag"
GUARD_NAME = "Semver files need the semver-change label"
NPM_API = "npm API and extension contributions vs last tag"
SEMVER_YML = ".github/workflows/semver.yml"
GUARD_YML = ".github/workflows/semver-guard.yml"
RELEASE_API_YML = ".github/workflows/release-api.yml"
# Required since #2431 (owner decision, 2026-12-27), each with its workflow.
SELFTEST = "semver_ci.py self-test"
PERF = "gated cost tiers + report"
FUZZ = "Fuzz lockfiles summary"
AEC = "AEC oracle summary"
VERIFY = "Verify summary"
PERF_YML = ".github/workflows/perf.yml"
FUZZ_YML = ".github/workflows/fuzz.yml"
AEC_YML = ".github/workflows/aec-oracle.yml"
VERIFY_YML = ".github/workflows/verify.yml"
LATER = {SELFTEST: SEMVER_YML, PERF: PERF_YML, FUZZ: FUZZ_YML, AEC: AEC_YML, VERIFY: VERIFY_YML}
# Guarded since #1906: the rest of master's required checks, each with its
# workflow. Only changelog-required.yml of these is in GUARDED.
CI_YML = ".github/workflows/ci.yml"
CODEQL_YML = ".github/workflows/codeql.yml"
SEMGREP_YML = ".github/workflows/semgrep.yml"
CHANGELOG_YML = ".github/workflows/changelog-required.yml"
CHANGELOG = "CHANGELOG entry for shipped changes"
REST = {
    "Lint + test via pre-commit": CI_YML,
    "Build extension": CI_YML,
    "Analyze (rust)": CODEQL_YML,
    "Analyze (javascript-typescript)": CODEQL_YML,
    "Semgrep SAST": SEMGREP_YML,
    "wasm32 build, bundle size, decode benchmark": CI_YML,
    "Published crates' tests from the unpacked .crate": CI_YML,
    "Published crates build on the declared minimum Rust": CI_YML,
    "Color range agrees across hosts": CI_YML,
    CHANGELOG: CHANGELOG_YML,
}

# Written out, so dropping a check or moving it to another workflow fails here.
check(
    "REQUIRED_CHECKS is exactly the guarded required checks, each with its workflow",
    REQUIRED_CHECKS
    == {
        PUBLIC_API: SEMVER_YML,
        GUARD_NAME: GUARD_YML,
        NPM_API: RELEASE_API_YML,
        SELFTEST: SEMVER_YML,
        PERF: PERF_YML,
        FUZZ: FUZZ_YML,
        AEC: AEC_YML,
        VERIFY: VERIFY_YML,
        **REST,
    },
    repr(REQUIRED_CHECKS),
)
check("REQUIRED_CHECKS has 18 names", len(REQUIRED_CHECKS) == 18, repr(len(REQUIRED_CHECKS)))

FAKE_GH = """#!{python} -I
import json, sys
state = json.load(open({state!r}, encoding="utf-8"))
args = sys.argv[1:]
files = "repos/owner/repo/pulls/7/files?per_page=100"
if args == ["api", "--paginate", "--slurp", files]:
    print(json.dumps(state["pages"]))
elif args == ["api", "repos/owner/repo/pulls/7"]:
    if state["pull"] is None:
        sys.exit("gh: Server Error (HTTP 502)")
    print(json.dumps(state["pull"]))
elif len(args) == 2 and args[0] == "api" and args[1].startswith("repos/owner/repo/git/trees/"):
    tree = state["trees"].get(args[1].rsplit("/", 1)[1])
    if tree is None:
        sys.exit("gh: Not Found (HTTP 404)")
    print(json.dumps(tree))
elif len(args) == 2 and args[0] == "api" and args[1].startswith("repos/owner/repo/git/blobs/"):
    blob = state["blobs"].get(args[1].rsplit("/", 1)[1])
    if blob is None:
        sys.exit("gh: Not Found (HTTP 404)")
    print(json.dumps(blob))
else:
    sys.exit("unexpected gh call: " + repr(args))
"""


def blob_sha(data: bytes) -> str:
    """A blob id for `data`, in the shape of a SHA-256 repository's."""
    import hashlib

    return hashlib.sha256(b"blob %d\0" % len(data) + data).hexdigest()


def run_guard(
    workflows: dict[str, bytes | str | None],
    labels: list[str] = (),
    others: list[dict] = (),
    blobs: dict[str, dict] | None = None,
    flags: tuple[str, ...] = (),
    modes: dict[str, str] | None = None,
    tamper: Callable[[dict], None] | None = None,
) -> tuple[int, str]:
    """Run the real guard over a PR that changes `workflows` (path -> new
    content; None is a deletion) and the file entries in `others`.

    The PR's head commit holds every file it adds or changes, under the
    blob SHA its entry lists, as a regular file unless `modes` says
    otherwise. `tamper` may change the stand-in API's state first."""
    files = list(others)
    served = dict(blobs or {})
    for path, content in workflows.items():
        if content is None:
            files.append({"filename": path, "status": "removed", "sha": "0" * 40})
            continue
        data = content.encode("utf-8") if isinstance(content, str) else content
        sha = blob_sha(data)
        files.append({"filename": path, "status": "added", "sha": sha})
        served.setdefault(
            sha,
            {
                "sha": sha,
                "size": len(data),
                "encoding": "base64",
                "content": __import__("base64").encodebytes(data).decode("ascii"),
            },
        )
    head = "1" * 40
    root: dict = {}
    for f in files:
        if f.get("status") == "removed" or not isinstance(f.get("filename"), str):
            continue
        *dirs, leaf = f["filename"].split("/")
        node = root
        for d in dirs:
            node = node.setdefault(d, {})
        node[leaf] = ((modes or {}).get(f["filename"], "100644"), f.get("sha"))
    trees: dict[str, dict] = {}

    def tree_of(node: dict, prefix: str) -> str:
        import hashlib

        sha = head if not prefix else hashlib.sha256(prefix.encode("utf-8")).hexdigest()
        entries = []
        for name, child in sorted(node.items()):
            if isinstance(child, dict):
                entries.append({"path": name, "mode": "040000", "type": "tree", "sha": tree_of(child, f"{prefix}/{name}")})
            else:
                mode, blob = child
                entries.append({"path": name, "mode": mode, "type": "blob", "sha": blob})
        trees[sha] = {"sha": sha, "tree": entries, "truncated": False}
        return sha

    tree_of(root, "")
    state_data = {"pages": pages_of(files), "blobs": served, "pull": {"head": {"sha": head}}, "trees": trees}
    if tamper is not None:
        tamper(state_data)
    with tempfile.TemporaryDirectory() as tmp:
        state = Path(tmp) / "state.json"
        state.write_text(json.dumps(state_data), encoding="utf-8")
        gh = Path(tmp) / "gh"
        gh.write_text(FAKE_GH.format(python=sys.executable, state=str(state)), encoding="utf-8")
        gh.chmod(0o755)
        env = {
            "PATH": f"{tmp}{os.pathsep}{os.environ.get('PATH', '')}",
            "GH_TOKEN": "unused",
            "REPO": "owner/repo",
            "PR_NUMBER": "7",
            "CHANGED_FILES": str(len(files)),
            "LABELS": json.dumps(list(labels)),
        }
        proc = subprocess.run(
            [sys.executable, "-I", *flags, str(GUARD_SCRIPT), "guard"],
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=120,
        )
    return proc.returncode, proc.stdout + proc.stderr


def workflow(jobs: str, top: str = "") -> str:
    return f"name: CI\non: [pull_request]\n{top}jobs:\n{jobs}"


def job(job_id: str, name: str | None = None) -> str:
    named = f"    name: {name}\n" if name is not None else ""
    return f"  {job_id}:\n{named}    runs-on: ubuntu-latest\n    steps:\n      - run: true\n"


def check_clash(why: str, result: tuple[int, str], *needles: str) -> None:
    rc, out = result
    check(f"{why}: fails", rc == 1, out)
    check(
        f"{why}: the error names the file and the check",
        all(n in out for n in needles) and "::error::" in out,
        out,
    )


NEW = ".github/workflows/new.yml"

# The guard job runs the runner's system python3 with -I and installs
# nothing, so PyYAML must come with it. This job runs on the same image.
yaml_check = subprocess.run(
    [sys.executable, "-I", "-c", "import yaml"], capture_output=True, text=True, encoding="utf-8"
)
check("PyYAML imports under python3 -I, as the guard runs it", yaml_check.returncode == 0, yaml_check.stderr)

# Acceptance: a job named like either required check, in a new workflow.
for name in (PUBLIC_API, GUARD_NAME):
    for labels in ([], [LABEL]):
        with_label = " with the label" if labels else ""
        check_clash(
            f"a new workflow with a job named '{name}'{with_label}",
            run_guard({NEW: workflow(job("stand-in", name))}, labels),
            NEW,
            name,
        )

# Acceptance: a matrix or expression name that could render to either.
for name, renders in [
    ("${{ matrix.check }}", PUBLIC_API),
    ("'${{ matrix.a }} ${{ matrix.b }}'", GUARD_NAME),
    ("Public ${{ matrix.word }} last tag", PUBLIC_API),
    ("Semver files need the ${{ inputs.what }}", GUARD_NAME),
    ("\"${{ format('{0} API vs last tag', 'Public') }}\"", PUBLIC_API),
    ("'Public API vs last tag${{ matrix.empty }}'", PUBLIC_API),
    ("Public API vs ${{ unclosed", PUBLIC_API),
    ("\"${{ '}}' }}Public API vs last tag\"", PUBLIC_API),
    ("\"${{ '}}' && 'Public API vs last tag' }}\"", PUBLIC_API),
    ("'${{ \"}}\" }}Public API vs last tag'", PUBLIC_API),
    ("\"${{ 'it''s }}' }}Public API vs last tag\"", PUBLIC_API),
]:
    rc, out = run_guard({NEW: workflow(job("stand-in", name))})
    check_clash(f"an expression name {name}", (rc, out), NEW, renders)
    check(f"{name}: called an expression", "could render to" in out, out)

stand_in = workflow(job("stand-in", PUBLIC_API).replace(
    "    runs-on:", "    strategy:\n      matrix:\n        os: [a, b]\n    runs-on:"
))
check_clash("a matrix job named like the check", run_guard({NEW: stand_in}), NEW, PUBLIC_API)

# The same name spelled every way YAML and GitHub allow.
for why, text in [
    ("a job id with no name", workflow(job(f'"{PUBLIC_API}"'))),
    ("double quotes with escapes", workflow(job("x", '"Public\\x20API\\u0020vs last\\ttag"'))),
    ("single quotes", workflow(job("x", f"'{PUBLIC_API}'"))),
    ("a folded scalar", workflow(job("x", ">-\n      Public API\n      vs last tag"))),
    ("a literal scalar", workflow(job("x", "|\n      Public API vs last tag"))),
    ("another case", workflow(job("x", PUBLIC_API.upper()))),
    ("extra whitespace", workflow(job("x", "'  Public  API vs last tag '"))),
    ("a `Name:` key", workflow(job("x").replace("    runs-on", f"    Name: {PUBLIC_API}\n    runs-on"))),
    ("a `Jobs:` key", workflow(job("x", PUBLIC_API)).replace("\njobs:", "\nJobs:")),
    (
        "an alias",
        workflow(job("x", "*n"), top=f"env:\n  N: &n {PUBLIC_API}\n"),
    ),
    ("flow style", f'on: push\njobs: {{x: {{name: "{PUBLIC_API}", runs-on: u, steps: []}}}}\n'),
    (
        "JSON",
        json.dumps({"on": "push", "jobs": {"x": {"name": PUBLIC_API, "runs-on": "u"}}}),
    ),
    ("a !!str tag", workflow(job("x", f"!!str {PUBLIC_API}"))),
    ("a UTF-16 file", workflow(job("x", PUBLIC_API)).encode("utf-16")),
]:
    check_clash(f"{why}", run_guard({NEW: text}), NEW, PUBLIC_API)

for path in (
    ".github/workflows/new.yaml",
    ".github/workflows/NEW.YML",
    ".github/workflows/sub/dir.yml",
    ".GitHub/Workflows/new.yml",
):
    check_clash(f"a workflow at {path}", run_guard({path: workflow(job("x", PUBLIC_API))}), path)

# The owner workflows: each name once, in its own file. Those in GUARDED
# need the label for an ordinary change, and it clears only that; ci.yml,
# codeql.yml and semgrep.yml are not guarded, so they need no label.
semver_text = (WORKFLOWS / "semver.yml").read_text(encoding="utf-8")
guard_text = (WORKFLOWS / "semver-guard.yml").read_text(encoding="utf-8")
release_api_text = (WORKFLOWS / "release-api.yml").read_text(encoding="utf-8")
later_texts = {
    path: (REPO_ROOT / path).read_text(encoding="utf-8") for path in (PERF_YML, FUZZ_YML, AEC_YML, VERIFY_YML)
}
changelog_text = (REPO_ROOT / CHANGELOG_YML).read_text(encoding="utf-8")
owners = (
    (SEMVER_YML, semver_text),
    (GUARD_YML, guard_text),
    (RELEASE_API_YML, release_api_text),
    *later_texts.items(),
    (CHANGELOG_YML, changelog_text),
)
# The owners that are not guarded: an ordinary change to one needs no label.
unguarded_texts = {
    path: (REPO_ROOT / path).read_text(encoding="utf-8") for path in (CI_YML, CODEQL_YML, SEMGREP_YML)
}
rc, out = run_guard(dict(owners), [LABEL])
check("the owner workflows as they are pass with the label", rc == 0, out)
check("...and only for the label", "::error::" not in out, out)
for path, text in owners:
    rc, out = run_guard({path: text}, [])
    check(f"{path} as it is still needs the label", rc == 1 and guarded_refusal(path, out), out)
    rc, out = run_guard({path: text}, [LABEL])
    check(f"{path} as it is passes with the label", rc == 0 and "::warning::" in out, out)
check_clash(
    "semver.yml taking the guard's name, even with the label",
    run_guard({SEMVER_YML: semver_text + job("second", GUARD_NAME)}, [LABEL]),
    SEMVER_YML,
    GUARD_NAME,
)
check_clash(
    "a second job named like the check in its own workflow",
    run_guard({SEMVER_YML: semver_text + job("second", PUBLIC_API)}, [LABEL]),
    SEMVER_YML,
    "`second`",
)
# The npm API check (#2223): only release-api.yml may define it. A job of
# that name anywhere else, ci.yml included, fails even with the label.
for path in (".github/workflows/ci.yml", NEW):
    check_clash(
        f"a job named like the npm API check in {path}, even with the label",
        run_guard({path: workflow(job("release-api", NPM_API))}, [LABEL]),
        path,
        NPM_API,
    )
check_clash(
    "a second job named like the npm API check in release-api.yml",
    run_guard({RELEASE_API_YML: release_api_text + job("second", NPM_API)}, [LABEL]),
    RELEASE_API_YML,
    "`second`",
)
# The checks required since #2431: each only in its own workflow, once. A
# summary job of the same name in a sibling workflow, or a second one in its
# own, fails even with the label.
for name, owner in LATER.items():
    for path in (".github/workflows/ci.yml", NEW, *(p for p in later_texts if p != owner)):
        check_clash(
            f"a job named '{name}' in {path}, even with the label",
            run_guard({path: workflow(job("summary", name))}, [LABEL]),
            path,
            name,
        )
    text = semver_text if owner == SEMVER_YML else later_texts[owner]
    check_clash(
        f"a second job named '{name}' in {owner}",
        run_guard({owner: text + job("second", name)}, [LABEL]),
        owner,
        "`second`",
    )
# The rest of master's required checks (#1906). A job of each name in a new
# workflow, or in another required check's workflow, fails with or without
# the label; so does a second job of that name in its own workflow.
owner_texts = {**dict(owners), **unguarded_texts}
for name, owner in REST.items():
    for path in (NEW, CI_YML if owner != CI_YML else CODEQL_YML):
        for labels in ([], [LABEL]):
            with_label = " with the label" if labels else ""
            check_clash(
                f"a job named '{name}' in {path}{with_label}",
                run_guard({path: workflow(job("stand-in", name))}, labels),
                path,
                name,
            )
    check_clash(
        f"a second job named '{name}' in {owner}",
        run_guard({owner: owner_texts[owner] + job("second", name)}, [LABEL]),
        owner,
        "`second`",
    )
# CodeQL's one matrix job posts both Analyze checks. Copied anywhere else, it
# could post either; beside it in codeql.yml, a plain job of either name is a
# second job.
analyze = workflow(
    "  analyze:\n    name: Analyze (${{ matrix.language }})\n"
    "    strategy:\n      matrix:\n        language: [rust, javascript-typescript]\n"
    "    runs-on: ubuntu-latest\n    steps:\n      - run: true\n"
)
rc, out = run_guard({NEW: analyze}, [LABEL])
check_clash("CodeQL's matrix job in a new workflow", (rc, out), NEW, "Analyze (rust)", "Analyze (javascript-typescript)")
check("...called an expression", "could render to" in out, out)
for name in ("Analyze (rust)", "Analyze (javascript-typescript)"):
    check_clash(
        f"a plain job named '{name}' beside the matrix job in codeql.yml",
        run_guard({CODEQL_YML: unguarded_texts[CODEQL_YML] + job("plain", name)}),
        CODEQL_YML,
        "`analyze`, `plain`",
    )


def matrix_job(job_id: str, name: str | None, strategy: str = "matrix:\n        language: [rust]") -> str:
    """A job with a matrix and a name, or none, that reads no matrix value."""
    named = f"    name: {name}\n" if name is not None else ""
    return f"  {job_id}:\n{named}    strategy:\n      {strategy}\n    runs-on: ubuntu-latest\n    steps:\n      - run: true\n"


# GitHub posts a matrix job whose name reads no matrix value as the name
# followed by its values, `Analyze (rust)`. Each of these could post one of
# the Analyze checks.
for why, text in [
    ("a matrix job with the id `Analyze` and no name", workflow(matrix_job("Analyze", None))),
    ("a matrix job named `Analyze`", workflow(matrix_job("x", "Analyze"))),
    ("a matrix job named `Analyze` with an expression for its matrix", workflow(matrix_job("x", "Analyze", "matrix: ${{ fromJSON(inputs.m) }}"))),
    ("a matrix job named `Analyze` under a `Strategy:` key", workflow(matrix_job("x", "Analyze").replace("    strategy:", "    Strategy:"))),
]:
    for labels in ([], [LABEL]):
        rc, out = run_guard({NEW: text}, labels)
        check_clash(f"{why}{' with the label' if labels else ''}", (rc, out), NEW, "Analyze (rust)")
        check(f"{why}: says it runs a matrix", "runs a matrix" in out, out)
check_clash(
    "a second matrix job named `Analyze` in codeql.yml",
    run_guard({CODEQL_YML: unguarded_texts[CODEQL_YML] + matrix_job("extra", "Analyze")}),
    CODEQL_YML,
    "`analyze`, `extra`",
)
for why, text in [
    ("a job named `Analyze` with no matrix", workflow(job("x", "Analyze"))),
    ("a job named `Analyze` with a strategy but no matrix", workflow(matrix_job("x", "Analyze", "fail-fast: false"))),
]:
    rc, out = run_guard({NEW: text})
    check(f"{why} passes", rc == 0, out)

for path, text in unguarded_texts.items():
    rc, out = run_guard({path: text})
    check(f"{path} as it is passes with no label", rc == 0, out)
    check(f"{path}: nothing flagged", "::error::" not in out and "::warning::" not in out, out)

check_clash(
    "a rename of the owner workflow keeps its job",
    run_guard(
        {".github/workflows/api.yml": semver_text},
        [LABEL],
        others=[],
    ),
    ".github/workflows/api.yml",
    PUBLIC_API,
)

# Acceptance: ordinary workflow changes pass with no label.
ci_text = (WORKFLOWS / "ci.yml").read_text(encoding="utf-8")
bumped = ci_text.replace(
    "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1",
    "actions/checkout@0123456789abcdef0123456789abcdef01234567 # v7.0.2",
)
check("the Dependabot-style bump changes ci.yml", bumped != ci_text)
rc, out = run_guard({".github/workflows/ci.yml": bumped})
check("a Dependabot-style `uses:` pin bump passes with no label", rc == 0, out)
check("...with nothing flagged", "::error::" not in out and "::warning::" not in out, out)
rc, out = run_guard({NEW: workflow(job("lint", "Lint the docs") + job("other"))})
check("a new unrelated job passes with no label", rc == 0, out)
for name in (
    "Public API vs last tag (extra)",
    "Build (${{ matrix.target }})",
    "${{ matrix.os }} / ${{ matrix.target }}",
    "Public API",
    "'Public API vs last tag ${{ matrix.os }} x'",
):
    rc, out = run_guard({NEW: workflow(job("x", name))})
    check(f"a name that cannot render to a check passes: {name}", rc == 0, out)
rc, out = run_guard({NEW: None})
check("deleting a workflow passes; it is not fetched", rc == 0, out)
rc, out = run_guard({".github/workflows/notes.md": "Public API vs last tag"})
check("a non-YAML file beside the workflows is not read", rc == 0, out)
everything = {
    f".github/workflows/{p.name}": p.read_bytes()
    for p in sorted(WORKFLOWS.iterdir())
    if p.suffix in (".yml", ".yaml") and f".github/workflows/{p.name}" not in REQUIRED_CHECKS.values()
}
check("the repository has other workflows", len(everything) >= 5, repr(everything.keys()))
rc, out = run_guard(everything)
check("every other workflow in the repository passes as a change", rc == 0, out)
# Master passes the guard: every workflow in the repository at once, as one
# change, clashes with nothing. Without the label it fails only for the
# guarded ones.
whole = {f".github/workflows/{p.name}": p.read_bytes() for p in sorted(WORKFLOWS.iterdir()) if p.suffix in (".yml", ".yaml")}
check("the whole repository holds every owner workflow", set(REQUIRED_CHECKS.values()) <= set(whole), repr(whole.keys()))
rc, out = run_guard(whole, [LABEL])
check("every workflow in the repository passes at once with the label", rc == 0 and "::error::" not in out, out)
rc, out = run_guard(whole)
check(
    "...and without it fails only as guarded files",
    rc == 1 and "required check" not in out and "That needs the" in out,
    out,
)

# A workflow the guard cannot read fails closed, and the label clears it.
deep = "on: push\njobs:\n  x:\n    name: " + "[" * 20000 + "]" * 20000 + "\n"
for why, content, blobs in [
    ("not UTF-8", workflow(job("x", "caf\xe9")).encode("latin-1"), None),
    ("a NUL byte", workflow(job("x", "a\0b")), None),
    ("two documents", workflow(job("x")) + "---\n" + workflow(job("y")), None),
    ("a name key twice", workflow(job("x", "ok").replace("    runs-on", f"    name: {PUBLIC_API}\n    runs-on")), None),
    ("a name key twice, differently cased", workflow(job("x", "ok").replace("    runs-on", f"    NAME: {PUBLIC_API}\n    runs-on")), None),
    ("a job id twice", workflow(job("x", PUBLIC_API) + job("x", "ok")), None),
    ("not a mapping", "- just\n- a list\n", None),
    ("nothing in it", "", None),
    ("only a comment", "# jobs:\n", None),
    ("no jobs", "on: push\n", None),
    ("jobs that are a list", "on: push\njobs:\n  - x\n", None),
    ("a job that is a string", "on: push\njobs:\n  x: hi\n", None),
    ("a name that is a list", workflow(job("x", "[a, b]")), None),
    ("a Python tag", workflow(job("x", "!!python/object:os.system x")), None),
    ("a Python tuple", workflow(job("x", "!!python/tuple [a, b]")), None),
    ("an unknown tag", workflow(job("x", f"!custom {PUBLIC_API}")), None),
    ("unclosed quotes", workflow(job("x", '"Public API')), None),
    ("deep nesting", deep, None),
    (
        "a merge key, which GitHub refuses",
        workflow(
            "  x:\n    <<: *base\n    steps:\n      - run: true\n",
            top=f"x-base: &base\n  name: {PUBLIC_API}\n  runs-on: ubuntu-latest\n",
        ),
        None,
    ),
    ("a key that is not text", workflow(job("x").replace("    runs-on", "    !!binary bmFtZQ==: x\n    runs-on")), None),
    ("a name that is bytes", workflow(job("x", "!!binary UHVibGljIEFQSQ==")), None),
    ("257 jobs", workflow("".join(job(f"j{i}") for i in range(257))), None),
    ("over 1 MiB", workflow(job("x")) + "#" * (1024 * 1024) + "\n", None),
]:
    rc, out = run_guard({NEW: content})
    check(f"a workflow with {why} fails closed", rc == 1 and NEW in out and "::error::" in out, out)
    check(f"{why}: it says it could not read it", "could not read the workflow" in out, out)
    rc, out = run_guard({NEW: content}, [LABEL])
    check(f"{why}: the label clears it, with a warning", rc == 0 and "::warning::" in out, out)

# Each reply below would read as a clean workflow if the guard skipped the
# check that refuses it.
clean = workflow(job("x", "Lint")).encode("utf-8")
clean_b64 = __import__("base64").b64encode(clean).decode("ascii")
for why, entry_, blobs in [
    ("no blob SHA", {"filename": NEW, "status": "added"}, {}),
    ("a blob the API does not have", {"filename": NEW, "status": "added", "sha": "a" * 40}, {}),
    (
        "a blob that is not marked base64",
        {"filename": NEW, "status": "modified", "sha": "b" * 40},
        {"b" * 40: {"size": len(clean), "encoding": "utf-8", "content": clean_b64}},
    ),
    (
        "a blob whose size is wrong",
        {"filename": NEW, "status": "modified", "sha": "c" * 40},
        {"c" * 40: {"size": len(clean) + 1, "encoding": "base64", "content": clean_b64}},
    ),
    (
        "a blob with no size",
        {"filename": NEW, "status": "modified", "sha": "e" * 40},
        {"e" * 40: {"size": True, "encoding": "base64", "content": clean_b64}},
    ),
    (
        "a blob the API says is too large",
        {"filename": NEW, "status": "modified", "sha": "d" * 40},
        {"d" * 40: {"size": 10**8, "encoding": "base64", "content": ""}},
    ),
    (
        "a SHA that is not hex",
        {"filename": NEW, "status": "modified", "sha": "../../pulls"},
        {"pulls": {"size": len(clean), "encoding": "base64", "content": clean_b64}},
    ),
]:
    # A listed SHA that is no SHA can't match the head commit's, so those
    # fail at the mode check, before any blob is fetched.
    rc, out = run_guard({}, others=[entry_], blobs=blobs)
    refused = "could not read the workflow" in out or "cannot tell whether" in out
    check(f"{why} fails closed", rc == 1 and refused, out)

# Many aliases of aliases are built by reference, not copied out.
laughs = "on: push\nx-0: &a0 [lol]\n" + "".join(
    f"x-{i}: &a{i} [" + ", ".join([f"*a{i - 1}"] * 9) + "]\n" for i in range(1, 12)
)
import time  # noqa: E402

started = time.monotonic()
rc, out = run_guard({NEW: laughs + workflow(job("x", PUBLIC_API)).split("\n", 2)[2]})
check("a billion-laughs file is read quickly", time.monotonic() - started < 60, out)
check_clash("...and its clash is still found", (rc, out), NEW, PUBLIC_API)

# A long name of many expressions is matched in linear time, not by
# backtracking over every way to split the check's name among them.
started = time.monotonic()
long_name = "'" + "${{ a }} a " * 40000 + "${{ b }}'"
rc, out = run_guard({NEW: workflow(job("x", long_name))})
check("a long name of many expressions is matched quickly", time.monotonic() - started < 60, out)
check("...and passes: no check has 40,000 a's", rc == 0, out)
started = time.monotonic()
rc, out = run_guard({NEW: workflow(job("x", "'" + "${{ a }} " * 40000 + "'"))})
check("a long name of only expressions is matched quickly", time.monotonic() - started < 60, out)
check_clash("...and is a clash", (rc, out), NEW, PUBLIC_API)

# One anchor with many keys, aliased as every job: refused past GitHub's 256
# jobs, and read once per mapping below it, so the run time stays bounded.
anchor = "x-a: &a {" + ", ".join(f"k{i}: 1" for i in range(50000)) + "}\n"
for jobs, passes in [(40000, False), (256, True)]:
    started = time.monotonic()
    fanned = anchor + "on: push\njobs:\n" + "".join(f"  j{i}: *a\n" for i in range(jobs))
    rc, out = run_guard({NEW: fanned})
    check(f"{jobs} jobs aliasing one 50,000-key mapping run quickly", time.monotonic() - started < 120, out)
    if passes:
        check(f"...and {jobs} jobs are read: no clash", rc == 0, out)
    else:
        check(f"...and {jobs} jobs are refused", rc == 1 and "256 jobs" in out, out)

# A file that is one plain value, as a symlink's blob often is, is refused
# even where the head commit calls it a regular file: the second line of
# defense behind the mode check below. No label clears it.
for labels in ([], [LABEL]):
    rc, out = run_guard({NEW: "../../shared/ci.yml"}, labels)
    with_label = " with the label" if labels else ""
    check(f"a workflow that is one plain value fails{with_label}", rc == 1 and "single value" in out, out)
    check(f"...and it says the label does not clear it{with_label}", "does not clear" in out, out)

# The guard reads the mode from the head commit's tree, not the blob: a
# symlink's target can be any text, even `jobs: {}`, which parses as a valid
# empty workflow while GitHub would read the file it points to.
for why, content, mode, passes in [
    ("a symlink whose target reads as a workflow", "jobs: {}", "120000", False),
    ("a symlink to a plain path", "../../shared/ci.yml", "120000", False),
    ("a submodule", "jobs: {}", "160000", False),
    ("a regular file", "jobs: {}", "100644", True),
    ("an executable file", "jobs: {}", "100755", True),
]:
    for labels in ([], [LABEL]):
        with_label = " with the label" if labels else ""
        rc, out = run_guard({NEW: content}, labels, modes={NEW: mode})
        if passes:
            check(f"{why} passes{with_label}", rc == 0, out)
        else:
            check(
                f"{why} fails{with_label}",
                rc == 1 and NEW in out and "regular file" in out and "does not clear" in out,
                out,
            )
rc, out = run_guard({NEW: "jobs: {}"}, modes={NEW: "120000"})
check("a symlink is named as one", "it is a symlink" in out, out)

# When the guard can't read the mode, or the head holds another blob, it
# fails closed, and the label does not clear that either.
def drop_pull(state: dict) -> None:
    state["pull"] = None


def bad_head(state: dict) -> None:
    # The stand-in serves the head's tree under the bad SHA too, so only the
    # SHA check can refuse it.
    state["pull"] = {"head": {"sha": "1" * 40 + "\n"}}
    state["trees"]["1" * 40 + "\n"] = state["trees"]["1" * 40]


def truncate(state: dict) -> None:
    for tree in state["trees"].values():
        tree["truncated"] = True


def no_truncated_key(state: dict) -> None:
    # Only an explicit `false` says the tree is whole.
    for tree in state["trees"].values():
        del tree["truncated"]


def lose_trees(state: dict) -> None:
    state["trees"] = {}


def other_blob(state: dict) -> None:
    for tree in state["trees"].values():
        for e in tree["tree"]:
            if e["type"] == "blob":
                e["sha"] = "9" * 64


def symlinked_dir(state: dict) -> None:
    for tree in state["trees"].values():
        for e in tree["tree"]:
            if e["type"] == "tree":
                e["mode"], e["type"] = "120000", "blob"


for why, tamper in [
    ("the API can't give the PR's head", drop_pull),
    ("a head SHA that is not a SHA", bad_head),
    ("a truncated tree", truncate),
    ("a tree reply that doesn't say whether it is truncated", no_truncated_key),
    ("a tree the API does not have", lose_trees),
    ("a head blob other than the listed one", other_blob),
    ("a directory on the path that is not a directory", symlinked_dir),
]:
    for labels in ([], [LABEL]):
        with_label = " with the label" if labels else ""
        rc, out = run_guard({NEW: workflow(job("x", "Lint"))}, labels, tamper=tamper)
        check(f"{why} fails closed{with_label}", rc == 1 and NEW in out and "does not clear" in out, out)

# A blob SHA with a trailing newline is not a SHA, even where the API would
# serve something under it.
rc, out = run_guard(
    {},
    others=[{"filename": NEW, "status": "modified", "sha": "f" * 40 + "\n"}],
    blobs={"f" * 40 + "\n": {"size": len(clean), "encoding": "base64", "content": clean_b64}},
)
check("a blob SHA with a trailing newline fails closed", rc == 1 and "cannot tell whether" in out, out)

# Without PyYAML the guard cannot read any workflow. That is the runner's
# fault, so it fails every PR that changes one, and the label does not clear
# it. `-S` leaves site-packages off the path, so PyYAML can't be imported.
no_yaml = subprocess.run(
    [sys.executable, "-I", "-S", "-c", "import yaml"], capture_output=True, text=True, encoding="utf-8"
)
check("python3 -I -S cannot import PyYAML (so the next cases mean something)", no_yaml.returncode != 0)
for labels in ([], [LABEL]):
    rc, out = run_guard({NEW: workflow(job("x", PUBLIC_API))}, labels, flags=("-S",))
    with_label = " with the label" if labels else ""
    check(
        f"no PyYAML: a workflow change fails{with_label}",
        rc == 1 and "no working PyYAML" in out and "does not clear" in out,
        out,
    )
    rc, out = run_guard({NEW: workflow(job("x", "Lint"))}, labels, flags=("-S",))
    check(f"no PyYAML: even a clean workflow change fails{with_label}", rc == 1, out)
rc, out = run_guard({}, others=[entry("README.md")], flags=("-S",))
check("no PyYAML: a PR with no workflow change still passes", rc == 0, out)


print("workflows")

# The checkout the semver.yml jobs run is the PR's, so how they call Python
# and cargo is part of what the guard protects. Pin the parts the #1699
# review showed a PR could subvert from an unguarded file.
for name in ("semver.yml", "semver-guard.yml", "release-api.yml"):
    text = (WORKFLOWS / name).read_text(encoding="utf-8")
    calls = [
        line.strip()
        for line in text.splitlines()
        if re.search(r"\bpython3?\b", line) and not line.lstrip().startswith("#")
    ]
    check(f"{name} runs Python", bool(calls), name)
    for call in calls:
        check(
            f"{name}: Python runs isolated (-I): {call}",
            re.search(r"\bpython3 -I tools/", call) is not None,
        )

semver_yml = (WORKFLOWS / "semver.yml").read_text(encoding="utf-8")
jobs = re.split(r"\n  (?=[a-z][a-z0-9-]*:\n)", semver_yml.split("\njobs:\n", 1)[1])
check_job = next((j for j in jobs if "name: Public API vs last tag" in j), "")
check("semver.yml has the Public API job", bool(check_job))
check(
    "the Public API job does not run the (unguarded) self-test",
    "test_semver_ci" not in check_job,
)
check("the Public API job has no needs: link", "needs:" not in check_job)
selftest_job = next((j for j in jobs if "test_semver_ci.py" in j), "")
check(
    "the self-test runs in a job of its own",
    bool(selftest_job) and selftest_job is not check_job and "needs:" not in selftest_job,
)
code_lines = [line for line in check_job.splitlines() if not line.lstrip().startswith("#")]
check(
    "cargo-semver-checks is called by its binary name, not via a cargo alias",
    any("cargo-semver-checks semver-checks" in line for line in code_lines)
    and not any(re.search(r"\bcargo semver-checks\b", line) for line in code_lines),
)

# Job-level env sits between the job's keys and `steps:`, at four spaces.
job_env_block = re.search(r"\n    env:\n((?:      .*\n|\s*#.*\n|\s*\n)*?)    steps:", check_job)
job_env = job_env_block.group(1) if job_env_block else ""
check(
    "the Public API job empties RUSTC_WRAPPER job-wide",
    re.search(r'^      RUSTC_WRAPPER: ""$', job_env, re.M) is not None,
    job_env,
)
check(
    "the Public API job empties RUSTC_WORKSPACE_WRAPPER job-wide",
    re.search(r'^      RUSTC_WORKSPACE_WRAPPER: ""$', job_env, re.M) is not None,
    job_env,
)
check(
    "the Public API job sets RUSTC to the rustup proxy job-wide",
    re.search(r"^      RUSTC: rustc$", job_env, re.M) is not None,
    job_env,
)
check(
    "the Public API job sets RUSTDOC to the rustup proxy job-wide",
    re.search(r"^      RUSTDOC: rustdoc$", job_env, re.M) is not None,
    job_env,
)
check(
    "the Public API job empties RUSTDOCFLAGS job-wide",
    re.search(r'^      RUSTDOCFLAGS: ""$', job_env, re.M) is not None,
    job_env,
)
# One Rust pin for the whole workflow, at the top level, so the Public API
# job (rust-cache runs cargo too) and the self-test cannot drift apart (#1825).
pin = re.search(r"\nenv:\n  RUSTUP_TOOLCHAIN: (\d+\.\d+\.\d+)\n", semver_yml.split("\njobs:\n", 1)[0])
check("semver.yml pins RUSTUP_TOOLCHAIN workflow-wide", pin is not None)
check(
    "nothing else in semver.yml sets RUSTUP_TOOLCHAIN",
    len(re.findall(r"^\s*RUSTUP_TOOLCHAIN:", semver_yml, re.M)) == 1,
)
setup = re.compile(
    r"- name: Set up Rust\n(?:\s+if: .*\n)?"
    r"\s+uses: dtolnay/rust-toolchain@([0-9a-f]{40}) # .*\n\s+with:\n(?:\s*#.*\n)*"
    r"\s+toolchain: \$\{\{ env\.RUSTUP_TOOLCHAIN \}\}\n"
)
setups = [setup.search(j) for j in (check_job, selftest_job)]
check(
    "both jobs install the pinned Rust, from the same action pin",
    all(setups) and setups[0].group(1) == setups[1].group(1),
)
check(
    "the self-test sets up Rust before it runs",
    bool(setups[1]) and selftest_job.index("Set up Rust") < selftest_job.index("test_semver_ci.py"),
)
check("the self-test prints the Rust it uses", "run: rustc -vV" in selftest_job)
if os.environ.get("GITHUB_JOB") == "semver-ci-selftest" and pin:
    # In the job itself: the Rust on the path is the pinned one.
    rustc = subprocess.run(["rustc", "-vV"], capture_output=True, text=True, encoding="utf-8")
    check(
        f"the self-test job runs Rust {pin.group(1)}",
        f"\nrelease: {pin.group(1)}\n" in rustc.stdout,
        rustc.stdout + rustc.stderr,
    )
check(
    "no step sets its own toolchain or rustc override",
    all(
        len(re.findall(rf"^\s+{var}:", check_job, re.M)) == 1
        for var in (
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
            "RUSTC",
            "RUSTDOC",
            "RUSTDOCFLAGS",
        )
    ),
)
# The npm API check (#2223). It moved out of ci.yml so that the steps, the
# flags and the baseline source are guarded. Pin what a PR could otherwise
# loosen from inside the guarded file without anyone reading the diff.
release_api_yml = (WORKFLOWS / "release-api.yml").read_text(encoding="utf-8")
ci_yml = (WORKFLOWS / "ci.yml").read_text(encoding="utf-8")
check("ci.yml no longer defines the npm API job", NPM_API not in ci_yml and "check_release_api" not in ci_yml)
release_api_top = release_api_yml.split("\njobs:\n", 1)[0]
release_api_on = re.search(r"\non:\n((?:[ #].*\n|\n)*)", release_api_top)
release_api_events = set(re.findall(r"^  ([a-z_]+):", release_api_on.group(1), re.M)) if release_api_on else set()
check(
    "release-api.yml runs on push to master, every pull request and the merge queue",
    release_api_events == {"push", "pull_request", "merge_group"}
    and "  push:\n    branches: [master]\n" in release_api_top
    and "paths" not in release_api_top
    and "types:" not in release_api_top,
    repr(release_api_events),
)
release_api_body = release_api_yml.split("\njobs:\n", 1)[1]
release_api_ids = re.findall(r"^  ([^\s#].*):$", release_api_body, re.M)
check("release-api.yml has one job", release_api_ids == ["release-api"], repr(release_api_ids))
release_api_job = [
    line for line in release_api_body.splitlines() if line.strip() and not line.lstrip().startswith("#")
]
check(
    "the npm API job keeps its id and its required name",
    release_api_job[:2] == ["  release-api:", f"    name: {NPM_API}"],
    repr(release_api_job[:2]),
)
run_lines = [line.strip() for line in release_api_job if re.match(r"\s+(- )?run:|\s{10}\S", line)]
check(
    "the npm API job runs the self-test, then the check against the baseline, and nothing else",
    [line for line in run_lines if not line.startswith(("- uses:", "with:", "fetch-depth", "persist-credentials"))]
    == [
        "run: python3 -I tools/test_check_release_api.py",
        "run: |",
        "set -euo pipefail",
        "baseline=$(python3 -I tools/semver_ci.py baseline)",
        'python3 -I tools/check_release_api.py --baseline "$baseline"',
    ],
    repr(run_lines),
)
check(
    "the npm API job checks out full history, for the tags",
    "          fetch-depth: 0" in release_api_job,
)
for loosener in ("continue-on-error", "if:", "needs:", "|| true", "shell:", "env:", "working-directory"):
    check(
        f"the npm API job has no {loosener}",
        not any(loosener in line for line in release_api_job),
    )

guard_yml = (WORKFLOWS / "semver-guard.yml").read_text(encoding="utf-8")
check(
    "the guard never cancels a running check for the same PR",
    "cancel-in-progress: false" in guard_yml
    and "group: semver-guard-${{ github.event.pull_request.number }}" in guard_yml,
)


print("baseline")

check("latest tag compares numbers", latest_tag(["v0.9.0", "v0.10.0", "v0.2.1"]) == "v0.10.0")
check(
    "latest tag ignores other tag shapes",
    latest_tag(["v1.0.0-rc1", "v0.6.0", "vscode-1", "v9"]) == "v0.6.0",
)
check("no tag at all", latest_tag([]) is None)
check(
    "the file may carry comments",
    read_baseline_file("# last good release\nv0.6.0\n\n") == "v0.6.0",
)
for junk, why in [
    ("", "empty"),
    ("# only a comment\n", "comment only"),
    ("v0.6", "not X.Y.Z"),
    ("0.6.0", "no v"),
    ("v0.6.0 v0.5.0", "two names on a line"),
    ("v0.6.0\nv0.5.0\n", "two lines"),
    ("master", "a branch"),
    ("v0.6.0; rm -rf /", "shell text"),
]:
    try:
        read_baseline_file(junk)
        check(f"junk refused: {why}", False, repr(junk))
    except BaselineError:
        check(f"junk refused: {why}", True)


def git(root: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-C", str(root), *args],
        check=True,
        capture_output=True,
        env={
            "GIT_AUTHOR_NAME": "t",
            "GIT_AUTHOR_EMAIL": "t@example.invalid",
            "GIT_COMMITTER_NAME": "t",
            "GIT_COMMITTER_EMAIL": "t@example.invalid",
            "GIT_CONFIG_NOSYSTEM": "1",
            "HOME": str(root),
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        },
    )


def run_baseline(root: Path) -> tuple[int, str, str]:
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        rc = baseline_main(root)
    return rc, out.getvalue(), err.getvalue()


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    git(root, "init", "-q")
    rc, out, err = run_baseline(root)
    check("a repository with no tag is an error", rc == 1 and out == "", err)

    git(root, "commit", "-q", "--allow-empty", "-m", "one")
    git(root, "tag", "v0.5.0")
    git(root, "tag", "-a", "v0.6.0", "-m", "annotated")
    git(root, "tag", "v0.10.0")
    git(root, "tag", "v0.11.0-rc1")

    rc, out, err = run_baseline(root)
    check("no file: the latest X.Y.Z tag", rc == 0 and out == "v0.10.0\n", out + err)
    check("no file: the baseline is printed", "Baseline v0.10.0 (the latest" in err, err)

    (root / "tools").mkdir()
    baseline = root / "tools" / "semver-baseline"
    baseline.write_text("# 0.10.0 broke X; measure the fix against 0.6.0\nv0.6.0\n", encoding="utf-8")
    rc, out, err = run_baseline(root)
    check("file: the tag it names, annotated or not", rc == 0 and out == "v0.6.0\n", out + err)
    check(
        "file: the baseline and its source are printed",
        "Baseline v0.6.0 (named in tools/semver-baseline" in err,
        err,
    )

    baseline.write_text("v0.7.0\n", encoding="utf-8")
    rc, out, err = run_baseline(root)
    check("file naming a tag that does not exist fails", rc == 1 and out == "", out)
    check("the failure names the tag", "::error::" in err and "v0.7.0" in err, err)

    baseline.write_text("v0.11.0-rc1\n", encoding="utf-8")
    rc, out, err = run_baseline(root)
    check("file naming an existing non-X.Y.Z tag fails", rc == 1 and out == "", err)

    baseline.write_text("garbage\n", encoding="utf-8")
    rc, out, err = run_baseline(root)
    check("junk in the file fails, with no fallback", rc == 1 and out == "", err)

    baseline.write_text("", encoding="utf-8")
    rc, out, err = run_baseline(root)
    check("an empty file fails, with no fallback", rc == 1 and out == "", err)

    rc, out, err = run_baseline(root / "missing")
    check("a path that is not a repository fails", rc == 1 and out == "", err)


print("packages")

SCRIPT = Path(__file__).resolve().parent / "semver_ci.py"

ROOT_MANIFEST = """[workspace]
members = ["crates/a", "crates/b", "crates/private"]
resolver = "2"

[workspace.package]
version = "0.1.0"
edition = "2021"
"""


def crate_manifest(name: str, extra: str = "") -> str:
    return (
        f'[package]\nname = "{name}"\nversion.workspace = true\n'
        f"edition.workspace = true\n{extra}"
    )


def write(root: Path, rel: str, text: str) -> None:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def rev_parse(root: Path, rev: str) -> str:
    return subprocess.run(
        ["git", "-C", str(root), "rev-parse", rev],
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
    ).stdout.strip()


PUBLISH_FALSE = ("edition.workspace = true\n", "edition.workspace = true\npublish = false\n")
ALLOW = '[package.metadata.cargo-semver-checks.lints]\nfunction_missing = "allow"\n'
WS_ALLOW = '[workspace.metadata.cargo-semver-checks.lints]\nfunction_missing = "allow"\n'


def run_packages(root: Path, *args: str) -> tuple[int, str, str]:
    """The script as the job runs it: `-I`, from the PR's checkout."""
    proc = subprocess.run(
        [sys.executable, "-I", str(SCRIPT), "packages", *args],
        cwd=root,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    return proc.returncode, proc.stdout, proc.stderr


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    git(root, "init", "-q")
    write(root, "Cargo.toml", ROOT_MANIFEST)
    docs_rs = "\n[package.metadata.docs.rs]\nall-features = true\n"
    write(root, "crates/a/Cargo.toml", crate_manifest("a", docs_rs))
    write(root, "crates/b/Cargo.toml", crate_manifest("b"))
    write(root, "crates/private/Cargo.toml", crate_manifest("private", "publish = false\n"))
    for crate in ("a", "b", "private"):
        write(root, f"crates/{crate}/src/lib.rs", "pub fn f() {}\n")
    git(root, "add", "-A")
    git(root, "commit", "-q", "-m", "base")
    base = rev_parse(root, "HEAD")

    def reset() -> None:
        git(root, "reset", "-q", "--hard")
        git(root, "clean", "-qfdx")

    def edit(rel: str, old: str, new: str) -> None:
        path = root / rel
        text = path.read_text(encoding="utf-8")
        assert old in text, (rel, old)
        path.write_text(text.replace(old, new, 1), encoding="utf-8")

    rc, out, err = run_packages(root, base)
    check(
        "unchanged: the base's published crates, one per line",
        rc == 0 and out == "a\nb\n",
        out + err,
    )
    check("unchanged: the list is explained", "all checked: a, b" in err, err)
    check("other [package.metadata] tables are fine", rc == 0, err)

    edit("crates/b/Cargo.toml", *PUBLISH_FALSE)
    rc, out, err = run_packages(root, base)
    check("publish = false on a published crate fails", rc == 1 and out == "", out + err)
    check(
        "publish = false: the failure names the crate and the owner's call",
        "::error::b is published on the base branch but `publish = false`" in err
        and "release decision for the owner" in err,
        err,
    )
    reset()

    edit("Cargo.toml", '"crates/b", ', "")
    rc, out, err = run_packages(root, base)
    check("a published crate dropped from members fails", rc == 1 and out == "", out + err)
    check(
        "the dropped crate is named",
        "::error::b is published on the base branch" in err,
        err,
    )
    reset()

    # Cargo keeps a path dependency inside the workspace as a member, so the
    # tool still checks it; the script reads the same metadata and agrees.
    edit("Cargo.toml", '"crates/b", ', "")
    path_dep = '\n[dependencies]\nb = { path = "../b" }\n\n[package.metadata'
    edit("crates/a/Cargo.toml", "\n[package.metadata", path_dep)
    rc, out, err = run_packages(root, base)
    check(
        "a crate left out of members but still a path dependency passes",
        rc == 0 and out == "a\nb\n",
        out + err,
    )
    reset()

    edit("Cargo.toml", 'resolver = "2"\n', 'resolver = "2"\nexclude = ["crates/b"]\n')
    edit("Cargo.toml", '"crates/b", ', "")
    rc, out, err = run_packages(root, base)
    check("a published crate moved to exclude fails", rc == 1 and "::error::b " in err, err)
    reset()

    edit("crates/b/Cargo.toml", 'name = "b"', 'name = "b2"')
    rc, out, err = run_packages(root, base)
    check("a published crate renamed fails", rc == 1 and "::error::b " in err, err)
    reset()

    (root / "crates/b/src/lib.rs").rename(root / "crates/b/src/main.rs")
    rc, out, err = run_packages(root, base)
    check("a published crate that loses its library target fails", rc == 1, out + err)
    check(
        "the lost library is named",
        "b has a library target on the base branch" in err,
        err,
    )
    reset()

    pkg, ws = "[package.metadata.cargo-semver-checks]", "[workspace.metadata.cargo-semver-checks]"
    for rel, table, who in [
        ("crates/a/Cargo.toml", ALLOW, f"{pkg} in a "),
        (
            "crates/a/Cargo.toml",
            "[package.metadata.cargo-semver-checks.lints]\nworkspace = true\n",
            f"{pkg} in a ",
        ),
        ("crates/private/Cargo.toml", ALLOW, f"{pkg} in private "),
        ("Cargo.toml", WS_ALLOW, ws),
        ("Cargo.toml", "[workspace.metadata.cargo-semver-checks]\n", ws),
    ]:
        path = root / rel
        path.write_text(path.read_text(encoding="utf-8") + "\n" + table, encoding="utf-8")
        rc, out, err = run_packages(root, base)
        label = " ".join(table.splitlines())
        check(f"{rel}: {label} fails", rc == 1 and out == "", out + err)
        check(f"{rel}: {label}: the manifest is named", f"::error::{who}" in err, err)
        reset()

    edit("Cargo.toml", '"crates/private"]', '"crates/private", "crates/c"]')
    write(root, "crates/c/Cargo.toml", crate_manifest("c"))
    write(root, "crates/c/src/lib.rs", "pub fn f() {}\n")
    rc, out, err = run_packages(root, base)
    check(
        "a crate the PR adds passes; --workspace checks it",
        rc == 0 and out == "a\nb\n",
        out + err,
    )
    reset()

    write(root, "Cargo.toml", "this is not toml [")
    rc, out, err = run_packages(root, base)
    check(
        "a PR manifest cargo cannot read fails",
        rc == 1 and "::error::cargo metadata failed" in err,
        err,
    )
    reset()

    for rev, why in [
        ("HEAD", "a ref name"),
        (base + "\n", "a SHA with a trailing newline"),
        (base[:12], "an abbreviated SHA"),
        ("--output=/tmp/x", "an option"),
        ("0" * 40, "a SHA that is not in the repository"),
    ]:
        rc, out, err = run_packages(root, rev)
        check(
            f"a base that is {why} fails",
            rc == 1 and out == "" and "::error::" in err,
            err,
        )
    for rev in (base + "\n", base + "0"):
        rc, out, err = run_packages(root, rev)
        check(
            f"a full SHA with more after it is refused as a SHA: {rev!r}",
            rc == 1 and "the base must be a full commit SHA" in err,
            err,
        )
    rc, out, err = run_packages(root, rev_parse(root, "HEAD^{tree}"))
    check("a base that is a tree, not a commit, fails", rc == 1 and out == "", err)
    rc, out, err = run_packages(root)
    check("no base at all is a usage error", rc == 2 and out == "", err)

    edit("crates/a/Cargo.toml", *PUBLISH_FALSE)
    edit("crates/b/Cargo.toml", *PUBLISH_FALSE)
    git(root, "commit", "-q", "-am", "unpublish everything")
    rc, out, err = run_packages(root, rev_parse(root, "HEAD"))
    check("a base that publishes nothing fails closed", rc == 1 and out == "", err)

    # The base is read from the base commit, never from the PR's tree: with
    # the PR's tree unpublishing everything, the old base still lists a and b,
    # and un-publishing them fails.
    rc, out, err = run_packages(root, base)
    check(
        "the list comes from the base commit, not the checkout",
        rc == 1 and "all checked: a, b" in err and "::error::a is published" in err,
        out + err,
    )
    git(root, "reset", "-q", "--hard", base)

    # A tracked manifest that is a symlink can change through its target,
    # which the job's path filter never sees.
    (root / "crates/b/Cargo.toml").rename(root / "crates/b/manifest.toml")
    (root / "crates/b/Cargo.toml").symlink_to("manifest.toml")
    git(root, "add", "-A")
    rc, out, err = run_packages(root, base)
    check("a symlinked Cargo.toml fails", rc == 1 and out == "", out + err)
    check(
        "the symlinked manifest is named",
        "::error::crates/b/Cargo.toml is a symlink" in err,
        err,
    )
    reset()
    rc, out, err = run_packages(root, base)
    check("a regular manifest again passes", rc == 0 and out == "a\nb\n", out + err)


print("new")


def run_new(root: Path, *args: str) -> tuple[int, str, str]:
    """`new` as the job runs it: `-I`, from the PR's checkout."""
    proc = subprocess.run(
        [sys.executable, "-I", str(SCRIPT), "new", *args],
        cwd=root,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    return proc.returncode, proc.stdout, proc.stderr


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    git(root, "init", "-q")
    write(root, "Cargo.toml", ROOT_MANIFEST)
    write(root, "crates/a/Cargo.toml", crate_manifest("a"))
    write(root, "crates/b/Cargo.toml", crate_manifest("b"))
    write(root, "crates/private/Cargo.toml", crate_manifest("private", "publish = false\n"))
    for crate in ("a", "b", "private"):
        write(root, f"crates/{crate}/src/lib.rs", "pub fn f() {}\n")
    git(root, "add", "-A")
    git(root, "commit", "-q", "-m", "released")
    git(root, "tag", "v0.1.0")

    rc, out, err = run_new(root, "v0.1.0")
    check("nothing new: no crate is excluded", rc == 0 and out == "", out + err)
    check("nothing new: said so", "Every crate this checkout publishes is in v0.1.0" in err, err)

    # After the tag: crate c is added and published, crate d is added
    # unpublished, and the crate that was private at the tag now publishes.
    write(
        root,
        "Cargo.toml",
        ROOT_MANIFEST.replace('"crates/private"]', '"crates/private", "crates/c", "crates/d"]'),
    )
    write(root, "crates/c/Cargo.toml", crate_manifest("c"))
    write(root, "crates/d/Cargo.toml", crate_manifest("d", "publish = false\n"))
    write(root, "crates/private/Cargo.toml", crate_manifest("private"))
    for crate in ("c", "d"):
        write(root, f"crates/{crate}/src/lib.rs", "pub fn f() {}\n")

    rc, out, err = run_new(root, "v0.1.0")
    check("a published crate the tag lacks is listed, alone", rc == 0 and out == "c\n", out + err)
    check("the listing is explained", "Not in v0.1.0" in err and ": c" in err, err)
    check("an unpublished new crate is not listed", "d" not in out.split(), out)
    check(
        "a crate the tag has is never listed, even one it did not publish",
        not {"a", "b", "private"} & set(out.split()),
        out,
    )

    git(root, "add", "-A")
    git(root, "commit", "-q", "-m", "after the release")
    git(root, "tag", "v0.2.0")
    rc, out, err = run_new(root, "v0.2.0")
    check("once a tag ships the crate it is checked again", rc == 0 and out == "", out + err)

    for bad in ("HEAD", "v0.1", "0.1.0", "v0.1.0-rc1", "--all"):
        rc, out, err = run_new(root, bad)
        check(f"a baseline that is not a vX.Y.Z tag fails: {bad}", rc == 1 and out == "", err)

    rc, out, err = run_new(root, "v0.9.0")
    check("a tag that does not exist fails", rc == 1 and out == "" and "::error::" in err, err)

    # Only a tag counts: a branch spelled like one is not read in its place.
    git(root, "branch", "v0.3.0")
    rc, out, err = run_new(root, "v0.3.0")
    check("a branch named like a tag is not a baseline", rc == 1 and out == "", err)

    rc, out, err = run_new(root)
    check("no tag argument is a usage error", rc == 2 and out == "", err)


print("packages: the workflow")

# The step that runs the check must take its crates from the script, keyed
# on the base commit, and pass them next to --workspace.
code = "\n".join(code_lines)
check(
    "the check step reads the crate list from the base commit",
    'crates=$(python3 -I tools/semver_ci.py packages "$BASE_SHA")' in code,
)
check(
    "BASE_SHA is the PR's base commit, or the pushed commit on master",
    "BASE_SHA: ${{ github.event.pull_request.base.sha || github.sha }}" in code,
)
tool_runs = [
    line.strip() for line in code_lines if line.strip().startswith("cargo-semver-checks ")
]
check(
    "every cargo-semver-checks run passes the base crates next to --workspace",
    bool(tool_runs)
    and all(
        run.startswith('cargo-semver-checks semver-checks --workspace "${package_args[@]}"')
        for run in tool_runs
    ),
    repr(tool_runs),
)
check(
    "each crate becomes a --package argument",
    'package_args+=(--package "$crate")' in code,
)
check(
    "the crates the baseline tag lacks are read from the script, keyed on the tag",
    'new_crates=$(python3 -I tools/semver_ci.py new "$baseline")' in code,
)
stripped = "\n".join(line.strip() for line in code_lines)
check(
    "each crate the tag lacks becomes an --exclude argument, used by every run",
    'for crate in $new_crates; do\npackage_args+=(--exclude "$crate")\ndone' in stripped,
)

# The gate's path filter, run through grep -E as the step runs it: a change
# to any Cargo.toml must start the job, since any workspace manifest may
# declare cargo-semver-checks metadata.
gate = re.search(r"if ! grep -Eq '([^']+)' <<<\"\$changed\"", semver_yml)
check("the gate's path filter is found", gate is not None)
if gate:
    for path, runs in [
        ("tests/crate-independence/Cargo.toml", True),
        ("crates/fieldglass-aec/Cargo.toml", True),
        ("Cargo.toml", True),
        ("Cargo.lock", True),
        ("docs/notCargo.toml.md", False),
        ("README.md", False),
    ]:
        hit = subprocess.run(
            ["grep", "-Eq", gate.group(1)], input=path, text=True, encoding="utf-8"
        )
        verb = "starts" if runs else "does not start"
        check(f"a change to {path} {verb} the job", (hit.returncode == 0) == runs)


print("required workflows (#2431)")

# perf.yml, fuzz.yml, aec-oracle.yml, verify.yml and the self-test became
# required checks (owner decision on #2431, 2026-12-27). A required check must
# report on every pull request and in the merge queue, or the queue waits and
# drops the PR. Pin the shape that makes it report, and run the scripts that
# decide what runs.
import yaml  # noqa: E402  (checked above: the guard needs it too)


def load_workflow(path: str) -> dict:
    data = yaml.safe_load((REPO_ROOT / path).read_text(encoding="utf-8"))
    # PyYAML reads the bare key `on` as the boolean true (YAML 1.1).
    data["on"] = data.pop(True, data.get("on"))
    return data


def events_of(data: dict) -> dict:
    on = data["on"]
    return {k: (v or {}) for k, v in on.items()} if isinstance(on, dict) else {}


for path in (PERF_YML, SEMVER_YML):
    events = events_of(load_workflow(path))
    check(f"{path} runs in the merge queue", "merge_group" in events, repr(events))
    check(
        f"{path} has no path filter",
        not any("paths" in v or "paths-ignore" in v for v in events.values()),
        repr(events),
    )
perf_jobs = load_workflow(PERF_YML)["jobs"]
check("perf.yml's required job has no `if:`", "if" not in perf_jobs["perf"] and perf_jobs["perf"]["name"] == PERF)
selftest = [j for j in load_workflow(SEMVER_YML)["jobs"].values() if j.get("name") == SELFTEST]
check("semver.yml's self-test job runs on every event", len(selftest) == 1 and "if" not in selftest[0])

# Today's paths, written out (each workflow's `on.paths` before #2431, plus
# the manifests and scripts #2631 added), so dropping one fails here and
# comes past a reviewer.
WATCHED_PATHS = {
    FUZZ_YML: [
        "crates/fieldglass-core/**",
        "crates/fieldglass-aec/**",
        "crates/fieldglass-grib1/**",
        "crates/fieldglass-grib2/**",
        "crates/fieldglass-netcdf/**",
        "crates/fieldglass-zarr/**",
        "crates/fieldglass-geotiff/**",
        "crates/fieldglass-fetchplan/**",
        "crates/fieldglass-bufr/**",
        "Cargo.toml",
        "crates/*/Cargo.toml",
        "crates/*/Cargo.lock",
        "tools/check_nested_lockfiles.py",
        "tools/test_check_nested_lockfiles.py",
        ".cargo/config.toml",
        "rust-toolchain.toml",
        ".github/workflows/fuzz.yml",
    ],
    AEC_YML: [
        "crates/fieldglass-aec/**",
        "tools/build_aec_fixtures.py",
        "tools/aec_oracle.py",
        ".github/workflows/aec-oracle.yml",
    ],
    VERIFY_YML: [
        "crates/fieldglass-verify/**",
        "crates/fieldglass-core/src/bits/reader.rs",
        "crates/fieldglass-core/src/unpacking.rs",
        "crates/fieldglass-core/src/bitmap.rs",
        "crates/fieldglass-core/src/packing_groups.rs",
        "crates/fieldglass-core/src/byte_shuffle.rs",
        "crates/fieldglass-core/src/spatial_differencing.rs",
        "crates/fieldglass-netcdf/src/classic/layout.rs",
        "crates/fieldglass-core/src/bits.rs",
        "crates/fieldglass-core/src/error.rs",
        "crates/fieldglass-core/src/lib.rs",
        "crates/fieldglass-core/Cargo.toml",
        "scripts/verify.sh",
        "Cargo.toml",
        "Cargo.lock",
        "crates/*/Cargo.toml",
        "tests/*/Cargo.toml",
        ".cargo/config.toml",
        "rust-toolchain.toml",
        ".github/workflows/verify.yml",
    ],
}
GATE = "needs.changes.outputs.run == 'true'"
# The one exception to "the summary needs every job": the cargo-fuzz
# campaigns, which run from random seeds for a fixed time and so are not a
# check a merge should wait on (orchestrator, following the owner's choice
# of the lockfile check on #2431). Named one by one, so a new job in
# fuzz.yml is required unless it is added here, where a reviewer sees it.
INFORMATIONAL = {
    FUZZ_YML: {
        "aec-decode",
        "aec-sz",
        "grib1-decode",
        "grib2-decode",
        "netcdf-parse",
        "zarr-decode",
        "geotiff-parse",
        "fetchplan-parse",
        "bufr-scan",
        "bufr-decode",
    },
}
scripts: dict[str, set[str]] = {"detect": set(), "summary": set()}
for path, summary_name in ((FUZZ_YML, FUZZ), (AEC_YML, AEC), (VERIFY_YML, VERIFY)):
    data = load_workflow(path)
    events = events_of(data)
    check(f"{path} runs on push, pull_request and merge_group", set(events) == {"push", "pull_request", "merge_group"}, repr(events))
    check(f"{path} pushes only to master", events.get("push", {}).get("branches") == ["master"], repr(events))
    check(
        f"{path} has no path filter, which would leave its check pending",
        not any(set(v) & {"paths", "paths-ignore", "branches-ignore"} for v in events.values()),
        repr(events),
    )
    jobs = data["jobs"]
    changes, summary = jobs.get("changes", {}), jobs.get("summary", {})
    others = [j for j in jobs if j not in ("changes", "summary")]
    check(f"{path}: the summary job has the required name", summary.get("name") == summary_name, repr(summary.get("name")))
    check(f"{path}: the summary always runs", summary.get("if") == "always()", repr(summary.get("if")))
    left_out = INFORMATIONAL.get(path, set())
    check(f"{path}: every job left out of the summary exists", left_out <= set(others), repr(left_out - set(others)))
    required = [j for j in others if j not in left_out]
    check(
        f"{path}: the summary needs every job but the named campaigns, the changes job included",
        sorted(summary.get("needs", [])) == sorted(["changes", *required]) and len(required) >= 1,
        repr(summary.get("needs")),
    )
    for j in sorted(left_out & set(others)):
        check(
            f"{path}: {j}, left out of the summary, is a time-boxed cargo-fuzz campaign",
            "(cargo-fuzz, time-boxed)" in str(jobs[j].get("name", ""))
            and "-max_total_time=" in json.dumps(jobs[j].get("steps", [])),
            repr(jobs[j].get("name")),
        )
    check(f"{path}: the changes job has no `if:` or `needs:`", "if" not in changes and "needs" not in changes)
    check(
        f"{path}: the changes job's verdict is its detect step's",
        changes.get("outputs") == {"run": "${{ steps.detect.outputs.run }}"},
        repr(changes.get("outputs")),
    )
    def needs_of(body: dict) -> list[str]:
        needs = body.get("needs")
        return [needs] if isinstance(needs, str) else list(needs or [])

    # Gated directly, or only downstream of gated jobs (fuzz campaigns need
    # the lockfile job), which GitHub then skips with them.
    gated = {j for j in others if jobs[j].get("if") == GATE and "changes" in needs_of(jobs[j])}
    for j in others:
        needs = needs_of(jobs[j])
        downstream = "if" not in jobs[j] and needs and all(n in gated for n in needs)
        check(f"{path}: {j} runs only when the changes job says so", j in gated or bool(downstream), repr(jobs[j].get("if")))
    check(f"{path}: at least one job is gated directly", bool(gated))
    for j, body in jobs.items():
        check(f"{path}: {j} has no continue-on-error, which would hide a failure", "continue-on-error" not in body)
    detect = [s for s in changes.get("steps", []) if s.get("id") == "detect"]
    check(f"{path}: one detect step", len(detect) == 1)
    if detect:
        env = detect[0].get("env", {})
        watched = [line for line in env.get("WATCHED", "").splitlines() if line]
        check(f"{path}: WATCHED is today's path list", watched == WATCHED_PATHS[path], repr(watched))
        check(
            f"{path}: the detect step reads each event's base",
            env.get("EVENT") == "${{ github.event_name }}"
            and env.get("PR_BASE") == "${{ github.event.pull_request.base.sha }}"
            and env.get("QUEUE_BASE") == "${{ github.event.merge_group.base_sha }}"
            and env.get("PUSH_BEFORE") == "${{ github.event.before }}",
            repr(env),
        )
        scripts["detect"].add(detect[0].get("run", ""))
    checkout = [s for s in changes.get("steps", []) if str(s.get("uses", "")).startswith("actions/checkout@")]
    check(
        f"{path}: the changes job checks out the full history",
        len(checkout) == 1 and checkout[0].get("with", {}).get("fetch-depth") == 0,
        repr(checkout),
    )
    steps = summary.get("steps", [])
    check(
        f"{path}: the summary reads the verdict and every result",
        len(steps) == 1
        and steps[0].get("env") == {"RUN": "${{ needs.changes.outputs.run }}", "RESULTS": "${{ toJSON(needs) }}"},
        repr(steps),
    )
    if steps:
        scripts["summary"].add(steps[0].get("run", ""))
# One script each, so a fix to one copy cannot miss the others.
check("the three detect scripts are the same", len(scripts["detect"]) == 1)
check("the three summary scripts are the same", len(scripts["summary"]) == 1)
DETECT_SCRIPT = next(iter(scripts["detect"]), "")
SUMMARY_SCRIPT = next(iter(scripts["summary"]), "")


def run_detect(root: Path, event: str, base: str = "", watched: str = "crates/a/**\ntools/x.py\n") -> tuple[int, str, str]:
    """The detect script on `root`'s HEAD, as the step runs it.

    The bases of the other two events are HEAD itself, which has no diff, so
    a script that read the wrong one would skip the jobs.
    """
    decoy = rev_parse(root, "HEAD")
    out_file = root / "github_output"
    out_file.write_text("", encoding="utf-8")
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(root),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GITHUB_OUTPUT": str(out_file),
        # Inside .git, so `git add -A` in the cases never picks the list up.
        "TMPDIR": str(root / ".git"),
        "EVENT": event,
        "PR_BASE": base if event == "pull_request" else decoy,
        "QUEUE_BASE": base if event == "merge_group" else decoy,
        "PUSH_BEFORE": base if event == "push" else decoy,
        "WATCHED": watched,
    }
    proc = subprocess.run(
        ["bash", "--noprofile", "--norc", "-e", "-o", "pipefail", "-c", DETECT_SCRIPT],
        cwd=root, env=env, capture_output=True, text=True, encoding="utf-8",
    )
    return proc.returncode, out_file.read_text(encoding="utf-8"), proc.stdout + proc.stderr


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    git(root, "init", "-q", "-b", "master")
    write(root, "crates/a/src/lib.rs", "1\n")
    write(root, "README.md", "1\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "base")
    base = rev_parse(root, "HEAD")

    def commit(rel: str, text: str | None) -> str:
        if text is None:
            (root / rel).unlink()
        else:
            write(root, rel, text)
        git(root, "add", "-A")
        git(root, "commit", "-qm", rel)
        return rev_parse(root, "HEAD")

    def reset(to: str) -> None:
        git(root, "reset", "-q", "--hard", to)

    for event in ("pull_request", "merge_group", "push"):
        reset(base)
        commit("README.md", "2\n")
        rc, out, log = run_detect(root, event, base)
        check(f"{event}: an unwatched change skips the jobs", rc == 0 and out == "run=false\n", out + log)
        commit("crates/a/src/deep/mod.rs", "x\n")
        rc, out, log = run_detect(root, event, base)
        check(f"{event}: a change deep under a `dir/**` path runs them", rc == 0 and out == "run=true\n", out + log)
        reset(base)
        commit("tools/x.py", "x\n")
        rc, out, log = run_detect(root, event, base)
        check(f"{event}: a change to an exact watched file runs them", rc == 0 and out == "run=true\n", out + log)
    # git quotes these paths unless told not to, and a quoted path matches
    # no pattern.
    for why, rel in [
        ("a non-ASCII name", "crates/a/src/\u00e9.rs"),
        ("a quote in the name", 'crates/a/src/a"b.rs'),
        ("a newline in the name", "crates/a/src/a\nb.rs"),
        ("a backslash in the name", "crates/a/src/a\\b.rs"),
    ]:
        reset(base)
        commit(rel, "x\n")
        rc, out, log = run_detect(root, "pull_request", base)
        check(f"{why} under a watched path runs them", rc == 0 and out == "run=true\n", out + log)
    # A newline in a path must not start a log line with it: GitHub reads a
    # line that starts with `::` as a workflow command.
    reset(base)
    commit("crates/a/x\n::error::injected.rs", "x\n")
    rc, out, log = run_detect(root, "pull_request", base)
    check(
        "a path with a workflow command after a newline runs them, and logs no command",
        rc == 0 and out == "run=true\n" and not any(line.startswith("::") for line in log.splitlines()),
        out + log,
    )
    reset(base)
    commit("docs/\u00e9.md", "x\n")
    rc, out, log = run_detect(root, "pull_request", base)
    check("a non-ASCII name outside the watched paths skips them", rc == 0 and out == "run=false\n", out + log)
    reset(base)
    commit("tools/xy.py", "x\n")
    rc, out, log = run_detect(root, "pull_request", base)
    check("an exact path does not match a longer name", rc == 0 and out == "run=false\n", out + log)
    reset(base)
    git(root, "mv", "crates/a/src/lib.rs", "moved.rs")
    git(root, "commit", "-qm", "move")
    rc, out, log = run_detect(root, "pull_request", base)
    check("a file renamed out of a watched path runs them", rc == 0 and out == "run=true\n", out + log)
    reset(base)
    commit("crates/a/src/lib.rs", None)
    rc, out, log = run_detect(root, "pull_request", base)
    check("a deleted watched file runs them", rc == 0 and out == "run=true\n", out + log)

    # No usable base: run everything.
    reset(base)
    commit("README.md", "3\n")
    for why, event, b, reason in [
        ("a push with no previous commit", "push", "0" * 40, "the push has no previous commit"),
        ("a base missing from the history", "push", "1" * 40, "is not in the fetched history"),
        ("a pull request with no base", "pull_request", "", "has no base commit"),
        ("a workflow_dispatch", "workflow_dispatch", base, "a workflow_dispatch event has no base commit"),
        ("a schedule", "schedule", base, "a schedule event has no base commit"),
    ]:
        rc, out, log = run_detect(root, event, b)
        check(f"{why} runs everything", rc == 0 and out == "run=true\n" and reason in log, out + log)
    # A force push: the commit before it is no ancestor of the new head.
    old = commit("README.md", "4\n")
    reset(base)
    commit("README.md", "5\n")
    rc, out, log = run_detect(root, "push", old)
    check(
        "a force push runs everything",
        rc == 0 and out == "run=true\n" and "as after a force push" in log,
        out + log,
    )
    rc, out, log = run_detect(root, "pull_request", base, watched="\n\n")
    check("an empty WATCHED fails the step", rc != 0 and "WATCHED lists no path" in log, out + log)


print("WATCHED covers what the gated jobs read (#2631)")

# A file a gated job reads that its workflow's `WATCHED` misses can change
# with the job skipped, and the required summary then passes over a check
# that never ran (#2631: a root `Cargo.toml` edit that stales the fuzz
# lockfiles, or `vstd` added to a format crate's manifest). So name each
# workflow's inputs here, by kind, and run every one through the real detect
# script as a one-file change. The crate manifests, lockfiles and scripts
# are found in the tree and the workflow, not written out, so a new crate or
# a new step is covered without an edit here. A list that is narrow on
# purpose fails here too; the owner asked to revisit then.
def repo_files(*patterns: str) -> list[str]:
    return sorted({p.relative_to(REPO_ROOT).as_posix() for pat in patterns for p in REPO_ROOT.glob(pat)})


# A repo-relative script path, bare or with a leading `./`, and not the tail
# of a longer path.
RUNS_SCRIPT = re.compile(r"(?<![\w./-])(?:\./)?((?:tools|scripts)/[\w.-]+\.(?:py|sh))")
for text, found in [
    ("./scripts/verify.sh --install", ["scripts/verify.sh"]),
    ("python3 tools/check_nested_lockfiles.py", ["tools/check_nested_lockfiles.py"]),
    ("grep -oP 'X' scripts/verify.sh", ["scripts/verify.sh"]),
    ("crates/a/tools/x.py", []),
    ("../scripts/x.sh", []),
]:
    check(f"RUNS_SCRIPT reads {text!r}", RUNS_SCRIPT.findall(text) == found, repr(RUNS_SCRIPT.findall(text)))


def gated_scripts(path: str) -> list[str]:
    """Every repo script a step of a gated job names: runs, or reads as a pin."""
    jobs = load_workflow(path)["jobs"]
    runs = [
        str(step.get("run", ""))
        for job_id, body in jobs.items()
        if job_id not in ("changes", "summary")
        for step in body.get("steps", [])
    ]
    return sorted(set(RUNS_SCRIPT.findall("\n".join(runs))))


def member_manifests() -> list[str]:
    """The manifest of every root-workspace member, wherever it lives."""
    root = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    members = root.get("workspace", {}).get("members", [])
    return repo_files(*(f"{m}/Cargo.toml" for m in members))


CRATE_MANIFESTS = repo_files("crates/*/Cargo.toml")
MEMBER_MANIFESTS = member_manifests()
# Files cargo would read if they existed: each changes what `cargo metadata`
# and `cargo tree` resolve. Neither is in the tree today, so they are
# checked as one-file changes but not required to exist.
MAY_BE_ABSENT = [".cargo/config.toml", "rust-toolchain.toml"]
FUZZ_MANIFESTS = repo_files("crates/*/fuzz/Cargo.toml")
NESTED_LOCKFILES = repo_files("crates/*/Cargo.lock", "crates/*/fuzz/Cargo.lock")
WATCHED_MUST_COVER: dict[str, dict[str, list[str]]] = {
    # "Nested lockfiles in sync" resolves every nested workspace: the fuzz
    # crates, fieldglass-verify and fieldglass-perf. Each path-depends on
    # workspace crates, which inherit the root `[workspace.dependencies]`,
    # so any manifest can stale one of their lockfiles.
    FUZZ_YML: {
        "root manifest": ["Cargo.toml"],
        "crate manifests": CRATE_MANIFESTS + FUZZ_MANIFESTS,
        "nested lockfiles": NESTED_LOCKFILES,
        "cargo configuration": MAY_BE_ABSENT,
        "scripts its gated steps run": gated_scripts(FUZZ_YML),
    },
    # "Verus stays out of the shipped build" reads the whole workspace graph
    # (`cargo tree --workspace --locked`), and the Verus build of core
    # inherits from the root manifest.
    VERIFY_YML: {
        "root manifest and lockfile": ["Cargo.toml", "Cargo.lock"],
        "workspace member manifests": MEMBER_MANIFESTS,
        "crate manifests": CRATE_MANIFESTS,
        "cargo configuration": MAY_BE_ABSENT,
        "scripts its gated steps run": gated_scripts(VERIFY_YML),
    },
}
# The discovery above must find something, or every check below passes
# over an empty list.
check(
    "the workspace crate manifests are found",
    len(CRATE_MANIFESTS) >= 10 and "crates/fieldglass-core/Cargo.toml" in CRATE_MANIFESTS
    and "crates/fieldglass-verify/Cargo.toml" in CRATE_MANIFESTS,
    repr(CRATE_MANIFESTS),
)
check(
    "every workspace member's manifest is found",
    "tests/crate-independence/Cargo.toml" in MEMBER_MANIFESTS
    and len(MEMBER_MANIFESTS) == len(tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["members"]),
    repr(MEMBER_MANIFESTS),
)
check("the fuzz manifests are found", "crates/fieldglass-grib2/fuzz/Cargo.toml" in FUZZ_MANIFESTS, repr(FUZZ_MANIFESTS))
check(
    "the nested lockfiles are found",
    {"crates/fieldglass-verify/Cargo.lock", "crates/fieldglass-perf/Cargo.lock", "crates/fieldglass-grib2/fuzz/Cargo.lock"}
    <= set(NESTED_LOCKFILES),
    repr(NESTED_LOCKFILES),
)
check(
    "the fuzz workflow's gated scripts are found",
    {"tools/check_nested_lockfiles.py", "tools/test_check_nested_lockfiles.py"} <= set(WATCHED_MUST_COVER[FUZZ_YML]["scripts its gated steps run"]),
    repr(WATCHED_MUST_COVER[FUZZ_YML]),
)
check(
    "the verify workflow's gated scripts are found",
    "scripts/verify.sh" in WATCHED_MUST_COVER[VERIFY_YML]["scripts its gated steps run"],
    repr(WATCHED_MUST_COVER[VERIFY_YML]),
)
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    git(root, "init", "-q", "-b", "master")
    write(root, "README.md", "1\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "base")
    base = rev_parse(root, "HEAD")
    for path, kinds in WATCHED_MUST_COVER.items():
        detect = [s for s in load_workflow(path)["jobs"]["changes"]["steps"] if s.get("id") == "detect"]
        watched = detect[0].get("env", {}).get("WATCHED", "") if detect else ""
        # A control: the real list still skips an unrelated change, so a
        # pass below is the list's and not a list that matches everything.
        git(root, "reset", "-q", "--hard", base)
        write(root, "README.md", "2\n")
        git(root, "commit", "-qam", "readme")
        rc, out, log = run_detect(root, "pull_request", base, watched=watched)
        check(f"{path}: an unrelated change skips the jobs", rc == 0 and out == "run=false\n", out + log)
        for kind, inputs in kinds.items():
            for rel in inputs:
                if rel not in MAY_BE_ABSENT:
                    check(f"{path}: {rel} exists", (REPO_ROOT / rel).is_file())
                git(root, "reset", "-q", "--hard", base)
                write(root, rel, "x\n")
                git(root, "add", "-A")
                git(root, "commit", "-qm", rel)
                rc, out, log = run_detect(root, "pull_request", base, watched=watched)
                check(f"{path}: WATCHED covers {rel} ({kind})", rc == 0 and out == "run=true\n", out + log)


def run_summary(run: str, results: dict | str) -> tuple[int, str]:
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "RUN": run,
        "RESULTS": results if isinstance(results, str) else json.dumps(
            {job: {"result": r, "outputs": {}} for job, r in results.items()}
        ),
    }
    proc = subprocess.run(
        ["bash", "--noprofile", "--norc", "-e", "-o", "pipefail", "-c", SUMMARY_SCRIPT],
        env=env, capture_output=True, text=True, encoding="utf-8",
    )
    return proc.returncode, proc.stdout + proc.stderr


for why, run, results, passes in [
    ("every job passed", "true", {"changes": "success", "a": "success", "b": "success"}, True),
    ("nothing watched changed and the jobs skipped", "false", {"changes": "success", "a": "skipped", "b": "skipped"}, True),
    ("a job failed", "true", {"changes": "success", "a": "failure", "b": "success"}, False),
    ("a job was cancelled", "true", {"changes": "success", "a": "cancelled", "b": "success"}, False),
    ("a job skipped when it should have run", "true", {"changes": "success", "a": "success", "b": "skipped"}, False),
    ("a job failed though nothing watched changed", "false", {"changes": "success", "a": "failure"}, False),
    ("the changes job failed", "", {"changes": "failure", "a": "skipped"}, False),
    ("the changes job was cancelled", "", {"changes": "cancelled", "a": "skipped"}, False),
    ("a verdict but no changes job result", "false", {"a": "skipped"}, False),
    ("a verdict that is neither true nor false", "maybe", {"changes": "success", "a": "success"}, False),
    ("no results at all", "false", {}, False),
    ("results that are not JSON", "false", "not json", False),
]:
    rc, out = run_summary(run, results)
    check(f"summary: {why} {'passes' if passes else 'fails'}", (rc == 0) == passes, out)

print("required checks: the list, CONTRIBUTING.md and the workflows (#1906)")

from semver_ci import MATRIX_SUFFIX, could_render_to, has_matrix, name_tokens  # noqa: E402

CONTRIBUTING = REPO_ROOT / "CONTRIBUTING.md"
# Required since #2431, and in REQUIRED_CHECKS already, but not yet listed in
# CONTRIBUTING.md, which the owner edits. Each must be missing from it, and
# none may be listed there wrongly. The change that lists them in
# CONTRIBUTING.md must empty this set too, or the cross-check fails.
NOT_YET_IN_CONTRIBUTING = frozenset({SELFTEST, PERF, FUZZ, AEC, VERIFY})
MATRIX_EXPR = re.compile(r"\$\{\{\s*matrix\.([A-Za-z0-9_-]+)\s*\}\}")
# Any expression that reads the matrix context.
READS_MATRIX = re.compile(r"\$\{\{[^}]*\bmatrix\b")


def contributing_checks(text: str) -> tuple[int | None, list[tuple[list[str], str, str]]]:
    """(stated count, [(names, workflow file, job id)]) from step 4's list.

    The list follows "Master requires N checks" and runs to the first line
    that is not a list item or its continuation. Raises ValueError when it
    is not there or an item does not read as `names`: `file`, job `id`."""
    lines = text.splitlines()
    starts = [i for i, line in enumerate(lines) if "Master requires " in line]
    if len(starts) != 1:
        raise ValueError(f"CONTRIBUTING.md says 'Master requires' {len(starts)} times, not once")
    head = " ".join(lines[starts[0] : starts[0] + 2])
    stated = re.search(r"Master requires (\d+) checks", head)
    count = int(stated.group(1)) if stated else None
    items: list[str] = []
    for line in lines[starts[0] + 1 :]:
        stripped = line.strip()
        if stripped.startswith("- "):
            items.append(stripped[2:])
        elif items and stripped and line.startswith("     "):
            items[-1] += " " + stripped
        elif items:
            break
    if not items:
        raise ValueError("CONTRIBUTING.md lists no required checks after 'Master requires'")
    parsed = []
    item_re = re.compile(r"(?P<names>.+?): `(?P<file>[^`]+\.ya?ml)`, job `(?P<job>[^`]+)`")
    for item in items:
        m = item_re.match(item)
        names = re.findall(r"`([^`]+)`", m.group("names")) if m else []
        if not m or not names:
            raise ValueError(f"CONTRIBUTING.md: cannot read the item {item!r:.100}")
        parsed.append((names, m.group("file"), m.group("job")))
    return count, parsed


def job_renders(job_id: str, job: object) -> tuple[set[str] | None, str]:
    """(every name the job can post, its name template).

    A name built only from `matrix.<key>` expressions, over a matrix that
    is one `include:` list or plain lists of values, is rendered for each
    combination. A matrix job whose name, or id when it has none, reads no
    matrix value posts that name followed by its values in parentheses; that
    and any other expression give None, with a template to match instead."""
    if not isinstance(job, dict):
        return {job_id}, job_id
    name = job.get("name")
    if not isinstance(name, str):
        name = job_id
    if has_matrix(job) and not READS_MATRIX.search(name):
        return None, name + MATRIX_SUFFIX
    if "${{" not in name:
        return {name}, name
    keys = MATRIX_EXPR.findall(name)
    if "${{" in MATRIX_EXPR.sub("", name) or not keys:
        return None, name
    strategy = job.get("strategy")
    matrix = strategy.get("matrix") if isinstance(strategy, dict) else None
    if not isinstance(matrix, dict):
        return None, name
    if set(matrix) == {"include"} and isinstance(matrix["include"], list):
        rows = matrix["include"]
    elif "include" not in matrix and "exclude" not in matrix and all(isinstance(v, list) for v in matrix.values()):
        import itertools

        rows = [dict(zip(matrix, combo)) for combo in itertools.product(*matrix.values())]
    else:
        return None, name
    if not all(isinstance(r, dict) and all(k in r for k in keys) for r in rows):
        return None, name
    return {MATRIX_EXPR.sub(lambda m, r=r: str(r[m.group(1)]), name) for r in rows}, name


def jobs_posting(check_name: str, text: str) -> list[str]:
    """The ids of the jobs in a workflow that post `check_name`."""
    doc = yaml.safe_load(text)
    jobs = doc.get("jobs") if isinstance(doc, dict) else None
    found = []
    for job_id, job in (jobs or {}).items():
        renders, template = job_renders(str(job_id), job)
        if renders is not None:
            hit = check_name in renders
        else:
            hit = could_render_to(name_tokens(template), check_name)
        if hit:
            found.append(str(job_id))
    return found


def required_check_problems(
    required: dict[str, str],
    contributing: str,
    workflow_text: Callable[[str], str],
    not_yet: frozenset[str] = NOT_YET_IN_CONTRIBUTING,
) -> list[str]:
    """Where the list, CONTRIBUTING.md and the owners' job names disagree."""
    problems = []
    job_of: dict[str, list[str]] = {}
    for check_name, owner in required.items():
        try:
            ids = jobs_posting(check_name, workflow_text(owner))
        except (OSError, yaml.YAMLError) as err:
            problems.append(f"{owner}: cannot read it for '{check_name}': {err}")
            continue
        job_of[check_name] = ids
        if len(ids) != 1:
            problems.append(f"{owner} has {len(ids)} jobs that post '{check_name}', not one: {ids}")
    try:
        count, items = contributing_checks(contributing)
    except ValueError as err:
        return problems + [str(err)]
    listed: dict[str, tuple[str, str]] = {}
    for names, file, job_id in items:
        for check_name in names:
            if check_name in listed:
                problems.append(f"CONTRIBUTING.md lists '{check_name}' twice")
            listed[check_name] = (file, job_id)
    if count != len(listed):
        problems.append(f"CONTRIBUTING.md says master requires {count} checks and lists {len(listed)}")
    for check_name, (file, job_id) in sorted(listed.items()):
        owner = required.get(check_name)
        if owner is None:
            problems.append(f"CONTRIBUTING.md lists '{check_name}', which REQUIRED_CHECKS lacks")
            continue
        if owner != f".github/workflows/{file}":
            problems.append(f"CONTRIBUTING.md puts '{check_name}' in {file}; REQUIRED_CHECKS says {owner}")
        if job_of.get(check_name) != [job_id]:
            problems.append(
                f"CONTRIBUTING.md says job `{job_id}` posts '{check_name}'; {owner} has {job_of.get(check_name)}"
            )
    for check_name in sorted(set(required) - set(listed) - not_yet):
        problems.append(f"REQUIRED_CHECKS has '{check_name}', which CONTRIBUTING.md does not list")
    for check_name in sorted(not_yet & set(listed)):
        problems.append(
            f"CONTRIBUTING.md lists '{check_name}' now; drop it from NOT_YET_IN_CONTRIBUTING"
        )
    for check_name in sorted(not_yet - set(required)):
        problems.append(f"'{check_name}' waits for CONTRIBUTING.md but is not in REQUIRED_CHECKS")
    return problems


def repo_workflow(path: str) -> str:
    return (REPO_ROOT / path).read_text(encoding="utf-8")


contributing_text = CONTRIBUTING.read_text(encoding="utf-8")
problems = required_check_problems(REQUIRED_CHECKS, contributing_text, repo_workflow)
check("REQUIRED_CHECKS, CONTRIBUTING.md and the owners' job names agree", problems == [], "\n".join(problems))
_, items = contributing_checks(contributing_text)
listed = {n for names, _, _ in items for n in names}
check(
    "CONTRIBUTING.md lists every required check but the ones waiting for it",
    listed == set(REQUIRED_CHECKS) - NOT_YET_IN_CONTRIBUTING,
    repr(sorted(set(REQUIRED_CHECKS) ^ listed)),
)
check(
    "CodeQL's matrix job posts exactly the two Analyze checks",
    job_renders("analyze", yaml.safe_load(repo_workflow(CODEQL_YML))["jobs"]["analyze"])[0]
    == {"Analyze (rust)", "Analyze (javascript-typescript)"},
)


def problems_with(
    *,
    required: dict[str, str] | None = None,
    contributing: str | None = None,
    edits: dict[str, Callable[[str], str]] | None = None,
    not_yet: frozenset[str] = NOT_YET_IN_CONTRIBUTING,
) -> list[str]:
    def text_of(path: str) -> str:
        text = repo_workflow(path)
        return (edits or {}).get(path, lambda t: t)(text)

    return required_check_problems(
        dict(REQUIRED_CHECKS if required is None else required),
        contributing_text if contributing is None else contributing,
        text_of,
        not_yet,
    )


def synthetic_contributing(names) -> str:
    """A step 4 that lists `names`, each with its owner and job, so a case
    does not hang on what the real CONTRIBUTING.md lists today."""
    lines = [f"   Master requires {len(list(names))} checks, each named here:"]
    for check_name in names:
        owner = REQUIRED_CHECKS[check_name]
        (job_id,) = jobs_posting(check_name, repo_workflow(owner))
        lines.append(f"   - `{check_name}`: `{owner.rsplit('/', 1)[1]}`, job `{job_id}`.")
    return "\n".join(lines) + "\n\nAfter the list.\n"


check(
    "a synthetic CONTRIBUTING.md listing every check passes with nothing waiting",
    problems_with(contributing=synthetic_contributing(REQUIRED_CHECKS), not_yet=frozenset()) == [],
    "\n".join(problems_with(contributing=synthetic_contributing(REQUIRED_CHECKS), not_yet=frozenset())),
)


def rename(old: str, new: str) -> Callable[[str], str]:
    def edit(text: str) -> str:
        assert f"name: {old}\n" in text, old
        return text.replace(f"name: {old}\n", f"name: {new}\n", 1)

    return edit


# Each way the three can disagree is a problem.
for why, kwargs, needle in [
    (
        "a required check renamed in ci.yml but not in the list",
        {"edits": {CI_YML: rename("Build extension", "Build the extension")}},
        "0 jobs that post 'Build extension'",
    ),
    (
        "a required check renamed in changelog-required.yml",
        {"edits": {CHANGELOG_YML: rename(CHANGELOG, "CHANGELOG entry")}},
        f"0 jobs that post '{CHANGELOG}'",
    ),
    (
        "a CodeQL language renamed in its matrix",
        {"edits": {CODEQL_YML: lambda t: t.replace("language: rust", "language: rust-lang", 1)}},
        "0 jobs that post 'Analyze (rust)'",
    ),
    (
        "a matrix added to a job whose name reads no matrix value",
        {"edits": {SEMGREP_YML: lambda t: t.replace("\n  semgrep:\n", "\n  semgrep:\n    strategy:\n      matrix:\n        os: [a]\n", 1)}},
        "0 jobs that post 'Semgrep SAST'",
    ),
    (
        "a second matrix job named `Analyze` in codeql.yml",
        {"edits": {CODEQL_YML: lambda t: t + matrix_job("extra", "Analyze")}},
        "2 jobs that post 'Analyze (rust)'",
    ),
    (
        "a second job posting a check in its owner",
        {"edits": {SEMGREP_YML: lambda t: t + job("again", "Semgrep SAST")}},
        "2 jobs that post 'Semgrep SAST'",
    ),
    (
        "a check moved to another workflow but not in the list",
        {"required": {**REQUIRED_CHECKS, "Semgrep SAST": CI_YML}},
        "0 jobs that post 'Semgrep SAST'",
    ),
    (
        "a name in CONTRIBUTING the list lacks",
        {"required": {k: v for k, v in REQUIRED_CHECKS.items() if k != "Semgrep SAST"}},
        "CONTRIBUTING.md lists 'Semgrep SAST', which REQUIRED_CHECKS lacks",
    ),
    (
        "a name in CONTRIBUTING no workflow defines",
        {
            "contributing": contributing_text.replace(
                "   - `Semgrep SAST`: `semgrep.yml`, job `semgrep`.\n",
                "   - `Semgrep SAST`: `semgrep.yml`, job `semgrep`.\n   - `Docs build`: `docs.yml`, job `docs`.\n",
            )
        },
        "CONTRIBUTING.md lists 'Docs build', which REQUIRED_CHECKS lacks",
    ),
    (
        "a name in the list CONTRIBUTING lacks",
        {"contributing": contributing_text.replace("   - `Semgrep SAST`: `semgrep.yml`, job `semgrep`.\n", "")},
        "REQUIRED_CHECKS has 'Semgrep SAST', which CONTRIBUTING.md does not list",
    ),
    (
        "a name renamed in CONTRIBUTING only",
        {"contributing": contributing_text.replace("`Build extension`:", "`Build the extension`:")},
        "CONTRIBUTING.md lists 'Build the extension', which REQUIRED_CHECKS lacks",
    ),
    (
        "CONTRIBUTING naming the wrong workflow",
        {"contributing": contributing_text.replace("`Semgrep SAST`: `semgrep.yml`", "`Semgrep SAST`: `ci.yml`")},
        "CONTRIBUTING.md puts 'Semgrep SAST' in ci.yml",
    ),
    (
        "CONTRIBUTING naming the wrong job",
        {"contributing": contributing_text.replace("job `range-hosts`", "job `range`")},
        "CONTRIBUTING.md says job `range` posts 'Color range agrees across hosts'",
    ),
    (
        "a job renamed in the workflow but not in CONTRIBUTING",
        {"edits": {CI_YML: lambda t: t.replace("\n  range-hosts:\n", "\n  range:\n", 1)}},
        "CONTRIBUTING.md says job `range-hosts` posts 'Color range agrees across hosts'",
    ),
    (
        "CONTRIBUTING's count out of step with its list",
        {"contributing": re.sub(r"Master requires \w+ checks", "Master requires 12 checks", contributing_text)},
        "says master requires 12 checks and lists",
    ),
    (
        "CONTRIBUTING listing a check twice",
        {
            "contributing": contributing_text.replace(
                "   - `Semgrep SAST`: `semgrep.yml`, job `semgrep`.\n",
                "   - `Semgrep SAST`: `semgrep.yml`, job `semgrep`.\n" * 2,
            )
        },
        "lists 'Semgrep SAST' twice",
    ),
    (
        "a waiting name dropped from the list",
        {
            "required": {k: v for k, v in REQUIRED_CHECKS.items() if k != PERF},
            "contributing": synthetic_contributing([c for c in REQUIRED_CHECKS if c != PERF]),
            "not_yet": frozenset({PERF}),
        },
        f"'{PERF}' waits for CONTRIBUTING.md but is not in REQUIRED_CHECKS",
    ),
    (
        "a waiting name that CONTRIBUTING lists",
        {"contributing": synthetic_contributing(REQUIRED_CHECKS), "not_yet": frozenset({PERF})},
        f"CONTRIBUTING.md lists '{PERF}' now; drop it from NOT_YET_IN_CONTRIBUTING",
    ),
    (
        "a name CONTRIBUTING lacks, with nothing waiting",
        {
            "contributing": synthetic_contributing([c for c in REQUIRED_CHECKS if c != PERF]),
            "not_yet": frozenset(),
        },
        f"REQUIRED_CHECKS has '{PERF}', which CONTRIBUTING.md does not list",
    ),
    (
        "CONTRIBUTING without the list",
        {"contributing": contributing_text.replace("Master requires", "Master needs")},
        "says 'Master requires' 0 times",
    ),
    (
        "an item CONTRIBUTING lists in another shape",
        {"contributing": contributing_text.replace("`Semgrep SAST`: `semgrep.yml`, job `semgrep`.", "`Semgrep SAST`, from semgrep.yml.")},
        "cannot read the item",
    ),
]:
    found = problems_with(**kwargs)
    check(f"cross-check: {why} is a problem", any(needle in p for p in found), "\n".join(found))

check(
    "CONTRIBUTING.md's Analyze pair reads as one item of two names",
    (["Analyze (rust)", "Analyze (javascript-typescript)"], "codeql.yml", "analyze") in items,
    repr(items),
)


print("scripts the required checks run (#2637)")

# A required check that runs a script from the PR's own checkout passes on
# whatever that copy says, so a PR could edit the script to pass and need no
# label. Every such script is in GUARDED. Here they are found, not written
# out: every step of every job in each REQUIRED_CHECKS workflow, then every
# repo script a found shell script runs and every sibling module a found
# Python script imports. So a new step, or a new call inside run.sh, that
# names an unguarded script fails here.
#
# This is a drift detector, not a defense. It catches a required check that
# comes to run a new script in the plain ways the workflows run them today.
# Someone who sets out to run an unguarded script can get past it, and only
# review stops that. It does not follow npm scripts (`npm run`, `npm test`),
# `python -m`, a `cd` before a relative path, `subprocess` calls, `.mjs`
# imports, globs or paths built from variables, or `cargo run` of a repo
# binary. GUARDED also holds files this search cannot find (hook scripts
# that hold a guarded gate, `.cargo/config.toml`); the tuple above pins
# those.
#
# A path counts when it names a file in the repository, tried from the
# step's working directory (or the script's own directory) and then from the
# root. A directory variable in front of it (`$REPO_ROOT/`, `"$CRATE_DIR"/`,
# `${{ github.workspace }}/`) is dropped, and the path tried the same way.
# A shell script is read whole, comments included, which can only ask for
# more. A Python script is followed by its imports only: its strings and
# docstrings name many paths it never runs. A `.mjs` or `.js` script is not
# followed.
#
# Left out on purpose: the test programs under `crates/*/tests/` that the
# wasm and range-hosts jobs run. They are code under review, as the Rust
# tests that `cargo test` runs are, and they change with most features.
# Also left out: the hooks `pre-commit run` runs. The workflow step names
# pre-commit, and `.pre-commit-config.yaml` names the hooks.
SCRIPT_SUFFIXES = "py|sh|mjs|cjs|js"
DIR_VARIABLE = re.compile(r'"?\$(?:\{\{[^}]*\}\}|\{\w+\}|\w+)"?/')
SCRIPT_PATH = re.compile(rf"(?<![\w.$/-])((?:[\w.-]+/)*[\w-][\w.-]*\.(?:{SCRIPT_SUFFIXES}))(?![\w.-])")
TEST_PROGRAM = re.compile(r"^crates/[^/]+/tests/")
REPO_REAL = REPO_ROOT.resolve()


def repo_script(token: str, base: str) -> str | None:
    """The repo-relative file `token` names from `base`, or None."""
    for start in (REPO_REAL / base, REPO_REAL):
        candidate = (start / token).resolve()
        if candidate.is_relative_to(REPO_REAL) and candidate.is_file():
            return candidate.relative_to(REPO_REAL).as_posix()
    return None


def scripts_named(text: str, base: str) -> set[str]:
    text = DIR_VARIABLE.sub("./", text)
    return {found for token in SCRIPT_PATH.findall(text) if (found := repo_script(token, base))}


def local_imports(path: str) -> set[str]:
    """The sibling modules a repo Python script imports, as repo paths."""
    import ast

    here = Path(path).parent
    names = set()
    for node in ast.walk(ast.parse((REPO_REAL / path).read_text(encoding="utf-8"))):
        if isinstance(node, ast.Import):
            names |= {alias.name.split(".")[0] for alias in node.names}
        elif isinstance(node, ast.ImportFrom) and node.module and node.level == 0:
            names.add(node.module.split(".")[0])
    return {(here / f"{n}.py").as_posix() for n in names if (REPO_REAL / here / f"{n}.py").is_file()}


def working_directory(owner: object, default: str) -> str:
    run = ((owner.get("defaults") or {}).get("run") or {}) if isinstance(owner, dict) else {}
    return str(run.get("working-directory", default))


def required_scripts(workflows: dict[str, dict]) -> dict[str, set[str]]:
    """Every repo script the workflows' steps reach, each with what reaches it."""
    found: dict[str, set[str]] = {}
    for path, doc in workflows.items():
        top = working_directory(doc, "")
        for job_id, job in (doc.get("jobs") or {}).items():
            in_job = working_directory(job, top)
            for i, step in enumerate(job.get("steps") or []):
                if "run" not in step:
                    continue
                where = f"{path}, job {job_id}, step {step.get('name', i)!r}"
                for script in scripts_named(str(step["run"]), str(step.get("working-directory", in_job))):
                    found.setdefault(script, set()).add(where)
    queue = sorted(found)
    while queue:
        script = queue.pop()
        if script.endswith(".sh"):
            reached = scripts_named((REPO_REAL / script).read_text(encoding="utf-8"), str(Path(script).parent))
        elif script.endswith(".py"):
            reached = local_imports(script)
        else:
            continue
        for other in sorted(reached - {script}):
            if other not in found:
                queue.append(other)
            found.setdefault(other, set()).add(f"run by {script}")
    return found


def unguarded(found: dict[str, set[str]], guarded) -> list[str]:
    return [
        f"{script} is not in GUARDED; reached from {', '.join(sorted(found[script]))}"
        for script in sorted(found)
        if script not in guarded and not TEST_PROGRAM.match(script)
    ]


def local_uses(workflows: dict[str, dict]) -> list[str]:
    """Each job or step that runs a local action or reusable workflow."""
    return [
        f"{path}, job {job_id}: {owner['uses']}"
        for path, doc in workflows.items()
        for job_id, job in (doc.get("jobs") or {}).items()
        for owner in [job, *(job.get("steps") or [])]
        if str(owner.get("uses", "")).startswith("./")
    ]


REQUIRED_WORKFLOWS = {path: load_workflow(path) for path in sorted(set(REQUIRED_CHECKS.values()))}
FOUND = required_scripts(REQUIRED_WORKFLOWS)
# The discovery reads `run:` steps only. A local action or reusable workflow
# would run steps it cannot see, so none may be used until it can.
check("no required workflow uses a local action or workflow", local_uses(REQUIRED_WORKFLOWS) == [], repr(local_uses(REQUIRED_WORKFLOWS)))
NOW_UNGUARDED = unguarded(FOUND, GUARDED)
check("every script a required check runs is in GUARDED", NOW_UNGUARDED == [], "\n".join(NOW_UNGUARDED))
# The cases below compare with NOW_UNGUARDED, so a miss above fails there
# once, not in each of them too.

# The discovery must reach each kind of call, or the check above passes over
# a short list.
for script, via in [
    ("tools/check_changelog_required.py", "changelog-required.yml"),
    ("scripts/verify.sh", "verify.yml"),
    ("crates/fieldglass-perf/run.sh", "perf.yml"),
    ("tools/check_perf_gate.py", "run by crates/fieldglass-perf/run.sh"),
    ("crates/fieldglass-perf/corpus/generate.py", "run by crates/fieldglass-perf/run.sh"),
    ("crates/fieldglass-wasm/build.sh", "run by crates/fieldglass-perf/run.sh"),
    ("tools/build_aec_fixtures.py", "run by tools/aec_oracle.py"),
    ("tools/release_notes.py", "run by tools/check_changelog_required.py"),
    ("tools/with-window-manager.sh", "job build-extension"),
    ("crates/fieldglass-wasm/tests/node/range_hosts.mjs", "job range-hosts"),
]:
    check(f"the discovery reaches {script}", any(via in w for w in FOUND.get(script, ())), repr(FOUND.get(script)))
check(
    "the discovery skips what a Python script only mentions",
    "tools/gen_api_declarations.py" not in FOUND and "extension/scripts/copy-package-files.cjs" not in FOUND,
    repr(sorted(FOUND)),
)

# Every entry the discovery requires is load-bearing: drop any one and the
# check fails, naming it.
for script in sorted(s for s in FOUND if not TEST_PROGRAM.match(s)):
    problems = [p for p in unguarded(FOUND, tuple(g for g in GUARDED if g != script)) if p not in NOW_UNGUARDED]
    check(f"dropping {script} from GUARDED fails", len(problems) == 1 and problems[0].startswith(f"{script} is not"), repr(problems))


def with_step(run: str, working_dir: str | None = None, job_dir: str | None = None, workflow: str = CI_YML) -> dict[str, dict]:
    """The real required workflows, with one more step in `workflow` (ci.yml)."""
    docs = {path: json.loads(json.dumps(doc)) for path, doc in REQUIRED_WORKFLOWS.items()}
    step: dict = {"name": "Added", "run": run}
    if working_dir is not None:
        step["working-directory"] = working_dir
    job: dict = {"runs-on": "ubuntu-24.04", "steps": [step]}
    if job_dir is not None:
        job["defaults"] = {"run": {"working-directory": job_dir}}
    docs[workflow]["jobs"]["added"] = job
    return docs


# An added step that runs an unguarded repo script fails the check, however
# the step spells the call. tools/check_workspace_lints.py and
# tools/check_unused_dependencies.py are real scripts outside GUARDED.
LINTS = "tools/check_workspace_lints.py"
for why, docs, expected in [
    ("python3 and a path", with_step(f"python3 {LINTS}"), LINTS),
    ("python3 -I and a ./ path", with_step(f"python3 -I ./{LINTS} --check"), LINTS),
    ("bash and a path", with_step("bash tools/with-window-manager.sh && bash tools/fetch_samples.sh"), "tools/fetch_samples.sh"),
    ("a bare executable path", with_step("./tools/fetch_samples.sh"), "tools/fetch_samples.sh"),
    ("a later line of a run: | block", with_step(f"set -euo pipefail\necho start\n  python3 \\\n    {LINTS} \\\n    --flag\n"), LINTS),
    ("a quoted path", with_step(f'python3 "{LINTS}"'), LINTS),
    ("a directory variable", with_step(f'python3 "$GITHUB_WORKSPACE/{LINTS}"'), LINTS),
    ("a workflow expression", with_step(f"python3 ${{{{ github.workspace }}}}/{LINTS}"), LINTS),
    ("the step's working directory", with_step(f"python3 ../{LINTS}", working_dir="extension"), LINTS),
    ("the job's default working directory", with_step("python3 check_workspace_lints.py", job_dir="tools"), LINTS),
    ("a script under crates/ that is not a test", with_step("python3 crates/fieldglass-perf/manifests/build_era5.py"), "crates/fieldglass-perf/manifests/build_era5.py"),
    ("a module the added Python script imports", with_step("python3 tools/test_check_publish_list.py"), "tools/check_publish_list.py"),
]:
    problems = unguarded(required_scripts(docs), GUARDED)
    check(f"an unguarded script in an added step fails: {why}", any(p.startswith(f"{expected} is not") for p in problems), repr(problems))

for why, run in [
    ("a path that is not in the repository", "python3 tools/json.py"),
    ("a JSON file", "cat crates/fieldglass-perf/manifests/era5.json"),
    ("a guarded script", "python3 -I tools/semver_ci.py guard"),
    ("a test program", "node crates/fieldglass-wasm/tests/node/conformance.mjs"),
]:
    problems = unguarded(required_scripts(with_step(run)), GUARDED)
    check(f"an added step is fine with {why}", problems == NOW_UNGUARDED, repr(problems))
added = with_step("true")
added[CI_YML]["jobs"]["added"]["steps"].append({"uses": "./.github/actions/local"})
check("a local action in a required workflow is refused", local_uses(added) == [f"{CI_YML}, job added: ./.github/actions/local"], repr(local_uses(added)))
added[CI_YML]["jobs"]["called"] = {"uses": "./.github/workflows/called.yml"}
check("a local reusable workflow in a required workflow is refused", len(local_uses(added)) == 2, repr(local_uses(added)))
with tempfile.TemporaryDirectory() as tmp:
    outside = Path(tmp).resolve() / "outside.sh"
    outside.write_text("true\n", encoding="utf-8")
    run = f"bash {os.path.relpath(outside, REPO_REAL)}"
    problems = unguarded(required_scripts(with_step(run)), GUARDED)
    check("an added step is fine with a path outside the repository", problems == NOW_UNGUARDED, f"{run}: {problems!r}")


print("guarded Python scripts run isolated (#2657)")

# Without -I, Python puts the script's directory first on its module path,
# so a file beside a guarded script could stand in for a module it imports.
# The guard above refuses such files without the label; running every
# guarded script with -I is the other half, so that one rule forgotten does
# not reopen it. Every `python3 <script>.py` in a step of a required
# workflow, or in a guarded shell script, that names a guarded script must
# pass -I. Like the discovery above, this is a drift detector over the
# plain spellings the workflows use, not a parser. The quoted argument of an
# `echo` is skipped.
PY_CALL = re.compile(r"\bpython3?((?:\s+-[A-Za-z]+)*)\s+(\S+\.py)(?![\w.-])")
ECHOED = re.compile(r"""\becho\s+(?:"[^"]*"|'[^']*')""")


def run_texts(workflows: dict[str, dict]) -> list[tuple[str, str, str, str]]:
    """(text, base, where, file) for each `run:` step and guarded shell script."""
    texts: list[tuple[str, str, str, str]] = []
    for path, doc in workflows.items():
        top = working_directory(doc, "")
        for job_id, job in (doc.get("jobs") or {}).items():
            in_job = working_directory(job, top)
            for i, step in enumerate(job.get("steps") or []):
                if "run" in step:
                    where = f"{path}, job {job_id}, step {step.get('name', i)!r}"
                    texts.append((str(step["run"]), str(step.get("working-directory", in_job)), where, path))
    for script in GUARDED:
        if script.endswith(".sh") and (REPO_REAL / script).is_file():
            texts.append(((REPO_REAL / script).read_text(encoding="utf-8"), str(Path(script).parent), script, script))
    return texts


def python_calls(workflows: dict[str, dict]) -> list[tuple[str, str, bool]]:
    """(script, where, isolated) for each call of a guarded Python script."""
    calls = []
    for text, base, where, _ in run_texts(workflows):
        text = DIR_VARIABLE.sub("./", text.replace("\\\n", " "))
        # A quoted echo only prints a call (build.sh tells the reader how
        # to run the size check); it runs nothing.
        for flags, token in PY_CALL.findall(ECHOED.sub("echo", text)):
            found = repo_script(token.strip("\"'"), base)
            if found in GUARDED:
                isolated = any("I" in flag for flag in flags.split())
                calls.append((found, where, isolated))
    return calls


def not_isolated(workflows: dict[str, dict]) -> list[str]:
    return [f"{script} runs without -I in {where}" for script, where, isolated in python_calls(workflows) if not isolated]


check("every guarded Python script a required check runs gets -I", not_isolated(REQUIRED_WORKFLOWS) == [], "\n".join(not_isolated(REQUIRED_WORKFLOWS)))
CALLS = python_calls(REQUIRED_WORKFLOWS)
# The search must see each kind of call, or the check above passes over a
# short list.
for script, via in [
    ("tools/check_packaged_crate_tests.py", "ci.yml"),
    ("tools/check_wasm_bundle_size.py", "ci.yml"),
    ("tools/check_nested_lockfiles.py", "fuzz.yml"),
    ("tools/aec_oracle.py", "aec-oracle.yml"),
    ("tools/check_changelog_required.py", "changelog-required.yml"),
    ("tools/test_semver_ci.py", "semver.yml"),
    ("tools/check_perf_gate.py", "crates/fieldglass-perf/run.sh"),
    ("tools/fetch_perf_data.py", "crates/fieldglass-perf/run.sh"),
    ("crates/fieldglass-perf/corpus/generate.py", "crates/fieldglass-perf/run.sh"),
    ("crates/fieldglass-perf/report.py", "crates/fieldglass-perf/run.sh"),
]:
    check(f"the -I search sees {script} in {via}", any(s == script and via in w for s, w, _ in CALLS), repr(CALLS))
for why, run in [
    ("a plain call", "python3 tools/check_js_api.py --napi x.d.ts"),
    ("python, not python3", "python tools/check_js_api.py"),
    ("another flag only", "python3 -u tools/check_js_api.py"),
    ("a ./ path", "python3 ./tools/check_js_api.py"),
    ("a directory variable", 'python3 "$GITHUB_WORKSPACE/tools/check_js_api.py"'),
    ("a continued line", "python3 \\\n  tools/check_js_api.py \\\n  --flag"),
    ("a later call after an isolated one", "python3 -I tools/semver_ci.py baseline\npython3 tools/check_js_api.py"),
    ("a call after an echo on the same line", "echo start; python3 tools/check_js_api.py"),
]:
    check(f"a guarded script without -I fails: {why}", any("tools/check_js_api.py runs without -I" in p for p in not_isolated(with_step(run))), run)
for why, run in [
    ("-I", "python3 -I tools/check_js_api.py"),
    ("-I among other flags", "python3 -u -I tools/check_js_api.py"),
    ("-I in a combined flag", "python3 -IS tools/check_js_api.py"),
    ("an unguarded script", "python3 tools/check_workspace_lints.py"),
    ("a quoted echo of a call", 'echo "run: python3 tools/check_js_api.py --help"'),
]:
    check(f"a step is fine with {why}", not_isolated(with_step(run)) == [], run)




# `python3 -`, `python3 -m <module>` and `python3 -c <code>` put the working
# directory first on the module path, as a script call puts the script's
# own directory first (#2716). In a guarded file the code such a call runs
# is guarded, so a `json.py` or `pip.py` in the directory it runs from must
# not stand in for what it imports: each such call in a guarded workflow or
# a guarded shell script passes -I. An unguarded workflow is left out, since
# a PR can change the call itself there. Like the check above, a drift
# detector over plain spellings: an interpreter named by a variable is not
# seen.
PY_WORD = re.compile(r"(?<![\w.-])python(?:3(?:\.\d+)?)?(?=[\s;|&)]|$)")
NOT_A_CALL = re.compile(r"\b(?:command\s+-v|which|type|hash)\s+$")
SHELL_STOP = re.compile(r"[;&|)\n]")
REDIRECT = re.compile(r"\d*(?:<<-?|<|>>|>)&?")
# Short options that take the next part of the token, or the next token.
TAKES_ARG = set("XW")


def inline_mode(before: str, args: list[str]) -> tuple[str, bool] | None:
    """('-', '-m' or '-c', isolated) for an interpreter call that runs code
    from stdin, a module or a string; None for a script call or no call."""
    if NOT_A_CALL.search(before):
        return None
    isolated = False
    redirected = before.rstrip().endswith("|")
    tokens = iter(args)
    for token in tokens:
        if REDIRECT.fullmatch(token):
            next(tokens, None)
            redirected = True
            continue
        if REDIRECT.match(token):
            redirected = True
            continue
        if token == "-":
            return "-", isolated
        if token == "--check-hash-based-pycs":
            next(tokens, None)
            continue
        if not token.startswith("-") or token.startswith("--"):
            return None
        for i, flag in enumerate(token[1:]):
            if flag == "I":
                isolated = True
            elif flag in ("m", "c"):
                return f"-{flag}", isolated
            elif flag in TAKES_ARG:
                if i == len(token) - 2:
                    next(tokens, None)
                break
    # No script and no option that names code: Python reads stdin, as in
    # `python3 <<'PY'` or `... | python3`.
    return ("-", isolated) if redirected else None


def inline_calls(texts: list[tuple[str, str]]) -> list[tuple[str, str, bool]]:
    """(mode, where, isolated) for each stdin, module or string call in `texts`."""
    calls = []
    for text, where in texts:
        text = ECHOED.sub("echo", text.replace("\\\n", " "))
        for match in PY_WORD.finditer(text):
            rest = text[match.end() :]
            stop = SHELL_STOP.search(rest)
            args = rest[: stop.start() if stop else len(rest)].split()
            found = inline_mode(text[: match.start()], args)
            if found is not None:
                calls.append((found[0], where, found[1]))
    return calls


def guarded_texts(workflows: dict[str, dict]) -> list[tuple[str, str]]:
    return [(text, where) for text, _, where, file in run_texts(workflows) if file in GUARDED]


def inline_not_isolated(workflows: dict[str, dict]) -> list[str]:
    return [f"python3 {mode} runs without -I in {where}" for mode, where, isolated in inline_calls(guarded_texts(workflows)) if not isolated]


check("every python3 -, -m and -c in a guarded file gets -I", inline_not_isolated(REQUIRED_WORKFLOWS) == [], "\n".join(inline_not_isolated(REQUIRED_WORKFLOWS)))
INLINE = inline_calls(guarded_texts(REQUIRED_WORKFLOWS))
for mode, via in [("-", "crates/fieldglass-wasm/pack.sh"), ("-m", "perf.yml, job perf, step 'Install the corpus writers'")]:
    check(f"the search sees python3 {mode} in {via}", any(m == mode and via in w for m, w, _ in INLINE), repr(INLINE))
check(
    "the search skips what is not a call: command -v python3, a script call, an echo",
    not any("run.sh" in w or "build.sh" in w for _, w, _ in INLINE),
    repr(INLINE),
)
for why, run, mode in [
    ("stdin", "python3 - a b <<'PY'\nprint(1)\nPY", "-"),
    ("a module", "python3 -m pip install -r crates/fieldglass-perf/requirements.txt", "-m"),
    ("a string", "python3 -c 'import json'", "-c"),
    ("python, not python3", "python -m pip --version", "-m"),
    ("a versioned interpreter", "python3.12 -m pip --version", "-m"),
    ("an interpreter by path", "$RUNNER_TEMP/venv/bin/python3 -m pip --version", "-m"),
    ("another flag first", "python3 -u -m pip --version", "-m"),
    ("the module joined to the flag", "python3 -mpip --version", "-m"),
    ("a combined flag", "python3 -Bc 'pass'", "-c"),
    ("-I after the mode, where it is the module's", "python3 -m pip -I", "-m"),
    ("an option with its own argument", "python3 -X dev -m pip", "-m"),
    ("-X taking I as its argument", "python3 -XI -m pip", "-m"),
    ("a heredoc and no script", "python3 <<'PY'\nprint(1)\nPY", "-"),
    ("a redirect and no script", "python3 < input.py", "-"),
    ("a pipe into it", "cat x.py | python3", "-"),
    ("a continued line", "python3 \\\n  -m pip \\\n  install x", "-m"),
    ("after another command", "true && python3 -m pip --version", "-m"),
]:
    for workflow in (PERF_YML, FUZZ_YML):
        problems = inline_not_isolated(with_step(run, workflow=workflow))
        check(f"python3 {mode} without -I fails in {workflow}: {why}", any(p.startswith(f"python3 {mode} runs without -I in {workflow}, job added") for p in problems), f"{run!r}: {problems!r}")
for text in ("python3 - <<'PY'\nPY\n", "python3 -m pip\n"):
    problems = inline_not_isolated(REQUIRED_WORKFLOWS) + [
        f"python3 {m} runs without -I in {w}" for m, w, i in inline_calls([(text, "crates/fieldglass-wasm/pack.sh")]) if not i
    ]
    check(f"a guarded shell script's call without -I fails: {text!r}", len(problems) == 1, repr(problems))
for why, run in [
    ("-I with stdin", "python3 -I - a <<'PY'\nPY"),
    ("-I with a module", "python3 -I -m pip install -r crates/fieldglass-perf/requirements.txt"),
    ("-I joined to -m", "python3 -Im pip"),
    ("-I among other flags", "python3 -u -I -c 'pass'"),
    ("-I in a combined flag", "python3 -IS -m pip"),
    ("-I and a heredoc", "python3 -I <<'PY'\nPY"),
    ("a script call", "python3 tools/check_workspace_lints.py"),
    ("a version query", "python3 --version"),
    ("a lookup of the interpreter", "command -v python3 >/dev/null || exit 1"),
    ("a quoted echo of a call", 'echo "run: python3 -m pip install x"'),
    ("python3 in a message", 'fail "python3 is required"'),
    ("python3 at the end of a comment", "# this step needs python3\ntrue"),
    ("a word that only contains python3", "python3-config --includes && mypython3 -m x"),
]:
    check(f"a guarded workflow is fine with {why}", inline_not_isolated(with_step(run, workflow=PERF_YML)) == [], run)
check("an unguarded workflow is not held to it", inline_not_isolated(with_step("python3 -m pip --version")) == [], CI_YML)


# The two guarded scripts that import a sibling add its directory to the
# end of the module path, after the standard library. Put first, it lets a
# file there stand in for a standard-library module even under -I.
def path_first(source: str) -> bool:
    """Whether `source` calls `sys.path.insert`, assigns into `sys.path`, or
    binds `sys.path` to anything but `sys.path + ...` (#2716)."""
    import ast

    for node in ast.walk(ast.parse(source)):
        target = None
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute) and node.func.attr == "insert":
            target = node.func.value
        elif isinstance(node, (ast.Assign, ast.AugAssign, ast.AnnAssign)):
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            target = next((t.value for t in targets if isinstance(t, ast.Subscript)), None)
            appended = (
                isinstance(node, ast.AugAssign)
                or isinstance(node.value, ast.BinOp)
                and isinstance(node.value.op, ast.Add)
                and ast.unparse(node.value.left) == "sys.path"
            )
            if not appended and any(ast.unparse(t) == "sys.path" for t in targets):
                return True
        if target is not None and ast.unparse(target) == "sys.path":
            return True
    return False


for script in (s for s in GUARDED if s.endswith(".py")):
    source = (REPO_REAL / script).read_text(encoding="utf-8")
    check(f"{script} does not put a directory first on the module path", not path_first(source))
for source in (
    "sys.path.insert(0, here)",
    "sys.path.insert(1, here)",
    "sys.path[:0] = [here]",
    "sys.path[0] = here",
    "sys.path = [here] + sys.path",
    "sys.path = [here, *sys.path]",
    "sys.path: list[str] = [here] + sys.path",
    "x = sys.path = [here] + sys.path",
    "sys.path = sorted(sys.path)",
):
    check(f"putting a directory first is seen: {source}", path_first(source))
for source in ("sys.path.append(here)\nitems.insert(0, x)\nd[0] = 1", "sys.path = sys.path + [here]", "sys.path += [here]", "path = [here] + sys.path"):
    check(f"appending a directory is fine: {source!r}", not path_first(source))

if failures:
    print(f"{failures} failure(s)")
    sys.exit(1)
print("all passed")

#!/usr/bin/env python3
"""Self-test for `check_changelog_matches_tag.py`.

    python3 tools/test_check_changelog_matches_tag.py

The case that matters (#2225): a PR queued behind the prep PR lands a line
under `## [X.Y.Z]` after the tag. That must turn the check red, while a line
under `## [Unreleased]` must not. The end-to-end cases run the real script
against a throwaway git repository with a tag and a `master`.
"""

from __future__ import annotations

import contextlib
import io
import os
import subprocess
import sys
import tempfile
from pathlib import Path

from check_changelog_matches_tag import compare, latest_tag, main

failures = 0


def check(name: str, condition: bool, detail: str = "") -> None:
    global failures
    if condition:
        print(f"  ok   {name}")
    else:
        print(f"  FAIL {name}{': ' + detail if detail else ''}")
        failures += 1


def changelog(
    unreleased: str = "- next\n", released: str = "- shipped\n", older: str = "- old\n"
) -> str:
    return (
        "# Changelog\n\n## [Unreleased]\n\n"
        f"{unreleased}\n## [0.7.0] - 2026-12-20\n\n{released}\n"
        f"## [0.6.2] - 2026-12-10\n\n{older}"
    )


def test_compare() -> None:
    base = changelog()
    check("identical passes", compare(base, base, "0.7.0") == [])
    check(
        "a line added under [Unreleased] passes",
        compare(base, changelog(unreleased="- next\n- late\n"), "0.7.0") == [],
    )
    check(
        "an older section changing does not matter here",
        compare(base, changelog(older="- edited\n"), "0.7.0") == [],
    )
    late = compare(base, changelog(released="- shipped\n- late\n"), "0.7.0")
    check("a line added under [0.7.0] fails", len(late) == 1, str(late))
    check("the diff names the line", bool(late) and "+- late" in late[0], str(late))
    gone = compare(base, changelog(released="- other\n"), "0.7.0")
    check("a changed line fails", len(gone) == 1 and "-- shipped" in gone[0], str(gone))
    check(
        "a section missing on master fails",
        compare(base, "# Changelog\n\n## [Unreleased]\n", "0.7.0") != [],
    )
    check("a section missing at the tag fails", compare("# x\n", base, "0.7.0") != [])
    check("an empty section on master fails", compare(base, changelog(released="\n"), "0.7.0") != [])


def run_git(repo: Path, *args: str) -> None:
    env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}
    subprocess.run(
        [
            "git", "-c", "user.name=t", "-c", "user.email=t@example.com",
            "-c", "commit.gpgsign=false", "-c", "core.hooksPath=" + os.devnull, *args,
        ],
        cwd=repo,
        check=True,
        capture_output=True,
        env=env,
    )


def run_main(repo: Path, argv: list[str]) -> tuple[int, str]:
    cwd = os.getcwd()
    os.chdir(repo)
    sink = io.StringIO()
    try:
        with contextlib.redirect_stdout(sink), contextlib.redirect_stderr(sink):
            status = main(argv)
    finally:
        os.chdir(cwd)
    return status, sink.getvalue()


def commit(repo: Path, text: str, message: str) -> None:
    (repo / "CHANGELOG.md").write_text(text, encoding="utf-8")
    run_git(repo, "add", "CHANGELOG.md")
    run_git(repo, "commit", "-q", "-m", message)


def test_main() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp)
        run_git(repo, "init", "-q", "-b", "master")
        run_git(repo, "config", "gc.auto", "0")
        commit(repo, changelog(), "prep")
        run_git(repo, "tag", "v0.7.0")
        status, out = run_main(repo, ["--tag", "v0.7.0", "--master-ref", "master"])
        check("nothing landed after the tag: green", status == 0, out)

        commit(repo, changelog(unreleased="- next\n- queued\n"), "late [Unreleased] line")
        status, out = run_main(repo, ["--latest", "--master-ref", "master"])
        check("a late [Unreleased] line stays green", status == 0, out)

        late = changelog(unreleased="- next\n", released="- shipped\n- queued\n")
        commit(repo, late, "late [0.7.0] line")
        status, out = run_main(repo, ["--latest", "--master-ref", "master"])
        check("a late [0.7.0] line turns it red", status == 1, out)
        check("annotated as an error", "::error::" in out and "+- queued" in out, out)
        status, out = run_main(repo, ["--tag", "v0.7.0", "--master-ref", "master"])
        check("--tag agrees with --latest", status == 1, out)
        status, out = run_main(repo, ["--tag", "0.7.0", "--master-ref", "master"])
        check("a tag without v is refused", status == 1, out)


def test_latest_tag() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp)
        run_git(repo, "init", "-q", "-b", "master")
        commit(repo, changelog(), "one")
        for tag in ("v0.2.0", "v0.9.0", "v0.10.0"):
            run_git(repo, "tag", tag)
        cwd = os.getcwd()
        os.chdir(repo)
        try:
            found = latest_tag()
        finally:
            os.chdir(cwd)
        check("--latest picks the highest version, not the last name", found == "v0.10.0", str(found))


def run() -> int:
    test_compare()
    test_main()
    test_latest_tag()
    if failures:
        print(f"{failures} check(s) failed")
        return 1
    print("all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(run())

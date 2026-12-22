#!/usr/bin/env python3
"""Check that master's `## [X.Y.Z]` CHANGELOG section is the one the tag shipped.

    python3 tools/check_changelog_matches_tag.py --tag vX.Y.Z [--master-ref origin/master]
    python3 tools/check_changelog_matches_tag.py --latest

`release.yml` publishes the tag's `## [X.Y.Z]` section as the GitHub Release
body. A PR queued behind the prep PR can land its CHANGELOG line under
`[X.Y.Z]` before the tag, and the merge group checks nothing about that
section. Then `master`'s section has a line the release never published (#2225). This check compares
the two sections, read with `release_notes.section`, and fails on any
difference. A line added under `[Unreleased]` is not in the section and does
not matter.

`--latest` picks the highest `v*` tag by version order, so a run on a push to
`master` checks the newest release. Older sections are left alone.
"""

from __future__ import annotations

import argparse
import difflib
import subprocess
import sys

from release_notes import problems, section


def compare(tag_changelog: str, master_changelog: str, version: str) -> list[str]:
    """Why master's `## [version]` section is not the tag's; empty if it is.

    A difference is reported as a unified diff with the tag's text on the `-`
    side. A section missing or empty on either side is a difference too, named
    by `release_notes.problems`.
    """
    shipped = section(tag_changelog, version)
    current = section(master_changelog, version)
    errors = [f"tag: {e}" for e in problems(version, shipped)]
    errors += [f"master: {e}" for e in problems(version, current)]
    if errors:
        return errors
    assert shipped is not None and current is not None
    if shipped == current:
        return []
    diff = "".join(
        difflib.unified_diff(
            shipped.splitlines(keepends=True),
            current.splitlines(keepends=True),
            fromfile=f"v{version} (shipped)",
            tofile=f"master [{version}]",
        )
    )
    return [
        f"master's '## [{version}]' section of CHANGELOG.md differs from the "
        f"one tag v{version} published as the release notes:\n{diff}"
    ]


def git(*args: str) -> str:
    return subprocess.run(
        ["git", *args], check=True, capture_output=True, text=True, encoding="utf-8"
    ).stdout


def latest_tag() -> str | None:
    tags = git("tag", "--list", "v*", "--sort=-v:refname").split()
    return tags[0] if tags else None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    which = parser.add_mutually_exclusive_group(required=True)
    which.add_argument("--tag", help="the release tag, vX.Y.Z")
    which.add_argument("--latest", action="store_true", help="the newest v* tag")
    parser.add_argument("--master-ref", default="origin/master")
    args = parser.parse_args(argv)

    tag = latest_tag() if args.latest else args.tag
    if tag is None:
        print("::error::no v* tag in this checkout (fetch tags)", file=sys.stderr)
        return 1
    if not tag.startswith("v"):
        print(f"::error::tag {tag!r} is not of the form vX.Y.Z", file=sys.stderr)
        return 1
    version = tag[1:]
    errors = compare(
        git("show", f"{tag}:CHANGELOG.md"),
        git("show", f"{args.master_ref}:CHANGELOG.md"),
        version,
    )
    for error in errors:
        print(f"::error::{error}", file=sys.stderr)
    if not errors:
        print(f"[{version}] on {args.master_ref} matches {tag}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())

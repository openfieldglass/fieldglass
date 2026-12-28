#!/usr/bin/env python3
r"""Fail if a format string under `crates/*/src` shows a value with Rust `Debug`.

    python3 tools/check_debug_format.py
    python3 tools/check_debug_format.py --list   # print every site found

`{:?}` puts Rust's spelling of a value into text a person reads: `Some(3)`,
`[3, 4]`, `Gzip`, `0..12`. #2485 took those out of refusal and finding text and
this keeps them out (#2613).

**What is scanned.** Every string literal holding a `Debug` placeholder
(`{:?}`, `{x:?}`, `{0:?}`, `{:#?}`, `{:>8?}`, `{:x?}`), whatever it is an
argument of: `format!`, `write!`, `writeln!`, `format_args!`, the refusal
macros, `thiserror`'s `#[error("...")]`, `panic!`, `unreachable!` and any macro
of our own. Naming the macros that count would let a new wrapper through, so
the list is of the ones that do not (`UNCOUNTED_MACROS`). The literals of one
`concat!` are read as one string.

Panics count because a user can read them: the Node addon turns a caught
panic's payload into the call's error message (`off_thread.rs` and `handle.rs`
in `fieldglass-napi`), which the extension shows. `assert*` and `debug_assert*`
are not counted: their message belongs to a failed assertion, and the payload
reads as a programming error rather than as a refusal of the user's file.

**What is not scanned.** Comments; code that only a test build compiles
(`#[test]`, `#[cfg(test)]`, `#[cfg(all(test, ..))]`, and the files such a
`mod x;` names). `cfg(any(test, ..))` and `cfg(not(test))` also ship, so they
are scanned, and so is a directory under `src` that is merely named `tests`.
`crates/*/tests` is outside the scan.

**The allow list.** A text scan cannot tell a `&str`, whose `Debug` is the
quoted text, from an enum, so every existing site is pinned in `ALLOWED` with a
reason. An entry is keyed by file and by the format string as written (a
`\` line continuation joined), not by line number, and counts its occurrences.
A new site fails until it is written in words or listed; an entry whose site is
gone, or whose count is off, fails too. A string that is only placeholders
(`{value:?}`) says nothing about its site, so its key also carries the arguments
written after it and the enclosing `fn`, as `{:?}, value as f32 in fn shown`.

Accepted limitations: the scan sees only placeholders, so a `Display` impl that
forwards to `Debug`, `Formatter::debug_struct` and `Debug::fmt` pass, and so
does a listed site whose argument changes type under the same text, or one
such site traded for another with the same text (in the same `fn`, for a
string that is only placeholders). A
`#[path]` on a test `mod x;` is not followed, so that file is scanned (the safe
direction).

Exit status: 0 when the sites found are exactly the listed ones, 1 otherwise.
Standard library only. Wired into pre-commit (commit stage), so it also runs in
CI via `pre-commit run --all-files`. Self-test: `tools/test_check_debug_format.py`.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent

# A walk that finds fewer sources than this is looking in the wrong place.
MIN_FILES = 100

UNCOUNTED_MACROS = frozenset(
    {
        "assert",
        "assert_eq",
        "assert_ne",
        "debug_assert",
        "debug_assert_eq",
        "debug_assert_ne",
    }
)

# The reasons an entry gives. A `&str` or `String` shows quoted, which is what
# the sentence wants; write a new reason when none of these fits.
_TEXT = "a &str or String, which Debug only quotes"
_FLOAT = "a float, shown as its shortest round-trip number (`0.5`, `1e-46`, `NaN`)"
_TEST_SUPPORT = "the `testing` feature's byte sources; only tests read these errors"
_HARNESS = "the performance harness, a developer tool that is not published"
_INVARIANT = "unreachable invariant breach; TODO a Display wording"

# (file, site key) -> (occurrences, why the Debug output is right there).
ALLOWED: dict[tuple[str, str], tuple[int, str]] = {
    (
        "crates/fieldglass-bufr/src/file_tables.rs",
        "the tables message defines an entry {f:?} {x:?} {y:?}, which is not a descriptor",
    ): (1, _TEXT),
    (
        "crates/fieldglass-bufr/src/file_tables.rs",
        "the tables message defines {of} with the {what} sign {text:?}, which is neither + nor -",
    ): (1, _TEXT),
    (
        "crates/fieldglass-bufr/src/file_tables.rs",
        "the tables message defines {of} with {what} {text:?}, which is not a number",
    ): (1, _TEXT),
    (
        "crates/fieldglass-bufr/src/file_tables.rs",
        "the tables message gives sequence {defined} the member {member:?}, which is not a descriptor",
    ): (1, _TEXT),
    (
        "crates/fieldglass-core/src/array.rs",
        "; it is read as the nearest {type_name}, {v:?}",
    ): (1, _FLOAT),
    (
        "crates/fieldglass-core/src/array.rs",
        "{v:?} in fn finding",
    ): (1, _FLOAT),
    (
        "crates/fieldglass-core/src/array.rs",
        "{value:?} in fn shown_number",
    ): (1, _FLOAT),
    (
        "crates/fieldglass-core/src/testing.rs",
        "{range:?} runs past the declared {}",
    ): (1, _TEST_SUPPORT),
    (
        "crates/fieldglass-core/src/testing.rs",
        "{range:?} was never fetched; only {:?} was",
    ): (1, _TEST_SUPPORT),
    (
        "crates/fieldglass-geotiff/src/parse.rs",
        "{start:?} in fn quoted_start",
    ): (1, _TEXT),
    (
        "crates/fieldglass-geotiff/src/parse.rs",
        "{start:?}... ({} bytes)",
    ): (1, _TEXT),
    (
        "crates/fieldglass-grib1/src/reader.rs",
        "the {:?} grid covers only part of a circle of latitude, and this build cannot yet decode a reduced grid that does when its list counts each full circle: its values do not fill the {} the list adds up to ({reason})",
    ): (1, _TEXT),
    (
        "crates/fieldglass-grib2/src/reader.rs",
        "the {:?} grid covers only part of a circle of latitude, and this build cannot yet decode a reduced grid that does when its list counts each full circle (Code Table 3.11 code 1): it stores {} of the {} the list adds up to",
    ): (1, _TEXT),
    (
        "crates/fieldglass-netcdf/src/classic.rs",
        "{:?}, value as f32 in fn assumed_shown",
    ): (1, _FLOAT),
    (
        "crates/fieldglass-netcdf/src/classic.rs",
        "{value:?} in fn assumed_shown",
    ): (2, _FLOAT),
    (
        "crates/fieldglass-perf/src/corpus.rs",
        "corpus input {name:?} has no integer {key:?}",
    ): (1, _HARNESS),
    (
        "crates/fieldglass-perf/src/fuel.rs",
        "the guest marked the fuel {marks:?}; it should mark it once before the operation and once after",
    ): (1, _HARNESS),
    (
        "crates/fieldglass-perf/src/fuel.rs",
        "{what}: no {begin:?} marker",
    ): (2, _HARNESS),
    (
        "crates/fieldglass-perf/src/fuel.rs",
        "{what}: no {end:?} marker",
    ): (2, _HARNESS),
    (
        "crates/fieldglass-perf/src/fuel.rs",
        "{what}: no {heading:?} column",
    ): (1, _HARNESS),
    (
        "crates/fieldglass-perf/src/isolated.rs",
        "the catalog has no scenario {id:?}",
    ): (1, _HARNESS),
    (
        "crates/fieldglass-perf/src/lib.rs",
        "no variable {name:?} in a generated input",
    ): (1, _HARNESS),
    (
        "crates/fieldglass-perf/src/lib.rs",
        "scenario {op:?} executed twice or prepared for another operation",
    ): (1, _HARNESS),
    (
        "crates/fieldglass/src/api.rs",
        "PlaneUnits::{other:?} has no AxisUnits value",
    ): (1, _INVARIANT),
    (
        "crates/fieldglass/src/palette_default.rs",
        "this build combines no fields (the `analysis` feature is off), so the combine op {tag:?} names nothing",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "a zonal mean needs rows that are circles of latitude, which grid type {:?} does not have (only regular lat/lon, Gaussian, Mercator and their reduced forms)",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "contours not yet supported for grid type {gt:?} (only {} for now)",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "grid type {:?} declares an Earth radius of {radius_m} m, smaller than one {dx_metres} × {dy_metres} m cell of its own grid, so no grid point has a distinguishable position",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "grid type {:?} declares an Earth radius of {radius_m} m, which describes no sphere to place its grid points on",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "grid type {:?} declares degenerate projection parameters, so its grid points have no geographic position",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "reprojection not yet supported for grid type {family:?}",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "the long CSV format needs per-point coordinates, which grid type {gt:?} doesn't provide (only {}); export as the Matrix format instead",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "the {family:?} grid covers only part of a circle of latitude, and this build cannot yet place a reduced grid that does, so {consequence}",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "the {family:?} grid's geometry could not be built from the parameters its file declares, so {consequence}",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/render.rs",
        "vector arrows are not supported for grid type {gt:?} (only {} for now)",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/session/lookup.rs",
        "; did you mean {name:?}?",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/session/lookup.rs",
        "the filter's `level` value {:?} is not a number; name a surface with `typeOfLevel`",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/session/lookup.rs",
        "the filter's `step` value {:?} is not a step: give hours (`6`, `0.5`), a number ending in `h`, `m` or `s` (`30m`), or a period `a-b` (`0-6`)",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/session/lookup.rs",
        "unknown typeOfLevel {:?}{nearest} (not one of the {} names eccodes gives)",
    ): (1, _TEXT),
    (
        "crates/fieldglass/src/view.rs",
        "a fingerprint serializes to an object, not {other:?}",
    ): (1, _INVARIANT),
}

_TOKEN = re.compile(
    r"""
      (?P<space>\s+)
    | (?P<line>//[^\n]*)
    | (?P<block>/\*)
    | (?P<raw>[bc]?r(?P<hashes>\#*)"(?P<rawbody>.*?)"(?P=hashes))
    | (?P<str>[bc]?"(?P<body>(?:\\.|[^"\\])*)")
    | (?P<char>b?'(?:\\[^']+|\\'|[^'\\])')
    | (?P<ident>(?:r\#)?[^\W\d]\w*)
    | (?P<punct>.)
    """,
    re.VERBOSE | re.DOTALL,
)

_OPEN = {"(": ")", "[": "]", "{": "}"}
_CLOSE = frozenset(_OPEN.values())
_ITEM_WORDS = frozenset(
    "fn mod impl struct enum trait union use const static type unsafe async extern macro_rules".split()
)

# `\` at the end of a line drops the newline and the next line's indentation.
_CONTINUATION = re.compile(r"(?<!\\)((?:\\\\)*)\\\r?\n\s*")

Token = tuple[str, str, int]  # kind ("str", "ident" or "punct"), text, line


def tokenize(src: str) -> list[Token]:
    """Source as tokens, comments dropped and string literals kept whole."""
    out: list[Token] = []
    pos, line = 0, 1
    while pos < len(src):
        m = _TOKEN.match(src, pos)
        assert m is not None  # `punct` takes any character
        kind, end = m.lastgroup, m.end()
        if kind == "block":
            # Rust block comments nest.
            depth = 1
            while depth and end < len(src):
                if src.startswith("/*", end):
                    depth, end = depth + 1, end + 2
                elif src.startswith("*/", end):
                    depth, end = depth - 1, end + 2
                else:
                    end += 1
        elif kind == "str":
            out.append(("str", _CONTINUATION.sub(r"\1", m["body"]), line))
        elif kind == "raw":
            out.append(("str", m["rawbody"], line))
        elif kind in ("ident", "punct"):
            out.append((kind, m[0], line))
        line += src.count("\n", pos, end)
        pos = end
    return out


def is_debug_format(text: str) -> bool:
    """Whether a format string has a `Debug` placeholder; `{{` is a brace."""
    i = 0
    while (i := text.find("{", i)) != -1:
        if text.startswith("{{", i):
            i += 2
            continue
        end = text.find("}", i)
        if end == -1:
            return False
        _, colon, spec = text[i + 1 : end].partition(":")
        if colon and spec.rstrip().endswith("?"):
            return True
        i += 1
    return False


def _is_bare(text: str) -> bool:
    """Whether a format string is placeholders and punctuation, with no word."""
    return not re.search(r"\w", re.sub(r"\{[^{}]*\}", "", text.replace("{{", "").replace("}}", "")))


def _site_key(tokens: list[Token], at: int, after: int, text: str) -> str:
    """What an entry names a site by: its format string, and for one that is
    only placeholders also the arguments after it (from `after`) and the `fn`
    around it (at `at`)."""
    if not _is_bare(text):
        return text
    args, depth = "", 0
    for kind, word, _ in tokens[after:]:
        if kind == "punct":
            depth += (word in _OPEN) - (word in _CLOSE)
            if depth < 0 or (depth == 0 and word == ";"):
                break
        if kind == "str":
            word = f'"{word}"'
        if args[-1:] == "," or (kind != "punct" and (args[-1:].isalnum() or args[-1:] == "_")):
            args += " "
        args += word
    name = ""
    for k in range(at):
        # The last `fn` still open at the site is the innermost.
        if tokens[k][:2] == ("ident", "fn") and tokens[k + 1][0] == "ident" and at <= _item_end(tokens, k):
            name = tokens[k + 1][1]
    args = args.rstrip(",")
    return text + (f", {args.removeprefix(',').lstrip()}" if args else "") + (f" in fn {name}" if name else "")


def _closing(tokens: list[Token], start: int) -> int:
    """Index of the bracket closing the one at `start`, or the last token."""
    depth = 0
    for k in range(start, len(tokens)):
        kind, text, _ = tokens[k]
        if kind == "punct" and text in _OPEN:
            depth += 1
        elif kind == "punct" and text in _CLOSE:
            depth -= 1
            if depth == 0:
                return k
    return len(tokens) - 1


def _test_only(attr: list[str]) -> bool:
    """Whether an attribute's tokens keep its item out of every non-test build."""
    if attr == ["test"]:
        return True
    if attr[:2] != ["cfg", "("]:
        return False
    predicate = attr[2:-1]
    if predicate == ["test"]:
        return True
    if predicate[:2] != ["all", "("]:
        return False
    depth = 0
    for k, text in enumerate(predicate[2:-1], start=2):
        depth += (text == "(") - (text == ")")
        if depth == 0 and text == "test" and predicate[k - 1] in ("(", ",") and predicate[k + 1] in (")", ","):
            return True
    return False


def _item_end(tokens: list[Token], start: int) -> int:
    """Index of the last token of what an attribute at `start - 1` applies to.

    An item ends at its `;` or its braces. Anything else an attribute can sit on
    (a field, a variant, a match arm, a statement) also ends at a `,`, and none
    of them reaches past the bracket that encloses it.
    """
    # `pub` alone does not make an item: `pub field: u32,` ends at its comma.
    word = start
    if word < len(tokens) and tokens[word][1] == "pub":
        word += 1
        if word < len(tokens) and tokens[word][1] == "(":
            word = _closing(tokens, word) + 1
    item = word < len(tokens) and tokens[word][1] in _ITEM_WORDS
    depth = 0
    k = start
    while k < len(tokens):
        kind, text, _ = tokens[k]
        if kind == "punct":
            if text == "{" and depth == 0:
                return _closing(tokens, k)
            if text in _OPEN:
                depth += 1
            elif text in _CLOSE:
                depth -= 1
                if depth < 0:
                    return k - 1
            elif depth == 0 and (text == ";" or (text == "," and not item)):
                return k
        k += 1
    return len(tokens) - 1


def scan(src: str) -> tuple[list[tuple[int, str]], list[str], bool]:
    """One file's `Debug` sites, its test-only `mod x;` names, and whether the
    whole file is test-only (`#![cfg(test)]`).

    Sites are `(line, key)`, the key as `_site_key` gives it.
    """
    tokens = tokenize(src)
    sites: list[tuple[int, str]] = []
    test_mods: list[str] = []
    i, n = 0, len(tokens)

    def punct(k: int, text: str) -> bool:
        return k < n and tokens[k][0] == "punct" and tokens[k][1] == text

    while i < n:
        kind, text, line = tokens[i]
        inner = punct(i + 1, "!")
        bracket = i + 2 if inner else i + 1
        if punct(i, "#") and punct(bracket, "["):
            end = _closing(tokens, bracket)
            if _test_only([t[1] for t in tokens[bracket + 1 : end]]):
                if inner:
                    # Inside a block it would gate only that block, which is
                    # then read like the rest of the file.
                    before = [t[1] for t in tokens[:i] if t[0] == "punct"]
                    if before.count("{") == before.count("}"):
                        return [], test_mods, True
                    i = end + 1
                    continue
                start = end + 1
                while punct(start, "#") and punct(start + 1, "["):
                    start = _closing(tokens, start + 1) + 1
                last = _item_end(tokens, start)
                words = [t[1] for t in tokens[start : last + 1]]
                if words[-1:] == [";"] and "mod" in words:
                    test_mods.append(words[words.index("mod") + 1])
                i = last + 1
                continue
            # Any other attribute is read on: `#[error("..")]` is one.
            i = bracket + 1
            continue
        if kind == "ident" and inner and i + 2 < n and tokens[i + 2][1] in _OPEN:
            if text in UNCOUNTED_MACROS:
                i = _closing(tokens, i + 2) + 1
                continue
            if text == "concat":
                end = _closing(tokens, i + 2)
                joined = "".join(t[1] for t in tokens[i + 3 : end] if t[0] == "str")
                if is_debug_format(joined):
                    sites.append((line, _site_key(tokens, i, end + 1, joined)))
                i = end + 1
                continue
        if kind == "str" and is_debug_format(text):
            sites.append((line, _site_key(tokens, i, i + 1, text)))
        i += 1
    return sites, test_mods, False


def _module_files(parent: Path, name: str) -> list[Path]:
    """Where `mod name;` in `parent` can live."""
    base = parent.parent if parent.name in ("lib.rs", "main.rs", "mod.rs") else parent.with_suffix("")
    return [base / f"{name}.rs", base / name]


def find_sites(root: Path) -> tuple[list[tuple[str, int, str]], int]:
    """Every `(file, line, key)` under `root`'s `crates/*/src`, and
    how many files were read."""
    files = sorted(p for src in root.glob("crates/*/src") for p in src.rglob("*.rs"))
    scanned = {p: scan(p.read_text(encoding="utf-8")) for p in files}
    test_paths: list[Path] = []
    for path, (_, test_mods, whole) in scanned.items():
        if whole:
            test_paths.append(path)
        for name in test_mods:
            test_paths.extend(_module_files(path, name))

    def is_test(path: Path) -> bool:
        # A test module's own children are under its directory.
        return any(path == t or t.with_suffix("") in path.parents for t in test_paths)

    sites = [
        (path.relative_to(root).as_posix(), line, text)
        for path, (found, _, _) in scanned.items()
        if not is_test(path)
        for line, text in found
    ]
    return sites, len(files)


def check(sites: list[tuple[str, int, str]], allowed: dict[tuple[str, str], tuple[int, str]]) -> list[str]:
    """What differs between the sites found and the ones listed."""
    found: dict[tuple[str, str], list[int]] = {}
    for file, line, text in sites:
        found.setdefault((file, text), []).append(line)
    errors = []
    for key, lines in sorted(found.items()):
        count = allowed.get(key, (0, ""))[0]
        if len(lines) > count:
            where = ", ".join(str(line) for line in lines)
            errors.append(
                f'{key[0]}:{where}: Debug formatting in "{key[1]}" '
                f"({len(lines)} found, {count} allowed). Say it in words, or list it in ALLOWED with a reason."
            )
    for key, (count, reason) in sorted(allowed.items()):
        have = len(found.get(key, []))
        if have < count:
            errors.append(f'stale entry: {key[0]}: "{key[1]}" allows {count}, {have} found. Update ALLOWED.')
        if not reason.strip():
            errors.append(f'{key[0]}: the entry for "{key[1]}" gives no reason')
    return errors


def main(argv: list[str]) -> int:
    sites, files = find_sites(REPO_ROOT)
    if "--list" in argv:
        for file, line, text in sites:
            print(f"{file}:{line}: {text}")
        return 0
    errors = check(sites, ALLOWED)
    if files < MIN_FILES:
        errors.append(f"only {files} source files found under crates/*/src; expected at least {MIN_FILES}")
    for error in errors:
        print(error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

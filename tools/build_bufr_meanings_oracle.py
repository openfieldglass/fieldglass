#!/usr/bin/env python3
"""Build the code and flag meaning oracles of the real BUFR fixtures (#1995).

`crates/fieldglass-bufr/tests/decode.rs` checks the meaning the reader gives
every coded value of the real fixtures against these files,
`<name>.meanings.json` beside each `<name>`.

`bufr_dump` prints a code or flag value as its figure and no meaning, and
the eccodes API has no key for one, so the oracle is eccodes' own code and
flag tables: `definitions/bufr/tables/0/wmo/<version>/codetables`, from the
same pinned eccodes 2.48.0 archive `tools/gen_wmo_bufr_tables.py` reads.
For each entry of a fixture's `.values.json` (the values eccodes decoded)
whose element is a code or flag table at the message's master table
version, and whose value isn't missing, the oracle lists:

  * for a code table, the entry for the figure;
  * for a flag table, the entry for each bit set, bit 1 being the most
    significant of the element's width.

The text comes from eccodes' table at the latest master table version it
has (46 in 2.48.0), since the reader's tables are the latest the WMO
publishes (`tables::code_table`, version 47). eccodes' table at
the message's own version must list no figure the latest leaves out: the
builder checks that, so the two differ only in wording (case, spelling,
abbreviations) and in figures added since. How many of the oracle's
meanings fall in each is printed.

Run from the repository root:

    python3 tools/build_bufr_meanings_oracle.py [--cache DIR] [--check]
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

import eccodes as ec
from gen_wmo_bufr_tables import ECCODES_COMMIT, ECCODES_SHA256, ECCODES_TAG, ECCODES_URL, fetch, members

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "crates" / "fieldglass-bufr" / "tests" / "fixtures"

# The real fixtures: two DWD bulletins (#1994, #2054), ECMWF's cyclone
# tracks, one message per track and one compressed of an ensemble (#1994),
# and a compressed SYNOP (#1996).
REAL = ("dwd_synop.bufr", "dwd_temp.bufr", "ecmwf_tc_tracks.bufr", "ecmwf_tc_ensemble.bufr", "synop_compressed.bufr")

WMO = "definitions/bufr/tables/0/wmo"
WANTED = re.compile(rf"{WMO}/\d+(/element\.table|/codetables/\d+\.table)?")


class Tables:
    """eccodes' WMO tables: each version's element kinds and widths, and
    its code and flag tables."""

    def __init__(self, cache: Path | None) -> None:
        files, links = members(fetch(ECCODES_URL.format(commit=ECCODES_COMMIT), ECCODES_SHA256, cache), WANTED)
        self.files = files
        # Versions 7 to 12 are links to 13.
        self.links = {int(path.rsplit("/", 1)[1]): int(target) for path, target in links.items()}
        versions = {int(path.split("/")[5]) for path in files}
        self.latest = max(versions)

    def version(self, version: int) -> int:
        return self.links.get(version, version)

    def elements(self, version: int) -> dict[int, tuple[str, int]]:
        """{FXXYYY: (eccodes type, width)}."""
        text = self.files[f"{WMO}/{self.version(version)}/element.table"].decode("utf-8")
        out = {}
        for line in text.splitlines()[1:]:
            fields = line.split("|")
            out[int(fields[0])] = (fields[2], int(fields[7]))
        return out

    def table(self, version: int, code: int) -> dict[int, str]:
        """{figure or bit: text}; empty when eccodes has no table."""
        data = self.files.get(f"{WMO}/{self.version(version)}/codetables/{code}.table")
        if data is None:
            return {}
        out = {}
        for line in data.decode("utf-8").splitlines():
            first, last, text = line.split(" ", 2)
            if first != last:
                raise SystemExit(f"{code} version {version}: a range {first} to {last}, which this builder doesn't read")
            out[int(first)] = text.strip()
        return out


def figures(kind: str, value: int, width: int) -> list[int]:
    """The figures a value names: itself for a code table, the bits set for
    a flag table."""
    if kind == "table":
        return [value]
    return [bit for bit in range(1, width + 1) if (value >> (width - bit)) & 1]


def master_versions(path: Path) -> list[int]:
    versions = []
    with path.open("rb") as handle:
        while (h := ec.codes_bufr_new_from_file(handle)) is not None:
            try:
                versions.append(ec.codes_get(h, "masterTablesVersionNumber"))
            finally:
                ec.codes_release(h)
    return versions


def oracle(tables: Tables, name: str, stats: dict[str, int]) -> str:
    path = FIXTURES / name
    values = json.loads((FIXTURES / f"{name}.values.json").read_text(encoding="utf-8"))["messages"]
    versions = master_versions(path)
    if len(versions) != len(values):
        raise SystemExit(f"{name}: {len(versions)} messages, {len(values)} in its values")
    messages = []
    for number, (version, message) in enumerate(zip(versions, values)):
        elements = tables.elements(version)
        subsets = []
        for subset in message["subsets"]:
            rows = []
            for at, (code, value) in enumerate(subset):
                if not isinstance(code, int) or code not in elements or value is None:
                    continue
                kind, width = elements[code]
                if kind not in ("table", "flag"):
                    continue
                if not isinstance(value, int) or value < 0:
                    raise SystemExit(f"{name} message {number} entry {at}: {code} is {value!r}")
                named = figures(kind, value, width)
                latest = tables.table(tables.latest, code)
                own = tables.table(version, code)
                for figure in named:
                    if figure in own and figure not in latest:
                        raise SystemExit(f"{name} message {number}: {code} {figure} is in version {version} only")
                    if figure in latest:
                        same = own.get(figure, "").upper().split() == latest[figure].upper().split()
                        stats["same wording" if same else "worded differently" if figure in own else "added since"] += 1
                rows.append([at, code, value, [[figure, latest[figure]] for figure in named if figure in latest]])
            subsets.append(rows)
        messages.append({"master_table_version": version, "subsets": subsets})
    body = {
        "meanings_from": f"eccodes {ECCODES_TAG} definitions, master table version {tables.latest}",
        "messages": messages,
    }
    lines = ",\n".join("  " + json.dumps(message, ensure_ascii=False, separators=(",", ":")) for message in messages)
    head = json.dumps(body["meanings_from"], ensure_ascii=False)
    return f'{{\n "meanings_from": {head},\n "messages": [\n{lines}\n ]\n}}\n'


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cache", type=Path, help="keep the download in this directory")
    parser.add_argument("--check", action="store_true", help="write nothing; fail if a file would change")
    args = parser.parse_args()
    if args.cache:
        args.cache.mkdir(parents=True, exist_ok=True)
    if ec.codes_get_api_version() != ECCODES_TAG:
        raise SystemExit(f"eccodes {ec.codes_get_api_version()} is installed; the tables are {ECCODES_TAG}'s")

    tables = Tables(args.cache)
    stats = {"same wording": 0, "worded differently": 0, "added since": 0}
    outputs = {FIXTURES / f"{name}.meanings.json": oracle(tables, name, stats) for name in REAL}
    stale = [path for path, text in outputs.items() if not path.is_file() or path.read_text(encoding="utf-8") != text]
    if args.check:
        if stale:
            raise SystemExit(f"out of date, regenerate: {', '.join(map(str, stale))}")
        print("up to date")
        return 0
    for path, text in outputs.items():
        path.write_text(text, encoding="utf-8")
    print(f"meanings from version {tables.latest}; against each message's own version: {stats}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

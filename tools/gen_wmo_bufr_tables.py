#!/usr/bin/env python3
"""Generate the WMO BUFR tables `fieldglass-bufr` decodes with (#1993).

Sources, each pinned by commit and by the SHA-256 of the archive GitHub
serves for it, so a moved tag or a changed archive fails here rather than
changing the tables:

  * `wmo-im/BUFR4` (MIT), one release per master table version from 31 to
    47. The latest (`LATEST`) gives Tables B, C and D and the code and flag
    tables. Every release gives that version's Tables B and D.
  * `ecmwf/eccodes` (Apache-2.0) at `ECCODES_TAG`, whose definitions hold a
    copy of Tables B and D for master table versions 2, 6 and 13 to 30,
    which `wmo-im/BUFR4` never published (it starts at v31). eccodes has no
    copy of 0, 1, 3, 4 or 5, and its directories for 7 to 12 are links to 13.

eccodes also has copies of 31 to 46. They are not used, but they are read and
compared with BUFR4's, which checks both parsers: at `ECCODES_TAG` they agree
on every Table B and Table D entry.

Writes four files from those downloads:

  * `crates/fieldglass-bufr/src/tables/tables_wmo.rs`: Table B (name, unit,
    scale, reference value, data width), Table D sequences and the Table C
    operator list at `LATEST`, plus the older definitions below that BUFR4
    gives (versions 31 and later).
  * `crates/fieldglass-bufr/src/tables/tables_eccodes.rs`: the older
    definitions eccodes gives (versions 2 to 30). A separate file so each
    file's data has one source and one license.
  * `crates/fieldglass-bufr/src/tables/tables_code_flag.rs`: the code and
    flag tables at `LATEST`, compiled only with the `code-tables` feature.
  * `crates/fieldglass-bufr/tests/fixtures/wmo_bufr.ref.json`: the oracle
    `tests/wmo_tables.rs` checks the shipped tables against. It is written
    from the parsed sources directly, version by version, not from the
    version ranges the Rust tables are built from, so the test checks the
    range lookup rather than repeating it.

Regenerate:

    python3 tools/gen_wmo_bufr_tables.py [--cache DIR]

`--cache` keeps the downloads (about 210 MB in all) in `DIR`, keyed by their
pinned hash, so a second run reads them from disk.

**Older versions (owner decision 2 on #1992).** A message names the master
table version it was encoded with, and a few entries changed meaning over the
years. Shipping every version whole would be 45 copies of tables that differ
in about a hundred entries, so the latest tables ship whole, and every entry
whose definition in an older version differs from the latest is emitted again
with the range of versions it applies to. So is every entry an older version
has and the latest lacks. An entry that only gained a definition later is not
recorded: the lookup answers with the latest for every version. A version with
no tables here reads as the next version up that has them (eccodes reads 7 to
12 with 13's), so each range starts just above the version with tables before
it.

Measured at the pins above: 84 Table B elements and 47 Table D sequences have
an older definition, in 151 ranges. All of them are in versions 2 to 18 but
two: 0 15 083 (v36 and v37 had reference 0, corrected to -8192 in v38) and
0 25 139 (a number until v47 made it a code table). Versions 19 to 35 agree
with the latest everywhere.

"Differs" means what changes the decoded value, or what the value is in. For
Table B: the scale, the reference value, the data width, whether the element
is a number, a code table, a flag table or characters (Table C notes that
operators 2 01, 2 02 and 2 07 leave code tables, flag tables and characters
alone, so that changes a decode too), and a unit that means something else
(`unit_key`, `SAME_UNITS`). For Table D, the member list. A name reworded is
not a different definition, and an older definition reports the latest's name
where the two read alike by the rewording rule above `SAME_SYMBOLS` (`shown`).
A unit respelled is not either, and reports the latest's spelling.

**A change is reviewed, not absorbed.** Every place where a version's
definition of an entry differs from the previous version's, or where an entry
the previous version had is gone, is listed in `REVIEWED_CHANGES`, by the
version that made it. So is every code or flag figure that a BUFR4 release
(v31 on) names differently from the release before, by the rewording rule
above `SAME_SYMBOLS`, or no longer lists. The generator computes the same list
from the sources and fails unless the two are equal. So moving `LATEST` to a
release that redefines or removes an entry, or gives a code figure another
meaning, fails until someone reads the change and adds it, and an entry here
that the sources no longer show fails too. `self_test` runs that check on
made-up tables before anything is downloaded, so a broken check stops the run
rather than passing it.

The code and flag tables are compared across BUFR4's releases, v31 on. Only
v47's ship, for every version, so the comparison guards what a release
changes rather than choosing what ships; eccodes' copies of older code
tables aren't read.
"""
from __future__ import annotations

import argparse
import csv
import hashlib
import io
import json
import re
import sys
import tarfile
from dataclasses import dataclass, replace
from pathlib import Path

import requests

# The newest master table version, and the one whose Table C and code and
# flag tables ship.
LATEST = 47

# Master table version -> (BUFR4 tag, commit, SHA-256 of the GitHub archive of
# that commit). Versions 35 and 38 each had a corrected re-release (`v35.1`,
# `v38.1`) under the same version number, and those corrections are what the
# version number means now, so they are the ones pinned.
BUFR4_RELEASES: dict[int, tuple[str, str, str]] = {
    31: ("v31", "5434d73370e1e552b2e2c1aa48923996bf04631b", "3f2efa2e03d2b10df155d301692369265beb2f4265306f4184231c794c2c030f"),
    32: ("v32", "d67e539dd0e3955dd37fa16fbbd4f9e037d60d66", "6bcf4da42eb13fc24436bdb28b2d5c9555eb752087f15b42d244802d5559cc2f"),
    33: ("v33", "6f386903ea577d6f7fc9e2280d6285f2669148d3", "04ae1b8a0ecbdecbf82cc26cc8eb3e0a6c0d64a38c867a94f3d00518fefff304"),
    34: ("v34", "436a8d8f4e007d1bdc1d23f1afbc02751d5e86b4", "516ec426901045860e580e11d4babd82c60470458774ae6e6f4054045f3e3df6"),
    35: ("v35.1", "1ae4103c318d7b0058fcf9a6d7bac9c84a7f4e24", "30770c4eac2d39e24fdd8b929831281e6fd422a81222df31bde20da5c9db3083"),
    36: ("v36", "e5faeedac983849023394d794c9854f91c5f1e86", "2cb6879fe4d40228d5887eed84c2d9ab4b9a6410f5861f279475b833d79115ac"),
    37: ("v37", "3b8e805f67370a93579e729a5df067226e5d859a", "333ecf6f44536d3e58bb351bbff25d57279f9b876df8d8d1276bd5f90ed27dc8"),
    38: ("v38.1", "696e32e9dc8f3feb4684d0609ff21e5c01e799c4", "4cf1e5fb182617b334943e2af499b8aa1224908d36cbafeceff9bdb1978e79bb"),
    39: ("v39", "6171c2acd9d759a35f155e4fddbbaaf4d77563de", "539639963171c22ef18a21e522d73171de4f1184b8d1f129950b4b832dfd991d"),
    40: ("v40", "8d7bf6fa1f2459e7cb0a3fde68ab6e50e910ecad", "9455874c33a2018d8910f8c3d2f8617ec16ac2c38d5b36f4afadceef0356f441"),
    41: ("v41", "48faaa20773c43725fbbdef789da62ee1afaabbe", "96be5e0a65dd9a8b262ca4e035884865cea5821211063ad3ff8efadbcadb1a00"),
    42: ("v42", "787c5f43ccc6d931fe17a8b6a64100e9036f2d34", "63eb69e3096abbe4cc5e244366bf02ca793bc1e9da7cee784c97622a3026f0c0"),
    43: ("v43", "4c7c4b6834072b6e5232a9440e984187eeeaede3", "a843d944f2e353622e0c9f883c372dda8349b0430314fa91596955441235dc7b"),
    44: ("v44", "6a6cf0d0ecbfc7ed3cd4a7cc581979db937607cd", "027268916d74598281ae03d06cb5dea409a3aac18f9e6cec4d4ee27355dc5e6d"),
    45: ("v45", "a6b7ab078d4c70c69565655f7cf7c7d3913d6d78", "0fa512e41e2fa53168d157bb7e0e28736f25878e405f68930a2c4f82d151c5b3"),
    46: ("v46", "3e4dcd068cdb9e0f7d846f1a1b2fe7d2826e3e1a", "e462a67776470285ce5b8e2cbdf12672fbb928bd0ed4c94524d4e64440e9dfb0"),
    47: ("v47", "189502c79057acc6c51667cf9dc4eca02ac629d3", "58ef698ebd94990723080bb69c5c41bf9e077cbc0d2adf925d04522986777bcf"),
}
BUFR4_URL = "https://github.com/wmo-im/BUFR4/archive/{commit}.tar.gz"

ECCODES_TAG = "2.48.0"
ECCODES_COMMIT = "19e71ddcc8f45862a3909b4dae690c3cc95bbc16"
ECCODES_SHA256 = "1f003ceccbad6f3e921f66a09587b0aee9191d3b0c2f4d951fc443d60e7a6f1f"
ECCODES_URL = "https://github.com/ecmwf/eccodes/archive/{commit}.tar.gz"
# The versions taken from eccodes: every copy it has below the first BUFR4
# release. Its directories for 7 to 12 are links to 13, which is eccodes'
# answer for a version it has no tables for, not a copy of those versions'
# tables; `load` checks that they still are.
ECCODES_VERSIONS = (2, 6, *range(13, 31))
ECCODES_ALIASES = {version: 13 for version in range(7, 13)}

TABLES_OUT = Path("crates/fieldglass-bufr/src/tables/tables_wmo.rs")
ECCODES_OUT = Path("crates/fieldglass-bufr/src/tables/tables_eccodes.rs")
CODE_FLAG_OUT = Path("crates/fieldglass-bufr/src/tables/tables_code_flag.rs")
ORACLE_OUT = Path("crates/fieldglass-bufr/tests/fixtures/wmo_bufr.ref.json")
CRATE_NOTICE = Path("crates/fieldglass-bufr/NOTICE")

# Spellings of one unit, each read as the spelling it maps to before units
# are compared (after `(see Note N)` is dropped; case and the space in
# `log (` never count). Every entry was reviewed as the same unit: eccodes
# writes `deg` for BUFR4's `degree true` (all 34 such elements at the v30 to
# v31 boundary) and `/m`, `umol/kg` and `m2 rad-1 s` where BUFR4 writes
# `m-1`, `umol kg-1` and `m2 s rad-1`, and BUFR4 itself moved 0 41 003
# between `µmol` and `umol` (v31, v32) and 0 15 028 between `‰` and `0/00`
# (v31, v37). A unit spelled differently and not listed here is a changed
# unit, which fails until it is reviewed.
#
# `deg` maps to `degree true` for every element, not only the 34 where BUFR4
# writes `degree true`. eccodes writes `deg` both for angles from true north
# (wind direction) and for plain angles (latitude, elevation, which BUFR4
# writes `deg`), so its spelling can't tell the two apart; and either way the
# number is the same count of degrees, so no decoded value reads differently.
# BUFR4 v47 writes `deg` for 74 elements and `degree true` for 34. The cost
# of the map: a release that moved an element between the two would pass
# unflagged, and the lookup would report the latest's spelling. None has.
SAME_UNITS = {
    "deg": "degree true",
    "/m": "m-1",
    "umol/kg": "umol kg-1",
    "µmol kg-1": "umol kg-1",
    "‰": "0/00",
    "m2 rad-1 s": "m2 s rad-1",
}

# A code or flag table entry named `Reserved` or `Not used` is unassigned, so
# naming it is an addition, not a change.
UNASSIGNED = re.compile(r"(reserved|not used)\b", re.IGNORECASE)

# The rewording rule for code and flag table entries, and for whether an
# older Table B name is the latest's reworded. Two names are the same when
# they read as the same sequence of tokens (`same_text`) once only these are
# set aside: case, punctuation (a hyphen inside a word included), a
# `(see Note N)` pointer, the symbols in `SAME_SYMBOLS` spelled out,
# `-isation` against `-ization`, and the words in `SAME_WORDS`. Order counts,
# and digits, a minus sign and `<`, `>`, `≤`, `≥`, `=`, `+`, `±` and `%` are
# tokens, so "base > 25 m" and "base < 25 m", or "00 UTC" and "12 UTC", are
# different entries. A minus sign (U+2212) or an en dash written before a
# digit reads as a hyphen-minus, so "−5" is "-5". Everything else, a word
# added, dropped, moved or pluralized, is a change for a person to read, and
# each one the sources show is in `REVIEWED_CHANGES`. So a figure whose text
# changed but which the rule reads as the same was changed only by one of
# these reviewed rules.
SAME_SYMBOLS = {"°": " deg ", "‰": " 0/00 ", "…": " to ", "ü": "ue", "ö": "oe", "µ": "u"}
# `µm` alone is a micron; `µmol` is micromoles, so this is a word match.
MICRON = re.compile(r"µm(?![a-z])", re.IGNORECASE)
SAME_WORDS = {
    "minutes": "min",
    "minute": "min",
    "hours": "hour",
    "h": "hour",
    "manoeuvre": "maneuver",
    "savannah": "savanna",
}

# Every change from one version to the next that is not an addition, keyed by
# the version that made it. For Table B and Table D: `B` or `D` and the
# descriptor, then `changed` (a different decode), `unit changed` (a unit
# that means something else; see `SAME_UNITS`) or `removed`. For the code and
# flag tables of BUFR4 v31 on: `CF`, the descriptor, `code` or `bits` or
# `all` and the figures, then `changed` (named differently by the rewording
# rule above, and not from `Reserved`) or `removed` (an assigned figure no
# longer listed). Computed from the sources and compared both ways; see the
# module docs. Written out by `--print-changes`.
REVIEWED_CHANGES: dict[int, tuple[str, ...]] = {
    6: (
        "B 001003 changed",
        "B 001003 unit changed",
        "B 001022 changed",
        "B 004024 changed",
        "B 007010 removed",
        "B 010082 removed",
        "B 011037 removed",
        "B 011038 removed",
        "B 011039 removed",
        "B 011040 removed",
        "B 013009 removed",
        "B 021017 changed",
        "B 022004 changed",
        "B 022062 changed",
        "B 025030 changed",
        "B 025030 unit changed",
        "B 029002 changed",
        "D 309018 changed",
        "D 313041 changed",
        "D 321003 changed",
    ),
    13: (
        "B 002028 changed",
        "B 002028 unit changed",
        "B 002160 changed",
        "B 007190 removed",
        "B 008006 changed",
        "B 008065 changed",
        "B 008065 unit changed",
        "B 008066 changed",
        "B 012073 changed",
        "B 014017 unit changed",
        "B 014018 unit changed",
        "B 015003 changed",
        "B 015004 changed",
        "B 022062 unit changed",
        "B 033024 changed",
        "B 033191 removed",
        "D 301029 removed",
        "D 301030 removed",
        "D 301075 changed",
        "D 307015 changed",
        "D 307017 changed",
        "D 307018 changed",
        "D 310050 changed",
        "D 310055 changed",
        "D 312013 changed",
        "D 313043 changed",
        "D 316011 changed",
        "D 321022 changed",
        "D 321024 changed",
        "D 321026 changed",
    ),
    14: (
        "B 014001 changed",
        "B 014002 changed",
        "B 014003 changed",
        "B 014004 changed",
        "B 014011 changed",
        "B 014012 changed",
        "B 014013 changed",
        "B 014014 changed",
        "B 014017 changed",
        "B 014018 changed",
        "B 014028 changed",
        "B 014029 changed",
        "B 014030 changed",
        "D 304037 removed",
        "D 308015 changed",
        "D 308016 changed",
        "D 310028 removed",
        "D 340008 changed",
    ),
    15: (
        "B 001099 changed",
        "B 020120 removed",
        "D 301058 removed",
        "D 301059 changed",
        "D 308015 removed",
        "D 308016 removed",
        "D 310061 changed",
    ),
    16: (
        "B 001032 unit changed",
        "B 001033 unit changed",
        "B 001034 unit changed",
        "B 001099 changed",
        "B 012073 removed",
        "B 014061 removed",
        "B 014062 removed",
        "B 022039 changed",
        "B 033009 changed",
        "B 033066 removed",
        "B 033067 removed",
        "B 033191 removed",
        "B 040015 changed",
        "D 301059 changed",
        "D 301070 removed",
        "D 301074 removed",
        "D 301075 removed",
        "D 301076 removed",
        "D 302062 changed",
        "D 302063 changed",
        "D 304035 changed",
        "D 306020 removed",
        "D 306021 removed",
        "D 306022 removed",
        "D 306024 removed",
        "D 306025 removed",
        "D 307030 removed",
        "D 307031 removed",
        "D 307041 removed",
        "D 307042 removed",
        "D 307043 removed",
        "D 307045 changed",
        "D 307052 changed",
        "D 307059 removed",
        "D 307060 removed",
        "D 307061 removed",
        "D 307062 removed",
        "D 307091 changed",
        "D 307092 changed",
        "D 308008 changed",
        "D 308012 changed",
        "D 309040 removed",
        "D 309042 removed",
        "D 312060 changed",
        "D 316020 removed",
        "D 316021 removed",
        "D 316026 removed",
        "D 340005 changed",
        "D 340008 changed",
        "D 340010 changed",
    ),
    17: (
        "B 014052 changed",
        "B 014053 changed",
        "D 304035 changed",
        "D 311010 removed",
    ),
    18: (
        "B 000026 changed",
        "B 013118 changed",
        "B 014057 changed",
        "B 022191 removed",
        "D 302062 removed",
        "D 302063 removed",
        "D 302064 removed",
        "D 302090 removed",
        "D 306011 removed",
        "D 306012 removed",
        "D 306013 removed",
        "D 306014 removed",
        "D 306016 removed",
        "D 306032 removed",
        "D 307092 removed",
        "D 307093 removed",
        "D 308008 removed",
        "D 308014 removed",
        "D 308015 removed",
        "D 308016 removed",
        "D 309070 changed",
        "D 315005 removed",
        "D 315006 removed",
    ),
    19: (
        "B 001097 removed",
        "B 001098 removed",
        "B 001103 changed",
        "B 001113 removed",
        "B 002007 removed",
        "B 002098 removed",
        "B 002147 removed",
        "B 004008 removed",
        "B 007011 removed",
        "B 008015 removed",
        "B 008027 removed",
        "B 008032 removed",
        "B 008045 removed",
        "B 010012 removed",
        "B 012060 removed",
        "B 014071 removed",
        "B 014073 removed",
        "B 015007 removed",
        "B 015009 removed",
        "B 015010 removed",
        "B 015022 removed",
        "B 015023 removed",
        "B 015028 removed",
        "B 015040 removed",
        "B 015043 removed",
        "B 015044 removed",
        "B 020079 removed",
        "B 020080 removed",
        "B 020137 removed",
        "B 022176 removed",
        "B 022177 changed",
        "B 022179 removed",
        "B 022180 removed",
        "B 022181 removed",
        "B 022186 removed",
        "B 022187 removed",
        "B 025144 removed",
        "B 025145 removed",
        "B 025151 removed",
        "B 025152 removed",
        "B 025153 removed",
        "B 033009 removed",
    ),
    32: (
        "CF 001044 code 7 changed",
        "CF 001150 code 4 changed",
        "CF 002031 code 12 changed",
        "CF 002031 code 13 changed",
        "CF 002031 code 14 changed",
        "CF 002031 code 15 changed",
        "CF 002031 code 16 changed",
        "CF 002031 code 17 changed",
        "CF 002031 code 3 changed",
        "CF 002031 code 4 changed",
        "CF 002031 code 7 changed",
        "CF 002031 code 8 changed",
        "CF 003028 code 63 changed",
        "CF 040051 code 0 changed",
        "CF 040055 bits 15 changed",
        "CF 040055 bits 18 changed",
        "CF 040055 bits 4 changed",
        "CF 040057 bits 28 changed",
    ),
    36: (
        "CF 033055 bits 11 changed",
        "CF 033055 bits 15 changed",
        "CF 033055 bits 16 changed",
        "CF 033055 bits 17 changed",
        "CF 033055 bits 22 changed",
        "CF 033056 bits 12 changed",
        "CF 033056 bits 22 changed",
        "CF 040074 bits 9 changed",
    ),
    37: (
        "CF 020063 code 36 changed",
        "CF 020063 code 38 changed",
    ),
    38: (
        "B 015083 changed",
        "CF 001036 code 826002 changed",
        "CF 001036 code 840001 changed",
        "CF 001036 code 840002 changed",
        "CF 021116 bits 10 changed",
        "CF 025190 code 0 changed",
        "CF 031031 bits 1 changed",
    ),
    39: (
        "CF 001155 code 0 changed",
    ),
    40: (
        "CF 001101 code 647 changed",
    ),
    42: (
        "CF 001101 code 647 changed",
        "CF 033095 bits 1 changed",
        "CF 033095 bits 2 changed",
        "CF 033095 bits 3 changed",
        "CF 033095 bits 4 changed",
        "CF 033095 bits 5 changed",
        "CF 033095 bits 6 changed",
        "CF 033096 bits 12 changed",
        "CF 033099 bits 3 changed",
        "CF 033100 bits 1 changed",
        "CF 033100 bits 5 changed",
        "CF 033100 bits 6 changed",
        "CF 033101 bits 10 changed",
        "CF 033104 bits 3 changed",
        "CF 033105 bits 5 changed",
        "CF 033106 bits 6 changed",
    ),
    47: (
        "B 025139 changed",
        "B 025139 unit changed",
    ),
}


@dataclass(frozen=True)
class ElementDef:
    """One Table B entry, as one version defines it."""

    name: str
    unit: str
    kind: str  # "numeric", "code", "flag" or "character"
    scale: int
    reference: int
    width: int

    def decode_key(self) -> tuple[str, int, int, int]:
        """The fields that change a decoded value."""
        return (self.kind, self.scale, self.reference, self.width)

    def unit_key(self) -> str:
        """The unit, spelled one way per meaning: see `SAME_UNITS`."""
        unit = clean(strip_note(self.unit))
        unit = SAME_UNITS.get(unit, unit).casefold()
        return unit.replace("log (", "log(")


@dataclass
class Version:
    """Tables B and D as one master table version defines them, and the
    code and flag tables of a BUFR4 release (None for eccodes' copies)."""

    source: str
    elements: dict[int, ElementDef]
    sequences: dict[int, tuple[int, ...]]
    code_tables: dict[int, list[CodeEntry]] | None = None


def clean(value: str | None) -> str:
    """Collapse the whitespace CSV cells sometimes carry across line breaks."""
    return re.sub(r"\s+", " ", value or "").strip()


def strip_note(text: str) -> str:
    """`text` without the `(see Note 6)` pointers older tables carry into a
    name: the notes they point at aren't shipped."""
    return clean(re.sub(r"\(see note(?: \d+)?\)", "", text, flags=re.IGNORECASE))


def fxy(text: str, f: str = "0-3") -> int:
    """A six-digit `FXXYYY` descriptor as its number, `012101` as 12101.
    `f` is the `F` it may have: 0 for a Table B element, 3 for a sequence."""
    text = clean(text)
    if not re.fullmatch(rf"[{f}]\d{{5}}", text):
        raise SystemExit(f"not a descriptor with F in {f}: {text!r}")
    return int(text)


def fetch(url: str, sha256: str, cache: Path | None) -> bytes:
    """The archive at `url`, which must hash to `sha256`."""
    cached = cache / f"{sha256}.tar.gz" if cache else None
    if cached is not None and cached.is_file():
        payload = cached.read_bytes()
    else:
        # `requests` rather than `urlopen`: it mounts adapters for http and
        # https only, so nothing but a web fetch can happen here.
        response = requests.get(url, timeout=600)
        response.raise_for_status()
        payload = response.content
    digest = hashlib.sha256(payload).hexdigest()
    if digest != sha256:
        raise SystemExit(f"{url} hashes to {digest}, pinned {sha256}")
    if cached is not None and not cached.is_file():
        cached.write_bytes(payload)
    return payload


def members(payload: bytes, wanted: re.Pattern[str]) -> tuple[dict[str, bytes], dict[str, str]]:
    """Every file matching `wanted` as {path below the archive's top
    directory: bytes}, and every symbolic link matching it as {path: target}."""
    files: dict[str, bytes] = {}
    links: dict[str, str] = {}
    with tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz") as tar:
        for member in tar.getmembers():
            path = member.name.split("/", 1)[1] if "/" in member.name else member.name
            if not wanted.fullmatch(path):
                continue
            if member.issym():
                links[path] = member.linkname
            elif member.isfile():
                handle = tar.extractfile(member)
                if handle is not None:
                    files[path] = handle.read()
    return files, links


def csv_rows(data: bytes, required: tuple[str, ...]) -> list[dict[str, str]]:
    rows = list(csv.DictReader(io.StringIO(data.decode("utf-8-sig"))))
    if rows:
        missing = [c for c in required if c not in rows[0]]
        if missing:
            raise SystemExit(f"CSV lacks columns {missing}: has {list(rows[0])}")
    return rows


def kind_of_unit(unit: str) -> str:
    """BUFR4's unit column says what kind of value an element holds."""
    lowered = unit.lower()
    if "code table" in lowered:
        return "code"
    if "flag table" in lowered:
        return "flag"
    if unit == "CCITT IA5":
        return "character"
    return "numeric"


# eccodes' `type` column, mapped onto the same kinds. `long` and `double` are
# both numbers; eccodes picks by scale.
ECCODES_KINDS = {"long": "numeric", "double": "numeric", "table": "code", "flag": "flag", "string": "character"}

BUFR4_FILES = re.compile(r"BUFRCREX_TableB_en_\d\d\.csv|BUFR_TableD_en_\d\d\.csv|BUFR_TableC_en\.csv|BUFRCREX_CodeFlag_en_\d\d\.csv|LICENSE\.md")
TABLE_B_COLUMNS = ("FXY", "ElementName_en", "BUFR_Unit", "BUFR_Scale", "BUFR_ReferenceValue", "BUFR_DataWidth_Bits")
TABLE_D_COLUMNS = ("FXY1", "FXY2")


def parse_bufr4_b(files: dict[str, bytes]) -> dict[int, ElementDef]:
    out: dict[int, ElementDef] = {}
    for name in sorted(files):
        if not name.startswith("BUFRCREX_TableB_en_"):
            continue
        for row in csv_rows(files[name], TABLE_B_COLUMNS):
            descriptor = fxy(row["FXY"], "0")
            if descriptor in out:
                raise SystemExit(f"Table B defines {descriptor:06d} twice")
            unit = clean(row["BUFR_Unit"])
            out[descriptor] = ElementDef(
                name=clean(row["ElementName_en"]),
                unit=unit,
                kind=kind_of_unit(unit),
                scale=int(clean(row["BUFR_Scale"])),
                reference=int(clean(row["BUFR_ReferenceValue"])),
                width=int(clean(row["BUFR_DataWidth_Bits"])),
            )
    if not out:
        raise SystemExit("no Table B rows")
    return out


def parse_bufr4_d(files: dict[str, bytes]) -> dict[int, tuple[int, ...]]:
    """Table D as {sequence: members}, one row per member, in row order.

    A sequence's rows must be consecutive: one that starts again after
    another sequence would be two definitions, and joining them would invent
    a third."""
    members_of: dict[int, list[int]] = {}
    previous = None
    for name in sorted(files):
        if not name.startswith("BUFR_TableD_en_"):
            continue
        for row in csv_rows(files[name], TABLE_D_COLUMNS):
            sequence = fxy(row["FXY1"], "3")
            if sequence != previous and sequence in members_of:
                raise SystemExit(f"Table D rows for {sequence:06d} are not consecutive")
            previous = sequence
            members_of.setdefault(sequence, []).append(fxy(row["FXY2"]))
    if not members_of:
        raise SystemExit("no Table D rows")
    return {k: tuple(v) for k, v in members_of.items()}


def parse_bufr4_c(files: dict[str, bytes]) -> list[tuple[int, int | None, str]]:
    """Table C as (X, Y or None for "any YYY", name), in table order."""
    out = []
    for row in csv_rows(files["BUFR_TableC_en.csv"], ("FXY", "OperatorName_en")):
        code = clean(row["FXY"])
        match = re.fullmatch(r"2(\d\d)(\d{3}|YYY)", code)
        if not match:
            raise SystemExit(f"Table C row {code!r} is not 2XXYYY")
        y = None if match.group(2) == "YYY" else int(match.group(2))
        out.append((int(match.group(1)), y, clean(row["OperatorName_en"])))
    # `operator()` takes a fixed `YYY` row before an `X` written `YYY`; no
    # release has had both for one `X`, so a release that does gets read.
    for x in {x for x, _, _ in out}:
        ys = [y for xx, y, _ in out if xx == x]
        if None in ys and len(ys) > 1:
            raise SystemExit(f"Table C has 2 {x:02d} YYY and fixed rows for 2 {x:02d} too: {ys}")
    return out


@dataclass(frozen=True)
class CodeEntry:
    """One row of a code or flag table."""

    figure: str  # "code", "bits", "all_bits" or "heading"
    first: int
    last: int
    name: str
    qualifiers: tuple[str, ...]


# A heading for later bits, run on into a flag table entry's cell (#2770).
# BUFR4 gives a heading a row of its own with no figure, as 0 02 025's
# "Group 1 - ..." and 0 21 070's "1-9 ..." are. 0 25 096 is the exception:
# bit 2's cell reads "Mode 1 calibration sequence indicator (0 if ..., 1 if
# mode 1 calibration sequence)  Bits 3 and 4 indicate active 23.8 GHz
# channel(s):", the heading set off by two spaces. Read as part of bit 2,
# the heading takes bit 2's state ("...channel(s): 0"), which reads as if it
# were bits 3 and 4's. So a run of two or more spaces followed by "Bit N" or
# "Bits N and M" (also "N to M" and "N, M") that names only bits after the
# entry's own is split off into a heading row, placed after the entry as
# BUFR4 places its other headings. Two spaces before "Bit N" naming the
# entry's own bits is a note on the entry and stays (0 33 052: ").  Bit 1
# applies to the 20th data block"). One that names bits on both sides, or
# before the entry's, is not understood and stops the run.
# `check_no_run_on_heading` then checks the emitted entries, so a heading
# run on without the two spaces stops the run too.
RUN_ON_HEADING = re.compile(r"\s{2,}(Bits? (\d+(?:(?:, | and | to )\d+)*)\b.*)$", re.DOTALL)


def split_run_on_heading(descriptor: int, first: int, last: int, raw: str) -> tuple[str, str | None]:
    """A flag table entry's raw text as (its own text, a heading for later
    bits run on after it, or None); see `RUN_ON_HEADING`."""
    match = RUN_ON_HEADING.search(raw)
    if match is None:
        return clean(raw), None
    named = [int(n) for n in re.findall(r"\d+", match.group(2))]
    if all(first <= bit <= last for bit in named):
        return clean(raw), None
    if all(bit > last for bit in named):
        return clean(raw[: match.start()]), clean(match.group(1))
    raise SystemExit(f"{descriptor:06d} bits {first}-{last}: {raw!r} runs on a note for bits {named}, not understood")


# A flag table entry's text that names a bit after its own and is still the
# entry's meaning, not a heading: (descriptor, first bit). 0 33 113 bit 1 is
# "General quality (0 if bits 2 to 11 are all 0, 1 otherwise)".
NAMES_LATER_BITS = {(33113, 1)}
BIT_REFERENCE = re.compile(r"\bbits? (\d+(?:(?:, | and | to )\d+)*)\b", re.IGNORECASE)


def check_no_run_on_heading(tables: dict[int, list[CodeEntry]]) -> None:
    """Stop if a flag table entry still reads as a heading for other bits:
    its text ends in a colon, or names a bit after its own outside
    `NAMES_LATER_BITS` (#2770)."""
    for descriptor, entries in tables.items():
        for entry in entries:
            if entry.figure != "bits":
                continue
            if entry.name.rstrip().endswith(":"):
                raise SystemExit(f"{descriptor:06d} bits {entry.first}-{entry.last}: {entry.name!r} ends as a heading")
            later = [
                int(n)
                for m in BIT_REFERENCE.finditer(entry.name)
                for n in re.findall(r"\d+", m.group(1))
                if int(n) > entry.last
            ]
            if later and (descriptor, entry.first) not in NAMES_LATER_BITS:
                raise SystemExit(
                    f"{descriptor:06d} bits {entry.first}-{entry.last}: {entry.name!r} names bits {later}, "
                    "a heading run on into the entry? See RUN_ON_HEADING"
                )


def run_on_heading_self_test() -> None:
    """Stop if `split_run_on_heading` or `check_no_run_on_heading` misreads
    a case."""
    radiometer = (
        "Mode 1 calibration sequence indicator (0 if normal data taking either mode 1 or 2, "
        "1 if mode 1 calibration sequence)  Bits 3 and 4 indicate active 23.8 GHz channel(s):"
    )
    cases = [
        (25096, 2, 2, radiometer, (radiometer.split("  ")[0], "Bits 3 and 4 indicate active 23.8 GHz channel(s):")),
        (1, 1, 1, "Flag  Bit 2 to 4 are the next group:", ("Flag", "Bit 2 to 4 are the next group:")),
        (1, 1, 1, "Flag  Bits 2, 3 and 5:", ("Flag", "Bits 2, 3 and 5:")),
        (
            33052, 1, 20,
            "One per data block (0 = valid, 1 = invalid).  Bit 1 applies to the 20th data block",
            ("One per data block (0 = valid, 1 = invalid). Bit 1 applies to the 20th data block", None),
        ),
        (1, 2, 2, "Flag (0 if off) Bits 3 and 4 follow:", ("Flag (0 if off) Bits 3 and 4 follow:", None)),
        (1, 2, 2, "Open  loop", ("Open loop", None)),
        (1, 2, 2, "Sea MDS.  Land MDS reserved", ("Sea MDS. Land MDS reserved", None)),
    ]
    for descriptor, first, last, raw, want in cases:
        got = split_run_on_heading(descriptor, first, last, raw)
        if got != want:
            raise SystemExit(f"split_run_on_heading self-test: {raw!r} reads {got!r}, not {want!r}")
    for first, last, raw in [(2, 2, "Flag  Bits 1 and 4:"), (2, 2, "Flag  Bits 2 and 3:"), (2, 2, "Flag  Bits 3 and 1:"), (3, 3, "Flag  Bit 1:")]:
        try:
            split_run_on_heading(1, first, last, raw)
        except SystemExit:
            continue
        raise SystemExit(f"split_run_on_heading self-test: {raw!r} on bits {first}-{last} is not refused")

    def bits(first: int, last: int, name: str) -> CodeEntry:
        return CodeEntry("bits", first, last, name, ())

    check_no_run_on_heading({33113: [bits(1, 1, "General quality (0 if bits 2 to 11 are all 0, 1 otherwise)")]})
    check_no_run_on_heading({33052: [bits(1, 20, "Bit 1 applies to the 20th data block")]})
    check_no_run_on_heading({33052: [bits(1, 20, "Bit 20 applies to the 1st data block")]})
    check_no_run_on_heading({2025: [CodeEntry("heading", 0, 0, "Group 2 - bits 3 to 5:", ())]})
    for name in ("Flag (0 if off) Bits 3 and 4 follow", "Channels:", "Flag, see bit 7"):
        try:
            check_no_run_on_heading({1: [bits(2, 2, name)]})
        except SystemExit:
            continue
        raise SystemExit(f"check_no_run_on_heading self-test: {name!r} on bit 2 is not refused")


def parse_code_flag(
    files: dict[str, bytes], elements: dict[int, ElementDef], strict: bool = True
) -> tuple[dict[int, list[CodeEntry]], list[int]]:
    """The code and flag tables as {descriptor: entries in table order}.

    `CodeFigure` is a code figure or a range of them (`10-14`) in a code
    table, a bit number or a range of them in a flag table (bit 1 is the most
    significant), `All N` (all N bits set) in a flag table, or empty for a
    heading row. A row with no figure and no name carries nothing: WMO writes
    one for an element whose table lives elsewhere (`Common Code table C-1`,
    the satellite list), and those descriptors are returned second. A
    heading run on into a flag table entry's cell becomes a heading row after
    the entry (`RUN_ON_HEADING`).

    Not `strict`, rows for an element the same release's Table B doesn't make
    a table are skipped: releases before v47 carry a code table for
    0 25 139 while Table B still calls it a number.
    """
    tables: dict[int, list[CodeEntry]] = {}
    elsewhere: list[int] = []
    for name in sorted(files):
        if not name.startswith("BUFRCREX_CodeFlag_en_"):
            continue
        for row in csv_rows(files[name], ("FXY", "CodeFigure", "EntryName_en")):
            descriptor = fxy(row["FXY"], "0")
            element = elements.get(descriptor)
            if element is None or element.kind not in ("code", "flag"):
                if not strict:
                    continue
                raise SystemExit(f"code/flag row for {descriptor:06d}, which Table B does not make a table")
            figure = clean(row["CodeFigure"])
            text = clean(row["EntryName_en"])
            qualifiers = tuple(q for q in (clean(row.get("EntryName_sub1_en")), clean(row.get("EntryName_sub2_en"))) if q)
            if not figure and not text and not qualifiers:
                elsewhere.append(descriptor)
                continue
            heading = None
            if not figure:
                entry = CodeEntry("heading", 0, 0, text, qualifiers)
            elif match := re.fullmatch(r"All (\d+)", figure):
                if element.kind != "flag":
                    raise SystemExit(f"{descriptor:06d}: `All N` in a code table")
                bits = int(match.group(1))
                if bits != element.width:
                    raise SystemExit(f"{descriptor:06d}: `All {bits}` on a {element.width}-bit element")
                entry = CodeEntry("all_bits", bits, bits, text, qualifiers)
            elif match := re.fullmatch(r"(\d+)(?:-(\d+))?", figure):
                first = int(match.group(1))
                last = int(match.group(2) or first)
                if last < first:
                    raise SystemExit(f"{descriptor:06d}: backward range {figure!r}")
                # A bit past the width, or a code the width can't hold, is a
                # typo in the table, not an entry.
                limit = element.width if element.kind == "flag" else 2**element.width - 1
                if last > limit:
                    raise SystemExit(f"{descriptor:06d}: {figure!r} is past a {element.width}-bit element")
                if element.kind == "flag":
                    text, heading = split_run_on_heading(descriptor, first, last, row["EntryName_en"])
                entry = CodeEntry("code" if element.kind == "code" else "bits", first, last, text, qualifiers)
            else:
                raise SystemExit(f"{descriptor:06d}: code figure {figure!r} not understood")
            tables.setdefault(descriptor, []).append(entry)
            if heading is not None:
                tables[descriptor].append(CodeEntry("heading", 0, 0, heading, ()))
    overlap = sorted(set(elsewhere) & set(tables))
    if overlap:
        raise SystemExit(f"empty and non-empty rows for the same table: {overlap}")
    return tables, sorted(set(elsewhere))


def parse_eccodes_b(text: str) -> dict[int, ElementDef]:
    out: dict[int, ElementDef] = {}
    for line in text.splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        cells = line.split("|")
        if len(cells) != 11:
            raise SystemExit(f"eccodes element.table line has {len(cells)} cells: {line!r}")
        descriptor = fxy(cells[0], "0")
        if descriptor in out:
            raise SystemExit(f"eccodes element.table defines {descriptor:06d} twice")
        if cells[2] not in ECCODES_KINDS:
            raise SystemExit(f"eccodes type {cells[2]!r} for {descriptor:06d}")
        out[descriptor] = ElementDef(
            name=clean(cells[3]),
            unit=clean(cells[4]),
            kind=ECCODES_KINDS[cells[2]],
            scale=int(cells[5]),
            reference=int(cells[6]),
            width=int(cells[7]),
        )
    return out


def parse_eccodes_d(text: str) -> dict[int, tuple[int, ...]]:
    out: dict[int, tuple[int, ...]] = {}
    body = re.sub(r"\s+", " ", text)
    for match in re.finditer(r'"(\d{6})"\s*=\s*\[([^\]]*)\]', body):
        sequence = fxy(match.group(1), "3")
        if sequence in out:
            raise SystemExit(f"eccodes sequence.def defines {sequence:06d} twice")
        out[sequence] = tuple(fxy(m) for m in match.group(2).replace(",", " ").split())
    # Everything outside a definition must be whitespace, or the regex missed one.
    leftover = re.sub(r'"(\d{6})"\s*=\s*\[([^\]]*)\]', "", body).strip()
    if leftover:
        raise SystemExit(f"eccodes sequence.def has text no definition matched: {leftover[:80]!r}")
    return out


def load(cache: Path | None) -> tuple[dict[int, Version], dict[str, bytes]]:
    """Every version's Tables B and D, and the latest release's files."""
    versions: dict[int, Version] = {}
    latest_files: dict[str, bytes] = {}
    for version, (tag, commit, sha256) in sorted(BUFR4_RELEASES.items()):
        files, _ = members(fetch(BUFR4_URL.format(commit=commit), sha256, cache), BUFR4_FILES)
        elements = parse_bufr4_b(files)
        code_tables, _ = parse_code_flag(files, elements, strict=version == LATEST)
        versions[version] = Version(f"wmo-im/BUFR4 {tag}", elements, parse_bufr4_d(files), code_tables)
        if version == LATEST:
            latest_files = files

    tree, links = members(
        fetch(ECCODES_URL.format(commit=ECCODES_COMMIT), ECCODES_SHA256, cache),
        re.compile(r"definitions/bufr/tables/0/wmo/\d+(/(element\.table|sequence\.def))?"),
    )
    aliases = {int(path.rsplit("/", 1)[1]): target for path, target in links.items()}
    expected = {version: str(target) for version, target in ECCODES_ALIASES.items()}
    if aliases != expected:
        raise SystemExit(f"eccodes {ECCODES_TAG} links versions {aliases}, expected {expected}")
    for version in ECCODES_VERSIONS:
        base = f"definitions/bufr/tables/0/wmo/{version}/"
        versions[version] = Version(
            f"eccodes {ECCODES_TAG}",
            parse_eccodes_b(tree[base + "element.table"].decode("utf-8")),
            parse_eccodes_d(tree[base + "sequence.def"].decode("utf-8")),
        )
    # eccodes' copies of the versions BUFR4 also publishes: not used, but a
    # second reading of the same tables checks both parsers.
    compared = 0
    for version in BUFR4_RELEASES:
        base = f"definitions/bufr/tables/0/wmo/{version}/"
        if base + "element.table" not in tree:
            continue
        compared += 1
        theirs_b = parse_eccodes_b(tree[base + "element.table"].decode("utf-8"))
        theirs_d = parse_eccodes_d(tree[base + "sequence.def"].decode("utf-8"))
        ours = versions[version]
        diff_b = sorted(
            d
            for d in ours.elements.keys() | theirs_b.keys()
            if (d in ours.elements and ours.elements[d].decode_key())
            != (d in theirs_b and theirs_b[d].decode_key())
        )
        diff_d = sorted(d for d in ours.sequences.keys() | theirs_d.keys() if ours.sequences.get(d) != theirs_d.get(d))
        if diff_b or diff_d:
            raise SystemExit(
                f"v{version}: eccodes and BUFR4 disagree on Table B {[f'{d:06d}' for d in diff_b]} "
                f"and Table D {[f'{d:06d}' for d in diff_d]}"
            )
    if compared < 10:
        raise SystemExit(f"only {compared} versions to compare eccodes and BUFR4 on")
    return dict(sorted(versions.items())), latest_files


def changes(versions: dict[int, Version]) -> dict[int, tuple[str, ...]]:
    """Every change from one version to the next that is not an addition."""
    out: dict[int, tuple[str, ...]] = {}
    ordered = list(versions.items())
    for (_, before), (version, after) in zip(ordered, ordered[1:]):
        found = []
        for descriptor, old in before.elements.items():
            new = after.elements.get(descriptor)
            if new is None:
                found.append(f"B {descriptor:06d} removed")
                continue
            if new.decode_key() != old.decode_key():
                found.append(f"B {descriptor:06d} changed")
            if new.unit_key() != old.unit_key():
                found.append(f"B {descriptor:06d} unit changed")
        for descriptor, old_members in before.sequences.items():
            new_members = after.sequences.get(descriptor)
            if new_members is None:
                found.append(f"D {descriptor:06d} removed")
            elif new_members != old_members:
                found.append(f"D {descriptor:06d} changed")
        if before.code_tables is not None and after.code_tables is not None:
            found += code_changes(before.code_tables, after.code_tables, after.elements)
        if found:
            out[version] = tuple(sorted(found))
    return out


# A token of a name: a number, with its minus sign when nothing joins it to a
# word before; a word (`m/s` and `0.02` are one); or a comparison or sign.
NAME_TOKEN = re.compile(r"(?<![0-9a-z])-?[0-9]+(?:[./][0-9]+)*|[0-9a-z]+(?:[./][0-9a-z]+)*|[<>≤≥=+±%]")
# A minus sign (U+2212) or an en dash before a digit, which `same_text` reads
# as a hyphen-minus. Between two digits ("10–20") it then joins nothing, since
# `NAME_TOKEN` takes a minus only where no digit or letter comes before it.
UNICODE_MINUS = re.compile(r"[\u2212\u2013](?=[0-9])")


def same_text(name: str) -> tuple[str, ...]:
    """A name as the rewording rule compares it: its tokens, in order."""
    text = MICRON.sub(" micron ", strip_note(name))
    # Before and after case folding: `casefold` turns `µ` into a Greek mu.
    for symbol, spelled in SAME_SYMBOLS.items():
        text = text.replace(symbol, spelled)
    text = text.casefold()
    for symbol, spelled in SAME_SYMBOLS.items():
        text = text.replace(symbol, spelled)
    text = UNICODE_MINUS.sub("-", text)
    text = re.sub(r"(?<=[a-z])-(?=[a-z])", "", text)  # a hyphenated word
    return tuple(SAME_WORDS.get(t, t).replace("isation", "ization") for t in NAME_TOKEN.findall(text))


def spans(entries: list[CodeEntry]) -> list[tuple[str, int, int, str]]:
    """A table's figures as (`code`, `bits` or `all`, first, last, name)."""
    out = []
    for entry in entries:
        if entry.figure in ("code", "bits"):
            out.append((entry.figure, entry.first, entry.last, entry.name))
        elif entry.figure == "all_bits":
            out.append(("all", entry.first, entry.last, entry.name))
    return out


def figures(first: int, last: int) -> str:
    return f"{first}" if first == last else f"{first}-{last}"


def code_changes(
    before: dict[int, list[CodeEntry]], after: dict[int, list[CodeEntry]], elements: dict[int, ElementDef]
) -> list[str]:
    """Every code or flag figure the second release names differently from the
    first, by the rewording rule, or no longer lists. A figure that was
    unassigned (`UNASSIGNED`) may take any name; that is an addition."""
    found: set[str] = set()
    for descriptor in sorted(before):
        if descriptor not in after:
            element = elements.get(descriptor)
            # An element that is gone, or no longer a table, is a Table B change.
            if element is not None and element.kind in ("code", "flag"):
                found.add(f"CF {descriptor:06d} removed")
            continue
        new_spans = spans(after[descriptor])
        for kind, first, last, name in spans(before[descriptor]):
            if UNASSIGNED.match(name):
                continue
            words = same_text(name)
            covering = [
                (max(first, f), min(last, l), same_text(n))
                for k, f, l, n in new_spans
                if k == kind and f <= last and first <= l
            ]
            # Cut the old figures where a covering entry starts or ends, so
            # each piece has one set of entries over it. A table can list one
            # figure more than once (0 20 105 does, under different headings),
            # and the figure keeps its meaning if any of them is the old name.
            cuts = sorted({first, last + 1} | {f for f, _, _ in covering} | {l + 1 for _, l, _ in covering})
            for low, next_low in zip(cuts, cuts[1:]):
                high = next_low - 1
                names = [w for f, l, w in covering if f <= low and high <= l]
                if not names:
                    found.add(f"CF {descriptor:06d} {kind} {figures(low, high)} removed")
                elif words not in names:
                    found.add(f"CF {descriptor:06d} {kind} {figures(low, high)} changed")
    return sorted(found)


def unreviewed(found: dict[int, tuple[str, ...]], reviewed: dict[int, tuple[str, ...]]) -> list[str]:
    """Every difference between the changes the sources show and the reviewed ones."""
    problems = []
    for version in sorted(found.keys() | reviewed.keys()):
        seen, known = set(found.get(version, ())), set(reviewed.get(version, ()))
        for change in sorted(seen - known):
            problems.append(f"v{version}: {change} is not in REVIEWED_CHANGES; read the change, then add it")
        for change in sorted(known - seen):
            problems.append(f"v{version}: REVIEWED_CHANGES lists {change}, which the sources do not show")
    return problems


def self_test() -> None:
    """Run the redefinition check on made-up tables, and stop if it passes
    what it must refuse or refuses what it must pass."""

    def tables(elements: dict[int, int], sequences: dict[int, tuple[int, ...]]) -> Version:
        return Version("self-test", {d: ElementDef("x", "K", "numeric", 0, 0, w) for d, w in elements.items()}, sequences)

    base = tables({12001: 12, 12002: 12}, {301001: (1001, 1002)})
    cases = [
        ("an addition", tables({12001: 12, 12002: 12, 12003: 12}, {301001: (1001, 1002), 301002: (1003,)}), {}),
        ("a new width", tables({12001: 16, 12002: 12}, {301001: (1001, 1002)}), {2: ("B 012001 changed",)}),
        ("a removed element", tables({12001: 12}, {301001: (1001, 1002)}), {2: ("B 012002 removed",)}),
        ("new sequence members", tables({12001: 12, 12002: 12}, {301001: (1001,)}), {2: ("D 301001 changed",)}),
        ("a removed sequence", tables({12001: 12, 12002: 12}, {}), {2: ("D 301001 removed",)}),
    ]
    reference = ElementDef("x", "K", "numeric", 0, 0, 12)
    for label, after, expected in cases:
        found = changes({1: base, 2: after})
        if found != expected:
            raise SystemExit(f"self-test: {label} reads as {found}, not {expected}")
        if unreviewed(found, expected):
            raise SystemExit(f"self-test: {label}, once reviewed, still fails")
        if expected and not unreviewed(found, {}):
            raise SystemExit(f"self-test: {label} passes unreviewed")
    if not unreviewed({}, {2: ("B 012001 changed",)}):
        raise SystemExit("self-test: a reviewed change the sources don't show passes")
    # A unit that means something else is a change; a listed respelling isn't.
    kelvin = ElementDef("x", "K", "numeric", 0, 0, 12)
    for label, unit, expected in (
        ("a new unit", "degC", {2: ("B 012001 unit changed",)}),
        ("a unit in another case", "k", {}),
        ("a unit with a note", "K (see Note 3)", {}),
    ):
        after = Version("self-test", {12001: replace(kelvin, unit=unit)}, {})
        found = changes({1: Version("self-test", {12001: kelvin}, {}), 2: after})
        if found != expected:
            raise SystemExit(f"self-test: {label} reads as {found}, not {expected}")
    if replace(kelvin, unit="/m").unit_key() != replace(kelvin, unit="m-1").unit_key():
        raise SystemExit("self-test: a spelling SAME_UNITS lists reads as a different unit")

    # The code and flag tables: a reworded name and a named reserved figure
    # pass; a reassigned or dropped figure doesn't.
    def table(*rows: tuple[int, int, str]) -> dict[int, list[CodeEntry]]:
        return {20001: [CodeEntry("code", first, last, name, ()) for first, last, name in rows]}

    weather = {20001: ElementDef("x", "Code table", "code", 0, 0, 4)}
    old = table((0, 0, "Fog (see Note 2)"), (1, 1, "Rain"), (2, 9, "Reserved"))
    reassigned = table((0, 0, "Fog"), (1, 1, "Snow"), (2, 9, "Reserved"))
    for label, new, expected in (
        ("a reworded name", table((0, 0, "FOG."), (1, 1, "RAIN"), (2, 9, "Reserved")), []),
        ("a plural", table((0, 0, "Fog"), (1, 1, "Rains"), (2, 9, "Reserved")), ["CF 020001 code 1 changed"]),
        ("a reserved figure named", table((0, 0, "Fog"), (1, 1, "Rain"), (2, 2, "Snow"), (3, 9, "Reserved")), []),
        ("a reassigned figure", reassigned, ["CF 020001 code 1 changed"]),
        ("a dropped figure", table((0, 0, "Fog"), (2, 9, "Reserved")), ["CF 020001 code 1 removed"]),
        ("a narrowed range", table((0, 0, "Fog")), ["CF 020001 code 1 removed"]),
        ("a dropped table", {}, ["CF 020001 removed"]),
    ):
        found_codes = code_changes(old, new, weather)
        if found_codes != expected:
            raise SystemExit(f"self-test: {label} reads as {found_codes}, not {expected}")
    # Names the rule must tell apart: two figures swapped across a comparison
    # (0 02 182 has "base > 25 m" and "base < 25 m"), a number, a sign and
    # word order. And names it must not.
    swapped = table((1, 1, "Transmissometer system (base > 25 m)"), (2, 2, "Transmissometer system (base < 25 m)"))
    unswapped = table((1, 1, "Transmissometer system (base < 25 m)"), (2, 2, "Transmissometer system (base > 25 m)"))
    found_codes = code_changes(swapped, unswapped, weather)
    if found_codes != ["CF 020001 code 1 changed", "CF 020001 code 2 changed"]:
        raise SystemExit(f"self-test: two figures swapped across `<` and `>` read as {found_codes}")
    for a, b in (
        ("Data at 00 UTC", "Data at 12 UTC"),
        ("Below -5 deg C", "Below 5 deg C"),
        ("Rain then snow", "Snow then rain"),
        ("Accuracy ≤ 2 m", "Accuracy ≥ 2 m"),
        ("Accuracy ≤ 2 m", "Accuracy 2 m"),
        ("Accuracy ≥ 2 m", "Accuracy 2 m"),
        ("Below \u22125 °C", "Below 5 °C"),
        ("Below \u20135 °C", "Below 5 °C"),
        ("Cloud cover 50 %", "Cloud cover 50"),
    ):
        if same_text(a) == same_text(b):
            raise SystemExit(f"self-test: {a!r} reads as {b!r}")
    for a, b in (
        ("Less than 1° of latitude", "Less than 1 deg of latitude"),
        ("Averaged over 3 minutes or less", "AVERAGED OVER 3 MIN OR LESS"),
        ("Sea-ice cover (see Note 4)", "Seaice cover"),
        ("12.0 µm channel", "12.0 micron channel"),
        ("Below \u22125 °C", "Below -5 deg C"),
        ("Below \u20135 °C", "Below -5 deg C"),
        ("Between 10\u201320 m", "Between 10 20 m"),
        # Only before a digit: an en dash between words stays a separator.
        ("Sea\u2013ice cover", "Sea ice cover"),
    ):
        if same_text(a) != same_text(b):
            raise SystemExit(f"self-test: {a!r} and {b!r} read as different names")
    two = {1: Version("self-test", weather, {}, old), 2: Version("self-test", weather, {}, reassigned)}
    if not unreviewed(changes(two), {}):
        raise SystemExit("self-test: a reassigned code figure passes unreviewed")
    # A change in any decode field, and in the kind, is a change.
    for field, value in (("scale", 1), ("reference", -1), ("width", 13), ("kind", "code")):
        other = replace(reference, **{field: value})
        if other.decode_key() == reference.decode_key():
            raise SystemExit(f"self-test: a different {field} is not a different definition")
    if replace(reference, name="y", unit="C").decode_key() != reference.decode_key():
        raise SystemExit("self-test: a reworded name or unit is a different definition")


def element_differs(descriptor: int, element: ElementDef, latest: Version) -> bool:
    """Whether an older definition is held: the latest lacks the element, or
    decodes it differently, or gives it a unit that means something else."""
    now = latest.elements.get(descriptor)
    return now is None or element.decode_key() != now.decode_key() or element.unit_key() != now.unit_key()


def shown(descriptor: int, element: ElementDef, latest: Version) -> ElementDef:
    """An older definition as the lookup reports it.

    The name is the latest's where the older one is the same name reworded,
    by the code tables' rewording rule (`same_text`): eccodes' copies spell
    every name in capitals, and older names carry `(see Note N)`. Where the
    rule reads them as different names the older name stays, less any note, because some
    descriptors were given to another element: 0 02 028 was the radiometer
    identifier up to v6 and is the segment size at nadir now, and the latest's
    name would mislabel an old message. The unit is the latest's spelling
    when it means the same (`unit_key`), and the older one, less any note,
    when it doesn't."""
    now = latest.elements.get(descriptor)
    reworded = now is not None and same_text(now.name) == same_text(element.name)
    name = now.name if reworded else strip_note(element.name)
    same_unit = now is not None and now.unit_key() == element.unit_key()
    return replace(element, name=name, unit=now.unit if same_unit else strip_note(element.unit))


def older_ranges(versions: dict[int, Version], latest: Version, table: str) -> list[tuple[int, int, int, object]]:
    """(descriptor, first version, last version, definition) for every older
    definition that differs from the latest, in runs of consecutive versions
    with tables that define it alike.

    A version with no tables here (0, 1, 3 to 5, 7 to 12) is answered as the
    next version up that has them, which for 7 to 12 is what eccodes does. So
    a run starts just above the version with tables before it, and the ranges
    tile the version numbers without a gap the lookup has to know about. A
    Table B run is of one decode and one unit (`unit_key`), and `shown` gives
    its name and unit.

    A run also ends where the source changes, so each range comes from one
    source and goes in that source's file, under that source's license."""
    out = []
    known = list(versions)  # ascending, LATEST last
    current_of = latest.elements if table == "B" else latest.sequences

    def table_of(version: int) -> dict:
        return versions[version].elements if table == "B" else versions[version].sequences

    def differs(descriptor: int, entry) -> bool:
        if table == "B":
            return element_differs(descriptor, entry, latest)
        return current_of.get(descriptor) != entry

    def key(descriptor: int, entry):
        # A run is of one decode and one shown name and unit, so a range
        # answers alike for every version it holds.
        return shown(descriptor, entry, latest) if table == "B" else entry

    descriptors = set()
    for version in known:
        descriptors |= table_of(version).keys()
    for descriptor in sorted(descriptors):
        run: list[int] = []  # indexes into `known`
        run_key = None
        for index, version in enumerate(known):
            entry = table_of(version).get(descriptor)
            older = entry is not None and differs(descriptor, entry)
            this_key = key(descriptor, entry) if older else None
            source_changes = bool(run) and (known[run[-1]] in ECCODES_VERSIONS) != (version in ECCODES_VERSIONS)
            if run and (this_key != run_key or source_changes):
                first = known[run[0] - 1] + 1 if run[0] > 0 else 0
                last = known[run[-1]]
                out.append((descriptor, first, last, run_key))
                run = []
            if older:
                run.append(index)
                run_key = this_key
        # The latest never differs from itself, so every run has ended.
        assert not run
    return out


def rs(value: str) -> str:
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


KIND_RS = {"numeric": "Numeric", "code": "CodeTable", "flag": "FlagTable", "character": "Character"}


def element_rs(descriptor: int, e: ElementDef) -> str:
    return f"e({descriptor}, {KIND_RS[e.kind]}, {e.scale}, {e.reference}, {e.width}, {rs(e.name)}, {rs(e.unit)})"


def members_rs(items: tuple[int, ...]) -> str:
    """A sequence's members as `Descriptor`s, each through `d`, which stops
    the build on a number that isn't a descriptor."""
    return "&[" + ", ".join(f"d({m})" for m in items) + "]"


def version_list(versions: dict[int, Version]) -> str:
    return ", ".join(str(v) for v in versions)


def check_fits(older_b: list, latest: Version) -> None:
    for descriptor, e in [*latest.elements.items(), *((d, e) for d, _, _, e in older_b)]:
        if not (-128 <= e.scale <= 127 and -(2**31) <= e.reference < 2**31 and 0 < e.width < 2**16):
            raise SystemExit(f"{descriptor:06d} does not fit the generated types: {e}")


def older_rs(older_b: list, older_d: list) -> str:
    """The two arrays of older definitions, in the shape both files share."""
    older_elements = "\n".join(f"    ({first}, {last}, {element_rs(d, e)})," for d, first, last, e in older_b)
    older_sequences = "\n".join(f"    ({first}, {last}, {d}, {members_rs(m)})," for d, first, last, m in older_d)
    return f"""/// Older Table B definitions that differ from the latest, as (first version,
/// last version, definition), sorted by descriptor and then by version.
#[rustfmt::skip]
pub(super) static OLDER_ELEMENTS: &[(u8, u8, Element)] = &[
{older_elements}
];

/// Older Table D sequences that differ from the latest, as (first version,
/// last version, sequence, members), sorted by sequence and then by version.
#[rustfmt::skip]
pub(super) static OLDER_SEQUENCES: &[(u8, u8, u32, &[Descriptor])] = &[
{older_sequences}
];
"""


def render_tables(
    versions: dict[int, Version],
    operators: list[tuple[int, int | None, str]],
    older_b: list,
    older_d: list,
) -> str:
    """The latest Tables B, C and D, and the older definitions BUFR4 gives."""
    latest = versions[LATEST]
    check_fits(older_b, latest)
    tag = BUFR4_RELEASES[LATEST][0]
    elements = "\n".join(f"    {element_rs(d, e)}," for d, e in sorted(latest.elements.items()))
    sequences = "\n".join(f"    ({d}, {members_rs(m)})," for d, m in sorted(latest.sequences.items()))
    ops = "\n".join(
        f"    op({x}, {'None' if y is None else f'Some({y})'}, {rs(name)}),"
        for x, y, name in operators
    )
    return f"""//! WMO BUFR Tables B, C and D, generated from `wmo-im/BUFR4`.
//!
//! Do not edit: regenerate with `python3 tools/gen_wmo_bufr_tables.py`.
//!
//! Source: `wmo-im/BUFR4` (MIT), {tag} for the latest tables and v31 to
//! v{LATEST - 1} for the older definitions of those versions. At version
//! {LATEST}: {len(latest.elements)} elements, {len(latest.sequences)} sequences and {len(operators)} operators.
//! Older: {len(older_b)} element definitions and {len(older_d)} sequences.

use super::ValueKind::*;
use super::{{Descriptor, Element, Operator, d, e, op}};

/// The newest master table version these tables hold.
pub(super) const LATEST_MASTER_TABLE_VERSION: u8 = {LATEST};

/// Every master table version these tables were built from, in order.
#[rustfmt::skip]
pub(super) const MASTER_TABLE_VERSIONS: &[u8] = &[{version_list(versions)}];

/// Table B at version {LATEST}, sorted by descriptor.
#[rustfmt::skip]
pub(super) static ELEMENTS: &[Element] = &[
{elements}
];

/// Table D at version {LATEST}, as (sequence, members), sorted by sequence.
#[rustfmt::skip]
pub(super) static SEQUENCES: &[(u32, &[Descriptor])] = &[
{sequences}
];

/// Table C at version {LATEST}, in table order.
#[rustfmt::skip]
pub(super) static OPERATORS: &[Operator] = &[
{ops}
];

{older_rs(older_b, older_d)}"""


def render_eccodes(versions: dict[int, Version], older_b: list, older_d: list) -> str:
    """The older definitions eccodes' copies of versions 2 to 30 give."""
    check_fits(older_b, versions[LATEST])
    two, six, *rest = ECCODES_VERSIONS
    if rest != list(range(rest[0], rest[-1] + 1)):
        raise SystemExit(f"the eccodes versions are not 2, 6 and a run: {ECCODES_VERSIONS}")
    return f"""//! Older WMO BUFR Table B and Table D definitions, generated from the
//! copies of master table versions {two} to {rest[-1]} in eccodes' definitions.
//!
//! Do not edit: regenerate with `python3 tools/gen_wmo_bufr_tables.py`.
//!
//! Source: eccodes {ECCODES_TAG} (Apache-2.0), `definitions/bufr/tables/0/wmo`,
//! versions {two}, {six} and {rest[0]} to {rest[-1]}. The WMO's own repository
//! starts at version {rest[-1] + 1}. {len(older_b)} element definitions and
//! {len(older_d)} sequences.

use super::ValueKind::*;
use super::{{Descriptor, Element, d, e}};

{older_rs(older_b, older_d)}"""


# A flag table entry whose text says what its flag means when clear as well
# as when set (#2754): "0 = Data present", "(0 = On, 1 = Off)", "(0 if on,
# 1 if off)", "(night if zero)", "if bit position is set to 0". A `0` that
# ends a longer number (`10 =`, `1.0 =`) or starts one (`0.6`) is not one,
# and nor is a percentage ("set to 0%").
BOTH_STATES = re.compile(
    r"(?<![\w.])0\s*=|(?<![\w.])0 if\b|\bif zero\b|\bset to 0\b(?![%.\d])",
    re.IGNORECASE,
)


def flag_states(entry: CodeEntry) -> str:
    """How a flag table entry reads: "set" for one whose text gives the
    meaning of its bits set only, "both" for a one-bit entry whose text
    gives both states, and "legend" for an entry of several bits whose text
    is a key to each of them, set or clear (0 33 052's "0 = valid
    measurement, 1 = invalid")."""
    if entry.figure != "bits" or not BOTH_STATES.search(entry.name):
        return "set"
    return "both" if entry.first == entry.last else "legend"


def flag_states_self_test() -> None:
    """Stop if `flag_states` marks a text it must not, or misses one."""

    def bits(first: int, last: int, name: str) -> CodeEntry:
        return CodeEntry("bits", first, last, name, ())

    cases = [
        (bits(1, 1, "0 = Data present, 1 = Data not present"), "both"),
        (bits(3, 3, "C band status (0 = On, 1 = Off)"), "both"),
        (bits(1, 1, "0=clear"), "both"),
        (bits(3, 3, "Channel 2 (0 if on, 1 if off)"), "both"),
        (bits(19, 19, "Nadir view contains day-time data (night if zero)"), "both"),
        (bits(1, 20, "if bit position is set to 1, then present, if bit position is set to 0, then absent"), "legend"),
        (bits(1, 20, "one per data block containing: 0 = valid measurement, 1=invalid"), "legend"),
        (bits(1, 1, "Mean sea-surface (MSS) interpolation flag"), "set"),
        (bits(1, 1, "10 = ten"), "set"),
        (bits(1, 1, "1.0 = one"), "set"),
        (bits(1, 1, "AOT > 0.6"), "set"),
        (bits(15, 15, "Soil moisture set to 0% (was between -25% and 0%)"), "set"),
        (bits(8, 23, "Reserved (bits set to zero)"), "set"),
        (bits(1, 1, "Reserved for 0 values"), "set"),
        (CodeEntry("code", 0, 0, "0 = none", ()), "set"),
    ]
    for entry, want in cases:
        if flag_states(entry) != want:
            raise SystemExit(f"flag_states self-test: {entry.name!r} reads {flag_states(entry)!r}, not {want!r}")


def code_entry_rs(entry: CodeEntry) -> str:
    figure = {
        "code": f"Figure::Code {{ first: {entry.first}, last: {entry.last} }}",
        "bits": f"Figure::Bits {{ first: {entry.first}, last: {entry.last} }}",
        "all_bits": f"Figure::AllBits({entry.first})",
        "heading": "Figure::Heading",
    }[entry.figure]
    qualifiers = "&[" + ", ".join(rs(q) for q in entry.qualifiers) + "]"
    # Only a marked entry is written with another constructor, so the
    # generated file names each one where a reviewer sees it.
    constructor = {"set": "c", "both": "both", "legend": "legend"}[flag_states(entry)]
    return f"{constructor}({figure}, {rs(entry.name)}, {qualifiers})"


def render_code_flag(tables: dict[int, list[CodeEntry]], elsewhere: list[int]) -> str:
    tag = BUFR4_RELEASES[LATEST][0]
    for entries in tables.values():
        for entry in entries:
            if entry.figure == "code" and entry.last >= 2**32 or entry.figure in ("bits", "all_bits") and entry.last > 255:
                raise SystemExit(f"code figure out of range: {entry}")
    body = "\n".join(
        f"    ({d}, &[\n" + "\n".join(f"        {code_entry_rs(x)}," for x in entries) + "\n    ]),"
        for d, entries in sorted(tables.items())
    )
    count = sum(len(v) for v in tables.values())
    return f"""//! WMO BUFR code and flag tables, generated from `wmo-im/BUFR4`.
//!
//! Do not edit: regenerate with `python3 tools/gen_wmo_bufr_tables.py`.
//!
//! Source: `wmo-im/BUFR4` {tag} (MIT), the `BUFRCREX_CodeFlag_en_*.csv`
//! files. {len(tables)} tables, {count} entries. {len(elsewhere)} more
//! elements are code tables WMO publishes elsewhere (the Common Code
//! Tables, the satellite list) and have no entries here.

use super::{{CodeEntry, Figure, both, c, legend}};

/// Every code and flag table, as (descriptor, entries in table order), sorted
/// by descriptor.
#[rustfmt::skip]
pub(super) static CODE_TABLES: &[(u32, &[CodeEntry])] = &[
{body}
];
"""


def oracle(
    versions: dict[int, Version],
    operators: list[tuple[int, int | None, str]],
    code_tables: dict[int, list[CodeEntry]],
    elsewhere: list[int],
) -> dict:
    """The oracle: the latest tables as parsed, and for every older version
    each entry whose decode-relevant definition differs from the latest or
    which the latest lacks, with the name and unit `shown` gives it. Built
    version by version, not from the ranges."""
    latest = versions[LATEST]

    def b_row(e: ElementDef) -> list:
        return [e.kind, e.scale, e.reference, e.width]

    older = {}
    for version, tables in versions.items():
        if version == LATEST:
            continue
        b = {
            f"{d:06d}": [(s := shown(d, e, latest)).name, s.unit, *b_row(e)]
            for d, e in sorted(tables.elements.items())
            if element_differs(d, e, latest)
        }
        dd = {
            f"{d:06d}": [f"{m:06d}" for m in members_]
            for d, members_ in sorted(tables.sequences.items())
            if latest.sequences.get(d) != members_
        }
        older[str(version)] = {"source": tables.source, "table_b": b, "table_d": dd}
    return {
        "latest_version": LATEST,
        "bufr4": {str(v): list(r) for v, r in BUFR4_RELEASES.items()},
        "eccodes": [ECCODES_TAG, ECCODES_COMMIT, ECCODES_SHA256],
        "versions": list(versions),
        "table_b": {
            f"{d:06d}": [e.name, e.unit, *b_row(e)] for d, e in sorted(latest.elements.items())
        },
        "table_d": {f"{d:06d}": [f"{m:06d}" for m in ms] for d, ms in sorted(latest.sequences.items())},
        "table_c": [[x, y, name] for x, y, name in operators],
        "code_flag": {
            f"{d:06d}": [[x.figure, x.first, x.last, x.name, list(x.qualifiers)] for x in entries]
            for d, entries in sorted(code_tables.items())
        },
        "code_flag_elsewhere": [f"{d:06d}" for d in elsewhere],
        "older": older,
    }


def dump(value: object, indent: str = "") -> str:
    """JSON with an object's members one to a line and everything else on
    one line, so the oracle stays readable in a diff without a line per
    number."""
    if not isinstance(value, dict) or not value:
        return json.dumps(value, ensure_ascii=False)
    inner = indent + " "
    lines = [f"{inner}{json.dumps(k, ensure_ascii=False)}: {dump(v, inner)}" for k, v in value.items()]
    return "{\n" + ",\n".join(lines) + "\n" + indent + "}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cache", type=Path, help="keep the downloads in this directory")
    parser.add_argument("--print-changes", action="store_true", help="print the changes the sources show, as REVIEWED_CHANGES")
    args = parser.parse_args()
    if args.cache:
        args.cache.mkdir(parents=True, exist_ok=True)

    self_test()
    flag_states_self_test()
    run_on_heading_self_test()
    versions, latest_files = load(args.cache)
    found = changes(versions)
    if args.print_changes:
        for version, items in found.items():
            print(f"    {version}: (")
            for item in items:
                print(f'        "{item}",')
            print("    ),")
        return 0
    problems = unreviewed(found, REVIEWED_CHANGES)
    if problems:
        raise SystemExit("\n".join(problems))

    # The crate's NOTICE quotes BUFR4's license; a release that changes it
    # changes what the NOTICE must carry.
    license_text = latest_files["LICENSE.md"].decode("utf-8")
    if license_text not in CRATE_NOTICE.read_text(encoding="utf-8"):
        raise SystemExit(f"{CRATE_NOTICE} does not carry the LICENSE.md of BUFR4 v{LATEST} verbatim")

    latest = versions[LATEST]
    operators = parse_bufr4_c(latest_files)
    code_tables, elsewhere = parse_code_flag(latest_files, latest.elements)
    assert code_tables == latest.code_tables
    check_no_run_on_heading(code_tables)
    older_b = older_ranges(versions, latest, "B")
    older_d = older_ranges(versions, latest, "D")

    # Explicit UTF-8 on every write: the regenerated files must be byte for
    # byte the same on any machine, whatever its locale.
    last_eccodes = max(ECCODES_VERSIONS)

    def from_eccodes(ranges: list) -> list:
        return [r for r in ranges if r[2] <= last_eccodes]

    def from_bufr4(ranges: list) -> list:
        return [r for r in ranges if r[2] > last_eccodes]

    TABLES_OUT.write_text(
        render_tables(versions, operators, from_bufr4(older_b), from_bufr4(older_d)), encoding="utf-8"
    )
    ECCODES_OUT.write_text(
        render_eccodes(versions, from_eccodes(older_b), from_eccodes(older_d)), encoding="utf-8"
    )
    CODE_FLAG_OUT.write_text(render_code_flag(code_tables, elsewhere), encoding="utf-8")
    ORACLE_OUT.write_text(dump(oracle(versions, operators, code_tables, elsewhere)) + "\n", encoding="utf-8")
    differing_b = len({d for d, *_ in older_b})
    differing_d = len({d for d, *_ in older_d})
    print(
        f"v{LATEST}: {len(latest.elements)} elements, {len(latest.sequences)} sequences, "
        f"{len(operators)} operators, {len(code_tables)} code and flag tables; "
        f"older: {len(older_b)} element ranges over {differing_b} elements, "
        f"{len(older_d)} sequence ranges over {differing_d} sequences"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())

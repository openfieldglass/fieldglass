#!/usr/bin/env python3
"""Build the files with a decoy section 0 before their message (#2265).

Each file is five bytes of junk, ``\\0junk``, then a section 0 of the
message's own edition whose stated length is 12, which does not end on
``7777``, then a committed one-message fixture, byte for byte. Detection
skips the junk and the decoy as a repair (#2245), and the reader starts where
detection found the message, so the file opens as the bare message does. The
conformance suite names its fixtures by path, so the cases that hold every
host to that need committed files.

| File | Decoy | Message |
| --- | --- | --- |
| ``decoy_then_grib1.grib1`` | ``GRIB``, length 12, edition 1 (8 bytes) | ``j_consecutive_latlon.grib1`` |
| ``decoy_then_grib2.grib2`` | ``GRIB``, edition 2, length 12 (16 bytes) | ``complex_regular_latlon.grib2`` |
| ``decoy_then_bufr.bufr`` | ``BUFR``, length 12, edition 3 (8 bytes) | ``edition3_structure.bufr`` |

The GRIB messages are eccodes test data and samples (Apache 2.0); the BUFR
message is hand-built by ``tools/build_bufr_fixtures.py``. Provenance in the
``NOTICE.md`` of their directories.

Run from the repo root::

    python3 tools/build_decoy_section_0_fixtures.py
"""

from __future__ import annotations

import hashlib
import struct
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
CRATES = HERE / "crates"
OUT = CRATES / "fieldglass" / "tests" / "fixtures"

#: The messages, pinned by SHA-256, and the decoy put in front of each.
SOURCES = [
    (
        "decoy_then_grib1.grib1",
        "fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1",
        "ca2d785baf014b49298c9c6606dfe0d6cc75953b4904cb005510cb03ebf91214",
        b"GRIB" + struct.pack(">I", 12)[1:] + b"\x01",
    ),
    (
        "decoy_then_grib2.grib2",
        "fieldglass-grib2/tests/fixtures/complex_regular_latlon.grib2",
        "39972dd7038df91e1f9da480da3c4171bfaf70f27685d4aafb7d83ea8177c4bc",
        b"GRIB\0\0\0\x02" + struct.pack(">Q", 12),
    ),
    (
        "decoy_then_bufr.bufr",
        "fieldglass-bufr/tests/fixtures/edition3_structure.bufr",
        "ead2090e6b13a1326eb3a7300ec8d874b2d380c9892be192db8f1a770da4553c",
        b"BUFR" + struct.pack(">I", 12)[1:] + b"\x03",
    ),
]

JUNK = b"\0junk"


def main() -> None:
    for name, source, pinned, decoy in SOURCES:
        body = (CRATES / source).read_bytes()
        got = hashlib.sha256(body).hexdigest()
        if got != pinned:
            raise SystemExit(f"{source}: SHA-256 {got} is not the pinned {pinned}")
        if body[-4:] != b"7777":
            raise SystemExit(f"{source}: does not end on 7777")
        out = JUNK + decoy + body
        # The decoy's stated end must not fall on a `7777`, or detection
        # would take it for the message.
        end = len(JUNK) + 12
        if out[end - 4 : end] == b"7777":
            raise SystemExit(f"{name}: the decoy ends on 7777")
        (OUT / name).write_bytes(out)
        digest = hashlib.sha256(out).hexdigest()
        print(f"{name}: {len(out)} bytes, message at byte {len(JUNK) + len(decoy)}, {digest}")


if __name__ == "__main__":
    main()

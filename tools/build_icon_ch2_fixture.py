#!/usr/bin/env python3
"""Cut the MeteoSwiss ICON-CH2 fixture from its horizontal constants (#2256).

MeteoSwiss publishes ICON-CH1-EPS and ICON-CH2-EPS on GRIB2 grid template
3.101, as DWD publishes ICON, and puts the grid's cell centers in the same
file as the other constants: CLAT (0/191/1) and CLON (0/191/2) beside the
terrain height and the land fraction. This script keeps four of the 17
messages of ``horizontal_constants_icon-ch2-eps.grib2``, unchanged and in
their order in the file:

- message 5, the terrain height (0/3/6), the field the test probes;
- message 8 (2/0/30), stored as one constant in zero bits a value;
- message 16, CLON;
- message 17, CLAT.

The bytes are MeteoSwiss's Open Government Data, CC BY 4.0,
"Source: MeteoSwiss" (provenance in
``crates/fieldglass/tests/fixtures/NOTICE.md``).

The file is an asset of the STAC collection
``ch.meteoschweiz.ogd-forecasting-icon-ch2``. Its download link is signed and
expires, so this script reads a copy you fetched, not a URL. Get the link from

    https://data.geo.admin.ch/api/stac/v1/collections/ch.meteoschweiz.ogd-forecasting-icon-ch2

(``assets["horizontal_constants_icon-ch2-eps.grib2"].href``), download it,
and run from the repo root::

    python3 tools/build_icon_ch2_fixture.py path/to/horizontal_constants_icon-ch2-eps.grib2

The pinned SHA-256 is the copy fetched on 2026-12-17. A later copy that
differs is refused; to move the fixture to it, change the digest and check
the test's oracle values again.
"""

from __future__ import annotations

import hashlib
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
OUT = HERE / "crates" / "fieldglass" / "tests" / "fixtures" / "icon_ch2_constants.grib2"

#: SHA-256 of the copy MeteoSwiss served on 2026-12-17 (9,087,007 bytes).
SOURCE_SHA256 = "dbca672db13c8253755281dc775fa48f2ada2ee228462de4acfd5356e7461d02"

#: The messages kept, numbered from 1 as eccodes' `grib_ls` counts them.
KEPT = (5, 8, 16, 17)


def messages(data: bytes) -> list[bytes]:
    """Each GRIB2 message of `data`, by the length its section 0 states."""
    out = []
    at = 0
    while at < len(data):
        if data[at : at + 4] != b"GRIB" or data[at + 7] != 2:
            raise SystemExit(f"no GRIB2 message at byte {at}")
        (length,) = struct.unpack(">Q", data[at + 8 : at + 16])
        message = data[at : at + length]
        if message[-4:] != b"7777":
            raise SystemExit(f"the message at byte {at} does not end in 7777")
        out.append(message)
        at += length
    return out


def main() -> int:
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    data = Path(sys.argv[1]).read_bytes()
    got = hashlib.sha256(data).hexdigest()
    if got != SOURCE_SHA256:
        raise SystemExit(f"SHA-256 {got} is not the pinned {SOURCE_SHA256}")
    found = messages(data)
    if len(found) != 17:
        raise SystemExit(f"{len(found)} messages, not 17")
    body = b"".join(found[k - 1] for k in KEPT)
    OUT.write_bytes(body)
    digest = hashlib.sha256(body).hexdigest()
    print(f"wrote {OUT.name} ({len(body)} bytes, sha256 {digest})")
    return 0


if __name__ == "__main__":
    sys.exit(main())

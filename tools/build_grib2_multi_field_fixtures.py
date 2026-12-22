#!/usr/bin/env python3
"""Build the GRIB2 multi-field message fixtures (#1840).

    python3 tools/build_grib2_multi_field_fixtures.py

WMO FM 92 GRIB edition 2, code form, Note 4, lets one message carry several
fields: the sequence of sections 2 to 7, 3 to 7 or 4 to 7 may repeat before the
end section, and a section that is not repeated stays in effect for the fields
after it. Section 6 can also say, with bit-map indicator 254 (Code Table 6.0),
that "a bit map previously defined in the same GRIB message applies". NCEP
writes this shape: in RAP `awp130pgrb` files the U and V winds at each level
are one message, listed by wgrib2 as `N.1` and `N.2`.

eccodes cannot write a multi-field message, so each field is first encoded as
a message of its own with the eccodes 2.48 wheel, and this script splices their
sections into one message by hand. The sections themselves are eccodes' bytes;
only the order, the §0 total length and one §6 indicator are written here.

Outputs, in `crates/fieldglass-grib2/tests/fixtures/`:

- `multi_field_repeat_4_7.grib2`: U and V on one grid, the second field a
  repeat of sections 4 to 7. The shape RAP ships.
- `multi_field_repeat_3_7.grib2`: three fields. The second repeats sections 3
  to 7 on a different grid, the third repeats sections 2 to 7, adding a local
  use section and going back to the first grid.
- `multi_field_bitmap_254.grib2`: three fields on one grid. The first defines
  a bitmap (indicator 0), the second reuses it (254), and the third has none
  (255), which must not inherit it.
- `multi_field_bitmap_254_after_none.grib2`: the first field defines a bitmap,
  the second has none (255), and the third reuses (254). Code Table 6.0's 254
  is "a bit map previously defined in the same GRIB message", and a 255 section
  defines none, so the bitmap that applies is the first field's. eccodes 2.34.1
  disagrees: it applies the last §6 it saw, the 255, unpacks the third field's
  nine values onto twelve points, and fails ("wrong size for values"). So this
  fixture's oracle is eccodes' decode of each field as the standalone message
  it was spliced from, whose §7 is byte-identical and whose bitmap is inline.

It also builds, in a scratch file it deletes, a message whose repeat stops
after its section 5, with the §0 length and the end section set so the
message is otherwise well formed, and prints what the pinned eccodes CLI makes
of it: it refuses it ("No final 7777 in message"). The reader's test builds the
same bytes from `multi_field_repeat_4_7.grib2` in code rather than committing
them, because every fixture in the directory is expected to scan.

and, for every fixture but the refused one, `<name>_expected.json`: the values
of each field as the pinned eccodes 2.34.1 CLI's `grib_get_data` prints them,
which reads a multi-field message one field at a time, as the reader does.

Run `tools/regenerate-eccodes-snapshots.py --edition 2` afterwards for the
metadata snapshots, then check that only the new snapshots changed. Requires:
the `eccodes` PyPI wheel, and `grib_get_data` on PATH.
"""

from __future__ import annotations

import json
import struct
import subprocess
from pathlib import Path

import eccodes
import numpy as np

FIXTURES = (
    Path(__file__).resolve().parent.parent
    / "crates"
    / "fieldglass-grib2"
    / "tests"
    / "fixtures"
)

# The value grib_get_data prints for a masked point, read back as `None`.
MISSING = "9999"

# Grid A, 4 x 3 at 1 degree, and grid B, 5 x 2 at 2 degrees somewhere else, so
# a field that inherits the wrong grid decodes the wrong number of values.
GRID_A = {"Ni": 4, "Nj": 3, "lat1": 50.0, "lon1": 10.0, "di": 1.0, "dj": 1.0}
GRID_B = {"Ni": 5, "Nj": 2, "lat1": 20.0, "lon1": 100.0, "di": 2.0, "dj": 2.0}


def encode(
    grid: dict,
    category: int,
    number: int,
    values: np.ndarray,
    *,
    level_pa: int = 92500,
    local_definition: bool = False,
) -> bytes:
    """One single-field message from the eccodes sample, packed simply."""
    h = eccodes.codes_grib_new_from_samples("regular_ll_pl_grib2")
    try:
        if local_definition:
            # ECMWF's local definition 1 (MARS labelling): a real §2 eccodes
            # can read back, rather than bytes of our own invention.
            eccodes.codes_set(h, "setLocalDefinition", 1)
            eccodes.codes_set(h, "localDefinitionNumber", 1)
        ni, nj = grid["Ni"], grid["Nj"]
        lat1, lon1 = grid["lat1"], grid["lon1"]
        settings = [
            ("Ni", ni),
            ("Nj", nj),
            ("latitudeOfFirstGridPointInDegrees", lat1),
            ("longitudeOfFirstGridPointInDegrees", lon1),
            ("latitudeOfLastGridPointInDegrees", lat1 - grid["dj"] * (nj - 1)),
            ("longitudeOfLastGridPointInDegrees", lon1 + grid["di"] * (ni - 1)),
            ("iDirectionIncrementInDegrees", grid["di"]),
            ("jDirectionIncrementInDegrees", grid["dj"]),
            ("discipline", 0),
            ("parameterCategory", category),
            ("parameterNumber", number),
            ("typeOfFirstFixedSurface", 100),
            ("scaleFactorOfFirstFixedSurface", 0),
            ("scaledValueOfFirstFixedSurface", level_pa),
            ("bitsPerValue", 16),
        ]
        for key, value in settings:
            eccodes.codes_set(h, key, value)
        if np.isnan(values).any():
            eccodes.codes_set(h, "bitmapPresent", 1)
            eccodes.codes_set(h, "missingValue", 9999.0)
            values = np.where(np.isnan(values), 9999.0, values)
        eccodes.codes_set_values(h, values)
        return eccodes.codes_get_message(h)
    finally:
        eccodes.codes_release(h)


def sections(message: bytes) -> dict[int, bytes]:
    """A single-field message's sections 1 to 7 by number."""
    assert message[:4] == b"GRIB" and message[7] == 2
    out: dict[int, bytes] = {}
    pos = 16
    while message[pos : pos + 4] != b"7777":
        length = struct.unpack(">I", message[pos : pos + 4])[0]
        out[message[pos + 4]] = message[pos : pos + length]
        pos += length
    return out


def splice(head: bytes, parts: list[bytes]) -> bytes:
    """`head`'s §0 with its total length set, then `parts`, then `7777`."""
    body = b"".join(parts)
    total = 16 + len(body) + 4
    return head[:8] + struct.pack(">Q", total) + body + b"7777"


def reuse_bitmap(section6: bytes) -> bytes:
    """A §6 saying a bitmap defined earlier in the message applies (254)."""
    assert section6[4] == 6
    return struct.pack(">IBB", 6, 6, 254)


def fields_of(path: Path) -> list[list[float | None]]:
    """Every field's values, as the pinned CLI's `grib_get_data` prints them."""
    out = subprocess.run(
        ["grib_get_data", "-m", MISSING, str(path)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    ).stdout
    fields: list[list[float | None]] = []
    for line in out.splitlines():
        if line.strip().startswith("Latitude"):
            fields.append([])
            continue
        cols = line.split()
        if len(cols) == 3:
            fields[-1].append(None if cols[2] == MISSING else float(cols[2]))
    return fields


def write(
    name: str, message: bytes, note: str, oracle_from: list[bytes] | None = None
) -> None:
    """Write the fixture and its oracle: eccodes' decode of the fixture, or of
    each message in `oracle_from` when eccodes cannot decode the fixture."""
    path = FIXTURES / name
    path.write_bytes(message)
    print(f"wrote {path.name} ({len(message)} bytes)")
    if oracle_from is None:
        fields = fields_of(path)
    else:
        fields = []
        scratch = path.with_suffix(".standalone.tmp")
        try:
            for standalone in oracle_from:
                scratch.write_bytes(standalone)
                fields.extend(fields_of(scratch))
        finally:
            scratch.unlink(missing_ok=True)
    version = subprocess.run(
        ["grib_get_data", "-V"], capture_output=True, text=True, encoding="utf-8"
    ).stdout.strip()
    oracle = {
        "_comment": note,
        "eccodesOracle": version,
        "eccodesEncoder": f"ecCodes Version {eccodes.codes_get_api_version()}",
        "fields": fields,
    }
    expected = FIXTURES / name.replace(".grib2", "_expected.json")
    expected.write_text(json.dumps(oracle, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {expected.name} ({len(oracle['fields'])} fields)")


def main() -> int:
    n_a = GRID_A["Ni"] * GRID_A["Nj"]
    n_b = GRID_B["Ni"] * GRID_B["Nj"]

    # Repeated 4-7: U then V at 925 hPa, as RAP writes them.
    u = sections(encode(GRID_A, 2, 2, np.arange(1.0, n_a + 1.0) * 0.5))
    v = sections(encode(GRID_A, 2, 3, -np.arange(1.0, n_a + 1.0)))
    head = encode(GRID_A, 2, 2, np.zeros(n_a))
    write(
        "multi_field_repeat_4_7.grib2",
        splice(head, [u[1], u[3], u[4], u[5], u[6], u[7], v[4], v[5], v[6], v[7]]),
        "U then V of one message, the second repeating sections 4 to 7. "
        "Regenerate with tools/build_grib2_multi_field_fixtures.py.",
    )

    # Repeated 3-7 with a grid change, then 2-7 back on the first grid.
    t = sections(encode(GRID_A, 0, 0, 250.0 + np.arange(n_a)))
    rh = sections(encode(GRID_B, 1, 1, 10.0 * np.arange(1.0, n_b + 1.0)))
    z = sections(
        encode(GRID_A, 3, 5, 700.0 + np.arange(n_a), local_definition=True)
    )
    write(
        "multi_field_repeat_3_7.grib2",
        splice(
            head,
            [t[1], t[3], t[4], t[5], t[6], t[7]]
            + [rh[3], rh[4], rh[5], rh[6], rh[7]]
            + [z[2], z[3], z[4], z[5], z[6], z[7]],
        ),
        "TMP on a 4x3 grid; RH repeating sections 3 to 7 on a 5x2 grid; HGT "
        "repeating sections 2 to 7 (with ECMWF local definition 1) on the 4x3 "
        "grid again. Regenerate with tools/build_grib2_multi_field_fixtures.py.",
    )

    # Bitmap reuse. One mask, three points missing, shared by every field that
    # has a bitmap.
    mask = np.zeros(n_a, dtype=bool)
    mask[[1, 6, 11]] = True
    masked = lambda base: np.where(mask, np.nan, base)  # noqa: E731
    m1 = encode(GRID_A, 2, 2, masked(np.arange(1.0, n_a + 1.0)))
    m2 = encode(GRID_A, 2, 3, masked(100.0 + np.arange(n_a)))
    m3 = encode(GRID_A, 0, 0, 280.0 + np.arange(n_a))
    m4 = encode(GRID_A, 1, 1, masked(50.0 + np.arange(n_a)))
    b1, b2, b3, b4 = (sections(m) for m in (m1, m2, m3, m4))
    write(
        "multi_field_bitmap_254.grib2",
        splice(
            head,
            [b1[1], b1[3], b1[4], b1[5], b1[6], b1[7]]
            + [b2[4], b2[5], reuse_bitmap(b2[6]), b2[7]]
            + [b3[4], b3[5], b3[6], b3[7]],
        ),
        "Three fields on one grid: a bitmap (indicator 0), a reuse of it (254), "
        "and no bitmap (255). Regenerate with "
        "tools/build_grib2_multi_field_fixtures.py.",
    )
    write(
        "multi_field_bitmap_254_after_none.grib2",
        splice(
            head,
            [b1[1], b1[3], b1[4], b1[5], b1[6], b1[7]]
            + [b3[4], b3[5], b3[6], b3[7]]
            + [b4[4], b4[5], reuse_bitmap(b4[6]), b4[7]],
        ),
        "A bitmap (indicator 0), no bitmap (255), then a reuse (254), which per "
        "Code Table 6.0 is the first field's bitmap. eccodes 2.34.1 applies the "
        "255 instead and fails, so each field's values are eccodes' decode of "
        "the standalone message it was spliced from (same section 7, same mask "
        "inline). Regenerate with tools/build_grib2_multi_field_fixtures.py.",
        oracle_from=[m1, m3, m4],
    )

    # A repeat cut short after its section 5, which eccodes refuses too.
    truncated = FIXTURES / "multi_field_truncated.tmp"
    try:
        truncated.write_bytes(
            splice(head, [u[1], u[3], u[4], u[5], u[6], u[7], v[4], v[5]])
        )
        refused = subprocess.run(
            ["grib_get_data", str(truncated)],
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
    finally:
        truncated.unlink(missing_ok=True)
    print(f"grib_get_data on a repeat cut after section 5: exit {refused.returncode}")
    print(refused.stderr.strip())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

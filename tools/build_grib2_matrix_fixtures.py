#!/usr/bin/env python3
"""Build the GRIB2 matrix-of-values (DRT 5.1, `grid_simple_matrix`) decode fixtures.

Template 5.1 is experimental and eccodes only handles the
`matrixBitmapsPresent = 0` case: one simple-packed value per grid point, with
`NR`/`NC` and the coordinate arrays as descriptive metadata (the true per-point
matrix, `matrixBitmapsPresent = 1`, makes eccodes' accessor assert out and has
no oracle). These fixtures pin that flat, oracle-verifiable case: the §7 values
decode exactly like template 5.0.

Two files come out of one encode (#2611):

- `matrix_simple_eccodes_layout.grib2` is the eccodes Python wheel's output as
  written. eccodes' `template.5.1.def` leaves out octet 21, the type of original
  field values, which WMO's template 5.1 has ("octets 12-21: same as data
  representation template 5.0"), so every later field sits one octet early and
  §5 is one octet short. It is kept as the known divergence.
- `matrix_simple_regular_latlon.grib2` is the same message laid out as WMO
  defines it: octet 21 (type of original field values, 0 = floating point) is
  inserted and the §5 and §0 lengths grow by one. Nothing else changes.

Both carry the same §7, so they decode to the same values. The value oracle is
the pinned CLI 2.34.1 `grib_get_data` on the eccodes-layout file, the layout
eccodes reads correctly. Provenance in tests/fixtures/NOTICE.md.

Regenerate:  python3 tools/build_grib2_matrix_fixtures.py
Needs:       eccodes + numpy in this Python; grib_get_data on PATH (2.34.1).
"""

from __future__ import annotations

import pathlib
import struct
import sys

import numpy as np

from eccodes_oracle import grib_get_data_rows

try:
    import eccodes as ec
except ImportError:  # pragma: no cover
    sys.exit("eccodes Python module not found (pip install eccodes numpy).")

FIXTURES = pathlib.Path(__file__).resolve().parent.parent / (
    "crates/fieldglass-grib2/tests/fixtures"
)
SAMPLE = pathlib.Path.home() / (
    "Code/research/wx_sci/wxcode-rs/eccodes/samples/GRIB2.tmpl"
)

#: Index of section octet 21 from the start of §5 (octets count from 1).
OCTET_21 = 20


def section_5(msg: bytes) -> tuple[int, int]:
    """Start and length of the message's §5."""
    off = 16  # after the 16-byte §0 Indicator Section
    while msg[off:off + 4] != b"7777":
        length = struct.unpack(">I", msg[off:off + 4])[0]
        if msg[off + 4] == 5:
            return off, length
        off += length
    raise SystemExit("no §5 in the message")


def to_wmo_layout(msg: bytes, original_field_type: int = 0) -> bytes:
    """Insert WMO's octet 21 (type of original field values) into an
    eccodes-written template 5.1 §5, and grow the §5 and §0 lengths by one."""
    s5, l5 = section_5(msg)
    assert struct.unpack(">H", msg[s5 + 9:s5 + 11])[0] == 1, "template 5.1"
    nc1, nc2 = msg[s5 + 30], msg[s5 + 32]  # eccodes' octets 31 and 33
    assert l5 == 35 + 4 * (nc1 + nc2), f"eccodes' 5.1 length, got {l5}"
    out = bytearray(msg[:s5 + OCTET_21])
    out.append(original_field_type)
    out += msg[s5 + OCTET_21:]
    struct.pack_into(">I", out, s5, l5 + 1)
    struct.pack_into(">Q", out, 8, len(out))
    return bytes(out)


def main() -> None:
    if not SAMPLE.exists():
        sys.exit(f"eccodes sample not found: {SAMPLE}")
    with open(SAMPLE, "rb") as f:
        h = ec.codes_grib_new_from_file(f)
    ndp = ec.codes_get(h, "numberOfDataPoints")
    ec.codes_set(h, "packingType", "grid_simple_matrix")
    # NR/NC are descriptive metadata for the flat (matrixBitmapsPresent=0) case;
    # set them to a genuine 2x3 to exercise the parser.
    ec.codes_set(h, "NR", 2)
    ec.codes_set(h, "NC", 3)
    ec.codes_set(h, "bitsPerValue", 12)
    vals = (np.arange(ndp, dtype=float) % 23) * 0.5 - 3.0
    ec.codes_set_values(h, vals)
    eccodes_bytes = ec.codes_get_message(h)
    meta = {
        k: ec.codes_get(h, k)
        for k in ("dataRepresentationTemplateNumber", "NR", "NC",
                  "matrixBitmapsPresent", "numberOfCodedValues",
                  "numberOfValues", "bitsPerValue", "section5Length")
    }
    ec.codes_release(h)

    eccodes_path = FIXTURES / "matrix_simple_eccodes_layout.grib2"
    eccodes_path.write_bytes(eccodes_bytes)
    wmo_path = FIXTURES / "matrix_simple_regular_latlon.grib2"
    wmo_path.write_bytes(to_wmo_layout(eccodes_bytes))

    # Value oracle from the pinned CLI on the layout it reads (grib_get_data
    # prints lat/lon/value rows; take the trailing value column).
    values = [line.split()[-1] for line in grib_get_data_rows(eccodes_path)]
    (FIXTURES / "matrix_simple_regular_latlon.eccodes.ref.txt").write_text(
        "\n".join(values) + "\n"
    , encoding="utf-8")
    print(f"wrote {eccodes_path.name} and {wmo_path.name}: {meta}")
    print(f"oracle values: {len(values)} (numberOfDataPoints={ndp})")
    assert len(values) == ndp, f"oracle {len(values)} != numberOfDataPoints {ndp}"
    print("done")


if __name__ == "__main__":
    main()

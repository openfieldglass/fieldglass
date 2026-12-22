#!/usr/bin/env python3
"""Build the small ICON-D2 coordinate files `attach_grid` refuses (#2083).

The conformance suite pins every refusal of `Session::attach_grid` in all three
hosts, and a case names its attached files, so each refusal needs a committed
file. The real CLAT and CLON (#1985) are 586 kB each; these are a few hundred
bytes, because each refusal is decided from a message's header before any
value is decoded.

Each message is the real CLAT or CLON with §0 to §4 kept as DWD wrote them,
one header field changed where the case needs it, and §5 to §7 replaced by
simple packing (template 5.0) at zero bits a value with no bitmap: one
constant for all 542,040 points. The last is the exception: it stores one
bit a value, all zero, so it is no constant packing and is decoded, and then
refused only because the session already holds other values for the CLAT (a
constant one would be refused `decode` before that).

| File | Messages | Refused as |
| --- | --- | --- |
| `icon_d2_clat_other_grid.grib2` | CLAT, last byte of `uuidOfHGrid` flipped | `invalid_option`: matches no field |
| `icon_d2_clat_twice.grib2` | CLAT, twice | `invalid_option`: one half twice |
| `icon_d2_coordinates_constant.grib2` | CLAT and CLON | `decode`: one place for every point |
| `icon_d2_clat_other_values.grib2` | CLAT, 10° N at one bit a value | `invalid_option`: after the real CLAT, other values for it (#1987) |

The bytes kept are DWD's, CC BY 4.0, "Source: Deutscher Wetterdienst";
provenance in ``crates/fieldglass/tests/fixtures/NOTICE.md``.

Run from the repo root::

    python3 tools/build_icon_attach_refusal_fixtures.py
"""

from __future__ import annotations

import hashlib
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
SOURCE = HERE / "crates" / "fieldglass-grib2" / "tests" / "fixtures"
OUT = HERE / "crates" / "fieldglass" / "tests" / "fixtures"

#: The real files these are cut from, pinned as `build_grib2_icon_d2_fixtures.py` pins them.
CLAT = ("icon_d2_clat.grib2", "a7e17bc1f8ca17b4900711ee1113e6a18acc36cf6e4e912d305731c3c7b5207c")
CLON = ("icon_d2_clon.grib2", "2768ea5003690f5105497a392ee4366b808ed8c5d7a0cb74c980cc995c79a86c")

#: §3.101 octets 20-35: `uuidOfHGrid`.
UUID_AT = 19


def read_pinned(name: str, digest: str) -> bytes:
    body = (SOURCE / name).read_bytes()
    got = hashlib.sha256(body).hexdigest()
    if got != digest:
        raise SystemExit(f"{name}: SHA-256 {got} is not the pinned {digest}")
    return body


def sections(message: bytes) -> dict[int, bytes]:
    """The sections of a one-message GRIB2 file, by number."""
    if message[:4] != b"GRIB" or message[7] != 2:
        raise SystemExit("not a GRIB2 message")
    out: dict[int, bytes] = {}
    at = 16
    while message[at : at + 4] != b"7777":
        (length,) = struct.unpack(">I", message[at : at + 4])
        number = message[at + 4]
        if number in out:
            raise SystemExit(f"section {number} twice: not one message")
        out[number] = message[at : at + length]
        at += length
    if at + 4 != len(message):
        raise SystemExit("bytes past the first message")
    return out


def constant(source: bytes, *, flip_uuid: bool = False) -> bytes:
    """`source` with §5 to §7 replaced by one zero-bit constant."""
    parts = sections(source)
    s3 = bytearray(parts[3])
    if struct.unpack(">H", s3[12:14])[0] != 101:
        raise SystemExit("not grid template 3.101")
    if flip_uuid:
        s3[UUID_AT + 15] ^= 0xFF
    (points,) = struct.unpack(">I", s3[6:10])
    # Template 5.0: points, template 0, reference 0.0, E = D = 0, 0 bits,
    # original values floating point.
    s5 = struct.pack(">IBIHfhhBB", 21, 5, points, 0, 0.0, 0, 0, 0, 0)
    s6 = struct.pack(">IBB", 6, 6, 255)
    s7 = struct.pack(">IB", 5, 7)
    body = parts[1] + parts[2] + bytes(s3) + parts[4] + s5 + s6 + s7 + b"7777"
    total = 16 + len(body)
    return source[:8] + struct.pack(">Q", total) + body


def one_bit(source: bytes, reference: float) -> bytes:
    """`source` with §5 to §7 replaced by simple packing at one bit a value,
    every bit zero: `reference` at every point, stored as one bit each."""
    parts = sections(source)
    s3 = parts[3]
    if struct.unpack(">H", s3[12:14])[0] != 101:
        raise SystemExit("not grid template 3.101")
    (points,) = struct.unpack(">I", s3[6:10])
    s5 = struct.pack(">IBIHfhhBB", 21, 5, points, 0, reference, 0, 0, 1, 0)
    s6 = struct.pack(">IBB", 6, 6, 255)
    data = bytes((points + 7) // 8)
    s7 = struct.pack(">IB", 5 + len(data), 7) + data
    body = parts[1] + parts[2] + s3 + parts[4] + s5 + s6 + s7 + b"7777"
    total = 16 + len(body)
    return source[:8] + struct.pack(">Q", total) + body


def write(name: str, body: bytes) -> None:
    (OUT / name).write_bytes(body)
    print(f"wrote {name} ({len(body)} bytes, sha256 {hashlib.sha256(body).hexdigest()})")


def main() -> int:
    if not SOURCE.is_dir() or not OUT.is_dir():
        raise SystemExit("run from the repo root")
    clat = read_pinned(*CLAT)
    clon = read_pinned(*CLON)
    write("icon_d2_clat_other_grid.grib2", constant(clat, flip_uuid=True))
    write("icon_d2_clat_twice.grib2", constant(clat) * 2)
    write("icon_d2_coordinates_constant.grib2", constant(clat) + constant(clon))
    write("icon_d2_clat_other_values.grib2", one_bit(clat, 10.0))
    return 0


if __name__ == "__main__":
    sys.exit(main())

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
| `icon_d2_coordinates_constant.grib2` | CLAT and CLON | `decode`: one place for every point |
| `icon_d2_clat_other_values.grib2` | CLAT, 10° N at one bit a value | `invalid_option`: after the real CLAT, other values for it (#1987) |

Three more are the synthetic grid's CLAT and CLON
(``icon_synthetic_clat_clon.grib2``, 400 cells, from
``build_icon_grid_netcdf_fixtures.py``) with one or two octets changed, for
the cases where a file holds a half more than once or a point set no field is
on (#2257, #2282). Each is decoded, so it needs real positions, and 400 cells
keep it small:

| File | Messages | Read as |
| --- | --- | --- |
| `icon_synthetic_two_members.grib2` | CLAT and CLON as ensemble members 1 and 39 (template 4.1), the values unchanged | one CLAT and one CLON: places the grid |
| `icon_synthetic_clat_twice_other_values.grib2` | CLAT, then CLAT with its reference value raised by 1° | `invalid_option`: one half twice with other values |
| `icon_synthetic_two_point_sets.grib2` | CLAT and CLON, then both on reference 3 | the reference-1 pair attaches; the reference-3 pair is skipped |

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

#: The synthetic grid's CLAT and CLON, as ``build_icon_grid_netcdf_fixtures.py`` wrote them.
SYNTHETIC = ("icon_synthetic_clat_clon.grib2", "85d3a42b42ab224dba52b6fb5591a896cdc4718ad3a69f83df5bc2deacd6a879")

#: §3.101 octets 20-35: `uuidOfHGrid`.
UUID_AT = 19

#: §3.101 octet 19: `numberOfGridInReference`.
REFERENCE_AT = 18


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


def split(body: bytes) -> list[bytes]:
    """The messages of a GRIB2 file, each whole."""
    out = []
    at = 0
    while at < len(body):
        (total,) = struct.unpack(">Q", body[at + 8 : at + 16])
        out.append(body[at : at + total])
        at += total
    return out


def rebuilt(source: bytes, parts: dict[int, bytes]) -> bytes:
    """`source`'s §0 with `parts`, its sections, in order, and the total
    length set to theirs."""
    body = b"".join(parts[n] for n in sorted(parts)) + b"7777"
    return source[:8] + struct.pack(">Q", 16 + len(body)) + body


def as_member(source: bytes, member: int) -> bytes:
    """`source`, on product template 4.0, as ensemble member `member`:
    template 4.1, which is 4.0 and three octets more, the type of ensemble
    forecast (code table 4.6, 3: positively perturbed), the perturbation
    number and the number of members, 40. ICON-EPS's CLATs of two members
    differ in that octet alone (#2257)."""
    parts = sections(source)
    s4 = bytearray(parts[4])
    if struct.unpack(">H", s4[7:9])[0] != 0:
        raise SystemExit("not product template 4.0")
    s4[7:9] = struct.pack(">H", 1)
    s4 += bytes([3, member, 40])
    s4[0:4] = struct.pack(">I", len(s4))
    parts[4] = bytes(s4)
    return rebuilt(source, parts)


def on_reference(source: bytes, reference: int) -> bytes:
    """`source` on its grid's point set `reference`."""
    parts = sections(source)
    s3 = bytearray(parts[3])
    if struct.unpack(">H", s3[12:14])[0] != 101:
        raise SystemExit("not grid template 3.101")
    s3[REFERENCE_AT] = reference
    parts[3] = bytes(s3)
    return rebuilt(source, parts)


def raised(source: bytes, by: float) -> bytes:
    """`source` with every value `by` more: its §5 reference value raised."""
    parts = sections(source)
    s5 = bytearray(parts[5])
    if struct.unpack(">H", s5[9:11])[0] != 0:
        raise SystemExit("not data template 5.0")
    (reference,) = struct.unpack(">f", s5[11:15])
    s5[11:15] = struct.pack(">f", reference + by)
    parts[5] = bytes(s5)
    return rebuilt(source, parts)


def write(name: str, body: bytes) -> None:
    (OUT / name).write_bytes(body)
    print(f"wrote {name} ({len(body)} bytes, sha256 {hashlib.sha256(body).hexdigest()})")


def main() -> int:
    if not SOURCE.is_dir() or not OUT.is_dir():
        raise SystemExit("run from the repo root")
    clat = read_pinned(*CLAT)
    clon = read_pinned(*CLON)
    write("icon_d2_clat_other_grid.grib2", constant(clat, flip_uuid=True))
    write("icon_d2_coordinates_constant.grib2", constant(clat) + constant(clon))
    write("icon_d2_clat_other_values.grib2", one_bit(clat, 10.0))
    synthetic = (OUT / SYNTHETIC[0]).read_bytes()
    if hashlib.sha256(synthetic).hexdigest() != SYNTHETIC[1]:
        raise SystemExit(f"{SYNTHETIC[0]} is not the pinned file")
    lat, lon = split(synthetic)
    write(
        "icon_synthetic_two_members.grib2",
        as_member(lat, 1) + as_member(lon, 1) + as_member(lat, 39) + as_member(lon, 39),
    )
    write("icon_synthetic_clat_twice_other_values.grib2", lat + raised(lat, 1.0))
    write(
        "icon_synthetic_two_point_sets.grib2",
        lat + lon + on_reference(lat, 3) + on_reference(lon, 3),
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())

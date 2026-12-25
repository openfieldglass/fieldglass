#!/usr/bin/env python3
"""Build the multi-message wind fixtures the conformance suite pairs (#1205, #1140).

`vector_pairing` asks whether two messages of one file are the u and v
components of a vector, and every committed GRIB fixture holds one message and
none of them is a wind component. So each fixture here is a committed message
repeated with its parameter octets rewritten, concatenated into one file, as
`crates/fieldglass/tests/vector_pairing.rs` builds its pairs in memory. The
suite needs them on disk because its cases name a fixture file.

Message order, shared by both files so the cases read alike:

    0  u component
    1  v component
    2  wind speed
    3  the message as committed (a pressure for GRIB2, 2t for GRIB1)

Only the parameter octets change: the grid and the packed values are the
source message's, which is all `vector_pairing` never reads.

`uv_mismatch.grib2` and `uv_mismatch.grib1` are for `vector_mismatch`
(#1140), which asks whether the u and v are at one level and one time. Each
is a u and several v, the same committed message with its parameter, level
and time octets rewritten:

    0  u at 10 m
    1  v at 10 m, the same time
    2  v at 850 hPa
    3  v at 10 m, 6 hours later
    4  v at 850 hPa, 6 hours later
    5  (GRIB2) v at 10 m stated as 100 with scale factor 1;
       (GRIB1) v on the ground (level type 1), value octets 0
    6  (GRIB2) v at the same valid time from a run 6 hours later;
       (GRIB1) v on the ground, value octets 5, which mean nothing there
    7  (GRIB1) v with its level type coded missing (255)

and, in `uv_mismatch.grib2` only, pairs for how a level is compared:

    7  u at 0.3 m, stated as 3 with scale factor 1
    8  v at 0.3 m, stated as 30 with scale factor 2
    9  v on the ground (type 1, a surface that names a place)
    10 v with its first surface coded missing (255)
    11 v at a height above ground whose scale factor and value are missing
    12 u in the layer from 10 m down to the ground, ground value 5
    13 v in the same layer, ground value 9

`uv_members.grib2` is for the ensemble member: the committed template 4.1
member, as u and v, with its perturbation number (§4 octet 36) rewritten:

    0  u, member 1
    1  v, member 1
    2  v, member 7

`uv_members.grib1` is the same for GRIB1, which writes the member in a
center's PDS extension (#1793). Messages 0 to 2 are the ECMWF local
definition 1 member of `ensemble_member_ecmwf.grib1` (pf, number 7 of 50),
with its perturbation number (PDS octet 50) rewritten; 3 and 4 are NCEP
ensemble members of `ensemble_member_ncep.grib1`, p1 and p5 (type 3,
identification number 1 and 5, PDS octets 42-43), as table 2's UGRD and VGRD:

    0  u, ECMWF member 1
    1  v, ECMWF member 1
    2  v, ECMWF member 7
    3  u, NCEP member 1 (p1)
    4  v, NCEP member 5 (p5)

`uv_derived.grib2` is for a derived forecast (#1794), the product of a whole
ensemble that templates 4.2 and 4.12 carry (Code Table 4.7, §4 octet 35),
against a member and against another derived forecast. The 4.2 messages are
the committed template 4.1 member rewritten as 4.2, its ensemble type and
perturbation number (octets 35-36) replaced by one derived-forecast octet and
its count of members kept; the 4.12 message is the committed one. All are on
the source's grid at its reference time:

    0  u, the unweighted mean of all members (4.2, code 0)
    1  v, the unweighted mean of all members (4.2, code 0)
    2  v, member 7 (4.1)
    3  v, the spread of all members (4.2, code 4)
    4  v, its derived forecast coded missing (4.2, code 255)
    5  v, the unweighted mean over 0-6h (4.12, code 0, as committed)
    6  u, member 1 (4.1)

`uv_frames.grib2` is for the arrows operation (#2201), which reads the frame
each message states its components in (Flag Table 3.3 bit 5, `0x08` in §3
template 3.30 octet 47) and refuses a u on another grid than the map's. The
source is the Lambert message `eta_lambert_msg0.grib2`, which states
grid-relative components:

    0  u, grid-relative (as committed)
    1  v, grid-relative (as committed)
    2  v, earth-relative (the bit cleared)
    3  `regular_latlon_surface.grib2` as committed, on another grid

`uv_lambert.nc` is the same for CF variables: a classic NetCDF file on a CF
Lambert conformal grid, 3 x 4 cells of 1000 km, with one wind given twice,
as `x_wind` / `y_wind` (`gx`, `gy`) along the grid's axes and as
`eastward_wind` / `northward_wind` (`ue`, `vn`), and `far`, a 2 x 2 variable
on axes of its own. `gx` and `ue` are 10 everywhere, `gy` and `vn` 0.
`ut` and `vt` are `eastward_wind` / `northward_wind` at two time steps on
the same grid: 10 and 0 at the first, 20 and 5 at the second, so a slice
that reads the wrong step is seen. `up` and `vp` are `eastward_wind` /
`northward_wind` of 1 on a latitude and longitude grid whose rows are 90, 0
and -90, so two of its three rows are poles.

`uv_steps.grib2` is for the pair the extension's Vectors row starts on
(#2251): a GFS-shaped file of two forecast steps, +0h and +24h, in the order
NCEP writes them (each step's planetary-boundary-layer winds before its 2 m
fields, its window statistics, and its 10 m winds). Messages 8 to 12 are
statistics over 18-24h, template 4.8 built from the source's 4.0: the
overall interval ends at +24h and the one time range runs 6 hours from +18h.

    0  UGRD in the planetary boundary layer (220), +0h
    1  VGRD in the planetary boundary layer, +0h
    2  TMP at 2 m, +0h
    3  UGRD at 10 m, +0h
    4  VGRD at 10 m, +0h
    5  UGRD in the planetary boundary layer, +24h
    6  VGRD in the planetary boundary layer, +24h
    7  TMP at 2 m, +24h
    8  TMAX at 2 m, the 18-24h maximum
    9  UFLX (momentum flux, u component) at the surface, the 18-24h average
    10 VFLX at the surface, the 18-24h average
    11 TMP at the low cloud top level (213), the 18-24h average
    12 PRATE at the surface, the 18-24h average
    13 UGRD at 10 m, +24h
    14 VGRD at 10 m, +24h

`pressure_levels.nc` is not about winds, but is written here for the classic
NetCDF writer: air temperature on three pressure levels stated in `Pa`, for
the `pressure_pa` cases (#2440).

Usage:  python3 tools/build_conformance_uv_fixtures.py
Needs:  nothing beyond the standard library.
"""

from __future__ import annotations

import datetime
import pathlib
import struct

ROOT = pathlib.Path(__file__).resolve().parent.parent
GFS = ROOT / "crates/fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2"
ECMWF = ROOT / "crates/fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1"
MEMBER = ROOT / "crates/fieldglass-grib2/tests/fixtures/ensemble_member_4_1.grib2"
DERIVED = ROOT / "crates/fieldglass-grib2/tests/fixtures/derived_max_4_12.grib2"
ECMWF_MEMBERS = ROOT / "crates/fieldglass-grib1/tests/fixtures/ensemble_member_ecmwf.grib1"
NCEP_MEMBERS = ROOT / "crates/fieldglass-grib1/tests/fixtures/ensemble_member_ncep.grib1"

ETA = ROOT / "crates/fieldglass-grib2/tests/fixtures/eta_lambert_msg0.grib2"
LATLON = ROOT / "crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2"

# A missing surface: the type, scale factor and value octets all ones.
MISSING = (255, None, None)
OUT = ROOT / "crates/fieldglass/tests/fixtures"


def grib2_section(msg: bytes, number: int) -> int:
    """The offset of a GRIB2 message's section `number`."""
    at = 16
    while msg[at : at + 4] != b"7777":
        if msg[at + 4] == number:
            return at
        at += int.from_bytes(msg[at : at + 4], "big")
    raise SystemExit(f"no section {number}")


def grib2_as(source: bytes, category: int, number: int) -> bytes:
    """`source` as discipline-0 parameter `category`-`number` (§4 octets 10, 11)."""
    assert source[6] == 0, "discipline 0"
    msg = bytearray(source)
    s4 = grib2_section(msg, 4)
    msg[s4 + 9] = category
    msg[s4 + 10] = number
    return bytes(msg)


def grib1_as(source: bytes, parameter: int) -> bytes:
    """`source` with its PDS parameter (octet 9 of the PDS) rewritten."""
    msg = bytearray(source)
    msg[8 + 8] = parameter
    return bytes(msg)


def write_surface(msg: bytearray, at: int, surface: tuple[int, int | None, int | None]) -> None:
    """Write a fixed surface (type, scale factor, scaled value; `None` for
    coded missing, all ones) at `at`."""
    kind, scale, value = surface
    msg[at] = kind
    msg[at + 1] = 0xFF if scale is None else scale
    msg[at + 2 : at + 6] = (0xFFFFFFFF if value is None else value).to_bytes(4, "big")


def grib2_at(
    source: bytes,
    number: int,
    surface: tuple[int, int | None, int | None],
    forecast_hours: int,
    reference_hour: int | None = None,
    second: tuple[int, int | None, int | None] = MISSING,
) -> bytes:
    """`source` as discipline-0 category-2 parameter `number`, at `surface`
    (type, scale factor, scaled value: §4 octets 23-28), the layer's bottom
    `second` (octets 29-34, missing for a single level) and `forecast_hours`
    (§4 octets 19-22, in the source's unit, which is hours). `reference_hour`
    rewrites the hour of the reference time (§1 octet 17)."""
    msg = bytearray(grib2_as(source, 2, number))
    s4 = grib2_section(msg, 4)
    assert int.from_bytes(msg[s4 + 7 : s4 + 9], "big") == 0, "template 4.0"
    assert msg[s4 + 17] == 1, "forecast time in hours"
    msg[s4 + 18 : s4 + 22] = forecast_hours.to_bytes(4, "big")
    write_surface(msg, s4 + 22, surface)
    write_surface(msg, s4 + 28, second)
    if reference_hour is not None:
        s1 = grib2_section(msg, 1)
        msg[s1 + 16] = reference_hour
    return bytes(msg)


def grib2_param_at(
    source: bytes,
    category: int,
    number: int,
    surface: tuple[int, int | None, int | None],
    forecast_hours: int,
) -> bytes:
    """`source` as discipline-0 parameter `category`-`number`, at `surface`
    and `forecast_hours`, as `grib2_at` writes them."""
    msg = bytearray(grib2_as(source, category, number))
    s4 = grib2_section(msg, 4)
    assert int.from_bytes(msg[s4 + 7 : s4 + 9], "big") == 0, "template 4.0"
    assert msg[s4 + 17] == 1, "forecast time in hours"
    msg[s4 + 18 : s4 + 22] = forecast_hours.to_bytes(4, "big")
    write_surface(msg, s4 + 22, surface)
    write_surface(msg, s4 + 28, MISSING)
    return bytes(msg)


def grib2_window(source: bytes, start: int, hours: int, process: int) -> bytes:
    """The template 4.0 `source` rewritten as template 4.8, a statistic
    (`process`, Code Table 4.10: 0 the average, 2 the maximum) over the
    `hours` from `start` hours after its reference time. §4 gains the
    overall interval's end (octets 35-41), one time range (42), none missing
    (43-46) and the range (47-58): successive times with the same start
    (Code Table 4.11, 2), `hours` long in hours, no increment."""
    msg = bytearray(source)
    s4 = grib2_section(msg, 4)
    length = int.from_bytes(msg[s4 : s4 + 4], "big")
    assert length == 34 and int.from_bytes(msg[s4 + 7 : s4 + 9], "big") == 0, "template 4.0"
    assert msg[s4 + 17] == 1, "forecast time in hours"
    head = bytearray(msg[s4 : s4 + 34])
    head[0:4] = (58).to_bytes(4, "big")
    head[7:9] = (8).to_bytes(2, "big")
    head[18:22] = start.to_bytes(4, "big")
    s1 = grib2_section(msg, 1)
    reference = datetime.datetime(
        int.from_bytes(msg[s1 + 12 : s1 + 14], "big"), *msg[s1 + 14 : s1 + 19]
    )
    end = reference + datetime.timedelta(hours=start + hours)
    tail = (
        end.year.to_bytes(2, "big")
        + bytes([end.month, end.day, end.hour, end.minute, end.second, 1])
        + (0).to_bytes(4, "big")
        + bytes([process, 2, 1])
        + hours.to_bytes(4, "big")
        + bytes([1])
        + (0).to_bytes(4, "big")
    )
    out = bytearray(msg[:s4] + head + tail + msg[s4 + length :])
    out[8:16] = len(out).to_bytes(8, "big")
    return bytes(out)


def grib1_at(source: bytes, parameter: int, level: tuple[int, int], p1: int) -> bytes:
    """`source` as `parameter`, at `level` (level type and 16-bit value: PDS
    octets 10-12) and `p1` (PDS octet 19, in the source's unit, which is
    hours)."""
    msg = bytearray(grib1_as(source, parameter))
    assert msg[8 + 17] == 1 and msg[8 + 20] == 0, "hours, time range 0"
    kind, value = level
    msg[8 + 9] = kind
    msg[8 + 10 : 8 + 12] = value.to_bytes(2, "big")
    msg[8 + 18] = p1
    return bytes(msg)


def grib1_messages(file: bytes) -> list[bytes]:
    """The messages of a GRIB1 file, by each one's total length (IS octets 5-7)."""
    out, at = [], 0
    while at < len(file):
        assert file[at : at + 4] == b"GRIB" and file[at + 7] == 1, "GRIB1"
        length = int.from_bytes(file[at + 4 : at + 7], "big")
        out.append(file[at : at + length])
        at += length
    return out


def grib1_member(source: bytes, parameter: int, member: int) -> bytes:
    """The ECMWF local definition 1 member `source` as `parameter`, with its
    perturbation number (PDS octet 50) set to `member`."""
    msg = bytearray(grib1_as(source, parameter))
    assert msg[8 + 4] == 98 and msg[8 + 40] == 1, "ECMWF, local definition 1"
    msg[8 + 49] = member
    return bytes(msg)


def grib2_member(source: bytes, number: int, member: int) -> bytes:
    """The template 4.1 `source` as discipline-0 category-2 parameter
    `number`, member `member` (§4 octet 36)."""
    msg = bytearray(grib2_as(source, 2, number))
    s4 = grib2_section(msg, 4)
    assert int.from_bytes(msg[s4 + 7 : s4 + 9], "big") == 1, "template 4.1"
    msg[s4 + 35] = member
    return bytes(msg)


def grib2_derived(source: bytes, number: int, code: int) -> bytes:
    """The template 4.1 `source` as discipline-0 category-2 parameter
    `number`, rewritten as template 4.2 with derived forecast `code` (Code
    Table 4.7, §4 octet 35). Octet 36 is 4.1's count of members (its octet
    37), so §4 and the message are one octet shorter."""
    msg = grib2_as(source, 2, number)
    s4 = grib2_section(msg, 4)
    length = int.from_bytes(msg[s4 : s4 + 4], "big")
    assert int.from_bytes(msg[s4 + 7 : s4 + 9], "big") == 1, "template 4.1"
    assert length == 37 and msg[s4 + 5 : s4 + 7] == b"\0\0", "no coordinate values"
    section = bytearray(msg[s4 : s4 + 34]) + bytes([code, msg[s4 + 36]])
    section[0:4] = (length - 1).to_bytes(4, "big")
    section[7:9] = (2).to_bytes(2, "big")
    out = bytearray(msg[:s4] + section + msg[s4 + length :])
    out[8:16] = (int.from_bytes(msg[8:16], "big") - 1).to_bytes(8, "big")
    return bytes(out)


def grib2_frame(source: bytes, number: int, grid_relative: bool) -> bytes:
    """The template 3.30 `source` as discipline-0 category-2 parameter
    `number`, its resolution and component flags (§3 octet 47) stating
    grid-relative components (Flag Table 3.3 bit 5, `0x08`) or not."""
    msg = bytearray(grib2_as(source, 2, number))
    s3 = grib2_section(msg, 3)
    assert int.from_bytes(msg[s3 + 12 : s3 + 14], "big") == 30, "template 3.30"
    msg[s3 + 46] = (msg[s3 + 46] | 0x08) if grid_relative else (msg[s3 + 46] & ~0x08)
    return bytes(msg)


def netcdf_classic(dims: list[tuple[str, int]], variables: list[tuple]) -> bytes:
    """A classic (CDF-1) NetCDF file: `dims` as (name, length), and each
    variable as (name, dimension ids, attributes, values), every value an
    `NC_DOUBLE`, every attribute text or doubles. No global attributes."""

    def name(out: bytearray, text: str) -> None:
        raw = text.encode()
        out += len(raw).to_bytes(4, "big") + raw
        out += bytes(-len(out) % 4)

    def attributes(out: bytearray, attrs: list[tuple[str, object]]) -> None:
        out += (0x0C).to_bytes(4, "big") + len(attrs).to_bytes(4, "big")
        for key, value in attrs:
            name(out, key)
            if isinstance(value, str):
                out += (2).to_bytes(4, "big")  # NC_CHAR
                name(out, value)
            else:
                out += (6).to_bytes(4, "big") + len(value).to_bytes(4, "big")  # NC_DOUBLE
                for x in value:
                    out += struct.pack(">d", x)

    head = bytearray(b"CDF\x01") + bytes(4)
    head += (0x0A).to_bytes(4, "big") + len(dims).to_bytes(4, "big")
    for dim, length in dims:
        name(head, dim)
        head += length.to_bytes(4, "big")
    head += bytes(8)  # no global attributes
    head += (0x0B).to_bytes(4, "big") + len(variables).to_bytes(4, "big")
    begins = []
    for var, ids, attrs, values in variables:
        name(head, var)
        head += len(ids).to_bytes(4, "big")
        for d in ids:
            head += d.to_bytes(4, "big")
        attributes(head, attrs)
        head += (6).to_bytes(4, "big") + (len(values) * 8).to_bytes(4, "big")
        begins.append(len(head))
        head += bytes(4)
    data, at = bytearray(), len(head)
    for (_, _, _, values), slot in zip(variables, begins):
        head[slot : slot + 4] = at.to_bytes(4, "big")
        for x in values:
            data += struct.pack(">d", x)
        at += len(values) * 8
    return bytes(head + data)


def uv_lambert() -> bytes:
    """`uv_lambert.nc`: see the module docstring."""

    def wind(standard: str) -> list[tuple[str, object]]:
        return [("standard_name", standard), ("units", "m s-1"), ("grid_mapping", "crs")]

    along_x, zero = [10.0] * 12, [0.0] * 12
    return netcdf_classic(
        [("y", 3), ("x", 4), ("y2", 2), ("x2", 2), ("t", 2), ("lat", 3), ("lon", 4)],
        [
            ("x", [1], [("standard_name", "projection_x_coordinate"), ("units", "m")], [0.0, 1.0e6, 2.0e6, 3.0e6]),
            ("y", [0], [("standard_name", "projection_y_coordinate"), ("units", "m")], [0.0, 1.0e6, 2.0e6]),
            (
                "crs",
                [],
                [
                    ("grid_mapping_name", "lambert_conformal_conic"),
                    ("standard_parallel", [33.0, 45.0]),
                    ("longitude_of_central_meridian", [-97.0]),
                    ("latitude_of_projection_origin", [40.0]),
                    ("false_easting", [500_000.0]),
                    ("false_northing", [300_000.0]),
                    ("earth_radius", [6_371_229.0]),
                ],
                [0.0],
            ),
            ("gx", [0, 1], wind("x_wind"), along_x),
            ("gy", [0, 1], wind("y_wind"), zero),
            ("ue", [0, 1], wind("eastward_wind"), along_x),
            ("vn", [0, 1], wind("northward_wind"), zero),
            ("far", [2, 3], [("units", "m s-1")], [0.0, 1.0, 2.0, 3.0]),
            ("ut", [4, 0, 1], wind("eastward_wind"), along_x + [20.0] * 12),
            ("vt", [4, 0, 1], wind("northward_wind"), zero + [5.0] * 12),
            ("lat", [5], [("standard_name", "latitude"), ("units", "degrees_north")], [90.0, 0.0, -90.0]),
            ("lon", [6], [("standard_name", "longitude"), ("units", "degrees_east")], [0.0, 90.0, 180.0, 270.0]),
            ("up", [5, 6], [("standard_name", "eastward_wind"), ("units", "m s-1")], [1.0] * 12),
            ("vp", [5, 6], [("standard_name", "northward_wind"), ("units", "m s-1")], [1.0] * 12),
        ],
    )


def pressure_levels() -> bytes:
    """`pressure_levels.nc`: air temperature on three pressure levels stated in
    `Pa` (#2440), the one coordinate in the suite that `Vertical.pascals` is
    true of. `t` is on (`plev`, `lat`, `lon`)."""
    return netcdf_classic(
        [("plev", 3), ("lat", 2), ("lon", 2)],
        [
            (
                "plev",
                [0],
                [("standard_name", "air_pressure"), ("units", "Pa"), ("positive", "down")],
                [100_000.0, 85_000.0, 50_000.0],
            ),
            ("lat", [1], [("units", "degrees_north")], [10.0, 20.0]),
            ("lon", [2], [("units", "degrees_east")], [30.0, 40.0]),
            (
                "t",
                [0, 1, 2],
                [("standard_name", "air_temperature"), ("units", "K")],
                [288.0, 289.0, 290.0, 291.0, 279.0, 280.0, 281.0, 282.0, 252.0, 253.0, 254.0, 255.0],
            ),
        ],
    )


def main() -> None:
    gfs = GFS.read_bytes()
    (OUT / "uv_pairs.grib2").write_bytes(
        grib2_as(gfs, 2, 2) + grib2_as(gfs, 2, 3) + grib2_as(gfs, 2, 1) + gfs
    )
    # ECMWF table 128: 165 is 10u, 166 is 10v, 207 is 10si (wind speed); the
    # message as committed is 167 (2t), checked below.
    ecmwf = ECMWF.read_bytes()
    assert ecmwf[8 + 8] == 167
    (OUT / "uv_pairs.grib1").write_bytes(
        grib1_as(ecmwf, 165) + grib1_as(ecmwf, 166) + grib1_as(ecmwf, 207) + ecmwf
    )

    # Code Table 4.5: 103 is a height above ground in metres, 100 an isobaric
    # surface in pascals. The source's forecast time is +204h and its
    # reference time 2012-03-02 06:00, so message 6 (12:00, +198h) is valid
    # when message 0 is.
    assert gfs[16 + 16] == 6
    ten_m, p850 = (103, 0, 10), (100, 0, 85000)
    (OUT / "uv_mismatch.grib2").write_bytes(
        grib2_at(gfs, 2, ten_m, 204)
        + grib2_at(gfs, 3, ten_m, 204)
        + grib2_at(gfs, 3, p850, 204)
        + grib2_at(gfs, 3, ten_m, 210)
        + grib2_at(gfs, 3, p850, 210)
        + grib2_at(gfs, 3, (103, 1, 100), 204)
        + grib2_at(gfs, 3, ten_m, 198, reference_hour=12)
        + grib2_at(gfs, 2, (103, 1, 3), 204)
        + grib2_at(gfs, 3, (103, 2, 30), 204)
        + grib2_at(gfs, 3, (1, 0, 0), 204)
        + grib2_at(gfs, 3, MISSING, 204)
        + grib2_at(gfs, 3, (103, None, None), 204)
        + grib2_at(gfs, 2, ten_m, 204, second=(1, 0, 5))
        + grib2_at(gfs, 3, ten_m, 204, second=(1, 0, 9))
    )
    # Code Table 4.5: 220 is the planetary boundary layer, 1 the ground or
    # water surface, 213 the low cloud top level. WMO Code Table 4.2: 0-0-0
    # TMP, 0-0-4 TMAX, 0-1-7 PRATE, 0-2-2 UGRD, 0-2-3 VGRD, 0-2-17 UFLX,
    # 0-2-18 VFLX.
    pbl, ground, two_m, low_cloud_top = (220, 0, 0), (1, 0, 0), (103, 0, 2), (213, 0, 0)
    steps = []
    for hours in (0, 24):
        steps += [
            grib2_param_at(gfs, 2, 2, pbl, hours),
            grib2_param_at(gfs, 2, 3, pbl, hours),
            grib2_param_at(gfs, 0, 0, two_m, hours),
        ]
        if hours == 24:
            steps += [
                grib2_window(grib2_param_at(gfs, 0, 4, two_m, 0), 18, 6, 2),
                grib2_window(grib2_param_at(gfs, 2, 17, ground, 0), 18, 6, 0),
                grib2_window(grib2_param_at(gfs, 2, 18, ground, 0), 18, 6, 0),
                grib2_window(grib2_param_at(gfs, 0, 0, low_cloud_top, 0), 18, 6, 0),
                grib2_window(grib2_param_at(gfs, 1, 7, ground, 0), 18, 6, 0),
            ]
        steps += [grib2_param_at(gfs, 2, 2, ten_m, hours), grib2_param_at(gfs, 2, 3, ten_m, hours)]
    (OUT / "uv_steps.grib2").write_bytes(b"".join(steps))
    # The source is ensemble type 3, member 7 of 20.
    member = MEMBER.read_bytes()
    (OUT / "uv_members.grib2").write_bytes(
        grib2_member(member, 2, 1) + grib2_member(member, 3, 1) + grib2_member(member, 3, 7)
    )
    # ECMWF table 128's 10u and 10v, from pf 7 of 50; NCEP table 2's UGRD
    # (33) and VGRD (34), from p1 and p5.
    ecmwf_pf = grib1_messages(ECMWF_MEMBERS.read_bytes())[0]
    assert ecmwf_pf[8 + 49] == 7 and ecmwf_pf[8 + 50] == 50
    ncep = grib1_messages(NCEP_MEMBERS.read_bytes())
    assert [m[8 + 41 : 8 + 43] for m in ncep[3:5]] == [bytes([3, 1]), bytes([3, 5])]
    (OUT / "uv_members.grib1").write_bytes(
        grib1_member(ecmwf_pf, 165, 1)
        + grib1_member(ecmwf_pf, 166, 1)
        + grib1_member(ecmwf_pf, 166, 7)
        + grib1_as(ncep[3], 33)
        + grib1_as(ncep[4], 34)
    )
    # The 4.12 source is one ensemble with the member: 20 members, the same
    # grid and reference time.
    derived = DERIVED.read_bytes()
    s4 = grib2_section(derived, 4)
    assert int.from_bytes(derived[s4 + 7 : s4 + 9], "big") == 12 and derived[s4 + 34] == 0
    (OUT / "uv_derived.grib2").write_bytes(
        grib2_derived(member, 2, 0)
        + grib2_derived(member, 3, 0)
        + grib2_member(member, 3, 7)
        + grib2_derived(member, 3, 4)
        + grib2_derived(member, 3, 255)
        + grib2_as(derived, 2, 3)
        + grib2_member(member, 2, 1)
    )
    # ON388 Table 3: 105 is a height above ground in metres, 100 an isobaric
    # level in hPa. The source is a +0h forecast.
    ten_m1, hpa850 = (105, 10), (100, 850)
    (OUT / "uv_mismatch.grib1").write_bytes(
        grib1_at(ecmwf, 165, ten_m1, 0)
        + grib1_at(ecmwf, 166, ten_m1, 0)
        + grib1_at(ecmwf, 166, hpa850, 0)
        + grib1_at(ecmwf, 166, ten_m1, 6)
        + grib1_at(ecmwf, 166, hpa850, 6)
        + grib1_at(ecmwf, 166, (1, 0), 0)
        + grib1_at(ecmwf, 166, (1, 5), 0)
        + grib1_at(ecmwf, 166, (255, 0), 0)
    )
    # The Lambert source states grid-relative components; the latitude and
    # longitude one is on another grid.
    eta = ETA.read_bytes()
    assert eta[grib2_section(eta, 3) + 46] & 0x08, "grid-relative as committed"
    (OUT / "uv_frames.grib2").write_bytes(
        grib2_frame(eta, 2, True)
        + grib2_frame(eta, 3, True)
        + grib2_frame(eta, 3, False)
        + LATLON.read_bytes()
    )
    (OUT / "uv_lambert.nc").write_bytes(uv_lambert())
    (OUT / "pressure_levels.nc").write_bytes(pressure_levels())


if __name__ == "__main__":
    main()

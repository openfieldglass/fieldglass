#!/usr/bin/env python3
"""Build the small synthetic ICON grid used to test a grid NetCDF as coordinates (#1988).

ADR-0019 D10: no MPI-M grid NetCDF is committed until its license is
confirmed, so the tests use a synthetic grid of 400 cells laid out as the
real ICON grid files are (CDF-2, `clat` and `clon` in radians on the `cell`
dimension, the vertices beside them, and the `uuidOfHGrid`,
`number_of_grid_used` and `centre` global attributes), plus GRIB2 messages on
the same grid:

| File | What it is |
| --- | --- |
| `icon_synthetic_t.grib2` | A field on the grid: §3.101, 400 points, simple packing at 16 bits |
| `icon_synthetic_clat_clon.grib2` | Its CLAT and CLON (0/191/1, 0/191/2), simple packing at 16 bits, as DWD packs them |
| `icon_synthetic_grid.nc` | The grid NetCDF: `clat`, `clon` and the vertex variables |
| `icon_synthetic_grid_other_uuid.nc` | No vertices, last byte of `uuidOfHGrid` changed |
| `icon_synthetic_grid_other_count.nc` | No vertices, one more cell |
| `icon_synthetic_grid_no_clon.nc` | No vertices, no `clon` |
| `icon_synthetic_grid_ecmwf.nc` | No vertices, `centre` 98 (ECMWF) |
| `icon_grid_declares_64mi_cells.nc` | Crafted: NetCDF-4, ICON-D2's grid key with 64 Mi cells, one chunk of each center written (#2206) |
| `icon_grid_4_by_4_places.nc` | Crafted: NetCDF-4, ICON-D2's grid key with 4096 cells in 16 places (#2206) |
| `icon_grid_regular_512_by_512.nc` | NetCDF-4, ICON-D2's grid key with a regular 512 by 512 grid's 262,144 cells, each center deflated to under one bit a cell (#2206) |
| `icon_grid_regular_2049_by_2048.nc` | The same for a 2049 by 2048 grid, 4,196,352 cells, just over what the extension's look beside a field reads into (#2206) |

The GRIB2 messages keep §0, §1, §2 and §4 of DWD's ICON-D2 T_2M, CLAT and CLON
(#1985; CC BY 4.0, "Source: Deutscher Wetterdienst"). §3 is template 3.101
with this grid's point count, grid number and UUID, and §5 to §7 are new.
Provenance is in ``crates/fieldglass/tests/fixtures/NOTICE.md``.

Run from the repo root with the pre-commit venv's Python (it has netCDF4)::

    python3 tools/build_icon_grid_netcdf_fixtures.py
"""

from __future__ import annotations

import hashlib
import math
import struct
import sys
import uuid
from pathlib import Path

import netCDF4
import numpy as np

HERE = Path(__file__).resolve().parent.parent
SOURCE = HERE / "crates" / "fieldglass-grib2" / "tests" / "fixtures"
OUT = HERE / "crates" / "fieldglass" / "tests" / "fixtures"

#: The real files whose §0, §1 and §4 are kept, pinned as
#: `build_grib2_icon_d2_fixtures.py` pins them.
T_2M = ("icon_d2_t_2m.grib2", "ac07838cd389d19e0cbc518ea614cffa8444c719491ff818ed8fcbcb886362bf")
CLAT = ("icon_d2_clat.grib2", "a7e17bc1f8ca17b4900711ee1113e6a18acc36cf6e4e912d305731c3c7b5207c")
CLON = ("icon_d2_clon.grib2", "2768ea5003690f5105497a392ee4366b808ed8c5d7a0cb74c980cc995c79a86c")

CELLS = 400
#: A grid number no DWD model uses, so nothing names it after one.
GRID_NUMBER = 900
GRID_UUID = uuid.UUID("5e1f0a2b-3c4d-4e5f-8a9b-0c1d2e3f4a5b")
BITS = 16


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
        out[message[at + 4]] = message[at : at + length]
        at += length
    return out


def centers() -> tuple[np.ndarray, np.ndarray]:
    """400 distinct cell centers over central Europe, in degrees."""
    golden = (math.sqrt(5.0) - 1.0) / 2.0
    k = np.arange(CELLS, dtype=np.float64)
    lat = 43.0 + 15.0 * (k + 0.5) / CELLS
    lon = -4.0 + 24.0 * np.mod(k * golden, 1.0)
    return lat, lon


def sign_magnitude(value: int) -> int:
    """A GRIB2 signed 16-bit integer: the top bit is the sign."""
    return (0x8000 | -value) if value < 0 else value


def simple_packing(values: np.ndarray) -> tuple[bytes, bytes]:
    """§5 (template 5.0) and §7 for `values` at 16 bits, D = 0, no bitmap."""
    lo, hi = float(values.min()), float(values.max())
    # The smallest power of two that spans the range in 2^16 - 1 steps.
    e = math.ceil(math.log2((hi - lo) / (2**BITS - 1)))
    ref = np.float32(lo)
    if float(ref) > lo:
        ref = np.nextafter(ref, np.float32(-np.inf))
    step = 2.0**e
    ints = np.rint((values - float(ref)) / step).astype(np.int64)
    if ints.min() < 0 or ints.max() >= 2**BITS:
        raise SystemExit("values do not fit 16 bits")
    s5 = struct.pack(
        ">IBIHfHHBB",
        21,
        5,
        len(values),
        0,
        float(ref),
        sign_magnitude(e),
        0,
        BITS,
        0,
    )
    data = b"".join(struct.pack(">H", int(v)) for v in ints)
    s7 = struct.pack(">IB", 5 + len(data), 7) + data
    return s5, s7


def message(source: bytes, values: np.ndarray) -> bytes:
    """`source`'s §0, §1, §2 and §4 around this grid's §3 and `values`."""
    parts = sections(source)
    s3 = bytearray(parts[3])
    if struct.unpack(">H", s3[12:14])[0] != 101 or len(s3) != 35:
        raise SystemExit("not grid template 3.101")
    s3[6:10] = struct.pack(">I", CELLS)
    s3[15:18] = GRID_NUMBER.to_bytes(3, "big")
    s3[18] = 1
    s3[19:35] = GRID_UUID.bytes
    s5, s7 = simple_packing(values)
    s6 = struct.pack(">IBB", 6, 6, 255)
    body = parts[1] + parts.get(2, b"") + bytes(s3) + parts[4] + s5 + s6 + s7 + b"7777"
    return source[:8] + struct.pack(">Q", 16 + len(body)) + body


def grid_netcdf(
    name: str,
    lat: np.ndarray,
    lon: np.ndarray,
    *,
    grid_uuid: uuid.UUID = GRID_UUID,
    centre: int = 78,
    with_clon: bool = True,
    with_vertices: bool = False,
) -> None:
    """A grid NetCDF in the layout of DWD's ICON grid files."""
    path = OUT / name
    path.unlink(missing_ok=True)
    cells = len(lat)
    with netCDF4.Dataset(path, "w", format="NETCDF3_64BIT_OFFSET") as ds:
        ds.title = "ICON grid description"
        ds.institution = "synthetic, for Fieldglass tests"
        ds.number_of_grid_used = np.int32(GRID_NUMBER)
        ds.centre = np.int32(centre)
        ds.subcentre = np.int32(255)
        ds.grid_mapping_name = "lat_long_on_sphere"
        ds.uuidOfHGrid = str(grid_uuid)
        ds.global_grid = np.int32(0)
        ds.createDimension("cell", cells)
        ds.createDimension("vertex", cells + 2)
        ds.createDimension("nv", 3)
        # Before the centers, so a read of them that strayed would land here.
        area = ds.createVariable("cell_area", "f8", ("cell",))
        area[:] = np.full(cells, 1.0e8)
        if with_clon:
            clon = ds.createVariable("clon", "f8", ("cell",))
            clon.units = "radian"
            clon.standard_name = "grid_longitude"
            clon.bounds = "clon_vertices"
            clon[:] = np.radians(lon)
        clat = ds.createVariable("clat", "f8", ("cell",))
        clat.units = "radian"
        clat.standard_name = "grid_latitude"
        clat.bounds = "clat_vertices"
        clat[:] = np.radians(lat)
        # After them, and three times their size, as the vertices are. Only
        # in the file a test reads values from: the others are refused first.
        if with_vertices:
            for var, centre_values in (("clon_vertices", lon), ("clat_vertices", lat)):
                v = ds.createVariable(var, "f8", ("cell", "nv"))
                v.units = "radian"
                v[:] = np.radians(centre_values[:, None] + np.array([-0.05, 0.0, 0.05]))
            vlat = ds.createVariable("vlat", "f8", ("vertex",))
            vlat.units = "radian"
            vlat[:] = np.zeros(cells + 2)
    body = path.read_bytes()
    print(f"wrote {name} ({len(body)} bytes, sha256 {hashlib.sha256(body).hexdigest()})")


#: ICON-D2's grid key, as DWD's committed T_2M states it, so a test can
#: give that field another point count and match it.
D2_UUID = uuid.UUID("c6b12daa-91ad-6404-5b26-c1b6452a2a20")
D2_GRID_NUMBER = 47


def crafted_grid_netcdf(name: str, cells: int, chunk: int, lat: np.ndarray, lon: np.ndarray) -> None:
    """A NetCDF-4 grid file on ICON-D2's grid key with `cells` cells (#2206).

    `clat` and `clon` are chunked by `chunk` cells and deflated, and only
    the cells `lat` and `lon` give values to, from the first, are written:
    chunks past them are left unwritten.
    """
    path = OUT / name
    path.unlink(missing_ok=True)
    with netCDF4.Dataset(path, "w", format="NETCDF4") as ds:
        ds.title = "ICON grid description"
        ds.institution = "crafted, for Fieldglass tests"
        ds.number_of_grid_used = np.int32(D2_GRID_NUMBER)
        ds.centre = np.int32(78)
        ds.uuidOfHGrid = str(D2_UUID)
        ds.createDimension("cell", cells)
        for var, values in (("clat", lat), ("clon", lon)):
            v = ds.createVariable(var, "f8", ("cell",), zlib=True, complevel=9, shuffle=True, chunksizes=(chunk,))
            v.units = "radian"
            v[: len(values)] = values
    body = path.read_bytes()
    print(f"wrote {name} ({len(body)} bytes, sha256 {hashlib.sha256(body).hexdigest()})")


def crafted_grid_netcdfs() -> None:
    """The two crafted grid files (#2206).

    `icon_grid_declares_64mi_cells.nc` declares the field cap, 64 Mi cells,
    in chunks of 1 Mi, and writes only the first chunk of each center, one
    constant: it stores far less than one bit a cell. A whole read of either
    center builds a buffer for 64 Mi values.

    `icon_grid_4_by_4_places.nc` gives 4096 cells one of 4 latitudes and one
    of 4 longitudes each, drawn with a fixed seed: its centers store between
    one and eight bits a cell (about 1.5 kB each, shuffled and deflated), and
    give the cells 16 places.
    """
    big = 64 * 1024 * 1024
    chunk = 1024 * 1024
    crafted_grid_netcdf("icon_grid_declares_64mi_cells.nc", big, chunk, np.full(chunk, 0.5), np.full(chunk, 0.5))
    rng = np.random.default_rng(2206)
    levels = np.array([0.25, 0.5, 0.75, 1.0])
    crafted_grid_netcdf(
        "icon_grid_4_by_4_places.nc",
        4096,
        4096,
        rng.choice(levels, 4096),
        rng.choice(levels, 4096),
    )
    regular_grid_netcdf("icon_grid_regular_512_by_512.nc", 512, 512, 512 * 512)
    regular_grid_netcdf("icon_grid_regular_2049_by_2048.nc", 2049, 2048, 1024 * 1024)


def regular_grid_netcdf(name: str, rows: int, columns: int, chunk: int) -> None:
    """A regular latitude-longitude grid as an ICON grid file (#2206).

    Cell centers row by row, from south to north, each row from the prime
    meridian east, none on a pole: every cell has a place of its own. Each
    center repeats, a latitude along its row and a row of longitudes down
    the grid, so shuffled and deflated each stores well under one bit a cell.
    """
    lat = np.deg2rad(-90.0 + (np.arange(rows) + 0.5) * 180.0 / rows)
    lon = np.deg2rad((np.arange(columns) + 0.5) * 360.0 / columns - 180.0)
    crafted_grid_netcdf(name, rows * columns, chunk, np.repeat(lat, columns), np.tile(lon, rows))


def write(name: str, body: bytes) -> None:
    (OUT / name).write_bytes(body)
    print(f"wrote {name} ({len(body)} bytes, sha256 {hashlib.sha256(body).hexdigest()})")


def main() -> int:
    if not SOURCE.is_dir() or not OUT.is_dir():
        raise SystemExit("run from the repo root")
    t_2m = read_pinned(*T_2M)
    clat = read_pinned(*CLAT)
    clon = read_pinned(*CLON)
    lat, lon = centers()
    temperature = 280.0 + 8.0 * np.sin(np.radians(lon) * 4.0) - 0.5 * (lat - 50.0)
    write("icon_synthetic_t.grib2", message(t_2m, temperature))
    write("icon_synthetic_clat_clon.grib2", message(clat, lat) + message(clon, lon))
    grid_netcdf("icon_synthetic_grid.nc", lat, lon, with_vertices=True)
    other = bytearray(GRID_UUID.bytes)
    other[15] ^= 0xFF
    grid_netcdf("icon_synthetic_grid_other_uuid.nc", lat, lon, grid_uuid=uuid.UUID(bytes=bytes(other)))
    more_lat = np.append(lat, 50.0)
    more_lon = np.append(lon, 30.0)
    grid_netcdf("icon_synthetic_grid_other_count.nc", more_lat, more_lon)
    grid_netcdf("icon_synthetic_grid_no_clon.nc", lat, lon, with_clon=False)
    grid_netcdf("icon_synthetic_grid_ecmwf.nc", lat, lon, centre=98)
    crafted_grid_netcdfs()
    return 0


if __name__ == "__main__":
    sys.exit(main())

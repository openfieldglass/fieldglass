#!/usr/bin/env python3
"""Build NetCDF-4 files with coordinate variables of two dimensions, and
kerchunk's references to them, for #2802.

netCDF-C writes a coordinate variable of more than one dimension, such as
`lat(lat, lon)` or `station(station, nv)`, as an HDF5 dimension scale of
that rank, and names its axes in the hidden `_Netcdf4Coordinates` attribute
by dimension id. A scale has no scale attached to any of its axes, as libhdf5
refuses to attach one to a scale, so kerchunk 0.2.10's `SingleHdf5ToZarr`
names every axis of it after the scale itself (`kerchunk/hdf.py`,
`_get_array_dims`: `elif h5py.h5ds.is_scale(dset.id): dims.append(
dset.name[1:])`), and drops `_Netcdf4Coordinates` with its other hidden
attributes. So `lat` is written `["lat", "lat"]`, and `g/lat` in a group
`["g/lat", "g/lat"]`. It leaves out a scale that holds no data, as netCDF-C
writes a dimension with no coordinate variable. This writes, in
`crates/fieldglass/tests/fixtures/kerchunk_netcdf/`:

  * `scale_2d_coordinates.nc`, netCDF4-python's layout of #2802: `lat`
    (3) and `lon` (4); `lat (lat, lon)` (degrees_north, 40 to 51), `lon
    (lat, lon)` (degrees_east, 100 to 111), which netCDF-C stores as
    `_nc4_non_coord_lon`, and `v (lat, lon)` (1 to 12) with `coordinates =
    "lat lon"`;
  * `scale_2d_square.nc`: the same at 3 x 3, with the longitude named
    `longitude (lat, lon)`, so netCDF-C stores it under its own name;
  * `scale_2d_in_group.nc`: the root's `lon (lon)` (4, degrees_east, 100 to
    103), and in the group `g`: `lat` (3), `lat (lat, lon)` (degrees_north,
    40 to 51) and `v (lat, lon)` (1 to 12) with `coordinates = "lat lon"`;
  * `station_coordinate.nc`: `station` (3) and `nv` (2); `station (station,
    nv)` (1 to 6), `station_bnds (station, nv)` (11 to 16) and `t
    (station)` (21 to 23); and in the group `p`, with its own `station` (3)
    and `nv` (2), `station (station, nv)` (31 to 36) and `t (station)` (41
    to 43), so nothing but the scale is on `p`'s `nv`;

and five where the reference cannot tell which dimension the file means,
for the `zarr.reference.scale-axis` finding:

  * `scale_guess_station.nc`: `station` (3), `nv` (2), `time` (5) and
    `bnds` (2); `station (station, nv)` (1 to 6), `time (time)` (0 to 4),
    `time_bnds (time, bnds)` (1 to 10) and `v (time, station)` (1 to 15),
    so nothing but the scale is on `nv`, and `bnds` has its length;
  * `scale_guess_level.nc`: `lat` (3), `lon` (4) and `level` (4); `lat
    (lat, lon)` (degrees_north, 40 to 51) and `level (level)` (0 to 3), so
    nothing but the scale is on `lon`, and `level` has its length;
  * `scale_square_repeat.nc`: `t` (3) and `x` (3); `t (t, t)` (100 to 108),
    a coordinate that really names its own dimension twice, and `v (t, x)`
    (1 to 9);
  * `scale_cube.nc`: `t`, `y` and `x` (3 each); `t (t, y, x)` (0 to 26)
    and `v (t, y, x)` (1 to 27), so two dimensions have the length of each
    later axis of the scale;
  * `scale_two_fit.nc`: `lat`, `lon` and `z` (3 each); `lat (lat, lon)`
    (degrees_north, 40 to 48), `v (lat, lon)` (1 to 9) with `coordinates =
    "lat"`, and `w (z)` (0 to 2), so `lon` and `z` both have the length of
    the scale's second axis.

Each reference is written beside its file as `<file>.kerchunk.json`, with
inline threshold 0 and the URL moved to a template `u` holding the bare file
name, as `tools/build_kerchunk_nested_groups_fixture.py` writes its
references.

It prints what netCDF4-python (netCDF-C) reads from each file, what
kerchunk states for each array, and what xarray reads through each
reference, for NOTICE.md.

Usage, from the repo root, in the pre-commit venv (kerchunk 0.2.10, zarr
3.3.0, h5py 3.16.0, netCDF4-python 1.7.4, xarray 2026.7.0), under the
memory cap every HDF5 builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_kerchunk_scale_axes_fixtures.py
"""

from __future__ import annotations

import copy
import json
import sys
import warnings
from pathlib import Path

import h5py
import kerchunk
import netCDF4
import numpy as np
import xarray as xr
import zarr
from kerchunk.hdf import SingleHdf5ToZarr

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"

EXPECTED_KERCHUNK = "0.2.10"


def grid(shape: tuple[int, ...], first: int) -> np.ndarray:
    return (np.arange(int(np.prod(shape)), dtype="f4") + first).reshape(shape)


def lat_lon(f, nx: int, longitude: str) -> None:
    """`lat (lat, lon)`, `<longitude> (lat, lon)` and `v` on them."""
    f.createDimension("lat", 3)
    f.createDimension("lon", nx)
    lat = f.createVariable("lat", "f4", ("lat", "lon"))
    lat.units = "degrees_north"
    lat[:] = grid((3, nx), 40)
    lon = f.createVariable(longitude, "f4", ("lat", "lon"))
    lon.units = "degrees_east"
    lon[:] = grid((3, nx), 100)
    v = f.createVariable("v", "f4", ("lat", "lon"))
    v.coordinates = f"lat {longitude}"
    v[:] = grid((3, nx), 1)


def write_coordinates(f) -> None:
    lat_lon(f, 4, "lon")


def write_square(f) -> None:
    lat_lon(f, 3, "longitude")


def write_in_group(f) -> None:
    f.createDimension("lon", 4)
    lon = f.createVariable("lon", "f4", ("lon",))
    lon.units = "degrees_east"
    lon[:] = grid((4,), 100)
    g = f.createGroup("g")
    g.createDimension("lat", 3)
    lat = g.createVariable("lat", "f4", ("lat", "lon"))
    lat.units = "degrees_north"
    lat[:] = grid((3, 4), 40)
    v = g.createVariable("v", "f4", ("lat", "lon"))
    v.coordinates = "lat lon"
    v[:] = grid((3, 4), 1)


def write_station(f) -> None:
    f.createDimension("station", 3)
    f.createDimension("nv", 2)
    f.createVariable("station", "f4", ("station", "nv"))[:] = grid((3, 2), 1)
    f.createVariable("station_bnds", "f4", ("station", "nv"))[:] = grid((3, 2), 11)
    f.createVariable("t", "f4", ("station",))[:] = grid((3,), 21)
    p = f.createGroup("p")
    p.createDimension("station", 3)
    p.createDimension("nv", 2)
    p.createVariable("station", "f4", ("station", "nv"))[:] = grid((3, 2), 31)
    p.createVariable("t", "f4", ("station",))[:] = grid((3,), 41)


def write_guess_station(f) -> None:
    f.createDimension("station", 3)
    f.createDimension("nv", 2)
    f.createDimension("time", 5)
    f.createDimension("bnds", 2)
    f.createVariable("station", "f4", ("station", "nv"))[:] = grid((3, 2), 1)
    f.createVariable("time", "f4", ("time",))[:] = grid((5,), 0)
    f.createVariable("time_bnds", "f4", ("time", "bnds"))[:] = grid((5, 2), 1)
    f.createVariable("v", "f4", ("time", "station"))[:] = grid((5, 3), 1)


def write_guess_level(f) -> None:
    f.createDimension("lat", 3)
    f.createDimension("lon", 4)
    f.createDimension("level", 4)
    lat = f.createVariable("lat", "f4", ("lat", "lon"))
    lat.units = "degrees_north"
    lat[:] = grid((3, 4), 40)
    f.createVariable("level", "f4", ("level",))[:] = grid((4,), 0)


def write_square_repeat(f) -> None:
    f.createDimension("t", 3)
    f.createDimension("x", 3)
    f.createVariable("t", "f4", ("t", "t"))[:] = grid((3, 3), 100)
    f.createVariable("v", "f4", ("t", "x"))[:] = grid((3, 3), 1)


def write_cube(f) -> None:
    for name in ["t", "y", "x"]:
        f.createDimension(name, 3)
    f.createVariable("t", "f4", ("t", "y", "x"))[:] = grid((3, 3, 3), 0)
    f.createVariable("v", "f4", ("t", "y", "x"))[:] = grid((3, 3, 3), 1)


def write_two_fit(f) -> None:
    for name in ["lat", "lon", "z"]:
        f.createDimension(name, 3)
    lat = f.createVariable("lat", "f4", ("lat", "lon"))
    lat.units = "degrees_north"
    lat[:] = grid((3, 3), 40)
    v = f.createVariable("v", "f4", ("lat", "lon"))
    v.coordinates = "lat"
    v[:] = grid((3, 3), 1)
    f.createVariable("w", "f4", ("z",))[:] = grid((3,), 0)


def translate(path: Path) -> tuple[dict, dict]:
    """The reference as committed, with the URL a template, and as
    kerchunk wrote it, for xarray to read."""
    url = str(path)
    with open(path, "rb") as f:
        refs = SingleHdf5ToZarr(f, url, inline_threshold=0).translate()
    written = copy.deepcopy(refs)
    for key, value in refs["refs"].items():
        if isinstance(value, list):
            assert value[0] == url, (key, value)
            value[0] = "{{u}}"
    refs["templates"] = {"u": path.name}
    return refs, written


def walk(group, prefix: str = ""):
    yield prefix, group
    for name, child in group.groups.items():
        yield from walk(child, f"{prefix}{name}/")


def report(path: Path, refs: dict, written: dict) -> None:
    print(f"{path.name} ({path.stat().st_size} B)")
    with netCDF4.Dataset(path) as f:
        groups = [prefix.rstrip("/") for prefix, _ in walk(f) if prefix]
        for prefix, group in walk(f):
            dims = {name: len(d) for name, d in group.dimensions.items()}
            print(f"  netCDF4-python /{prefix} dimensions {dims}")
            for name, v in group.variables.items():
                homes = [d.group().path for d in v.get_dims()]
                print(f"  netCDF4-python /{prefix}{name} {v.dimensions} in {homes}")
    with h5py.File(path) as h:
        names: list[str] = []
        h.visit(names.append)
        stored = [n for n in names if isinstance(h[n], h5py.Dataset)]
        print(f"  HDF5 datasets {stored}")
    for key in sorted(refs["refs"]):
        if key.endswith(".zattrs"):
            attrs = json.loads(refs["refs"][key])
            if "_ARRAY_DIMENSIONS" in attrs:
                zarray = json.loads(refs["refs"][key.replace(".zattrs", ".zarray")])
                print(
                    f"  kerchunk {key[: -len('/.zattrs')]}"
                    f" _ARRAY_DIMENSIONS {attrs['_ARRAY_DIMENSIONS']} shape {zarray['shape']}"
                )
    options = {"fo": written, "remote_protocol": "file"}
    for group in [None, *groups]:
        where = f"/{group or ''}"
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                ds = xr.open_dataset(
                    "reference://",
                    engine="zarr",
                    group=group,
                    backend_kwargs={"consolidated": False, "storage_options": options},
                    decode_cf=False,
                )
            print(f"  xarray {where} {dict(ds.sizes)} {({n: ds[n].dims for n in ds.variables})}")
        except ValueError as e:
            print(f"  xarray {where} refuses: {e}")


def main() -> int:
    if kerchunk.__version__ != EXPECTED_KERCHUNK:
        print(
            f"kerchunk {kerchunk.__version__} is not the {EXPECTED_KERCHUNK} the "
            "committed documents were built with; NOTICE.md names the version",
            file=sys.stderr,
        )
        return 1
    print(
        f"kerchunk {kerchunk.__version__}, zarr {zarr.__version__}, h5py {h5py.__version__},"
        f" netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__},"
        f" libhdf5 {netCDF4.__hdf5libversion__}), xarray {xr.__version__}"
    )
    OUT.mkdir(parents=True, exist_ok=True)
    builds = [
        ("scale_2d_coordinates.nc", write_coordinates),
        ("scale_2d_square.nc", write_square),
        ("scale_2d_in_group.nc", write_in_group),
        ("station_coordinate.nc", write_station),
        ("scale_guess_station.nc", write_guess_station),
        ("scale_guess_level.nc", write_guess_level),
        ("scale_square_repeat.nc", write_square_repeat),
        ("scale_cube.nc", write_cube),
        ("scale_two_fit.nc", write_two_fit),
    ]
    for name, write in builds:
        path = OUT / name
        with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
            write(f)
        refs, written = translate(path)
        (OUT / f"{name}.kerchunk.json").write_text(
            json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
        )
        report(path, refs, written)
    return 0


if __name__ == "__main__":
    sys.exit(main())

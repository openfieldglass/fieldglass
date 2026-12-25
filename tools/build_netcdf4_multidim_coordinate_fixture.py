#!/usr/bin/env python3
"""Build the NetCDF-4 fixture with coordinate variables of two dimensions (#2412).

netCDF-C writes a coordinate variable of more than one dimension, one named
for its first dimension, as an HDF5 dimension scale of that rank with a
`_Netcdf4Coordinates` attribute. The dimension's length is the scale's first
axis. This file holds two:

  * `char time(time, strlen)`, a text coordinate, 3 x 4;
  * `float lat(lat, nv)`, a numeric one, 3 x 2;

and the variables on them, `v(time, lat, x)` and `w(lat, x)`, with a 1-D
coordinate `x(x)`. The reader must keep `time` and `lat` as dimensions and
`v` and `w` on them, and read `time` and `lat` on all their axes.

A second file, `netcdf4_multidim_coordinate_unnamed.nc`, is the first with
two `_Netcdf4Coordinates` rewritten by h5py: `lat`'s second dimid set to 9,
which no dimension carries, and `time`'s to 3, `nv`, of length 2 against
its axis of 4. Neither names its second axis, so the reader puts it on an
anonymous one.

A third, `netcdf4_multidim_coordinate_dupdimid.nc`, holds `lat(lat, nv)` and
a second dimension of `nv`'s length, `nb`, with a variable `u(lat, nb)` on
it. h5py then sets `nb`'s `_Netcdf4Dimid` to `nv`'s, so the dimid `lat`'s
second axis names is carried by two dimensions of the right length. The
reader names neither, so the answer does not depend on which it meets
first.

Run from the repo root (needs netCDF4; the file was built with
netCDF4-python 1.7.4, netCDF-C 4.9.3, libhdf5 1.14.6):

    python3 tools/build_netcdf4_multidim_coordinate_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import shutil

import h5py
import netCDF4
import numpy as np

PATH = Path("crates/fieldglass-netcdf/tests/fixtures/netcdf4_multidim_coordinate.nc")
UNNAMED = PATH.with_name("netcdf4_multidim_coordinate_unnamed.nc")
DUPDIMID = PATH.with_name("netcdf4_multidim_coordinate_dupdimid.nc")


def main() -> int:
    with netCDF4.Dataset(PATH, "w", format="NETCDF4") as f:
        f.createDimension("time", 3)
        f.createDimension("strlen", 4)
        f.createDimension("lat", 3)
        f.createDimension("nv", 2)
        f.createDimension("x", 5)

        time = f.createVariable("time", "S1", ("time", "strlen"))
        time[:] = np.array([list(b"2020"), list(b"2021"), list(b"2022")], dtype="u1").view("S1")

        lat = f.createVariable("lat", "f4", ("lat", "nv"))
        lat[:] = np.array([[-15, -5], [-5, 5], [5, 15]], dtype="f4")

        x = f.createVariable("x", "f4", ("x",))
        x[:] = np.arange(5, dtype="f4")

        v = f.createVariable("v", "f4", ("time", "lat", "x"))
        v[:] = np.arange(3 * 3 * 5, dtype="f4").reshape(3, 3, 5)

        w = f.createVariable("w", "f4", ("lat", "x"))
        w[:] = np.arange(3 * 5, dtype="f4").reshape(3, 5) / 2

    with netCDF4.Dataset(PATH) as f:
        dims = {name: len(d) for name, d in f.dimensions.items()}
        shapes = {name: (v.dimensions, v.shape) for name, v in f.variables.items()}
    print(f"wrote {PATH} ({PATH.stat().st_size} B)")
    print("dimensions", dims)
    print("variables", shapes)

    shutil.copyfile(PATH, UNNAMED)
    with h5py.File(UNNAMED, "r+") as f:
        f["lat"].attrs.modify("_Netcdf4Coordinates", np.array([2, 9], dtype="i4"))
        f["time"].attrs.modify("_Netcdf4Coordinates", np.array([0, 3], dtype="i4"))
    with h5py.File(UNNAMED) as f:
        coords = {n: list(f[n].attrs["_Netcdf4Coordinates"]) for n in ("lat", "time")}
    print(f"wrote {UNNAMED} ({UNNAMED.stat().st_size} B)", coords)

    with netCDF4.Dataset(DUPDIMID, "w", format="NETCDF4") as f:
        f.createDimension("lat", 3)
        f.createDimension("nv", 2)
        f.createDimension("nb", 2)
        lat = f.createVariable("lat", "f4", ("lat", "nv"))
        lat[:] = np.array([[-15, -5], [-5, 5], [5, 15]], dtype="f4")
        u = f.createVariable("u", "f4", ("lat", "nb"))
        u[:] = np.arange(6, dtype="f4").reshape(3, 2)
    with h5py.File(DUPDIMID, "r+") as f:
        nv = f["nv"].attrs["_Netcdf4Dimid"]
        f["nb"].attrs.modify("_Netcdf4Dimid", nv)
    with h5py.File(DUPDIMID) as f:
        dimids = {n: int(f[n].attrs["_Netcdf4Dimid"]) for n in ("lat", "nv", "nb")}
        coords = list(f["lat"].attrs["_Netcdf4Coordinates"])
    print(f"wrote {DUPDIMID} ({DUPDIMID.stat().st_size} B)", dimids, coords)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Build the NetCDF-4 fixture whose variables outrun their unlimited dimension (#2433).

netCDF4-python extends each variable on an unlimited dimension only as far as
it is written, so the datasets on one record axis can have different extents.
netCDF-C gives the unlimited dimension the largest extent of the variables on
it, and reads a variable past its own records as its fill value. This file
holds:

  * `time`, unlimited, with a coordinate `time(time)` of 2 records;
  * `a(time, y, x)` with `_FillValue` -999 and 3 records, the issue's `a`;
  * `b(time, y, x)` with no `_FillValue` and 5 records, the issue's `b`;
  * `c(time, y, x)` with no `_FillValue` and 3 records, read past them as the
    default float fill;
  * `nf(time)`, a `short` made with `fill_value=False` and 1 record, read past
    it as the default short fill;
  * `d(y, time)` with `_FillValue` -1 and 4 records, the record axis last;
  * `rec`, a second unlimited dimension with no coordinate, whose scale netCDF-C
    leaves at 0, with `r(rec)` of 1 record at the root and `g/s(rec)` of 4 in a
    nested group.

netCDF-C 4.9.3 reads `time` as 5 and `rec` as 4.

Run from the repo root (needs netCDF4; the file was built with
netCDF4-python 1.7.4, netCDF-C 4.9.3, libhdf5 1.14.6), under a memory cap as
every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf4_unlimited_dimension_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import netCDF4
import numpy as np

PATH = Path("crates/fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_longer_variable.nc")


def main() -> int:
    with netCDF4.Dataset(PATH, "w", format="NETCDF4") as f:
        f.createDimension("time", None)
        f.createDimension("y", 2)
        f.createDimension("x", 3)
        f.createDimension("rec", None)

        time = f.createVariable("time", "f8", ("time",))
        time.units = "hours since 2000-01-01 00:00:00"
        time[0:2] = [0.0, 6.0]

        a = f.createVariable("a", "f4", ("time", "y", "x"), fill_value=np.float32(-999))
        a[0:3] = np.arange(18, dtype="f4").reshape(3, 2, 3)

        b = f.createVariable("b", "f4", ("time", "y", "x"))
        b[0:5] = np.arange(30, dtype="f4").reshape(5, 2, 3) + 100

        c = f.createVariable("c", "f4", ("time", "y", "x"))
        c[0:3] = np.arange(18, dtype="f4").reshape(3, 2, 3) + 200

        nf = f.createVariable("nf", "i2", ("time",), fill_value=False)
        nf[0:1] = [3]

        d = f.createVariable("d", "f4", ("y", "time"), fill_value=np.float32(-1))
        d[:, 0:4] = np.arange(8, dtype="f4").reshape(2, 4) + 300

        r = f.createVariable("r", "f4", ("rec",))
        r[0:1] = [1.0]
        g = f.createGroup("g")
        s = g.createVariable("s", "f4", ("rec",))
        s[0:4] = [1.0, 2.0, 3.0, 4.0]

    with netCDF4.Dataset(PATH) as f:
        f.set_auto_mask(False)
        dims = {name: len(d) for name, d in f.dimensions.items()}
        shapes = {name: v.shape for name, v in f.variables.items()}
        a_records = f["a"][:, 0, 0].tolist()
        nf_values = f["nf"][:].tolist()
    print(f"wrote {PATH} ({PATH.stat().st_size} B)")
    print("dimensions", dims)
    print("variables", shapes)
    print("a[:, 0, 0]", a_records, "nf", nf_values)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Build the NetCDF-4 fixtures whose variables outrun their unlimited dimension (#2433).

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

A second file, `netcdf4_unlimited_scale_extents.nc`, holds the two scales
whose own extent netCDF-C counts or does not:

  * `rec`, unlimited with no coordinate, with `r(rec)` of 1 record and
    `s(rec)` of 4; h5py 3.16.0 then resizes the `rec` scale to 7. A pure
    dimension's scale is no variable, so netCDF-C still reads `rec` as 4;
  * `stn`, unlimited, with a string coordinate `stn(stn)` of 3 records and
    `v(stn)` of 1 (`_FillValue` -1). netCDF-C reads `stn` as 3: the string
    coordinate is a variable on it, though Fieldglass leaves it out for its
    type;
  * `m(stn)`, made with `fill_value` -999 and `missing_value` -999, of 1
    record; h5py then rewrites its `_FillValue` attribute to -5. netCDF-C
    reads `m` past its record as the Fill Value message, -999, which is
    `missing_value` and not `_FillValue`, so masking it takes both.

Run from the repo root (needs netCDF4; the file was built with
netCDF4-python 1.7.4, netCDF-C 4.9.3, libhdf5 1.14.6), under a memory cap as
every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf4_unlimited_dimension_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import h5py
import netCDF4
import numpy as np

PATH = Path("crates/fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_longer_variable.nc")
SCALES = PATH.with_name("netcdf4_unlimited_scale_extents.nc")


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

    with netCDF4.Dataset(SCALES, "w", format="NETCDF4") as f:
        f.createDimension("rec", None)
        f.createDimension("stn", None)
        r = f.createVariable("r", "f4", ("rec",))
        r[0:1] = [1.0]
        s = f.createVariable("s", "f4", ("rec",))
        s[0:4] = [1.0, 2.0, 3.0, 4.0]
        stn = f.createVariable("stn", str, ("stn",))
        stn[0:3] = np.array(["A", "BB", "CCC"], dtype=object)
        v = f.createVariable("v", "f4", ("stn",), fill_value=np.float32(-1))
        v[0:1] = [5.0]
        m = f.createVariable("m", "f4", ("stn",), fill_value=np.float32(-999))
        m.missing_value = np.float32(-999)
        m[0:1] = [7.0]
    with h5py.File(SCALES, "r+") as h:
        h["rec"].resize((7,))
        h["m"].attrs.modify("_FillValue", np.array([-5], dtype="f4"))
    with netCDF4.Dataset(SCALES) as f:
        f.set_auto_mask(False)
        dims = {name: len(d) for name, d in f.dimensions.items()}
        values = {name: v[:].tolist() for name, v in f.variables.items()}
    print(f"wrote {SCALES} ({SCALES.stat().st_size} B)")
    print("dimensions", dims)
    print("values", values)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

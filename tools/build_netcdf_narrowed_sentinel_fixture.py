#!/usr/bin/env python3
"""Build the fixtures for a `double` sentinel on a `float` variable (#2700).

The CF conventions give `_FillValue` and `missing_value` the type of their
data variable (Appendix A, type D), and `_FillValue` "the same type as its
variable" (2.5.1). A `double` sentinel on a `float` is then read as the
nearest `float`, which Fieldglass reports as a repair. One that rounds to
zero, or past the `float` range, is kept as stated and reported. Each
variable is a `float` on `(y, x)`, 2 by 2, so a `Session` lists it, and its
values below are in C order:

  * `fm`: stored 1e20, 1, -999.9 and 2 (as `float`s), with a `double`
    `missing_value` of 1e20 and -999.9. The decode masks the first entry,
    and the CF rule the second;
  * `fz`: stored 0, the largest `float`, 1 and 2, with a `double`
    `missing_value` of 1e-46 and 1e40. The first rounds to zero and the
    second past the `float` range, so neither is used and nothing is
    masked;
  * `fp`: stored 0.1, 1, 2 and 3 (as `float`s), with a `double`
    `scale_factor` of 2 and a `double` `missing_value` of 0.1. A packed
    variable's sentinel is in its packed type, the `float` stored;
  * `sf` and `sz`, which a writer other than netCDF-C adds (netCDF-C
    refuses a `_FillValue` of another type than its variable, NC_EBADTYPE):
    `sf` stored 1e20, 1, 9.96921e36 (netCDF's default `float` fill) and 2,
    with a `double` `_FillValue` of 1e20, so the narrowed fill is masked
    and the default fill is data; `sz` stored 0, 1, 9.96921e36 and 2,
    with a `double` `_FillValue` of 1e-46, which is not used, so the
    default fill is masked in its place and the 0 is data.

`netcdf_narrowed_sentinel_classic.nc` is a NETCDF3_CLASSIC file: netCDF4-python
writes `fm`, `fz` and `fp`, and scipy's `netcdf_file` appends `sf` and `sz`.
`netcdf4_narrowed_sentinel.nc` is a NetCDF-4 file: netCDF4-python writes
`fm`, `fz` and `fp`, and h5py adds `sf` and `sz` as contiguous datasets.

Run from the repo root (built with netCDF4-python 1.7.4, netCDF-C 4.9.3,
libhdf5 1.14.6, h5py 3.16.0, scipy 1.18.0), under a memory cap as every
HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf_narrowed_sentinel_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import h5py
import netCDF4
import numpy as np
from scipy.io import netcdf_file

DIR = Path("crates/fieldglass-netcdf/tests/fixtures")
CLASSIC = DIR / "netcdf_narrowed_sentinel_classic.nc"
NETCDF4 = DIR / "netcdf4_narrowed_sentinel.nc"

DEFAULT_FILL = 9.969209968386869e36
F32_MAX = float(np.finfo("f4").max)

FM = [1e20, 1.0, -999.9, 2.0]
FZ = [0.0, F32_MAX, 1.0, 2.0]
FP = [0.1, 1.0, 2.0, 3.0]
SF = [1e20, 1.0, DEFAULT_FILL, 2.0]
SZ = [0.0, 1.0, DEFAULT_FILL, 2.0]


def variables(f: netCDF4.Dataset) -> None:
    f.createDimension("y", 2)
    f.createDimension("x", 2)

    def var(name, values, attrs):
        # No `_FillValue`: netCDF-C would refuse a `double` one.
        v = f.createVariable(name, "f4", ("y", "x"), fill_value=False)
        # Written as stored: no mask or scale on the way in.
        v.set_auto_maskandscale(False)
        for key, value in attrs.items():
            v.setncattr(key, value)
        v[:] = np.array(values, dtype="f4").reshape(2, 2)

    var("fm", FM, {"missing_value": np.array([1e20, -999.9], "f8")})
    var("fz", FZ, {"missing_value": np.array([1e-46, 1e40], "f8")})
    var(
        "fp",
        FP,
        {"scale_factor": np.float64(2.0), "missing_value": np.float64(0.1)},
    )


def main() -> int:
    with netCDF4.Dataset(CLASSIC, "w", format="NETCDF3_CLASSIC") as f:
        variables(f)
    # scipy writes an attribute in its own NumPy type, whatever the
    # variable's, and keeps the file NETCDF3_CLASSIC.
    with netcdf_file(CLASSIC, "a", mmap=False) as f:
        for name, values, fill in [("sf", SF, 1e20), ("sz", SZ, 1e-46)]:
            v = f.createVariable(name, "f4", ("y", "x"))
            v[:] = np.array(values, dtype="f4").reshape(2, 2)
            v._attributes["_FillValue"] = np.array([fill], "f8")

    with netCDF4.Dataset(NETCDF4, "w", format="NETCDF4") as f:
        variables(f)
    with h5py.File(NETCDF4, "a") as h:
        for name, values, fill in [("sf", SF, 1e20), ("sz", SZ, 1e-46)]:
            d = h.create_dataset(
                name, data=np.array(values, "f4").reshape(2, 2), track_times=False
            )
            d.attrs["_FillValue"] = np.array([fill], "f8")

    for path in (CLASSIC, NETCDF4):
        print(f"wrote {path} ({path.stat().st_size} B)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

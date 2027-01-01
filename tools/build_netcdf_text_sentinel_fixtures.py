#!/usr/bin/env python3
"""Build netCDF files whose `missing_value` is stated as text (#2719).

Fieldglass reads a `_FillValue` or `missing_value` stated as text on a
numeric variable as the number the text holds, and its decode masks it as
its CF rule does. These files pin the two text forms a netCDF file has and
the one number an `f64` cannot hold:

  * `text_sentinel_cdf5.nc` (NETCDF3_64BIT_DATA): an `int64` `t` on `x` (4)
    of 2^53, 2^53 + 1, 1 and 2, whose `missing_value` is the `NC_CHAR` text
    `"9007199254740993"`, 2^53 + 1, which no `f64` holds;
  * `text_sentinel_netcdf4.nc` (NETCDF4): the same `t` with that
    `missing_value` as an `NC_STRING` (an HDF5 variable-length string,
    `setncattr_string`), `c`, the same with it as `NC_CHAR` (an HDF5
    fixed-length string), and a `short` `u` of -50, 0, 5000 and 10000
    whose `missing_value` is the `NC_STRING` `"5000"`.

It prints what netCDF4-python reads of each, for NOTICE.md.

Usage, from the repo root, with the pre-commit venv's `python3`, under the
memory cap every netCDF builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf_text_sentinel_fixtures.py
"""

from __future__ import annotations

import warnings
from pathlib import Path

import netCDF4
import numpy as np

OUT = Path(__file__).resolve().parent.parent / "crates/fieldglass-netcdf/tests/fixtures"
WIDE = np.array([2**53, 2**53 + 1, 1, 2], dtype="i8")
WIDE_TEXT = str(2**53 + 1)


def build_cdf5(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF3_64BIT_DATA") as f:
        f.createDimension("x", 4)
        t = f.createVariable("t", "i8", ("x",))
        t.set_auto_maskandscale(False)
        t[:] = WIDE
        t.setncattr("missing_value", WIDE_TEXT)


def build_netcdf4(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("x", 4)
        t = f.createVariable("t", "i8", ("x",), fill_value=False)
        t.set_auto_maskandscale(False)
        t[:] = WIDE
        t.setncattr_string("missing_value", WIDE_TEXT)
        c = f.createVariable("c", "i8", ("x",), fill_value=False)
        c.set_auto_maskandscale(False)
        c[:] = WIDE
        c.setncattr("missing_value", WIDE_TEXT)
        u = f.createVariable("u", "i2", ("x",), fill_value=False)
        u.set_auto_maskandscale(False)
        u[:] = np.array([-50, 0, 5000, 10000], dtype="i2")
        u.setncattr_string("missing_value", "5000")


def main() -> None:
    print(f"netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__})")
    for name, build in [
        ("text_sentinel_cdf5.nc", build_cdf5),
        ("text_sentinel_netcdf4.nc", build_netcdf4),
    ]:
        path = OUT / name
        path.unlink(missing_ok=True)
        build(path)
        print(f"{name} ({path.stat().st_size} B)")
        with netCDF4.Dataset(path) as f:
            for var, v in f.variables.items():
                with warnings.catch_warnings(record=True) as w:
                    warnings.simplefilter("always")
                    read = v[:]
                said = [str(x.message).replace("\n", " ") for x in w]
                cells = ["--" if m else x for x, m in zip(read.data.tolist(), np.ma.getmaskarray(read))]
                print(f"  {var} {v.dtype} missing_value={v.getncattr('missing_value')!r} -> {cells} {said}")


if __name__ == "__main__":
    main()

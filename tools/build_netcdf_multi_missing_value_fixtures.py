#!/usr/bin/env python3
"""Build netCDF files whose `missing_value` holds more than one value (#2782).

The raw read of a netCDF variable masks every `missing_value` entry, as the
physical read does. These files pin each form such an attribute takes:

  * `multi_missing_value_classic.nc` (NETCDF3_CLASSIC) and
    `multi_missing_value_netcdf4.nc` (NETCDF4), each with, on `x` (8):
      - `short` `t` whose `missing_value` is the `NC_CHAR` text `"1 2 3"`;
      - `short` `n` whose `missing_value` is the `short`s 1, 2 and 3;
      - `short` `u` with `_Unsigned = "true"` whose `missing_value` is the
        `int`s 65534 and 65535, the unsigned values of the stored -2 and -1;
      - `float` `f` whose `missing_value` is the `double`s 1e20 and 2.5,
        the first no `float`;
  * and in the NETCDF4 file, `short` `s` whose `missing_value` is the
    `NC_STRING` `"1 2"`.

Every `short` but `u` holds -50, 0, 1, 2, 3, 5000, -32767 and 7; `u` holds
-50, 0, -2, -1, 3, 5000, -32767 and 7, and `f` -50, 0, 1e20, 2.5, 3,
5000, 9.96921e36 and 7. None states a `_FillValue`, so the type's default
fill (-32767, 9.96921e36) is masked as well.

It prints what netCDF4-python reads of each, for NOTICE.md.

Usage, from the repo root, with the pre-commit venv's `python3`, under the
memory cap every netCDF builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf_multi_missing_value_fixtures.py
"""

from __future__ import annotations

import warnings
from pathlib import Path

import netCDF4
import numpy as np

OUT = Path(__file__).resolve().parent.parent / "crates/fieldglass-netcdf/tests/fixtures"
SHORTS = np.array([-50, 0, 1, 2, 3, 5000, -32767, 7], dtype="i2")
UNSIGNED = np.array([-50, 0, -2, -1, 3, 5000, -32767, 7], dtype="i2")
FLOATS = np.array([-50, 0, 1e20, 2.5, 3, 5000, 9.969209968386869e36, 7], dtype="f4")


def variable(f, name: str, dtype: str, data: np.ndarray):
    v = f.createVariable(name, dtype, ("x",), fill_value=False)
    v.set_auto_maskandscale(False)
    v[:] = data
    return v


def build(path: Path, fmt: str) -> None:
    with netCDF4.Dataset(path, "w", format=fmt) as f:
        f.createDimension("x", len(SHORTS))
        variable(f, "t", "i2", SHORTS).setncattr("missing_value", "1 2 3")
        variable(f, "n", "i2", SHORTS).setncattr("missing_value", np.array([1, 2, 3], dtype="i2"))
        u = variable(f, "u", "i2", UNSIGNED)
        u.setncattr("_Unsigned", "true")
        u.setncattr("missing_value", np.array([65534, 65535], dtype="i4"))
        variable(f, "f", "f4", FLOATS).setncattr("missing_value", np.array([1e20, 2.5], dtype="f8"))
        if fmt == "NETCDF4":
            variable(f, "s", "i2", SHORTS).setncattr_string("missing_value", "1 2")


def main() -> None:
    print(f"netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__})")
    for name, fmt in [
        ("multi_missing_value_classic.nc", "NETCDF3_CLASSIC"),
        ("multi_missing_value_netcdf4.nc", "NETCDF4"),
    ]:
        path = OUT / name
        path.unlink(missing_ok=True)
        build(path, fmt)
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

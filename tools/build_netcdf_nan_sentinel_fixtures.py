#!/usr/bin/env python3
"""Build netCDF files whose `_FillValue` or `missing_value` is NaN (#2788).

The raw read of a netCDF variable masks every NaN cell when a sentinel is
NaN, as the physical read and netCDF4-python do. These files pin it:

  * `nan_sentinel_classic.nc` (NETCDF3_CLASSIC) and `nan_sentinel_netcdf4.nc`
    (NETCDF4), each with, on `x` (4):
      - `float` `fv` with `_FillValue = NaN`, holding 1, NaN, 3, 4;
      - `double` `mv` with `missing_value = NaN`, holding 1, NaN, 3, 4;
      - `float` `nn` with `_FillValue = -999`, holding 1, NaN, 3, -999, whose
        NaN cell is data;
  * and in the NETCDF4 file, on the unlimited `t`, `float` `full` holding
    1, 2, 3, 4 and `float` `part` with `_FillValue = NaN`, written for the
    first two records only (1, 2), so a read of all four reads past its
    dataset's extent as the fill, NaN; and `double` `lat` (3) with
    `_FillValue = NaN` holding 10, NaN, 30, `double` `lon` (2) holding 0, 1,
    and `float` `field` on them, all ones.

It prints what netCDF4-python reads of each, for NOTICE.md.

Usage, from the repo root, with the pre-commit venv's `python3`, under the
memory cap every netCDF builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf_nan_sentinel_fixtures.py
"""

from __future__ import annotations

from pathlib import Path

import netCDF4
import numpy as np

OUT = Path(__file__).resolve().parent.parent / "crates/fieldglass-netcdf/tests/fixtures"
NAN_CELL = [1.0, np.nan, 3.0, 4.0]


def build(path: Path, fmt: str) -> None:
    with netCDF4.Dataset(path, "w", format=fmt) as f:
        f.createDimension("x", 4)
        for name, dtype, fill, data in [
            ("fv", "f4", np.float32(np.nan), NAN_CELL),
            ("mv", "f8", None, NAN_CELL),
            ("nn", "f4", np.float32(-999.0), [1.0, np.nan, 3.0, -999.0]),
        ]:
            v = f.createVariable(name, dtype, ("x",), fill_value=fill)
            v.set_auto_maskandscale(False)
            if name == "mv":
                v.setncattr("missing_value", np.float64(np.nan))
            v[:] = np.array(data, dtype=dtype)
        if fmt == "NETCDF4":
            f.createDimension("t", None)
            full = f.createVariable("full", "f4", ("t",), chunksizes=(4,))
            full.set_auto_maskandscale(False)
            full[:] = np.array([1.0, 2.0, 3.0, 4.0], dtype="f4")
            part = f.createVariable("part", "f4", ("t",), fill_value=np.float32(np.nan), chunksizes=(4,))
            part.set_auto_maskandscale(False)
            part[0:2] = np.array([1.0, 2.0], dtype="f4")
            # A latitude axis whose fill is NaN, as xarray writes a float
            # coordinate, holding a NaN: a slice on it is refused.
            f.createDimension("lat", 3)
            f.createDimension("lon", 2)
            lat = f.createVariable("lat", "f8", ("lat",), fill_value=np.float64(np.nan))
            lat.set_auto_maskandscale(False)
            lat.setncattr("units", "degrees_north")
            lat[:] = np.array([10.0, np.nan, 30.0])
            lon = f.createVariable("lon", "f8", ("lon",))
            lon.setncattr("units", "degrees_east")
            lon[:] = np.array([0.0, 1.0])
            field = f.createVariable("field", "f4", ("lat", "lon"))
            field[:] = np.ones((3, 2), dtype="f4")


def main() -> None:
    print(f"netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__})")
    for name, fmt in [
        ("nan_sentinel_classic.nc", "NETCDF3_CLASSIC"),
        ("nan_sentinel_netcdf4.nc", "NETCDF4"),
    ]:
        path = OUT / name
        path.unlink(missing_ok=True)
        build(path, fmt)
        print(f"{name} ({path.stat().st_size} B)")
        with netCDF4.Dataset(path) as f:
            for var, v in f.variables.items():
                if var == "part":
                    # The unlimited dimension is as long as `full`.
                    read = v[0:4]
                else:
                    read = v[:]
                cells = ["--" if m else x for x, m in zip(read.data.ravel().tolist(), np.ma.getmaskarray(read).ravel())]
                attrs = {a: v.getncattr(a) for a in v.ncattrs()}
                print(f"  {var} {v.dtype} {attrs} -> {cells}")


if __name__ == "__main__":
    main()

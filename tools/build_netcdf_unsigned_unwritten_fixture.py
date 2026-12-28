#!/usr/bin/env python3
"""Build the fixtures for the default fill of an `_Unsigned` variable (#2612).

A cell nobody wrote holds the netCDF default fill of the variable's stored
type, whatever `_Unsigned` says: a short holds -32767 (`NC_FILL_SHORT`),
which `_Unsigned = "true"` reads as 32769. netCDF4-python 1.7.6 masks it
(Unidata/netcdf4-python#1547, #1548); 1.7.5.1 and earlier read 32769. A byte
has no default fill masked in either. Each variable here states
`_Unsigned = "true"` and has no `_FillValue`:

  * `ub`, `us`, `ui` (and `ul` in the NetCDF-4 file): a byte, short, int
    (and int64) on `x` (4 cells) holding -1, 1 and 2 in the first three
    cells, with the last never written;
  * `ur`: a short on the unlimited `t`, written in records 0 and 1 while
    `w`, a signed short, is written in all four, so `ur` has two records
    nobody wrote. In the classic file the library fills them; in the
    NetCDF-4 file `ur`'s dataset stays two long, and a read past it gives
    the fill.

`netcdf_unsigned_unwritten_classic.nc` is NETCDF3_CLASSIC (no int64) and
`netcdf4_unsigned_unwritten.nc` is NetCDF-4.

Built with netCDF4-python 1.7.6 (netCDF-C 4.10.1, libhdf5 2.2.0), the
first release that masks this default, so the reads NOTICE.md records come
from the same library that wrote the files. That is newer than the
`netCDF4==1.7.4` the other builders and `tools/sentinel-requirements.txt`
pin, so it runs in a venv of its own. Run from the repo root, under a
memory cap as every HDF5 fixture builder is:

    python3 -m venv /path/to/venv
    /path/to/venv/bin/pip install netCDF4==1.7.6
    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        /path/to/venv/bin/python -I tools/build_netcdf_unsigned_unwritten_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import netCDF4
import numpy as np

DIR = Path("crates/fieldglass-netcdf/tests/fixtures")
CLASSIC = DIR / "netcdf_unsigned_unwritten_classic.nc"
NETCDF4 = DIR / "netcdf4_unsigned_unwritten.nc"


def variables(f: netCDF4.Dataset, netcdf4: bool) -> None:
    f.createDimension("x", 4)
    f.createDimension("t", None)
    for name, dtype in [("ub", "i1"), ("us", "i2"), ("ui", "i4")] + (
        [("ul", "i8")] if netcdf4 else []
    ):
        v = f.createVariable(name, dtype, ("x",))
        # Written as stored, with no `_FillValue`; cell 3 is left alone.
        v.set_auto_maskandscale(False)
        v.setncattr("_Unsigned", "true")
        v[0:3] = np.array([-1, 1, 2], dtype=dtype)
    ur = f.createVariable("ur", "i2", ("t",))
    ur.set_auto_maskandscale(False)
    ur.setncattr("_Unsigned", "true")
    w = f.createVariable("w", "i2", ("t",))
    w.set_auto_maskandscale(False)
    ur[0:2] = np.array([-1, 1], dtype="i2")
    w[0:4] = np.array([1, 2, 3, 4], dtype="i2")


def main() -> int:
    with netCDF4.Dataset(CLASSIC, "w", format="NETCDF3_CLASSIC") as f:
        variables(f, netcdf4=False)
    with netCDF4.Dataset(NETCDF4, "w", format="NETCDF4") as f:
        variables(f, netcdf4=True)
    print(
        f"netCDF4-python {netCDF4.__version__}, netCDF-C {netCDF4.__netcdf4libversion__},"
        f" libhdf5 {netCDF4.__hdf5libversion__}"
    )
    for path in (CLASSIC, NETCDF4):
        print(f"wrote {path} ({path.stat().st_size} B)")
        with netCDF4.Dataset(path) as f:
            for name, v in f.variables.items():
                read = v[:]
                cells = ["--" if m else int(x) for x, m in zip(read.data, np.ma.getmaskarray(read))]
                v.set_auto_maskandscale(False)
                print(f"  {name:3} {str(read.dtype):7} {cells}  stored {v[:].tolist()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

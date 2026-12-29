#!/usr/bin/env python3
"""Build ``netcdf_nug_byte_listed_classic.nc`` (#2632): netCDF `byte` grids
whose valid range is, or is not, one of unsigned bytes, for the
conformance suite's ``reads_as/nug_byte/`` cases (#2561, #2570).

The bytes of ``netcdf_nug_byte_classic.nc`` that a valid range makes
unsigned are 1-D or coordinates, which a variable listing does not offer,
so no recorded listing had a byte with no ``_Unsigned`` that reads as
``ubyte``. These are 2 x 2 data variables on ``y`` and ``x``, each holding
the stored -1, 0, 5 and -128, with ``short`` attributes as GDAL's netCDF
driver writes them on a byte band:

  * ``gdal`` — ``valid_range`` 0, 255. Reads as ``ubyte``.
  * ``minmax`` — ``valid_min`` 0, ``valid_max`` 255. ``ubyte``.
  * ``b200`` — ``valid_range`` 0, 200. ``ubyte``, so 255 (-1) is past it.
  * ``signed`` — ``valid_range`` -100, 100, a range of signed bytes. ``byte``.
  * ``plain`` — no attributes. ``byte``.
  * ``past`` — ``valid_range`` 0, 300, no range of bytes either way. ``byte``.

These are the variables ``classic_bytes`` builds in
``crates/fieldglass/tests/reads_as.rs``, which requires this file to list
and read as that one does.

Run from the repo root (built with netCDF4-python 1.7.4, netCDF-C 4.9.3),
under a memory cap as every netCDF fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf_nug_byte_listed_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import netCDF4
import numpy as np

OUT = Path("crates/fieldglass-netcdf/tests/fixtures/netcdf_nug_byte_listed_classic.nc")
STORED = [[-1, 0], [5, -128]]


def short(*values: int) -> np.ndarray:
    return np.array(values, "i2")


VARIABLES = [
    ("gdal", {"valid_range": short(0, 255)}),
    ("minmax", {"valid_min": np.int16(0), "valid_max": np.int16(255)}),
    ("b200", {"valid_range": short(0, 200)}),
    ("signed", {"valid_range": short(-100, 100)}),
    ("plain", {}),
    ("past", {"valid_range": short(0, 300)}),
]


def main() -> int:
    with netCDF4.Dataset(OUT, "w", format="NETCDF3_CLASSIC") as f:
        f.createDimension("y", 2)
        f.createDimension("x", 2)
        for name, attrs in VARIABLES:
            v = f.createVariable(name, "i1", ("y", "x"))
            # Written as stored: no `_FillValue`, scale or view on the way in.
            v.set_auto_maskandscale(False)
            for key, value in attrs.items():
                v.setncattr(key, value)
            v[:] = np.array(STORED, dtype="i1")
    print(f"wrote {OUT} ({OUT.stat().st_size} B)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Build the NetCDF-4 string-coordinate fixture and its oracle (#2273).

A station file whose coordinate variable is a string: ``station(station)``
holds the station names as variable-length strings (``NC_STRING``), and the
data variable ``v(station, x)`` is attached to it through ``DIMENSION_LIST``.
The reader declines a variable-length string dataset for its type, and before
#2273 it then read ``v``'s reference to it as damage: ``v`` came out on
``phony_dim_N`` axes with a note calling its record of dimensions damaged.

It carries, in this creation order:

  * ``station(station)``, a variable-length string coordinate variable,
  * ``x(x)``, a plain ``float`` coordinate variable,
  * ``v(station, x)``, a plain ``float`` data variable.

``station`` and ``x`` each carry ten attributes beside the dimension-scale
ones, the last a 5,000-byte ``comment``, so their attributes are in dense
storage with the comment a huge heap object. The reader's tests repoint a
scale's ``CLASS`` record at that object and claim it past the heap-object
cap, so the ``CLASS`` is not read for a cap rather than for damage.

The sibling oracle JSON is what netCDF4-python reads back: each dimension's
length and each variable's ordered dimensions.

Run from the repo root (needs ``netCDF4``):

    python3 tools/build_netcdf4_string_coordinate_fixture.py
"""

from __future__ import annotations

import json
from pathlib import Path

import netCDF4
import numpy as np

FIXTURES_DIR = Path("crates/fieldglass-netcdf/tests/fixtures")
NAME = "netcdf4_string_coordinate.nc"

STATIONS = ["alpha", "bravo", "charlie"]
X_VALUES = [0.0, 1.0, 2.0, 3.0]


def build(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("station", len(STATIONS))
        f.createDimension("x", len(X_VALUES))

        station = f.createVariable("station", str, ("station",))
        station.long_name = "station name"
        x = f.createVariable("x", "f4", ("x",))
        x.units = "m"
        # Past eight attributes libhdf5 keeps an object's attributes in dense
        # storage, and a comment past the heap's 4 KB managed-object size is
        # a huge object there: what the reader's heap-object cap is tested on.
        for scale in (station, x):
            for i in range(8):
                scale.setncattr(f"attr_{i}", f"value {i}")
            scale.comment = "a long comment. " * 312 + "end"
        v = f.createVariable("v", "f4", ("station", "x"))
        v.units = "1"

        station[:] = np.array(STATIONS, dtype=object)
        x[:] = np.array(X_VALUES, dtype="f4")
        v[:] = np.arange(len(STATIONS) * len(X_VALUES), dtype="f4").reshape(
            len(STATIONS), len(X_VALUES)
        )

        f.title = "fieldglass NetCDF-4 string-coordinate fixture"


def oracle(path: Path) -> dict:
    with netCDF4.Dataset(path, "r") as f:
        return {
            "source": (
                f"netCDF4 {netCDF4.__version__} "
                f"(libnetcdf {netCDF4.__netcdf4libversion__}, "
                f"HDF5 {netCDF4.__hdf5libversion__})"
            ),
            "format": f.data_model,
            "dimensions": [
                {"name": name, "length": len(dim), "unlimited": dim.isunlimited()}
                for name, dim in f.dimensions.items()
            ],
            "variables": [
                {"name": name, "dimensions": list(var.dimensions)}
                for name, var in f.variables.items()
            ],
            "station": [str(s) for s in f.variables["station"][:]],
        }


def main() -> int:
    if not FIXTURES_DIR.is_dir():
        raise SystemExit("run from the repo root")
    path = FIXTURES_DIR / NAME
    build(path)
    data = oracle(path)
    (FIXTURES_DIR / f"{NAME}.oracle.json").write_text(
        json.dumps(data, indent=2) + "\n", encoding="utf-8"
    )
    size = path.stat().st_size
    print(f"wrote {path} ({size} B) + oracle [{data['format']}, {data['source']}]")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

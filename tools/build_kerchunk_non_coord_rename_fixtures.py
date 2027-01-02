#!/usr/bin/env python3
"""Build two plain HDF5 files with an `_nc4_non_coord_` dataset, their
netCDF4-python oracles and their kerchunk references (#2833).

A reference renames such an array as netCDF-C's `read_var` does (#2768).
These are the two cases where that rename went wrong:

  * `non_coord_phony_order.h5`: no dimension scales, and the datasets
    `_nc4_non_coord_z` (5 values, 1 to 5), `a` (4, 11 to 14) and `m` (6,
    21 to 26). netCDF-C numbers anonymous axes in the order it reads the
    datasets, which is their HDF5 names' order, so `z` is on
    `phony_dim_0`, `a` on `phony_dim_1` and `m` on `phony_dim_2`. The
    renamed `z` sorts last, and must not take the last number;
  * `non_coord_dropped_coordinate.h5`: the dimension scale `x` (3 values,
    `NAME` "x", in `degrees_east`) that is never written, the scale `y`
    (10 and 20, in `degrees_north`), `_nc4_non_coord_x` (7, 8, 9) on `x`,
    and `v(y, x)` (0 to 5). `x` is a coordinate variable, as its `NAME` is
    not netCDF-C's pure-dimension marker, so netCDF-C keeps
    `_nc4_non_coord_x` beside it. kerchunk 0.2.10 drops a dimension scale
    with no allocated chunk (`kerchunk/hdf.py`: `if
    h5py.h5ds.is_scale(h5obj.id) and not cinfo: return`), so the
    reference has no `x`, and `_nc4_non_coord_x` must not take its place.

Each `<name>.oracle.json` beside its file is what netCDF4-python reads:
each variable's dimensions and values, masked values as null.

Each reference is kerchunk 0.2.10's `SingleHdf5ToZarr` output, with inline
threshold 0 and the URL moved to a template `u` holding the bare file name.
All of it is written to `crates/fieldglass/tests/fixtures/kerchunk_netcdf/`.

Run from the repo root (needs h5py, netCDF4, numpy and kerchunk), under the
memory cap every HDF5 builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_kerchunk_non_coord_rename_fixtures.py
"""

from __future__ import annotations

import json
from pathlib import Path

import h5py
import kerchunk
import netCDF4
import numpy as np
from kerchunk.hdf import SingleHdf5ToZarr

DIR = Path("crates/fieldglass/tests/fixtures/kerchunk_netcdf")
PHONY_ORDER = DIR / "non_coord_phony_order.h5"
DROPPED = DIR / "non_coord_dropped_coordinate.h5"

EXPECTED_KERCHUNK = "0.2.10"
# The fixed libver keeps the bytes stable across h5py releases.
LIBVER = ("earliest", "v108")


def write_phony_order(path: Path) -> None:
    with h5py.File(path, "w", libver=LIBVER) as f:
        f.create_dataset("_nc4_non_coord_z", data=np.arange(1, 6, dtype="<f4"))
        f.create_dataset("a", data=np.arange(11, 15, dtype="<f4"))
        f.create_dataset("m", data=np.arange(21, 27, dtype="<f4"))


def write_dropped(path: Path) -> None:
    with h5py.File(path, "w", libver=LIBVER) as f:
        # Never written, so libhdf5 allocates it no storage.
        x = f.create_dataset("x", shape=(3,), dtype="<f4")
        x.make_scale("x")
        x.attrs["units"] = "degrees_east"
        y = f.create_dataset("y", data=np.array([10, 20], dtype="<f4"))
        y.make_scale("y")
        y.attrs["units"] = "degrees_north"
        stripped = f.create_dataset("_nc4_non_coord_x", data=np.array([7, 8, 9], dtype="<f4"))
        stripped.dims[0].attach_scale(x)
        v = f.create_dataset("v", data=np.arange(6, dtype="<f4").reshape(2, 3))
        v.dims[0].attach_scale(y)
        v.dims[1].attach_scale(x)


def values(var: netCDF4.Variable) -> list:
    data = var[...]
    flat = np.ma.getdata(data).ravel().tolist()
    mask = np.ma.getmaskarray(data).ravel().tolist()
    return [None if m else x for x, m in zip(flat, mask)]


def oracle(path: Path) -> dict:
    source = (
        f"netCDF4 {netCDF4.__version__} "
        f"(libnetcdf {netCDF4.__netcdf4libversion__}, "
        f"HDF5 {netCDF4.__hdf5libversion__})"
    )
    with netCDF4.Dataset(path, "r") as f:
        dimensions = [{"name": name, "length": len(dim)} for name, dim in f.dimensions.items()]
        variables = [
            {"name": name, "dimensions": list(var.dimensions), "values": values(var)}
            for name, var in f.variables.items()
        ]
    return {"source": source, "dimensions": dimensions, "variables": variables}


def translate(path: Path) -> dict:
    url = str(path)
    with open(path, "rb") as f:
        refs = SingleHdf5ToZarr(f, url, inline_threshold=0).translate()
    for key, value in refs["refs"].items():
        if isinstance(value, list):
            assert value[0] == url, (key, value)
            value[0] = "{{u}}"
    refs["templates"] = {"u": path.name}
    return refs


def main() -> int:
    if not DIR.is_dir():
        raise SystemExit("run from the repo root")
    if kerchunk.__version__ != EXPECTED_KERCHUNK:
        raise SystemExit(f"kerchunk {kerchunk.__version__}, expected {EXPECTED_KERCHUNK}")
    for path, write in ((PHONY_ORDER, write_phony_order), (DROPPED, write_dropped)):
        write(path)
        data = oracle(path)
        oracle_path = path.with_name(f"{path.name}.oracle.json")
        oracle_path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        refs = translate(path)
        refs_path = path.with_name(f"{path.name}.kerchunk.json")
        refs_path.write_text(json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8")
        print(f"wrote {path} ({path.stat().st_size} B), its oracle and {refs_path}")
        print(f"  [{data['source']}]")
        for var in data["variables"]:
            print(f"  netCDF4-python {var['name']} {var['dimensions']} = {var['values']}")
        arrays = sorted(k[: -len("/.zarray")] for k in refs["refs"] if k.endswith("/.zarray"))
        for array in arrays:
            attrs = json.loads(refs["refs"][f"{array}/.zattrs"])
            print(f"  kerchunk {array} {attrs.get('_ARRAY_DIMENSIONS')}")
    print(f"h5py {h5py.__version__} (HDF5 {h5py.version.hdf5_version}), kerchunk {kerchunk.__version__}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Build a nested-group NetCDF-4 file and kerchunk's reference to it, for #2751.

kerchunk 0.2.10's `SingleHdf5ToZarr` names the axis of a dataset that has a
dimension scale attached after the scale's HDF5 path, less its leading `/`
(`kerchunk/hdf.py`, `_get_array_dims`: `dset.dims[n][0].name[1:]`), and a
dimension scale after its own path. So a variable in a subgroup that uses a
dimension of the root group states the root's bare name, `t`, and one that
uses a dimension of its own group, or of a group between, states the path,
`g/y`. This writes `nested_group_dimensions.nc`, NetCDF-4 from
netCDF4-python:

  * the root: `t`, unlimited, and `x` (3); the coordinates `t` (10, 20),
    written for 2 records, and `x` (1, 2, 3); `v` (t, x) written for 2
    records (1 to 6);
  * the group `g`: `y` (2), with the coordinate `g/y` (100, 200), and `z`
    (4), which has no coordinate variable, so netCDF-C writes it as a
    dimension scale that holds no data, which kerchunk leaves out; `q` (t)
    written for 3 records (7, 8, 9), which makes `t` 3 long; `w` (y, x)
    (11 to 16); `u` (z, x) (21 to 32);
  * the group `g/h`: `r` (y, t), on `g`'s `y` and the root's `t`, written
    for 3 records (41 to 46).

The reference is written beside the file as `<file>.kerchunk.json`, with
inline threshold 0 and the URL moved to a template `u` holding the bare file
name, as `tools/build_kerchunk_phony_dims_fixtures.py` writes its
references.

It prints what netCDF4-python (netCDF-C) reads from the file, and what
kerchunk states for each array, for NOTICE.md.

Usage, from the repo root, in the pre-commit venv (kerchunk 0.2.10, zarr
3.3.0, h5py 3.16.0, netCDF4-python 1.7.4), under the memory cap every HDF5
builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_kerchunk_nested_groups_fixture.py
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

import h5py
import kerchunk
import netCDF4
import numpy as np
import zarr
from kerchunk.hdf import SingleHdf5ToZarr

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
NC = OUT / "nested_group_dimensions.nc"

EXPECTED_KERCHUNK = "0.2.10"


def write_nc(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("t", None)
        f.createDimension("x", 3)
        t = f.createVariable("t", "f8", ("t",))
        x = f.createVariable("x", "f8", ("x",))
        x[:] = np.array([1, 2, 3], dtype="f8")
        v = f.createVariable("v", "f4", ("t", "x"))
        v[0:2, :] = (np.arange(6, dtype="f4") + 1).reshape(2, 3)
        t[0:2] = np.array([10, 20], dtype="f8")
        g = f.createGroup("g")
        g.createDimension("y", 2)
        g.createDimension("z", 4)
        y = g.createVariable("y", "f8", ("y",))
        y[:] = np.array([100, 200], dtype="f8")
        q = g.createVariable("q", "f4", ("t",))
        q[0:3] = np.array([7, 8, 9], dtype="f4")
        w = g.createVariable("w", "f4", ("y", "x"))
        w[:] = (np.arange(6, dtype="f4") + 11).reshape(2, 3)
        u = g.createVariable("u", "f4", ("z", "x"))
        u[:] = (np.arange(12, dtype="f4") + 21).reshape(4, 3)
        h = g.createGroup("h")
        r = h.createVariable("r", "f4", ("y", "t"))
        r[:, 0:3] = (np.arange(6, dtype="f4") + 41).reshape(2, 3)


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


def show(values) -> list:
    data = np.ma.getdata(values).ravel().tolist()
    mask = np.ma.getmaskarray(values).ravel().tolist()
    return ["_" if m else x for x, m in zip(data, mask)]


def walk(group, prefix: str = ""):
    yield prefix, group
    for name, child in group.groups.items():
        yield from walk(child, f"{prefix}{name}/")


def report(path: Path, refs: dict) -> None:
    print(f"{path.name} ({path.stat().st_size} B)")
    with netCDF4.Dataset(path) as f:
        for prefix, group in walk(f):
            dims = {name: (len(d), d.isunlimited()) for name, d in group.dimensions.items()}
            print(f"  netCDF4-python /{prefix} dimensions {dims}")
            for name, v in group.variables.items():
                # The group each dimension of the variable belongs to, as
                # netCDF-C resolves it.
                homes = [d.group().path for d in v.get_dims()]
                print(
                    f"  netCDF4-python /{prefix}{name} {v.dimensions} in {homes}"
                    f" {v.shape} {show(v[...])}"
                )
    for key in sorted(refs["refs"]):
        if key.endswith(".zattrs"):
            attrs = json.loads(refs["refs"][key])
            zarray = json.loads(refs["refs"].get(key.replace(".zattrs", ".zarray"), "{}"))
            print(
                f"  kerchunk {key[: -len('/.zattrs')] or '/'}"
                f" _ARRAY_DIMENSIONS {attrs.get('_ARRAY_DIMENSIONS')}"
                f" shape {zarray.get('shape')} chunks {zarray.get('chunks')}"
            )


def main() -> int:
    if kerchunk.__version__ != EXPECTED_KERCHUNK:
        print(
            f"kerchunk {kerchunk.__version__} is not the {EXPECTED_KERCHUNK} the "
            "committed documents were built with; NOTICE.md names the version",
            file=sys.stderr,
        )
        return 1
    print(
        f"kerchunk {kerchunk.__version__}, zarr {zarr.__version__}, h5py {h5py.__version__},"
        f" netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__},"
        f" libhdf5 {netCDF4.__hdf5libversion__})"
    )
    OUT.mkdir(parents=True, exist_ok=True)
    write_nc(NC)
    refs = translate(NC)
    (OUT / f"{NC.name}.kerchunk.json").write_text(
        json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
    )
    report(NC, refs)
    return 0


if __name__ == "__main__":
    sys.exit(main())

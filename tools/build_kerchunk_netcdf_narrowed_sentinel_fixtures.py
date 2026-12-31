#!/usr/bin/env python3
"""Build kerchunk's reference to the #2700 NetCDF-4 fixture.

`fieldglass-netcdf/tests/fixtures/netcdf4_narrowed_sentinel.nc` holds float
variables with `double` sentinels (`tools/build_netcdf_narrowed_sentinel_fixture.py`).
This runs kerchunk 0.2.10's `SingleHdf5ToZarr` over it and writes the
reference as `crates/fieldglass/tests/fixtures/kerchunk_netcdf/
netcdf4_narrowed_sentinel.nc.kerchunk.json`, with the URL moved to a
template `u` holding the bare file name and every chunk a byte range
(inline threshold 0), as `tools/build_kerchunk_netcdf_default_fill_fixtures.py`
writes its references.

kerchunk keeps a `missing_value` in `.zattrs` as stated, and moves a
`_FillValue` into the array's `fill_value`, cast to the data type: `sf`'s
1e20 is written as 1.0000000200408773e20 and `sz`'s 1e-46 as 0.0.

The classic fixture has no reference: kerchunk 0.2.10's `NetCDF3ToZarr`
takes a variable's `missing_value` as its `fill_value` with `float()`,
which raises `TypeError` on `fm`'s two entries. This builder tries it, and
prints the error.

It prints what netCDF4-python reads from the file and what zarr-python
reads through the reference (kerchunk's own read), for NOTICE.md.

Usage, from the repo root, in the venv
`tools/build_kerchunk_netcdf_default_fill_fixtures.py` names (kerchunk
0.2.10, zarr 3.3.0, h5py 3.16.0, netCDF4-python 1.7.6), under the memory cap
every HDF5 builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        target/kvenv/venv/bin/python -I tools/build_kerchunk_netcdf_narrowed_sentinel_fixtures.py
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

import fsspec
import h5py
import kerchunk
import netCDF4
import numpy as np
import zarr
from kerchunk.hdf import SingleHdf5ToZarr
from kerchunk.netCDF3 import NetCDF3ToZarr

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
FIXTURES = ROOT / "crates/fieldglass-netcdf/tests/fixtures"
NETCDF4 = FIXTURES / "netcdf4_narrowed_sentinel.nc"
CLASSIC = FIXTURES / "netcdf_narrowed_sentinel_classic.nc"

EXPECTED_KERCHUNK = "0.2.10"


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


def through_reference(refs: dict, folder: Path) -> dict:
    refs = json.loads(json.dumps(refs))
    url = str(folder / refs["templates"]["u"])
    for value in refs["refs"].values():
        if isinstance(value, list):
            value[0] = url
    del refs["templates"]
    fs = fsspec.filesystem("reference", fo=refs, remote_protocol="file")
    store = zarr.storage.FsspecStore(fs, read_only=True, path="")
    group = zarr.open_group(store, mode="r", zarr_format=2)
    return {
        name: (array.metadata.fill_value, np.asarray(array[...]).ravel().tolist())
        for name, array in group.arrays()
    }


def main() -> int:
    if kerchunk.__version__ != EXPECTED_KERCHUNK:
        print(
            f"kerchunk {kerchunk.__version__} is not the {EXPECTED_KERCHUNK} the "
            "committed document was built with; NOTICE.md names the version",
            file=sys.stderr,
        )
        return 1
    print(
        f"kerchunk {kerchunk.__version__}, zarr {zarr.__version__}, h5py {h5py.__version__},"
        f" netCDF4-python {netCDF4.__version__}"
    )
    try:
        NetCDF3ToZarr(str(CLASSIC), inline_threshold=0).translate()
        print(f"{CLASSIC.name}: kerchunk translated it; this builder expects it not to")
        return 1
    except TypeError as e:
        print(f"{CLASSIC.name}: NetCDF3ToZarr refuses it: TypeError: {e}")
    refs = translate(NETCDF4)
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / f"{NETCDF4.name}.kerchunk.json").write_text(
        json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
    )
    with netCDF4.Dataset(NETCDF4) as f:
        direct = {
            name: [
                "--" if m else x
                for x, m in zip(v[:].data.ravel().tolist(), np.ma.getmaskarray(v[:]).ravel())
            ]
            for name, v in f.variables.items()
        }
    for name, (fill, values) in through_reference(refs, NETCDF4.parent).items():
        print(f"  {name} file {direct[name]}  reference {values}  fill_value {fill!r}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

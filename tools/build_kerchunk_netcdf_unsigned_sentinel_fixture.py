#!/usr/bin/env python3
"""Build kerchunk's reference to the #2550 NetCDF-4 `_Unsigned` fixture (#2718).

`fieldglass-netcdf/tests/fixtures/netcdf4_unsigned.nc` holds `_Unsigned`
shorts (`tools/build_netcdf_unsigned_fixture.py`), among them `mvu`, whose
`missing_value` is an `int` 65534, the unsigned value of its stored -2, and
`hf`, whose `_FillValue` is an `int` 65535. This runs kerchunk 0.2.10's
`SingleHdf5ToZarr` over it and writes the reference as
`crates/fieldglass/tests/fixtures/kerchunk_netcdf/netcdf4_unsigned.nc.kerchunk.json`,
with the URL moved to a template `u` holding the bare file name and every
chunk a byte range (inline threshold 0), as
`tools/build_kerchunk_netcdf_default_fill_fixtures.py` writes its references.

kerchunk keeps `mvu`'s `missing_value` in `.zattrs` as stated, 65534, with
`fill_value: null`, and moves `hf`'s `_FillValue` into the array's
`fill_value`, cast to `<i2`, so -1, with no `_FillValue` left in `.zattrs`.

The classic fixture `netcdf_unsigned_classic.nc` has no reference: kerchunk
0.2.10's `NetCDF3ToZarr` takes `mvu`'s `missing_value` as its `fill_value`,
and zarr-python 3.3.0 refuses 65534 for an `int16` with `OverflowError`.
This builder tries it, and prints the error.

It prints what netCDF4-python reads from the file, what zarr-python reads
through the reference (kerchunk's own read) and what xarray reads through
it, for NOTICE.md.

Usage, from the repo root, in a venv with kerchunk 0.2.10, zarr 3.3.0,
h5py 3.16.0, netCDF4-python and xarray, under the memory cap every HDF5
builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_kerchunk_netcdf_unsigned_sentinel_fixture.py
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
import xarray as xr
import zarr
from kerchunk.hdf import SingleHdf5ToZarr
from kerchunk.netCDF3 import NetCDF3ToZarr

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
FIXTURES = ROOT / "crates/fieldglass-netcdf/tests/fixtures"
NETCDF4 = FIXTURES / "netcdf4_unsigned.nc"
CLASSIC = FIXTURES / "netcdf_unsigned_classic.nc"
VARIABLES = ("mvu", "hf")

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


def resolved(refs: dict, folder: Path) -> dict:
    """The reference with its template resolved into `folder`."""
    refs = json.loads(json.dumps(refs))
    url = str(folder / refs["templates"]["u"])
    for value in refs["refs"].values():
        if isinstance(value, list):
            value[0] = url
    del refs["templates"]
    return refs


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
        f" netCDF4-python {netCDF4.__version__}, xarray {xr.__version__}"
    )
    try:
        NetCDF3ToZarr(str(CLASSIC), inline_threshold=0).translate()
        print(f"{CLASSIC.name}: kerchunk translated it; this builder expects it not to")
        return 1
    except OverflowError as e:
        print(f"{CLASSIC.name}: NetCDF3ToZarr refuses it: OverflowError: {e}")
    refs = translate(NETCDF4)
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / f"{NETCDF4.name}.kerchunk.json").write_text(
        json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
    )
    with netCDF4.Dataset(NETCDF4) as f:
        direct = {
            name: [
                "--" if m else x
                for x, m in zip(f[name][:].data.tolist(), np.ma.getmaskarray(f[name][:]))
            ]
            for name in VARIABLES
        }
    fs = fsspec.filesystem("reference", fo=resolved(refs, NETCDF4.parent), remote_protocol="file")
    group = zarr.open_group(
        zarr.storage.FsspecStore(fs, read_only=True, path=""), mode="r", zarr_format=2
    )
    for name in VARIABLES:
        array = group[name]
        others = [k for k, _ in group.arrays() if k != name]
        through = xr.open_dataset(
            fs.get_mapper(""), engine="zarr", consolidated=False, zarr_format=2,
            drop_variables=others,
        )[name].values.tolist()
        print(
            f"  {name} file {direct[name]}  reference {np.asarray(array[...]).tolist()}"
            f"  fill_value {array.metadata.fill_value!r}  attributes {dict(array.attrs)}"
            f"  xarray {through}"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Build kerchunk references whose CF attributes kerchunk rewrote (#2719).

kerchunk 0.2.10's `NetCDF3ToZarr` writes every variable attribute but
`scale_factor` and `add_offset` as `str()` of the value scipy read, so a
`short` `valid_range` of 0 and 10000 arrives as the text `"[    0 10000]"`.
It also drops `_FillValue` and `missing_value` from the attributes and puts
one of them in the array's `fill_value`: `missing_value` when the variable
has one, else `_FillValue`. A variable that states both loses its
`_FillValue`.

This runs kerchunk itself over two committed `fieldglass-netcdf` fixtures,
unchanged, so the documents are kerchunk's own output:

  * `cf_packed_data.nc`: a `short` `temp` with `_FillValue` -9999, scale
    and offset, and `valid_range` 0 to 10000;
  * `missing_value_classic.nc`: a `short` `temp` with `_FillValue` -9999
    and `missing_value` -8888.

Each document is written to `crates/fieldglass/tests/fixtures/kerchunk_netcdf/`
as `<file>.kerchunk.json`. The inline threshold is 0, so every chunk is a
byte range of the file. The one edit: kerchunk writes the URL it was given
into every range, and the builder moves it to a template `u` holding the
bare file name, so a test inserts the file under that name.

It prints, per variable, what netCDF4-python reads from the file and what
zarr-python reads through the reference (kerchunk's own read, which applies
no CF attribute), for NOTICE.md.

Usage, from the repo root, with the pre-commit venv's `python3` (kerchunk
0.2.10, zarr 3.3.0, netCDF4 1.7.4), under the memory cap every netCDF
builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_kerchunk_netcdf_text_attribute_fixtures.py
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

import fsspec
import kerchunk
import netCDF4
import numpy as np
import zarr
from kerchunk.netCDF3 import NetCDF3ToZarr

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
NETCDF_FIXTURES = ROOT / "crates/fieldglass-netcdf/tests/fixtures"

EXPECTED_KERCHUNK = "0.2.10"
SOURCES = ["cf_packed_data.nc", "missing_value_classic.nc"]


def translate(path: Path) -> dict:
    url = str(path)
    refs = NetCDF3ToZarr(url, inline_threshold=0).translate()
    # Move the URL into a template holding the bare file name.
    for key, value in refs["refs"].items():
        if isinstance(value, list):
            assert value[0] == url, (key, value)
            value[0] = "{{u}}"
    refs["templates"] = {"u": path.name}
    return refs


def through_reference(refs: dict, folder: Path) -> dict:
    """Every array as zarr-python reads it over fsspec's reference
    filesystem, the template resolved into `folder`."""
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
        name: (array.metadata.fill_value, dict(array.attrs), np.asarray(array[...]).tolist())
        for name, array in group.arrays()
    }


def from_file(path: Path) -> dict:
    out = {}
    with netCDF4.Dataset(path) as f:
        for name, v in f.variables.items():
            read = v[:]
            out[name] = [
                "--" if m else x
                for x, m in zip(read.data.ravel().tolist(), np.ma.getmaskarray(read).ravel())
            ]
    return out


def main() -> int:
    if kerchunk.__version__ != EXPECTED_KERCHUNK:
        print(
            f"kerchunk {kerchunk.__version__} is not the {EXPECTED_KERCHUNK} the "
            "committed documents were built with; NOTICE.md names the version",
            file=sys.stderr,
        )
        return 1
    print(
        f"kerchunk {kerchunk.__version__}, zarr {zarr.__version__},"
        f" netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__})"
    )
    OUT.mkdir(parents=True, exist_ok=True)
    for name in SOURCES:
        path = NETCDF_FIXTURES / name
        refs = translate(path)
        (OUT / f"{name}.kerchunk.json").write_text(
            json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
        )
        print(f"{name} ({path.stat().st_size} B)")
        direct = from_file(path)
        for var, (fill, attrs, values) in through_reference(refs, path.parent).items():
            if var in direct:
                print(f"  {var:4} file {direct[var]}")
                print(f"       reference {values}  fill_value {fill!r}  attrs {attrs}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

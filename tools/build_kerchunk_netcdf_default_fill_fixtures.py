#!/usr/bin/env python3
"""Build kerchunk references to netCDF cells nobody wrote (#2649).

A netCDF variable with no `_FillValue` holds the default fill of its type in
a cell nobody wrote (NUG "Fill Values"): 9.969209968386869e36 for a float,
-32767 for a short. Opened as a file, Fieldglass masks it (#2496, and #2612
for `_Unsigned`). kerchunk 0.2.10 writes `fill_value: null` and no
`_FillValue` for such a variable (`NetCDF3ToZarr` and `SingleHdf5ToZarr`
both), so through the reference the fill reads as data.

This writes two small files and runs kerchunk itself over them and over the
two committed `_Unsigned` fixtures of #2612, so the documents are kerchunk's
own output:

  * `default_fill_classic.nc` (NETCDF3_CLASSIC) and `default_fill_netcdf4.nc`
    (NETCDF4): a float `t` on `x` (4 cells), `t[0:3] = 1, 2, 3`, cell 3
    never written, no `_FillValue`;
  * `fieldglass-netcdf/tests/fixtures/netcdf_unsigned_unwritten_classic.nc`
    and `netcdf4_unsigned_unwritten.nc`, unchanged (their `NOTICE.md`).

Each document is written beside the files as `<file>.kerchunk.json`. The
inline thresholds are 0, so every chunk is a byte range of the file rather
than its bytes inlined (kerchunk's defaults would inline chunks this small,
which reads the same values). The one edit: kerchunk writes the URL it was
given into every range, and the builder moves it to a template `u` holding
the bare file name, the form `kerchunk_grib/` uses, so a test inserts the
file under that name.

It prints, per variable, what netCDF4-python reads from the file and what
zarr-python reads through the reference (kerchunk's own read), for NOTICE.md.

Usage, from the repo root, in a venv of its own (not the pre-commit venv),
under the memory cap every HDF5 builder runs under:

    python3 -m venv target/kvenv/venv
    target/kvenv/venv/bin/pip install kerchunk==0.2.10 netCDF4==1.7.6 \\
        h5py==3.16.0 zarr==3.3.0 fsspec scipy
    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        target/kvenv/venv/bin/python -I tools/build_kerchunk_netcdf_default_fill_fixtures.py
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
NETCDF_FIXTURES = ROOT / "crates/fieldglass-netcdf/tests/fixtures"

EXPECTED_KERCHUNK = "0.2.10"


def write_default_fill(path: Path, fmt: str) -> None:
    with netCDF4.Dataset(path, "w", format=fmt) as f:
        f.createDimension("x", 4)
        t = f.createVariable("t", "f4", ("x",))
        t[0:3] = np.array([1, 2, 3], dtype="f4")


def translate(path: Path, classic: bool) -> dict:
    url = str(path)
    if classic:
        refs = NetCDF3ToZarr(url, inline_threshold=0).translate()
    else:
        with open(path, "rb") as f:
            refs = SingleHdf5ToZarr(f, url, inline_threshold=0).translate()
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
        name: (array.metadata.fill_value, np.asarray(array[...]).tolist())
        for name, array in group.arrays()
    }


def from_file(path: Path) -> dict:
    out = {}
    with netCDF4.Dataset(path) as f:
        for name, v in f.variables.items():
            read = v[:]
            out[name] = ["--" if m else x for x, m in zip(read.data.tolist(), np.ma.getmaskarray(read))]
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
        f"kerchunk {kerchunk.__version__}, zarr {zarr.__version__}, h5py {h5py.__version__},"
        f" netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__},"
        f" libhdf5 {netCDF4.__hdf5libversion__})"
    )
    OUT.mkdir(parents=True, exist_ok=True)
    classic = OUT / "default_fill_classic.nc"
    nc4 = OUT / "default_fill_netcdf4.nc"
    write_default_fill(classic, "NETCDF3_CLASSIC")
    write_default_fill(nc4, "NETCDF4")
    sources = [
        (classic, True),
        (nc4, False),
        (NETCDF_FIXTURES / "netcdf_unsigned_unwritten_classic.nc", True),
        (NETCDF_FIXTURES / "netcdf4_unsigned_unwritten.nc", False),
    ]
    for path, is_classic in sources:
        refs = translate(path, is_classic)
        (OUT / f"{path.name}.kerchunk.json").write_text(
            json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
        )
        print(f"{path.name} ({path.stat().st_size} B)")
        direct = from_file(path)
        for name, (fill, values) in through_reference(refs, path.parent).items():
            if name in direct:
                print(f"  {name:3} file {direct[name]}  reference {values}  fill_value {fill!r}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

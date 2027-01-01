#!/usr/bin/env python3
"""Build a plain HDF5 file, a classic netCDF one, and kerchunk's references
to them, for #2777.

kerchunk 0.2.10's `SingleHdf5ToZarr` writes a dataset of a plain HDF5 file
(one with no `_Netcdf4` attribute) with its HDF5 fill value as the array's
`fill_value` (`kerchunk/hdf.py`, `_translator`). h5py sets none by default,
so that is HDF5's default of all zero bytes, 0. A numeric `_FillValue`
attribute is moved into the `fill_value` and dropped (`_transfer_attrs`
strips a numpy one); a text one is kept as text. This writes
`plain_hdf5_fill.h5`, from h5py, with no dimension scales:

  * `g/b` (3 x 4, int32, 0 to 11): no fill value set, so the reference's
    `fill_value` is 0 and it states no `_FillValue`. The file keeps the
    stored 0 as a value;
  * `n` (4, int16, -1, 0, 1, 2): h5py `fillvalue=-1`, so the reference's
    `fill_value` is -1, which it cannot tell from a `_FillValue`;
  * `t` (4, float32, 0 to 3): the text attribute `_FillValue` `"0"`, which
    kerchunk keeps, so the reference states a `_FillValue`;
  * `z` (4, float32, 0 to 3): a numeric `_FillValue` of 0, which kerchunk
    moves into the `fill_value`, as it does a NetCDF-4 variable's.

kerchunk 0.2.10's `NetCDF3ToZarr` moves a classic variable's
`missing_value` or `_FillValue` into the array's `fill_value` and drops the
attribute. This writes `classic_missing_zero.nc`, a NetCDF-3 classic file,
with one variable:

  * `m` (4, short, 0 to 3): `missing_value` 0, so the reference's
    `fill_value` is 0 and it states no `_FillValue`. The file masks the
    stored 0 too, so the two read the same, though the reference cannot
    tell it from a plain HDF5 dataset's default fill.

Each reference is written beside its file as `<file>.kerchunk.json`, with
inline threshold 0 and the URL moved to a template `u` holding the bare
file name, as `tools/build_kerchunk_phony_dims_fixtures.py` writes its
references. It prints what netCDF4-python (netCDF-C) reads from the file,
and what zarr-python and xarray read through the reference, for NOTICE.md.

Usage, from the repo root, in the pre-commit venv (kerchunk 0.2.10, zarr
3.3.0, h5py 3.16.0, netCDF4-python 1.7.4, xarray 2026.7.0), under the
memory cap every HDF5 builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_kerchunk_hdf5_default_fill_fixture.py
"""

from __future__ import annotations

import json
import sys
import warnings
from pathlib import Path

import fsspec
import h5py
import kerchunk
import netCDF4
import numpy as np
import xarray
import zarr
from kerchunk.hdf import SingleHdf5ToZarr
from kerchunk.netCDF3 import NetCDF3ToZarr

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
H5 = OUT / "plain_hdf5_fill.h5"
NAMES = ("g/b", "n", "t", "z")
CLASSIC = OUT / "classic_missing_zero.nc"

EXPECTED_KERCHUNK = "0.2.10"


def write_h5(path: Path) -> None:
    with h5py.File(path, "w") as f:
        f.create_group("g").create_dataset("b", data=np.arange(12, dtype="<i4").reshape(3, 4))
        f.create_dataset("n", data=np.array([-1, 0, 1, 2], dtype="<i2"), fillvalue=-1)
        t = f.create_dataset("t", data=np.arange(4, dtype="<f4"))
        t.attrs["_FillValue"] = "0"
        z = f.create_dataset("z", data=np.arange(4, dtype="<f4"))
        z.attrs["_FillValue"] = np.float32(0)


def write_classic(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF3_CLASSIC") as nc:
        nc.createDimension("x", 4)
        m = nc.createVariable("m", "i2", ("x",))
        m.missing_value = np.int16(0)
        m[:] = np.arange(4, dtype="i2")


def translate(path: Path) -> dict:
    url = str(path)
    if path.suffix == ".nc":
        refs = NetCDF3ToZarr(url, inline_threshold=0).translate()
    else:
        with open(path, "rb") as f:
            refs = SingleHdf5ToZarr(f, url, inline_threshold=0).translate()
    for key, value in refs["refs"].items():
        if isinstance(value, list):
            assert value[0] == url, (key, value)
            value[0] = "{{u}}"
    refs["templates"] = {"u": path.name}
    return refs


def resolved(refs: dict, folder: Path) -> dict:
    refs = json.loads(json.dumps(refs))
    url = str(folder / refs["templates"]["u"])
    for value in refs["refs"].values():
        if isinstance(value, list):
            value[0] = url
    del refs["templates"]
    return refs


def show(values) -> list:
    data = np.ma.getdata(values).ravel().tolist()
    mask = np.ma.getmaskarray(values).ravel().tolist()
    return ["_" if m else x for x, m in zip(data, mask)]


def report_classic(path: Path, refs: dict) -> None:
    print(f"{path.name} ({path.stat().st_size} B)")
    with netCDF4.Dataset(path) as f:
        print(f"  netCDF4-python m {show(f['m'][...])}")
    fs = fsspec.filesystem("reference", fo=resolved(refs, path.parent), remote_protocol="file")
    store = zarr.storage.FsspecStore(fs, read_only=True, path="")
    array = zarr.open_group(store, mode="r", zarr_format=2)["m"]
    print(
        f"  zarr-python m fill_value {array.fill_value!r} attrs {dict(array.attrs)}"
        f" {np.asarray(array[...]).ravel().tolist()}"
    )
    ds = xarray.open_dataset(store, engine="zarr", consolidated=False)
    print(f"  xarray m {ds['m'].values.ravel().tolist()}")


def report(path: Path, refs: dict) -> None:
    print(f"{path.name} ({path.stat().st_size} B)")
    with netCDF4.Dataset(path) as f, warnings.catch_warnings():
        warnings.simplefilter("ignore")
        for name in NAMES:
            print(f"  netCDF4-python {name} {show(f[name][...])}")
    fs = fsspec.filesystem("reference", fo=resolved(refs, path.parent), remote_protocol="file")
    store = zarr.storage.FsspecStore(fs, read_only=True, path="")
    group = zarr.open_group(store, mode="r", zarr_format=2)
    for name in NAMES:
        array = group[name]
        print(
            f"  zarr-python {name} fill_value {array.fill_value!r} attrs {dict(array.attrs)}"
            f" {np.asarray(array[...]).ravel().tolist()}"
        )
    ds = xarray.open_dataset(store, engine="zarr", consolidated=False)
    for name in ("n", "t", "z"):
        print(f"  xarray {name} {ds[name].values.ravel().tolist()}")
    sub = zarr.storage.FsspecStore(fs, read_only=True, path="g")
    g = xarray.open_dataset(sub, engine="zarr", consolidated=False)
    print(f"  xarray g/b {g['b'].values.ravel().tolist()}")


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
        f" netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__},"
        f" libhdf5 {netCDF4.__hdf5libversion__}), xarray {xarray.__version__}"
    )
    OUT.mkdir(parents=True, exist_ok=True)
    write_h5(H5)
    write_classic(CLASSIC)
    for path, shown in ((H5, report), (CLASSIC, report_classic)):
        refs = translate(path)
        (OUT / f"{path.name}.kerchunk.json").write_text(
            json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
        )
        shown(path, refs)
    return 0


if __name__ == "__main__":
    sys.exit(main())

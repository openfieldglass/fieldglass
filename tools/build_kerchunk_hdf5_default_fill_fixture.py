#!/usr/bin/env python3
"""Build a plain HDF5 file, a classic netCDF one, and kerchunk's references
to them, for #2777, #2785 and #2796.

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

For #2785 it writes `plain_hdf5_unwritten_chunk.h5`, from h5py, with no
dimension scales, translated with an inline threshold of 20 bytes:

  * `s` (8, int64, chunks of 4): only its second chunk written, 0 to 3, so
    kerchunk writes no `s/0` key and `s/1` as a byte range. The file reads
    its unwritten first chunk as HDF5's fill, 0, and keeps the stored 0;
  * `c` (8, int16, 0 to 7, contiguous): 16 bytes, so kerchunk writes its
    one chunk inline, beside `s`'s range of 32.

For #2803 the same file holds:

  * `e` (8, float64, one chunk of 8): never written, so kerchunk
    writes no chunk key for it at all. The file reads it as HDF5's fill,
    eight zeros. It is as long as `s` and `c`, so kerchunk names its axis
    `phony_dim_0` too, which xarray reads as one dimension.

And `mzz_single_zarr_inline.kerchunk.json`: two zarr-python v2 stores, each
with an `int16` `t` (1 x 3 on `time`, `x`) whose `fill_value` is 0 and which
holds a 0, and a `time` coordinate, read with `kerchunk.zarr.single_zarr`
and combined by `MultiZarrToZarr(concat_dims=["time"])` at its default
inline threshold of 500, which writes every chunk inline. The stores are
built in a temporary folder and not kept: the document needs none of them.

For #2796 it writes `plain_hdf5_coordinates.h5`, from h5py, whose 1-D
datasets are HDF5 dimension scales with no fill value set, so the
reference gives each a `fill_value` of 0 and states no `_FillValue`:

  * `x` (100, int64, 0 to 99), both axes of a 2-D `lat` (100 x 100,
    float32);
  * `y` (4, int64, 0, 1, -999, 3), with a `missing_value` of -999, which
    kerchunk keeps as an attribute;
  * `time` (3, int64, 0, 6, 12, "hours since 2000-01-01 00:00:00"), the
    first axis of `tas` (3 x 4 x 100, int16, on `time, y, x`). kerchunk
    gives a dataset whose `units` count time since a date no `fill_value`
    (`_is_netcdf_datetime`), so `time` keeps its 0 on every path.

The 2-D and 3-D arrays are deflated, so the file stays small.

Each file's reference is written beside it as `<file>.kerchunk.json`, with
inline threshold 0 (but as above) and the URL moved to a template `u`
holding the bare file name, as `tools/build_kerchunk_phony_dims_fixtures.py` writes its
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
import tempfile
import warnings
from pathlib import Path

import fsspec
import h5py
import kerchunk
import netCDF4
import numpy as np
import xarray
import zarr
from kerchunk.combine import MultiZarrToZarr
from kerchunk.hdf import SingleHdf5ToZarr
from kerchunk.netCDF3 import NetCDF3ToZarr
from kerchunk.zarr import single_zarr

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
H5 = OUT / "plain_hdf5_fill.h5"
NAMES = ("g/b", "n", "t", "z")
CLASSIC = OUT / "classic_missing_zero.nc"
UNWRITTEN = OUT / "plain_hdf5_unwritten_chunk.h5"
UNWRITTEN_INLINE = 20
MZZ = OUT / "mzz_single_zarr_inline.kerchunk.json"
COORDS = OUT / "plain_hdf5_coordinates.h5"
HOURS = "hours since 2000-01-01 00:00:00"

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


def write_unwritten(path: Path) -> None:
    with h5py.File(path, "w") as f:
        s = f.create_dataset("s", shape=(8,), dtype="<i8", chunks=(4,))
        s[4:] = np.arange(4, dtype="<i8")
        f.create_dataset("c", data=np.arange(8, dtype="<i2"))
        f.create_dataset("e", shape=(8,), dtype="<f8", chunks=(8,))


def write_coordinates(path: Path) -> None:
    with h5py.File(path, "w") as f:
        x = f.create_dataset("x", data=np.arange(100, dtype="<i8"))
        y = f.create_dataset("y", data=np.array([0, 1, -999, 3], dtype="<i8"))
        y.attrs["missing_value"] = np.int64(-999)
        time = f.create_dataset("time", data=np.array([0, 6, 12], dtype="<i8"))
        time.attrs["units"] = HOURS
        for scale in (x, y, time):
            scale.make_scale(scale.name.lstrip("/"))
        lat = f.create_dataset(
            "lat",
            data=np.repeat(np.linspace(-45, 45, 100, dtype="<f4"), 100).reshape(100, 100),
            compression="gzip",
        )
        lat.dims[0].attach_scale(x)
        lat.dims[1].attach_scale(x)
        tas = f.create_dataset(
            "tas", data=np.arange(1200, dtype="<i2").reshape(3, 4, 100), compression="gzip"
        )
        for axis, scale in enumerate((time, y, x)):
            tas.dims[axis].attach_scale(scale)


def report_coordinates(path: Path, refs: dict) -> None:
    print(f"{path.name} ({path.stat().st_size} B)")
    names = ("x", "y", "time")
    with netCDF4.Dataset(path) as f, warnings.catch_warnings():
        warnings.simplefilter("ignore")
        for name in names:
            print(f"  netCDF4-python {name} {show(f[name][...])[:5]}")
    with xarray.open_dataset(path, engine="netcdf4") as direct:
        for name in names:
            print(f"  xarray, the file {name} {direct[name].values.ravel().tolist()[:5]}")
    fs = fsspec.filesystem("reference", fo=resolved(refs, path.parent), remote_protocol="file")
    store = zarr.storage.FsspecStore(fs, read_only=True, path="")
    group = zarr.open_group(store, mode="r", zarr_format=2)
    ds = xarray.open_dataset(store, engine="zarr", consolidated=False)
    for name in names:
        array = group[name]
        print(
            f"  zarr-python {name} fill_value {array.fill_value!r} attrs {dict(array.attrs)}"
            f" {np.asarray(array[...]).ravel().tolist()[:5]};"
            f" xarray {ds[name].values.ravel().tolist()[:5]}"
        )


def write_mzz(path: Path) -> dict:
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as folder:
        refs = []
        for n, values in enumerate(([0, 1, 2], [3, 0, 5])):
            store = Path(folder) / f"part{n}.zarr"
            group = zarr.open_group(str(store), mode="w", zarr_format=2)
            t = group.create_array("t", shape=(1, 3), chunks=(1, 3), dtype="<i2", fill_value=0)
            t[...] = np.array([values], dtype="<i2")
            t.attrs["_ARRAY_DIMENSIONS"] = ["time", "x"]
            time = group.create_array("time", shape=(1,), chunks=(1,), dtype="<i4", fill_value=0)
            time[...] = np.array([n], dtype="<i4")
            time.attrs["_ARRAY_DIMENSIONS"] = ["time"]
            direct = xarray.open_dataset(str(store), engine="zarr", consolidated=False)
            print(f"  xarray on the store part{n}.zarr t {direct['t'].values.ravel().tolist()}")
            refs.append(single_zarr(str(store)))
        combined = MultiZarrToZarr(
            refs, concat_dims=["time"], remote_protocol="file"
        ).translate()
    for key, value in combined["refs"].items():
        assert not isinstance(value, list), (key, value)
    path.write_text(json.dumps(combined, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    return combined


def report_mzz(path: Path, refs: dict) -> None:
    print(f"{path.name} ({path.stat().st_size} B), every key inline")
    fs = fsspec.filesystem("reference", fo=refs)
    store = zarr.storage.FsspecStore(fs, read_only=True, path="")
    array = zarr.open_group(store, mode="r", zarr_format=2)["t"]
    print(
        f"  zarr-python t fill_value {array.fill_value!r} attrs {dict(array.attrs)}"
        f" {np.asarray(array[...]).ravel().tolist()}"
    )
    ds = xarray.open_dataset(store, engine="zarr", consolidated=False)
    print(f"  xarray t {ds['t'].values.ravel().tolist()}")


def translate(path: Path, inline: int = 0) -> dict:
    url = str(path)
    if path.suffix == ".nc":
        refs = NetCDF3ToZarr(url, inline_threshold=inline).translate()
    else:
        with open(path, "rb") as f:
            refs = SingleHdf5ToZarr(f, url, inline_threshold=inline).translate()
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


def report_unwritten(path: Path, refs: dict) -> None:
    print(f"{path.name} ({path.stat().st_size} B)")
    print(f"  keys {sorted(k for k in refs['refs'] if not k.split('/')[-1].startswith('.z'))}")
    print(f"  s/1 {refs['refs']['s/1']!r}, c/0 inline: {not isinstance(refs['refs']['c/0'], list)}")
    with netCDF4.Dataset(path) as f, warnings.catch_warnings():
        warnings.simplefilter("ignore")
        for name in ("s", "c", "e"):
            print(f"  netCDF4-python {name} {show(f[name][...])}")
    fs = fsspec.filesystem("reference", fo=resolved(refs, path.parent), remote_protocol="file")
    store = zarr.storage.FsspecStore(fs, read_only=True, path="")
    group = zarr.open_group(store, mode="r", zarr_format=2)
    ds = xarray.open_dataset(store, engine="zarr", consolidated=False)
    for name in ("s", "c", "e"):
        array = group[name]
        print(
            f"  zarr-python {name} fill_value {array.fill_value!r}"
            f" {np.asarray(array[...]).ravel().tolist()}; xarray {ds[name].values.ravel().tolist()}"
        )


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
    (ROOT / "target").mkdir(exist_ok=True)
    write_h5(H5)
    write_classic(CLASSIC)
    write_unwritten(UNWRITTEN)
    write_coordinates(COORDS)
    cases = (
        (H5, report, 0),
        (CLASSIC, report_classic, 0),
        (UNWRITTEN, report_unwritten, UNWRITTEN_INLINE),
        (COORDS, report_coordinates, 0),
    )
    for path, shown, inline in cases:
        refs = translate(path, inline)
        (OUT / f"{path.name}.kerchunk.json").write_text(
            json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
        )
        shown(path, refs)
    print("the stores of mzz_single_zarr_inline.kerchunk.json")
    report_mzz(MZZ, write_mzz(MZZ))
    return 0


if __name__ == "__main__":
    sys.exit(main())

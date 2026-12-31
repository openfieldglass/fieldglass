#!/usr/bin/env python3
"""Build eight files and kerchunk's references to them, for #2746.

kerchunk 0.2.10's `SingleHdf5ToZarr` names an axis of an HDF5 dataset that
has no dimension scale attached `phony_dim_{axis index}` (`kerchunk/hdf.py`,
`_get_array_dims`), and drops every attribute that says whether an axis has
one (`DIMENSION_LIST`, `CLASS`, `NAME`, `REFERENCE_LIST`, `_Netcdf4Dimid`,
`_Netcdf4Coordinates`, its `_HIDDEN_ATTRS`). It writes each array at the
extent of its own dataset. This writes:

  * `no_dimension_scales.h5`, plain HDF5 from h5py with no dimension scales:
    `a` (3 x 4, float64, 1 to 12), `b` (6, int32, 10 to 60) and `c` (2 x 5,
    float32, 100 to 109). No value is 0, h5py's default fill, which kerchunk
    writes as each array's `fill_value`. kerchunk names `a`'s and `c`'s axes
    `phony_dim_0`, `phony_dim_1` and `b`'s `phony_dim_0`, though no axis of
    one is an axis of another;
  * `fixed_scale_shorter.h5`, plain HDF5 from h5py: a dimension scale `x`
    (3, float64, 1 to 3) attached to `d` (5, float32, 1 to 5). Not valid
    netCDF, as a fixed dimension has one length; kerchunk gives `x` and `d`
    `[x]` at their own shapes, and records no maximum extent;
  * `phony_named_dims.nc`, NetCDF-4 from netCDF4-python whose dimensions are
    really named `phony_dim_0` (3), `phony_dim_1` (4) and `phony_dim_2` (6),
    as netCDF-C, nccopy and xarray name them when they convert an HDF5 file
    with no dimension scales: `a` (phony_dim_0, phony_dim_1), `s`
    (phony_dim_1) and `b` (phony_dim_2). kerchunk passes the names through,
    so `a`'s look like its placeholders;
  * `scale_named_phony.h5`, plain HDF5 from h5py: a dimension scale named
    `phony_dim_0` (4, 10 to 40) attached to `v` (4), and `a` (6) with no
    scale, which sorts first. kerchunk names `a`'s axis `phony_dim_0` too;
  * `phony_named_unlimited.nc`, NetCDF-4 from netCDF4-python whose real
    dimensions are `phony_dim_0` (3) and `phony_dim_1`, unlimited: `a`
    (phony_dim_0, phony_dim_1) written for 4 records (1 to 12) and `s`
    (phony_dim_1) for 2 (1, 2). kerchunk gives `s` shape `[2]` with chunks
    `[1024]`, longer than its shape, and `a` shape `[3, 4]`;
  * `phony_unlimited_whole_chunk.nc`, the same but for `s`'s chunks of 2
    records, so no chunk is longer than its array: `s` holds 2 records and
    `a` 4;
  * `phony_unlimited_long_proof.nc`, the same with `s` (1 to 4) written for
    4 records in chunks of 4 and `a` (1 to 6) for 2;
  * `short_time_coordinate.nc`, NetCDF-4 from netCDF4-python: `time`
    unlimited, the `time` coordinate written for 2 records (10, 20) and `v`
    on `time` for 4 (1, 2, 3, 4). kerchunk gives `time` shape `[2]` and `v`
    `[4]`.

Each reference is written beside its file as `<file>.kerchunk.json`, with
inline threshold 0 and the URL moved to a template `u` holding the bare
file name, as `tools/build_kerchunk_netcdf_default_fill_fixtures.py` writes
its references.

It prints what netCDF4-python (netCDF-C) reads from each file, and what
zarr-python and xarray read through each reference, for NOTICE.md.

Usage, from the repo root, in the venv
`tools/build_kerchunk_netcdf_default_fill_fixtures.py` names (kerchunk
0.2.10, zarr 3.3.0, h5py 3.16.0, netCDF4-python 1.7.6), plus xarray, under
the memory cap every HDF5 builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        target/kvenv/venv/bin/python -I tools/build_kerchunk_phony_dims_fixtures.py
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

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
H5 = OUT / "no_dimension_scales.h5"
FIXED = OUT / "fixed_scale_shorter.h5"
NC = OUT / "short_time_coordinate.nc"
PHONY_NAMED = OUT / "phony_named_dims.nc"
SCALE_NAMED = OUT / "scale_named_phony.h5"
PHONY_UNLIMITED = OUT / "phony_named_unlimited.nc"
WHOLE_CHUNK = OUT / "phony_unlimited_whole_chunk.nc"
LONG_PROOF = OUT / "phony_unlimited_long_proof.nc"

EXPECTED_KERCHUNK = "0.2.10"


def write_h5(path: Path) -> None:
    with h5py.File(path, "w") as f:
        f.create_dataset("a", data=(np.arange(12, dtype="<f8") + 1).reshape(3, 4))
        f.create_dataset("b", data=(np.arange(6, dtype="<i4") + 1) * 10)
        f.create_dataset("c", data=(np.arange(10, dtype="<f4") + 100).reshape(2, 5))


def write_fixed(path: Path) -> None:
    with h5py.File(path, "w") as f:
        x = f.create_dataset("x", data=np.arange(1, 4, dtype="<f8"))
        x.make_scale("x")
        d = f.create_dataset("d", data=np.arange(1, 6, dtype="<f4"))
        d.dims[0].attach_scale(x)


def write_phony_named(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        for name, length in (("phony_dim_0", 3), ("phony_dim_1", 4), ("phony_dim_2", 6)):
            f.createDimension(name, length)
        a = f.createVariable("a", "f8", ("phony_dim_0", "phony_dim_1"))
        a[:] = (np.arange(12, dtype="f8") + 1).reshape(3, 4)
        s = f.createVariable("s", "f4", ("phony_dim_1",))
        s[:] = np.array([5, 6, 7, 8], dtype="f4")
        b = f.createVariable("b", "i4", ("phony_dim_2",))
        b[:] = (np.arange(6, dtype="i4") + 1) * 10


def write_scale_named(path: Path) -> None:
    with h5py.File(path, "w") as f:
        f.create_dataset("a", data=np.arange(1, 7, dtype="<f4"))
        scale = f.create_dataset("phony_dim_0", data=np.arange(1, 5, dtype="<f8") * 10)
        scale.make_scale("phony_dim_0")
        v = f.create_dataset("v", data=np.arange(1, 5, dtype="<f4") + 100)
        v.dims[0].attach_scale(scale)


def write_phony_unlimited(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("phony_dim_0", 3)
        f.createDimension("phony_dim_1", None)
        a = f.createVariable("a", "f8", ("phony_dim_0", "phony_dim_1"))
        a[:, 0:4] = (np.arange(12, dtype="f8") + 1).reshape(3, 4)
        s = f.createVariable("s", "f4", ("phony_dim_1",))
        s[0:2] = np.array([1, 2], dtype="f4")


def write_phony_unlimited_chunked(path: Path, a_records: int, s_records: int) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("phony_dim_0", 3)
        f.createDimension("phony_dim_1", None)
        a = f.createVariable("a", "f8", ("phony_dim_0", "phony_dim_1"))
        a[:, 0:a_records] = (np.arange(3 * a_records, dtype="f8") + 1).reshape(3, a_records)
        s = f.createVariable("s", "f4", ("phony_dim_1",), chunksizes=(s_records,))
        s[0:s_records] = np.arange(1, s_records + 1, dtype="f4")


def write_nc(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("time", None)
        time = f.createVariable("time", "f8", ("time",))
        v = f.createVariable("v", "f4", ("time",))
        v[0:4] = np.array([1, 2, 3, 4], dtype="f4")
        time[0:2] = np.array([10, 20], dtype="f8")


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


def report(path: Path, refs: dict) -> None:
    print(f"{path.name} ({path.stat().st_size} B)")
    with netCDF4.Dataset(path) as f:
        dims = {name: (len(d), d.isunlimited()) for name, d in f.dimensions.items()}
        print(f"  netCDF4-python dimensions {dims}")
        for name, v in f.variables.items():
            print(f"  netCDF4-python {name} {v.dimensions} {v.shape} {show(v[...])}")
    fs = fsspec.filesystem("reference", fo=resolved(refs, path.parent), remote_protocol="file")
    store = zarr.storage.FsspecStore(fs, read_only=True, path="")
    group = zarr.open_group(store, mode="r", zarr_format=2)
    for name, array in group.arrays():
        dims = array.attrs.get("_ARRAY_DIMENSIONS")
        print(f"  zarr-python {name} {dims} {array.shape} {np.asarray(array[...]).ravel().tolist()}")
    try:
        import xarray

        ds = xarray.open_dataset(store, engine="zarr", consolidated=False, decode_times=False)
        print(f"  xarray dims {dict(ds.sizes)}")
        for name, v in ds.variables.items():
            print(f"  xarray {name} {v.dims} {v.shape}")
    except Exception as e:  # noqa: BLE001 - the refusal is the answer recorded
        print(f"  xarray refuses: {type(e).__name__}: {e}")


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
    write_h5(H5)
    write_fixed(FIXED)
    write_nc(NC)
    write_phony_named(PHONY_NAMED)
    write_scale_named(SCALE_NAMED)
    write_phony_unlimited(PHONY_UNLIMITED)
    write_phony_unlimited_chunked(WHOLE_CHUNK, a_records=4, s_records=2)
    write_phony_unlimited_chunked(LONG_PROOF, a_records=2, s_records=4)
    for path in (H5, FIXED, NC, PHONY_NAMED, SCALE_NAMED, PHONY_UNLIMITED, WHOLE_CHUNK, LONG_PROOF):
        refs = translate(path)
        (OUT / f"{path.name}.kerchunk.json").write_text(
            json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
        )
        report(path, refs)
    return 0


if __name__ == "__main__":
    sys.exit(main())

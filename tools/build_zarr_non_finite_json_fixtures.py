#!/usr/bin/env python3
"""Build the #2800 fixtures: Zarr metadata that writes a non-finite float as
Python's bare ``NaN``, ``Infinity`` or ``-Infinity``, which JSON (RFC 8259,
section 6) does not define.

Python's ``json`` module writes those three tokens for a non-finite float by
default (``allow_nan=True``), and zarr-python 3.3.0 writes every attribute
with it, in a v2 ``.zattrs`` and a v3 ``zarr.json`` alike, so a NaN
attribute is written bare. kerchunk 0.2.10 takes a variable's attributes
from the file and writes them the same way. A ``fill_value`` is another
matter: both Zarr specs spell a non-finite one as the string ``"NaN"``,
``"Infinity"`` or ``"-Infinity"``, and zarr-python writes it so.

It writes:

* ``crates/fieldglass/tests/fixtures/kerchunk_netcdf/non_finite_missing.nc``,
  a NETCDF4 file written by netCDF4-python: float ``v(y, x)``, 2 by 2,
  with ``missing_value = [-999, NaN]``, storing 1, -999, NaN, 2; float
  ``w(y, x)`` with ``missing_value = [Infinity, -Infinity]``, storing 1,
  Infinity, -Infinity, 2; and the global attributes ``title = "NaN"``
  (text) and ``g = NaN`` (a float).
* beside it, ``non_finite_missing.nc.kerchunk.json``, kerchunk 0.2.10's
  ``SingleHdf5ToZarr`` reference to it, with inline threshold 0 and the URL
  moved to a template ``u`` holding the bare file name, as
  ``tools/build_kerchunk_netcdf_default_fill_fixtures.py`` writes its
  references.
* ``crates/fieldglass-zarr/tests/fixtures/stores/non_finite_v2``, ``..._v2_
  consolidated``, ``..._v3`` and ``..._v3_consolidated``: one store each,
  written by zarr-python 3.3.0, uncompressed. Each holds a group attribute
  ``g = NaN`` and ``title = "NaN"``, and two float32 arrays of 4 in chunks
  of 2, on ``x``:

  - ``v``: ``fill_value`` NaN (written ``"NaN"``), storing 1, -999, NaN, 2,
    with ``missing_value = [-999, NaN]``, ``valid_min = -Infinity``,
    ``valid_max = Infinity``, ``units = "NaN"`` (text) and
    ``long_name = "v"``.
  - ``b``: ``fill_value`` 0 as zarr-python writes it, and then rewritten
    bare as ``Infinity``, which neither spec allows but zarr-python 3.3.0
    reads as the float; chunk 0 stores 1, 2 and chunk 1 is never written.

  A v2 array states its dimension as xarray does, ``_ARRAY_DIMENSIONS``.

It prints what netCDF4-python reads from the file, what zarr-python reads
through the reference and from each store, and what xarray reads from each
store, for NOTICE.md.

Usage, from the repo root, in the pre-commit venv (kerchunk 0.2.10, zarr
3.3.0, h5py 3.16.0, netCDF4-python 1.7.4, xarray 2026.7.0), under the memory
cap every HDF5 builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_zarr_non_finite_json_fixtures.py
"""

from __future__ import annotations

import json
import math
import shutil
import sys
import warnings
from pathlib import Path

import fsspec
import h5py
import kerchunk
import netCDF4
import numpy as np
import xarray as xr
import zarr
from kerchunk.hdf import SingleHdf5ToZarr

ROOT = Path(__file__).resolve().parent.parent
KERCHUNK = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
STORES = ROOT / "crates/fieldglass-zarr/tests/fixtures/stores"
NETCDF4 = KERCHUNK / "non_finite_missing.nc"

EXPECTED = {"kerchunk": "0.2.10", "zarr": "3.3.0"}


def write_netcdf(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("y", 2)
        f.createDimension("x", 2)
        f.title = "NaN"
        f.setncattr("g", np.float32(np.nan))
        v = f.createVariable("v", "f4", ("y", "x"), fill_value=False)
        v.missing_value = np.array([-999.0, np.nan], dtype="f4")
        v[:] = np.array([[1.0, -999.0], [np.nan, 2.0]], dtype="f4")
        w = f.createVariable("w", "f4", ("y", "x"), fill_value=False)
        w.missing_value = np.array([np.inf, -np.inf], dtype="f4")
        w[:] = np.array([[1.0, np.inf], [-np.inf, 2.0]], dtype="f4")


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
        name: (dict(array.attrs), np.asarray(array[...]).ravel().tolist())
        for name, array in group.arrays()
    }


def write_store(path: Path, zarr_format: int, consolidated: bool) -> None:
    shutil.rmtree(path, ignore_errors=True)
    group = zarr.open_group(str(path), mode="w", zarr_format=zarr_format)
    group.attrs.update({"g": math.nan, "title": "NaN"})
    dims = {"_ARRAY_DIMENSIONS": ["x"]} if zarr_format == 2 else {}
    extra = {"dimension_names": ["x"]} if zarr_format == 3 else {}
    v = group.create_array(
        "v", shape=(4,), chunks=(2,), dtype="f4", fill_value=math.nan,
        compressors=None, **extra,
    )
    v.attrs.update({
        **dims,
        "missing_value": [-999.0, math.nan],
        "valid_min": -math.inf,
        "valid_max": math.inf,
        "units": "NaN",
        "long_name": "v",
    })
    v[:] = np.array([1.0, -999.0, np.nan, 2.0], dtype="f4")
    b = group.create_array(
        "b", shape=(4,), chunks=(2,), dtype="f4", fill_value=0.0,
        compressors=None, **extra,
    )
    if dims:
        b.attrs.update(dims)
    b[0:2] = np.array([1.0, 2.0], dtype="f4")
    # The bare fill, which zarr-python does not write itself.
    document = path / "b" / (".zarray" if zarr_format == 2 else "zarr.json")
    text = document.read_text(encoding="utf-8")
    assert text.count('"fill_value": 0.0') == 1, text
    document.write_text(text.replace('"fill_value": 0.0', '"fill_value": Infinity'), encoding="utf-8")
    if consolidated:
        zarr.consolidate_metadata(str(path), zarr_format=zarr_format)


def main() -> int:
    warnings.simplefilter("ignore")
    found = {"kerchunk": kerchunk.__version__, "zarr": zarr.__version__}
    if found != EXPECTED:
        print(f"{found} is not the {EXPECTED} the fixtures were built with", file=sys.stderr)
        return 1
    print(
        f"kerchunk {kerchunk.__version__}, zarr {zarr.__version__}, h5py {h5py.__version__},"
        f" netCDF4-python {netCDF4.__version__}, xarray {xr.__version__}"
    )
    write_netcdf(NETCDF4)
    refs = translate(NETCDF4)
    (KERCHUNK / f"{NETCDF4.name}.kerchunk.json").write_text(
        json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
    )
    for key in sorted(refs["refs"]):
        if key.endswith(".zattrs"):
            print(f"  {key}: {refs['refs'][key]}")
    with netCDF4.Dataset(NETCDF4) as f:
        for name, v in f.variables.items():
            read = v[:]
            cells = ["--" if m else x for x, m in
                     zip(read.data.ravel().tolist(), np.ma.getmaskarray(read).ravel())]
            print(f"  {name} netCDF4-python {cells}")
    for name, (attrs, values) in through_reference(refs, NETCDF4.parent).items():
        print(f"  {name} zarr-python through the reference {values} attrs {attrs}")

    for zarr_format in (2, 3):
        for consolidated in (False, True):
            name = f"non_finite_v{zarr_format}" + ("_consolidated" if consolidated else "")
            path = STORES / name
            write_store(path, zarr_format, consolidated)
            group = zarr.open_group(str(path), mode="r")
            print(f"{name}: group attrs {dict(group.attrs)}")
            for array in ("v", "b"):
                a = group[array]
                print(f"  {array} zarr-python fill {a.metadata.fill_value} read {a[:].tolist()}"
                      f" attrs {dict(a.attrs)}")
            ds = xr.open_dataset(str(path), engine="zarr", consolidated=consolidated)
            for array in ("v", "b"):
                print(f"  {array} xarray {ds[array].values.tolist()}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

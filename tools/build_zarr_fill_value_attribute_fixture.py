#!/usr/bin/env python3
"""Build ``fill_value_attribute_v2.zarr.zip``, the zipped Zarr store behind
#2692: v2 arrays that state both a ``fill_value`` and a ``_FillValue``
attribute, most of them disagreeing.

The Zarr v2 spec makes ``fill_value`` the value for "uninitialized portions
of the array", and the CF conventions make ``_FillValue`` the value that
marks a stored element missing. xarray reads a v2 ``fill_value`` as the
``_FillValue`` whatever the attribute says. netCDF-C 4.9.3, whose NCZarr
writes both and always the same value, masks the attribute's value and
reads a chunk the store never wrote as the ``fill_value``.

An unconsolidated v2 store, uncompressed. Every array is 8 elements on
``x`` in chunks of 4; chunk ``0`` is written and chunk ``1`` never is:

  * ``v`` — ``<f4``, ``fill_value`` 0.0, ``_FillValue`` -9999; stores 0,
    -9999, 1, 2.
  * ``agree`` — the same with ``fill_value`` -9999.0, as NCZarr writes it.
  * ``unfilled`` — the same with ``fill_value`` null.
  * ``text`` — ``v`` with the ``_FillValue`` stated as the string
    ``"-9999"``.
  * ``flag`` — ``|b1``, ``fill_value`` false, ``_FillValue`` 1; stores
    false, true, true, false.
  * ``nan`` — ``v`` with ``fill_value`` ``"NaN"`` and ``_FillValue``
    ``"NaN"``, one value.
  * ``unread`` — ``v`` with the ``_FillValue`` ``"none"``, which holds no
    number, so it masks nothing.
  * ``count`` — ``<i2`` with ``_Unsigned`` ``"true"``, ``fill_value`` -1,
    ``_FillValue`` 65535, the unsigned spelling of the stored -1; stores
    -1, 0, 1, 2.

Each ``.zarray`` holds the keys zarr-python 2.18.7 writes, written by hand
so each value is exactly as stated here. The archive is written with
Python's ``zipfile``, entries stored (method 0), each modification time
pinned to 2026-01-01 so a rebuild writes the same bytes, as
``tools/build_zarr_bool_fill_fixture.py`` writes its archive.

Run from the repo root (standard library only):

    python3 -I tools/build_zarr_fill_value_attribute_fixture.py

With ``--oracle DIR`` it also writes the store unzipped under ``DIR`` and
prints what zarr-python, xarray and netCDF4-python (netCDF-C) read from it,
for NOTICE.md. That needs the pre-commit venv, under the memory cap every
netCDF4 run takes:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_zarr_fill_value_attribute_fixture.py --oracle DIR
"""
from __future__ import annotations

import json
import struct
import subprocess
import sys
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
OUT = REPO / "crates" / "fieldglass-zarr" / "tests" / "fixtures" / "zips"
NAME = "fill_value_attribute_v2.zarr.zip"
STAMP = (2026, 1, 1, 0, 0, 0)


def doc(value: object) -> bytes:
    return json.dumps(value, indent=4, sort_keys=True).encode()


def array(dtype: str, fill: object) -> dict:
    return {
        "zarr_format": 2,
        "shape": [8],
        "chunks": [4],
        "dtype": dtype,
        "compressor": None,
        "fill_value": fill,
        "order": "C",
        "filters": None,
    }


def entries() -> list[tuple[str, bytes]]:
    floats = struct.pack("<4f", 0.0, -9999.0, 1.0, 2.0)
    dims = {"_ARRAY_DIMENSIONS": ["x"]}
    arrays = [
        ("v", array("<f4", 0.0), {**dims, "_FillValue": -9999}, floats),
        ("agree", array("<f4", -9999.0), {**dims, "_FillValue": -9999}, floats),
        ("unfilled", array("<f4", None), {**dims, "_FillValue": -9999}, floats),
        ("text", array("<f4", 0.0), {**dims, "_FillValue": "-9999"}, floats),
        ("flag", array("|b1", False), {**dims, "_FillValue": 1}, bytes([0, 1, 1, 0])),
        ("nan", array("<f4", "NaN"), {**dims, "_FillValue": "NaN"}, floats),
        ("unread", array("<f4", 0.0), {**dims, "_FillValue": "none"}, floats),
        (
            "count",
            array("<i2", -1),
            {**dims, "_FillValue": 65535, "_Unsigned": "true"},
            struct.pack("<4h", -1, 0, 1, 2),
        ),
    ]
    out = [(".zgroup", doc({"zarr_format": 2}))]
    for name, zarray, attrs, chunk in arrays:
        out.append((f"{name}/.zarray", doc(zarray)))
        out.append((f"{name}/.zattrs", doc(attrs)))
        # Chunk `1` is never written.
        out.append((f"{name}/0", chunk))
    return out


def write(path: Path, items: list[tuple[str, bytes]]) -> None:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_STORED) as archive:
        for name, data in items:
            info = zipfile.ZipInfo(name, date_time=STAMP)
            info.compress_type = zipfile.ZIP_STORED
            archive.writestr(info, data)


def oracle(directory: Path) -> None:
    # Imported here: the default run needs the standard library only.
    import netCDF4
    import xarray as xr
    import zarr

    store = directory / "fill_value_attribute_v2.zarr"
    for name, data in entries():
        path = store / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    print(f"zarr-python {zarr.__version__}, xarray {xr.__version__}, "
          f"netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__})")
    group = zarr.open_group(store, mode="r", zarr_format=2)
    ds = xr.open_dataset(store, engine="zarr", consolidated=False)
    for name in ("v", "agree", "unfilled", "text", "flag", "nan", "unread", "count"):
        print(name)
        print("  zarr-python:", group[name][:].tolist())
        print("  xarray:     ", ds[name].values.tolist())
        # netCDF-C refuses a whole store for one array it cannot read, so
        # each is read from a store of its own.
        alone = directory / f"{name}.zarr"
        for key, data in entries():
            if key == ".zgroup" or key.startswith(f"{name}/"):
                path = alone / key
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
        # In a process of its own: netCDF-C 4.9.3 aborts on some arrays.
        read = (
            "import sys, netCDF4\n"
            "with netCDF4.Dataset(sys.argv[1]) as nc:\n"
            "    print(nc[sys.argv[2]][:].tolist())\n"
        )
        url = f"file://{alone.resolve()}#mode=zarr,file"
        run = subprocess.run(
            [sys.executable, "-I", "-W", "ignore", "-c", read, url, name],
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )
        if run.returncode == 0:
            print("  netCDF-C:   ", run.stdout.strip())
        else:
            last = (run.stderr.strip().splitlines() or [""])[-1]
            print(f"  netCDF-C:    failed, exit {run.returncode}: {last}")

def main() -> None:
    write(OUT / NAME, entries())
    if len(sys.argv) == 3 and sys.argv[1] == "--oracle":
        oracle(Path(sys.argv[2]))


if __name__ == "__main__":
    main()

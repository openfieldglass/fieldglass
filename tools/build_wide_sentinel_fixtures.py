#!/usr/bin/env python3
"""Build the #2772 fixtures: 64-bit integer arrays whose CF sentinels sit
beside a neighbor that reads as the same ``f64``.

Widened to a double, ``i64::MAX`` and ``i64::MAX - 1`` are both 2^63, and
``u64::MAX`` and ``u64::MAX - 1`` are both 2^64. A reader that compares a
sentinel in ``f64`` masks both; one that compares the stored integer masks
only the sentinel's own cell.

Three files come out of one run:

* ``crates/fieldglass-zarr/tests/fixtures/zips/wide_sentinel_v2.zarr.zip``
  and ``wide_sentinel_v3.zarr.zip``, written by zarr-python 3.3.0
  (``zarr_format=2`` and ``3``), uncompressed, then zipped with every entry
  stored and its time pinned to 2026-01-01, so a rebuild writes the same
  bytes. Each array is 8 elements on ``x`` in chunks of 4; only chunk 0 is
  written, so chunk 1 reads as the ``fill_value``:

  * ``i64_text`` -- ``int64`` [MIN, MAX, MAX-1, 0], ``missing_value`` the
    string ``"9223372036854775807 9223372036854775808"`` (the second is past
    the type).
  * ``i64_number`` -- the same data, ``missing_value`` the JSON integer
    9223372036854775807.
  * ``u64_text`` -- ``uint64`` [0, MAX, MAX-1, 1], ``missing_value`` the
    string ``"18446744073709551615"``.
  * ``u64_number`` -- the same, ``missing_value`` the JSON integer
    18446744073709551615.
  * ``i64_past`` -- ``int64`` data, ``missing_value`` the JSON integer
    9223372036854775808, which is no ``int64``.
  * v2 only: ``i64_fill`` -- ``int64`` data, ``fill_value``
    9223372036854775806 and no ``_FillValue``, so the ``fill_value`` is the
    ``_FillValue``; and ``i64_mismatch`` -- ``fill_value``
    9223372036854775806 and ``_FillValue`` 9223372036854775807.

  v3 only: ``x``, the coordinate of the dimension ``x``, as ``i64_number``,
  and ``field``, ``float64`` 0 to 15 on ``(x, y)`` of 8 by 2, so the axis is
  a field's.

  Every v2 array but those two has ``fill_value`` null. Every v3 array has
  ``fill_value`` 9223372036854775806 (``int64``) or 18446744073709551614
  (``uint64``), which a v3 array never takes as a sentinel, so chunk 1
  reads as that value.

* ``crates/fieldglass/tests/fixtures/kerchunk_netcdf/wide_sentinel.nc``, a
  NetCDF-4 file written by netCDF4-python 1.7.4 holding the same data as
  ``int64`` ``i64_number`` (``missing_value`` 9223372036854775807) and
  ``i64_text`` (``NC_STRING`` ``missing_value`` as above), ``uint64``
  ``u64_number`` (``missing_value`` 18446744073709551615), and ``int64``
  ``i64_fill`` (``_FillValue`` 9223372036854775806), on ``x`` of 4. The
  first three have ``_FillValue`` 7, which no cell holds, so netCDF's
  default fill, which kerchunk does not write (a known difference,
  ``crates/fieldglass/tests/kerchunk_netcdf_default_fill.rs``), is not
  masked in the file either: on a ``uint64`` it is 18446744073709551614.

* ``wide_sentinel.nc.kerchunk.json`` beside it, kerchunk 0.2.10's
  ``SingleHdf5ToZarr`` reference to it, with the URL moved to a template
  ``u`` holding the bare file name and every chunk a byte range, as
  ``tools/build_kerchunk_netcdf_narrowed_sentinel_fixtures.py`` writes its
  references. kerchunk writes each variable's HDF5 fill value, the default
  fill included, as its ``fill_value``, and keeps ``missing_value`` as a
  JSON integer or string.

The run prints what zarr-python, xarray and netCDF4-python read, for
NOTICE.md. Run from the repo root in the pre-commit venv (zarr 3.3.0,
kerchunk 0.2.10, xarray, netCDF4-python 1.7.4), under the memory cap every
netCDF4 run takes:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_wide_sentinel_fixtures.py
"""

from __future__ import annotations

import json
import shutil
import sys
import tempfile
import zipfile
from pathlib import Path

import kerchunk
import netCDF4
import numpy as np
import xarray as xr
import zarr
from kerchunk.hdf import SingleHdf5ToZarr

ROOT = Path(__file__).resolve().parent.parent
ZIPS = ROOT / "crates/fieldglass-zarr/tests/fixtures/zips"
KERCHUNK = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
NETCDF = KERCHUNK / "wide_sentinel.nc"
STAMP = (2026, 1, 1, 0, 0, 0)

EXPECTED = {"zarr": "3.3.0", "kerchunk": "0.2.10", "netCDF4": "1.7.4"}

I64_MAX = 2**63 - 1
I64_MIN = -(2**63)
U64_MAX = 2**64 - 1
I64 = np.array([I64_MIN, I64_MAX, I64_MAX - 1, 0], dtype="<i8")
U64 = np.array([0, U64_MAX, U64_MAX - 1, 1], dtype="<u8")
I64_TEXT = "9223372036854775807 9223372036854775808"


def arrays(edition: int) -> list[tuple[str, np.ndarray, object, dict]]:
    """Each array: its name, the chunk it writes, its fill, its attributes."""
    i64_fill = None if edition == 2 else I64_MAX - 1
    u64_fill = None if edition == 2 else U64_MAX - 1
    out = [
        ("i64_text", I64, i64_fill, {"missing_value": I64_TEXT}),
        ("i64_number", I64, i64_fill, {"missing_value": I64_MAX}),
        ("u64_text", U64, u64_fill, {"missing_value": str(U64_MAX)}),
        ("u64_number", U64, u64_fill, {"missing_value": U64_MAX}),
        ("i64_past", I64, i64_fill, {"missing_value": I64_MAX + 1}),
    ]
    if edition == 3:
        # The coordinate of `x`, which an axis's values are read from.
        out.append(("x", I64, I64_MAX - 1, {"missing_value": I64_MAX}))
    if edition == 2:
        out += [
            ("i64_fill", I64, I64_MAX - 1, {}),
            ("i64_mismatch", I64, I64_MAX - 1, {"_FillValue": I64_MAX}),
        ]
    return out


def write_store(path: Path, edition: int) -> None:
    root = zarr.open_group(path, mode="w", zarr_format=edition)
    for name, data, fill, attrs in arrays(edition):
        extra = {"compressors": None}
        if edition == 2:
            extra["filters"] = None
        else:
            extra["dimension_names"] = ["x"]
        array = root.create_array(
            name,
            shape=(8,),
            chunks=(4,),
            dtype=data.dtype,
            fill_value=fill,
            **extra,
        )
        attributes = dict(attrs)
        if edition == 2:
            attributes["_ARRAY_DIMENSIONS"] = ["x"]
        array.attrs.update(attributes)
        # Chunk 1 is never written.
        array[:4] = data
    if edition == 3:
        # A field on `x`, so the axis is a renderable one's.
        field = root.create_array(
            "field",
            shape=(8, 2),
            chunks=(8, 2),
            dtype="<f8",
            fill_value=0.0,
            compressors=None,
            dimension_names=["x", "y"],
        )
        field[:] = np.arange(16, dtype="<f8").reshape(8, 2)


def zip_store(store: Path, out: Path) -> None:
    files = sorted(p for p in store.rglob("*") if p.is_file())
    with zipfile.ZipFile(out, "w", compression=zipfile.ZIP_STORED) as archive:
        for path in files:
            info = zipfile.ZipInfo(path.relative_to(store).as_posix(), date_time=STAMP)
            info.compress_type = zipfile.ZIP_STORED
            archive.writestr(info, path.read_bytes())


def show(values) -> list:
    """A masked array as a list, `--` where masked."""
    values = np.ma.asarray(values)
    mask = np.ma.getmaskarray(values)
    return ["--" if m else int(v) for v, m in zip(values.data.tolist(), mask)]


def read_store(store: Path, edition: int) -> None:
    group = zarr.open_group(store, mode="r", zarr_format=edition)
    ds = xr.open_dataset(store, engine="zarr", consolidated=False, mask_and_scale=True)
    for name, *_ in arrays(edition):
        raw = group[name][:].tolist()
        try:
            physical = ds[name].values.tolist()
        except Exception as e:  # noqa: BLE001 - the oracle's answer is the point
            physical = f"xarray fails: {type(e).__name__}: {e}"
        print(f"  {name}: zarr-python {raw}")
        print(f"  {' ' * len(name)}  xarray      {physical}")


def write_netcdf(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as nc:
        nc.createDimension("x", 4)
        for name, dtype, data, fill in [
            ("i64_number", "i8", I64, 7),
            ("i64_text", "i8", I64, 7),
            ("u64_number", "u8", U64, 7),
            ("i64_fill", "i8", I64, I64_MAX - 1),
        ]:
            v = nc.createVariable(name, dtype, ("x",), fill_value=fill)
            v.set_auto_mask(False)
            if name == "i64_number":
                v.missing_value = np.int64(I64_MAX)
            elif name == "i64_text":
                v.setncattr_string("missing_value", I64_TEXT)
            elif name == "u64_number":
                v.missing_value = np.uint64(U64_MAX)
            v[:] = data


def translate(path: Path) -> dict:
    url = str(path)
    with open(path, "rb") as f:
        refs = SingleHdf5ToZarr(f, url, inline_threshold=0).translate()
    for value in refs["refs"].values():
        if isinstance(value, list):
            assert value[0] == url, value
            value[0] = "{{u}}"
    refs["templates"] = {"u": path.name}
    return refs


def main() -> int:
    found = {"zarr": zarr.__version__, "kerchunk": kerchunk.__version__,
             "netCDF4": netCDF4.__version__}
    if found != EXPECTED:
        print(f"expected {EXPECTED}, found {found}", file=sys.stderr)
        return 1
    print(f"zarr {zarr.__version__}, kerchunk {kerchunk.__version__}, "
          f"xarray {xr.__version__}, netCDF4-python {netCDF4.__version__} "
          f"(netCDF-C {netCDF4.__netcdf4libversion__})")
    with tempfile.TemporaryDirectory() as scratch:
        for edition in (2, 3):
            store = Path(scratch) / f"wide_sentinel_v{edition}.zarr"
            write_store(store, edition)
            zip_store(store, ZIPS / f"wide_sentinel_v{edition}.zarr.zip")
            print(f"v{edition}:")
            read_store(store, edition)
            shutil.rmtree(store)
    write_netcdf(NETCDF)
    refs = translate(NETCDF)
    (KERCHUNK / f"{NETCDF.name}.kerchunk.json").write_text(
        json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(f"{NETCDF.name}:")
    with netCDF4.Dataset(NETCDF) as nc:
        for name, v in nc.variables.items():
            print(f"  {name}: netCDF4-python {show(v[:])}")
    with xr.open_dataset(NETCDF) as ds:
        for name in ds.data_vars:
            print(f"  {name}: xarray {ds[name].values.tolist()}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

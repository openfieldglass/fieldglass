#!/usr/bin/env python3
"""Build a netCDF-4 file whose CF attributes are strings, and its kerchunk
reference (#2783).

A CF sentinel or bound stated as several `NC_STRING`s, and a `scale_factor`
or `add_offset` stated as any string, is no number of the variable's type,
and netCDF4-python uses none of them, nor unpacks by the other of a pair.
Fieldglass ignores each as well and reports it as a
`cf.attribute.value-of-type` finding, or `cf.attribute.packing-type` for a
scale or offset. The file,
`string_array_cf_attributes.nc` (NETCDF4), holds on `x` (4) the `short`s
-50, 0, 1 and 2, as each variable:

  * `m`: `missing_value` is the `NC_STRING`s "1" and "2" (the issue's case);
  * `r`: `valid_range` is the `NC_STRING`s "0" and "1";
  * `lo`: `valid_min` is the `NC_STRING`s "1" and "2";
  * `hi`: `valid_max` is the `NC_STRING`s "0" and "1";
  * `s`: `scale_factor` is the one `NC_STRING` "0.5";
  * `sa`: `scale_factor` is the `NC_STRING`s "0.5" and "0.25";
  * `o`: `add_offset` is the `NC_CHAR` text "10";
  * `po`, `ps`, `pl`: `scale_factor` is the `float` 2, and `add_offset`
    the `NC_CHAR` text "10", the one `NC_STRING` "10", or the `NC_STRING`s
    "10" and "20";
  * `pt`: `scale_factor` is the one `NC_STRING` "2", and `add_offset` the
    `float` 10.

netCDF-C refuses a `_FillValue` of `NC_STRING`s on a `short` ("NetCDF:
Invalid argument"), which the builder checks on a file kept in memory. So
h5py adds one, the strings "1" and "2", to a last `short` `f` of -50, 0, 1
and -32767, netCDF's default `short` fill, written by netCDF4-python.

kerchunk 0.2.10's `SingleHdf5ToZarr` then writes the reference
`string_array_cf_attributes.nc.kerchunk.json` under
`crates/fieldglass/tests/fixtures/kerchunk_netcdf/`, where each list of
strings is a JSON list of strings and each one string a JSON string. The
inline threshold is 0, and the URL kerchunk writes into every range is
moved to a template `u` holding the bare file name.

It prints what netCDF4-python reads of each variable, with the warnings it
gives, and what zarr-python reads through the reference, for NOTICE.md.

Usage, from the repo root, with the pre-commit venv's `python3` (kerchunk
0.2.10, zarr 3.3.0, netCDF4 1.7.4, h5py 3.16.0), under the memory cap every netCDF
builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf4_string_array_cf_attribute_fixtures.py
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
import zarr
from kerchunk.hdf import SingleHdf5ToZarr

ROOT = Path(__file__).resolve().parent.parent
FILE = ROOT / "crates/fieldglass-netcdf/tests/fixtures/string_array_cf_attributes.nc"
REFERENCE = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf" / f"{FILE.name}.kerchunk.json"

EXPECTED_KERCHUNK = "0.2.10"
STORED = np.array([-50, 0, 1, 2], dtype="i2")
# Variable, attribute, value: a list is several `NC_STRING`s, a `str` one,
# and a `bytes` one `NC_CHAR` text.
CASES = [
    ("m", "missing_value", ["1", "2"]),
    ("r", "valid_range", ["0", "1"]),
    ("lo", "valid_min", ["1", "2"]),
    ("hi", "valid_max", ["0", "1"]),
    ("s", "scale_factor", "0.5"),
    ("sa", "scale_factor", ["0.5", "0.25"]),
    ("o", "add_offset", b"10"),
]
# Variable, then a pair of a number and one stated as strings: a numeric
# `scale_factor` 2 beside a text `add_offset`, and the other way round.
PAIRS = [
    ("po", ("scale_factor", np.float32(2.0)), ("add_offset", b"10")),
    ("ps", ("scale_factor", np.float32(2.0)), ("add_offset", "10")),
    ("pl", ("scale_factor", np.float32(2.0)), ("add_offset", ["10", "20"])),
    ("pt", ("scale_factor", "2"), ("add_offset", np.float32(10.0))),
]


def state(v, attribute: str, value) -> None:
    if isinstance(value, bytes):
        v.setncattr(attribute, value.decode())
    elif isinstance(value, (str, list)):
        v.setncattr_string(attribute, value)
    else:
        v.setncattr(attribute, value)


def build(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("x", 4)
        for name, attribute, value in CASES:
            v = f.createVariable(name, "i2", ("x",), fill_value=False)
            v.set_auto_maskandscale(False)
            v[:] = STORED
            state(v, attribute, value)
        for name, *pair in PAIRS:
            v = f.createVariable(name, "i2", ("x",), fill_value=False)
            v.set_auto_maskandscale(False)
            v[:] = STORED
            for attribute, value in pair:
                state(v, attribute, value)
    # netCDF-C refuses a `_FillValue` of strings on a number, so no file it
    # writes has one; checked on a file kept in memory.
    with netCDF4.Dataset("refused.nc", "w", format="NETCDF4", diskless=True, persist=False) as f:
        f.createDimension("x", 4)
        v = f.createVariable("f", "i2", ("x",), fill_value=False)
        try:
            v.setncattr_string("_FillValue", ["1", "2"])
        except AttributeError as error:
            print(f"  a _FillValue of NC_STRINGs is refused: {error}")
        else:
            raise SystemExit("netCDF-C wrote a _FillValue of NC_STRINGs")
    # h5py writes one, on `f`, whose last cell is never written and so holds
    # netCDF's default `short` fill.
    with netCDF4.Dataset(path, "a") as f:
        v = f.createVariable("f", "i2", ("x",), fill_value=False)
        v.set_auto_maskandscale(False)
        v[:] = np.array([-50, 0, 1, -32767], dtype="i2")
    with h5py.File(path, "r+") as h:
        h["f"].attrs["_FillValue"] = np.array(["1", "2"], dtype=h5py.string_dtype())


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
    return {name: (dict(array.attrs), np.asarray(array[...]).tolist()) for name, array in group.arrays()}


def main() -> int:
    if kerchunk.__version__ != EXPECTED_KERCHUNK:
        print(
            f"kerchunk {kerchunk.__version__} is not the {EXPECTED_KERCHUNK} the "
            "committed document was built with; NOTICE.md names the version",
            file=sys.stderr,
        )
        return 1
    print(
        f"kerchunk {kerchunk.__version__}, zarr {zarr.__version__},"
        f" h5py {h5py.__version__},"
        f" netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__})"
    )
    FILE.unlink(missing_ok=True)
    build(FILE)
    print(f"{FILE.name} ({FILE.stat().st_size} B)")
    with netCDF4.Dataset(FILE) as f:
        for name, v in f.variables.items():
            with warnings.catch_warnings(record=True) as said:
                warnings.simplefilter("always")
                try:
                    read = v[:]
                    cells = [
                        "--" if m else x
                        for x, m in zip(np.ma.masked_array(read).data.tolist(), np.ma.getmaskarray(read))
                    ]
                except (TypeError, ValueError) as error:
                    cells = f"raises {type(error).__name__}: {error}"
            attrs = {a: v.getncattr(a) for a in v.ncattrs()}
            words = [str(w.message).replace("\n", " ") for w in said]
            print(f"  {name:6} {attrs} -> {cells} {words}")
    refs = translate(FILE)
    REFERENCE.write_text(json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    print(f"{REFERENCE.name}")
    for name, (attrs, values) in through_reference(refs, FILE.parent).items():
        print(f"  {name:6} {attrs} -> {values}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

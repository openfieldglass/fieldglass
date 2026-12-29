#!/usr/bin/env python3
"""Build ``reads_as_v2.zarr.zip``, the zipped Zarr store behind #2632: the
arrays whose values read as another type than they declare, beside ones that
read as declared, for the conformance suite's ``zarr/reads_as/variables``
case (#2561).

A v2 store of six 2 x 2 arrays on ``y`` and ``x``, each in one chunk at
``<name>/0.0``, uncompressed, ``fill_value`` null, holding the stored values
-1, 0, 1 and 2:

  * ``us`` — ``<i2`` with ``_Unsigned`` ``"true"``. Reads as ``ushort``.
  * ``s`` — ``<i2`` with no ``_Unsigned``. Reads as ``short``.
  * ``sf`` — ``<i2`` with ``_Unsigned`` ``"false"``. Reads as ``short``.
  * ``ub`` — ``|i1`` with ``_Unsigned`` ``"True"``. Reads as ``ubyte``.
  * ``b`` — ``|i1`` with ``valid_range`` ``[0, 255]``, the range GDAL
    writes on a byte band. Zarr keeps it signed (#2590): ``byte``.
  * ``bm`` — ``|i1`` with ``valid_min`` 0 and ``valid_max`` 255. ``byte``.

These are the arrays of ``zarr()`` in ``crates/fieldglass/tests/reads_as.rs``,
which requires this archive to list and read as that store does.

xarray writes ``_Unsigned`` on a Zarr array only through its CF encoder, and
no writer the repository pins writes the other attributes on a byte, so the
documents are written by hand and the archive with Python's ``zipfile``,
entries stored (method 0), each modification time pinned to 2026-01-01 so a
rebuild writes the same bytes.

Run from the repo root (standard library only):

    python3 -I tools/build_zarr_reads_as_fixture.py
"""
from __future__ import annotations

import json
import struct
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
OUT = REPO / "crates" / "fieldglass-zarr" / "tests" / "fixtures" / "zips"
STAMP = (2026, 1, 1, 0, 0, 0)
STORED = [-1, 0, 1, 2]


def write(path: Path, entries: list[tuple[str, bytes]]) -> None:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_STORED) as archive:
        for name, data in entries:
            info = zipfile.ZipInfo(name, date_time=STAMP)
            info.compress_type = zipfile.ZIP_STORED
            archive.writestr(info, data)


def doc(value: object) -> bytes:
    return json.dumps(value, indent=2, sort_keys=True).encode()


def array(dtype: str) -> dict:
    return {
        "zarr_format": 2,
        "shape": [2, 2],
        "chunks": [2, 2],
        "dtype": dtype,
        "compressor": None,
        "fill_value": None,
        "order": "C",
        "filters": None,
    }


def main() -> None:
    shorts = struct.pack("<4h", *STORED)
    bytes_ = struct.pack("<4b", *STORED)
    dims = {"_ARRAY_DIMENSIONS": ["y", "x"]}
    arrays = [
        ("us", "<i2", shorts, {**dims, "_Unsigned": "true"}),
        ("s", "<i2", shorts, dims),
        ("sf", "<i2", shorts, {**dims, "_Unsigned": "false"}),
        ("ub", "|i1", bytes_, {**dims, "_Unsigned": "True"}),
        ("b", "|i1", bytes_, {**dims, "valid_range": [0, 255]}),
        ("bm", "|i1", bytes_, {**dims, "valid_min": 0, "valid_max": 255}),
    ]
    entries = [(".zgroup", doc({"zarr_format": 2}))]
    for name, dtype, chunk, attrs in arrays:
        entries.append((f"{name}/.zarray", doc(array(dtype))))
        entries.append((f"{name}/.zattrs", doc(attrs)))
        entries.append((f"{name}/0.0", chunk))
    write(OUT / "reads_as_v2.zarr.zip", entries)


if __name__ == "__main__":
    main()

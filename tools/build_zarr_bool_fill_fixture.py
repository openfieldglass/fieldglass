#!/usr/bin/env python3
"""Build ``bool_fill_v2.zarr.zip``, the zipped Zarr store behind #2699: v2
``bool`` arrays whose ``fill_value`` is ``false`` or ``true``, beside a
numeric array whose fill is 0, each with chunks written and one the store
never wrote.

An unconsolidated v2 store, uncompressed, of:

  * ``flag_false`` — a 3 x 2 ``|b1`` array on ``y`` and ``x`` in chunks of
    one row (``0.0``, ``1.0``; ``2.0`` is never written), ``fill_value``
    ``false``, the fill zarr-python 2.18.7 writes for a ``bool`` array by
    default (``zarr.zeros``, ``zarr.create``, ``zarr.open_array`` and
    ``zarr.array`` all write ``false``). Rows ``[False, True]`` and
    ``[True, False]``.
  * ``flag_true`` — the same with ``fill_value`` ``true``.
  * ``count`` — the same shape as ``|u1``, ``fill_value`` 0, rows ``[0, 1]``
    and ``[2, 0]``.
  * ``level`` — a ``|b1`` coordinate of three points in chunks of one,
    ``fill_value`` ``false``: ``0`` holds ``False``, ``1`` holds ``True``,
    ``2`` is never written.
  * ``t`` — a 3 x 3 x 2 ``|u1`` array on ``level``, ``y`` and ``x``,
    ``fill_value`` null, one chunk holding 0..17, so a Session lists it and
    reads ``level`` as its axis.

A v2 ``bool`` array's fill does not mask its stored values, and a chunk the
store never wrote reads as missing (#2699). ``count`` is the numeric case,
whose fill is still its ``_FillValue``, so its stored 0s are missing too.

Each ``.zarray`` holds the keys zarr-python 2.18.7 writes for such an array,
written by hand so each value is exactly as stated here. The archive is
written with Python's ``zipfile``, entries stored (method 0), each
modification time pinned to 2026-01-01 so a rebuild writes the same bytes,
as ``tools/build_zarr_reads_as_fixture.py`` writes its archive.

Run from the repo root (standard library only):

    python3 -I tools/build_zarr_bool_fill_fixture.py
"""
from __future__ import annotations

import json
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
OUT = REPO / "crates" / "fieldglass-zarr" / "tests" / "fixtures" / "zips"
STAMP = (2026, 1, 1, 0, 0, 0)


def write(path: Path, entries: list[tuple[str, bytes]]) -> None:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_STORED) as archive:
        for name, data in entries:
            info = zipfile.ZipInfo(name, date_time=STAMP)
            info.compress_type = zipfile.ZIP_STORED
            archive.writestr(info, data)


def doc(value: object) -> bytes:
    return json.dumps(value, indent=4, sort_keys=True).encode()


def array(dtype: str, fill: object, shape: list[int], chunks: list[int]) -> dict:
    return {
        "zarr_format": 2,
        "shape": shape,
        "chunks": chunks,
        "dtype": dtype,
        "compressor": None,
        "fill_value": fill,
        "order": "C",
        "filters": None,
    }


def main() -> None:
    plane = {"_ARRAY_DIMENSIONS": ["y", "x"]}
    flags = {"0.0": bytes([0, 1]), "1.0": bytes([1, 0])}
    arrays = [
        ("flag_false", array("|b1", False, [3, 2], [1, 2]), plane, flags),
        ("flag_true", array("|b1", True, [3, 2], [1, 2]), plane, flags),
        (
            "count",
            array("|u1", 0, [3, 2], [1, 2]),
            plane,
            {"0.0": bytes([0, 1]), "1.0": bytes([2, 0])},
        ),
        (
            "level",
            array("|b1", False, [3], [1]),
            {"_ARRAY_DIMENSIONS": ["level"]},
            {"0": bytes([0]), "1": bytes([1])},
        ),
        (
            "t",
            array("|u1", None, [3, 3, 2], [3, 3, 2]),
            {"_ARRAY_DIMENSIONS": ["level", "y", "x"]},
            {"0.0.0": bytes(range(18))},
        ),
    ]
    entries = [(".zgroup", doc({"zarr_format": 2}))]
    for name, zarray, attrs, chunks in arrays:
        entries.append((f"{name}/.zarray", doc(zarray)))
        entries.append((f"{name}/.zattrs", doc(attrs)))
        # The last chunk of each but `t` is never written.
        for key, chunk in chunks.items():
            entries.append((f"{name}/{key}", chunk))
    write(OUT / "bool_fill_v2.zarr.zip", entries)


if __name__ == "__main__":
    main()

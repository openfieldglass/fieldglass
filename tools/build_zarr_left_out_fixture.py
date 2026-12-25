#!/usr/bin/env python3
"""Build ``left_out_v3.zarr.zip``, the zipped Zarr store behind #2389: two
arrays the reader leaves out, each with a code of its own, beside one it
reads.

  * ``tas`` — a 2 x 3 ``float32`` array of 0..5 in one regular chunk, at
    ``tas/c/0/0``. It reads.
  * ``ragged`` — a 4 x 3 ``float32`` array in a ``rectilinear`` chunk grid
    (rows in chunks of 1 and 3), which the reader does not read. Left out as
    ``rectilinear_chunks``, which #2074 tracks. No chunk is written.
  * ``broken`` — a ``zarr.json`` that is not JSON. Left out as
    ``unreadable_document`` naming ``zarr.json``.

The ``rectilinear`` grid is the zarr-extensions one, with its chunk sizes
given inline. No writer the repository pins writes it, so the documents are
written by hand and the archive with Python's ``zipfile``, entries stored
(method 0), each modification time pinned to 2026-01-01 so a rebuild writes
the same bytes.

Run from the repo root (standard library only):

    python3 -I tools/build_zarr_left_out_fixture.py
"""
from __future__ import annotations

import json
import struct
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
    return json.dumps(value, indent=2, sort_keys=True).encode()


def array(shape: list[int], grid: dict) -> dict:
    return {
        "zarr_format": 3,
        "node_type": "array",
        "shape": shape,
        "data_type": "float32",
        "chunk_grid": grid,
        "chunk_key_encoding": {"name": "default"},
        "fill_value": 0.0,
        "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}],
        "dimension_names": ["y", "x"],
    }


def main() -> None:
    regular = {"name": "regular", "configuration": {"chunk_shape": [2, 3]}}
    rectilinear = {
        "name": "rectilinear",
        "configuration": {"kind": "inline", "chunk_shapes": [[1, 3], [3]]},
    }
    write(
        OUT / "left_out_v3.zarr.zip",
        [
            ("zarr.json", doc({"zarr_format": 3, "node_type": "group"})),
            ("tas/zarr.json", doc(array([2, 3], regular))),
            ("tas/c/0/0", struct.pack("<6f", 0, 1, 2, 3, 4, 5)),
            ("ragged/zarr.json", doc(array([4, 3], rectilinear))),
            ("broken/zarr.json", b'{"zarr_format": 3, "node_type": '),
        ],
    )


if __name__ == "__main__":
    main()

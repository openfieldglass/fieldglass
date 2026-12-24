#!/usr/bin/env python3
"""Build the two zipped Zarr stores behind #2338: every metadata repair the
Zarr reader makes, each of which ``Session::findings`` reports.

No writer produces these faults, so the documents are written by hand and
the archives with Python's ``zipfile``, entries stored (method 0), each
modification time pinned to 2026-01-01 so a rebuild writes the same bytes.

``repairs_v2.zarr.zip``, a consolidated v2 store:

  * ``.zmetadata`` states no ``zarr_consolidated_format`` (read as 1);
  * its root ``.zgroup`` states no ``zarr_format`` (read as 2);
  * ``/t/.zarray`` has a leading ``/`` (the array is named ``t``) and states
    no ``zarr_format`` (read as 2); ``t`` is a 4-element ``<i2`` array of
    1..4, its one chunk at ``/t/0``, the prefix its document is stored
    under, as zarr-python copies store keys into ``.zmetadata``;
  * ``g/.zgroup`` states ``zarr_format`` 3 (the group is listed without its
    attributes);
  * ``h/.zattrs`` is a list (not read);
  * every entry name separates folders with a backslash (``\\t\\0``), as older
    .NET ``ZipFile`` writes them, and none with a slash (read with ``/``).

``repairs_v3.zarr.zip``, an unconsolidated v3 store:

  * the root ``zarr.json`` states no ``zarr_format`` (read as 3);
  * ``a/zarr.json`` states ``node_type`` ``"Array"`` (read as a group);
  * ``b/zarr.json`` is a 4-element ``int16`` array of 1..4 stating no
    ``zarr_format`` (read as 3), its one chunk at ``b/c/0``.

Run from the repo root (standard library only):

    python3 -I tools/build_zarr_repair_fixtures.py
"""
from __future__ import annotations

import json
import struct
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
OUT = REPO / "crates" / "fieldglass-zarr" / "tests" / "fixtures" / "zips"
STAMP = (2026, 1, 1, 0, 0, 0)

VALUES = struct.pack("<4h", 1, 2, 3, 4)


def write(path: Path, entries: list[tuple[str, bytes]]) -> None:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_STORED) as archive:
        for name, data in entries:
            info = zipfile.ZipInfo(name, date_time=STAMP)
            info.compress_type = zipfile.ZIP_STORED
            archive.writestr(info, data)


def doc(value: object) -> bytes:
    return json.dumps(value, indent=2, sort_keys=True).encode()


def v2() -> list[tuple[str, bytes]]:
    zarray = {
        "shape": [4],
        "chunks": [4],
        "dtype": "<i2",
        "fill_value": 0,
        "order": "C",
        "compressor": None,
        "filters": None,
    }
    zmetadata = {
        "metadata": {
            ".zgroup": {},
            "/t/.zarray": zarray,
            "g/.zgroup": {"zarr_format": 3},
            "g/.zattrs": {"title": "not read"},
            "h/.zgroup": {"zarr_format": 2},
            "h/.zattrs": ["not", "an", "object"],
        }
    }
    return [(".zmetadata", doc(zmetadata)), ("\\t\\0", VALUES)]


def v3() -> list[tuple[str, bytes]]:
    array = {
        "node_type": "array",
        "shape": [4],
        "data_type": "int16",
        "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [4]}},
        "chunk_key_encoding": {"name": "default"},
        "fill_value": 0,
        "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}],
    }
    return [
        ("zarr.json", doc({"node_type": "group"})),
        ("a/zarr.json", doc({"zarr_format": 3, "node_type": "Array"})),
        ("b/zarr.json", doc(array)),
        ("b/c/0", VALUES),
    ]


def main() -> None:
    write(OUT / "repairs_v2.zarr.zip", v2())
    write(OUT / "repairs_v3.zarr.zip", v3())


if __name__ == "__main__":
    main()

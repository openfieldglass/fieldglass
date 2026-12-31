#!/usr/bin/env python3
"""Build the zipped Zarr stores and the reference document behind #2459:
arrays that give a dimension of their group another length. The reader lists
one longer than its dimension's coordinate, or that gives one dimension two
lengths, on anonymous axes of its own lengths with a note, and reads one
shorter than its dimension at the dimension's length, with a finding (#2694).
With no coordinate, a dimension is as long as its longest axis.

Every store holds the same nodes, all ``int16`` (little-endian), each in one
chunk, each array's values its own (``base + index``) so a read that returns
another array's values fails:

Root group:

  * ``a`` — 5 values on ``x`` (base 10). Sorts before the coordinate ``x``,
    which gives ``x`` 3 values, so ``a`` is the one on anonymous axes.
  * ``grid`` — 3 x 4 on ``x``, ``y`` (base 100). ``y`` has no coordinate
    and ``wide`` gives it 6, so ``grid`` is read 3 x 6.
  * ``phony_named`` — 7 values on a dimension its writer named
    ``phony_dim_0`` (base 200). No anonymous axis may take that name.
  * ``twice`` — 2 x 3 on ``z``, ``z`` (base 300): one dimension, two lengths.
  * ``wide`` — 3 x 6 on ``x``, ``y`` (base 400). It gives ``y`` its 6.
  * ``x`` — 3 values on ``x`` (base 0), the coordinate.

Group ``g``, which has no coordinate:

  * ``g/p`` — 2 values on ``t`` (base 500); ``g/q`` — 4 on ``t`` (base 600).
    Neither is a coordinate, so the longest, ``g/q``, gives ``t``, and
    ``g/p`` is read 4 long.
  * ``g/r`` — 9 values on ``x`` (base 700). Dimensions are shared within a
    group, so this ``x`` is not the root's.
  * ``g/u`` — 1 value on ``s`` (base 800); ``g/v`` — 2 on ``s`` (base 900),
    so ``g/u`` is read 2 long.
  * ``g/w`` — 8 values with no names (base 1000): ``phony_dim_0``, as a
    clashing array's axes are numbered last.

Written:

  * ``clash_v2.zarr.zip`` — Zarr v2, ``_ARRAY_DIMENSIONS``, one ``.zarray``
    and ``.zattrs`` per array, no ``.zmetadata``, so the reader walks it.
  * ``clash_v2_consolidated.zarr.zip`` — the root ``.zgroup`` and a
    ``.zmetadata`` holding every document, and the chunks; no document of
    its own for any node below the root, so only the consolidated path can
    read it, as a store built from references may be.
  * ``clash_v3.zarr.zip`` — Zarr v3, ``dimension_names``, a ``zarr.json``
    per node.
  * ``clash_v3_consolidated.zarr.zip`` — only the root ``zarr.json``, every
    node in its ``consolidated_metadata``, and the chunks.
  * ``clash_v2.kerchunk.json``, in ``fieldglass-fetchplan``'s
    ``tests/fixtures/zarr/`` (its test reads it, and a published crate's
    tests may read only its own files) — a kerchunk version 1 reference
    document of ``clash_v2``: each document inline as text, each chunk
    inline as ``base64:``.

No writer the repository pins writes such a store: zarr-python writes
``_ARRAY_DIMENSIONS`` only through xarray, which refuses to (and refuses to
read one: ``conflicting sizes for dimension``), so the documents are written
by hand and each archive with Python's ``zipfile``, entries stored (method 0),
each modification time pinned to 2026-01-01 so a rebuild writes the same
bytes.

Run from the repo root (standard library only):

    python3 -I tools/build_zarr_dimension_clash_fixtures.py
"""
from __future__ import annotations

import base64
import json
import struct
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
FIXTURES = REPO / "crates" / "fieldglass-zarr" / "tests" / "fixtures"
FETCHPLAN_FIXTURES = REPO / "crates" / "fieldglass-fetchplan" / "tests" / "fixtures" / "zarr"
STAMP = (2026, 1, 1, 0, 0, 0)

# (path, shape, dimension names or None for none, base of its values)
ARRAYS = [
    ("a", [5], ["x"], 10),
    ("grid", [3, 4], ["x", "y"], 100),
    ("phony_named", [7], ["phony_dim_0"], 200),
    ("twice", [2, 3], ["z", "z"], 300),
    ("wide", [3, 6], ["x", "y"], 400),
    ("x", [3], ["x"], 0),
    ("g/p", [2], ["t"], 500),
    ("g/q", [4], ["t"], 600),
    ("g/r", [9], ["x"], 700),
    ("g/u", [1], ["s"], 800),
    ("g/v", [2], ["s"], 900),
    ("g/w", [8], None, 1000),
]
GROUPS = ["g"]


def doc(value: object) -> bytes:
    return json.dumps(value, indent=2, sort_keys=True).encode()


def values(shape: list[int], base: int) -> bytes:
    count = 1
    for n in shape:
        count *= n
    return struct.pack(f"<{count}h", *range(base, base + count))


def v2_array(shape: list[int]) -> dict:
    return {
        "zarr_format": 2,
        "shape": shape,
        "chunks": shape,
        "dtype": "<i2",
        "compressor": None,
        "fill_value": 0,
        "filters": None,
        "order": "C",
    }


def v3_array(shape: list[int], names: list[str] | None) -> dict:
    array = {
        "zarr_format": 3,
        "node_type": "array",
        "shape": shape,
        "data_type": "int16",
        "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": shape}},
        "chunk_key_encoding": {"name": "default", "configuration": {"separator": "/"}},
        "fill_value": 0,
        "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}],
        "dimension_names": names,
        "attributes": {},
    }
    if names is None:
        del array["dimension_names"]
    return array


V3_GROUP = {"zarr_format": 3, "node_type": "group", "attributes": {}}


def v2_entries(consolidated: bool) -> list[tuple[str, bytes]]:
    metadata: dict[str, object] = {".zgroup": {"zarr_format": 2}}
    chunks = []
    for group in GROUPS:
        metadata[f"{group}/.zgroup"] = {"zarr_format": 2}
    for path, shape, names, base in ARRAYS:
        metadata[f"{path}/.zarray"] = v2_array(shape)
        metadata[f"{path}/.zattrs"] = {} if names is None else {"_ARRAY_DIMENSIONS": names}
        chunks.append((f"{path}/" + ".".join("0" for _ in shape), values(shape, base)))
    if consolidated:
        documents = [
            (".zgroup", doc({"zarr_format": 2})),
            (".zmetadata", doc({"zarr_consolidated_format": 1, "metadata": metadata})),
        ]
    else:
        documents = [(key, doc(value)) for key, value in metadata.items()]
    return documents + chunks


def v3_entries(consolidated: bool) -> list[tuple[str, bytes]]:
    nodes: dict[str, dict] = {group: V3_GROUP for group in GROUPS}
    chunks = []
    for path, shape, names, base in ARRAYS:
        nodes[path] = v3_array(shape, names)
        chunks.append((f"{path}/c/" + "/".join("0" for _ in shape), values(shape, base)))
    if consolidated:
        root = dict(V3_GROUP)
        root["consolidated_metadata"] = {
            "kind": "inline",
            "must_understand": False,
            "metadata": nodes,
        }
        documents = [("zarr.json", doc(root))]
    else:
        documents = [("zarr.json", doc(V3_GROUP))] + [
            (f"{path}/zarr.json", doc(node)) for path, node in nodes.items()
        ]
    return documents + chunks


def write_zip(path: Path, entries: list[tuple[str, bytes]]) -> None:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_STORED) as archive:
        for name, data in entries:
            info = zipfile.ZipInfo(name, date_time=STAMP)
            info.compress_type = zipfile.ZIP_STORED
            archive.writestr(info, data)


def kerchunk(entries: list[tuple[str, bytes]]) -> bytes:
    refs = {}
    for key, data in entries:
        if key.rsplit("/", 1)[-1].startswith("."):
            refs[key] = data.decode()
        else:
            refs[key] = "base64:" + base64.b64encode(data).decode()
    return (json.dumps({"version": 1, "refs": refs}, indent=1, sort_keys=True) + "\n").encode()


def main() -> None:
    zips = FIXTURES / "zips"
    write_zip(zips / "clash_v2.zarr.zip", v2_entries(consolidated=False))
    write_zip(zips / "clash_v2_consolidated.zarr.zip", v2_entries(consolidated=True))
    write_zip(zips / "clash_v3.zarr.zip", v3_entries(consolidated=False))
    write_zip(zips / "clash_v3_consolidated.zarr.zip", v3_entries(consolidated=True))
    (FETCHPLAN_FIXTURES / "clash_v2.kerchunk.json").write_bytes(kerchunk(v2_entries(consolidated=False)))


if __name__ == "__main__":
    main()

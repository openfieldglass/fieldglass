#!/usr/bin/env python3
"""Build the Zarr decode fixtures and their value oracles (#246).

Writes two things, from one source array so both crates see the same data:

  * ``crates/fieldglass-zarr/tests/fixtures/`` — one real store per codec
    combination, written by ``zarr-python``, plus ``oracle.json`` naming the
    values every chunk must decode to. This is what proves the codec chain: the
    chunk bytes were produced by the reference implementation, not by a second
    copy of this repository's arithmetic.
  * ``crates/fieldglass-fetchplan/tests/fixtures/zarr/`` — the *metadata*
    documents of the same stores, one object holding their chunks laid end to
    end, and three kerchunk reference documents addressing it. Addressing is
    that crate's question, decoding is the other's, and neither should have to
    reach into the other's fixture directory to be tested.

The stores are deliberately tiny — a 4x6 float32 array in 2x3 chunks — because
what is under test is the framing, not the volume. Two exceptions are big
enough on purpose: ``blosc_multiblock`` is large enough that blosc cuts it into
several blocks (so the block-offset table, the per-block split rule and the
short last block are all exercised), and ``blosc_bitshuffle_ragged`` has an
element count that is not a multiple of eight, which is the case blosc leaves
un-shuffled.

Run from the repo root. Needs ``zarr`` and ``numcodecs``:

    python3 tools/build_zarr_fixtures.py                # the whole corpus
    python3 tools/build_zarr_fixtures.py --plan-only    # the planner's half
    python3 tools/build_zarr_fixtures.py --windows-only # the window stores (#1083)
    python3 tools/build_zarr_fixtures.py --transposed-shards-only  # #1343
    python3 tools/build_zarr_fixtures.py --wrapped-shards-only     # #1303
    python3 tools/build_zarr_fixtures.py --fixedscaleoffset-only   # #1823
    python3 tools/build_zarr_fixtures.py --zips-only               # #2066

``--plan-only`` rebuilds the ``fieldglass-fetchplan`` fixtures from the
committed stores without rewriting the corpus, which matters because gzip
stamps a timestamp into each chunk it writes: a full run diffs every gzip case
even when nothing changed.
"""
from __future__ import annotations

import base64
import io
import json
import math
import shutil
import struct
import sys
import time
import types
import zipfile
from pathlib import Path

import numcodecs
import numpy as np
import zarr
from zarr.codecs import (
    BloscCodec,
    BytesCodec,
    Crc32cCodec,
    GzipCodec,
    ShardingCodec,
    TransposeCodec,
    ZstdCodec,
)

ZARR_FIXTURES = Path("crates/fieldglass-zarr/tests/fixtures")
PLAN_FIXTURES = Path("crates/fieldglass-fetchplan/tests/fixtures/zarr")

# The array every store holds, unless a case says otherwise. Values that are
# exactly representable in float32 and distinct, so a mis-ordered chunk is a
# wrong number rather than a plausible one.
BASE = (np.arange(24, dtype="<f4") * 0.5).reshape(4, 6)
CHUNKS = (2, 3)


# Files under a fixture directory that this script does not write and must not
# delete. `NOTICE.md` records where every fixture came from, which is a
# committed document about the corpus rather than part of it — and a `rmtree`
# that took it out left the corpus undocumented until someone noticed the
# deletion in `git status`.
KEEP = {"NOTICE.md"}


def clean(path: Path) -> None:
    """Empty a fixture directory of everything this script writes."""
    if not path.exists():
        path.mkdir(parents=True)
        return
    for entry in path.iterdir():
        if entry.name in KEEP:
            continue
        if entry.is_dir():
            shutil.rmtree(entry)
        else:
            entry.unlink()


def write_v2(root: Path, name: str, *, data, chunks, compressor, filters=None, order="C", dtype=None):
    """One Zarr v2 array in its own store directory."""
    store = root / name
    if store.exists():
        shutil.rmtree(store)
    array = zarr.create_array(
        store=str(store),
        shape=data.shape,
        chunks=chunks,
        dtype=dtype or data.dtype,
        zarr_format=2,
        compressors=[compressor] if compressor is not None else None,
        filters=[filters] if filters is not None else None,
        order=order,
    )
    array[...] = data
    return store


def write_v3(root: Path, name: str, *, data, chunks, shards=None, serializer=None, compressors=None, filters=None):
    """One Zarr v3 array in its own store directory."""
    store = root / name
    if store.exists():
        shutil.rmtree(store)
    kwargs = {}
    if serializer is not None:
        kwargs["serializer"] = serializer
    if compressors is not None:
        kwargs["compressors"] = compressors
    if filters is not None:
        kwargs["filters"] = filters
    if shards is not None:
        kwargs["shards"] = shards
    array = zarr.create_array(
        store=str(store),
        shape=data.shape,
        chunks=chunks,
        dtype=data.dtype,
        zarr_format=3,
        **kwargs,
    )
    array[...] = data
    return store


def chunk_records(data, chunks, keys, *, ramp) -> list[dict]:
    """Each chunk file, with the values it must decode to.

    The expected values are computed from the source array and the chunk grid,
    never by reading the store back: an oracle produced by the code under test
    would agree with a wrong decoder.

    ``ramp`` replaces the value list with the arithmetic sequence that produced
    it. One fixture is 200,000 elements — large on purpose, so blosc cuts it
    into several blocks — and writing those out would make the committed oracle
    two megabytes to prove a property about a block table.
    """
    records = []
    grid = [-(-n // c) for n, c in zip(data.shape, chunks)]
    for index, key in zip(np.ndindex(*grid), keys):
        block = np.zeros(chunks, dtype=data.dtype)
        region = tuple(
            slice(i * c, min((i + 1) * c, n)) for i, c, n in zip(index, chunks, data.shape)
        )
        piece = data[region]
        block[tuple(slice(0, s) for s in piece.shape)] = piece
        flat = block.ravel()
        record = {"index": list(index), "key": key}
        if ramp is None:
            record["values"] = [float(v) for v in flat]
        else:
            start, step = ramp
            expected = start + step * np.arange(flat.size, dtype="f8")
            assert np.array_equal(flat.astype("f8"), expected), "the ramp must describe the data"
            record["ramp"] = {"start": start, "step": step, "count": int(flat.size)}
        records.append(record)
    return records


def shard_records(data, shard_shape, inner_shape, keys, written) -> list[dict]:
    """Each shard file, with the values of every inner chunk it holds.

    ``written`` is the region of the array that was actually assigned. An inner
    chunk outside it was never written, so the shard index carries the
    empty-chunk sentinel for it and the decoder must report `None` rather than
    a block of the fill value — the two are different answers, and only the
    index can tell them apart.
    """
    records = []
    grid = [-(-n // c) for n, c in zip(data.shape, shard_shape)]
    inner_grid = [s // i for s, i in zip(shard_shape, inner_shape)]
    for index, key in zip(np.ndindex(*grid), keys):
        inner = []
        for sub in np.ndindex(*inner_grid):
            origin = [
                o * s + j * i for o, s, j, i in zip(index, shard_shape, sub, inner_shape)
            ]
            region = tuple(slice(o, o + i) for o, i in zip(origin, inner_shape))
            present = all(
                o + i <= w for o, i, w in zip(origin, inner_shape, written)
            )
            if not present:
                inner.append(None)
                continue
            inner.append([float(v) for v in data[region].ravel()])
        records.append({"index": list(index), "key": key, "inner": inner})
    return records


def collect(
    store: Path,
    data,
    chunks,
    *,
    edition: int,
    sharded: bool = False,
    ramp=None,
    inner_shape=None,
    written=None,
) -> dict:
    """The oracle entry for one store: where its chunks are and what they hold.

    The chunk *bytes* are not copied in here — the store on disk is the fixture,
    and a second base64 copy of it in the oracle would be a second thing to keep
    in step.
    """
    meta_name = "zarr.json" if edition == 3 else ".zarray"
    arrays = sorted(p for p in store.rglob(meta_name) if p.parent != store)
    if not arrays:
        # `create_array` with a store path puts the array at the store root.
        arrays = [store / meta_name]
    meta_path = arrays[0]
    array_dir = meta_path.parent

    chunk_files = sorted(
        p
        for p in array_dir.rglob("*")
        if p.is_file() and p.name not in {meta_name, ".zarray", ".zattrs"}
    )
    keys = [str(p.relative_to(store)).replace("\\", "/") for p in chunk_files]
    records = (
        shard_records(data, chunks, inner_shape, keys, written)
        if sharded
        else chunk_records(data, chunks, keys, ramp=ramp)
    )
    return {
        "metadata": str(meta_path.relative_to(store)).replace("\\", "/"),
        "sharded": sharded,
        "chunks": records,
    }


def main() -> None:
    # The planner's fixtures derive from the committed stores, so refreshing
    # them needs no rewrite of the corpus — and rewriting the corpus is not
    # free: gzip stamps a timestamp into every chunk it writes, so a full run
    # produces a diff in every gzip case whether or not anything changed.
    if "--plan-only" in sys.argv:
        clean(PLAN_FIXTURES)
        write_plan_fixtures()
        print(f"wrote the planner's addressing fixtures to {PLAN_FIXTURES}")
        return
    # The store corpus (#658) is its own flag for the reason `--plan-only` is:
    # rewriting the codec corpus churns every gzip chunk, and the stores do not
    # depend on it.
    if "--stores-only" in sys.argv:
        write_store_fixtures()
        return
    # The NetCDF twin of the CF stores (#704), on its own flag for the same
    # reason: writing it should not churn the stores beside it.
    if "--twin-only" in sys.argv:
        write_cf_twin()
        return
    # The window stores (#1083), likewise on their own.
    if "--windows-only" in sys.argv:
        write_window_fixtures()
        return
    # The transposed shards (#1343), likewise.
    if "--transposed-shards-only" in sys.argv:
        write_transposed_shard_fixtures()
        return
    # The shards behind bytes->bytes codecs (#1303), likewise.
    if "--wrapped-shards-only" in sys.argv:
        write_wrapped_shard_fixtures()
        return
    # The numcodecs `fixedscaleoffset` filter (#1823), likewise.
    if "--fixedscaleoffset-only" in sys.argv:
        write_fixedscaleoffset_fixtures()
        return
    # The zipped stores (#2066), likewise. They copy the committed stores, so
    # this flag needs no rewrite of those either.
    if "--zips-only" in sys.argv:
        write_zip_fixtures()
        return

    clean(ZARR_FIXTURES)
    clean(PLAN_FIXTURES)
    oracle: dict[str, dict] = {}

    blosc_cases = {
        f"blosc_{cname}_{shname}": numcodecs.Blosc(cname=cname, clevel=5, shuffle=shuffle)
        for cname in ("blosclz", "lz4", "lz4hc", "zlib", "zstd")
        for shname, shuffle in (
            ("noshuffle", numcodecs.Blosc.NOSHUFFLE),
            ("shuffle", numcodecs.Blosc.SHUFFLE),
            ("bitshuffle", numcodecs.Blosc.BITSHUFFLE),
        )
    }
    v2_cases = {
        "raw": (None, None, "C"),
        "fortran_order": (None, None, "F"),
        "zlib": (numcodecs.Zlib(level=6), None, "C"),
        "gzip": (numcodecs.GZip(level=6), None, "C"),
        "zstd": (numcodecs.Zstd(level=3), None, "C"),
        "lz4": (numcodecs.LZ4(acceleration=1), None, "C"),
        "shuffle_zlib": (numcodecs.Zlib(level=6), numcodecs.Shuffle(elementsize=4), "C"),
        **{name: (codec, None, "C") for name, codec in blosc_cases.items()},
    }
    for name, (compressor, filters, order) in v2_cases.items():
        store = write_v2(
            ZARR_FIXTURES,
            name,
            data=BASE,
            chunks=CHUNKS,
            compressor=compressor,
            filters=filters,
            order=order,
        )
        oracle[name] = collect(store, BASE, CHUNKS, edition=2)

    # Big enough that blosc splits it into several blocks, so the block-offset
    # table, the per-block split rule and the un-split short last block are all
    # exercised. One chunk, so the whole thing is one blosc buffer.
    big = (np.arange(200_000, dtype="<f4") * 0.25).reshape(400, 500)
    store = write_v2(
        ZARR_FIXTURES,
        "blosc_multiblock",
        data=big,
        chunks=big.shape,
        compressor=numcodecs.Blosc(cname="lz4", clevel=5, shuffle=numcodecs.Blosc.SHUFFLE),
    )
    oracle["blosc_multiblock"] = collect(
        store, big, big.shape, edition=2, ramp=(0.0, 0.25)
    )

    # An element count that is not a multiple of eight: blosc's bit shuffle
    # declines the block outright, and a decoder that transposed the aligned
    # head would corrupt it.
    ragged = (np.arange(150, dtype="<f4") * 3.0).reshape(10, 15)
    store = write_v2(
        ZARR_FIXTURES,
        "blosc_bitshuffle_ragged",
        data=ragged,
        chunks=ragged.shape,
        compressor=numcodecs.Blosc(cname="lz4", clevel=5, shuffle=numcodecs.Blosc.BITSHUFFLE),
    )
    oracle["blosc_bitshuffle_ragged"] = collect(store, ragged, ragged.shape, edition=2)

    # Big-endian storage: the byte order is a property of the file, and a
    # decoder that assumed little would read every value as noise.
    big_endian = BASE.astype(">f4")
    store = write_v2(
        ZARR_FIXTURES,
        "big_endian",
        data=big_endian,
        chunks=CHUNKS,
        compressor=numcodecs.Zlib(level=6),
        dtype=">f4",
    )
    oracle["big_endian"] = collect(store, big_endian, CHUNKS, edition=2)

    # An integer type, so the value path is exercised somewhere other than a
    # float: `int16` is what packed satellite and reanalysis archives store.
    ints = (np.arange(24, dtype="<i2") - 12).reshape(4, 6)
    store = write_v2(
        ZARR_FIXTURES,
        "int16",
        data=ints,
        chunks=CHUNKS,
        compressor=numcodecs.Blosc(cname="zstd", clevel=5, shuffle=numcodecs.Blosc.SHUFFLE),
    )
    oracle["int16"] = collect(store, ints, CHUNKS, edition=2)

    v3_cases = {
        "v3_bytes": {"serializer": BytesCodec(endian="little"), "compressors": []},
        "v3_gzip": {"serializer": BytesCodec(endian="little"), "compressors": [GzipCodec(level=5)]},
        "v3_zstd": {"serializer": BytesCodec(endian="little"), "compressors": [ZstdCodec(level=3)]},
        "v3_blosc": {
            "serializer": BytesCodec(endian="little"),
            "compressors": [BloscCodec(cname="zstd", clevel=3, shuffle="shuffle")],
        },
        "v3_crc32c": {
            "serializer": BytesCodec(endian="little"),
            "compressors": [Crc32cCodec()],
        },
        # A bytes->bytes codec ahead of a compressor, which v3 allows in any
        # order: the compressor then decodes to more than the chunk, the
        # checksum still on it, or another compressor's frame, which on a
        # chunk this small is longer than the chunk (#1012).
        "v3_crc32c_zstd": {
            "serializer": BytesCodec(endian="little"),
            "compressors": [Crc32cCodec(), ZstdCodec(level=3)],
        },
        "v3_crc32c_gzip": {
            "serializer": BytesCodec(endian="little"),
            "compressors": [Crc32cCodec(), GzipCodec(level=5)],
        },
        "v3_crc32c_blosc": {
            "serializer": BytesCodec(endian="little"),
            "compressors": [Crc32cCodec(), BloscCodec(cname="zstd", clevel=3, shuffle="shuffle")],
        },
        "v3_zstd_gzip": {
            "serializer": BytesCodec(endian="little"),
            "compressors": [ZstdCodec(level=3), GzipCodec(level=5)],
        },
        "v3_big_endian": {"serializer": BytesCodec(endian="big"), "compressors": []},
        "v3_transpose": {
            "serializer": BytesCodec(endian="little"),
            "compressors": [],
            "filters": [TransposeCodec(order=(1, 0))],
        },
    }
    for name, kwargs in v3_cases.items():
        store = write_v3(ZARR_FIXTURES, name, data=BASE, chunks=CHUNKS, **kwargs)
        oracle[name] = collect(store, BASE, CHUNKS, edition=3)

    # Sharding: a 4x6 shard of 2x3 inner chunks, so the index holds four
    # entries and the inner grid is genuinely two-dimensional.
    store = write_v3(
        ZARR_FIXTURES,
        "v3_shard",
        data=BASE,
        chunks=CHUNKS,
        shards=(4, 6),
        compressors=[GzipCodec(level=5)],
    )
    oracle["v3_shard"] = collect(
        store, BASE, (4, 6), edition=3, sharded=True, inner_shape=CHUNKS, written=(4, 6)
    )

    # A sharded array with a chunk that was never written, so the index's
    # all-ones sentinel appears in a real fixture rather than only in a
    # hand-built one. Written through a plain `__setitem__` of a region, which
    # is how a partly-filled shard actually arises.
    sparse_store = ZARR_FIXTURES / "v3_shard_sparse"
    if sparse_store.exists():
        shutil.rmtree(sparse_store)
    sparse = zarr.create_array(
        store=str(sparse_store),
        shape=(4, 6),
        chunks=CHUNKS,
        shards=(4, 6),
        dtype="float32",
        zarr_format=3,
        fill_value=0.0,
    )
    sparse[0:2, 0:3] = BASE[0:2, 0:3]
    expected = np.zeros((4, 6), dtype="<f4")
    expected[0:2, 0:3] = BASE[0:2, 0:3]
    oracle["v3_shard_sparse"] = collect(
        sparse_store,
        expected,
        (4, 6),
        edition=3,
        sharded=True,
        inner_shape=CHUNKS,
        written=(2, 3),
    )

    (ZARR_FIXTURES / "oracle.json").write_text(
        json.dumps(oracle, indent=1, sort_keys=True) + "\n", encoding="utf-8"
    )

    write_plan_fixtures()
    write_store_fixtures()
    write_window_fixtures()
    # `clean` above emptied these too.
    write_transposed_shard_fixtures()
    write_wrapped_shard_fixtures()
    write_zip_fixtures()

    print(f"wrote {len(oracle)} store fixtures to {ZARR_FIXTURES}")
    print(f"wrote the planner's addressing fixtures to {PLAN_FIXTURES}")


# --- Whole stores (#658) -----------------------------------------------------
#
# The codec corpus above is one root array per store, because what it tests is
# a chunk. These are whole stores — groups, nested groups, shared dimensions,
# absent chunks, ragged edges, shards, consolidated metadata and not, and
# xarray's CF encoding — because what they test is the walk and the region
# read. Everything expected is recorded from zarr-python and xarray, never from
# the crate under test.

STORES = ZARR_FIXTURES / "stores"


def json_number(value):
    """A float the committed JSON can hold: NaN and the infinities as the
    strings Zarr itself spells them with."""
    value = float(value)
    if math.isnan(value):
        return "NaN"
    if math.isinf(value):
        return "Infinity" if value > 0 else "-Infinity"
    return value


def attribute_entry(value) -> dict:
    """One attribute as the walker's model should hold it: numbers kept as
    numbers, text as text, anything else as its JSON."""
    if isinstance(value, bool) or value is None:
        return {"opaque": json.dumps(value)}
    if isinstance(value, (int, float)):
        return {"numbers": [json_number(value)]}
    if isinstance(value, str):
        return {"text": value}
    if isinstance(value, list) and value and all(
        isinstance(v, (int, float)) and not isinstance(v, bool) for v in value
    ):
        return {"numbers": [json_number(v) for v in value]}
    return {"opaque": json.dumps(value, separators=(",", ":"), sort_keys=True)}


def presented_attributes(attrs: dict, edition: int, fill, kind: str) -> dict:
    """The attributes the walker should present, with the two things xarray
    does to `_FillValue` undone — written out here independently of the Rust:

    * v2 keeps `_FillValue` as the array's `fill_value`, so a numeric one is
      presented as the attribute when the store states none;
    * v3 writes a float `_FillValue` as base64 of its little-endian bytes.
    """
    out = {name: attribute_entry(value) for name, value in attrs.items()}
    if edition == 2 and "_FillValue" not in attrs and fill is not None:
        out["_FillValue"] = {"numbers": [json_number(fill)]}
    if edition == 3 and kind == "f" and isinstance(attrs.get("_FillValue"), str):
        raw = base64.b64decode(attrs["_FillValue"])
        fmt = {8: "<d", 4: "<f"}.get(len(raw))
        if fmt is not None:
            out["_FillValue"] = {"numbers": [json_number(struct.unpack(fmt, raw)[0])]}
    return out


def element(dtype) -> dict:
    kind = {"f": "float", "i": "int", "u": "uint", "b": "bool"}[dtype.kind]
    return {"kind": kind, "bits": dtype.itemsize * 8}


def describe_store(
    root: Path, edition: int, *, left_out=(), unreadable=(), unnamed=(), physical=False
) -> dict:
    """What zarr-python sees in a store: its groups, and each array's layout,
    attributes and values, plus a region that crosses chunk boundaries.
    ``unnamed`` are the arrays Fieldglass lists on anonymous axes, as their
    names give a dimension a longer length than its coordinate, or one
    dimension two lengths (#2459, #2694)."""
    group = zarr.open_group(str(root), mode="r", zarr_format=edition, use_consolidated=False)
    groups = {"": {k: attribute_entry(v) for k, v in dict(group.attrs).items()}}
    arrays = {}
    for path, node in sorted(group.members(max_depth=None), key=lambda item: item[0]):
        if isinstance(node, zarr.Group):
            groups[path] = {k: attribute_entry(v) for k, v in dict(node.attrs).items()}
            continue
        if path in left_out:
            continue
        attrs = dict(node.attrs)
        if edition == 3:
            names = node.metadata.dimension_names
            dimensions = list(names) if names is not None else None
        else:
            dimensions = attrs.get("_ARRAY_DIMENSIONS")
        fill = node.fill_value
        fill = None if fill is None else float(fill)
        values = node[...]
        region = tuple(slice(1 if n > 2 else 0, n) for n in node.shape)
        arrays[path] = {
            "shape": list(node.shape),
            "chunks": list(node.shards or node.chunks),
            "element": element(node.dtype),
            "dimensions": dimensions,
            "attributes": presented_attributes(attrs, edition, fill, node.dtype.kind),
            "values": [json_number(v) for v in values.ravel()],
            "region": {
                "ranges": [[r.start, r.stop] for r in region],
                "values": [json_number(v) for v in values[region].ravel()],
            },
        }
    if physical:
        import xarray as xr

        dataset = xr.open_zarr(str(root), zarr_format=edition, consolidated=True)
        for name in list(dataset.data_vars) + list(dataset.coords):
            decoded = dataset[name].values.astype("f8").ravel()
            arrays[name]["physical"] = [None if math.isnan(v) else float(v) for v in decoded]
    return {
        "edition": edition,
        "groups": groups,
        "arrays": arrays,
        "left_out": sorted(left_out),
        "unreadable": sorted(unreadable),
        "unnamed": sorted(unnamed),
    }


def cf_dataset():
    """The dataset the two CF stores and their NetCDF twin are written from,
    and the CF encoding they share: a packed int16 with a scale, an offset, a
    `_FillValue` and a masked cell, and a float with a -9999 sentinel."""
    import xarray as xr

    lat = np.array([10.0, 20.0, 30.0])
    lon = np.array([0.0, 1.0, 2.0, 3.0])
    t = np.array(
        [[250.0, 251.5, np.nan, 253.0], [260.25, 270.0, 280.0, 290.5], [240.0, 241.0, 242.0, 243.0]]
    )
    a = np.array([[1.0, np.nan, 3.0, 4.0], [5.0, 6.0, np.nan, 8.0], [9.0, 10.0, 11.0, 12.0]], "f4")
    dataset = xr.Dataset(
        {"t": (("lat", "lon"), t), "a": (("lat", "lon"), a)},
        coords={"lat": lat, "lon": lon},
    )
    encoding = {
        "t": {"dtype": "int16", "scale_factor": 0.25, "add_offset": 200.0, "_FillValue": -32767, "chunks": (2, 2)},
        "a": {"_FillValue": -9999.0, "chunks": (2, 2)},
    }
    return dataset, encoding


def write_cf_twin() -> None:
    """The CF stores' dataset again, as NetCDF-4 (#704).

    One xarray dataset written as a Zarr store and as a NetCDF file is the one
    input that shows the two containers place a slice by the same rules: the
    same variables, the same axes detected, the same geometry, the same values.
    Zarr's `chunks` encoding key is NetCDF's `chunksizes`.
    """
    dataset, encoding = cf_dataset()
    netcdf_encoding = {
        name: {("chunksizes" if k == "chunks" else k): v for k, v in enc.items()}
        for name, enc in encoding.items()
    }
    path = ZARR_FIXTURES / "cf_twin.nc"
    dataset.to_netcdf(str(path), engine="netcdf4", encoding=netcdf_encoding)
    print(f"wrote the CF stores' NetCDF twin to {path}")


def write_store_fixtures() -> None:
    import xarray as xr

    if STORES.exists():
        shutil.rmtree(STORES)
    STORES.mkdir(parents=True)
    oracle: dict[str, dict] = {}

    # The same nested layout in three spellings: v2 with `.` keys and
    # consolidated, v2 with `/` keys and not, and v3 consolidated. `temp` is
    # 5x7 in 2x3 chunks — ragged on both axes — and only its top-left 4x5 is
    # written, so whole chunks are absent and one is only partly written.
    temp = (np.arange(35, dtype="<f4") * 0.5).reshape(5, 7)
    for edition, name, consolidated, separator in (
        (2, "v2_nested", True, "."),
        (2, "v2_slash", False, "/"),
        (3, "v3_nested", True, None),
    ):
        root = STORES / name
        group = zarr.open_group(str(root), mode="w", zarr_format=edition)
        group.attrs["title"] = name
        extra = {}
        if edition == 3:
            extra["dimension_names"] = ["y", "x"]
        if separator is not None:
            extra["chunk_key_encoding"] = {"name": "v2", "separator": separator}
        array = group.create_array(
            "temp", shape=(5, 7), chunks=(2, 3), dtype="<f4", fill_value=-1.0, **extra
        )
        if edition == 2:
            array.attrs["_ARRAY_DIMENSIONS"] = ["y", "x"]
        array.attrs["units"] = "K"
        array[:4, :5] = temp[:4, :5]
        sub = group.create_group("sub")
        sub.attrs["level"] = 850
        inner_extra = {"dimension_names": ["z"]} if edition == 3 else {}
        if separator is not None:
            inner_extra["chunk_key_encoding"] = {"name": "v2", "separator": separator}
        inner = sub.create_array(
            "inner", shape=(4,), chunks=(2,), dtype="<i2", fill_value=0, **inner_extra
        )
        if edition == 2:
            inner.attrs["_ARRAY_DIMENSIONS"] = ["z"]
        inner[...] = np.arange(4, dtype="<i2") - 2
        if consolidated:
            zarr.consolidate_metadata(str(root))
        oracle[name] = describe_store(root, edition)

    # v3 with v2-style keys, unconsolidated, a NaN fill and no dimension
    # names: the absent half reads NaN, and the axes get the walker's own names.
    root = STORES / "v3_v2keys"
    group = zarr.open_group(str(root), mode="w", zarr_format=3)
    keyed = group.create_array(
        "k",
        shape=(4, 6),
        chunks=(2, 3),
        dtype="<f4",
        fill_value=float("nan"),
        chunk_key_encoding={"name": "v2", "separator": "."},
    )
    keyed[:2, :] = BASE[:2, :]
    oracle["v3_v2keys"] = describe_store(root, 3)

    # Sharded, ragged, and sparse at both levels: shards of 4x4 holding 2x2
    # inner chunks over a 5x7 array, with one corner written in the first shard
    # and one cell in the last.
    root = STORES / "v3_sharded"
    group = zarr.open_group(str(root), mode="w", zarr_format=3)
    sharded = group.create_array(
        "s",
        shape=(5, 7),
        chunks=(2, 2),
        shards=(4, 4),
        dtype="<f4",
        fill_value=-1.0,
        dimension_names=["y", "x"],
    )
    sharded[:2, :3] = temp[:2, :3]
    sharded[4, 6] = 9.0
    zarr.consolidate_metadata(str(root))
    oracle["v3_sharded"] = describe_store(root, 3)

    # What fails, and how far: a codec this crate refuses (bz2), a type it does
    # not read (`<U4`), and two arrays giving dimension `x` different lengths.
    # The first is listed and fails on read; the second is left out; of the
    # two on `x`, `x2` is listed on an anonymous axis of its own length
    # (#2459); `ok` beside them is unaffected.
    root = STORES / "v2_problems"
    group = zarr.open_group(str(root), mode="w", zarr_format=2)
    ok = group.create_array("ok", shape=(4,), chunks=(2,), dtype="<f4", fill_value=0.0)
    ok[...] = BASE[0, :4]
    bz = group.create_array(
        "bz", shape=(4,), chunks=(2,), dtype="<f4", compressors=[numcodecs.BZ2(level=5)]
    )
    bz[...] = BASE[1, :4]
    names = group.create_array("names", shape=(2,), chunks=(2,), dtype="<U4")
    names[...] = np.array(["ab", "cd"])
    for label, length in (("x1", 3), ("x2", 5)):
        clash = group.create_array(label, shape=(length,), chunks=(length,), dtype="<i2")
        clash.attrs["_ARRAY_DIMENSIONS"] = ["x"]
        clash[...] = length
    zarr.consolidate_metadata(str(root))
    # `x1` is shorter than `x2` on `x`, which has no coordinate: it is read
    # 5 long (#2694), and neither array is on anonymous axes.
    oracle["v2_problems"] = describe_store(root, 2, left_out={"names"}, unreadable={"bz"})

    # xarray's CF encoding, in both editions: a packed int16 with a scale,
    # an offset, a `_FillValue` and a masked cell, and a float with a -9999
    # sentinel. The physical values are xarray's own decode of the same store.
    dataset, encoding = cf_dataset()
    for edition in (2, 3):
        root = STORES / f"cf_v{edition}"
        dataset.to_zarr(str(root), zarr_format=edition, consolidated=True, encoding=encoding, mode="w")
        oracle[f"cf_v{edition}"] = describe_store(root, edition, physical=True)

    (ZARR_FIXTURES / "stores_oracle.json").write_text(
        json.dumps(oracle, indent=1, sort_keys=True, allow_nan=False) + "\n", encoding="utf-8"
    )
    print(f"wrote {len(oracle)} whole-store fixtures to {STORES}")


# --- Window stores (#1083) ----------------------------------------------------
#
# One small forecast-shaped dataset — `t2m` over (time, latitude, longitude) —
# written in each edition, for planning a lat/lon box and a time index into the
# chunks it touches and decoding just those. Latitude runs north to south and
# longitude 0..330 in 30-degree steps, so the grid is global and a box can cross
# its seam; 8 x 12 cells in 3 x 4 chunks, ragged on latitude. Everything
# expected is computed here from the coordinate values and read back through
# xarray, never from the crate under test.
#
# A second dataset, `window_s2n_v*` (#1163), runs latitude the other way, south
# to north from -60 to 0, so a grid stored south-up is planned and decoded too.
# Its latitude is chunked by three, which leaves the equator alone in the last
# chunk. In v3 that coordinate's `fill_value` is 0.0, the value zarr-python
# gives a float array when nothing says otherwise, so zarr-python does not
# write that chunk at all (`write_empty_chunks=False`): a coordinate chunk the
# store never wrote, which a reader takes as the fill value and so as the
# equator. v2 cannot state a `fill_value` apart from xarray's `_FillValue`
# (which would mask the equator), so its latitude keeps NaN and every chunk is
# written.

WINDOWS = ZARR_FIXTURES / "windows"

# The boxes, each `[lat_min, lat_max, lon_min, lon_max]` with `lon_max >=
# lon_min` (the workspace convention: a box over the antimeridian runs past
# 180 or below -180 rather than wrapping its bounds), plus the time index.
WINDOW_CASES = [
    # Two chunks on each horizontal axis, edges between cell centers.
    ("crosses_chunk_edges", [5.0, 45.0, 50.0, 130.0], 1),
    # Columns 300, 330, 0, 30, 60: two runs either side of the grid's seam, and
    # the longitude chunk between them is not needed.
    ("crosses_the_seam", [55.0, 75.0, -75.0, 75.0], 2),
    # Every cell: the grid's own column order, not one starting at -180.
    ("whole_grid", [-90.0, 90.0, -180.0, 180.0], 0),
    # Every edge exactly on a center (latitudes 40 and 10, longitudes 60 and
    # 120): edges are included.
    ("edges_on_centers", [10.0, 40.0, 60.0, 120.0], 1),
    # One cell, the grid's last row and last column. A window is at least two
    # cells each way, so it takes the row before (there is none after) and the
    # first column, across the seam.
    ("one_cell_at_the_corner", [-1.0, 1.0, 329.0, 331.0], 0),
]

# The south-to-north store's boxes (#1163). Same rule; rows still count from
# the first one stored, which is now the southernmost.
WINDOW_CASES_S2N = [
    # Latitudes -40, -30 and -20 (rows 2..5, two latitude chunks); longitudes
    # 60, 90 and 120 (two longitude chunks).
    ("crosses_chunk_edges", [-45.0, -15.0, 50.0, 130.0], 1),
    # The southernmost two rows, either side of the seam.
    ("crosses_the_seam", [-60.0, -50.0, -75.0, 75.0], 2),
    ("whole_grid", [-90.0, 90.0, -180.0, 180.0], 0),
    # The equator, the one row in the latitude chunk v3 never wrote: it is
    # there only as the fill value. One row, the last, so the window takes the
    # row before it too.
    ("the_unwritten_coordinate_chunk", [-5.0, 5.0, 0.0, 60.0], 1),
]


def window_dataset(lat):
    import xarray as xr

    lon = np.arange(0.0, 360.0, 30.0)
    time = np.array([0, 6, 12], dtype="<i8")
    # Distinct and exact in float32: thousands are the step, hundreds the row,
    # units the column, so a misplaced cell is a wrong number.
    t2m = (
        np.arange(3)[:, None, None] * 1000
        + np.arange(len(lat))[None, :, None] * 100
        + np.arange(12)[None, None, :]
    ).astype("<f4")
    return xr.Dataset(
        {"t2m": (("time", "latitude", "longitude"), t2m, {"units": "K"})},
        coords={
            "time": ("time", time, {"units": "hours since 2026-01-01 00:00:00", "standard_name": "time"}),
            "latitude": ("latitude", lat, {"units": "degrees_north", "standard_name": "latitude"}),
            "longitude": ("longitude", lon, {"units": "degrees_east", "standard_name": "longitude"}),
        },
    )


def window_selection(lat, lon, bounds):
    """The cells a box holds, by their centers: the rows whose latitude is in
    `[lat_min, lat_max]`, and the columns whose longitude is in the eastward arc
    from `lon_min` to `lon_max`, ordered eastward from `lon_min` — or every
    column in storage order when the arc is the whole circle. A single row or
    column is widened to two (see `widen`)."""
    lat_min, lat_max, lon_min, lon_max = bounds
    rows = [j for j, v in enumerate(lat) if lat_min <= v <= lat_max]
    span = lon_max - lon_min
    if span >= 360.0:
        return widen(rows, len(lat), periodic=False), list(range(len(lon)))
    east = [((v - lon_min) % 360.0, i) for i, v in enumerate(lon)]
    cols = [i for offset, i in sorted(east) if offset <= span]
    return widen(rows, len(lat), periodic=False), widen(cols, len(lon), periodic=True)


def widen(indices, n, *, periodic):
    """One index taken to two, because one row or column states no spacing and
    so has no placement: the next one, wrapping on a periodic axis, or the one
    before it at the end of one that is not. The fixture's longitudes are
    global, its latitudes are not."""
    if len(indices) != 1:
        return indices
    (i,) = indices
    if i + 1 < n:
        return [i, i + 1]
    return [i, 0] if periodic else [i - 1, i]


def runs(indices):
    """`indices` as half-open runs of consecutive values, in order."""
    out = []
    for i in indices:
        if out and out[-1][1] == i:
            out[-1][1] = i + 1
        else:
            out.append([i, i + 1])
    return out


def write_window_fixtures() -> None:
    import xarray as xr

    if WINDOWS.exists():
        shutil.rmtree(WINDOWS)
    WINDOWS.mkdir(parents=True)
    chunks = (1, 3, 4)
    # Each layout: the store-name prefix, its latitudes, its boxes, and what
    # latitude is encoded with per edition beyond xarray's default.
    layouts = [
        ("window", np.arange(70.0, -1.0, -10.0), WINDOW_CASES, {2: {}, 3: {}}),
        (
            "window_s2n",
            np.arange(-60.0, 1.0, 10.0),
            WINDOW_CASES_S2N,
            {2: {"chunks": (3,)}, 3: {"chunks": (3,), "fill_value": 0.0}},
        ),
    ]
    oracle: dict[str, dict] = {}
    for prefix, latitudes, cases, latitude_encoding in layouts:
        dataset = window_dataset(latitudes)
        for edition in (2, 3):
            name = f"{prefix}_v{edition}"
            root = WINDOWS / name
            # v2 through blosc (lz4, byte shuffle) and v3 through zstd, so both
            # families of codec the browser has to carry are on the decoded
            # path.
            encoding = {"t2m": {"chunks": chunks}}
            if edition == 2:
                encoding["t2m"]["compressor"] = numcodecs.Blosc(cname="lz4", clevel=5, shuffle=1)
            if latitude_encoding[edition]:
                encoding["latitude"] = dict(latitude_encoding[edition])
            # `write_empty_chunks=False` is zarr-python's default, stated here
            # because the south-to-north v3 store depends on it.
            dataset.to_zarr(
                str(root),
                zarr_format=edition,
                consolidated=True,
                encoding=encoding,
                mode="w",
                write_empty_chunks=False,
            )

            def key(array, index, edition=edition):
                if edition == 2:
                    return f"{array}/" + ".".join(str(i) for i in index)
                return f"{array}/c/" + "/".join(str(i) for i in index)

            reread = xr.open_zarr(str(root), zarr_format=edition, consolidated=True)
            lat = reread["latitude"].values
            lon = reread["longitude"].values
            # The latitudes as written, the unwritten equator included, so
            # the oracle below is computed from the true coordinates.
            assert np.array_equal(lat, latitudes), (name, lat)
            windows = []
            for label, bounds, step in cases:
                rows, cols = window_selection(lat, lon, bounds)
                planned = sorted(
                    {(step // chunks[0], j // chunks[1], i // chunks[2]) for j in rows for i in cols}
                )
                values = reread["t2m"].isel(time=step, latitude=rows, longitude=cols).values
                windows.append(
                    {
                        "name": label,
                        "bounds": bounds,
                        "time": step,
                        "rows": [rows[0], rows[-1] + 1],
                        "columns": runs(cols),
                        "chunks": [
                            {"array": "t2m", "key": key("t2m", list(c)), "index": list(c)}
                            for c in planned
                        ],
                        "latitude": [float(v) for v in lat[rows]],
                        "longitude": [float(v) for v in lon[cols]],
                        "values": [json_number(v) for v in values.ravel()],
                    }
                )
            # The coordinate arrays of the variable's axes, in its axis order:
            # every chunk of each, from the chunking zarr-python wrote.
            group = zarr.open_group(str(root), mode="r", zarr_format=edition)
            coordinates = []
            for axis in ("time", "latitude", "longitude"):
                (length,), (chunk,) = group[axis].shape, group[axis].chunks
                coordinates += [
                    {"array": axis, "key": key(axis, [c]), "index": [c]}
                    for c in range(-(-length // chunk))
                ]
            oracle[name] = {
                "edition": edition,
                "variable": "t2m",
                "dimensions": ["time", "latitude", "longitude"],
                "coordinate_chunks": coordinates,
                # The coordinate chunks zarr-python did not write, because they
                # hold only the array's fill value. A host's fetch of one is a
                # 404.
                "unwritten_coordinate_chunks": [
                    c["key"] for c in coordinates if not (root / c["key"]).exists()
                ],
                "windows": windows,
            }
    # What the south-to-north v3 store exists for; a zarr-python that wrote the
    # chunk after all would quietly stop testing it.
    unwritten = oracle["window_s2n_v3"]["unwritten_coordinate_chunks"]
    assert unwritten == ["latitude/c/2"], unwritten
    oracle["window_sharded_v3"] = write_sharded_window_fixture()
    (ZARR_FIXTURES / "windows_oracle.json").write_text(
        json.dumps(oracle, indent=1, sort_keys=True, allow_nan=False) + "\n", encoding="utf-8"
    )
    print(f"wrote {len(oracle)} window stores to {WINDOWS}")


# The sharded window store (#1123): the window store's data, with `t2m` in
# shards of 1 x 6 x 8 holding inner chunks of 1 x 2 x 4, so a shard is three
# inner rows by two inner columns. The grid is ragged both ways (8 rows and 12
# columns in shards of 6 and 8), so the second shard of each axis is partly
# past the array and its index carries entries for inner chunks that cannot
# exist. `t2m` keeps its index at the end of each shard (zarr-python's
# default, and what dynamical.org's stores do) through blosc; `t2m_start` is
# the same data with its index at the start, through zstd. One inner chunk of
# step 1 (rows 2-3, columns 4-7) is all fill value, so zarr-python writes no
# bytes for it and the index marks it absent.
SHARD = (1, 6, 8)
INNER = (1, 2, 4)
SHARDED_WINDOW_CASES = WINDOW_CASES + [
    # Rows 1-3 (latitudes 60, 50, 40) and columns 4-7 at step 1: two inner
    # chunks, the second of them the one never written.
    ("over_the_unwritten_inner_chunk", [35.0, 65.0, 115.0, 215.0], 1),
]


def shard_index(shard: bytes, entries: int, location: str, checksum: bool = True) -> list:
    """A shard's index read with nothing but `struct`: `entries` pairs of
    little-endian uint64 (offset, length), then a crc32c unless `checksum` is
    false, at the shard's end or start. `None` for the all-ones absent
    sentinel."""
    size = entries * 16 + (4 if checksum else 0)
    raw = shard[-size:] if location == "end" else shard[:size]
    pairs = struct.unpack(f"<{entries * 2}Q", raw[: entries * 16])
    absent = 2**64 - 1
    return [
        None if (o, n) == (absent, absent) else (o, n)
        for o, n in zip(pairs[0::2], pairs[1::2])
    ]


def write_sharded_window_fixture() -> dict:
    import xarray as xr

    root = WINDOWS / "window_sharded_v3"
    dataset = window_dataset(np.arange(70.0, -1.0, -10.0))
    dataset["t2m"][1, 2:4, 4:8] = np.nan
    dataset.to_zarr(
        str(root),
        zarr_format=3,
        consolidated=False,
        encoding={
            "t2m": {
                "chunks": INNER,
                "shards": SHARD,
                "compressors": [BloscCodec(cname="lz4", clevel=5, shuffle="shuffle")],
            }
        },
        mode="w",
        write_empty_chunks=False,
    )
    group = zarr.open_group(str(root), mode="r+", zarr_format=3)
    t2m = group["t2m"]
    start = group.create_array(
        "t2m_start",
        shape=t2m.shape,
        dtype=t2m.dtype,
        chunks=SHARD,
        serializer=ShardingCodec(
            chunk_shape=INNER,
            codecs=[BytesCodec(), ZstdCodec(level=0)],
            index_codecs=[BytesCodec(), Crc32cCodec()],
            index_location="start",
        ),
        compressors=None,
        fill_value=np.nan,
        dimension_names=["time", "latitude", "longitude"],
        attributes=dict(t2m.attrs),
        config={"write_empty_chunks": False},
    )
    start[...] = t2m[...]
    zarr.consolidate_metadata(str(root), zarr_format=3)

    reread = xr.open_zarr(str(root), zarr_format=3, consolidated=True)
    lat = reread["latitude"].values
    lon = reread["longitude"].values
    locations = {"t2m": "end", "t2m_start": "start"}
    per = [s // i for s, i in zip(SHARD, INNER)]
    entries = math.prod(per)
    index_len = entries * 16 + 4

    def key(array, index):
        return f"{array}/c/" + "/".join(str(i) for i in index)

    variables = {}
    for name, location in locations.items():
        meta = json.loads((root / name / "zarr.json").read_text(encoding="utf-8"))
        (codec,) = meta["codecs"]
        assert codec["name"] == "sharding_indexed", codec
        assert codec["configuration"].get("index_location", "end") == location, codec
        assert meta["chunk_grid"]["configuration"]["chunk_shape"] == list(SHARD), meta
        windows = []
        for label, bounds, step in SHARDED_WINDOW_CASES:
            rows, cols = window_selection(lat, lon, bounds)
            touched = sorted(
                {(step // INNER[0], j // INNER[1], i // INNER[2]) for j in rows for i in cols}
            )
            shards = sorted({tuple(g // p for g, p in zip(t, per)) for t in touched})
            inner = []
            for shard in shards:
                stored = (root / key(name, list(shard))).read_bytes()
                index = shard_index(stored, entries, location)
                for t in touched:
                    if tuple(g // p for g, p in zip(t, per)) != shard:
                        continue
                    position = [g % p for g, p in zip(t, per)]
                    linear = (position[0] * per[1] + position[1]) * per[2] + position[2]
                    entry = index[linear]
                    if entry is None:
                        continue
                    inner.append(
                        {
                            "array": name,
                            "key": key(name, list(shard)),
                            "index": list(shard),
                            "inner": position,
                            "offset": entry[0],
                            "length": entry[1],
                        }
                    )
            sizes = {
                key(name, list(s)): (root / key(name, list(s))).stat().st_size for s in shards
            }
            values = reread[name].isel(time=step, latitude=rows, longitude=cols).values
            windows.append(
                {
                    "name": label,
                    "bounds": bounds,
                    "time": step,
                    "rows": [rows[0], rows[-1] + 1],
                    "columns": runs(cols),
                    "chunks": [
                        {"array": name, "key": key(name, list(s)), "index": list(s)}
                        for s in shards
                    ],
                    "shard_indexes": [
                        {
                            "array": name,
                            "key": key(name, list(s)),
                            "index": list(s),
                            "location": location,
                            "length": index_len,
                        }
                        for s in shards
                    ],
                    "shard_sizes": sizes,
                    "inner_chunks": inner,
                    "values": [json_number(v) for v in values.ravel()],
                }
            )
        variables[name] = windows
    # What the store exists for: the inner chunk of step 1 at inner row 1,
    # inner column 1 holds only fill, so its index entry is the sentinel. A
    # zarr-python that wrote it after all would quietly stop testing that.
    for name, location in locations.items():
        stored = (root / key(name, [1, 0, 0])).read_bytes()
        index = shard_index(stored, entries, location)
        assert index[(0 * per[1] + 1) * per[2] + 1] is None, (name, index)
        # And the second shard along latitude is partly past the array: rows
        # 8-11 never exist, so their entries are absent too.
        stored = (root / key(name, [0, 1, 0])).read_bytes()
        index = shard_index(stored, entries, location)
        assert all(e is None for e in index[2:]), (name, index)
    group = zarr.open_group(str(root), mode="r", zarr_format=3)
    coordinates = []
    for axis in ("time", "latitude", "longitude"):
        (length,), (chunk,) = group[axis].shape, group[axis].chunks
        coordinates += [
            {"array": axis, "key": key(axis, [c]), "index": [c]} for c in range(-(-length // chunk))
        ]
    return {
        "edition": 3,
        "variables": ["t2m", "t2m_start"],
        "dimensions": ["time", "latitude", "longitude"],
        "coordinate_chunks": coordinates,
        "index_length": index_len,
        "windows": variables,
    }


# Shards behind a `transpose` (#1343). `sharding_indexed` is an array->bytes
# codec, so array->array codecs may come before it, and then the sharding codec
# is handed each shard in the transposed axis order: its `chunk_shape`, its
# inner grid and the index all describe the transposed shard. Each array's
# values are distinct and not symmetric, so a read that drops the transpose, or
# applies it the wrong way round, gets wrong numbers.
#
# * `square`: the issue's case, 4x4 in one shard of 2x2 inner chunks.
# * `wide`: 6x8 in shards of 4x8, so two shards along y, the second ragged;
#   inner chunks of 4x2 in the transposed (8x4) shard, which are 2x4 in the
#   array's own order; the index at the start, the inner chunks through zstd.
# * `cube`: three axes, order [2, 0, 1], which is not its own inverse. Only
#   `cube[0]` is written, so the inner chunks holding `cube[1]` are absent and
#   read as the fill value.
# * `twice`: a transpose of order [2, 0, 1], then one of [1, 0, 2]. The two do
#   not commute: they compose to [0, 2, 1], and the other way round to [2, 1, 0].
TRANSPOSED_SHARDS = ZARR_FIXTURES / "transposed_shards"
TRANSPOSED_CASES = [
    # name, shape, shard, orders, stored inner chunk, index location, inner codec
    ("square", (4, 4), (4, 4), [(1, 0)], (2, 2), "end", "bytes"),
    ("wide", (6, 8), (4, 8), [(1, 0)], (4, 2), "start", "zstd"),
    ("cube", (2, 3, 4), (2, 3, 4), [(2, 0, 1)], (2, 1, 1), "end", "bytes"),
    ("twice", (2, 3, 4), (2, 3, 4), [(2, 0, 1), (1, 0, 2)], (2, 1, 1), "end", "bytes"),
]
# Per array, the regions the oracle reads, as `[start, stop)` per axis.
TRANSPOSED_REGIONS = {
    "square": [[[0, 4], [0, 4]], [[1, 2], [0, 4]], [[0, 3], [3, 4]]],
    "wide": [[[0, 6], [0, 8]], [[3, 5], [1, 3]], [[5, 6], [6, 8]]],
    "cube": [[[0, 2], [0, 3], [0, 4]], [[0, 1], [1, 3], [2, 4]], [[1, 2], [0, 3], [0, 4]]],
    "twice": [[[0, 2], [0, 3], [0, 4]], [[1, 2], [2, 3], [1, 4]]],
}


def composed_order(orders, rank: int) -> list[int]:
    """The one permutation `orders` amount to, read off numpy's own transposes
    of an array whose extents all differ: stored axis `k` is whichever array
    axis has the extent it ends up with."""
    extents = list(range(2, 2 + rank))
    probe = np.zeros(tuple(extents))
    for order in orders:
        probe = probe.transpose(order)
    return [extents.index(n) for n in probe.shape]


def write_transposed_shard_fixtures() -> None:
    root = TRANSPOSED_SHARDS
    if root.exists():
        shutil.rmtree(root)
    group = zarr.open_group(str(root), mode="w", zarr_format=3)
    oracle: dict[str, dict] = {}
    for name, shape, shard, orders, inner, location, inner_codec in TRANSPOSED_CASES:
        data = (np.arange(math.prod(shape), dtype="<f4") * 0.25 + 1.0).reshape(shape)
        inner_codecs = [BytesCodec(endian="little")]
        if inner_codec == "zstd":
            inner_codecs.append(ZstdCodec(level=0))
        array = group.create_array(
            name,
            shape=shape,
            dtype="<f4",
            chunks=shard,
            filters=[TransposeCodec(order=order) for order in orders],
            serializer=ShardingCodec(
                chunk_shape=inner,
                codecs=inner_codecs,
                index_codecs=[BytesCodec(endian="little"), Crc32cCodec()],
                index_location=location,
            ),
            compressors=None,
            fill_value=-1.0,
            config={"write_empty_chunks": False},
        )
        if name == "cube":
            array[0] = data[0]
        else:
            array[...] = data
        meta = json.loads((root / name / "zarr.json").read_text(encoding="utf-8"))
        names = [codec["name"] for codec in meta["codecs"]]
        assert names == ["transpose"] * len(orders) + ["sharding_indexed"], names
    zarr.consolidate_metadata(str(root), zarr_format=3)

    reread = zarr.open_group(str(root), mode="r", zarr_format=3)
    for name, shape, shard, orders, inner, location, _ in TRANSPOSED_CASES:
        order = composed_order(orders, len(shape))
        stored_shard = [shard[axis] for axis in order]
        per = [s // i for s, i in zip(stored_shard, inner)]
        entries = math.prod(per)
        regions = []
        for region in TRANSPOSED_REGIONS[name]:
            # Each cell's shard, and its inner chunk's place on the transposed
            # shard's grid, worked out cell by cell.
            touched: dict[tuple, set] = {}
            for cell in np.ndindex(*[stop - start for start, stop in region]):
                at = [start + c for (start, _), c in zip(region, cell)]
                shard_at = tuple(a // s for a, s in zip(at, shard))
                local = [a % s for a, s in zip(at, shard)]
                position = tuple(local[axis] // i for axis, i in zip(order, inner))
                touched.setdefault(shard_at, set()).add(position)
            inner_chunks = []
            for shard_at in sorted(touched):
                key = f"{name}/c/" + "/".join(str(i) for i in shard_at)
                index = shard_index((root / key).read_bytes(), entries, location)
                for position in sorted(touched[shard_at]):
                    linear = 0
                    for p, n in zip(position, per):
                        linear = linear * n + p
                    if index[linear] is None:
                        continue
                    inner_chunks.append(
                        {
                            "key": key,
                            "index": list(shard_at),
                            "inner": list(position),
                            "offset": index[linear][0],
                            "length": index[linear][1],
                        }
                    )
            values = reread[name][tuple(slice(a, b) for a, b in region)]
            regions.append(
                {
                    "region": region,
                    "inner_chunks": inner_chunks,
                    "values": [json_number(v) for v in values.ravel()],
                }
            )
        values = reread[name][...]
        # What the store exists for: the shard's elements in stored order are
        # not the array's, so a read that drops the transpose is wrong.
        assert not np.array_equal(values.transpose(order).ravel(), values.ravel()), name
        oracle[name] = {
            "shape": list(shape),
            "order": order,
            "index_location": location,
            "index_length": entries * 16 + 4,
            "values": [json_number(v) for v in values.ravel()],
            "regions": regions,
        }
    # `twice` is there to pin the order transposes compose in, which only
    # orders that do not commute can do.
    (twice,) = [orders for name, _, _, orders, *_ in TRANSPOSED_CASES if name == "twice"]
    assert composed_order(twice, 3) != composed_order(twice[::-1], 3), twice
    # And `cube`'s unwritten half is absent inner chunks, not written fill.
    cube = (root / "cube/c/0/0/0").read_bytes()
    assert sum(entry is None for entry in shard_index(cube, 12, "end")) == 6, "cube"
    (ZARR_FIXTURES / "transposed_shards_oracle.json").write_text(
        json.dumps(oracle, indent=1, sort_keys=True, allow_nan=False) + "\n", encoding="utf-8"
    )
    print(f"wrote {len(oracle)} transposed sharded arrays to {root}")


# Shards behind bytes->bytes codecs (#1303). `sharding_indexed` is an
# array->bytes codec, so bytes->bytes codecs may follow it, and each then runs
# over the whole shard: the inner chunks and the index together. The stored
# object is a compressed shard, whose index cannot be read by range, so a read
# undoes those codecs first and then reads the shard as any other.
#
# * `gzip`: the issue's case, 6x8 in shards of 4x8 (the second ragged) holding
#   2x4 inner chunks, the index at the end, behind one `gzip`. One inner chunk
#   holds only the fill value and is not written.
# * `crc32c_zstd`: two codecs after the shard, a `crc32c` then a `zstd`, and the
#   index at the start, with inner chunks through zstd.
# * `transposed`: a `transpose` before the sharding codec as well as a `gzip`
#   after it (#1343 and #1303 together).
# * `inner_gzip`: inner chunks through `gzip` over values that do not compress,
#   so the shard is longer than its elements and its index together. A read
#   that held the shard to that length would refuse it.
# * `index_start`: the index at the start behind one `gzip`, with every inner
#   chunk written, so the shard is exactly its elements and its index. A read
#   that left the index out of the bound would refuse it.
# * `plain_index`: an index with no `crc32c`, at the end, behind a `crc32c`
#   then a `gzip`, every inner chunk written.
WRAPPED_SHARDS = ZARR_FIXTURES / "wrapped_shards"
WRAPPED_CASES = [
    # name, shape, shard, inner, filters, inner codecs, compressors, index
    # location, index checksum
    ("gzip", (6, 8), (4, 8), (2, 4), [], ["bytes"], ["gzip"], "end", True),
    ("crc32c_zstd", (4, 6), (4, 6), (2, 3), [], ["bytes", "zstd"], ["crc32c", "zstd"], "start", True),
    ("transposed", (4, 6), (4, 6), (2, 2), [(1, 0)], ["bytes"], ["gzip"], "end", True),
    ("inner_gzip", (4, 4), (4, 4), (2, 2), [], ["bytes", "gzip"], ["gzip"], "end", True),
    ("index_start", (4, 4), (4, 4), (2, 2), [], ["bytes"], ["gzip"], "start", True),
    ("plain_index", (4, 4), (4, 4), (2, 2), [], ["bytes"], ["crc32c", "gzip"], "end", False),
]
WRAPPED_CODECS = {
    "bytes": lambda: BytesCodec(endian="little"),
    "gzip": lambda: GzipCodec(level=5),
    "zstd": lambda: ZstdCodec(level=0),
    "crc32c": lambda: Crc32cCodec(),
}
# Per array, the regions the oracle reads besides the whole, as `[start, stop)`.
WRAPPED_REGIONS = {
    "gzip": [[[1, 5], [2, 7]], [[4, 6], [0, 8]]],
    "crc32c_zstd": [[[1, 3], [2, 5]]],
    "transposed": [[[0, 3], [3, 6]]],
    "inner_gzip": [[[1, 3], [1, 3]]],
    "index_start": [[[1, 3], [0, 3]]],
    "plain_index": [[[2, 4], [1, 4]]],
}


def unwrap_shard(stored: bytes, compressors) -> bytes:
    """A stored shard with its bytes->bytes codecs undone, by numcodecs and the
    standard library rather than zarr-python: the bytes `sharding_indexed`
    wrote."""
    import gzip as stdlib_gzip

    data = stored
    for name in reversed(compressors):
        if name == "gzip":
            data = stdlib_gzip.decompress(data)
        elif name == "zstd":
            data = numcodecs.Zstd().decode(data)
        elif name == "crc32c":
            data = data[:-4]
        else:
            raise ValueError(name)
    return bytes(data)


def codec_names(array: Path) -> list[str]:
    """The names of an array's codecs, in encode order."""
    meta = json.loads((array / "zarr.json").read_text(encoding="utf-8"))
    return [codec["name"] for codec in meta["codecs"]]


def write_wrapped_shard_fixtures() -> None:
    root = WRAPPED_SHARDS
    if root.exists():
        shutil.rmtree(root)
    group = zarr.open_group(str(root), mode="w", zarr_format=3)
    datasets = {}
    for name, shape, shard, inner, filters, inner_codecs, compressors, location, checksum in WRAPPED_CASES:
        count = math.prod(shape)
        if name == "inner_gzip":
            # Values whose bytes do not compress, from a fixed seed.
            data = np.random.default_rng(1303).standard_normal(count).astype("<f4").reshape(shape)
        else:
            data = (np.arange(count, dtype="<f4") * 0.25 + 1.0).reshape(shape)
        if name == "gzip":
            # One inner chunk of fill, which the shard leaves out.
            data[0:2, 4:8] = -1.0
        datasets[name] = data
        array = group.create_array(
            name,
            shape=shape,
            dtype="<f4",
            chunks=shard,
            filters=[TransposeCodec(order=order) for order in filters],
            serializer=ShardingCodec(
                chunk_shape=inner,
                codecs=[WRAPPED_CODECS[c]() for c in inner_codecs],
                index_codecs=[BytesCodec(endian="little")] + ([Crc32cCodec()] if checksum else []),
                index_location=location,
            ),
            compressors=[WRAPPED_CODECS[c]() for c in compressors],
            fill_value=-1.0,
            config={"write_empty_chunks": False},
        )
        array[...] = data
        names = codec_names(root / name)
        assert names == ["transpose"] * len(filters) + ["sharding_indexed"] + compressors, names
    zarr.consolidate_metadata(str(root), zarr_format=3)

    reread = zarr.open_group(str(root), mode="r", zarr_format=3)
    oracle: dict[str, dict] = {}
    for name, shape, shard, inner, filters, _, compressors, location, checksum in WRAPPED_CASES:
        values = reread[name][...]
        assert np.array_equal(values, datasets[name]), name
        order = list(range(len(shape)))
        for f in filters:
            order = [order[axis] for axis in f]
        stored_shard = [shard[axis] for axis in order]
        entries = math.prod(s // i for s, i in zip(stored_shard, inner))
        index_length = entries * 16 + (4 if checksum else 0)
        shards = []
        keys = sorted(
            path.relative_to(root).as_posix()
            for path in (root / name / "c").rglob("*")
            if path.is_file()
        )
        for key in keys:
            stored = (root / key).read_bytes()
            raw = unwrap_shard(stored, compressors)
            index = shard_index(raw, entries, location, checksum)
            shards.append(
                {
                    "key": key,
                    "stored_length": len(stored),
                    "shard_length": len(raw),
                    "absent_inner_chunks": sum(entry is None for entry in index),
                }
            )
        element_bytes = math.prod(shard) * 4
        if name == "inner_gzip":
            # What the case exists for: a valid shard longer than its elements
            # and its index.
            assert all(s["shard_length"] > element_bytes + index_length for s in shards), shards
        if name == "gzip":
            assert shards[0]["absent_inner_chunks"] == 1, shards
        if name in ("index_start", "plain_index"):
            # Dense: the bound is met exactly, so it cannot be shaved.
            assert all(s["shard_length"] == element_bytes + index_length for s in shards), shards
        oracle[name] = {
            "shape": list(shape),
            "codecs": codec_names(root / name),
            "index_location": location,
            "index_length": index_length,
            "element_bytes": element_bytes,
            "shards": shards,
            "values": [json_number(v) for v in values.ravel()],
            "regions": [
                {
                    "region": region,
                    "values": [
                        json_number(v)
                        for v in reread[name][tuple(slice(a, b) for a, b in region)].ravel()
                    ],
                }
                for region in WRAPPED_REGIONS[name]
            ],
        }
    (ZARR_FIXTURES / "wrapped_shards_oracle.json").write_text(
        json.dumps(oracle, indent=1, sort_keys=True, allow_nan=False) + "\n", encoding="utf-8"
    )
    print(f"wrote {len(oracle)} wrapped sharded arrays to {root}")


# --- The numcodecs `fixedscaleoffset` filter (#1823) --------------------------
#
# One consolidated v2 group of arrays whose `filters` hold numcodecs'
# `FixedScaleOffset`, which encodes `round((x - offset) * scale)` as `astype` and
# decodes `enc / scale + offset` cast to `dtype`. Each case is there for one way
# a reader can get that wrong, and the script asserts that the case really does
# tell the right reading from the wrong one before it writes the oracle.
FSO_STORE = ZARR_FIXTURES / "fixedscaleoffset"
FSO = numcodecs.FixedScaleOffset


def fso_cases():
    rng = np.random.default_rng(1823)
    temps = (250 + rng.random(600) * 60).astype("<f4").reshape(20, 30)
    temps[3, 7] = np.nan
    small = (250 + rng.random(24) * 60).astype("<f4").reshape(4, 6)
    zlib = numcodecs.Zlib(level=1)
    return [
        # NASA POWER's own filter, behind its own compressor: `astype` the same
        # float32 as `dtype`, so numpy divides in float32.
        dict(
            name="same_type",
            data=temps,
            chunks=(10, 15),
            filters=[FSO(offset=1000, scale=100, dtype="<f4", astype="<f4")],
            compressor=numcodecs.Blosc(cname="zstd", clevel=5, shuffle=numcodecs.Blosc.BITSHUFFLE),
            fill=-9999.0,
        ),
        # int16 codes for float32 values: numpy divides integers in float64,
        # then casts to float32.
        dict(
            name="int16",
            # No NaN: an integer code has none, and numpy casts one to junk.
            data=np.nan_to_num(temps, nan=280.0),
            chunks=(10, 15),
            filters=[FSO(offset=280, scale=100, dtype="<f4", astype="<i2")],
            compressor=zlib,
            fill=-9999.0,
        ),
        # int16 codes for float64 values, at exact halves: `np.around` rounds a
        # half to even on encode, so 0.25 is stored as 0 and 0.75 as 2.
        dict(
            name="half_even",
            data=(np.arange(-12, 12) * 0.25).reshape(4, 6),
            chunks=(2, 3),
            filters=[FSO(offset=0, scale=2, dtype="<f8", astype="<i2")],
            compressor=zlib,
            fill=-9999.0,
        ),
        # numcodecs' own docstring example: one-byte codes for float64.
        dict(
            name="uint8",
            data=(1000 + np.arange(24) * 0.1).reshape(4, 6),
            chunks=(2, 3),
            filters=[FSO(offset=1000, scale=10, dtype="<f8", astype="|u1")],
            compressor=zlib,
            fill=-9999.0,
        ),
        # Every one-byte code over 10 with no offset: numpy divides, and
        # `c / 10` is not `c * (1 / 10)` in float64 for many codes, which no
        # offset or later cast hides here.
        dict(
            name="reciprocal",
            data=(np.arange(256) / 10).reshape(16, 16),
            chunks=(8, 8),
            filters=[FSO(offset=0, scale=10, dtype="<f8", astype="|u1")],
            compressor=zlib,
            fill=-9999.0,
        ),
        # Big-endian codes for big-endian values, with no compressor.
        dict(
            name="big_endian",
            data=(np.arange(24) * 0.3 - 2).astype(">f8").reshape(4, 6),
            chunks=(2, 3),
            filters=[FSO(offset=-5, scale=4, dtype=">f8", astype=">i2")],
            compressor=None,
            fill=-9999.0,
        ),
        # The filter first, then a shuffle over its two-byte codes: the
        # shuffle is undone first, at the codes' width.
        dict(
            name="shuffle_after",
            data=small,
            chunks=(2, 3),
            filters=[FSO(offset=280, scale=100, dtype="<f4", astype="<i2"), numcodecs.Shuffle(elementsize=2)],
            compressor=zlib,
            fill=-9999.0,
        ),
        # A shuffle over int16 values first, then the filter over the shuffled
        # elements, into wider int32 codes: the filter is undone first. scale 1
        # and an integer offset keep any int16 exact, so the round trip is
        # lossless whatever the shuffle made of the elements.
        dict(
            name="shuffle_before",
            data=(np.arange(24, dtype="<i2") * 37 - 400).reshape(4, 6),
            chunks=(2, 3),
            filters=[numcodecs.Shuffle(elementsize=2), FSO(offset=3, scale=1, dtype="<i2", astype="<i4")],
            compressor=zlib,
            fill=-9999,
        ),
        # Fortran order: the codes are laid out by column.
        dict(
            name="fortran",
            data=BASE,
            chunks=(2, 3),
            filters=[FSO(offset=0, scale=10, dtype="<f4", astype="<i2")],
            compressor=zlib,
            fill=-9999.0,
            order="F",
        ),
        # An integer array under CF packing, as xarray writes one, with the
        # filter inside it. numpy casts the decoded float to int32 by
        # truncation toward zero: 1234 is stored as 70, and 70 / 0.3 + 1000
        # is 1233.33, so it reads back 1233; 987 is stored as -4 and reads
        # back 986, not 987; -46 is stored as -314 and reads back -46, not
        # -47. A cell at 1000 decodes exactly to the fill value and is masked.
        dict(
            name="cf_int",
            data=np.array(
                [[900, 1000, 1234, 1100, 1300, 987], [1020, -46, 1111, 1222, 1000, 950]], dtype="<i4"
            ).repeat(2, axis=0),
            chunks=(2, 3),
            filters=[FSO(offset=1000, scale=0.3, dtype="<i4", astype="<i2")],
            compressor=zlib,
            fill=1000,
            attrs={"scale_factor": 0.5, "add_offset": -100.0, "units": "K"},
        ),
    ]


def fso_decode_by_hand(chunk: bytes, meta: dict) -> np.ndarray:
    """A chunk decoded by numcodecs alone, the filters undone in reverse."""
    data = chunk
    if meta["compressor"] is not None:
        data = numcodecs.get_codec(meta["compressor"]).decode(data)
    for config in reversed(meta["filters"]):
        data = numcodecs.get_codec(config).decode(data)
    return np.frombuffer(np.ascontiguousarray(data).tobytes(), dtype=meta["dtype"])


def write_fixedscaleoffset_fixtures() -> None:
    import xarray as xr

    root = FSO_STORE
    if root.exists():
        shutil.rmtree(root)
    group = zarr.open_group(str(root), mode="w", zarr_format=2)
    cases = fso_cases()
    for case in cases:
        data = case["data"]
        array = group.create_array(
            case["name"],
            shape=data.shape,
            chunks=case["chunks"],
            dtype=data.dtype,
            filters=case["filters"],
            compressors=[case["compressor"]] if case["compressor"] is not None else None,
            fill_value=case["fill"],
            order=case.get("order", "C"),
            # Dimensions of its own, as the arrays' shapes differ.
            attributes={
                "_ARRAY_DIMENSIONS": [f"{case['name']}_y", f"{case['name']}_x"],
                **case.get("attrs", {}),
            },
        )
        array[...] = data
    zarr.consolidate_metadata(str(root), zarr_format=2)

    reread = zarr.open_group(str(root), mode="r", zarr_format=2)
    physical = xr.open_zarr(str(root), consolidated=True, zarr_format=2)
    oracle: dict[str, dict] = {}
    for case in cases:
        name = case["name"]
        meta = json.loads((root / name / ".zarray").read_text(encoding="utf-8"))
        assert [f["id"] for f in meta["filters"]] == [type(f).codec_id for f in case["filters"]], meta
        values = reread[name][...]
        # Every chunk, decoded by numcodecs with no zarr-python in the way,
        # agrees with what zarr-python reads, so the oracle is the filter's
        # and not one library's reading of it.
        chunks = sorted(p for p in (root / name).iterdir() if not p.name.startswith("."))
        assert chunks, name
        for path in chunks:
            index = tuple(int(i) for i in path.name.split("."))
            block = tuple(slice(i * c, (i + 1) * c) for i, c in zip(index, case["chunks"]))
            by_hand = fso_decode_by_hand(path.read_bytes(), meta)
            by_hand = by_hand.reshape(case["chunks"], order=meta["order"])
            assert np.array_equal(by_hand, values[block], equal_nan=True), (name, path.name)
        fso = next(f for f in case["filters"] if isinstance(f, FSO))
        codes = fso.encode(case["data"])
        # The arithmetic type is the case's point: decoding in the other one
        # would give other values.
        if name == "same_type":
            wide = ((codes.astype("f8") / fso.scale) + fso.offset).astype("<f4")
            assert not np.array_equal(wide, values.ravel(), equal_nan=True), name
        if name == "int16":
            narrow = (codes.astype("f4") / np.float32(fso.scale)) + np.float32(fso.offset)
            assert not np.array_equal(narrow, values.ravel()), name
        if name == "reciprocal":
            assert np.array_equal(codes.ravel(), np.arange(256)), name
            times = (codes.astype("f8") * (1.0 / fso.scale)) + fso.offset
            differ = int(np.count_nonzero(times.reshape(values.shape) != values))
            assert differ > 0, name
            print(f"reciprocal: multiplying by 1/scale misreads {differ} of 256 cells")
        if name == "half_even":
            away = np.sign(case["data"] * 2) * np.floor(np.abs(case["data"] * 2) + 0.5) / 2
            assert not np.array_equal(away, values), name
        if name == "cf_int":
            exact = (codes / fso.scale + fso.offset).reshape(values.shape)
            assert not np.array_equal(np.round(exact).astype("<i4"), values), name
            assert not np.array_equal(np.floor(exact).astype("<i4"), values), name
        if name.startswith("shuffle_"):
            # Undone in the order the list gives, rather than its reverse, the
            # chunk reads differently or not at all.
            path = chunks[0]
            wrong = dict(meta, filters=list(reversed(meta["filters"])))
            try:
                misread = fso_decode_by_hand(path.read_bytes(), wrong)
            except Exception:
                misread = None
            assert misread is None or not np.array_equal(
                misread.reshape(case["chunks"]), values[: case["chunks"][0], : case["chunks"][1]]
            ), name
        oracle[name] = {
            "shape": list(values.shape),
            "dtype": meta["dtype"],
            "filters": meta["filters"],
            "values": [json_number(v) for v in values.ravel()],
            "physical": [
                None if math.isnan(v) else json_number(v) for v in physical[name].values.astype("f8").ravel()
            ],
        }
    # The masked cells of the CF array are the ones at its fill value.
    assert oracle["cf_int"]["physical"].count(None) == 4, oracle["cf_int"]["physical"]
    (ZARR_FIXTURES / "fixedscaleoffset_oracle.json").write_text(
        json.dumps(oracle, indent=1, sort_keys=True, allow_nan=False) + "\n", encoding="utf-8"
    )
    print(f"wrote {len(oracle)} fixedscaleoffset arrays to {root}")


# The object the kerchunk fixtures address. Chunks are laid end to end with a
# gap between them, because a real reference document points into a file that
# was never a Zarr store — a NetCDF4 or GRIB archive, whose chunks are
# separated by headers this crate never sees. A uniform stride would let a
# planner that multiplied the chunk index by a length pass anyway; a gap makes
# the stated offset the only way to be right.
CHUNK_GAP = 7

# Fills the gaps. Not zero: a run of zeroes is what an off-by-one range lands
# in and decodes as plausible-looking data, whereas this is not valid zstd and
# fails loudly.
GAP_BYTE = 0xA5

# The URL the reference documents name. Opaque to the planner — it hands the
# string back for the host to fetch — so what it points at only has to be
# realistic, not reachable. The seam test resolves it to ``temp.bin`` beside it.
OBJECT_URL = "s3://example-bucket/temp.bin"


def concatenate_chunks(store: Path, keys: list[str]) -> tuple[bytes, dict[str, tuple[int, int]]]:
    """Lay a store's chunk objects end to end, with a gap between them.

    Returns the object's bytes and, per key, the ``(offset, length)`` a
    reference document has to state to address that chunk inside it.
    """
    blob = bytearray()
    placement: dict[str, tuple[int, int]] = {}
    for key in keys:
        chunk = (store / key).read_bytes()
        placement[key] = (len(blob), len(chunk))
        blob += chunk
        blob += bytes([GAP_BYTE]) * CHUNK_GAP
    return bytes(blob), placement


def write_plan_fixtures() -> None:
    """The planner's half: metadata documents and kerchunk reference documents.

    Addressing is ``fieldglass-fetchplan``'s question and decoding is
    ``fieldglass-zarr``'s, and neither should have to reach into the other's
    fixture directory to be tested. So the metadata documents are copied here,
    and the chunks are concatenated into one object the reference documents
    address by byte range.
    """
    for name, source_name, meta_name in (
        ("v2_zarray.json", "raw", ".zarray"),
        ("v3_zarr.json", "v3_bytes", "zarr.json"),
    ):
        meta = next(iter(sorted((ZARR_FIXTURES / source_name).rglob(meta_name))))
        # `zarr-python` writes these without a trailing newline, and the repo's
        # end-of-file hook adds one. Written with it here so the hook and this
        # script agree; a trailing newline is not part of the JSON.
        text = meta.read_text(encoding="utf-8").rstrip("\n") + "\n"
        (PLAN_FIXTURES / name).write_text(text, encoding="utf-8")

    # Over the **zstd** store rather than the raw one on purpose. The seam this
    # fixture exists to test is "the range fetchplan planned holds a chunk the
    # zarr crate can decode", and raw chunks are little-endian float32 — a test
    # over those would pass against a reader that never called the codec crate
    # at all.
    store = ZARR_FIXTURES / "zstd"
    keys = [f"{j}.{i}" for j in range(2) for i in range(2)]
    blob, placement = concatenate_chunks(store, keys)
    (PLAN_FIXTURES / "temp.bin").write_bytes(blob)

    metadata = {
        ".zgroup": json.dumps({"zarr_format": 2}),
        "temp/.zarray": (store / ".zarray").read_text(encoding="utf-8"),
        "temp/.zattrs": json.dumps({"_ARRAY_DIMENSIONS": ["y", "x"]}),
    }
    chunks = {
        f"temp/{key}": [OBJECT_URL, offset, length]
        for key, (offset, length) in placement.items()
    }

    # The plain form: every URL written out in full.
    (PLAN_FIXTURES / "kerchunk_refs.json").write_text(
        json.dumps({"version": 1, "refs": {**metadata, **chunks}}, indent=1) + "\n",
        encoding="utf-8",
    )

    # The templated form, which is what kerchunk actually emits over a single
    # archive: the URL is written once under `templates` and every chunk names
    # it as `{{u}}`. Same ranges, so the two documents must plan identically.
    (PLAN_FIXTURES / "kerchunk_templates.json").write_text(
        json.dumps(
            {
                "version": 1,
                "templates": {"u": OBJECT_URL},
                "refs": {
                    **metadata,
                    **{
                        key: ["{{u}}", offset, length]
                        for key, (_url, offset, length) in chunks.items()
                    },
                },
            },
            indent=1,
        )
        + "\n",
        encoding="utf-8",
    )

    # A `gen` block: references generated from a jinja2 expression over a
    # dimension rather than written out. The planner refuses this by name — it
    # is a template language, not a manifest grammar — and this fixture is what
    # holds it to refusing rather than silently planning the `refs` it can see.
    (PLAN_FIXTURES / "kerchunk_gen.json").write_text(
        json.dumps(
            {
                "version": 1,
                "templates": {"u": OBJECT_URL},
                "gen": [
                    {
                        "key": "temp/{{i}}.0",
                        "url": "{{u}}",
                        "offset": "{{i * 31}}",
                        "length": "24",
                        "dimensions": {"i": {"stop": 2}},
                    }
                ],
                "refs": metadata,
            },
            indent=1,
        )
        + "\n",
        encoding="utf-8",
    )


# --- Zipped stores (#2066) ---------------------------------------------------
#
# zarr-python's `ZipStore` keeps a whole store in one ZIP archive. These are
# written by it: five are the committed stores above, copied object by object
# through `ZipStore`, so a test can read each archive and its unzipped twin and
# require the same values; two are written into a `ZipStore` directly and
# consolidated there, which is what leaves a root document in the archive
# twice. Two more are built here around what zarr-python does not write: the
# same store in the Zip64 form, and a store zipped inside its folder, as `zip
# -r` and the file managers do. `zips_oracle.json` records every array's values
# as zarr-python reads them back from the archive itself.

ZIPS = ZARR_FIXTURES / "zips"

# Every entry's modification time, so a rebuild writes the same bytes. ZipStore
# stamps the current local time on each entry it writes.
ZIP_TIME = (2026, 1, 1, 0, 0, 0)

# The copies: the archive, the store it copies, and how its entries are
# compressed.
ZIP_COPIES = [
    ("v2_nested", "v2_nested", zipfile.ZIP_STORED),
    ("v2_slash", "v2_slash", zipfile.ZIP_DEFLATED),
    ("v3_nested", "v3_nested", zipfile.ZIP_DEFLATED),
    ("v3_sharded", "v3_sharded", zipfile.ZIP_STORED),
    ("v3_sharded_deflated", "v3_sharded", zipfile.ZIP_DEFLATED),
]


class pinned_zip_time:
    """Make `ZipStore` stamp :data:`ZIP_TIME` rather than the time it is."""

    def __enter__(self):
        import zarr.storage._zip as zip_module

        self.module = zip_module
        self.saved = zip_module.time
        stamp = time.struct_time(ZIP_TIME + (3, 1, 0))
        zip_module.time = types.SimpleNamespace(time=lambda: 0.0, localtime=lambda _=None: stamp)

    def __exit__(self, *exc):
        self.module.time = self.saved


def store_files(root: Path) -> list[tuple[str, bytes]]:
    """Every object of a directory store, keyed by its path, in key order."""
    return sorted(
        (path.relative_to(root).as_posix(), path.read_bytes())
        for path in root.rglob("*")
        if path.is_file()
    )


def copy_into_zip(source: Path, target: Path, compression: int) -> None:
    """Write every object of the store at `source` into a new `ZipStore`."""
    from zarr.core.buffer import default_buffer_prototype
    from zarr.core.sync import sync

    target.unlink(missing_ok=True)
    zip_store = zarr.storage.ZipStore(target, mode="w", compression=compression)
    with pinned_zip_time():
        for key, value in store_files(source):
            sync(zip_store.set(key, default_buffer_prototype().buffer.from_bytes(value)))
    zip_store.close()


def write_into_zip(target: Path, edition: int, compression: int) -> None:
    """A store written into a `ZipStore` by zarr-python itself, and then
    consolidated, which writes the root document a second time."""
    target.unlink(missing_ok=True)
    zip_store = zarr.storage.ZipStore(target, mode="w", compression=compression)
    with pinned_zip_time():
        root = zarr.open_group(zip_store, mode="w", zarr_format=edition)
        root.attrs["title"] = "written into a ZipStore"
        temp = root.create_array("temp", shape=(4, 6), chunks=(2, 3), dtype="<f4", fill_value=-1.0)
        temp[:3, :] = BASE[:3, :]
        sub = root.create_group("sub")
        count = sub.create_array("count", shape=(5,), chunks=(2,), dtype="<i2", fill_value=0)
        count[:] = np.arange(5, dtype="<i2") - 2
        zarr.consolidate_metadata(zip_store)
    zip_store.close()


def zip64_form(archive: bytes) -> bytes:
    """`archive` with every central directory size and offset moved into a
    Zip64 extra field, and the Zip64 end records in front of the end of
    central directory record, as APPNOTE 4.3.14, 4.3.15 and 4.5.3 lay them
    out. The local headers and data are kept as they are."""
    with zipfile.ZipFile(io.BytesIO(archive)) as zf:
        entries = len(zf.infolist())
        cd_start = zf.start_dir
    record = struct.Struct("<IHHHHHHIIIHHHHHII")
    cd = bytearray()
    at = cd_start
    for _ in range(entries):
        fields = list(record.unpack_from(archive, at))
        name_len, extra_len, comment_len = fields[10], fields[11], fields[12]
        tail = archive[at + record.size : at + record.size + name_len + extra_len + comment_len]
        name, rest = tail[:name_len], tail[name_len:]
        compressed, size, offset = fields[8], fields[9], fields[16]
        zip64 = struct.pack("<HHQQQ", 1, 24, size, compressed, offset)
        fields[2] = max(fields[2], 45)
        fields[8] = fields[9] = fields[16] = 0xFFFFFFFF
        fields[11] = extra_len + len(zip64)
        cd += record.pack(*fields) + name + zip64 + rest
        at += record.size + len(tail)
    zip64_at = cd_start + len(cd)
    end64 = struct.pack(
        "<IQHHIIQQQQ", 0x06064B50, 44, 45, 45, 0, 0, entries, entries, len(cd), cd_start
    )
    locator = struct.pack("<IIQI", 0x07064B50, 0, zip64_at, 1)
    end = struct.pack(
        "<IHHHHIIH", 0x06054B50, 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0
    )
    return archive[:cd_start] + bytes(cd) + end64 + locator + end


def zip_folder(source: Path, target: Path, folder: str) -> None:
    """The store at `source` zipped inside a folder named `folder`, with an
    entry for each directory, as `zip -r` writes it."""
    target.unlink(missing_ok=True)
    directories = sorted(
        {""} | {path.relative_to(source).as_posix() for path in source.rglob("*") if path.is_dir()}
    )
    with zipfile.ZipFile(target, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for directory in directories:
            name = f"{folder}/{directory}/" if directory else f"{folder}/"
            zf.writestr(zipfile.ZipInfo(name, date_time=ZIP_TIME), b"")
        for key, value in store_files(source):
            info = zipfile.ZipInfo(f"{folder}/{key}", date_time=ZIP_TIME)
            info.compress_type = zipfile.ZIP_DEFLATED
            zf.writestr(info, value)


def zip_arrays(path: Path, folder: str | None) -> dict:
    """Every array zarr-python reads from the archive at `path`: its shape and
    its values, in C order."""
    zip_store = zarr.storage.ZipStore(path, mode="r")
    root = zarr.open_group(zip_store, mode="r", path=folder or "")
    arrays = {}
    for name, node in sorted(root.members(max_depth=None)):
        if isinstance(node, zarr.Array):
            values = np.asarray(node[...], dtype="f8").ravel()
            arrays[name] = {
                "shape": list(node.shape),
                "values": [json_number(v) for v in values],
            }
    zip_store.close()
    return arrays


def write_zip_fixtures() -> None:
    ZIPS.mkdir(parents=True, exist_ok=True)
    for stale in ZIPS.glob("*.zip"):
        stale.unlink()
    cases: dict[str, dict] = {}
    for name, store, compression in ZIP_COPIES:
        copy_into_zip(STORES / store, ZIPS / f"{name}.zarr.zip", compression)
        cases[name] = {"unzipped": f"stores/{store}"}
    write_into_zip(ZIPS / "written_v2.zarr.zip", 2, zipfile.ZIP_STORED)
    cases["written_v2"] = {"unzipped": None}
    write_into_zip(ZIPS / "written_v3.zarr.zip", 3, zipfile.ZIP_DEFLATED)
    cases["written_v3"] = {"unzipped": None}

    plain = (ZIPS / "v3_nested.zarr.zip").read_bytes()
    wide = zip64_form(plain)
    with (
        zipfile.ZipFile(io.BytesIO(plain)) as narrow_zf,
        zipfile.ZipFile(io.BytesIO(wide)) as wide_zf,
    ):
        # Python's reader, which is not the code under test, has to read the
        # rewritten archive as the one it came from.
        assert narrow_zf.namelist() == wide_zf.namelist()
        for info in wide_zf.infolist():
            assert wide_zf.read(info) == narrow_zf.read(info.filename), info.filename
        assert wide_zf.testzip() is None
    (ZIPS / "v3_nested_zip64.zarr.zip").write_bytes(wide)
    cases["v3_nested_zip64"] = {"unzipped": "stores/v3_nested"}

    zip_folder(STORES / "v2_nested", ZIPS / "v2_nested_in_folder.zarr.zip", "v2_nested.zarr")
    cases["v2_nested_in_folder"] = {
        "unzipped": "stores/v2_nested",
        "root_folder": "v2_nested.zarr",
    }

    for name, case in cases.items():
        path = ZIPS / f"{name}.zarr.zip"
        with zipfile.ZipFile(path) as zf:
            files = [i for i in zf.infolist() if not i.is_dir()]
        names = [i.filename for i in files]
        case["methods"] = sorted({i.compress_type for i in files})
        case["duplicates"] = sorted({n for n in names if names.count(n) > 1})
        case.setdefault("root_folder", None)
        case["arrays"] = zip_arrays(path, case["root_folder"])
        assert case["arrays"], f"{name} holds no array zarr-python reads"
    # The consolidated stores are what a duplicate name comes from; a rebuild
    # that stopped writing one would leave that rule untested.
    assert cases["written_v2"]["duplicates"] and cases["written_v3"]["duplicates"]
    (ZARR_FIXTURES / "zips_oracle.json").write_text(
        json.dumps(cases, indent=1, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(f"wrote {len(cases)} zipped stores to {ZIPS}")


if __name__ == "__main__":
    main()

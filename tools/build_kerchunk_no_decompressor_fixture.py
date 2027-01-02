#!/usr/bin/env python3
"""Build an HDF5 file of chunks no filter decompresses, and kerchunk's
reference to it, for #2829.

Four ``(1, 4, 4)`` datasets with ``maxshape=(None, None, None)``, each in one
chunk far larger than itself:

* ``shuffle_f8``: ``float64``, chunk ``(32, 1024, 1025)``, 256.2 MiB, under
  the shuffle filter alone.
* ``shuffle_i2``: ``int16``, chunk ``(1200, 512, 512)``, 600 MiB, under the
  shuffle filter alone.
* ``gzip_f8``: ``shuffle_f8``'s chunk under gzip.
* ``plain_f8``: ``shuffle_f8``'s chunk under no filter.

Shuffle keeps a chunk's length, so a real shuffle-only chunk that size is
hundreds of megabytes on disk. Each chunk here is written short with
``write_direct_chunk``: 64 zero bytes for the shuffle and plain chunks, and a zlib
stream of 1 KiB of zeros for the gzip one. fieldglass refuses every one of
them for the size its chunk dimensions state, before it reads the chunk,
out of the file and through the reference alike, so the stored bytes are
never read. libhdf5 would read the short shuffle and plain chunks as
damaged; nothing here asks it to.

kerchunk 0.2.10's ``SingleHdf5ToZarr`` reads only the file's metadata and
chunk index. It writes ``filters: [shuffle]`` and ``compressor: null`` for
the shuffle chunks and no filter or compressor for the plain one, which the
Zarr store used not to hold to the 256 MiB ceiling, nor the HDF5 reader the
plain one, and ``filters: [zlib]`` for the gzip one. At its default inline
threshold of 100 bytes every chunk here is inline, so the reference reads
without the file. The URL is moved to a template
``u`` holding the bare file name, as the other kerchunk builders write it.

Usage, from the repo root, in the pre-commit venv (kerchunk 0.2.10, h5py
3.16.0), under the memory cap every HDF5 builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_kerchunk_no_decompressor_fixture.py
"""

from __future__ import annotations

import json
import sys
import zlib
from pathlib import Path

import h5py
import kerchunk
from kerchunk.hdf import SingleHdf5ToZarr

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
H5 = OUT / "chunk_no_decompressor.h5"
INLINE = 100

EXPECTED_KERCHUNK = "0.2.10"


def dataset(f: h5py.File, name: str, dtype: str, chunks: tuple[int, int, int], **kw):
    return f.create_dataset(
        name,
        shape=(1, 4, 4),
        maxshape=(None, None, None),
        chunks=chunks,
        dtype=dtype,
        fillvalue=0,
        track_times=False,
        **kw,
    )


def build() -> None:
    f8 = (32, 1024, 1025)
    i2 = (1200, 512, 512)
    with h5py.File(H5, "w") as f:
        d = dataset(f, "shuffle_f8", "<f8", f8, shuffle=True)
        d.id.write_direct_chunk((0, 0, 0), bytes(64))
        d = dataset(f, "shuffle_i2", "<i2", i2, shuffle=True)
        d.id.write_direct_chunk((0, 0, 0), bytes(64))
        d = dataset(f, "gzip_f8", "<f8", f8, compression="gzip")
        d.id.write_direct_chunk((0, 0, 0), zlib.compress(bytes(1024), 9))
        d = dataset(f, "plain_f8", "<f8", f8)
        d.id.write_direct_chunk((0, 0, 0), bytes(64))


def translate(path: Path) -> dict:
    url = str(path)
    with open(path, "rb") as f:
        refs = SingleHdf5ToZarr(f, url, inline_threshold=INLINE).translate()
    for key, value in refs["refs"].items():
        if isinstance(value, list):
            assert value[0] == url, (key, value)
            value[0] = "{{u}}"
    refs["templates"] = {"u": path.name}
    return refs


def main() -> int:
    if kerchunk.__version__ != EXPECTED_KERCHUNK:
        print(
            f"kerchunk {kerchunk.__version__} is not the {EXPECTED_KERCHUNK} the "
            "committed document was built with; NOTICE.md names the version",
            file=sys.stderr,
        )
        return 1
    print(f"kerchunk {kerchunk.__version__}, h5py {h5py.__version__}")
    build()
    refs = translate(H5)
    out = OUT / f"{H5.name}.kerchunk.json"
    out.write_text(json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    for key, value in sorted(refs["refs"].items()):
        if key.endswith(".zarray"):
            meta = json.loads(value)
            print(f"  {key}: filters {meta['filters']} compressor {meta['compressor']}")
        elif not key.split("/")[-1].startswith("."):
            kind = "range" if isinstance(value, list) else f"inline, {len(value)} characters"
            print(f"  {key}: {kind} {value if isinstance(value, list) else ''}")
    print(f"wrote {H5} ({H5.stat().st_size} B) and {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

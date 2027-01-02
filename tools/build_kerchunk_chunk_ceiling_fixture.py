#!/usr/bin/env python3
"""Build kerchunk's reference to ``hdf5_chunk_past_ceiling.h5``, for #2804.

The HDF5 file is ``fieldglass-netcdf``'s committed #970 fixture, built by
``tools/build_hdf5_chunk_ceiling_fixture.py``: four ``(4, 4)`` datasets whose
one chunk decodes past what a reader holds for one chunk. Read directly, the
reader refuses each stored chunk before reading it. This writes kerchunk's
reference to the same file, so a test can read those chunks through the Zarr
store and show it refuses them the same way.

kerchunk 0.2.10's ``SingleHdf5ToZarr`` reads only the file's metadata and
chunk index here, never a chunk's data, so nothing is decoded. It is run at
its default inline threshold of 100 bytes, which writes the 17-byte chunk of
``deflate_f8_bomb`` inline, base64 in the document, and the two zstd chunks
(10,254 and 32,782 bytes) as byte ranges of the file, so the reference holds
both kinds of chunk. The URL is moved to a template ``u`` holding the bare
file name, as the other kerchunk builders write it.

Nothing reads the chunks back through zarr-python: a 320 MiB chunk is the
point of the fixture, and the memory cap below would refuse it.

Usage, from the repo root, in the pre-commit venv (kerchunk 0.2.10, h5py
3.16.0, hdf5plugin 7.0.0), under the memory cap every HDF5 builder runs
under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_kerchunk_chunk_ceiling_fixture.py
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

import h5py
import hdf5plugin  # noqa: F401  (registers the zstd filter with h5py)
import kerchunk
from kerchunk.hdf import SingleHdf5ToZarr

ROOT = Path(__file__).resolve().parent.parent
H5 = ROOT / "crates/fieldglass-netcdf/tests/fixtures/hdf5_chunk_past_ceiling.h5"
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
INLINE = 100

EXPECTED_KERCHUNK = "0.2.10"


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
    refs = translate(H5)
    out = OUT / f"{H5.name}.kerchunk.json"
    out.write_text(json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    for key, value in sorted(refs["refs"].items()):
        if key.split("/")[-1].startswith("."):
            continue
        kind = "range" if isinstance(value, list) else f"inline, {len(value)} characters"
        print(f"  {key}: {kind} {value if isinstance(value, list) else ''}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

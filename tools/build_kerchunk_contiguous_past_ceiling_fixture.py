#!/usr/bin/env python3
"""Build the head of an HDF5 file holding one contiguous dataset just past
256 MiB, and kerchunk's reference to the whole file, for #2813.

``v`` is ``float64`` of shape ``(33554433,)``, 256 MiB and 8 bytes, in
contiguous layout, every value 0. kerchunk 0.2.10's ``SingleHdf5ToZarr``
writes it as one Zarr chunk with no compressor, as a byte range of the file.
The HDF5 reader reads a region of a contiguous dataset by range, while the
Zarr store holds a chunk whole and so refuses one past 256 MiB: the file
reads and the reference is refused, until a later release reads a region of
such a chunk by range (#2837).

The file is 256 MiB, so only its head is committed: every byte before the
dataset's data, which the script checks is where the file ends. A test serves
that head and zeros after it, up to the file's length, which is what the file
holds. The reference is kerchunk's for the whole file.

Usage, from the repo root, in the pre-commit venv (kerchunk 0.2.10, h5py
3.16.0), under the memory cap every HDF5 builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_kerchunk_contiguous_past_ceiling_fixture.py
"""

from __future__ import annotations

import json
import sys
import tempfile
from pathlib import Path

import h5py
import kerchunk
import numpy as np
from kerchunk.hdf import SingleHdf5ToZarr

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/fieldglass/tests/fixtures/kerchunk_netcdf"
NAME = "contiguous_past_ceiling.h5"
COUNT = (256 << 20) // 8 + 1
INLINE = 100

EXPECTED_KERCHUNK = "0.2.10"


def main() -> int:
    if kerchunk.__version__ != EXPECTED_KERCHUNK:
        print(f"kerchunk {kerchunk.__version__} is not {EXPECTED_KERCHUNK}", file=sys.stderr)
        return 1
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / NAME
        with h5py.File(path, "w") as f:
            f.create_dataset("v", data=np.zeros(COUNT, "<f8"), track_times=False)
        with h5py.File(path, "r") as f:
            offset = f["v"].id.get_offset()
            size = f["v"].id.get_storage_size()
        length = path.stat().st_size
        assert size == COUNT * 8, size
        assert offset + size == length, (offset, size, length)
        url = str(path)
        with open(path, "rb") as f:
            refs = SingleHdf5ToZarr(f, url, inline_threshold=INLINE).translate()
        for key, value in refs["refs"].items():
            if isinstance(value, list):
                assert value[0] == url, (key, value)
                value[0] = "{{u}}"
        refs["templates"] = {"u": NAME}
        head = path.read_bytes()[:offset]
    (OUT / f"{NAME}.head").write_bytes(head)
    out = OUT / f"{NAME}.kerchunk.json"
    out.write_text(json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    print(f"h5py {h5py.__version__}: {NAME} is {length} B, data at {offset}; head {len(head)} B")
    print(f"  v/0: {refs['refs'].get('v/0')}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

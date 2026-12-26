#!/usr/bin/env python3
"""Check against libhdf5 that a valid file passes the chunk index caps (#2508).

The NetCDF reader collects at most 1,048,576 chunks from one chunk index
(`MAX_BTREE_NODES` in `crates/fieldglass-netcdf/src/hdf5/values.rs`). This
writes a `uint8` dataset `v` of 1,048,577 one-element chunks twice, under a
version-1 chunk B-tree (libver `earliest`) and under a Fixed Array index
(libver `latest`), and reads each back with h5py, slice by slice, comparing
every value. Both read back in full, so a valid file can pass the cap, and the
reader calls it a limit, not damage.

Nothing is committed: the files (40 MB and 9 MB) are written to a temporary
directory, read, and removed. Writing the whole dataset in one assignment
grows past the 4 GB cap, so it is written in slices.

Run from the repo root under the memory cap every h5py run takes:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/hdf5_many_chunks_oracle.py
"""
from __future__ import annotations

import tempfile
from pathlib import Path

import h5py
import numpy as np

CHUNKS = 1_048_577
STEP = 1 << 15


def expected(start: int, end: int) -> np.ndarray:
    return (np.arange(start, end) % 251).astype("u1")


def main() -> None:
    print("h5py", h5py.__version__, "libhdf5", h5py.version.hdf5_version)
    with tempfile.TemporaryDirectory() as tmp:
        for name, libver in [("btree_v1.h5", "earliest"), ("fixed_array.h5", "latest")]:
            path = Path(tmp) / name
            with h5py.File(path, "w", libver=libver, rdcc_nbytes=0) as f:
                d = f.create_dataset("v", shape=(CHUNKS,), dtype="u1", chunks=(1,))
                for start in range(0, CHUNKS, STEP):
                    end = min(CHUNKS, start + STEP)
                    d[start:end] = expected(start, end)
                    f.flush()
            with h5py.File(path, "r", rdcc_nbytes=0) as f:
                d = f["v"]
                every = all(
                    bool((d[s : min(CHUNKS, s + STEP)] == expected(s, min(CHUNKS, s + STEP))).all())
                    for s in range(0, CHUNKS, STEP)
                )
                print(
                    f"{name}: {path.stat().st_size} bytes, "
                    f"{d.id.get_num_chunks()} chunks, every value reads back: {every}"
                )


if __name__ == "__main__":
    main()

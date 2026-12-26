#!/usr/bin/env python3
"""Build the HDF5 fixture of a group whose dense links sit in a filtered heap (#2489).

`hdf5_filtered_link_heap.h5` holds a group `g` of 40 datasets `d00` to
`d39`, each one int32 value equal to its index. Past libhdf5's eight compact
links, the latest file format keeps `g`'s links dense: a fractal heap and a
version-2 B-tree name index. The group's creation property list carries a
deflate filter, so the heap is I/O-filtered and its header holds the filter
fields: the root block's filtered size and mask, and the filter pipeline
(12 bytes for deflate). That header's length, and so where its checksum
sits, depends on those fields, which is what the reader's checksum check
has to get right.

h5py exposes no filter on a group creation property list, so the builder
calls `H5Pset_deflate` from the libhdf5 h5py has loaded, through ctypes.

Run from the repo root, under a memory cap as every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_filtered_link_heap_fixture.py
"""
from __future__ import annotations

import ctypes
import struct
from pathlib import Path

import h5py
import numpy as np

PATH = Path("crates/fieldglass-netcdf/tests/fixtures/hdf5_filtered_link_heap.h5")
LINKS = 40


def libhdf5() -> ctypes.CDLL:
    """The libhdf5 this process has loaded for h5py, found in its memory map."""
    with open("/proc/self/maps", encoding="utf-8") as maps:
        for line in maps:
            path = line.split()[-1]
            if "libhdf5" in path and "hl" not in Path(path).name and path.startswith("/"):
                return ctypes.CDLL(path)
    raise RuntimeError("libhdf5 is not loaded")


def main() -> int:
    lib = libhdf5()
    lib.H5Pset_deflate.argtypes = [ctypes.c_int64, ctypes.c_uint]
    lib.H5Pset_deflate.restype = ctypes.c_int
    with h5py.File(PATH, "w", libver="latest") as f:
        gcpl = h5py.h5p.create(h5py.h5p.GROUP_CREATE)
        if lib.H5Pset_deflate(gcpl.id, 6) < 0:
            raise RuntimeError("H5Pset_deflate failed")
        g = h5py.Group(h5py.h5g.create(f.id, b"g", gcpl=gcpl))
        for i in range(LINKS):
            g.create_dataset(f"d{i:02}", data=np.int32(i))
    data = PATH.read_bytes()
    heap = data.index(b"FRHP")
    filter_len = struct.unpack_from("<H", data, heap + 7)[0]
    with h5py.File(PATH, "r") as f:
        names = list(f["g"])
        assert names == [f"d{i:02}" for i in range(LINKS)], names
        assert all(int(f["g"][n][()]) == i for i, n in enumerate(names))
    print(
        f"{PATH}: {len(data)} bytes, fractal heap at {heap}, I/O filter length "
        f"{filter_len}, h5py {h5py.__version__}, libhdf5 {h5py.version.hdf5_version}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

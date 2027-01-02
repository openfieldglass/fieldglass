#!/usr/bin/env python3
"""Build the HDF5 fixture behind #2813: compressed chunks of more values than
one field holds that decode to less than one chunk may.

The field cap (64 Mi values) bounds the region a read returns, not a chunk. A
chunk is bounded by the 256 MiB it may decode to, and a read of a region of it
copies only the region out of its decoded bytes. So a chunk of 80 Mi one-byte
values reads one plane of it, as libhdf5 reads it.

``hdf5_chunk_past_field_cap.h5`` holds two datasets of shape
``(1280, 256, 256)``, 80 Mi values, each in one zstd chunk of that shape:

  * ``u1_past_field_cap``: ``uint8``, 80 MiB decoded.
  * ``i2_past_field_cap``: ``int16`` little-endian, 160 MiB decoded.

Each chunk is written with ``write_direct_chunk`` as a zstd frame of RLE
blocks of 128 KiB, with the frame content size in its header, which libhdf5's
zstd filter needs. Block ``k`` repeats the byte ``1 + k % 200``, so a value
says which block it came from: plane ``p`` of the ``uint8`` dataset is block
``p // 2``, and of the ``int16`` one block ``p``, both bytes of each element.
The file is a few kilobytes.

The oracle records what libhdf5 reads for the regions the tests read.

Run from the repo root (needs ``h5py`` and ``hdf5plugin``, which the pre-commit
venv has; libhdf5 allocates a chunk, up to 160 MiB, to read it back), under a
memory cap:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_chunk_past_field_cap_fixture.py
"""
from __future__ import annotations

import json
import struct
from pathlib import Path

import h5py
import hdf5plugin
import numpy as np

FIXTURES = Path("crates/fieldglass-netcdf/tests/fixtures")
NAME = "hdf5_chunk_past_field_cap.h5"
SHAPE = (1280, 256, 256)
# The largest block a zstd frame may hold (`Block_Maximum_Size`), and the
# window that allows it: 2^17 is window descriptor exponent 7, mantissa 0.
BLOCK = 128 * 1024
WINDOW_DESCRIPTOR = (17 - 10) << 3
# The regions the tests read: planes, and a corner across two planes.
PLANES = [0, 1, 1001, 1279]
CORNER = (slice(1001, 1003), slice(10, 12), slice(250, 256))


def block_byte(k: int) -> int:
    """The byte block ``k`` repeats: never 0, the fill value."""
    return 1 + k % 200


def rle_zstd_frame(length: int) -> bytes:
    """A zstd frame (RFC 8878 §3.1.1) of ``length`` bytes in RLE blocks.

    The header carries the content size (``FCS_Field_Size`` 8 bytes, not single
    segment, so a window descriptor follows). Each block is RLE: a 3-byte
    header and the one byte, ``block_byte`` of its place in the frame.
    """
    assert length % BLOCK == 0
    frame = bytearray(struct.pack("<I", 0xFD2FB528))
    frame.append(0b1100_0000)
    frame.append(WINDOW_DESCRIPTOR)
    frame += struct.pack("<Q", length)
    blocks = length // BLOCK
    for k in range(blocks):
        last = 1 if k + 1 == blocks else 0
        header = last | (1 << 1) | (BLOCK << 3)  # Block_Type 1 is RLE
        frame += header.to_bytes(3, "little")
        frame.append(block_byte(k))
    return bytes(frame)


def main() -> None:
    path = FIXTURES / NAME
    elements = int(np.prod(SHAPE))
    with h5py.File(path, "w") as f:
        for name, dtype in [("u1_past_field_cap", "u1"), ("i2_past_field_cap", "<i2")]:
            d = f.create_dataset(
                name,
                shape=SHAPE,
                chunks=SHAPE,
                dtype=dtype,
                fillvalue=0,
                track_times=False,
                compression=hdf5plugin.Zstd(),
            )
            width = np.dtype(dtype).itemsize
            d.id.write_direct_chunk((0, 0, 0), rle_zstd_frame(elements * width))

    oracle: dict = {
        "source": f"h5py {h5py.__version__} (libhdf5 {h5py.version.hdf5_version}), "
        f"hdf5plugin {hdf5plugin.version}, chunks written with write_direct_chunk",
        "note": "one chunk of 80 Mi values, past the 64 Mi field cap and inside the "
        "256 MiB chunk ceiling; a region of it reads (#2813)",
        "datasets": {},
    }
    with h5py.File(path, "r") as f:
        for name, d in f.items():
            entry: dict = {
                "dtype": str(d.dtype),
                "shape": list(d.shape),
                "chunks": list(d.chunks),
                "chunk_bytes": int(np.prod(d.chunks)) * d.dtype.itemsize,
                # Each plane is one value throughout: recorded as that value.
                "planes": {},
            }
            for p in PLANES:
                plane = d[p]
                assert (plane == plane.flat[0]).all(), (name, p)
                entry["planes"][str(p)] = int(plane.flat[0])
            entry["corner"] = d[CORNER].ravel().tolist()
            oracle["datasets"][name] = entry
    (FIXTURES / f"{NAME}.oracle.json").write_text(
        json.dumps(oracle, indent=2) + "\n", encoding="utf-8"
    )
    print(f"wrote {path} ({path.stat().st_size} B) + oracle")


if __name__ == "__main__":
    main()

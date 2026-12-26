#!/usr/bin/env python3
"""Build ``hdf5_external_storage.h5``, the file behind #2444's external
storage case.

HDF5 can keep a contiguous dataset's values in other files, which its
External Data Files message names. libhdf5 reads them from there. This
reader does not, and must refuse such a dataset rather than read its
layout, contiguous with no address, as storage nothing was written to. The
file holds these beside datasets that read:

  * ``y`` and ``x`` — dimension scales, ``float32`` [4] and [6], contiguous.
  * ``z`` — a dimension scale, ``float32`` [2], ``10`` and ``20``, stored in
    the external file ``hdf5_external_storage_z.bin``. An axis it labels
    has no coordinates.
  * ``field`` — ``float32`` [4, 6] on ``y`` and ``x``, contiguous, ``50 +
    0.25 * k``. It reads.
  * ``layered`` — ``float32`` [2, 4, 6] on ``z``, ``y`` and ``x``,
    contiguous, ``200 + 0.25 * k``. It reads.
  * ``outside`` — ``float32`` [4, 6] on ``y`` and ``x``, its 96 bytes of
    ``0.25 * k`` stored at offset 0 of the external file
    ``hdf5_external_storage.bin``. A read refuses it.
  * ``unwritten`` — ``float32`` [4, 6] on ``y`` and ``x``, fill value 7,
    stored in ``hdf5_external_storage_unwritten.bin`` and never written. A
    read refuses it rather than reading it as its fill value.
  * ``names`` — fixed-length strings ``S4`` [4, 6] on ``y`` and ``x``,
    stored in ``hdf5_external_storage_names.bin``. It is text, which a read
    refuses first.
  * ``packed_names`` — ``S16`` [4, 6] on ``y`` and ``x``, ``name 000`` to
    ``name 023`` padded with spaces, in one chunk compressed with LZF, a
    filter this reader does not decode. The text compresses, so the chunk's
    filter mask says LZF ran. It is text, which a read refuses before it
    meets the filter, so it is named as text, not by its filter.

Only the ``.h5`` is kept. The external files are written beside it so h5py
can read the values back, and are then deleted: the reader refuses each
dataset without opening them, and the golden corpus holds data files only.

Every write is fixed, and ``track_times`` is off, so the build is
reproducible byte for byte.

Run from the repo root (needs ``h5py``, which the pre-commit venv has),
under a memory cap:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_external_storage_fixture.py
"""
from __future__ import annotations

import os
import tempfile
from pathlib import Path

import h5py
import numpy as np

OUT = Path("crates/fieldglass-netcdf/tests/fixtures/hdf5_external_storage.h5").resolve()
EXTERNAL = "hdf5_external_storage.bin"
EXTERNAL_Z = "hdf5_external_storage_z.bin"
EXTERNAL_UNWRITTEN = "hdf5_external_storage_unwritten.bin"
EXTERNAL_NAMES = "hdf5_external_storage_names.bin"

SHAPE = (4, 6)


def values(base: float, shape: tuple[int, ...] = SHAPE) -> np.ndarray:
    """``base`` plus 0.25 per element, exact in float32."""
    count = int(np.prod(shape))
    return (base + 0.25 * np.arange(count, dtype="f4")).reshape(shape)


def names() -> np.ndarray:
    """``n000`` to ``n023``, as ``S4``."""
    return np.array([f"n{k:03}".encode() for k in range(24)], dtype="S4").reshape(SHAPE)


def padded_names() -> np.ndarray:
    """``name 000`` to ``name 023``, space-padded to 16 bytes, as ``S16``."""
    return np.array(
        [f"name {k:03}".ljust(16).encode() for k in range(24)], dtype="S16"
    ).reshape(SHAPE)


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        # The external files' names are relative, so they are found beside
        # the file that names them, in the working directory h5py writes from.
        here = os.getcwd()
        os.chdir(tmp)
        try:
            name = OUT.name
            with h5py.File(name, "w", libver="latest") as f:
                y = f.create_dataset("y", data=np.arange(4, dtype="f4"), track_times=False)
                y.make_scale("y")
                x = f.create_dataset("x", data=np.arange(6, dtype="f4") * 10, track_times=False)
                x.make_scale("x")
                z = f.create_dataset(
                    "z", shape=(2,), dtype="f4", external=[(EXTERNAL_Z, 0, 8)], track_times=False
                )
                z[...] = np.array([10, 20], dtype="f4")
                z.make_scale("z")
                field = f.create_dataset("field", data=values(50.0), track_times=False)
                layered = f.create_dataset(
                    "layered", data=values(200.0, (2, 4, 6)), track_times=False
                )
                outside = f.create_dataset(
                    "outside",
                    shape=SHAPE,
                    dtype="f4",
                    external=[(EXTERNAL, 0, 96)],
                    track_times=False,
                )
                outside[...] = values(0.0)
                unwritten = f.create_dataset(
                    "unwritten",
                    shape=SHAPE,
                    dtype="f4",
                    fillvalue=7.0,
                    external=[(EXTERNAL_UNWRITTEN, 0, 96)],
                    track_times=False,
                )
                text = f.create_dataset(
                    "names",
                    shape=SHAPE,
                    dtype="S4",
                    external=[(EXTERNAL_NAMES, 0, 96)],
                    track_times=False,
                )
                text[...] = names()
                packed = f.create_dataset(
                    "packed_names",
                    data=padded_names(),
                    chunks=SHAPE,
                    compression="lzf",
                    track_times=False,
                )
                for v in (field, outside, unwritten, text, packed):
                    v.dims[0].attach_scale(y)
                    v.dims[1].attach_scale(x)
                layered.dims[0].attach_scale(z)
                layered.dims[1].attach_scale(y)
                layered.dims[2].attach_scale(x)

            # Read back through h5py, with the external files beside it.
            with h5py.File(name, "r") as f:
                assert f["outside"].external == [(EXTERNAL, 0, 96)]
                assert np.array_equal(f["outside"][()], values(0.0))
                assert np.array_equal(f["z"][()], np.array([10, 20], dtype="f4"))
                assert np.array_equal(f["names"][()], names())
                assert f["packed_names"].compression == "lzf"
                assert np.array_equal(f["packed_names"][()], padded_names())
                # LZF ran on the one chunk: its filter mask skips nothing.
                assert f["packed_names"].id.get_chunk_info(0).filter_mask == 0
                assert f["unwritten"].fillvalue == 7.0
                assert f["unwritten"].external == [(EXTERNAL_UNWRITTEN, 0, 96)]
                assert np.array_equal(f["field"][()], values(50.0))
                assert np.array_equal(f["layered"][()], values(200.0, (2, 4, 6)))
            OUT.write_bytes(Path(name).read_bytes())
        finally:
            os.chdir(here)
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()

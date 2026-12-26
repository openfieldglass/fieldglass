#!/usr/bin/env python3
"""Build ``hdf5_virtual_dataset.h5``, the file behind #2389's
``virtual_dataset`` code.

The reader does not read HDF5's virtual dataset layout (layout class 3),
whose values are mapped from other datasets. A dataset stored that way is
listed, and marked unreadable with the ``virtual_dataset`` code (#2444).
This file holds one beside the datasets it maps from:

  * ``y`` and ``x`` — dimension scales, ``float32`` [4] and [6].
  * ``west`` and ``east`` — ``float32`` [4, 3] each, contiguous, with no
    scales attached, since ``x`` covers all six columns. They read.
  * ``field`` — ``float32`` [4, 6] on ``y`` and ``x``, contiguous. It reads.
  * ``mosaic`` — ``float32`` [4, 6] on ``y`` and ``x``, a virtual dataset
    whose west half maps ``west`` and east half ``east``, both in this file
    (source file ``.``). Marked unreadable as ``virtual_dataset``.

Every write is fixed, and ``track_times`` is off, so the build is
reproducible byte for byte.

Run from the repo root (needs ``h5py``, which the pre-commit venv has):

    python3 tools/build_hdf5_virtual_dataset_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import h5py
import numpy as np

OUT = Path("crates/fieldglass-netcdf/tests/fixtures/hdf5_virtual_dataset.h5")

SHAPE = (4, 6)


def values(base: float, shape: tuple[int, int]) -> np.ndarray:
    """``base`` plus 0.25 per element, exact in float32."""
    count = shape[0] * shape[1]
    return (base + 0.25 * np.arange(count, dtype="f4")).reshape(shape)


def main() -> None:
    west = values(0.0, (4, 3))
    east = values(100.0, (4, 3))
    with h5py.File(OUT, "w", libver="latest") as f:
        y = f.create_dataset("y", data=np.arange(4, dtype="f4"), track_times=False)
        y.make_scale("y")
        x = f.create_dataset("x", data=np.arange(6, dtype="f4") * 10, track_times=False)
        x.make_scale("x")
        f.create_dataset("west", data=west, track_times=False)
        f.create_dataset("east", data=east, track_times=False)
        field = f.create_dataset("field", data=values(50.0, SHAPE), track_times=False)
        layout = h5py.VirtualLayout(shape=SHAPE, dtype="f4")
        layout[:, 0:3] = h5py.VirtualSource(".", "west", shape=(4, 3))
        layout[:, 3:6] = h5py.VirtualSource(".", "east", shape=(4, 3))
        mosaic = f.create_virtual_dataset("mosaic", layout, fillvalue=-1.0)
        for v in (field, mosaic):
            v.dims[0].attach_scale(y)
            v.dims[1].attach_scale(x)

    # Read back through h5py: the mosaic is the two halves side by side.
    with h5py.File(OUT, "r") as f:
        assert f["mosaic"].is_virtual
        assert np.array_equal(f["mosaic"][()], np.hstack([west, east]))
        assert np.array_equal(f["field"][()], values(50.0, SHAPE))
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()

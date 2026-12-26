#!/usr/bin/env python3
"""Build ``hdf5_external_storage.h5``, the file behind #2444's external
storage case.

HDF5 can keep a contiguous dataset's values in other files, which its
External Data Files message names. libhdf5 reads them from there. This
reader does not, and must refuse such a dataset rather than read its
layout, contiguous with no address, as storage nothing was written to. The
file holds one beside a dataset that reads:

  * ``y`` and ``x`` — dimension scales, ``float32`` [4] and [6].
  * ``field`` — ``float32`` [4, 6] on ``y`` and ``x``, contiguous, ``50 +
    0.25 * k``. It reads.
  * ``outside`` — ``float32`` [4, 6] on ``y`` and ``x``, its 96 bytes of
    ``0.25 * k`` stored at offset 0 of the external file
    ``hdf5_external_storage.bin``. A read refuses it.

Only the ``.h5`` is kept. The external file is written beside it so h5py can
read the values back, and is then deleted: the reader refuses the dataset
without opening it, and the golden corpus holds data files only.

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

SHAPE = (4, 6)


def values(base: float) -> np.ndarray:
    """``base`` plus 0.25 per element, exact in float32."""
    count = SHAPE[0] * SHAPE[1]
    return (base + 0.25 * np.arange(count, dtype="f4")).reshape(SHAPE)


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        # The external file's name is relative, so it is found beside the
        # file that names it, in the working directory h5py writes from.
        here = os.getcwd()
        os.chdir(tmp)
        try:
            name = OUT.name
            with h5py.File(name, "w", libver="latest") as f:
                y = f.create_dataset("y", data=np.arange(4, dtype="f4"), track_times=False)
                y.make_scale("y")
                x = f.create_dataset("x", data=np.arange(6, dtype="f4") * 10, track_times=False)
                x.make_scale("x")
                field = f.create_dataset("field", data=values(50.0), track_times=False)
                outside = f.create_dataset(
                    "outside",
                    shape=SHAPE,
                    dtype="f4",
                    external=[(EXTERNAL, 0, 96)],
                    track_times=False,
                )
                outside[...] = values(0.0)
                for v in (field, outside):
                    v.dims[0].attach_scale(y)
                    v.dims[1].attach_scale(x)

            # Read back through h5py, with the external file beside it.
            with h5py.File(name, "r") as f:
                assert f["outside"].external == [(EXTERNAL, 0, 96)]
                assert np.array_equal(f["outside"][()], values(0.0))
                assert np.array_equal(f["field"][()], values(50.0))
            assert Path(EXTERNAL).stat().st_size == 96
            OUT.write_bytes(Path(name).read_bytes())
        finally:
            os.chdir(here)
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Build the HDF5 fixture of a dimension scale whose attributes are dense (#2489).

`hdf5_dense_attribute_scale.h5` holds:

  * `x`, four float32 values (10, 20, 30, 40), made a dimension scale, with
    twelve attributes `a00` to `a11`. Past libhdf5's eight compact
    attributes, the latest file format keeps them in dense storage: a
    fractal heap and a version-2 B-tree name index, with the scale's `CLASS`,
    `NAME` and `REFERENCE_LIST`;
  * `t(x)`, four float32 values (1, 2, 3, 4), with `x` attached to its axis,
    so its `DIMENSION_LIST` names `x`.

The test that reads it rewrites the name index's node size past what
Fieldglass holds, so the scale that a `DIMENSION_LIST` names is past one of
the reader's limits rather than damaged.

Run from the repo root, under a memory cap as every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_dense_attribute_scale_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import h5py
import numpy as np

PATH = Path("crates/fieldglass-netcdf/tests/fixtures/hdf5_dense_attribute_scale.h5")


def main() -> int:
    with h5py.File(PATH, "w", libver="latest") as f:
        x = f.create_dataset("x", data=np.array([10, 20, 30, 40], dtype="f4"))
        for i in range(12):
            x.attrs[f"a{i:02}"] = np.int32(i)
        x.make_scale("x")
        t = f.create_dataset("t", data=np.array([1, 2, 3, 4], dtype="f4"))
        t.dims[0].attach_scale(x)
    with h5py.File(PATH, "r") as f:
        assert len(f["x"].attrs) == 12 + 3, dict(f["x"].attrs)
        assert f["t"].dims[0][0].name == "/x"
        print(f"{PATH}: {PATH.stat().st_size} bytes, h5py {h5py.__version__}, "
              f"libhdf5 {h5py.version.hdf5_version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Build ``hdf5_float_offset_attributes.h5``, the fixture behind #2413: every
float32 datatype in the file states bit offset 1, so its offset and precision
(1 + 32) run past the 32-bit element.

The file is written by h5py in the earliest format, then each float32
datatype message body (version 1, IEEE little-endian, sign at 31, exponent
8 bits at 23, mantissa 23 bits at 0, bias 127) has its bit offset set from
0 to 1. Those are:

  * the dataset ``v``, 2 x 2, holding 0, 1, -999 and 3;
  * its attributes ``_FillValue`` = -999 and ``scale_factor`` = 2;
  * the root group's attribute ``offset_global`` = 0.5;
  * the group ``g``'s attribute ``offset_group`` = 1.5.

The sign, exponent and mantissa positions still place every value, and
libhdf5 2.0.0 reads them all as written (it does not check a float's offset
or precision). The script prints h5py's reading of the patched file, which is
the oracle the tests hold Fieldglass to.

Run from the repo root (needs ``h5py``), under a memory cap:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_float_offset_fixture.py
"""
from __future__ import annotations

import io
from pathlib import Path

import h5py
import numpy as np

OUT = Path("crates/fieldglass-netcdf/tests/fixtures/hdf5_float_offset_attributes.h5")
# A version-1 IEEE float32 datatype message body, as h5py writes one.
FLOAT32 = bytes.fromhex("11201f000400000000002000170800177f000000")
BIT_OFFSET = 8


def main() -> None:
    raw = io.BytesIO()
    with h5py.File(raw, "w", libver="earliest", track_order=False) as f:
        v = f.create_dataset(
            "v", data=np.array([[0, 1], [-999, 3]], dtype="<f4"), track_times=False
        )
        v.attrs["_FillValue"] = np.array([-999], dtype="<f4")
        v.attrs["scale_factor"] = np.array([2], dtype="<f4")
        f.attrs["offset_global"] = np.array([0.5], dtype="<f4")
        f.create_group("g").attrs["offset_group"] = np.array([1.5], dtype="<f4")
    data = bytearray(raw.getvalue())
    at = []
    i = data.find(FLOAT32)
    while i >= 0:
        at.append(i)
        i = data.find(FLOAT32, i + 1)
    assert len(at) == 5, f"five float32 datatypes, found {at}"
    for i in at:
        data[i + BIT_OFFSET] = 1
    OUT.write_bytes(bytes(data))
    print(f"wrote {OUT} ({len(data)} bytes), bit offset 1 at {at}")
    with h5py.File(io.BytesIO(bytes(data)), "r") as f:
        v = f["v"]
        print("v", v.dtype, v[...].tolist(), {k: v.attrs[k].tolist() for k in v.attrs})
        print("root", {k: f.attrs[k].tolist() for k in f.attrs})
        print("g", {k: f["g"].attrs[k].tolist() for k in f["g"].attrs})


if __name__ == "__main__":
    main()

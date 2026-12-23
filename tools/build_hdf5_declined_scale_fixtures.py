#!/usr/bin/env python3
"""Build the HDF5 fixtures for dimension scales the reader declines (#2273).

The reader leaves a dataset out when its datatype or dataspace is outside
what it reads, and then reads only that dataset's ``CLASS``, ``NAME`` and
``_Netcdf4Dimid``, to learn whether it is a dimension scale.

* ``hdf5_shared_budget_declined.h5``: earliest file format. ``big_t`` is a
  committed compound type of 500 ``<f8`` members, a datatype message of about
  30 KB. ``a0`` to ``a7`` are variable-length string datasets of length 2,
  which the reader declines for their type, each with 100 attributes
  ``b000`` to ``b099`` of type ``big_t`` on a null dataspace: 24 MB of shared
  datatypes, past one listing's budget for shared messages. ``z`` is a
  ``<f4`` 2 x 3 dataset of zeros with ``units = "m"`` and one attribute
  ``big`` of type ``big_t``. Reading the declined datasets' attributes in
  full would spend the budget and leave ``big`` unread.
* ``hdf5_null_dataspace_scale.h5``: earliest file format. ``y`` is a dimension
  scale on the null dataspace (``h5py.Empty``), ``x`` a scale of
  ``arange(5)``, and ``v`` a ``<f4`` 4 x 5 dataset of ``arange(20)`` with
  ``y`` attached to its first axis and ``x`` to its second. libhdf5 accepts
  the attachment. netCDF-C 4.9.3 crashes opening the file, so it has no
  netCDF oracle; h5py reads it back.
* ``hdf5_sohm_declined.h5``: one SOHM index for attribute messages at a
  minimum size of 1 byte, turned on through ctypes as in
  ``build_hdf5_shared_message_fixtures.py``. ``a0000`` to ``a0399`` are
  variable-length string datasets of length 2, each with the attribute
  ``big``, 7,000 ``<f8`` ones, so the 400 share one 56 KB attribute message
  in the SOHM heap. ``z`` is a ``<f4`` 2 x 3 dataset of zeros with
  ``units = "m"`` and ``zbig``, 7,000 ``<f8`` minus ones, shared too. Read
  for each declined dataset, the shared message would be 22 MB, past one
  listing's budget for shared messages. It rebuilds byte for byte except
  the four timestamps of the superblock extension's object header, which
  libhdf5 writes whatever the property lists say, and that header's checksum.

Run from the repo root (needs ``h5py``), under a memory limit as every HDF5
fixture builder is:

    ( ulimit -v 8000000; python3 tools/build_hdf5_declined_scale_fixtures.py )
"""

from __future__ import annotations

import ctypes
from pathlib import Path

import h5py
import numpy as np
from h5py import h5f, h5p

FIXTURES = Path("crates/fieldglass-netcdf/tests/fixtures")
SHARED_BUDGET = FIXTURES / "hdf5_shared_budget_declined.h5"
NULL_SCALE = FIXTURES / "hdf5_null_dataspace_scale.h5"
SOHM_DECLINED = FIXTURES / "hdf5_sohm_declined.h5"
BIG_T = np.dtype([(f"member_{i:04d}", "<f8") for i in range(500)])


def write_shared_budget(path: Path) -> None:
    with h5py.File(path, "w", libver="earliest") as f:
        f["big_t"] = BIG_T
        for i in range(8):
            d = f.create_dataset(f"a{i}", shape=(2,), dtype=h5py.string_dtype())
            for k in range(100):
                d.attrs.create(f"b{k:03d}", data=h5py.Empty(BIG_T), dtype=f["big_t"])
        z = f.create_dataset("z", data=np.zeros((2, 3), dtype="<f4"))
        z.attrs["units"] = "m"
        z.attrs.create("big", data=h5py.Empty(BIG_T), dtype=f["big_t"])


def check_shared_budget(path: Path) -> None:
    with h5py.File(path, "r") as f:
        for i in range(8):
            assert len(f[f"a{i}"].attrs) == 100
        z = f["z"]
        assert z.attrs["units"] == "m"
        assert z.attrs.get_id("big").get_type().committed()


def write_null_scale(path: Path) -> None:
    with h5py.File(path, "w", libver="earliest") as f:
        y = f.create_dataset("y", data=h5py.Empty("<f8"))
        y.make_scale("y")
        x = f.create_dataset("x", data=np.arange(5, dtype="<f8"))
        x.make_scale("x")
        v = f.create_dataset("v", data=np.arange(20, dtype="<f4").reshape(4, 5))
        v.dims[0].attach_scale(y)
        v.dims[1].attach_scale(x)


def check_null_scale(path: Path) -> None:
    with h5py.File(path, "r") as f:
        assert f["y"].is_scale and f["x"].is_scale
        assert f["y"].shape is None
        v = f["v"]
        assert [d[0].name for d in v.dims] == ["/y", "/x"]
        assert v[()].tolist() == np.arange(20).reshape(4, 5).tolist()


def hdf5_library() -> ctypes.CDLL:
    """The libhdf5 h5py itself loaded, so a property list it made is one this
    library knows."""
    with open("/proc/self/maps", encoding="utf-8") as maps:
        paths = {line.split()[-1] for line in maps if "/libhdf5" in line}
    paths = {p for p in paths if "libhdf5_hl" not in p and ".so" in p}
    assert len(paths) == 1, paths
    return ctypes.CDLL(paths.pop())


def write_sohm_declined(path: Path) -> None:
    lib = hdf5_library()
    fcpl = h5p.create(h5p.FILE_CREATE)
    hid = ctypes.c_int64(fcpl.id)
    assert lib.H5Pset_shared_mesg_nindexes(hid, ctypes.c_uint(1)) >= 0
    # The root group's header without timestamps, as the datasets' below.
    assert lib.H5Pset_obj_track_times(hid, ctypes.c_uint(0)) >= 0
    # H5O_SHMESG_ATTR_FLAG, `1 << 0x0C` in libhdf5's public header.
    attribute = ctypes.c_uint(1 << 0x0C)
    assert lib.H5Pset_shared_mesg_index(hid, ctypes.c_uint(0), attribute, ctypes.c_uint(1)) >= 0
    fid = h5f.create(str(path).encode(), h5f.ACC_TRUNC, fcpl=fcpl)
    with h5py.File(fid) as f:
        for i in range(400):
            # No object header timestamps, so the file rebuilds byte for byte.
            d = f.create_dataset(
                f"a{i:04d}", shape=(2,), dtype=h5py.string_dtype(), track_times=False
            )
            d.attrs["big"] = np.full(7000, 1.0)
        z = f.create_dataset("z", data=np.zeros((2, 3), dtype="<f4"), track_times=False)
        z.attrs["units"] = "m"
        z.attrs["zbig"] = np.full(7000, -1.0)


def check_sohm_declined(path: Path) -> None:
    with h5py.File(path, "r") as f:
        assert f["a0399"].attrs["big"].tolist() == [1.0] * 7000
        assert f["z"].attrs["units"] == "m"
        assert f["z"].attrs["zbig"].tolist() == [-1.0] * 7000


def main() -> None:
    write_shared_budget(SHARED_BUDGET)
    check_shared_budget(SHARED_BUDGET)
    write_null_scale(NULL_SCALE)
    check_null_scale(NULL_SCALE)
    write_sohm_declined(SOHM_DECLINED)
    check_sohm_declined(SOHM_DECLINED)
    for path in (SHARED_BUDGET, NULL_SCALE, SOHM_DECLINED):
        print(f"wrote {path} ({path.stat().st_size} bytes)")


if __name__ == "__main__":
    main()

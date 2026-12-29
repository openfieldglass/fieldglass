#!/usr/bin/env python3
"""Build the HDF5 fixtures whose mask attributes sit in every storage an
attribute can have (#2615).

A value decode looks up by name the attributes its mask reads: `_FillValue`,
`missing_value`, `_Unsigned`, `valid_range`, `valid_min` and `valid_max`.
These files hold each of them in the object header (compact), in dense
storage (a fractal heap with a name index), and in the file's shared message
heap, in both of those places. Each dataset's mask is fixed by its
attributes alone, so a lookup that misses one in any storage changes the
mask.

`hdf5_mask_attributes.h5` (`libver="latest"`) and
`hdf5_mask_attributes_shared.h5`, the same datasets in a file whose creation
property list has one shared message index, for attribute messages at a
minimum size of 1 byte, set through ctypes as for `hdf5_sohm.h5`, so every
attribute message is in the shared message heap.

Each set of attributes is written twice: on `<set>_compact`, alone, and on
`<set>_dense`, after ten `int32` attributes `a00`..`a09`, which puts them all
in dense storage (libhdf5 keeps eight compact).

  * `fill`: `<i2` [-999, 1, 5, -32767, -1, 7], `_FillValue = -999` and
    `missing_value = 5` (`<i2`).
  * `unsigned`: the same values, `_Unsigned = "true"` (fixed-length text, as
    netCDF-C writes it) and `missing_value = 65535` (`<u2`).
  * `range`: `|i1` [-1, 1, 2, -127, 3], `valid_range = [0, 255]` and
    `_FillValue = 255` (`<i2`).
  * `minmax`: the same values, `valid_min = 0`, `valid_max = 255` and
    `_FillValue = 255` (`<i2`).
  * `none`: the `fill` values, with only `units = "1"` (compact) or the ten
    `int32` attributes (dense).
  * `committed`: the `fill` values and attributes, both of the committed
    type `short_t` (`<i2`), so each attribute's datatype is a shared message.

h5py reads each attribute back from each dataset. The printed lines are what
NOTICE.md records.

Run from the repo root, under a memory cap as every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_mask_attribute_fixtures.py
"""
from __future__ import annotations

import ctypes
import sys
from pathlib import Path

import h5py
import numpy as np
from h5py import h5f, h5p

FIXTURES = Path("crates/fieldglass-netcdf/tests/fixtures")
PLAIN = FIXTURES / "hdf5_mask_attributes.h5"
SHARED = FIXTURES / "hdf5_mask_attributes_shared.h5"
# H5O_SHMESG_ATTR_FLAG: the attribute message, type 0x000C.
SHMESG_ATTR = 1 << 0x0C

SHORTS = np.array([-999, 1, 5, -32767, -1, 7], dtype="<i2")
BYTES = np.array([-1, 1, 2, -127, 3], dtype="|i1")


def hdf5_library() -> ctypes.CDLL:
    """The libhdf5 h5py itself loaded, so a property list it made is one this
    library knows."""
    with open("/proc/self/maps", encoding="utf-8") as maps:
        paths = {line.split()[-1] for line in maps if "/libhdf5" in line}
    paths = {p for p in paths if "libhdf5_hl" not in p and ".so" in p}
    assert len(paths) == 1, paths
    return ctypes.CDLL(paths.pop())


def commit_untimed(f: h5py.File, name: str, dtype: np.dtype) -> None:
    """Commit `dtype` as `name` with its object times off, so its header
    holds no times to differ on a rebuild. h5py's `TypeID.commit` takes no
    datatype creation property list, and `f[name] = dtype` records times, so
    the list is made and the type committed through the libhdf5 h5py
    loaded."""
    lib = hdf5_library()
    lib.H5Pcreate.restype = ctypes.c_int64
    lib.H5Pcreate.argtypes = [ctypes.c_int64]
    lib.H5Pset_obj_track_times.argtypes = [ctypes.c_int64, ctypes.c_bool]
    lib.H5Tcommit2.argtypes = [ctypes.c_int64, ctypes.c_char_p, ctypes.c_int64,
                               ctypes.c_int64, ctypes.c_int64, ctypes.c_int64]
    lib.H5Pclose.argtypes = [ctypes.c_int64]
    tcpl_class = ctypes.c_int64.in_dll(lib, "H5P_CLS_DATATYPE_CREATE_ID_g").value
    tcpl = lib.H5Pcreate(tcpl_class)
    assert tcpl >= 0, tcpl
    assert lib.H5Pset_obj_track_times(tcpl, False) >= 0
    tid = h5py.h5t.py_create(dtype).copy()
    # H5P_DEFAULT is 0 for the link creation and access lists.
    assert lib.H5Tcommit2(f.id.id, name.encode(), tid.id, 0, tcpl, 0) >= 0
    assert lib.H5Pclose(tcpl) >= 0


def sets(f: h5py.File):
    """Each set's name, values and attributes, as (name, value, dtype)."""
    if "short_t" not in f:
        commit_untimed(f, "short_t", np.dtype("<i2"))
    short_t = f["short_t"]
    i2 = np.dtype("<i2")
    return [
        ("fill", SHORTS, [("_FillValue", -999, i2), ("missing_value", 5, i2)]),
        (
            "unsigned",
            SHORTS,
            [
                ("_Unsigned", np.bytes_(b"true"), None),
                ("missing_value", 65535, np.dtype("<u2")),
            ],
        ),
        (
            "range",
            BYTES,
            [("valid_range", np.array([0, 255], dtype=i2), None), ("_FillValue", 255, i2)],
        ),
        (
            "minmax",
            BYTES,
            [("valid_min", 0, i2), ("valid_max", 255, i2), ("_FillValue", 255, i2)],
        ),
        ("none", SHORTS, []),
        (
            "committed",
            SHORTS,
            [("_FillValue", -999, short_t), ("missing_value", 5, short_t)],
        ),
    ]


def write(f: h5py.File) -> None:
    for name, values, attrs in sets(f):
        for storage in ("compact", "dense"):
            d = f.create_dataset(f"{name}_{storage}", data=values, track_times=False)
            if storage == "dense":
                for k in range(10):
                    d.attrs.create(f"a{k:02}", k, dtype="<i4")
            elif not attrs:
                d.attrs["units"] = np.bytes_(b"1")
            for key, value, dtype in attrs:
                if dtype is None:
                    d.attrs[key] = value
                else:
                    d.attrs.create(key, value, dtype=dtype)


def build(path: Path, shared: bool) -> None:
    fcpl = h5p.create(h5p.FILE_CREATE)
    # No times in the root group's header either.
    fcpl.set_obj_track_times(False)
    if shared:
        lib = hdf5_library()
        hid = ctypes.c_int64(fcpl.id)
        assert lib.H5Pset_shared_mesg_nindexes(hid, ctypes.c_uint(1)) >= 0
        assert lib.H5Pset_shared_mesg_index(
            hid, ctypes.c_uint(0), ctypes.c_uint(SHMESG_ATTR), ctypes.c_uint(1)
        ) >= 0
    fapl = h5p.create(h5p.FILE_ACCESS)
    fapl.set_libver_bounds(h5f.LIBVER_LATEST, h5f.LIBVER_LATEST)
    fid = h5f.create(str(path).encode(), h5f.ACC_TRUNC, fcpl=fcpl, fapl=fapl)
    with h5py.File(fid) as f:
        write(f)


def check(path: Path) -> None:
    with h5py.File(path, "r") as f:
        for name, values, attrs in sets_read(f):
            for storage in ("compact", "dense"):
                d = f[f"{name}_{storage}"]
                assert np.array_equal(d[...], values), d.name
                compact, _ = d.id.get_create_plist().get_attr_phase_change()
                count = h5py.h5o.get_info(d.id).num_attrs
                assert (count > compact) == (storage == "dense"), (d.name, count)
                for key, value in attrs:
                    got = d.attrs[key]
                    assert np.array_equal(np.asarray(got), np.asarray(value)), (d.name, key, got)
                print(f"{path.name}: h5py reads {d.name[1:]}, {count} attributes")


def sets_read(f: h5py.File):
    i2 = [("_FillValue", -999), ("missing_value", 5)]
    return [
        ("fill", SHORTS, i2),
        ("unsigned", SHORTS, [("_Unsigned", b"true"), ("missing_value", 65535)]),
        ("range", BYTES, [("valid_range", [0, 255]), ("_FillValue", 255)]),
        ("minmax", BYTES, [("valid_min", 0), ("valid_max", 255), ("_FillValue", 255)]),
        ("none", SHORTS, []),
        ("committed", SHORTS, i2),
    ]


def main() -> int:
    if not FIXTURES.is_dir():
        print("run from the repo root", file=sys.stderr)
        return 1
    build(PLAIN, shared=False)
    build(SHARED, shared=True)
    for path in (PLAIN, SHARED):
        check(path)
        print(f"{path}: {path.stat().st_size} bytes")
    print(f"h5py {h5py.__version__}, libhdf5 {h5py.version.hdf5_version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

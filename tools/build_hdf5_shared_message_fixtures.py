#!/usr/bin/env python3
"""Build the shared-message HDF5 fixtures (#2290).

An HDF5 header message may be *shared*: its body is then a Shared Message
record that says where the real message is, either in another object's header
(a committed message, such as a named datatype) or in the file's shared object
header message (SOHM) heap. The reader once decoded the record as the message
itself, so a dataset with a committed datatype failed the whole file.

* ``hdf5_committed_datatype.h5``: earliest file format. The root holds the
  committed datatype ``mytype`` (``<f4``) and the dataset ``committed`` of that
  type, ``plain`` (``<i2``) beside it, the root attribute ``committed_attr`` of
  the committed type, and on ``committed`` the attributes ``scale`` (committed
  type) and ``units`` (a plain string). libhdf5 writes an attribute with a
  shared datatype as attribute message version 2, with flag bit 0 set.
  ``pair_t`` is a committed compound type and ``pairs`` a dataset of it, which
  the reader leaves out for its compound type, read through the record.
* ``hdf5_committed_datatype_v1.h5``: the earliest file with the record of
  ``committed``'s datatype rewritten as a version-1 Shared Message record,
  which libhdf5 1.4.5 to 1.6.2 wrote and no current libhdf5 does: version,
  type, six reserved bytes, a link name offset of "Size of Lengths" bytes and
  then the address (specification 4.0, IV.A.2). The record is 24 bytes
  where version 2's is 16 with padding, so it takes the room of the fill
  value message after it, whose 8-byte remainder becomes a null message.
  h5py reads ``committed`` through it, as it reads every other object.
* ``hdf5_committed_datatype_latest.h5``: the same with ``libver="latest"``
  (version-2 object headers, attribute message version 3), and ten more
  attributes ``a0`` to ``a9`` of the committed type on ``committed``, which
  move its attributes into dense storage.
* ``hdf5_shared_budget.h5``: earliest file format. ``big_t`` is a committed
  compound type of 500 ``<f8`` members, whose datatype message is about
  30 KB, and ``d0`` to ``d7`` are ``<f4`` datasets of ``arange(3)``, each
  with 100 attributes ``a000`` to ``a099`` of type ``big_t`` and a null
  dataspace. Each attribute's record names the one message, so the 70 KB
  file has 24 MB of attribute datatypes to read through, more than one
  listing's budget for shared messages.
* ``hdf5_sohm.h5``: a file whose creation property list turns on one SOHM
  index for every shareable message type (dataspace, datatype, fill value,
  filter pipeline, attribute) at a minimum size of 1 byte. h5py has no API for
  that, so the two property-list calls are made through ctypes into the
  libhdf5 h5py loaded. ``v0``, ``v1`` and ``v2`` are three ``<f4`` 2 x 3
  datasets, gzip-compressed and chunked, holding ``arange(6) + i``; each has
  the attributes ``units = "m"`` and ``triple = [0, 1, 2]`` and ten
  attributes ``a0`` to ``a9`` holding ``float64(k)``, so its attributes are
  dense. The root has ``title = "t"`` and ``triple``.
  ``lzf0`` and ``lzf1`` are two 8 x 128 datasets of zeros compressed with
  LZF, which the reader does not decode, so their shared filter pipeline
  names them undecodable. ``fill0`` and ``fill1`` are ``<f4`` 2 x 3 datasets
  with the fill value -9 whose first row alone is written, so the second
  reads as the fill value they share.
  The messages two or more objects carry are stored once, in the SOHM heap.

Run from the repo root (needs ``h5py``), under a memory limit as every HDF5
fixture builder is:

    ( ulimit -v 8000000; python3 tools/build_hdf5_shared_message_fixtures.py )
"""

from __future__ import annotations

import ctypes
from pathlib import Path

import h5py
import numpy as np
from h5py import h5f, h5p

FIXTURES = Path("crates/fieldglass-netcdf/tests/fixtures")
COMMITTED = FIXTURES / "hdf5_committed_datatype.h5"
COMMITTED_LATEST = FIXTURES / "hdf5_committed_datatype_latest.h5"
COMMITTED_V1 = FIXTURES / "hdf5_committed_datatype_v1.h5"
SOHM = FIXTURES / "hdf5_sohm.h5"
SHARED_BUDGET = FIXTURES / "hdf5_shared_budget.h5"
BIG_T = np.dtype([(f"member_{i:04d}", "<f8") for i in range(500)])

# H5O_SHMESG_ALL_FLAG: dataspace, datatype, fill value, pipeline and
# attribute, each `1 << message type` as libhdf5's public header defines it.
SHMESG_ALL = (1 << 0x01) | (1 << 0x03) | (1 << 0x05) | (1 << 0x0B) | (1 << 0x0C)


def write_committed(path: Path, libver: str, dense: bool) -> None:
    with h5py.File(path, "w", libver=libver) as f:
        f["mytype"] = np.dtype("<f4")
        mytype = f["mytype"]
        d = f.create_dataset(
            "committed", data=np.arange(6, dtype="<f4").reshape(2, 3), dtype=mytype
        )
        f.create_dataset("plain", data=np.arange(4, dtype="<i2"))
        f["pair_t"] = np.dtype([("a", "<f4"), ("b", "<i4")])
        f.create_dataset("pairs", shape=(2,), dtype=f["pair_t"])
        f.attrs.create("committed_attr", 1.5, dtype=mytype)
        d.attrs.create("scale", 2.5, dtype=mytype)
        d.attrs["units"] = "m"
        if dense:
            for k in range(10):
                d.attrs.create(f"a{k}", float(k), dtype=mytype)


def check_committed(path: Path, dense: bool) -> None:
    with h5py.File(path, "r") as f:
        d = f["committed"]
        assert d.id.get_type().committed()
        assert d[()].tolist() == [[0, 1, 2], [3, 4, 5]]
        assert f["plain"][()].tolist() == [0, 1, 2, 3]
        assert f["pairs"].id.get_type().committed()
        assert f.attrs["committed_attr"] == np.float32(1.5)
        assert d.attrs["scale"] == np.float32(2.5)
        assert d.attrs["units"] == "m"
        if dense:
            assert [d.attrs[f"a{k}"] for k in range(10)] == list(range(10))


def write_v1_record(source: Path, path: Path) -> None:
    """Rewrite ``committed``'s datatype record in ``source`` as version 1."""
    data = bytearray(source.read_bytes())
    name = b"committed_attr\0"
    # The root attribute's record names ``mytype`` as ``committed``'s does.
    at = data.index(name) + len(name)
    record = bytes(data[at : at + 10])
    assert record[:2] == bytes([2, 2]), record.hex()
    address = record[2:10]
    # Datatype message, 16 bytes, constant and shared, then the fill value
    # message of 8 bytes after it.
    old_head = bytes([3, 0, 16, 0, 3, 0, 0, 0]) + record + bytes(6)
    start = data.index(old_head)
    assert data.count(old_head) == 1
    fill = start + len(old_head)
    assert data[fill : fill + 4] == bytes([5, 0, 8, 0]), data[fill : fill + 8].hex()
    end = fill + 16
    new = (
        bytes([3, 0, 24, 0, 3, 0, 0, 0])
        + bytes([1, 0])
        + bytes(6)
        + bytes(8)  # link name offset, unused
        + address
        + bytes([0, 0, 0, 0, 0, 0, 0, 0])  # null message, no body
    )
    assert len(new) == end - start
    data[start:end] = new
    path.write_bytes(bytes(data))


def check_v1(path: Path) -> None:
    with h5py.File(path, "r") as f:
        d = f["committed"]
        assert d.id.get_type().committed()
        assert d[()].tolist() == [[0, 1, 2], [3, 4, 5]]
        assert d.attrs["scale"] == np.float32(2.5)
        assert f["plain"][()].tolist() == [0, 1, 2, 3]


def write_shared_budget(path: Path) -> None:
    with h5py.File(path, "w", libver="earliest") as f:
        f["big_t"] = BIG_T
        for i in range(8):
            d = f.create_dataset(f"d{i}", data=np.arange(3, dtype="<f4"))
            for k in range(100):
                d.attrs.create(f"a{k:03d}", data=h5py.Empty(BIG_T), dtype=f["big_t"])


def check_shared_budget(path: Path) -> None:
    with h5py.File(path, "r") as f:
        for i in range(8):
            d = f[f"d{i}"]
            assert d[()].tolist() == [0, 1, 2]
            assert len(d.attrs) == 100
            assert d.attrs.get_id("a099").get_type().committed()
            assert isinstance(d.attrs["a099"], h5py.Empty)


def hdf5_library() -> ctypes.CDLL:
    """The libhdf5 h5py itself loaded, so a property list it made is one this
    library knows."""
    with open("/proc/self/maps", encoding="utf-8") as maps:
        paths = {line.split()[-1] for line in maps if "/libhdf5" in line}
    paths = {p for p in paths if "libhdf5_hl" not in p and ".so" in p}
    assert len(paths) == 1, paths
    return ctypes.CDLL(paths.pop())


def write_sohm(path: Path) -> None:
    lib = hdf5_library()
    fcpl = h5p.create(h5p.FILE_CREATE)
    hid = ctypes.c_int64(fcpl.id)
    assert lib.H5Pset_shared_mesg_nindexes(hid, ctypes.c_uint(1)) >= 0
    assert (
        lib.H5Pset_shared_mesg_index(
            hid, ctypes.c_uint(0), ctypes.c_uint(SHMESG_ALL), ctypes.c_uint(1)
        )
        >= 0
    )
    fid = h5f.create(str(path).encode(), h5f.ACC_TRUNC, fcpl=fcpl)
    with h5py.File(fid) as f:
        for i in range(3):
            d = f.create_dataset(
                f"v{i}",
                data=np.arange(6, dtype="<f4").reshape(2, 3) + i,
                chunks=(1, 3),
                compression="gzip",
            )
            d.attrs["units"] = "m"
            d.attrs["triple"] = np.arange(3, dtype="<f8")
            for k in range(10):
                d.attrs[f"a{k}"] = np.float64(k)
        for i in range(2):
            # Zeros, so LZF shrinks the chunk and is not skipped on it.
            f.create_dataset(
                f"lzf{i}",
                data=np.zeros((8, 128), dtype="<f4"),
                chunks=(8, 128),
                compression="lzf",
            )
        for i in range(2):
            # Only the first row is written, so the second reads as the
            # shared fill value.
            d = f.create_dataset(
                f"fill{i}", shape=(2, 3), dtype="<f4", chunks=(1, 3), fillvalue=-9.0
            )
            d[0] = np.arange(3, dtype="<f4")
        f.attrs["title"] = "t"
        f.attrs["triple"] = np.arange(3, dtype="<f8")


def check_sohm(path: Path) -> None:
    with h5py.File(path, "r") as f:
        for i in range(3):
            d = f[f"v{i}"]
            assert (d[()] == np.arange(6).reshape(2, 3) + i).all()
            assert d.attrs["units"] == "m"
            assert d.attrs["triple"].tolist() == [0, 1, 2]
            assert [d.attrs[f"a{k}"] for k in range(10)] == list(range(10))
        assert f.attrs["title"] == "t"
        assert f.attrs["triple"].tolist() == [0, 1, 2]
        assert not f["lzf1"][()].any()
        assert f["fill1"][()].tolist() == [[0, 1, 2], [-9, -9, -9]]


def main() -> None:
    write_committed(COMMITTED, "earliest", dense=False)
    check_committed(COMMITTED, dense=False)
    write_v1_record(COMMITTED, COMMITTED_V1)
    check_v1(COMMITTED_V1)
    write_committed(COMMITTED_LATEST, "latest", dense=True)
    check_committed(COMMITTED_LATEST, dense=True)
    write_sohm(SOHM)
    check_sohm(SOHM)
    write_shared_budget(SHARED_BUDGET)
    check_shared_budget(SHARED_BUDGET)
    for path in (COMMITTED, COMMITTED_V1, COMMITTED_LATEST, SOHM, SHARED_BUDGET):
        print(f"wrote {path} ({path.stat().st_size} bytes)")


if __name__ == "__main__":
    main()

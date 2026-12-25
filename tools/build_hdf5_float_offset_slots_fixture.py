#!/usr/bin/env python3
"""Build ``hdf5_float_offset_slots.h5``, the fixture behind #2488: several
objects whose float32 datatypes each state bit offset 1, so each gives its
own ``hdf5.datatype.float-bits`` findings, and any one of them can be made
unreadable by setting its header's version byte to 9.

The file is written by h5py in the earliest format (version-1 object headers),
then each float32 datatype message body has its bit offset set from 0 to 1,
as ``tools/build_hdf5_float_offset_fixture.py`` does. In the whole-file
depth-first, name-sorted order the reader lists objects in, they are:

  * the dataset ``a``, 2 values, no attributes (1 float32);
  * the named datatype ``a_type``, a 32-bit integer, which is no dataset and
    takes no slot in the dataset list;
  * the group ``b``, with the attribute ``in_b`` (1 float32);
  * the dataset ``/b/e``, 2 values, no attributes (1 float32);
  * the dataset ``c``, 2 values, with the attribute ``scale_factor`` (2);
  * the dataset ``d``, 2 values, with the attributes ``add_offset`` and
    ``scale_factor`` (3).

The script prints each object's header address, which the test patches, and
the address of group ``b``'s B-tree, whose signature the test damages so that
``b``'s header reads and its links do not. It prints h5py's reading of the
file and of each patched copy, the oracle the tests hold Fieldglass to.

Run from the repo root (needs ``h5py``), under a memory cap:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_float_offset_slots_fixture.py
"""
from __future__ import annotations

import io
import struct
from pathlib import Path

import h5py
import numpy as np

OUT = Path("crates/fieldglass-netcdf/tests/fixtures/hdf5_float_offset_slots.h5")
# A version-1 IEEE float32 datatype message body, as h5py writes one.
FLOAT32 = bytes.fromhex("11201f000400000000002000170800177f000000")
BIT_OFFSET = 8
OBJECTS = ["a", "a_type", "b", "b/e", "c", "d"]


def build() -> bytes:
    raw = io.BytesIO()
    with h5py.File(raw, "w", libver="earliest", track_order=False) as f:
        f.create_dataset("a", data=np.array([1, 2], dtype="<f4"), track_times=False)
        f["a_type"] = np.dtype("<i4")
        b = f.create_group("b")
        b.attrs["in_b"] = np.array([0.5], dtype="<f4")
        b.create_dataset("e", data=np.array([3, 4], dtype="<f4"), track_times=False)
        c = f.create_dataset("c", data=np.array([5, 6], dtype="<f4"), track_times=False)
        c.attrs["scale_factor"] = np.array([2], dtype="<f4")
        d = f.create_dataset("d", data=np.array([7, 8], dtype="<f4"), track_times=False)
        d.attrs["add_offset"] = np.array([1], dtype="<f4")
        d.attrs["scale_factor"] = np.array([4], dtype="<f4")
    data = bytearray(raw.getvalue())
    at = []
    i = data.find(FLOAT32)
    while i >= 0:
        at.append(i)
        i = data.find(FLOAT32, i + 1)
    assert len(at) == 8, f"eight float32 datatypes, found {at}"
    for i in at:
        data[i + BIT_OFFSET] = 1
    print(f"bit offset 1 at {at}")
    return bytes(data)


def symbol_table_btree(data: bytes, header: int) -> int:
    """The B-tree address in the Symbol Table message of the version-1 group
    header at ``header``, following continuation messages."""

    def walk(at: int, end: int) -> int | None:
        while at < end:
            kind, size = struct.unpack_from("<HH", data, at)
            body = at + 8
            if kind == 0x10:  # continuation
                offset, length = struct.unpack_from("<QQ", data, body)
                found = walk(offset, offset + length)
                if found is not None:
                    return found
            if kind == 0x11:  # symbol table
                return struct.unpack_from("<Q", data, body)[0]
            at = body + size
        return None

    assert data[header] == 1, "a version-1 header"
    size = struct.unpack_from("<I", data, header + 8)[0]
    found = walk(header + 16, header + 16 + size)
    assert found is not None, "a symbol table"
    return found


def describe(data: bytes) -> None:
    with h5py.File(io.BytesIO(data), "r") as f:
        for name in OBJECTS:
            try:
                obj = f[name]
                attrs = {k: obj.attrs[k].tolist() for k in obj.attrs}
                if isinstance(obj, h5py.Dataset):
                    values = obj[...].tolist()
                elif isinstance(obj, h5py.Datatype):
                    values = f"datatype {obj.dtype}"
                else:
                    values = "group"
                print(f"  {name}: {values} {attrs}")
            except Exception as e:  # noqa: BLE001 - the oracle's refusal is the answer
                print(f"  {name}: refused: {e}")


def main() -> None:
    data = build()
    OUT.write_bytes(data)
    print(f"wrote {OUT} ({len(data)} bytes)")
    with h5py.File(io.BytesIO(data), "r") as f:
        addresses = {name: h5py.h5o.get_info(f[name].id).addr for name in OBJECTS}
    print("headers", addresses)
    describe(data)
    for name, addr in addresses.items():
        assert data[addr] == 1, f"{name}'s header at {addr} is version 1"
        patched = bytearray(data)
        patched[addr] = 9
        print(f"{name}'s header version set to 9 (byte {addr}):")
        describe(bytes(patched))
    btree = symbol_table_btree(data, addresses["b"])
    assert data[btree : btree + 4] == b"TREE", f"b's B-tree at {btree}"
    patched = bytearray(data)
    patched[btree] = ord("X")
    print(f"b's links damaged: its B-tree signature set to XREE (byte {btree}):")
    describe(bytes(patched))


if __name__ == "__main__":
    main()

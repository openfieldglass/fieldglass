#!/usr/bin/env python3
"""Build the HDF5 fixtures whose B-tree nodes, heap blocks or chunk-index
blocks are damaged under a stale checksum (#2518).

HDF5 file format 3 ends each of these blocks in a lookup3 checksum. Each
fixture is written by h5py with `libver="latest"`, then one field of one
block per damaged object is changed and the block's checksum is left as it
was. Every other object in the file is untouched, so each file carries its
own control.

`hdf5_damaged_btree_v2_nodes.h5`, three datasets of four int32 values whose
attributes are dense (past libhdf5's eight compact ones), each with its own
attribute-name B-tree (type 8, 17-byte records, 512-byte nodes):

  * `leaf`, 20 attributes `a00`..`a19` = 1000 + i: one leaf node (`BTLF`).
    One byte of the first record's name hash is changed.
  * `internal`, 80 attributes `b00`..`b79` = 2000 + i: a root internal node
    (`BTIN`) over leaves. One byte of its first record's name hash is changed.
  * `control`, 21 attributes `c00`..`c20` = 3000 + i, undamaged.

`hdf5_damaged_heap_blocks.h5`, three datasets the same way, each with its own
fractal heap, whose direct blocks are checksummed (flags bit 1):

  * `direct`, 10 attributes `a00`..`a09` = 1000 + i, in one root direct
    block (`FHDB`). `a05`'s value is changed from 1005 to 7777.
  * `indirect`, 60 attributes `b00`..`b59` = 2000 + i, in direct blocks under
    a root indirect block (`FHIB`). Its second entry is changed to its first
    block's address.
  * `control`, 11 attributes `c00`..`c10` = 3000 + i, undamaged.

`hdf5_damaged_shared_heap_block.h5` (#2546), twelve datasets `s00`..`s11`
of four int32 values, each with one attribute `note`, 40 int32 values
1000 * i + k. The file's creation property list has one shared message
index, for attribute messages at a minimum size of 1 byte, set through
ctypes as for `hdf5_sohm.h5`, so every `note` is in the shared message
heap, whose direct blocks are checksummed. One value of `s05`'s `note` is
changed. libhdf5 checks a direct block when it first loads it for an
object, so h5py refuses the `note` of every dataset whose message is in
that block and reads the rest.

`hdf5_damaged_chunk_arrays.h5`, int32 datasets with one value per chunk:

  * `fa_header`, (2, 4) with chunks (1, 4), values 100..107, indexed by a
    Fixed Array. Its header's (`FAHD`) page bits change from 10 to 11.
  * `fa_data`, the same shape, values 0..7. In its data block (`FADB`),
    chunk 1's address is made chunk 0's.
  * `ea_header`, `ea_index`, `ea_data`, (10,) of chunks (1,) and unlimited,
    values 200 + i, 300 + i and 400 + i, indexed by an Extensible Array. The
    header (`EAHD`) has its "max index set" statistic changed from 10 to 11;
    the index block (`EAIB`) has element 1 made element 0's address; the
    first data block (`EADB`), holding chunks 4 to 19 of which 6 are written,
    has its element 1 made element 0's.
  * `ea_secondary`, (400,) the same way, values 500 + i. Chunks 244 on are in
    data blocks a secondary block (`EASB`) names; its first two data-block
    addresses are swapped.
  * `fa_control` (2, 4), values 600..607, and `ea_control` (400,), values
    700 + i, undamaged.

Each damaged object is then read with h5py, which refuses every one, and
each control is read back whole. The printed lines are what NOTICE.md
records.

Run from the repo root, under a memory cap as every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_damaged_block_checksum_fixtures.py
"""
from __future__ import annotations

import ctypes
import struct
import sys
from pathlib import Path

import h5py
import numpy as np
from h5py import h5f, h5p

FIXTURES = Path("crates/fieldglass-netcdf/tests/fixtures")
BTREE = FIXTURES / "hdf5_damaged_btree_v2_nodes.h5"
HEAP = FIXTURES / "hdf5_damaged_heap_blocks.h5"
ARRAYS = FIXTURES / "hdf5_damaged_chunk_arrays.h5"
SHARED = FIXTURES / "hdf5_damaged_shared_heap_block.h5"
# H5O_SHMESG_ATTR_FLAG: the attribute message, type 0x000C.
SHMESG_ATTR = 1 << 0x0C
MASK = 0xFFFFFFFF
UNDEFINED = 0xFFFFFFFFFFFFFFFF


def _rot(x: int, k: int) -> int:
    return ((x << k) | (x >> (32 - k))) & MASK


def lookup3(data: bytes) -> int:
    """Bob Jenkins' lookup3 `hashlittle`, the checksum HDF5 writes."""
    length = len(data)
    a = b = c = (0xDEADBEEF + length) & MASK
    i = 0

    def mix(a: int, b: int, c: int) -> tuple[int, int, int]:
        a = (a - c) & MASK; a ^= _rot(c, 4); c = (c + b) & MASK
        b = (b - a) & MASK; b ^= _rot(a, 6); a = (a + c) & MASK
        c = (c - b) & MASK; c ^= _rot(b, 8); b = (b + a) & MASK
        a = (a - c) & MASK; a ^= _rot(c, 16); c = (c + b) & MASK
        b = (b - a) & MASK; b ^= _rot(a, 19); a = (a + c) & MASK
        c = (c - b) & MASK; c ^= _rot(b, 4); b = (b + a) & MASK
        return a, b, c

    def final(a: int, b: int, c: int) -> tuple[int, int, int]:
        c ^= b; c = (c - _rot(b, 14)) & MASK
        a ^= c; a = (a - _rot(c, 11)) & MASK
        b ^= a; b = (b - _rot(a, 25)) & MASK
        c ^= b; c = (c - _rot(b, 16)) & MASK
        a ^= c; a = (a - _rot(c, 4)) & MASK
        b ^= a; b = (b - _rot(a, 14)) & MASK
        c ^= b; c = (c - _rot(b, 24)) & MASK
        return a, b, c

    while length > 12:
        a = (a + int.from_bytes(data[i:i + 4], "little")) & MASK
        b = (b + int.from_bytes(data[i + 4:i + 8], "little")) & MASK
        c = (c + int.from_bytes(data[i + 8:i + 12], "little")) & MASK
        a, b, c = mix(a, b, c)
        length -= 12
        i += 12
    if length == 0:
        return c
    tail = data[i:i + length] + bytes(12 - length)
    a = (a + int.from_bytes(tail[0:4], "little")) & MASK
    b = (b + int.from_bytes(tail[4:8], "little")) & MASK
    c = (c + int.from_bytes(tail[8:12], "little")) & MASK
    a, b, c = final(a, b, c)
    return c


def u(raw: bytes, at: int, width: int) -> int:
    return int.from_bytes(raw[at:at + width], "little")


def find_all(raw: bytes, sig: bytes) -> list[int]:
    out, at = [], raw.find(sig)
    while at != -1:
        out.append(at)
        at = raw.find(sig, at + 1)
    return out


def checksum_ok(raw: bytes, start: int, end: int) -> bool:
    return lookup3(raw[start:end]) == u(raw, end, 4)


def change(raw: bytearray, at: int, old: bytes, new: bytes) -> None:
    assert raw[at:at + len(old)] == old, (at, raw[at:at + len(old)], old)
    raw[at:at + len(new)] = new


def dense(f: h5py.File, name: str, prefix: str, count: int, base: int) -> None:
    d = f.create_dataset(name, data=np.arange(4, dtype="i4"), track_times=False)
    for i in range(count):
        d.attrs[f"{prefix}{i:02}"] = np.int32(base + i)


def btree_headers(raw: bytes) -> dict[int, tuple[int, int, int]]:
    """Each type-8 B-tree header's (depth, root address, root records)."""
    out = {}
    for at in find_all(raw, b"BTHD"):
        if raw[at + 5] == 8:
            out[at] = (u(raw, at + 12, 2), u(raw, at + 16, 8), u(raw, at + 24, 2))
    return out


def build_btree() -> None:
    with h5py.File(BTREE, "w", libver="latest") as f:
        dense(f, "leaf", "a", 20, 1000)
        dense(f, "internal", "b", 80, 2000)
        dense(f, "control", "c", 21, 3000)
    raw = bytearray(BTREE.read_bytes())
    trees = btree_headers(raw)
    (leaf,) = [root for depth, root, n in trees.values() if depth == 0 and n == 20]
    (internal,) = [(root, n) for depth, root, n in trees.values() if depth == 1]
    assert raw[leaf:leaf + 4] == b"BTLF" and checksum_ok(raw, leaf, leaf + 6 + 20 * 17)
    root, n = internal
    assert raw[root:root + 4] == b"BTIN"
    # A record is the heap ID (8), flags (1), creation order (4), hash (4).
    for node in (leaf, root):
        at = node + 6 + 13
        raw[at] ^= 0x01
        print(f"{BTREE.name}: {raw[node:node + 4].decode()} at {node}, hash byte {at} "
              f"changed to {raw[at]:#04x}")
    BTREE.write_bytes(bytes(raw))
    with h5py.File(BTREE, "r") as f:
        for name in ("leaf", "internal"):
            refused(f, name, lambda o: dict(o.attrs))
        got = {k: int(v) for k, v in f["control"].attrs.items()}
        assert got == {f"c{i:02}": 3000 + i for i in range(21)}, got
        print(f"{BTREE.name}: h5py reads control's 21 attributes")


def heap_headers(raw: bytes) -> list[int]:
    return [at for at in find_all(raw, b"FRHP") if raw[at + 4] == 0]


def build_heap() -> None:
    with h5py.File(HEAP, "w", libver="latest") as f:
        dense(f, "direct", "a", 10, 1000)
        dense(f, "indirect", "b", 60, 2000)
        dense(f, "control", "c", 11, 3000)
    raw = bytearray(HEAP.read_bytes())
    heaps = heap_headers(raw)
    assert len(heaps) == 3 and all(raw[h + 9] & 0x02 for h in heaps), heaps
    # The heap whose root is a direct block and holds 1005 is `direct`'s.
    rows = {h: u(raw, h + 140, 2) for h in heaps}
    roots = {h: u(raw, h + 132, 8) for h in heaps}
    value = struct.pack("<i", 1005)
    (direct,) = [h for h in heaps if rows[h] == 0 and value in
                 raw[roots[h]:roots[h] + u(raw, h + 112, 8)]]
    block = roots[direct]
    at = raw.index(value, block)
    change(raw, at, value, struct.pack("<i", 7777))
    print(f"{HEAP.name}: FHDB at {block}, a05's value at {at} changed from 1005 to 7777")
    (indirect,) = [h for h in heaps if rows[h] > 0]
    iblock = roots[indirect]
    assert raw[iblock:iblock + 4] == b"FHIB"
    offset_bytes = (u(raw, indirect + 128, 2) + 7) // 8
    entries = iblock + 5 + 8 + offset_bytes
    first, second = u(raw, entries, 8), u(raw, entries + 8, 8)
    assert UNDEFINED not in (first, second), (first, second)
    change(raw, entries + 8, struct.pack("<Q", second), struct.pack("<Q", first))
    print(f"{HEAP.name}: FHIB at {iblock}, entry 1 at {entries + 8} changed from "
          f"{second} to {first}")
    HEAP.write_bytes(bytes(raw))
    with h5py.File(HEAP, "r") as f:
        for name in ("direct", "indirect"):
            refused(f, name, lambda o: dict(o.attrs))
        got = {k: int(v) for k, v in f["control"].attrs.items()}
        assert got == {f"c{i:02}": 3000 + i for i in range(11)}, got
        print(f"{HEAP.name}: h5py reads control's 11 attributes")


def hdf5_library() -> ctypes.CDLL:
    """The libhdf5 h5py itself loaded, so a property list it made is one this
    library knows."""
    with open("/proc/self/maps", encoding="utf-8") as maps:
        paths = {line.split()[-1] for line in maps if "/libhdf5" in line}
    paths = {p for p in paths if "libhdf5_hl" not in p and ".so" in p}
    assert len(paths) == 1, paths
    return ctypes.CDLL(paths.pop())


def note(i: int) -> np.ndarray:
    return np.arange(40, dtype="<i4") + 1000 * i


def build_shared() -> None:
    lib = hdf5_library()
    fcpl = h5p.create(h5p.FILE_CREATE)
    # The root group's times; the superblock extension's are still written.
    fcpl.set_obj_track_times(False)
    hid = ctypes.c_int64(fcpl.id)
    assert lib.H5Pset_shared_mesg_nindexes(hid, ctypes.c_uint(1)) >= 0
    assert lib.H5Pset_shared_mesg_index(
        hid, ctypes.c_uint(0), ctypes.c_uint(SHMESG_ATTR), ctypes.c_uint(1)
    ) >= 0
    fapl = h5p.create(h5p.FILE_ACCESS)
    fapl.set_libver_bounds(h5f.LIBVER_LATEST, h5f.LIBVER_LATEST)
    fid = h5f.create(str(SHARED).encode(), h5f.ACC_TRUNC, fcpl=fcpl, fapl=fapl)
    with h5py.File(fid) as f:
        for i in range(12):
            d = f.create_dataset(f"s{i:02}", data=np.arange(4, dtype="i4"),
                                 track_times=False)
            d.attrs["note"] = note(i)
    raw = bytearray(SHARED.read_bytes())
    # Two heaps: the shared message heap and the root group's links. The
    # shared one is the heap of the last direct block before s05's note.
    (at,) = find_all(raw, note(5).tobytes())
    first = max(b for b in find_all(raw, b"FHDB") if b < at)
    heap = u(raw, first + 5, 8)
    assert heap in heap_headers(raw) and raw[heap + 9] & 0x02, heap
    blocks = sorted(at for at in find_all(raw, b"FHDB") if u(raw, at + 5, 8) == heap)
    assert len(blocks) > 2, blocks
    # Each block's size, from its place in the doubling table.
    width, start = u(raw, heap + 110, 2), u(raw, heap + 112, 8)
    offset_bytes = (u(raw, heap + 128, 2) + 7) // 8
    def size_of(block: int) -> int:
        offset, row = u(raw, block + 13, offset_bytes), 0
        logical = 0
        while True:
            row_size = start if row <= 1 else start << (row - 1)
            if offset < logical + width * row_size:
                return row_size
            logical += width * row_size
            row += 1
    def block_of(at: int) -> int:
        (block,) = [b for b in blocks if b <= at < b + size_of(b)]
        return block
    where = {}
    for i in range(12):
        (at,) = find_all(raw, note(i).tobytes())
        where[f"s{i:02}"] = (at, block_of(at))
    at, block = where["s05"]
    in_block = sorted(n for n, (_, b) in where.items() if b == block)
    assert 0 < len(in_block) < 12, in_block
    old = struct.pack("<i", 5000)
    change(raw, at, old, struct.pack("<i", 7777))
    print(f"{SHARED.name}: {len(blocks)} direct blocks; s05's note at {at}, in the "
          f"block at {block}, changed from 5000 to 7777")
    print(f"{SHARED.name}: that block holds the notes of {', '.join(in_block)}")
    SHARED.write_bytes(bytes(raw))
    with h5py.File(SHARED, "r") as f:
        for name in in_block:
            refused(f, name, lambda o: o.attrs["note"])
        for i in range(12):
            name = f"s{i:02}"
            if name not in in_block:
                assert (f[name].attrs["note"] == note(i)).all(), name
        print(f"{SHARED.name}: h5py reads the note of every other dataset")


def chunk_address(f: h5py.File, name: str, index: int) -> int:
    return f[name].id.get_chunk_info(index).byte_offset


def build_arrays() -> dict[str, np.ndarray]:
    values = {
        "fa_header": np.arange(100, 108, dtype="i4").reshape(2, 4),
        "fa_data": np.arange(8, dtype="i4").reshape(2, 4),
        "fa_control": np.arange(600, 608, dtype="i4").reshape(2, 4),
        "ea_header": np.arange(200, 210, dtype="i4"),
        "ea_index": np.arange(300, 310, dtype="i4"),
        "ea_data": np.arange(400, 410, dtype="i4"),
        "ea_secondary": np.arange(500, 900, dtype="i4"),
        "ea_control": np.arange(700, 1100, dtype="i4"),
    }
    with h5py.File(ARRAYS, "w", libver="latest") as f:
        for name, v in values.items():
            if name.startswith("fa"):
                f.create_dataset(name, data=v, chunks=(1, 4), track_times=False)
            else:
                f.create_dataset(name, data=v, chunks=(1,), maxshape=(None,),
                                 track_times=False)
    with h5py.File(ARRAYS, "r") as f:
        chunks = {name: [chunk_address(f, name, i) for i in range(min(len(v), 250))]
                  for name, v in values.items()}
    raw = bytearray(ARRAYS.read_bytes())

    def holding(sig: bytes, first: int, then: int, skip: int = 0) -> int:
        """The one `sig` block whose first two elements, `skip` bytes past
        its prefix and header address, are `first` and `then`."""
        pair = struct.pack("<QQ", first, then)
        hits = [at for at in find_all(raw, sig)
                if raw[at + 14 + skip:at + 30 + skip] == pair]
        assert len(hits) == 1, (sig, hits)
        return hits[0]

    # Fixed Array: the data block holds chunk addresses 0 and 1 in a row,
    # and points back at its header.
    for name in ("fa_header", "fa_data"):
        c0, c1 = chunks[name][:2]
        fadb = holding(b"FADB", c0, c1)
        fahd = u(raw, fadb + 6, 8)
        assert raw[fahd:fahd + 4] == b"FAHD"
        if name == "fa_header":
            change(raw, fahd + 7, bytes([10]), bytes([11]))
            print(f"{ARRAYS.name}: fa_header's FAHD at {fahd}, page bits at {fahd + 7} "
                  f"changed from 10 to 11")
        else:
            at = fadb + 6 + 8 + 8
            change(raw, at, struct.pack("<Q", c1), struct.pack("<Q", c0))
            print(f"{ARRAYS.name}: fa_data's FADB at {fadb}, chunk 1's address at {at} "
                  f"changed from {c1} to {c0}")

    # Extensible Array: the index block holds chunks 0 to 3, and the first
    # data block chunks 4 on.
    for name in ("ea_header", "ea_index", "ea_data"):
        c = chunks[name]
        eaib = holding(b"EAIB", c[0], c[1])
        eahd = u(raw, eaib + 6, 8)
        assert raw[eahd:eahd + 4] == b"EAHD"
        if name == "ea_header":
            # Six length-size statistics follow the 12 fixed bytes: super
            # blocks, their size, data blocks, their size, max index set,
            # elements realized.
            at = eahd + 12 + 4 * 8
            change(raw, at, struct.pack("<Q", 10), struct.pack("<Q", 11))
            print(f"{ARRAYS.name}: ea_header's EAHD at {eahd}, max index set at {at} "
                  f"changed from 10 to 11")
        elif name == "ea_index":
            at = eaib + 6 + 8 + 8
            change(raw, at, struct.pack("<Q", c[1]), struct.pack("<Q", c[0]))
            print(f"{ARRAYS.name}: ea_index's EAIB at {eaib}, element 1 at {at} "
                  f"changed from {c[1]} to {c[0]}")
        else:
            # Prefix, header address, then a block offset of
            # ceil(max_nelmts_bits / 8) bytes.
            off = (raw[eahd + 7] + 7) // 8
            eadb = holding(b"EADB", c[4], c[5], off)
            at = eadb + 6 + 8 + off + 8
            change(raw, at, struct.pack("<Q", c[5]), struct.pack("<Q", c[4]))
            print(f"{ARRAYS.name}: ea_data's EADB at {eadb}, element 1 at {at} "
                  f"changed from {c[5]} to {c[4]}")

    # The secondary block names the data blocks of chunks 244 on.
    c = chunks["ea_secondary"]
    first_hdr = holding(b"EAIB", c[0], c[1])
    off = (raw[u(raw, first_hdr + 6, 8) + 7] + 7) // 8
    dblk0 = holding(b"EADB", c[244], c[245], off)
    sblks = [at for at in find_all(raw, b"EASB")
             if struct.pack("<Q", dblk0) in raw[at:at + 64]]
    assert len(sblks) == 1, sblks
    easb = sblks[0]
    eahd = u(raw, easb + 6, 8)
    off = (raw[eahd + 7] + 7) // 8
    at = easb + 6 + 8 + off
    first, second = u(raw, at, 8), u(raw, at + 8, 8)
    assert first == dblk0 and second != UNDEFINED, (first, second)
    change(raw, at, struct.pack("<QQ", first, second), struct.pack("<QQ", second, first))
    print(f"{ARRAYS.name}: ea_secondary's EASB at {easb}, data blocks at {at} and "
          f"{at + 8} swapped ({first}, {second})")
    ARRAYS.write_bytes(bytes(raw))

    with h5py.File(ARRAYS, "r") as f:
        for name in ("fa_header", "fa_data", "ea_header", "ea_index", "ea_data",
                     "ea_secondary"):
            refused(f, name, lambda o: o[...])
        for name in ("fa_control", "ea_control"):
            assert np.array_equal(f[name][...], values[name]), name
            print(f"{ARRAYS.name}: h5py reads {name} whole")
    return values


def refused(f: h5py.File, name: str, read) -> None:
    try:
        read(f[name])
    except Exception as e:  # noqa: BLE001  h5py raises several kinds
        last = str(e).strip().splitlines()[-1]
        print(f"  h5py refuses {name}: {type(e).__name__}: {last}")
        return
    raise AssertionError(f"h5py read the damaged {name}")


def main() -> int:
    if not FIXTURES.is_dir():
        print("run from the repo root", file=sys.stderr)
        return 1
    build_btree()
    build_heap()
    build_arrays()
    build_shared()
    for path in (BTREE, HEAP, ARRAYS, SHARED):
        print(f"{path}: {path.stat().st_size} bytes")
    print(f"h5py {h5py.__version__}, libhdf5 {h5py.version.hdf5_version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

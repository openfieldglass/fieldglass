#!/usr/bin/env python3
"""Build the HDF5 fixture of a link-name B-tree whose record-count width is
the leaf's at every level (#2545).

A version-2 B-tree internal node stores, beside each child pointer, the
child's record count. libhdf5 sizes that field once for the whole tree, from
the most records a leaf can hold (`H5B2__hdr_init` sets `max_nrec_size` from
`node_info[0].max_nrec`; `H5B2_INT_POINTER_SIZE` and the internal-node encode
and decode use it at every depth). With libhdf5's own node sizes (512 for
link and attribute indexes, 2048 for chunk indexes) a leaf never holds 256
records, so the width is one byte at every level whichever way it is sized.
This fixture uses a node size of 4096, which another writer may choose.

`hdf5_btree_v2_wide_count.h5` holds a group `g` of 49 scalar int32 datasets
`d00` to `d48`, each equal to its index, and 1,000 soft links `s000` to
`s999` to `/g/d00`. h5py writes it with `libver="latest"`, so `g`'s 1,049
links are dense: a fractal heap and a name-index B-tree of 11-byte records
(type 5: a 4-byte name hash and a 7-byte heap ID) in 512-byte nodes. The
builder reads that tree's records, then writes them into a new depth-2 tree
of 4096-byte nodes appended to the file:

  * a root (level 2) of one record over two level-1 nodes;
  * each level-1 node one record over two leaves;
  * four leaves of 260, 261, 262 and 263 records, in hash order.

A leaf of 4096 bytes holds (4096 - 10) / 11 = 371 records, so every record
count is 2 bytes. Sized per level instead, the root's counts of its level-1
children (at most 194, which fits one byte) would be 1 byte, its pointers 12
bytes instead of 13, and its checksum two bytes earlier. The old tree's
header is overwritten in place to point at the new root, with the node size
4096, and the superblock's end-of-file address is moved to the new end. The
old tree's nodes are left where they were, unreferenced.

h5py then reopens the file, lists every link of `g` in name order, looks
each one up by name (which descends the tree by hash) and reads every
dataset. The same tree written with per-level widths is built in memory and
h5py refuses it, which shows libhdf5 reads only the one-width layout.

Run from the repo root, under a memory cap as every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_btree_v2_wide_count_fixture.py
"""
from __future__ import annotations

import io
import struct
from pathlib import Path

import h5py
import numpy as np

PATH = Path("crates/fieldglass-netcdf/tests/fixtures/hdf5_btree_v2_wide_count.h5")
DATASETS = 49
SOFT_LINKS = 1000
NODE_SIZE = 4096
LEAVES = (260, 261, 262, 263)
OSIZE = 8
LSIZE = 8
MASK = 0xFFFFFFFF
# Signature, version and type at the front, the checksum at the back.
OVERHEAD = 10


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


def width(n: int) -> int:
    """`H5VM_limit_enc_size`: bytes to encode values up to `n`."""
    return (n.bit_length() - 1) // 8 + 1 if n > 0 else 1


def geometry(node_size: int, rec: int, depth: int, per_level: bool):
    """Per-level (max records, count width, subtree-total width).

    `per_level=False` is libhdf5's `H5B2__hdr_init`: one count width, the
    leaf's. `per_level=True` sizes each level's count for that level's own
    maximum, the reading this fixture tells apart.
    """
    usable = node_size - OVERHEAD
    max_nrec = [usable // rec]
    cum_max = [max_nrec[0]]
    count = [width(max_nrec[0])]
    cum = [0]
    for lvl in range(1, depth + 1):
        child = lvl - 1
        cw = count[child] if per_level else count[0]
        ptr = OSIZE + cw + cum[child]
        n = (usable - ptr) // (rec + ptr)
        total = (n + 1) * cum_max[child] + n
        max_nrec.append(n)
        count.append(width(n))
        cum.append(width(total))
        cum_max.append(total)
    return max_nrec, count, cum


def old_records(raw: bytes, header: int) -> tuple[list[bytes], bytes]:
    """Every record of the tree whose header is at `header`, in key order."""
    assert raw[header:header + 4] == b"BTHD"
    btype = raw[header + 5]
    node_size = u(raw, header + 6, 4)
    rec = u(raw, header + 10, 2)
    depth = u(raw, header + 12, 2)
    split_merge = raw[header + 14:header + 16]
    root = u(raw, header + 16, OSIZE)
    root_nrec = u(raw, header + 24, 2)
    assert (btype, rec) == (5, 11), (btype, rec)
    max_nrec, count, cum = geometry(node_size, rec, depth, per_level=False)
    out: list[bytes] = []

    def walk(addr: int, level: int, nrec: int) -> None:
        sig = b"BTLF" if level == 0 else b"BTIN"
        assert raw[addr:addr + 4] == sig, (addr, level)
        p = addr + 6
        recs = [raw[p + i * rec:p + (i + 1) * rec] for i in range(nrec)]
        p += nrec * rec
        if level == 0:
            out.extend(recs)
            assert lookup3(raw[addr:p]) == u(raw, p, 4)
            return
        kids = []
        for _ in range(nrec + 1):
            kid = u(raw, p, OSIZE)
            p += OSIZE
            kid_nrec = u(raw, p, count[0])
            p += count[0] + (cum[level - 1] if level > 1 else 0)
            kids.append((kid, kid_nrec))
        assert lookup3(raw[addr:p]) == u(raw, p, 4)
        for i, (kid, kid_nrec) in enumerate(kids):
            walk(kid, level - 1, kid_nrec)
            if i < nrec:
                out.append(recs[i])

    walk(root, depth, root_nrec)
    assert len(out) == u(raw, header + 26, LSIZE)
    return out, split_merge


def node(sig: bytes, body: bytes) -> bytes:
    image = sig + b"\x00\x05" + body
    image += struct.pack("<I", lookup3(image))
    assert len(image) <= NODE_SIZE
    return image + bytes(NODE_SIZE - len(image))


def build_tree(records: list[bytes], base: int, per_level: bool) -> tuple[bytes, int]:
    """The new depth-2 tree's nodes, laid out from `base`; returns them and
    the root's address."""
    max_nrec, count, cum = geometry(NODE_SIZE, 11, 2, per_level)
    assert all(n <= max_nrec[0] for n in LEAVES)
    assert len(records) == sum(LEAVES) + 3, len(records)
    it = iter(records)
    take = lambda n: [next(it) for _ in range(n)]  # noqa: E731
    leaves = []
    seps = []
    for i, n in enumerate(LEAVES):
        leaves.append(take(n))
        if i < len(LEAVES) - 1:
            seps.append(next(it))
    # In key order: leaf0 sep0 leaf1 | sep1 | leaf2 sep2 leaf3.
    blob = bytearray()
    addr = lambda: base + len(blob)  # noqa: E731
    leaf_addr = []
    for recs in leaves:
        leaf_addr.append(addr())
        blob += node(b"BTLF", b"".join(recs))
    # Level-1 nodes: one record over two leaves; counts in `count[0]` bytes
    # (a pointer to a leaf, the same width under either reading).
    mid_addr, mid_total = [], []
    for j in range(2):
        body = seps[2 * j]
        for k in (2 * j, 2 * j + 1):
            body += struct.pack("<Q", leaf_addr[k]) + LEAVES[k].to_bytes(count[0], "little")
        mid_addr.append(addr())
        mid_total.append(1 + LEAVES[2 * j] + LEAVES[2 * j + 1])
        blob += node(b"BTIN", body)
    # The root: one record over the two level-1 nodes. Its counts of them
    # are what the two readings disagree on.
    cw = count[1] if per_level else count[0]
    body = seps[1]
    for j in range(2):
        body += struct.pack("<Q", mid_addr[j]) + (1).to_bytes(cw, "little")
        body += mid_total[j].to_bytes(cum[1], "little")
    root = addr()
    blob += node(b"BTIN", body)
    return bytes(blob), root


def patched(raw: bytes, header: int, records: list[bytes], split_merge: bytes, per_level: bool) -> bytes:
    """`raw` with the new tree appended and the header and superblock moved
    to it."""
    out = bytearray(raw)
    tree, root = build_tree(records, len(raw), per_level)
    out += tree
    hdr = (
        b"BTHD\x00\x05"
        + struct.pack("<IHH", NODE_SIZE, 11, 2)
        + split_merge
        + struct.pack("<QHQ", root, 1, len(records))
    )
    hdr += struct.pack("<I", lookup3(hdr))
    out[header:header + len(hdr)] = hdr
    # Superblock version 2 or 3: the end-of-file address is the third
    # address after the 12-byte prefix; the checksum covers bytes 0..44.
    assert out[:8] == b"\x89HDF\r\n\x1a\n" and out[8] in (2, 3), out[8]
    assert (out[9], out[10]) == (OSIZE, LSIZE)
    out[28:36] = struct.pack("<Q", len(out))
    out[44:48] = struct.pack("<I", lookup3(bytes(out[:44])))
    return bytes(out)


def check(f: h5py.File) -> None:
    names = list(f["g"])
    expect = sorted([f"d{i:02}" for i in range(DATASETS)] + [f"s{i:03}" for i in range(SOFT_LINKS)])
    assert names == expect, names[:5]
    for i in range(DATASETS):
        assert int(f["g"][f"d{i:02}"][()]) == i
    for i in range(SOFT_LINKS):
        link = f["g"].get(f"s{i:03}", getlink=True)
        assert isinstance(link, h5py.SoftLink) and link.path == "/g/d00", (i, link)


def main() -> int:
    with h5py.File(PATH, "w", libver="latest", track_order=False) as f:
        g = f.create_group("g")
        for i in range(DATASETS):
            g.create_dataset(f"d{i:02}", data=np.int32(i))
        for i in range(SOFT_LINKS):
            g[f"s{i:03}"] = h5py.SoftLink("/g/d00")
    raw = PATH.read_bytes()
    headers = [i for i in range(len(raw)) if raw.startswith(b"BTHD", i)]
    assert len(headers) == 1, headers
    header = headers[0]
    old_depth = u(raw, header + 12, 2)
    records, split_merge = old_records(raw, header)
    assert len(records) == DATASETS + SOFT_LINKS
    hashes = [u(r, 0, 4) for r in records]
    assert hashes == sorted(hashes)

    data = patched(raw, header, records, split_merge, per_level=False)
    PATH.write_bytes(data)
    with h5py.File(PATH, "r") as f:
        check(f)

    other = patched(raw, header, records, split_merge, per_level=True)
    try:
        with h5py.File(io.BytesIO(other), "r") as f:
            check(f)
    except Exception as err:  # noqa: BLE001 - libhdf5 raises several kinds
        refusal = str(err).splitlines()[0]
    else:
        raise AssertionError("h5py read the per-level layout")

    root = u(data, header + 16, 8)
    print(
        f"{PATH}: {len(data)} bytes, h5py {h5py.__version__}, libhdf5 "
        f"{h5py.version.hdf5_version}; old tree depth {old_depth}; BTHD at {header}, "
        f"new root BTIN at {root}; {len(records)} records; "
        f"per-level layout refused by h5py: {refusal}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Check against libhdf5 the files behind #2489, which the tests build in code.

``many_chunks(n)`` and ``past_the_bound(big, damaged)`` mirror the builders
of the same names in ``crates/fieldglass/tests/damaged_object_left_out.rs``,
from the committed ``hdf5_v1_symboltable.h5``. Nothing is committed: each
file is written to a temporary directory, opened with h5py, and removed.

  * ``many_chunks(5000)``: ``compressed``'s version-1 header continued over
    5,000 chunks of 40 bytes. Its length and FNV-1a hash are printed, and
    the Rust test pins both, so the file h5py reads is the file the test
    builds. h5py reads ``compressed`` whole; so it does with 100 chunks.
  * ``past_the_bound(["compressed"], ["label"])``: ``compressed`` over 17
    chunks of about 1 MiB (about 17 MiB in all), and ``label`` over 15 whose
    last ends in a message that overruns it. h5py reads ``compressed`` and
    refuses ``label``.
  * ``node_past_limit(file, at)``: the version-2 B-tree header at ``at``
    stating a node size of 1 MiB and a byte for 512, re-checksummed, the
    file padded by 2 MiB. h5py reads the dense attributes of
    ``hdf5_hard_linked_dense_attributes.h5`` and the links of
    ``hdf5_huge_link_name.h5``'s ``g`` through it; unpadded, it refuses them.
  * ``v2_messages_past_the_limit()``: ``hdf5_no_userblock_latest.h5`` with
    ``v``'s continuation chunk moved to the end and 65,537 NIL messages
    added. h5py reads ``v`` whole.
  * ``v1_messages(n)``: ``compressed``'s version-1 header continued into one
    chunk of ``n`` NIL messages, its two-byte count wrapping past 65,535 as
    libhdf5 writes it. h5py reads ``compressed`` whole at 65,537.

Run from the repo root under the memory cap every h5py run takes:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/hdf5_many_chunk_header_oracle.py
"""
from __future__ import annotations

import struct
import tempfile
from pathlib import Path

import h5py
import numpy as np

FIXTURES = Path("crates/fieldglass-netcdf/tests/fixtures")
BASE = FIXTURES / "hdf5_v1_symboltable.h5"

# Version-1 object-header addresses of the datasets the tests continue.
HEADERS = {"compressed": 8000, "label": 4912}


def nil(size: int) -> bytes:
    return b"\0\0" + struct.pack("<H", size) + b"\0" * 4 + b"\0" * size


def continuation(at: int, length: int) -> bytes:
    return bytes([0x10, 0, 16, 0, 0, 0, 0, 0]) + struct.pack("<QQ", at, length)


def continued(f: bytearray, header: int, runs: list[tuple[bytes, int]]) -> None:
    def u16(i: int) -> int:
        return struct.unpack_from("<H", f, i)[0]

    at = header + 16
    while not (u16(at) == 0 and u16(at + 2) >= 40):
        at += 8 + u16(at + 2)
    size = u16(at + 2)
    f.extend(b"\0" * (-len(f) % 8))
    start = len(f)

    def length(i: int) -> int:
        return len(runs[i][0]) + (40 if i + 1 < len(runs) else 0)

    f[at : at + 8 + size] = continuation(start, length(0)) + nil(size - 24)
    count = u16(header + 2) + 1
    for i, (run, messages) in enumerate(runs):
        f.extend(run)
        count += messages
        if i + 1 < len(runs):
            start += length(i)
            f.extend(continuation(start, length(i + 1)))
            f.extend(nil(8))
            count += 2
    # The two-byte count wraps, as libhdf5 writes it.
    f[header + 2 : header + 4] = struct.pack("<H", count & 0xFFFF)


def padded(f: bytearray) -> bytearray:
    assert f[8] == 0, "a version-0 superblock"
    f[40:48] = struct.pack("<Q", len(f))
    return f


def many_chunks(n: int) -> bytearray:
    f = bytearray(BASE.read_bytes())
    runs = [(b"", 0)] * n
    runs[n - 1] = (nil(16) + nil(8), 2)
    continued(f, HEADERS["compressed"], runs)
    return padded(f)


def v1_messages(n: int) -> bytearray:
    f = bytearray(BASE.read_bytes())
    continued(f, HEADERS["compressed"], [(nil(0) * n, n)])
    return padded(f)


def past_the_bound(big: list[str], damaged: list[str]) -> bytearray:
    full = (nil(65_528) * 16, 16)
    f = bytearray(BASE.read_bytes())
    for name, header in HEADERS.items():
        if name in big:
            runs = [full] * 17
        elif name in damaged:
            last = full[0][:-65_536] + bytes([0, 0, 64, 0, 0, 0, 0, 0]) + b"\0" * 8
            runs = [full] * 14 + [(last, 16)]
        else:
            continue
        continued(f, header, runs)
    return padded(f)


def lookup3(data: bytes) -> int:
    """Bob Jenkins' lookup3 ``hashlittle`` with seed 0, HDF5's checksum."""
    m = 0xFFFFFFFF

    def rot(x: int, k: int) -> int:
        return ((x << k) | (x >> (32 - k))) & m

    a = b = c = (0xDEADBEEF + len(data)) & m
    k = data
    while len(k) > 12:
        a = (a + int.from_bytes(k[0:4], "little")) & m
        b = (b + int.from_bytes(k[4:8], "little")) & m
        c = (c + int.from_bytes(k[8:12], "little")) & m
        a = ((a - c) & m) ^ rot(c, 4)
        c = (c + b) & m
        b = ((b - a) & m) ^ rot(a, 6)
        a = (a + c) & m
        c = ((c - b) & m) ^ rot(b, 8)
        b = (b + a) & m
        a = ((a - c) & m) ^ rot(c, 16)
        c = (c + b) & m
        b = ((b - a) & m) ^ rot(a, 19)
        a = (a + c) & m
        c = ((c - b) & m) ^ rot(b, 4)
        b = (b + a) & m
        k = k[12:]
    if not k:
        return c
    k = k + b"\0" * (12 - len(k))
    a = (a + int.from_bytes(k[0:4], "little")) & m
    b = (b + int.from_bytes(k[4:8], "little")) & m
    c = (c + int.from_bytes(k[8:12], "little")) & m
    c ^= b
    c = (c - rot(b, 14)) & m
    a ^= c
    a = (a - rot(c, 11)) & m
    b ^= a
    b = (b - rot(a, 25)) & m
    c ^= b
    c = (c - rot(b, 16)) & m
    a ^= c
    a = (a - rot(c, 4)) & m
    b ^= a
    b = (b - rot(a, 14)) & m
    c ^= b
    c = (c - rot(b, 24)) & m
    return c


def node_past_limit(name: str, at: int, pad: bool, seal: bool = True) -> bytearray:
    f = bytearray((FIXTURES / name).read_bytes())
    end = at + 34
    assert struct.unpack_from("<I", f, end)[0] == lookup3(bytes(f[at:end]))
    assert struct.unpack_from("<I", f, at + 6)[0] == 512
    f[at + 6 : at + 10] = struct.pack("<I", (1 << 20) + 1)
    if seal:
        f[end : end + 4] = struct.pack("<I", lookup3(bytes(f[at:end])))
    if pad:
        assert f[8] == 3, "a version-3 superblock"
        f.extend(b"\0" * (2 << 20))
        f[28:36] = struct.pack("<Q", len(f))
        f[44:48] = struct.pack("<I", lookup3(bytes(f[:44])))
    return f


def v2_messages_past_the_limit() -> bytearray:
    f = bytearray((FIXTURES / "hdf5_no_userblock_latest.h5").read_bytes())
    at = len(f)
    chunk = bytearray(f[715:815])
    assert chunk[:4] == b"OCHK"
    chunk.extend(b"\0" * (4 * 65_537))
    chunk.extend(struct.pack("<I", lookup3(bytes(chunk))))
    f.extend(chunk)
    assert f[388:404] == struct.pack("<QQ", 715, 104)
    assert struct.unpack_from("<I", f, 443)[0] == lookup3(bytes(f[179:443]))
    f[388:404] = struct.pack("<QQ", at, len(chunk))
    f[443:447] = struct.pack("<I", lookup3(bytes(f[179:443])))
    f[28:36] = struct.pack("<Q", len(f))
    f[44:48] = struct.pack("<I", lookup3(bytes(f[:44])))
    return f


def fnv1a(data: bytes) -> int:
    h = 0xCBF29CE484222325
    for b in data:
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def main() -> None:
    print(f"h5py {h5py.__version__}, libhdf5 {h5py.version.hdf5_version}")
    expected = np.arange(64, dtype=np.float32).reshape(8, 8)
    with tempfile.TemporaryDirectory() as tmp:
        for n in (5000, 100):
            data = many_chunks(n)
            path = Path(tmp) / f"many_{n}.h5"
            path.write_bytes(data)
            with h5py.File(path, "r") as f:
                values = f["compressed"][()]
            assert np.array_equal(values, expected), values
            print(f"many_chunks({n}): {len(data)} bytes, FNV-1a {fnv1a(data):#018x}: read whole")

        data = v1_messages(65_537)
        path = Path(tmp) / "v1_messages.h5"
        path.write_bytes(data)
        with h5py.File(path, "r") as f:
            assert np.array_equal(f["compressed"][()], expected)
        count = struct.unpack_from("<H", data, HEADERS["compressed"] + 2)[0]
        print(f"v1_messages(65537): count {count}, FNV-1a {fnv1a(data):#018x}: read whole")

        path = Path(tmp) / "past_the_bound.h5"
        path.write_bytes(past_the_bound(["compressed"], ["label"]))
        with h5py.File(path, "r") as f:
            assert np.array_equal(f["compressed"][()], expected)
            print("past_the_bound: compressed read whole")
            try:
                f["label"]
            except Exception as e:  # noqa: BLE001 - the refusal is the answer
                print(f"past_the_bound: label refused: {e}")
            else:
                raise AssertionError("label opened")

        path = Path(tmp) / "messages.h5"
        path.write_bytes(v2_messages_past_the_limit())
        original = FIXTURES / "hdf5_no_userblock_latest.h5"
        with h5py.File(path, "r") as f, h5py.File(original, "r") as o:
            assert np.array_equal(f["v"][()], o["v"][()])
            assert dict(f["v"].attrs).keys() == dict(o["v"].attrs).keys()
            print("v2_messages_past_the_limit: v read whole, with its attributes")

        # The same node size with the B-tree header's checksum left stale,
        # and the fractal heap's table width (at 585 + 110) made 2048 with
        # its checksum left stale: a flipped field, which is damage.
        path = Path(tmp) / "stale.h5"
        path.write_bytes(
            node_past_limit("hdf5_hard_linked_dense_attributes.h5", 731, True, seal=False)
        )
        with h5py.File(path, "r") as f:
            try:
                print(f"dense, stale node size: v has {len(dict(f['v'].attrs))} attributes")
            except Exception as e:  # noqa: BLE001 - the refusal is the answer
                print(f"dense, stale node size: v refused: {e}")
        data = bytearray((FIXTURES / "hdf5_hard_linked_dense_attributes.h5").read_bytes())
        assert data[585:589] == b"FRHP"
        assert struct.unpack_from("<I", data, 585 + 142)[0] == lookup3(bytes(data[585:727]))
        data[585 + 110 : 585 + 112] = struct.pack("<H", 2048)
        path.write_bytes(data)
        with h5py.File(path, "r") as f:
            try:
                print(f"dense, stale table width: v has {len(dict(f['v'].attrs))} attributes")
            except Exception as e:  # noqa: BLE001 - the refusal is the answer
                print(f"dense, stale table width: v refused: {e}")

        path = Path(tmp) / "scale.h5"
        path.write_bytes(node_past_limit("hdf5_dense_attribute_scale.h5", 731, True))
        with h5py.File(path, "r") as f:
            scale = f["t"].dims[0][0]
            print(
                f"scale, padded: x has {len(dict(f['x'].attrs))} attributes, "
                f"t's axis is {scale.name} {scale[()].tolist()}"
            )

        for pad in (True, False):
            path = Path(tmp) / "dense.h5"
            path.write_bytes(node_past_limit("hdf5_hard_linked_dense_attributes.h5", 731, pad))
            with h5py.File(path, "r") as f:
                for name in ("v", "w"):
                    try:
                        print(f"dense, padded={pad}: {name} has {len(dict(f[name].attrs))} attributes")
                    except Exception as e:  # noqa: BLE001 - the refusal is the answer
                        print(f"dense, padded={pad}: {name} refused: {e}")
            path = Path(tmp) / "links.h5"
            path.write_bytes(node_past_limit("hdf5_huge_link_name.h5", 1843, pad))
            with h5py.File(path, "r") as f:
                try:
                    print(f"links, padded={pad}: g has {len(list(f['g']))} links")
                except Exception as e:  # noqa: BLE001 - the refusal is the answer
                    print(f"links, padded={pad}: g refused: {e}")


if __name__ == "__main__":
    main()

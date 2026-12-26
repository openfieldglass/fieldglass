#!/usr/bin/env python3
"""Check against libhdf5 the file versions behind #2494, which the tests build in code.

``crates/fieldglass/tests/hdf5_source_rewritten_mid_read.rs`` serves a file
whose bytes change after the first read of a checksummed structure. Each of
the two versions a reader could see is a file of its own, and this opens
each with h5py. Nothing is committed: each file is written to a temporary
directory, opened, and removed.

  * The superblock of ``hdf5_sohm.h5`` with its root set to its extension's
    header and its extension undefined, or only its extension undefined,
    and of ``hdf5_userblock_latest.h5`` with its root set to a dataset's
    header. Each is opened twice: with a fresh checksum (the second version,
    a file in itself) and with the checksum the first version had (the
    addresses a reader would follow under the checksum it verified).
  * ``v``'s object header in ``hdf5_no_userblock_latest.h5`` with another
    chunk-0 size and a units value of ``J``, under a checksum at the first
    version's length.
  * The fractal heap header of ``hdf5_filtered_link_heap.h5`` with a filter
    length six bytes longer and two filters, under a checksum at the first
    version's length.

Run from the repo root under the memory cap every h5py run takes:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/hdf5_rewritten_mid_read_oracle.py
"""
from __future__ import annotations

import struct
import tempfile
from pathlib import Path

import h5py

FIXTURES = Path("crates/fieldglass-netcdf/tests/fixtures")


def lookup3(data: bytes) -> int:
    """Bob Jenkins' lookup3 ``hashlittle`` with seed 0, HDF5's checksum."""
    m = 0xFFFFFFFF

    def rot(x: int, k: int) -> int:
        return ((x << k) | (x >> (32 - k))) & m

    a = b = c = (0xDEADBEEF + len(data)) & m
    i, n = 0, len(data)
    while n > 12:
        a = (a + struct.unpack_from("<I", data, i)[0]) & m
        b = (b + struct.unpack_from("<I", data, i + 4)[0]) & m
        c = (c + struct.unpack_from("<I", data, i + 8)[0]) & m
        a = (a - c) & m; a ^= rot(c, 4); c = (c + b) & m  # noqa: E702
        b = (b - a) & m; b ^= rot(a, 6); a = (a + c) & m  # noqa: E702
        c = (c - b) & m; c ^= rot(b, 8); b = (b + a) & m  # noqa: E702
        a = (a - c) & m; a ^= rot(c, 16); c = (c + b) & m  # noqa: E702
        b = (b - a) & m; b ^= rot(a, 19); a = (a + c) & m  # noqa: E702
        c = (c - b) & m; c ^= rot(b, 4); b = (b + a) & m  # noqa: E702
        i += 12
        n -= 12
    if n == 0:
        return c
    tail = data[i:] + b"\0" * (12 - n)
    a = (a + struct.unpack_from("<I", tail, 0)[0]) & m
    b = (b + struct.unpack_from("<I", tail, 4)[0]) & m
    c = (c + struct.unpack_from("<I", tail, 8)[0]) & m
    c ^= b; c = (c - rot(b, 14)) & m  # noqa: E702
    a ^= c; a = (a - rot(c, 11)) & m  # noqa: E702
    b ^= a; b = (b - rot(a, 25)) & m  # noqa: E702
    c ^= b; c = (c - rot(b, 16)) & m  # noqa: E702
    a ^= c; a = (a - rot(c, 4)) & m  # noqa: E702
    b ^= a; b = (b - rot(a, 14)) & m  # noqa: E702
    c ^= b; c = (c - rot(b, 24)) & m  # noqa: E702
    return c


def superblock(f: bytearray, base: int, extension: int, root: int, fresh: bool) -> None:
    """Set the version-2 or -3 superblock's extension and root addresses."""
    assert lookup3(bytes(f[base : base + 44])) == struct.unpack_from("<I", f, base + 44)[0]
    struct.pack_into("<Q", f, base + 20, extension)
    struct.pack_into("<Q", f, base + 36, root)
    if fresh:
        struct.pack_into("<I", f, base + 44, lookup3(bytes(f[base : base + 44])))


def headers(f: bytes, base: int) -> list[int]:
    out, at = [], f.find(b"OHDR", base)
    while at >= 0:
        out.append(at - base)
        at = f.find(b"OHDR", at + 1)
    return out


def sohm_root_is_extension(fresh: bool) -> bytearray:
    f = bytearray((FIXTURES / "hdf5_sohm.h5").read_bytes())
    extension = struct.unpack_from("<Q", f, 20)[0]
    root = struct.unpack_from("<Q", f, 36)[0]
    superblock(f, 0, 2**64 - 1, extension, fresh)
    assert root != extension
    return f


def sohm_no_extension(fresh: bool) -> bytearray:
    f = bytearray((FIXTURES / "hdf5_sohm.h5").read_bytes())
    root = struct.unpack_from("<Q", f, 36)[0]
    superblock(f, 0, 2**64 - 1, root, fresh)
    return f


def userblock_root_elsewhere(fresh: bool) -> bytearray:
    f = bytearray((FIXTURES / "hdf5_userblock_latest.h5").read_bytes())
    base = 512
    root = struct.unpack_from("<Q", f, base + 36)[0]
    other = next(h for h in headers(bytes(f), base)[1:] if h != root)
    superblock(f, base, 2**64 - 1, other, fresh)
    return f


def header_size_and_value() -> bytearray:
    f = bytearray((FIXTURES / "hdf5_no_userblock_latest.h5").read_bytes())
    units = f.find(b"units")
    start = max(h for h in headers(bytes(f), 0)[:4] if h < units)
    flags = f[start + 5]
    assert flags & 0x30 == 0
    width = 1 << (flags & 3)
    pos = 6 + width
    size = int.from_bytes(f[start + 6 : start + pos], "little")
    at = start + pos + size
    assert lookup3(bytes(f[start:at])) == struct.unpack_from("<I", f, at)[0]
    value = f.index(b"K", f.index(b"units", start, at), at)
    f[start + 6] = (f[start + 6] - 1) & 0xFF
    f[value] = ord("J")
    struct.pack_into("<I", f, at, lookup3(bytes(f[start:at])))
    return f


def heap_filter_length() -> bytearray:
    f = bytearray((FIXTURES / "hdf5_filtered_link_heap.h5").read_bytes())
    addr = f.find(b"FRHP")
    unfiltered = 22 + 12 * 8 + 3 * 8
    filter_len = struct.unpack_from("<H", f, addr + 7)[0]
    length = unfiltered + 8 + 4 + filter_len
    assert lookup3(bytes(f[addr : addr + length])) == struct.unpack_from("<I", f, addr + length)[0]
    struct.pack_into("<H", f, addr + 7, filter_len + 6)
    f[addr + unfiltered + 8 + 4 + 1] = 2
    struct.pack_into("<I", f, addr + length, lookup3(bytes(f[addr : addr + length])))
    return f


def read(path: Path) -> str:
    try:
        with h5py.File(path, "r") as h:
            seen = []

            def visit(name: str, obj: object) -> None:
                attrs = {k: v for k, v in obj.attrs.items() if k == "units"}
                if isinstance(obj, h5py.Dataset):
                    obj[()]
                seen.append(f"{name}{attrs if attrs else ''}")

            h.visititems(visit)
            return f"reads: {len(seen)} objects {seen[:6]}"
    except Exception as e:  # noqa: BLE001 - the oracle's answer is the message
        return f"refuses: {type(e).__name__}: {str(e).splitlines()[0]}"


def main() -> None:
    print(f"h5py {h5py.version.version}, libhdf5 {h5py.version.hdf5_version}")
    cases = [
        ("hdf5_sohm.h5 as it is", lambda: bytearray((FIXTURES / "hdf5_sohm.h5").read_bytes())),
        ("sohm, root = extension, no extension, fresh checksum", lambda: sohm_root_is_extension(True)),
        ("sohm, root = extension, no extension, first checksum", lambda: sohm_root_is_extension(False)),
        ("sohm, no extension, fresh checksum", lambda: sohm_no_extension(True)),
        ("sohm, no extension, first checksum", lambda: sohm_no_extension(False)),
        ("userblock, root = a dataset, fresh checksum", lambda: userblock_root_elsewhere(True)),
        ("userblock, root = a dataset, first checksum", lambda: userblock_root_elsewhere(False)),
        ("v's header, other chunk-0 size, units J", header_size_and_value),
        ("heap header, filter length + 6", heap_filter_length),
    ]
    with tempfile.TemporaryDirectory() as tmp:
        for name, build in cases:
            path = Path(tmp) / "case.h5"
            path.write_bytes(bytes(build()))
            print(f"{name}: {read(path)}")
            path.unlink()


if __name__ == "__main__":
    main()

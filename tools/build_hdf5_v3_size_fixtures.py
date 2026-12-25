#!/usr/bin/env python3
"""Build the HDF5 fixtures behind #2462: version-3 superblocks whose Size of
Offsets and Size of Lengths are not 8.

A version-2 or -3 superblock ends with a lookup3 checksum after four
addresses of Size of Offsets each, so the checksum's position moves with that
size. These files put it at byte 28 and byte 20, where every other committed
version-2 or -3 fixture has it at byte 44.

  * ``hdf5_sizes_v3_o4_l4.h5`` — ``fcpl.set_sizes(4, 4)``
  * ``hdf5_sizes_v3_o2_l2.h5`` — ``fcpl.set_sizes(2, 2)``

It also builds ``hdf5_empty_earliest.h5``, an empty file in the earliest
format (a version-0 superblock), whose Group Leaf Node K and Group Internal
Node K the superblock damage test sets to 0. With no member, no symbol-table
node exists for a zero K to refuse, so only the superblock check catches it.

Both use ``set_libver_bounds(LATEST, LATEST)``, which writes a version-3
superblock; the builder checks the version byte and the sizes, and that the
stored checksum is the lookup3 hash of the bytes before it. Each holds a
contiguous dataset ``v`` with an attribute and a nested group ``g`` holding
``inner``. Object times are not tracked, so the files are reproducible byte
for byte. The oracle records what h5py reads back.

Run from the repo root (needs ``h5py``), under a memory cap:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_v3_size_fixtures.py
"""
from __future__ import annotations

import json
from pathlib import Path

import h5py
import numpy as np

FIXTURES = Path("crates/fieldglass-netcdf/tests/fixtures")


def lookup3(data: bytes) -> int:
    """Bob Jenkins' lookup3 ``hashlittle`` with seed 0 (HDF5's metadata checksum)."""
    mask = 0xFFFFFFFF

    def rot(x: int, k: int) -> int:
        return ((x << k) | (x >> (32 - k))) & mask

    a = b = c = (0xDEADBEEF + len(data)) & mask
    k = data
    while len(k) > 12:
        a = (a + int.from_bytes(k[0:4], "little")) & mask
        b = (b + int.from_bytes(k[4:8], "little")) & mask
        c = (c + int.from_bytes(k[8:12], "little")) & mask
        a = ((a - c) & mask) ^ rot(c, 4); c = (c + b) & mask
        b = ((b - a) & mask) ^ rot(a, 6); a = (a + c) & mask
        c = ((c - b) & mask) ^ rot(b, 8); b = (b + a) & mask
        a = ((a - c) & mask) ^ rot(c, 16); c = (c + b) & mask
        b = ((b - a) & mask) ^ rot(a, 19); a = (a + c) & mask
        c = ((c - b) & mask) ^ rot(b, 4); b = (b + a) & mask
        k = k[12:]
    if not k:
        return c
    k = k + bytes(12 - len(k))
    a = (a + int.from_bytes(k[0:4], "little")) & mask
    b = (b + int.from_bytes(k[4:8], "little")) & mask
    c = (c + int.from_bytes(k[8:12], "little")) & mask
    c ^= b; c = (c - rot(b, 14)) & mask
    a ^= c; a = (a - rot(c, 11)) & mask
    b ^= a; b = (b - rot(a, 25)) & mask
    c ^= b; c = (c - rot(b, 16)) & mask
    a ^= c; a = (a - rot(c, 4)) & mask
    b ^= a; b = (b - rot(a, 14)) & mask
    c ^= b; c = (c - rot(b, 24)) & mask
    return c


def write(path: Path, size: int) -> None:
    fapl = h5py.h5p.create(h5py.h5p.FILE_ACCESS)
    fapl.set_libver_bounds(h5py.h5f.LIBVER_LATEST, h5py.h5f.LIBVER_LATEST)
    fcpl = h5py.h5p.create(h5py.h5p.FILE_CREATE)
    fcpl.set_sizes(size, size)
    fcpl.set_obj_track_times(False)
    fid = h5py.h5f.create(str(path).encode(), h5py.h5f.ACC_TRUNC, fapl=fapl, fcpl=fcpl)
    with h5py.File(fid) as f:
        v = f.create_dataset("v", data=np.arange(6, dtype="f4").reshape(2, 3) / 2, track_times=False)
        v.attrs["units"] = np.bytes_(b"K")
        g = f.create_group("g", track_order=False)
        g.create_dataset("inner", data=(np.arange(4, dtype="i2") - 1).reshape(2, 2), track_times=False)

    sb = path.read_bytes()
    assert sb[8] == 3, f"{path}: superblock version {sb[8]}, expected 3"
    assert (sb[9], sb[10]) == (size, size), f"{path}: sizes {sb[9:11]}"
    at = 12 + 4 * size
    assert lookup3(sb[:at]) == int.from_bytes(sb[at : at + 4], "little"), f"{path}: checksum"


def oracle(path: Path, size: int) -> dict:
    datasets: dict[str, dict] = {}
    with h5py.File(path, "r") as f:
        def visit(name: str, obj) -> None:
            if isinstance(obj, h5py.Dataset):
                datasets[name] = {
                    "shape": list(obj.shape),
                    "values": [float(x) for x in obj[()].ravel()],
                }
        f.visititems(visit)
        units = f["v"].attrs["units"].decode()
    return {
        "source": f"h5py {h5py.__version__} (libhdf5 {h5py.version.hdf5_version}), "
        f"libver=(latest, latest), set_sizes({size}, {size})",
        "note": "version-3 superblock whose sizes are not 8, so its checksum is not at byte 44 (#2462)",
        "superblock_version": 3,
        "size_of_offsets": size,
        "size_of_lengths": size,
        "superblock_checksum_at": 12 + 4 * size,
        "datasets": datasets,
        "v_units": units,
    }


def write_empty(path: Path) -> None:
    fapl = h5py.h5p.create(h5py.h5p.FILE_ACCESS)
    fapl.set_libver_bounds(h5py.h5f.LIBVER_EARLIEST, h5py.h5f.LIBVER_V18)
    fcpl = h5py.h5p.create(h5py.h5p.FILE_CREATE)
    fcpl.set_obj_track_times(False)
    fid = h5py.h5f.create(str(path).encode(), h5py.h5f.ACC_TRUNC, fapl=fapl, fcpl=fcpl)
    h5py.File(fid).close()
    sb = path.read_bytes()
    assert sb[8] == 0, f"{path}: superblock version {sb[8]}, expected 0"
    assert (sb[16:18], sb[18:20]) == ((4).to_bytes(2, "little"), (16).to_bytes(2, "little")), sb[16:20]
    with h5py.File(path, "r") as f:
        assert len(f) == 0, f"{path}: not empty"


def main() -> None:
    empty = FIXTURES / "hdf5_empty_earliest.h5"
    write_empty(empty)
    print(f"wrote {empty} ({empty.stat().st_size} B)")
    for size in (4, 2):
        name = f"hdf5_sizes_v3_o{size}_l{size}.h5"
        path = FIXTURES / name
        write(path, size)
        result = oracle(path, size)
        (FIXTURES / f"{name}.oracle.json").write_text(
            json.dumps(result, indent=2) + "\n", encoding="utf-8"
        )
        print(f"wrote {path} ({path.stat().st_size} B): {sorted(result['datasets'])}")


if __name__ == "__main__":
    main()

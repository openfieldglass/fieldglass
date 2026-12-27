#!/usr/bin/env python3
"""Generate the paged chunk-index fixtures (#2531).

libhdf5 pages a Fixed Array data block that holds more entries than one page,
and an Extensible Array data block, named by a secondary block, that holds
more elements than one page. A dataset's page is 1024 entries
(`H5D_FARRAY_MAX_DBLK_PAGE_NELMTS_BITS` and
`H5D_EARRAY_MAX_DBLOCK_PAGE_NELMTS_BITS`, both 10), which h5py cannot change,
so the files use one-element chunks to reach that count cheaply. A page is
written only when one of its chunks is, so each file leaves some pages
unwritten: their page-init bit is clear and their chunks read as fill.

`hdf5_paged_fixed_array.h5`, two int32 datasets with fill value -1, indexed by
a Fixed Array (fixed shape, `libver="latest"`):

  * `v`, (30, 70) in chunks of (1, 1): 2,100 entries in three pages of 1024,
    1024 and 52. Chunks 0 to 1023 (page 0) and 2048 to 2099 (page 2) are
    written with their linear index; page 1 is not, and reads as -1.
  * `f`, (11, 100) in chunks of (1, 1), through the shuffle filter, so its
    entries carry a size and a filter mask: 1,100 entries in pages of 1024
    and 76. Only page 1 (chunks 1024 to 1099) is written, with 10000 plus
    the linear index; page 0 reads as -1.

`hdf5_paged_extensible_array.h5`, two int32 datasets with fill value -1 and an
unlimited dimension, indexed by an Extensible Array. With the dataset defaults
(4 elements in the index block, data blocks of at least 16, super blocks of at
least 4 data blocks), the first super block whose data blocks pass a page is
super block 13: 64 data blocks of 2048 elements, two pages each, starting at
element 131,060.

  * `e`, (135156,) in chunks of 1: through the first two data blocks of super
    block 13. Elements 0 to 39 are written, and in super block 13 elements
    131060 + 1024 + [0, 5) (data block 0, page 1) and 131060 + 2048 +
    [0, 5) (data block 1, page 0), each with its index. Data block 0's page 0
    and data block 1's page 1 are not written. The page-init bits sit in the
    secondary block, packed across data blocks: bits 1 and 2 of 128.
  * `ef`, (133108,) the same way through the shuffle filter: through data
    block 0 of super block 13. Elements 0 to 39 and 131060 + 1024 + [0, 5)
    are written, with 10000 plus the index.

The builder reads each dataset back with h5py and checks it against those
rules before it keeps the file, and prints the blocks a reader meets.

Run from the repo root (needs `h5py` + `numpy`), under the memory cap:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_paged_chunk_array_fixtures.py
"""
from __future__ import annotations

import sys
from pathlib import Path

import h5py  # type: ignore
import numpy as np

FIXTURES = Path("crates/fieldglass-netcdf/tests/fixtures")
FIXED = FIXTURES / "hdf5_paged_fixed_array.h5"
EXTENSIBLE = FIXTURES / "hdf5_paged_extensible_array.h5"

PAGE = 1024
# The first element of super block 13, the first whose data blocks are paged.
SBLK13 = 131_060
DBLK13 = 2048


def fixed_expected(shape: tuple[int, int], written: list[range], base: int) -> np.ndarray:
    out = np.full(shape[0] * shape[1], -1, dtype="i4")
    for r in written:
        out[r.start:r.stop] = base + np.arange(r.start, r.stop, dtype="i4")
    return out.reshape(shape)


def extensible_expected(n: int, written: list[range], base: int) -> np.ndarray:
    out = np.full(n, -1, dtype="i4")
    for r in written:
        out[r.start:r.stop] = base + np.arange(r.start, r.stop, dtype="i4")
    return out


FA_CASES = {
    "v": ((30, 70), [range(0, PAGE), range(2 * PAGE, 2100)], 0, False),
    "f": ((11, 100), [range(PAGE, 1100)], 10000, True),
}

EA_CASES = {
    "e": (
        SBLK13 + 2 * DBLK13,
        [
            range(0, 40),
            range(SBLK13 + PAGE, SBLK13 + PAGE + 5),
            range(SBLK13 + DBLK13, SBLK13 + DBLK13 + 5),
        ],
        0,
        False,
    ),
    "ef": (
        SBLK13 + DBLK13,
        [range(0, 40), range(SBLK13 + PAGE, SBLK13 + PAGE + 5)],
        10000,
        True,
    ),
}


def write_fixed() -> None:
    with h5py.File(FIXED, "w", libver="latest") as f:
        for name, (shape, written, base, filtered) in FA_CASES.items():
            d = f.create_dataset(
                name,
                shape=shape,
                chunks=(1, 1),
                dtype="i4",
                fillvalue=-1,
                shuffle=filtered,
            )
            flat = np.full(shape[0] * shape[1], -1, dtype="i4")
            want = fixed_expected(shape, written, base).reshape(-1)
            for r in written:
                flat[r.start:r.stop] = want[r.start:r.stop]
            # Write row by row, only the rows a written range touches, and
            # within a row only its written columns, so no other chunk is
            # allocated.
            cols = shape[1]
            for r in written:
                i = r.start
                while i < r.stop:
                    row, col = divmod(i, cols)
                    end = min(r.stop, (row + 1) * cols)
                    d[row, col:col + (end - i)] = flat[i:end]
                    i = end


def write_extensible() -> None:
    with h5py.File(EXTENSIBLE, "w", libver="latest") as f:
        for name, (n, written, base, filtered) in EA_CASES.items():
            d = f.create_dataset(
                name,
                shape=(n,),
                maxshape=(None,),
                chunks=(1,),
                dtype="i4",
                fillvalue=-1,
                shuffle=filtered,
            )
            for r in written:
                d[r.start:r.stop] = base + np.arange(r.start, r.stop, dtype="i4")


def check() -> None:
    with h5py.File(FIXED, "r") as f:
        for name, (shape, written, base, _) in FA_CASES.items():
            got = f[name][...]
            if not np.array_equal(got, fixed_expected(shape, written, base)):
                raise SystemExit(f"{FIXED}: {name} does not read back as built")
            print(f"{FIXED.name}: {name} {f[name].shape} reads back, "
                  f"{int((got != -1).sum())} values written")
    with h5py.File(EXTENSIBLE, "r") as f:
        for name, (n, written, base, _) in EA_CASES.items():
            got = f[name][...]
            if not np.array_equal(got, extensible_expected(n, written, base)):
                raise SystemExit(f"{EXTENSIBLE}: {name} does not read back as built")
            print(f"{EXTENSIBLE.name}: {name} {f[name].shape} reads back, "
                  f"{int((got != -1).sum())} values written")


def report(path: Path) -> None:
    data = path.read_bytes()
    print(f"{path.name}: {len(data)} bytes")
    for sig in (b"FAHD", b"FADB", b"EAHD", b"EAIB", b"EASB", b"EADB"):
        at = data.find(sig)
        while at != -1:
            print(f"  {sig.decode()} at {at}")
            at = data.find(sig, at + 1)


def main() -> int:
    if not FIXTURES.is_dir():
        print("run from the repo root", file=sys.stderr)
        return 1
    write_fixed()
    write_extensible()
    check()
    report(FIXED)
    report(EXTENSIBLE)
    return 0


if __name__ == "__main__":
    sys.exit(main())

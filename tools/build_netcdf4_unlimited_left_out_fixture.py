#!/usr/bin/env python3
"""Build the NetCDF-4 fixtures whose unlimited dimensions a variable left out lengthens (#2491).

netCDF-C (`nc4_find_dim_len`) gives an unlimited dimension the largest extent
of the variables on it, and counts every variable it reads, including the ones
Fieldglass leaves out for their type. It skips a dataset of a type it does not
read, such as a reference, an array or a bit field, so that one does not count.
`netcdf4_unlimited_left_out_variable.nc` holds, each numeric variable being a
`float` with `_FillValue` -999 over `x` of 2:

  * `t`, unlimited with no coordinate: `field(t, x)` of 4 records, a compound
    `cv(t)` of 7 and a string `names(t)` of 6 (the issue's file). netCDF-C
    reads `t` as 7;
  * `u`: `on_u(u, x)` of 2 and an enum `e(u)` of 5. `u` is 5;
  * `w`: `on_w(w, x)` of 2 and a vlen `vl(w)` of 6. `w` is 6;
  * `o`: `on_o(o, x)` of 2 and an opaque `op(o)` of 3, made by h5py 3.16.0
    and attached to `o`. `o` is 3;
  * `r`: `on_r(r, x)` of 2, and three datasets of 9 made by h5py and attached
    to `r`: a reference `ref`, an array `arr` and a bit field `bits`. netCDF-C
    skips all three, so `r` is 2;
  * `n`: `on_n(n, x)` of 2 and a compound `g/cn(n)` of 4 in a nested group.
    `n` is 4;
  * `q`: `on_q(q, x)` of 2 and a string coordinate `stn(stn, q)` of 5, `stn`
    being fixed at 2. `q` is 5;
  * `s`: `on_s(s, x)` of 2, and five datasets of 6 made by h5py and attached
    to `s`, each with a part of a user-defined type the file does not
    commit: a vlen of a compound `vc`, a compound with a compound member
    `nest`, a compound with an enum member `ce`, a compound with a vlen
    member `cvl` and a vlen of an enum `ve`. netCDF-C resolves such a part
    only through a type it has already read, a committed one, so it skips
    all five and `s` is 2;
  * `p` and `m`: `on_p(p, x)` and `on_m(m, x)` of 2, and a dataset on each
    made by h5py whose part equals a type netCDF-C committed: a vlen of
    `pair`, `vp(p)` of 8, and a compound with a `ragged` member, `cr(m)` of
    3. netCDF-C reads both, so `p` is 8 and `m` is 3;
  * `k`, `be` and `ro`: `on_k`, `on_be` and `on_ro` (each `(dim, x)` of 2),
    and an h5py vlen of 6 on each, whose base differs from a committed type
    as stored but not, for two of them, as netCDF-C compares types (by their
    native forms). On `k`, `vk` is a vlen of the packed `{a: i1, b: f4}`,
    which netCDF4-python commits as `packed` laid out aligned; on `be`, `vbe`
    is a vlen of `pair` in big-endian order. netCDF-C reads both, so `k` and
    `be` are 6. On `ro`, `vro` is a vlen of `pair` with its members stored
    in the order `b`, `a`, which the native compound lays out again in that
    order, so it is not `pair`: netCDF-C skips it and `ro` is 2;
  * `h`: `on_h(h, x)` of 2 and an h5py vlen `vh` of 6 of `{a: f2, b: i4}`.
    A 2-byte float is native half precision in a libhdf5 built with
    `_Float16`, as the oracle's is, not `pair`'s `float`, so netCDF-C skips
    it and `h` is 2.

`netcdf4_unlimited_left_out_unread_list.nc` holds `t`, unlimited with no
coordinate, with `field(t, x)` of 2 records, and four compounds of 9 records
whose `DIMENSION_LIST` h5py rewrites so that it cannot be read:

  * `not_a_list`: an `int` attribute in its place;
  * `itself`: a list naming the dataset itself, which is no dimension scale;
  * `too_many`: three axes on a dataset of one, each naming `t`;
  * `on_fixed`: one axis naming `x`, of 2, on a dataset of 9.

Beside them, h5py adds `wide(t, x)`, a compound of 8 by 3 attached to `t`
and `x`, with no `_Netcdf4Coordinates`: its second axis is 3 long, and `x`
is 2. None of the five is counted, so `t` is 2.

Run from the repo root (needs netCDF4 and h5py; the files were built with
netCDF4-python 1.7.4, netCDF-C 4.9.3, libhdf5 1.14.6 and h5py 3.16.0), under a
memory cap as every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf4_unlimited_left_out_fixture.py

`netcdf4_unlimited_left_out_nofill.nc` holds `t`, unlimited, with a
coordinate `t(t)` of 4 records, `nofill(t, x)`, a `float` over `x` (2) of 4
records written
with `fill_value=False` (netCDF-C's `NC_NOFILL`), and a compound `cv(t)` of
7. `t` is 7, and the records of `t` and `nofill` past their 4 are no data,
which netCDF4-python masks.

It prints what netCDF-C reads of each file, and netCDF4-python's values of
`t` and `nofill`.
"""
from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

import h5py
import netCDF4
import numpy as np
from h5py import h5d, h5p, h5s, h5t

DIR = Path("crates/fieldglass-netcdf/tests/fixtures")
PATH = DIR / "netcdf4_unlimited_left_out_variable.nc"
UNREAD = DIR / "netcdf4_unlimited_left_out_unread_list.nc"
NOFILL = DIR / "netcdf4_unlimited_left_out_nofill.nc"
FILL = np.float32(-999)
PAIR = np.dtype([("a", "f4"), ("b", "i4")])
# Parts of types the file commits nothing equal to.
LATLON = np.dtype([("lat", "f8"), ("lon", "f8")])
LEVEL = h5py.enum_dtype({"lo": 0, "hi": 1}, basetype="i1")
# A compound netCDF4-python commits aligned, and `pair` stored otherwise.
PACKED = np.dtype([("a", "i1"), ("b", "<f4")])
PAIR_BE = np.dtype([("a", ">f4"), ("b", ">i4")])
PAIR_HALF = np.dtype([("a", "<f2"), ("b", "<i4")])
PAIR_BA = np.dtype(
    {"names": ["b", "a"], "formats": ["<i4", "<f4"], "offsets": [4, 0], "itemsize": 8}
)


def field(f: netCDF4.Dataset, name: str, dim: str, records: int) -> None:
    v = f.createVariable(name, "f4", (dim, "x"), fill_value=FILL)
    v[0:records] = np.arange(records * 2, dtype="f4").reshape(records, 2)


def pairs(n: int) -> np.ndarray:
    data = np.zeros(n, dtype=PAIR)
    data["a"] = np.arange(n)
    data["b"] = np.arange(n) * 10
    return data


def attached(h: h5py.File, name: str, tid: h5t.TypeID, n: int, scale: str) -> None:
    """A dataset of `n` elements of type `tid`, extensible, attached to `scale`."""
    space = h5s.create_simple((n,), (h5s.UNLIMITED,))
    dcpl = h5p.create(h5p.DATASET_CREATE)
    dcpl.set_chunk((4,))
    # No modification times, so the file is the same on every run.
    dcpl.set_obj_track_times(False)
    h5d.create(h.id, name.encode(), tid, space, dcpl=dcpl)
    h[name].dims[0].attach_scale(h[scale])


MASK = 0xFFFFFFFF


def _rot(x: int, k: int) -> int:
    return ((x << k) | (x >> (32 - k))) & MASK


def lookup3(data: bytes, initval: int = 0) -> int:
    """Bob Jenkins' lookup3 `hashlittle`, the checksum HDF5 writes."""
    length = len(data)
    a = b = c = (0xDEADBEEF + length + initval) & MASK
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


def untimed(path: Path) -> None:
    """Zero the times netCDF-C stamps on each committed datatype's header.

    netCDF-C commits a compound, enum or vlen type as a named datatype, whose
    version 2 object header stores its access, modification, change and
    birth times, so the file would differ on every run. Each is set to 0 and
    the header's checksum written again (HDF5 file format specification 4.0,
    IV.A.1.b "Version 2 Object Header"). Nothing else changes.
    """
    with h5py.File(path, "r") as h:
        addresses = []
        h.visititems(
            lambda _, obj: addresses.append(h5py.h5o.get_info(obj.id).addr)
            if isinstance(obj, h5py.Datatype)
            else None
        )
    data = bytearray(path.read_bytes())
    for at in addresses:
        assert data[at:at + 4] == b"OHDR" and data[at + 4] == 2, at
        flags = data[at + 5]
        if not flags & 0x20:
            continue
        times = at + 6
        size_at = times + 16 + (4 if flags & 0x10 else 0)
        width = 1 << (flags & 0x03)
        chunk = int.from_bytes(data[size_at:size_at + width], "little")
        end = size_at + width + chunk
        assert lookup3(bytes(data[at:end])) == int.from_bytes(data[end:end + 4], "little"), at
        data[times:times + 16] = bytes(16)
        data[end:end + 4] = lookup3(bytes(data[at:end])).to_bytes(4, "little")
    path.write_bytes(bytes(data))


# What netCDF-C reads of a file, in a process of its own: it crashes on some
# lists that cannot be read, and that is its answer too.
READ = """
import sys, netCDF4
with netCDF4.Dataset(sys.argv[1]) as f:
    shapes = {}
    def walk(g, prefix):
        for name, v in g.variables.items():
            shapes[prefix + name] = v.shape
        for name, sub in g.groups.items():
            walk(sub, prefix + name + "/")
    walk(f, "")
    print("  netCDF-C dimensions", {name: len(d) for name, d in f.dimensions.items()})
    print("  netCDF-C variables", shapes)
"""


def report(path: Path) -> None:
    print(f"{path.name} ({path.stat().st_size} B)")
    read = subprocess.run(
        [sys.executable, "-I", "-W", "ignore", "-c", READ, str(path)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    if read.returncode == 0:
        print(read.stdout, end="")
    else:
        last = read.stderr.strip().splitlines()[-1:] or ["no message"]
        print(f"  netCDF-C fails, exit {read.returncode}: {last[0]}")


def main() -> int:
    with netCDF4.Dataset(PATH, "w", format="NETCDF4") as f:
        for dim in ["t", "u", "w", "o", "r", "n", "q", "s", "p", "m", "k", "be", "ro", "h"]:
            f.createDimension(dim, None)
        f.createDimension("x", 2)
        f.createDimension("stn", 2)
        pair = f.createCompoundType(PAIR, "pair")
        etype = f.createEnumType("u1", "flag", {"off": 0, "on": 1})
        vtype = f.createVLType("i4", "ragged")

        field(f, "field", "t", 4)
        cv = f.createVariable("cv", pair, ("t",))
        cv[0:7] = pairs(7)
        names = f.createVariable("names", str, ("t",))
        names[0:6] = np.array(["a", "bb", "c", "dd", "e", "ff"], dtype=object)

        field(f, "on_u", "u", 2)
        e = f.createVariable("e", etype, ("u",))
        e[0:5] = np.array([0, 1, 1, 0, 1], dtype="u1")

        field(f, "on_w", "w", 2)
        vl = f.createVariable("vl", vtype, ("w",))
        for i in range(6):
            vl[i] = np.arange(i + 1, dtype="i4")

        field(f, "on_o", "o", 2)
        field(f, "on_r", "r", 2)

        field(f, "on_n", "n", 2)
        g = f.createGroup("g")
        g_pair = g.createCompoundType(PAIR, "pair")
        cn = g.createVariable("cn", g_pair, ("n",))
        cn[0:4] = pairs(4)

        field(f, "on_q", "q", 2)
        stn = f.createVariable("stn", str, ("stn", "q"))
        stn[:, 0:5] = np.array([["s"] * 5, ["t"] * 5], dtype=object)

        field(f, "on_s", "s", 2)
        field(f, "on_p", "p", 2)
        field(f, "on_m", "m", 2)
        f.createCompoundType(PACKED, "packed")
        for dim in ["k", "be", "ro", "h"]:
            field(f, f"on_{dim}", dim, 2)

    with h5py.File(PATH, "r+") as h:
        attached(h, "op", h5t.py_create(np.dtype("V4")), 3, "o")
        attached(h, "ref", h5t.STD_REF_OBJ.copy(), 9, "r")
        attached(h, "arr", h5t.py_create(np.dtype("(2,)f4")), 9, "r")
        attached(h, "bits", h5t.STD_B8LE.copy(), 9, "r")
        for name, dtype in [
            ("vc", h5py.vlen_dtype(LATLON)),
            ("nest", np.dtype([("p", LATLON), ("c", "i4")])),
            ("ce", np.dtype([("e", LEVEL), ("c", "i4")])),
            ("cvl", np.dtype([("v", h5py.vlen_dtype("i2")), ("c", "i4")])),
            ("ve", h5py.vlen_dtype(LEVEL)),
        ]:
            attached(h, name, h5t.py_create(dtype, logical=True), 6, "s")
        attached(h, "vp", h5t.py_create(h5py.vlen_dtype(PAIR), logical=True), 8, "p")
        ragged = np.dtype([("v", h5py.vlen_dtype("i4")), ("c", "i4")])
        attached(h, "cr", h5t.py_create(ragged, logical=True), 3, "m")
        for name, dtype, dim in [("vk", PACKED, "k"), ("vbe", PAIR_BE, "be"), ("vro", PAIR_BA, "ro"), ("vh", PAIR_HALF, "h")]:
            attached(h, name, h5t.py_create(h5py.vlen_dtype(dtype), logical=True), 6, dim)
    untimed(PATH)
    report(PATH)

    unread_lists(UNREAD, [*UNREAD_CASES, WIDE])
    report(UNREAD)
    # netCDF-C crashes on the whole file, so each case is also read alone.
    with tempfile.TemporaryDirectory() as tmp:
        for case in [*UNREAD_CASES, WIDE]:
            alone = Path(tmp) / f"{case}.nc"
            unread_lists(alone, [case])
            report(alone)

    with netCDF4.Dataset(NOFILL, "w", format="NETCDF4") as f:
        f.createDimension("t", None)
        f.createDimension("x", 2)
        pair = f.createCompoundType(PAIR, "pair")
        t = f.createVariable("t", "f8", ("t",))
        t[0:4] = np.arange(4, dtype="f8")
        nofill = f.createVariable("nofill", "f4", ("t", "x"), fill_value=False)
        nofill[0:4] = np.arange(8, dtype="f4").reshape(4, 2) + 10
        cv = f.createVariable("cv", pair, ("t",))
        cv[0:7] = pairs(7)
    untimed(NOFILL)
    report(NOFILL)
    report_values(NOFILL)
    return 0


VALUES = """
import sys, netCDF4
with netCDF4.Dataset(sys.argv[1]) as f:
    for name in ["t", "nofill"]:
        print(f"  netCDF4-python {name}", f[name][:].tolist())
"""


def report_values(path: Path) -> None:
    read = subprocess.run(
        [sys.executable, "-I", "-W", "ignore", "-c", VALUES, str(path)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    print(read.stdout, end="")


# Each compound of `netcdf4_unlimited_left_out_unread_list.nc` whose list is
# rewritten, with the datasets its axes name (`None`: no list at all, an
# `int` in its place).
UNREAD_CASES = {
    "not_a_list": None,
    "itself": ["itself"],
    "too_many": ["t", "t", "t"],
    "on_fixed": ["x"],
}
# The dataset h5py adds on a fixed axis of another length.
WIDE = "wide"


def unread_lists(path: Path, cases: list[str] | dict) -> None:
    """`t` with `field(t, x)` of 2 records and each compound of `cases`, of 9."""
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("t", None)
        f.createDimension("x", 2)
        pair = f.createCompoundType(PAIR, "pair")
        field(f, "field", "t", 2)
        for name in cases:
            if name == WIDE:
                continue
            v = f.createVariable(name, pair, ("t",))
            v[0:9] = pairs(9)
    lists = h5py.vlen_dtype(h5py.ref_dtype)
    with h5py.File(path, "r+") as h:
        for name in cases:
            if name == WIDE:
                continue
            targets = UNREAD_CASES[name]
            del h[name].attrs["DIMENSION_LIST"]
            if targets is None:
                h[name].attrs.create("DIMENSION_LIST", np.int32(5))
                continue
            refs = np.empty(len(targets), dtype=lists)
            for i, target in enumerate(targets):
                refs[i] = np.array([h[target].ref], dtype=h5py.ref_dtype)
            h[name].attrs.create("DIMENSION_LIST", refs, dtype=lists)
        if WIDE in cases:
            space = h5s.create_simple((8, 3), (h5s.UNLIMITED, 3))
            dcpl = h5p.create(h5p.DATASET_CREATE)
            dcpl.set_chunk((4, 3))
            dcpl.set_obj_track_times(False)
            h5d.create(h.id, WIDE.encode(), h5t.py_create(PAIR), space, dcpl=dcpl)
            h[WIDE].dims[0].attach_scale(h["t"])
            h[WIDE].dims[1].attach_scale(h["x"])
    untimed(path)


if __name__ == "__main__":
    raise SystemExit(main())

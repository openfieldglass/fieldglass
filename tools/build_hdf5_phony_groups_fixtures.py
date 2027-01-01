#!/usr/bin/env python3
"""Build the netCDF-C phony-dimension fixtures and their oracles (#2752).

netCDF-C gives each axis of a dataset with no dimension scales attached an
anonymous dimension, ``phony_dim_N`` (``create_phony_dims`` in
``libhdf5/hdf5open.c``). It does that per group, numbers the dimensions it
invents across the whole file from the next dimension id, and puts an axis
on a dimension of its own group that already has its length, a real one
included. Each file below pins one part of that rule:

  * ``hdf5_phony_groups.h5``: no scales at all, in nested groups. ``a`` (3)
    in the root, ``b`` (5) and ``c`` (3) in ``/g``, ``d`` (3 x 4) in
    ``/g/h``. netCDF-C visits each group's child groups before its own
    variables (``rec_match_dimscales``), so ``d`` is ``phony_dim_0``,
    ``phony_dim_1``, ``b`` and ``c`` are ``phony_dim_2`` and ``phony_dim_3``
    and ``a`` is ``phony_dim_4``: ``c`` and ``a`` do not share ``d``'s axis
    of 3, as each is in another group.
  * ``hdf5_phony_beside_scales.h5``: a scale ``x`` (4) with ``v`` on it, and
    ``w`` (4) and ``z`` (3 x 5) with no scales. ``w`` is put on ``x``, and
    ``z``'s axes are numbered from 1, past ``x``'s id.
  * ``hdf5_phony_join_rules.h5``: in the root, an unlimited coordinate
    variable ``t`` (3 written), ``s`` (unlimited, 3, no scale), which is put
    on it, ``f`` (fixed, 3), which is not, ``u`` (unlimited, 4) and ``b``
    (fixed, 4), which get a dimension each, a pure unlimited dimension
    ``p`` holding 2 records, which ``e`` (unlimited, 2) is not put on, as
    netCDF-C reads ``p`` as 0 long, and a fixed scale ``x`` (5) with a
    ``_Netcdf4Dimid`` of 9. netCDF-C reads the root's scales before
    ``/g``'s, so ``p`` is id 0, ``t`` 1, ``x`` 9, and ``/g``'s ``a`` and
    ``c`` 10 and 11, and the anonymous axes are numbered from 12. In
    ``/g``, scales ``a`` and ``c`` (4 each), and with no scales ``m``
    (4 x 4 x 4), ``n`` (5), ``q`` (4 x 4) and ``w`` (4). An axis takes the
    first scale of its group in name order that it does not already use,
    and ``n`` is not put on the root's ``x``.
  * ``netcdf4_phony_past_dimids.nc``: written by netCDF-C, with ``x`` (4),
    ``y`` (3) and an unlimited ``t`` (``tv`` written for 3 records), then
    ``q`` (4), ``r`` (5) and ``s`` (unlimited, 3) added by ``h5py`` with no
    scales. ``q`` is put on ``x``. ``r`` and ``s`` are numbered past the
    largest ``_Netcdf4Dimid``. ``s`` is not put on ``t``: netCDF-C sets a
    pure dimension's length as it reads its scale, before any variable on
    it, so ``t`` is 0 long when the axes are matched.
  * ``netcdf4_phony_creation_order.nc``: written by netCDF-C, whose groups
    track the creation order of their links, with ``y`` (2) made before
    ``x`` (2), ``v`` on them, and groups ``z`` then ``a``; then, by h5py,
    ``sf`` (2 x 2), ``q`` (5) then ``p`` (6) in the root, and ``k`` (7) in
    each group. netCDF-C reads such a group in creation order, so ``sf``
    is on (``y``, ``x``), ``z``'s ``k`` is numbered before ``a``'s, and
    ``q`` before ``p``.
  * ``netcdf4_phony_scale_first_axis.nc``: written by netCDF-C, with ``x``
    (4) and an unlimited ``time``, and a coordinate variable ``x`` on
    (``x``, ``time``), whose scale can grow on its second axis only; then
    ``w`` (4), by h5py. netCDF-C takes a scale's length and whether it can
    grow from its first axis, so ``x`` is fixed and ``w`` is on it.
  * ``hdf5_phony_unordered_links.h5``: by h5py, a root that tracks the
    creation order of its links, with a scale ``x`` (2) made before ``v``
    (2), which has no scale. Then ``v``'s link message is patched to state
    no creation order, which libhdf5 never writes: its flag bit 2 is
    cleared, the 8-byte field taken out and 8 zero bytes put at the end of
    the message, which keeps its size, and the header's checksum is
    remade. libhdf5 reads the missing order as 0, the order ``x`` has too,
    so which of the two it visits first is not defined. Fieldglass reads
    such a group by name, puts ``v`` on ``phony_dim_1`` and not on ``x``,
    and reports it. netCDF-C puts ``v`` on ``x``.

The sibling ``<name>.oracle.json`` is what netCDF4-python reads back: each
group's dimensions, with their lengths and whether they are unlimited, and
each variable's dimensions.

Run from the repo root (needs ``h5py``, ``netCDF4`` and ``numpy``), under a
memory limit as every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_hdf5_phony_groups_fixtures.py
"""

from __future__ import annotations

import json
import struct
import sys
from pathlib import Path

import h5py
import netCDF4
import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from build_hdf5_fixed_array_count_fixture import lookup3  # noqa: E402

FIXTURES_DIR = Path("crates/fieldglass-netcdf/tests/fixtures")
# The `NAME` netCDF-C gives a dimension scale with no coordinate variable,
# before the length it pads to ten places.
PURE_DIMENSION = "This is a netCDF dimension but not a netCDF variable."
# The fixed libver keeps the bytes stable across h5py releases.
LIBVER = ("earliest", "v108")


def values(*shape: int) -> np.ndarray:
    """1, 2, 3, ... in the shape given, so every read has a known answer."""
    return np.arange(1, int(np.prod(shape)) + 1, dtype="f4").reshape(shape)


def scale(group: h5py.Group, name: str, length: int, **kwargs) -> h5py.Dataset:
    axis = group.create_dataset(name, data=values(length), **kwargs)
    axis.make_scale(name)
    return axis


def groups(f: h5py.File) -> None:
    f.create_dataset("a", data=values(3))
    g = f.create_group("g")
    g.create_dataset("b", data=values(5))
    g.create_dataset("c", data=values(3))
    h = g.create_group("h")
    h.create_dataset("d", data=values(3, 4))


def beside_scales(f: h5py.File) -> None:
    x = scale(f, "x", 4)
    v = f.create_dataset("v", data=values(4))
    v.dims[0].attach_scale(x)
    f.create_dataset("w", data=values(4))
    f.create_dataset("z", data=values(3, 5))


def join_rules(f: h5py.File) -> None:
    growing = {"maxshape": (None,), "chunks": (2,)}
    scale(f, "t", 3, **growing)
    f.create_dataset("s", data=values(3), **growing)
    f.create_dataset("f", data=values(3))
    f.create_dataset("u", data=values(4), **growing)
    f.create_dataset("b", data=values(4))
    # A pure dimension, as netCDF-C writes one, holding 2 records: netCDF-C
    # reads it as 0 long, so the unlimited ``e`` of 2 is not put on it.
    p = f.create_dataset("p", data=np.zeros(2, dtype="f4"), **growing)
    p.make_scale(PURE_DIMENSION + f"{2:10d}")
    f.create_dataset("e", data=values(2), **growing)
    x = scale(f, "x", 5)
    # A netCDF writer's id, out of step with the scales' count: netCDF-C
    # numbers anonymous axes past it.
    x.attrs.create("_Netcdf4Dimid", 9, dtype="i4")
    g = f.create_group("g")
    scale(g, "a", 4)
    scale(g, "c", 4)
    g.create_dataset("m", data=values(4, 4, 4))
    g.create_dataset("n", data=values(5))
    g.create_dataset("q", data=values(4, 4))
    g.create_dataset("w", data=values(4))


def past_dimids(path: Path) -> None:
    with netCDF4.Dataset(path, "w") as nc:
        nc.createDimension("x", 4)
        nc.createDimension("y", 3)
        nc.createDimension("t", None)
        nc.createVariable("v", "f4", ("y", "x"))[:] = values(3, 4)
        nc.createVariable("tv", "f4", ("t",))[0:3] = values(3)
    with h5py.File(path, "a", libver=LIBVER) as f:
        f.create_dataset("q", data=values(4))
        f.create_dataset("r", data=values(5))
        f.create_dataset("s", data=values(3), maxshape=(None,), chunks=(2,))


def creation_order(path: Path) -> None:
    with netCDF4.Dataset(path, "w") as nc:
        nc.createDimension("y", 2)
        nc.createDimension("x", 2)
        nc.createVariable("v", "f4", ("y", "x"))[:] = values(2, 2)
        nc.createGroup("z")
        nc.createGroup("a")
    with h5py.File(path, "a", libver=LIBVER) as f:
        f.create_dataset("sf", data=values(2, 2))
        f.create_dataset("q", data=values(5))
        f.create_dataset("p", data=values(6))
        f["z"].create_dataset("k", data=values(7))
        f["a"].create_dataset("k", data=values(7))


def scale_first_axis(path: Path) -> None:
    with netCDF4.Dataset(path, "w") as nc:
        nc.createDimension("x", 4)
        nc.createDimension("time", None)
        nc.createVariable("x", "f4", ("x", "time"))[:, 0:2] = values(4, 2)
    with h5py.File(path, "a", libver=LIBVER) as f:
        f.create_dataset("w", data=values(4))


def unordered_links(path: Path) -> None:
    with h5py.File(path, "w", libver=LIBVER, track_order=True) as f:
        scale(f, "x", 2)
        f.create_dataset("v", data=values(2))
        root = h5py.h5o.get_info(f.id).addr
    raw = bytearray(path.read_bytes())
    assert raw[root : root + 4] == b"OHDR", hex(root)
    flags = raw[root + 5]
    pos = root + 6 + (16 if flags & 0x20 else 0) + (4 if flags & 0x10 else 0)
    width = 1 << (flags & 0x03)
    size = int.from_bytes(raw[pos : pos + width], "little")
    pos += width
    end = pos + size
    header = 6 if flags & 0x04 else 4
    patched = 0
    while pos + header <= end:
        mtype, msize = raw[pos], struct.unpack_from("<H", raw, pos + 1)[0]
        body = pos + header
        # A Link message (6): version 1, flags, then the creation order when
        # flag bit 2 is set, the name's length and the name.
        if mtype == 6 and raw[body + 1] & 0x04:
            link_flags = raw[body + 1]
            assert not link_flags & 0x18, link_flags
            at = body + 10
            length = int.from_bytes(raw[at : at + (1 << (link_flags & 3))], "little")
            name = bytes(raw[at + (1 << (link_flags & 3)) :][:length])
            if name == b"v":
                rest = raw[body + 10 : body + msize]
                raw[body + 1] = link_flags & ~0x04
                raw[body + 2 : body + msize] = rest + bytes(8)
                patched += 1
        pos = body + msize
    assert patched == 1, patched
    struct.pack_into("<I", raw, end, lookup3(bytes(raw[root:end])))
    path.write_bytes(bytes(raw))


def written_by_h5py(build):
    def write(path: Path) -> None:
        with h5py.File(path, "w", libver=LIBVER) as f:
            build(f)

    return write


FIXTURES = {
    "hdf5_phony_groups.h5": written_by_h5py(groups),
    "hdf5_phony_beside_scales.h5": written_by_h5py(beside_scales),
    "hdf5_phony_join_rules.h5": written_by_h5py(join_rules),
    "netcdf4_phony_past_dimids.nc": past_dimids,
    "netcdf4_phony_creation_order.nc": creation_order,
    "netcdf4_phony_scale_first_axis.nc": scale_first_axis,
    "hdf5_phony_unordered_links.h5": unordered_links,
}


def listed(group: netCDF4.Group) -> list[dict]:
    out = [
        {
            "path": group.path,
            "dimensions": [
                {
                    "name": name,
                    "length": len(dim),
                    "unlimited": dim.isunlimited(),
                }
                for name, dim in group.dimensions.items()
            ],
            "variables": [
                {"name": name, "dimensions": list(var.dimensions)}
                for name, var in group.variables.items()
            ],
        }
    ]
    for child in group.groups.values():
        out.extend(listed(child))
    return out


def oracle(path: Path) -> dict:
    source = (
        f"netCDF4 {netCDF4.__version__} "
        f"(libnetcdf {netCDF4.__netcdf4libversion__}, "
        f"HDF5 {netCDF4.__hdf5libversion__})"
    )
    with netCDF4.Dataset(path, "r") as f:
        return {"source": source, "groups": listed(f)}


def main() -> int:
    if not FIXTURES_DIR.is_dir():
        raise SystemExit("run from the repo root")
    for name, build in FIXTURES.items():
        path = FIXTURES_DIR / name
        build(path)
        data = oracle(path)
        (FIXTURES_DIR / f"{name}.oracle.json").write_text(
            json.dumps(data, indent=2) + "\n", encoding="utf-8"
        )
        print(f"wrote {path} ({path.stat().st_size} B) + oracle [{data['source']}]")
    print(f"h5py {h5py.__version__} (HDF5 {h5py.version.hdf5_version})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

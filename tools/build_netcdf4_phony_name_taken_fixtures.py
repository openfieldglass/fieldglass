#!/usr/bin/env python3
"""Build the taken-phony-name fixtures and their netCDF-C oracles (#2640).

A dataset with no dimension scales attached is put on anonymous axes, which
netCDF-C names ``phony_dim_N``. A dimension scale can already have one of
those names. Before #2640 the reader handed the same name out again, so one
group listed two dimensions called ``phony_dim_0`` of different lengths, and
a variable on the anonymous one read past its end.

Each file is written with ``h5py``, the way a plain HDF5 writer leaves a file
(scales made with ``make_scale``, nothing netCDF-specific):

  * ``netcdf4_phony_name_taken.nc``: a scale ``phony_dim_0`` of 7 values,
    ``a`` (7) attached to it, and ``b`` (5 x 4, values 0 to 19) with no
    scales;
  * ``netcdf4_phony_name_taken_in_child.nc``: the same scale and ``a`` in the
    root group, and ``b`` in the child group ``/g``;
  * ``netcdf4_phony_name_taken_by_child.nc``: the scale and ``a`` in ``/g``,
    and ``b`` in the root group;
  * ``netcdf4_phony_name_taken_ahead.nc``: a scale ``phony_dim_1`` of 7
    values, ``a`` on it, and ``b`` in the root group. netCDF-C numbers
    ``b``'s first axis ``phony_dim_1`` as well, so its root group has two
    dimensions of that name. netCDF4-python keys dimensions by name and
    fails to open the file;
  * ``netcdf4_phony_name_taken_same_length.nc``: a scale ``phony_dim_0`` of
    5 values, ``a`` (5) on it, and ``c`` (5 x 4 x 3, values 0 to 59) with no
    scales, whose first axis has the scale's length. netCDF-C puts that
    axis on the scale's own dimension.

The sibling ``<name>.oracle.json`` is what netCDF4-python reads back: each
group's dimensions and each variable's dimensions, or the error it raised.
When it raises, the oracle also holds what libnetcdf itself gives for the
root group, called through ``ctypes``: each dimension's id, name and
length, and each variable's dimension ids.

Run from the repo root (needs ``h5py``, ``netCDF4`` and ``numpy``), under a
memory limit as every HDF5 fixture builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf4_phony_name_taken_fixtures.py
"""

from __future__ import annotations

import ctypes
import json
from pathlib import Path

import h5py
import netCDF4
import numpy as np

FIXTURES_DIR = Path("crates/fieldglass-netcdf/tests/fixtures")


def scale(group: h5py.Group, name: str, length: int) -> h5py.Dataset:
    axis = group.create_dataset(name, data=np.arange(length, dtype="f4"))
    axis.make_scale(name)
    return axis


def on_scale(group: h5py.Group, axis: h5py.Dataset) -> None:
    a = group.create_dataset("a", data=np.arange(7, dtype="f4") + 100)
    a.dims[0].attach_scale(axis)


def unattached(group: h5py.Group) -> None:
    group.create_dataset("b", data=np.arange(20, dtype="f4").reshape(5, 4))


def flat(f: h5py.File) -> None:
    on_scale(f, scale(f, "phony_dim_0", 7))
    unattached(f)


def in_child(f: h5py.File) -> None:
    on_scale(f, scale(f, "phony_dim_0", 7))
    unattached(f.create_group("g"))


def by_child(f: h5py.File) -> None:
    g = f.create_group("g")
    on_scale(g, scale(g, "phony_dim_0", 7))
    unattached(f)


def ahead(f: h5py.File) -> None:
    on_scale(f, scale(f, "phony_dim_1", 7))
    unattached(f)


def same_length(f: h5py.File) -> None:
    axis = scale(f, "phony_dim_0", 5)
    a = f.create_dataset("a", data=np.arange(5, dtype="f4") + 100)
    a.dims[0].attach_scale(axis)
    f.create_dataset("c", data=np.arange(60, dtype="f4").reshape(5, 4, 3))


FIXTURES = {
    "netcdf4_phony_name_taken.nc": flat,
    "netcdf4_phony_name_taken_in_child.nc": in_child,
    "netcdf4_phony_name_taken_by_child.nc": by_child,
    "netcdf4_phony_name_taken_ahead.nc": ahead,
    "netcdf4_phony_name_taken_same_length.nc": same_length,
}


def groups(group: netCDF4.Group) -> list[dict]:
    listed = [
        {
            "path": group.path,
            "dimensions": [
                {"name": name, "length": len(dim)}
                for name, dim in group.dimensions.items()
            ],
            "variables": [
                {"name": name, "dimensions": list(var.dimensions)}
                for name, var in group.variables.items()
            ],
        }
    ]
    for child in group.groups.values():
        listed.extend(groups(child))
    return listed


def libnetcdf_root(path: Path) -> dict:
    """The root group as libnetcdf gives it, past netCDF4-python's
    name-keyed dictionaries: the library netCDF4 itself loads."""
    libs = Path(netCDF4.__file__).parent.parent / "netcdf4.libs"
    (found,) = sorted(libs.glob("libnetcdf-*.so*"))
    nc = ctypes.CDLL(str(found))

    def check(status: int) -> None:
        if status != 0:
            raise RuntimeError(nc.nc_strerror(status))

    nc.nc_strerror.restype = ctypes.c_char_p
    ncid = ctypes.c_int()
    check(nc.nc_open(str(path).encode(), 0, ctypes.byref(ncid)))
    try:
        ndims = ctypes.c_int()
        check(nc.nc_inq_dimids(ncid, ctypes.byref(ndims), None, 0))
        dimids = (ctypes.c_int * ndims.value)()
        check(nc.nc_inq_dimids(ncid, ctypes.byref(ndims), dimids, 0))
        dimensions = []
        for dimid in dimids:
            name = ctypes.create_string_buffer(257)
            length = ctypes.c_size_t()
            check(nc.nc_inq_dim(ncid, dimid, name, ctypes.byref(length)))
            dimensions.append(
                {"id": dimid, "name": name.value.decode(), "length": length.value}
            )
        nvars = ctypes.c_int()
        check(nc.nc_inq_nvars(ncid, ctypes.byref(nvars)))
        variables = []
        for varid in range(nvars.value):
            name = ctypes.create_string_buffer(257)
            ndim = ctypes.c_int()
            check(nc.nc_inq_varname(ncid, varid, name))
            check(nc.nc_inq_varndims(ncid, varid, ctypes.byref(ndim)))
            ids = (ctypes.c_int * max(ndim.value, 1))()
            check(nc.nc_inq_vardimid(ncid, varid, ids))
            variables.append(
                {"name": name.value.decode(), "dimids": list(ids[: ndim.value])}
            )
    finally:
        nc.nc_close(ncid)
    return {"dimensions": dimensions, "variables": variables}


def oracle(path: Path) -> dict:
    source = (
        f"netCDF4 {netCDF4.__version__} "
        f"(libnetcdf {netCDF4.__netcdf4libversion__}, "
        f"HDF5 {netCDF4.__hdf5libversion__})"
    )
    try:
        with netCDF4.Dataset(path, "r") as f:
            return {"source": source, "groups": groups(f)}
    except Exception as e:  # noqa: BLE001 - the failure is the oracle's answer
        return {
            "source": source,
            "error": f"{type(e).__name__}: {e}",
            "libnetcdf_root": libnetcdf_root(path),
        }


def main() -> int:
    if not FIXTURES_DIR.is_dir():
        raise SystemExit("run from the repo root")
    for name, build in FIXTURES.items():
        path = FIXTURES_DIR / name
        # The fixed libver keeps the bytes stable across h5py releases.
        with h5py.File(path, "w", libver=("earliest", "v108")) as f:
            build(f)
        data = oracle(path)
        (FIXTURES_DIR / f"{name}.oracle.json").write_text(
            json.dumps(data, indent=2) + "\n", encoding="utf-8"
        )
        print(f"wrote {path} ({path.stat().st_size} B) + oracle [{data['source']}]")
    print(f"h5py {h5py.__version__} (HDF5 {h5py.version.hdf5_version})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

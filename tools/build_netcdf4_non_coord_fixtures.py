#!/usr/bin/env python3
"""Build the `_nc4_non_coord_` fixtures, their netCDF-C oracles and their
kerchunk references (#2768).

netCDF-C stores a variable that is named like one of its group's
dimensions, but is not that dimension's coordinate variable, under the HDF5
name `_nc4_non_coord_<name>`, since the dimension's scale already has the
name (`libhdf5/hdf5var.c`, `give_var_secret_name`). On reading, it takes
the prefix off any dataset name that is longer than it
(`libhdf5/hdf5open.c`, `read_var`), in any HDF5 file it opens. This
writes:

  * `netcdf4_non_coord_named_dims.nc`, NetCDF-4 from netCDF4-python, a
    curvilinear grid whose longitude is named after its last dimension:
    dimensions `time` (2), `y` (3) and `x` (4), the two-dimensional
    `lat(y, x)` and `x(y, x)` (stored as `_nc4_non_coord_x`, in
    `degrees_east`, with a `missing_value` of `"-999"` stated as text, so
    a finding names it), and `v(time, y, x)` whose `coordinates` is
    `"lat x"`.
    The group `g` holds the dimension `z` (2) and `z(time, z)` (stored as
    `g/_nc4_non_coord_z`). A variable whose first dimension has its name,
    such as `y(y, x)`, is that dimension's coordinate variable to netCDF-C
    and is stored under its own name, so the prefix marks a variable named
    after a later dimension, or after one it is not on;
  * `hdf5_non_coord_prefix.h5`, plain HDF5 from h5py, with the names
    netCDF-C never writes:
      - the dimension scale `x` (3, 1 to 3) with its values, and
        `_nc4_non_coord_x` (3, 11 to 13) on it, whose name once stripped
        is `x`'s;
      - the group `w`, and the dataset `_nc4_non_coord_w` (2, 21 and 22),
        whose name once stripped is the group's;
      - `_nc4_non_coord_y` (3, 31 to 33), with no dimension scale and no
        other object named `y`;
      - `_nc4_non_coord_` (2, 41 and 42), the prefix alone;
      - `_NC4_NON_COORD_u` (2, 51 and 52), the prefix in capitals;
      - the dimension scale `_nc4_non_coord_s` (2, 61 and 62) with its
        values, and `t` (2, 71 and 72) on it;
      - `_nc4_non_coord_r` (1), an object reference, which netCDF-C leaves
        out;
      - `_nc4_non_coord_q` (3, 81 to 83), stored with HDF5's scale-offset
        filter.

Each `<name>.oracle.json` beside its file is what netCDF4-python reads: each
group's dimensions and each variable's dimensions and values. It also holds
the root group as libnetcdf itself lists it, through `ctypes`, past
netCDF4-python's dictionaries keyed by name, which keep one of two
variables of one name.

Each reference is kerchunk 0.2.10's `SingleHdf5ToZarr` output, with inline
threshold 0 and the URL moved to a template `u` holding the bare file name,
written to `crates/fieldglass/tests/fixtures/kerchunk_netcdf/` as
`<name>.kerchunk.json`. kerchunk keeps each HDF5 name as its array's key.

Run from the repo root (needs h5py, netCDF4, numpy and kerchunk), under the
memory cap every HDF5 builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf4_non_coord_fixtures.py
"""

from __future__ import annotations

import ctypes
import json
from pathlib import Path

import h5py
import kerchunk
import netCDF4
import numpy as np
from kerchunk.hdf import SingleHdf5ToZarr

FIXTURES_DIR = Path("crates/fieldglass-netcdf/tests/fixtures")
REFERENCES_DIR = Path("crates/fieldglass/tests/fixtures/kerchunk_netcdf")
NAMED_DIMS = FIXTURES_DIR / "netcdf4_non_coord_named_dims.nc"
PREFIX = FIXTURES_DIR / "hdf5_non_coord_prefix.h5"

EXPECTED_KERCHUNK = "0.2.10"


def write_named_dims(path: Path) -> None:
    with netCDF4.Dataset(path, "w", format="NETCDF4") as f:
        f.createDimension("time", 2)
        f.createDimension("y", 3)
        f.createDimension("x", 4)
        rows, cols = np.mgrid[0:3, 0:4]
        lat = f.createVariable("lat", "f8", ("y", "x"))
        lat.units = "degrees_north"
        lat[:] = 10.0 + rows + 0.25 * cols
        lon = f.createVariable("x", "f8", ("y", "x"))
        lon.units = "degrees_east"
        # Stated as text, so a finding names the variable (#2719).
        lon.missing_value = "-999"
        lon[:] = 100.0 + cols + 0.5 * rows
        v = f.createVariable("v", "f4", ("time", "y", "x"))
        v.coordinates = "lat x"
        v[:] = np.arange(24, dtype="f4").reshape(2, 3, 4)
        g = f.createGroup("g")
        g.createDimension("z", 2)
        z = g.createVariable("z", "i4", ("time", "z"))
        z[:] = np.array([[1, 2], [3, 4]], dtype="i4")


def write_prefix(path: Path) -> None:
    # The fixed libver keeps the bytes stable across h5py releases.
    with h5py.File(path, "w", libver=("earliest", "v108")) as f:
        x = f.create_dataset("x", data=np.arange(1, 4, dtype="<f4"))
        x.make_scale("x")
        stripped = f.create_dataset("_nc4_non_coord_x", data=np.arange(11, 14, dtype="<f4"))
        stripped.dims[0].attach_scale(x)
        f.create_group("w")
        f.create_dataset("_nc4_non_coord_w", data=np.array([21, 22], dtype="<f4"))
        f.create_dataset("_nc4_non_coord_y", data=np.arange(31, 34, dtype="<f4"))
        f.create_dataset("_nc4_non_coord_", data=np.array([41, 42], dtype="<f4"))
        f.create_dataset("_NC4_NON_COORD_u", data=np.array([51, 52], dtype="<f4"))
        s = f.create_dataset("_nc4_non_coord_s", data=np.array([61, 62], dtype="<f4"))
        s.make_scale("s")
        t = f.create_dataset("t", data=np.array([71, 72], dtype="<f4"))
        t.dims[0].attach_scale(s)
        # Object references, which netCDF-C leaves out.
        r = f.create_dataset("_nc4_non_coord_r", (1,), dtype=h5py.ref_dtype)
        r[0] = x.ref
        # HDF5's scale-offset filter, which netCDF-C reads through libhdf5.
        f.create_dataset(
            "_nc4_non_coord_q",
            data=np.array([81, 82, 83], dtype="<i4"),
            chunks=(3,),
            scaleoffset=0,
        )


def values(var: netCDF4.Variable) -> list:
    data = var[...]
    flat = np.ma.getdata(data).ravel().tolist()
    mask = np.ma.getmaskarray(data).ravel().tolist()
    return [None if m else x for x, m in zip(flat, mask)]


def groups(group: netCDF4.Group) -> list[dict]:
    listed = [
        {
            "path": group.path,
            "dimensions": [
                {"name": name, "length": len(dim), "unlimited": dim.isunlimited()}
                for name, dim in group.dimensions.items()
            ],
            "variables": [
                {
                    "name": name,
                    "dimensions": list(var.dimensions),
                    "values": values(var),
                }
                for name, var in group.variables.items()
            ],
            "groups": list(group.groups),
        }
    ]
    for child in group.groups.values():
        listed.extend(groups(child))
    return listed


def libnetcdf_root(path: Path) -> dict:
    """The root group's variables as libnetcdf lists them, by id: the
    library netCDF4 itself loads."""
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
        nvars = ctypes.c_int()
        check(nc.nc_inq_nvars(ncid, ctypes.byref(nvars)))
        variables = []
        for varid in range(nvars.value):
            name = ctypes.create_string_buffer(257)
            check(nc.nc_inq_varname(ncid, varid, name))
            variables.append({"id": varid, "name": name.value.decode()})
        # Which of two variables of one name a lookup by that name finds.
        found_by_name = {}
        for name in sorted({v["name"] for v in variables}):
            varid = ctypes.c_int()
            check(nc.nc_inq_varid(ncid, name.encode(), ctypes.byref(varid)))
            found_by_name[name] = varid.value
    finally:
        nc.nc_close(ncid)
    return {"variables": variables, "nc_inq_varid": found_by_name}


def oracle(path: Path) -> dict:
    source = (
        f"netCDF4 {netCDF4.__version__} "
        f"(libnetcdf {netCDF4.__netcdf4libversion__}, "
        f"HDF5 {netCDF4.__hdf5libversion__})"
    )
    with netCDF4.Dataset(path, "r") as f:
        listed = groups(f)
    return {"source": source, "groups": listed, "libnetcdf_root": libnetcdf_root(path)}


def translate(path: Path) -> dict:
    url = str(path)
    with open(path, "rb") as f:
        refs = SingleHdf5ToZarr(f, url, inline_threshold=0).translate()
    for key, value in refs["refs"].items():
        if isinstance(value, list):
            assert value[0] == url, (key, value)
            value[0] = "{{u}}"
    refs["templates"] = {"u": path.name}
    return refs


def main() -> int:
    if not FIXTURES_DIR.is_dir() or not REFERENCES_DIR.is_dir():
        raise SystemExit("run from the repo root")
    if kerchunk.__version__ != EXPECTED_KERCHUNK:
        raise SystemExit(f"kerchunk {kerchunk.__version__}, expected {EXPECTED_KERCHUNK}")
    for path, write in ((NAMED_DIMS, write_named_dims), (PREFIX, write_prefix)):
        write(path)
        data = oracle(path)
        oracle_path = path.with_name(f"{path.name}.oracle.json")
        oracle_path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        refs = translate(path)
        refs_path = REFERENCES_DIR / f"{path.name}.kerchunk.json"
        refs_path.write_text(json.dumps(refs, indent=1, sort_keys=True) + "\n", encoding="utf-8")
        print(f"wrote {path} ({path.stat().st_size} B), its oracle and {refs_path}")
        print(f"  [{data['source']}]")
        for group in data["groups"]:
            names = [(v["name"], v["dimensions"]) for v in group["variables"]]
            print(f"  netCDF4-python {group['path']}: {names}")
        print(f"  libnetcdf root: {data['libnetcdf_root']}")
        arrays = sorted(k[: -len("/.zarray")] for k in refs["refs"] if k.endswith("/.zarray"))
        print(f"  kerchunk arrays: {arrays}")
    print(f"h5py {h5py.__version__} (HDF5 {h5py.version.hdf5_version}), kerchunk {kerchunk.__version__}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

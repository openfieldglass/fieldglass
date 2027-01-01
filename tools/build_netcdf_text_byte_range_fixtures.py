#!/usr/bin/env python3
"""Build netCDF `byte` variables whose valid range of unsigned bytes is
stated as text beside one stated as numbers (#2784).

The NUG lets a `byte` variable's `valid_range`, `valid_min` and
`valid_max` be "of a signed integral type to specify the intended range",
so a numeric range of 0 to 255 makes the bytes read as unsigned (#2570).
A text range holds no type but `char`, so it does not: Fieldglass reads
its numbers as the variable's type (#2719), 255 is no `byte`, and the
range and the `missing_value` are not used, each with a finding.

Each file holds, on `x` (4), four `byte`s of the stored bits 0, 100, -128
and -1 (0, 100, 128 and 255 read as unsigned):

  * `t`, with `valid_range` the text `"0 255"` and `missing_value` the
    text `"255"`;
  * `n`, with `valid_range` the `short`s 0 and 255 and `missing_value` the
    `short` 255;
  * `m`, with `valid_range` the text `"0 255"` beside `valid_min` and
    `valid_max` the `short`s 0 and 255, which make it unsigned, so the
    text range is read as unsigned bytes too;
  * `h`, with `valid_min` the text `"0"` beside `valid_max` the `short`
    255: one bound as text, so the range is not one of unsigned bytes and
    the bytes stay signed.

`text_byte_range_classic.nc` is NETCDF3_CLASSIC, where a text is
`NC_CHAR`; `text_byte_range_netcdf4.nc` is NETCDF4, where `setncattr`
writes it as an HDF5 fixed-length string (`NC_CHAR`).

It prints what netCDF4-python and netCDF-C read of each, for NOTICE.md.

Usage, from the repo root, with the pre-commit venv's `python3`, under the
memory cap every netCDF builder runs under:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf_text_byte_range_fixtures.py
"""

from __future__ import annotations

import ctypes
import warnings
from pathlib import Path

import netCDF4
import numpy as np

OUT = Path(__file__).resolve().parent.parent / "crates/fieldglass-netcdf/tests/fixtures"
BYTES = np.array([0, 100, -128, -1], dtype="i1")
FILES = [
    ("text_byte_range_classic.nc", "NETCDF3_CLASSIC"),
    ("text_byte_range_netcdf4.nc", "NETCDF4"),
]


def build(path: Path, fmt: str) -> None:
    with netCDF4.Dataset(path, "w", format=fmt) as f:
        f.createDimension("x", 4)
        t = f.createVariable("t", "i1", ("x",))
        t.set_auto_maskandscale(False)
        t[:] = BYTES
        t.setncattr("valid_range", "0 255")
        t.setncattr("missing_value", "255")
        n = f.createVariable("n", "i1", ("x",))
        n.set_auto_maskandscale(False)
        n[:] = BYTES
        n.setncattr("valid_range", np.array([0, 255], dtype="i2"))
        n.setncattr("missing_value", np.array(255, dtype="i2"))
        m = f.createVariable("m", "i1", ("x",))
        m.set_auto_maskandscale(False)
        m[:] = BYTES
        m.setncattr("valid_range", "0 255")
        m.setncattr("valid_min", np.array(0, dtype="i2"))
        m.setncattr("valid_max", np.array(255, dtype="i2"))
        h = f.createVariable("h", "i1", ("x",))
        h.set_auto_maskandscale(False)
        h[:] = BYTES
        h.setncattr("valid_min", "0")
        h.setncattr("valid_max", np.array(255, dtype="i2"))


def netcdf_c() -> ctypes.CDLL:
    """The netCDF-C library netCDF4-python links."""
    libs = Path(netCDF4.__file__).resolve().parent.parent / "netcdf4.libs"
    lib = ctypes.CDLL(str(next(libs.glob("libnetcdf-*.so*"))))
    lib.nc_strerror.restype = ctypes.c_char_p
    return lib


def get_att_int(lib: ctypes.CDLL, path: Path, var: str, att: str) -> str:
    """What `nc_get_att_int` gives for `att`: its ints, or the error."""
    ncid, varid = ctypes.c_int(), ctypes.c_int()
    assert lib.nc_open(str(path).encode(), 0, ctypes.byref(ncid)) == 0
    try:
        assert lib.nc_inq_varid(ncid, var.encode(), ctypes.byref(varid)) == 0
        xtype, length = ctypes.c_int(), ctypes.c_size_t()
        assert lib.nc_inq_att(ncid, varid, att.encode(), ctypes.byref(xtype), ctypes.byref(length)) == 0
        buf = (ctypes.c_int * length.value)()
        rc = lib.nc_get_att_int(ncid, varid, att.encode(), buf)
        if rc:
            return f"nc_type {xtype.value}: {lib.nc_strerror(rc).decode()} ({rc})"
        return f"nc_type {xtype.value}: {list(buf)}"
    finally:
        lib.nc_close(ncid)


def main() -> None:
    print(f"netCDF4-python {netCDF4.__version__} (netCDF-C {netCDF4.__netcdf4libversion__}), numpy {np.__version__}")
    lib = netcdf_c()
    for name, fmt in FILES:
        path = OUT / name
        path.unlink(missing_ok=True)
        build(path, fmt)
        print(f"{name} ({path.stat().st_size} B)")
        with netCDF4.Dataset(path) as f:
            for var, v in f.variables.items():
                with warnings.catch_warnings(record=True) as w:
                    warnings.simplefilter("always")
                    try:
                        read = v[:]
                    except OverflowError as error:
                        # netCDF4-python fails on the text "255" on a byte
                        # rather than ignore it; the stored values are read
                        # without the mask.
                        v.set_auto_mask(False)
                        read = np.ma.masked_array(v[:])
                        w.append(warnings.WarningMessage(f"raises {error!r}", UserWarning, "", 0))
                said = [str(x.message).replace("\n", " ") for x in w]
                cells = ["--" if m else x for x, m in zip(read.data.tolist(), np.ma.getmaskarray(read))]
                print(f"  {var}: {cells} {said}")
                for att in ["valid_range", "valid_min", "valid_max", "missing_value"]:
                    if att not in v.ncattrs():
                        continue
                    print(f"    nc_get_att_int {att}: {get_att_int(lib, path, var, att)}")


if __name__ == "__main__":
    main()

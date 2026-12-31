#!/usr/bin/env python3
"""Build the fixtures for netCDF's default fill read as missing (#2496).

A netCDF variable with no `_FillValue` attribute is filled with its type's
default fill (`NC_FILL_FLOAT` and the rest). `ncdump` and netCDF4-python read
that value as missing, so Fieldglass masks it too, except in a one-byte type,
all of whose values are valid. Each variable here is on `x` (4 cells), and
cell 0 holds its type's default fill unless the list says otherwise:

  * `f`, `d`, `s`, `i`: float, double, short and int, with no `_FillValue`.
    `f` and `d` hold the fill in cell 1 too, `s` holds -32768 in cell 2, the
    value one past the short fill, which is data;
  * `b`, `ub`: byte and ubyte, -127 and 255, which stay data;
  * `us`, `ui`, `i64`, `u64`: the other integer types;
  * `i64n`, `u64n`: an int64 holding the minimum, the minimum plus 1 and
    the default fill (the minimum plus 2), and a uint64 holding the maximum,
    the default fill (the maximum minus 1) and the maximum minus 2. As `f64`
    the three are one value; only the default fill is missing;
  * `i64f`: `i64n`'s values with a `_FillValue` of the minimum plus 1, the
    only one then missing;
  * `i64m`: `i64n`'s values with a two-valued `missing_value`, the minimum
    plus 1 and 5, and no `_FillValue`, so those two and the default fill
    are missing;
  * `u64f`: `u64n`'s values with a `_FillValue` of the maximum, the only
    one then missing;
  * `sp`: a short packed by `scale_factor` 0.5 and `add_offset` 10, whose
    -32767 is masked before it is unpacked;
  * `fa`: a float whose `_FillValue` is -999, in cell 0, and which holds the
    default float fill in cell 1, which is then data;
  * `mv`: a float whose `missing_value` is -5, in cell 0, with no
    `_FillValue`, so the default fill in cell 1 is masked as well.

`netcdf_default_fill_cdf5.nc` is a classic CDF-5 file (`NETCDF3_64BIT_DATA`,
which holds every type). It adds `rv(t)` and `rw(t)` on an unlimited `t`:
`rw` is written for 4 records and `rv` for 2, so `rv`'s records 3 and 4 are
the default fill netCDF-C writes there.

`netcdf4_default_fill.nc` is a NetCDF-4 file with the same variables. It
adds `uw(x)`, chunked by 2 with only its first chunk written, so its second
reads as the default fill from the dataset's Fill Value message, and three
variables made with `fill_value=False` (`NC_NOFILL`, `H5D_FILL_TIME_NEVER`):
`nf` (float), `nfs` (short) and `nfb` (byte). On an unlimited `t`, the root
`gw(t)` is written for 4 records and `g/a(t)`, in a group `g`, for 2, so
`g/a`'s records 3 and 4 read as the default fill.

`h5py_default_fill.h5` is a plain HDF5 file from h5py: `hf` (float32, cell 0
the default fill), `hb` (int8, cell 0 -127) and `hfill` (float32 with an
HDF5 fill value of 7 and no `_FillValue` attribute, holding the default
fill in cell 0 and 7 in cell 1). It also holds `_FillValue` attributes of
another type than their dataset, which netCDF-C will not write but h5py
will: `fhalf` (int64, `_FillValue` 0.5, which no int64 is, holding the
default fill in cell 2), `fneg` (uint64, `_FillValue` -1, holding the
uint64 default fill in cell 1), `shalf` (int16, `_FillValue` 0.5, holding
-32767 in cell 1) and `fi32` (int64, an int32 `_FillValue` of -7, which an
int64 holds, in cell 0, and the int64 default fill in cell 1). Three are
float32 with a float64 `_FillValue`, each holding the default float fill in
cell 0: `ftiny` (1e-46, which is 0 once narrowed, holding 0 in cell 1),
`fpoint` (1.1, which narrows to another number, holding that float32 1.1 in
cell 1) and `fexact` (1.5, a float32, in cell 1). netCDF4-python uses no
`_FillValue` it "cannot be safely cast" to the variable's type, and masks
the default fill instead. Fieldglass reads `fpoint`'s as the nearest
float32, which it masks in cell 1 (#2700).

Run from the repo root (built with netCDF4-python 1.7.4, netCDF-C 4.9.3,
libhdf5 1.14.6, h5py 3.16.0), under a memory cap as every HDF5 fixture
builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf_default_fill_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import h5py
import netCDF4
import numpy as np

DIR = Path("crates/fieldglass-netcdf/tests/fixtures")
CLASSIC = DIR / "netcdf_default_fill_cdf5.nc"
NETCDF4 = DIR / "netcdf4_default_fill.nc"
H5PY = DIR / "h5py_default_fill.h5"

FLOAT = np.float32(9.96921e36)
DOUBLE = 9.969209968386869e36


def variables(f: netCDF4.Dataset) -> None:
    f.createDimension("x", 4)

    def var(name, dtype, values, attrs=None, **kwargs):
        v = f.createVariable(name, dtype, ("x",), **kwargs)
        # Written as stored: no `_FillValue` or scale is applied on the way in.
        v.set_auto_maskandscale(False)
        for key, value in (attrs or {}).items():
            v.setncattr(key, value)
        v[:] = np.array(values, dtype=dtype)
        return v

    var("f", "f4", [FLOAT, FLOAT, 2, 3])
    var("d", "f8", [DOUBLE, DOUBLE, 2, 3])
    var("s", "i2", [-32767, 2, -32768, 3])
    var("i", "i4", [-2147483647, 1, 2, 3])
    var("b", "i1", [-127, 1, 2, 3])
    var("ub", "u1", [255, 1, 2, 3])
    var("us", "u2", [65535, 1, 2, 3])
    var("ui", "u4", [4294967295, 1, 2, 3])
    var("i64", "i8", [-9223372036854775806, 1, 2, 3])
    var("u64", "u8", [18446744073709551614, 1, 2, 3])
    # The 64-bit fills' neighbors, which an `f64` compare cannot tell apart.
    var("i64n", "i8", [-9223372036854775808, -9223372036854775807, -9223372036854775806, 5])
    var("u64n", "u8", [18446744073709551615, 18446744073709551614, 18446744073709551613, 5])
    var(
        "i64f",
        "i8",
        [-9223372036854775808, -9223372036854775807, -9223372036854775806, 5],
        fill_value=np.int64(-9223372036854775807),
    )
    var(
        "i64m",
        "i8",
        [-9223372036854775808, -9223372036854775807, -9223372036854775806, 5],
        attrs={"missing_value": np.array([-9223372036854775807, 5], "i8")},
    )
    var(
        "u64f",
        "u8",
        [18446744073709551615, 18446744073709551614, 18446744073709551613, 5],
        fill_value=np.uint64(18446744073709551615),
    )
    var(
        "sp",
        "i2",
        [-32767, 2, 4, 6],
        attrs={"scale_factor": np.float32(0.5), "add_offset": np.float32(10)},
    )
    var("fa", "f4", [-999, FLOAT, 1, 2], fill_value=np.float32(-999))
    var("mv", "f4", [-5, FLOAT, 1, 2], attrs={"missing_value": np.float32(-5)})


def main() -> int:
    with netCDF4.Dataset(CLASSIC, "w", format="NETCDF3_64BIT_DATA") as f:
        variables(f)
        f.createDimension("t", None)
        f.createVariable("rw", "f4", ("t",))[0:4] = [1, 2, 3, 4]
        f.createVariable("rv", "f4", ("t",))[0:2] = [5, 6]

    with netCDF4.Dataset(NETCDF4, "w", format="NETCDF4") as f:
        variables(f)
        f.createVariable("uw", "f4", ("x",), chunksizes=(2,))[0:2] = [1, 2]
        for name, dtype, first in [("nf", "f4", FLOAT), ("nfs", "i2", -32767), ("nfb", "i1", -127)]:
            v = f.createVariable(name, dtype, ("x",), fill_value=False)
            v[:] = np.array([first, 1, 2, 3], dtype=dtype)
        f.createDimension("t", None)
        f.createVariable("gw", "f4", ("t",))[0:4] = [1, 2, 3, 4]
        f.createGroup("g").createVariable("a", "f4", ("t",))[0:2] = [5, 6]

    with h5py.File(H5PY, "w", track_order=False) as h:
        h.create_dataset("hf", data=np.array([FLOAT, 1, 2, 3], "f4"), track_times=False)
        h.create_dataset("hb", data=np.array([-127, 1, 2, 3], "i1"), track_times=False)
        h.create_dataset(
            "hfill",
            data=np.array([FLOAT, 7, 2, 3], "f4"),
            fillvalue=np.float32(7),
            track_times=False,
        )
        default = -9223372036854775806
        for name, dtype, values, fill in [
            ("fhalf", "i8", [0, 1, default, 5], np.float64(0.5)),
            ("fneg", "u8", [18446744073709551615, 18446744073709551614, 3, 5], np.int64(-1)),
            ("shalf", "i2", [0, -32767, 2, 3], np.float64(0.5)),
            ("fi32", "i8", [-7, default, 2, 5], np.int32(-7)),
        ]:
            d = h.create_dataset(name, data=np.array(values, dtype), track_times=False)
            d.attrs["_FillValue"] = fill
        for name, values, fill in [
            ("ftiny", [FLOAT, 0, 1, 2], np.float64(1e-46)),
            ("fpoint", [FLOAT, np.float32(1.1), 2, 3], np.float64(1.1)),
            ("fexact", [FLOAT, 1.5, 2, 3], np.float64(1.5)),
        ]:
            d = h.create_dataset(name, data=np.array(values, "f4"), track_times=False)
            d.attrs["_FillValue"] = fill

    for path in (CLASSIC, NETCDF4, H5PY):
        print(f"wrote {path} ({path.stat().st_size} B)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

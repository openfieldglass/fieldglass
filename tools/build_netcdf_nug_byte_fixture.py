#!/usr/bin/env python3
"""Build the fixtures for a sentinel stated as an unsigned byte (#2596).

The NUG lets a `byte` variable state its valid range "of a signed integral
type to specify the intended range", and gives `valid_min` 0 with
`valid_max` 255 as how to say that it stores only non-negative values.
Fieldglass reads such a byte as unsigned (#2570), so -1 is 255. Its
`_FillValue` and `missing_value` stated as unsigned bytes, 128 to 255, are
then the stored bytes whose bits they are: 255 is the stored -1. Each
variable here states its bounds and sentinels as shorts, which netCDF-C
writes as attributes of type `short`:

  * `nb`, on `x` (6 cells): stored -1, 0, 5, -128, 127 and -2, with a
    `valid_range` of 0 and 255 and a `missing_value` of 255;
  * `nbm`, on `x`: stored -2, -128, -1, 0, 1 and 2, with a `valid_min` of
    0, a `valid_max` of 255 and a `missing_value` of 254, 128 and 300. The
    decode masks the first, 254 (the stored -2), and the CF rule the
    rest; 300 is no byte, unsigned or not, and masks nothing;
  * `nbu`, on `x`: `nb`'s values and attributes with `_Unsigned` "false",
    which turns the unsigned reading off, so 255 is no value of the byte;
  * `c(y2, x2)`: a float on 2-D coordinates `lat2` and `lon2`. `lat2` is a
    byte stored as -1, -2, -3 and -4 with `scale_factor` 0.5,
    `add_offset` -90, a `valid_range` of 0 and 255 and a `missing_value`
    of 255, so its first cell is missing and the rest are 37 to 36
    degrees north; `lon2` is a float, 20 and 21 degrees east;
  * `c3(y2, x2)`: a float on `lat3` and `lon2`. `lat3` is `lat2` with a
    `missing_value` of 254 and 255. The decode masks only the first entry,
    so placement has to read the second as the stored -1 itself;
  * `cu(y2, x2)`: a float on `ulat` and `lon2`. `ulat` is an `_Unsigned`
    short stored as -1, -2, -30536 and -30535 with `scale_factor` 0.001 and
    an `int` `missing_value` of 65534 and 65535, so its first two cells are
    missing and the rest are 35 and 35.001 degrees north (#2560's repair,
    on a coordinate with two such entries).

`netcdf_nug_byte_classic.nc` is a NETCDF3_CLASSIC file with those.
`netcdf4_nug_byte.nc` is a NetCDF-4 file with the same variables, and
`hnb`, which h5py writes into it afterwards: a byte holding `nb`'s values
with `nb`'s `valid_range` and a `short` `_FillValue` of 255, which netCDF-C
will not write (it refuses a `_FillValue` of another type than its
variable).

Run from the repo root (built with netCDF4-python 1.7.4, netCDF-C 4.9.3,
libhdf5 1.14.6, h5py 3.16.0), under a memory cap as every HDF5 fixture
builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf_nug_byte_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import h5py
import netCDF4
import numpy as np

DIR = Path("crates/fieldglass-netcdf/tests/fixtures")
CLASSIC = DIR / "netcdf_nug_byte_classic.nc"
NETCDF4 = DIR / "netcdf4_nug_byte.nc"

NB = [-1, 0, 5, -128, 127, -2]
RANGE = np.array([0, 255], "i2")


def variables(f: netCDF4.Dataset) -> None:
    f.createDimension("x", len(NB))

    def var(name, values, attrs, dims=("x",)):
        v = f.createVariable(name, "i1", dims)
        # Written as stored: no `_FillValue`, scale or view on the way in.
        v.set_auto_maskandscale(False)
        for key, value in attrs.items():
            v.setncattr(key, value)
        v[:] = np.array(values, dtype="i1").reshape(v.shape)

    var("nb", NB, {"valid_range": RANGE, "missing_value": np.int16(255)})
    var(
        "nbm",
        [-2, -128, -1, 0, 1, 2],
        {
            "valid_min": np.int16(0),
            "valid_max": np.int16(255),
            "missing_value": np.array([254, 128, 300], "i2"),
        },
    )
    var(
        "nbu",
        NB,
        {"_Unsigned": "false", "valid_range": RANGE, "missing_value": np.int16(255)},
    )
    # A curvilinear grid on a byte latitude read as unsigned: 255 is missing.
    f.createDimension("y2", 2)
    f.createDimension("x2", 2)
    var(
        "lat2",
        [-1, -2, -3, -4],
        {
            "units": "degrees_north",
            "scale_factor": np.float32(0.5),
            "add_offset": np.float32(-90),
            "valid_range": RANGE,
            "missing_value": np.int16(255),
        },
        dims=("y2", "x2"),
    )
    # Two unsigned sentinels on a byte latitude: the decode masks 254 only.
    var(
        "lat3",
        [-1, -2, -3, -4],
        {
            "units": "degrees_north",
            "scale_factor": np.float32(0.5),
            "add_offset": np.float32(-90),
            "valid_range": RANGE,
            "missing_value": np.array([254, 255], "i2"),
        },
        dims=("y2", "x2"),
    )
    # The same on an `_Unsigned` short latitude.
    ulat = f.createVariable("ulat", "i2", ("y2", "x2"))
    ulat.set_auto_maskandscale(False)
    ulat.setncattr("_Unsigned", "true")
    ulat.setncattr("units", "degrees_north")
    ulat.setncattr("scale_factor", np.float32(0.001))
    ulat.setncattr("missing_value", np.array([65534, 65535], "i4"))
    ulat[:] = np.array([[-1, -2], [-30536, -30535]], dtype="i2")
    lon2 = f.createVariable("lon2", "f4", ("y2", "x2"))
    lon2.setncattr("units", "degrees_east")
    lon2[:] = np.array([[20, 21], [20, 21]], dtype="f4")
    c = f.createVariable("c", "f4", ("y2", "x2"))
    c.setncattr("coordinates", "lat2 lon2")
    c[:] = np.arange(4, dtype="f4").reshape(2, 2)
    for name, lat in [("c3", "lat3"), ("cu", "ulat")]:
        v = f.createVariable(name, "f4", ("y2", "x2"))
        v.setncattr("coordinates", f"{lat} lon2")
        v[:] = np.arange(4, dtype="f4").reshape(2, 2)


def main() -> int:
    with netCDF4.Dataset(CLASSIC, "w", format="NETCDF3_CLASSIC") as f:
        variables(f)

    with netCDF4.Dataset(NETCDF4, "w", format="NETCDF4") as f:
        variables(f)

    with h5py.File(NETCDF4, "a") as h:
        d = h.create_dataset("hnb", data=np.array(NB, "i1"), track_times=False)
        d.attrs["valid_range"] = RANGE
        d.attrs["_FillValue"] = np.array([255], "i2")

    for path in (CLASSIC, NETCDF4):
        print(f"wrote {path} ({path.stat().st_size} B)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Build the fixtures for the `_Unsigned` attribute (#2550).

`_Unsigned = "true"` on a signed integer variable says its stored bits are
an unsigned integer of the same width: a short holding -32767 means 32769.
netCDF4-python reads it so, and takes the variable's `_FillValue`,
`missing_value` and valid bounds, which are stated in the stored type, the
same way. 1.7.4 masks no default fill for such a variable; 1.7.6 masks
the stored type's, viewed as unsigned (#2612), and NOTICE.md lists the rows
it reads differently. Each variable here is on `x` (4 cells) and states
`_Unsigned = "true"` unless the list says otherwise:

  * `su`: a short holding -32767, the signed default fill, which reads as
    32769 (masked by 1.7.6 and Fieldglass);
  * `sneg`: a short holding -1 and -2, 65535 (the unsigned short default
    fill) and 65534, both data;
  * `bu`, `iu`: a byte and an int holding their signed default fill and -1;
  * `sf`, `bf`: a short and a byte with a `_FillValue` of -1, in cell 0,
    and the signed default fill in cell 1, which is data, as the
    `_FillValue` stands in for it;
  * `smv`: a short with a `missing_value` of -2, in cell 0;
  * `svr`: a short with a `valid_range` of 1 and -3, which is 1 to 65533,
    holding -2 (65534, out of range) and -3 (65533, in range);
  * `svmin`, `svmax`: `svr`'s values with a `valid_min` of 2 and with a
    `valid_max` of -3 (65533);
  * `ssc`: a short packed by `scale_factor` 0.5 and `add_offset` 10, which
    unpacks the unsigned value;
  * `sfalse`, `sTRUE`: a short holding -32767 with `_Unsigned` "false" and
    "TRUE", which netCDF4-python reads as signed, so the default fill is
    masked;
  * `bfalse`, `bTRUE`: the same for a byte holding -127, the byte default
    fill, with no `_FillValue` (#2562). netCDF4-python reads them as signed
    and masks -127, as it does any byte in fill mode. `ncdump` and the
    netCDF attribute conventions assume no default fill for a byte, so
    Fieldglass reads -127 as data;
  * `mvu`: a short with an int `missing_value` of 65534, which is no short.
    netCDF4-python ignores it ("cannot be safely cast"); Fieldglass takes
    it as the unsigned value it states, so cell 0, -2, is masked, and says
    so in a finding;
  * `t(lat, lon)`: a float grid whose `lat` and `lon` coordinates are
    `_Unsigned` shorts with `scale_factor` 0.001, stored as -30536, -30535
    and -25536 to -25534, so 35 and 35.001 degrees north and 40 to 40.002
    east;
  * `g(lat, lon)`: an `_Unsigned` short with `valid_range` 1 and -3 (1 to
    65533), stored as -2, -3, 1, 2, -32767 and 5;
  * `c(y2, x2)`: a float on 2-D `_Unsigned` coordinates `lat2` and `lon2`
    (`scale_factor` 0.001), stored from -30536 and -25536 up, so 35 to
    35.003 degrees north and 40 to 40.003 east.

`netcdf_unsigned_classic.nc` is a NETCDF3_CLASSIC file with those.
`netcdf4_unsigned.nc` is a NetCDF-4 file with the same variables, and:

  * `lu`: an int64 holding the signed default fill (masked by 1.7.6 and
    Fieldglass), -1 and -2 (the uint64 default fill), which are data;
  * `lf`: an int64 with a `_FillValue` of -2, in cell 0;
  * `lvmax`: an int64 holding -1, -2, -3 and 2 with a `valid_max` of -3
    (2^64 - 3), so the first two are past it;
  * `lvr`: an int64 holding 0, 1, -3 and -2 with a `valid_range` of 1 and
    -3, so 0 and -2 (2^64 - 2) are out of it;
  * `hv`, written by h5py: a short holding -32767 whose `_Unsigned` is a
    variable-length string, as h5py writes a `str`;
  * `hf`, written by h5py: a short with an int `_FillValue` of 65535, which
    netCDF-C will not write. netCDF4-python ignores it; Fieldglass masks it
    as the unsigned value it states, -1 as stored, in cell 0, and says so.

Run from the repo root (built with netCDF4-python 1.7.4, netCDF-C 4.9.3,
libhdf5 1.14.6, h5py 3.16.0), under a memory cap as every HDF5 fixture
builder is:

    systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 \\
        python3 -I tools/build_netcdf_unsigned_fixture.py
"""
from __future__ import annotations

from pathlib import Path

import h5py
import netCDF4
import numpy as np

DIR = Path("crates/fieldglass-netcdf/tests/fixtures")
CLASSIC = DIR / "netcdf_unsigned_classic.nc"
NETCDF4 = DIR / "netcdf4_unsigned.nc"


def variables(f: netCDF4.Dataset, netcdf4: bool) -> None:
    f.createDimension("x", 4)

    def var(name, dtype, values, unsigned="true", attrs=None, **kwargs):
        v = f.createVariable(name, dtype, ("x",), **kwargs)
        # Written as stored: no `_FillValue`, scale or view on the way in.
        v.set_auto_maskandscale(False)
        v.setncattr("_Unsigned", unsigned)
        for key, value in (attrs or {}).items():
            v.setncattr(key, value)
        v[:] = np.array(values, dtype=dtype)

    var("su", "i2", [-32767, 1, 2, 3])
    var("sneg", "i2", [-1, -2, 1, 2])
    var("bu", "i1", [-127, -1, 1, 2])
    var("iu", "i4", [-2147483647, -1, 1, 2])
    var("sf", "i2", [-1, -32767, 1, 2], fill_value=np.int16(-1))
    var("bf", "i1", [-1, -127, 1, 2], fill_value=np.int8(-1))
    var("smv", "i2", [-2, -32767, 1, 2], attrs={"missing_value": np.int16(-2)})
    var("svr", "i2", [-2, -3, 1, 2], attrs={"valid_range": np.array([1, -3], "i2")})
    var("svmin", "i2", [-2, -3, 1, 2], attrs={"valid_min": np.int16(2)})
    var("svmax", "i2", [-2, -3, 1, 2], attrs={"valid_max": np.int16(-3)})
    var(
        "ssc",
        "i2",
        [-1, -32767, 1, 2],
        attrs={"scale_factor": np.float32(0.5), "add_offset": np.float32(10)},
    )
    var("sfalse", "i2", [-32767, 1, 2, 3], unsigned="false")
    var("sTRUE", "i2", [-32767, 1, 2, 3], unsigned="TRUE")
    var("bfalse", "i1", [-127, 1, 2, 3], unsigned="false")
    var("bTRUE", "i1", [-127, 1, 2, 3], unsigned="TRUE")
    var("mvu", "i2", [-2, 1, 2, 3], attrs={"missing_value": np.int32(65534)})
    # A grid placed by `_Unsigned` coordinates: unsigned, `lat` is 35 and
    # 35.001 degrees and `lon` 40 to 40.002; signed, they would be -30.536
    # and -25.536 on.
    f.createDimension("lat", 2)
    f.createDimension("lon", 3)
    for name, values in [("lat", [-30536, -30535]), ("lon", [-25536, -25535, -25534])]:
        v = f.createVariable(name, "i2", (name,))
        v.set_auto_maskandscale(False)
        v.setncattr("_Unsigned", "true")
        v.setncattr("scale_factor", np.float32(0.001))
        v.setncattr("units", "degrees_north" if name == "lat" else "degrees_east")
        v[:] = np.array(values, dtype="i2")
    f.createVariable("t", "f4", ("lat", "lon"))[:] = np.arange(6, dtype="f4").reshape(2, 3)
    g = f.createVariable("g", "i2", ("lat", "lon"))
    g.set_auto_maskandscale(False)
    g.setncattr("_Unsigned", "true")
    g.setncattr("valid_range", np.array([1, -3], "i2"))
    g[:] = np.array([[-2, -3, 1], [2, -32767, 5]], dtype="i2")
    # 2-D coordinates: `lat2` 35 to 35.003 and `lon2` 40 to 40.003 degrees.
    f.createDimension("y2", 2)
    f.createDimension("x2", 2)
    for name, first, units in [("lat2", -30536, "degrees_north"), ("lon2", -25536, "degrees_east")]:
        v = f.createVariable(name, "i2", ("y2", "x2"))
        v.set_auto_maskandscale(False)
        v.setncattr("_Unsigned", "true")
        v.setncattr("scale_factor", np.float32(0.001))
        v.setncattr("units", units)
        v[:] = (first + np.arange(4)).reshape(2, 2).astype("i2")
    c = f.createVariable("c", "f4", ("y2", "x2"))
    c.setncattr("coordinates", "lat2 lon2")
    c[:] = np.arange(4, dtype="f4").reshape(2, 2)
    if netcdf4:
        var("lu", "i8", [-9223372036854775806, -1, -2, 2])
        var("lf", "i8", [-2, -9223372036854775806, -1, 2], fill_value=np.int64(-2))
        var("lvmax", "i8", [-1, -2, -3, 2], attrs={"valid_max": np.int64(-3)})
        var("lvr", "i8", [0, 1, -3, -2], attrs={"valid_range": np.array([1, -3], "i8")})


def main() -> int:
    with netCDF4.Dataset(CLASSIC, "w", format="NETCDF3_CLASSIC") as f:
        variables(f, netcdf4=False)

    with netCDF4.Dataset(NETCDF4, "w", format="NETCDF4") as f:
        variables(f, netcdf4=True)

    with h5py.File(NETCDF4, "a") as h:
        d = h.create_dataset("hv", data=np.array([-32767, 1, 2, 3], "i2"), track_times=False)
        d.attrs["_Unsigned"] = "true"
        d = h.create_dataset("hf", data=np.array([-1, -32767, 1, 2], "i2"), track_times=False)
        d.attrs["_Unsigned"] = np.bytes_(b"true")
        d.attrs["_FillValue"] = np.array([65535], "i4")

    for path in (CLASSIC, NETCDF4):
        print(f"wrote {path} ({path.stat().st_size} B)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

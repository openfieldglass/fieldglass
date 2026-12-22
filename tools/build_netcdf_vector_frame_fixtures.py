#!/usr/bin/env python3
"""Build the two NetCDF fixtures that state a wind's component frame the way
real files do, and not by a CF ``standard_name`` alone (#2199).

    python3 tools/build_netcdf_vector_frame_fixtures.py

Run from the repo root; needs ``netCDF4`` and ``numpy``. Both are written into
``crates/fieldglass-netcdf/tests/fixtures/``, self-generated, with no upstream
provenance or licensing constraint.

* ``wrf_lambert_winds.nc`` is a WRF ``wrfout``-style classic file, the shape of
  ``wrf_lambert.nc`` (projection in global attributes, 2-D ``XLAT``/``XLONG``)
  with ``U10`` and ``V10`` beside ``T2``. As in real WRF output, the winds carry
  ``units``, ``description``, ``FieldType``, ``MemoryOrder`` and ``stagger``,
  and no ``standard_name``: WRF writes them along the model grid and leaves
  the turn to east and north to the reader (``COSALPHA``/``SINALPHA``).

* ``cfgrib_lambert_winds.nc`` is shaped as cfgrib and xarray write a converted
  HRRR file: dimensions ``y`` and ``x``, 2-D ``latitude`` and ``longitude``
  named in each variable's ``coordinates``, and ``GRIB_*`` attributes copied
  from the message. cfgrib names ``u10`` ``eastward_wind`` from the parameter
  alone and copies the GRIB flag to ``GRIB_uvRelativeToGrid = 1``, so the two
  disagree. Three more pairs sit beside it on the same grid: ``u10_earth`` /
  ``v10_earth``, whose flag of ``0`` agrees with its ``standard_name``;
  ``u10_bad`` / ``v10_bad``, whose flag of ``2`` is no flag value; and
  ``u_plain`` / ``v_plain``, which state no frame at all.

Both grids are a Lambert domain whose western edge lies about 27 degrees of
longitude west of the cone's central meridian, so the two frames differ there
by about 20 degrees and a test can tell them apart.
"""

from __future__ import annotations

import sys
from pathlib import Path

import netCDF4
import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from build_netcdf_projected_fixtures import (  # noqa: E402
    FIXTURES,
    lambert_forward,
    lambert_inverse,
    wrf_grid,
)

LATIN1, LATIN2, LOV, LAD = 30.0, 60.0, -97.5, 38.5
DX = DY = 100_000.0
NX, NY = 8, 6
SW = (32.0, -125.0)


def domain():
    """XLAT/XLONG of the domain, rows south to north as WRF writes them."""
    return wrf_grid(
        NX, NY, SW[0], SW[1], DX, DY,
        lambda lat, lon: lambert_forward(lat, lon, LATIN1, LATIN2, LAD, LOV),
        lambda x, y: lambert_inverse(x, y, LATIN1, LATIN2, LAD, LOV),
    )


def winds():
    """A u of about 10 and a v of about 2, varying a little so no two cells
    are alike."""
    j, i = np.mgrid[0:NY, 0:NX]
    u = (10.0 + 0.1 * i + 0.05 * j).astype("f4")
    v = (2.0 - 0.05 * i + 0.1 * j).astype("f4")
    return u, v


def build_wrf() -> None:
    xlat, xlong = domain()
    u, v = winds()
    path = FIXTURES / "wrf_lambert_winds.nc"
    with netCDF4.Dataset(path, "w", format="NETCDF3_CLASSIC") as d:
        d.setncatts({
            "TITLE": " OUTPUT FROM WRF (synthetic fixture)",
            "MAP_PROJ": np.int32(1),
            "MAP_PROJ_CHAR": "Lambert Conformal",
            "TRUELAT1": np.float32(LATIN1),
            "TRUELAT2": np.float32(LATIN2),
            "STAND_LON": np.float32(LOV),
            "MOAD_CEN_LAT": np.float32(LAD),
            "DX": np.float32(DX),
            "DY": np.float32(DY),
        })
        d.createDimension("Time", None)
        d.createDimension("south_north", NY)
        d.createDimension("west_east", NX)
        dims = ("Time", "south_north", "west_east")
        for name, units, description, values in [
            ("XLAT", "degree_north", "LATITUDE, SOUTH IS NEGATIVE", xlat),
            ("XLONG", "degree_east", "LONGITUDE, WEST IS NEGATIVE", xlong),
        ]:
            var = d.createVariable(name, "f4", dims)
            var.setncatts({"units": units, "description": description})
            var[0, :, :] = values
        t2 = (285.0 + 0.5 * np.arange(NX)[None, :] - 1.0 * np.arange(NY)[:, None]).astype("f4")
        for name, units, description, values in [
            ("T2", "K", "TEMP at 2 M", t2),
            ("U10", "m s-1", "U at 10 M", u),
            ("V10", "m s-1", "V at 10 M", v),
        ]:
            var = d.createVariable(name, "f4", dims)
            var.setncatts({
                "FieldType": np.int32(104),
                "MemoryOrder": "XY ",
                "description": description,
                "units": units,
                "stagger": "",
                "coordinates": "XLONG XLAT",
            })
            var[0, :, :] = values
    print(f"  wrote {path.name} ({path.stat().st_size} bytes)")


def build_cfgrib() -> None:
    lat, lon = domain()
    u, v = winds()
    path = FIXTURES / "cfgrib_lambert_winds.nc"
    with netCDF4.Dataset(path, "w", format="NETCDF4") as d:
        d.setncatts({
            "GRIB_edition": np.int64(2),
            "GRIB_centre": "kwbc",
            "GRIB_centreDescription": "US National Weather Service - NCEP",
            "Conventions": "CF-1.7",
            "institution": "US National Weather Service - NCEP",
            "history": "synthetic fixture shaped as cfgrib and xarray write a converted HRRR file",
        })
        d.createDimension("y", NY)
        d.createDimension("x", NX)
        for name, units, standard, values in [
            ("latitude", "degrees_north", "latitude", lat),
            ("longitude", "degrees_east", "longitude", np.mod(lon, 360.0)),
        ]:
            var = d.createVariable(name, "f8", ("y", "x"))
            var.setncatts({"units": units, "standard_name": standard, "long_name": standard})
            var[:, :] = values
        grid = {
            "GRIB_gridType": "lambert",
            "GRIB_Nx": np.int64(NX),
            "GRIB_Ny": np.int64(NY),
            "GRIB_DxInMetres": float(DX),
            "GRIB_DyInMetres": float(DY),
            "GRIB_LaDInDegrees": LAD,
            "GRIB_LoVInDegrees": LOV % 360.0,
            "GRIB_Latin1InDegrees": LATIN1,
            "GRIB_Latin2InDegrees": LATIN2,
            "GRIB_iScansNegatively": np.int64(0),
            "GRIB_jScansPositively": np.int64(1),
            "GRIB_typeOfLevel": "heightAboveGround",
        }
        pairs = [
            # (u name, v name, GRIB flag or None, standard names or None)
            ("u10", "v10", 1, ("eastward_wind", "northward_wind")),
            ("u10_earth", "v10_earth", 0, ("eastward_wind", "northward_wind")),
            ("u10_bad", "v10_bad", 2, ("eastward_wind", "northward_wind")),
            ("u_plain", "v_plain", None, None),
        ]
        for un, vn, flag, standard in pairs:
            for name, values, param, short, long_name, std in [
                (un, u, 165, "10u", "10 metre U wind component", standard and standard[0]),
                (vn, v, 166, "10v", "10 metre V wind component", standard and standard[1]),
            ]:
                var = d.createVariable(name, "f4", ("y", "x"))
                atts = {**grid}
                if flag is not None:
                    atts.update({
                        "GRIB_paramId": np.int64(param),
                        "GRIB_shortName": short,
                        "GRIB_name": long_name,
                        "GRIB_units": "m s**-1",
                        "GRIB_uvRelativeToGrid": np.int64(flag),
                    })
                atts.update({"units": "m s**-1", "long_name": long_name})
                if std:
                    atts["standard_name"] = std
                atts["coordinates"] = "latitude longitude"
                var.setncatts(atts)
                var[:, :] = values
    print(f"  wrote {path.name} ({path.stat().st_size} bytes)")


def main() -> int:
    build_wrf()
    build_cfgrib()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Build the sample file the VS Code extension ships for its walkthrough (#1069).

The walkthrough opens a file, probes it and steps through time, so the sample
needs a time axis with more than one step and a field worth looking at. None
of the public-domain fixtures in the tree has one, so this builds one from the
product behind ``ersst_v5_187001_cdf1.nc``: NOAA's Extended Reconstructed Sea
Surface Temperature v5 (ERSST v5), a work of the U.S. Government in the public
domain ("No constraints on data access or use", per each file's ``license``
attribute).

It takes four monthly files of 2023 (January, April, July and October, so the
seasons move as you step) from NOAA NCEI and joins their ``sst`` fields into
one NetCDF-4 file:

* ``sst(time, lat, lon)``: the values unchanged, float32, ``_FillValue``
  -999 over land and sea ice. The singleton ``lev`` axis (0.2 m, the nominal
  buoy depth) is dropped and recorded in the variable's ``comment``. The
  identity ``scale_factor`` 1 and ``add_offset`` 0 are dropped.
* ``time``: each file's own value, in the units every modern ERSST file uses,
  ``days since 1854-01-15 00:00``, Gregorian calendar.
* ``lat`` and ``lon``: the 2° grid, unchanged. The ``sst`` variable's
  ``coordinates`` attribute, which names the dropped ``lev``, is dropped too.
* chunked one month per chunk, deflate level 9 behind shuffle.

The ``ssta`` anomaly field is left out to keep the package small.

Run from the repo root (needs ``netCDF4`` + ``numpy``; downloads about 670 KB)::

    python3 tools/build_extension_sample.py

It writes ``extension/samples/ersst_v5_2023_sst.nc``. Provenance is recorded
in ``extension/samples/NOTICE.md``.
"""
from __future__ import annotations

import hashlib
import tempfile
import urllib.request
from pathlib import Path

import netCDF4
import numpy as np

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "extension" / "samples" / "ersst_v5_2023_sst.nc"

# One single-argument urlopen per literal URL, so the URL a reviewer reads is
# the URL fetched (see the repository's semgrep rule on dynamic urllib use).
JAN_URL = "https://www.ncei.noaa.gov/pub/data/cmb/ersst/v5/netcdf/ersst.v5.202301.nc"
APR_URL = "https://www.ncei.noaa.gov/pub/data/cmb/ersst/v5/netcdf/ersst.v5.202304.nc"
JUL_URL = "https://www.ncei.noaa.gov/pub/data/cmb/ersst/v5/netcdf/ersst.v5.202307.nc"
OCT_URL = "https://www.ncei.noaa.gov/pub/data/cmb/ersst/v5/netcdf/ersst.v5.202310.nc"

# The SHA-256 of each source file as fetched on 2026-12-16. NOAA regenerates
# recent ERSST files (the 2023 ones were last modified 2026-12-03), so a
# rebuild checks it has the same inputs before it writes anything.
SOURCE_SHA256 = {
    JAN_URL: "a9696b975716c2133dc661a69711ded43f87489789251c6298fa5c1ae89c7d2c",
    APR_URL: "5d83c897403a93eebcb5ec1831a0fc83f6b169cd1f06363edba1a331998c6b47",
    JUL_URL: "f4cec2f4ab103f6cc02ba64a52f03685c13585a8e7d1aca5593e71700e93dda1",
    OCT_URL: "94d99bd5b9c0ef65f7c05514aa5319805ef74257bbd81d3d47eef06d87bf21d4",
}

TIME_UNITS = "days since 1854-01-15 00:00"

# Identity and attribution attributes worth keeping. Each month's own
# `id`, `time_coverage_*` and `date_*` describe that month alone.
KEEP_GLOBALS = [
    "Conventions",
    "metadata_link",
    "naming_authority",
    "title",
    "summary",
    "institution",
    "creator_url",
    "license",
    "product_version",
    "references",
    "source",
    "geospatial_lat_units",
    "geospatial_lat_resolution",
    "geospatial_lon_units",
    "geospatial_lon_resolution",
    "cdm_data_type",
    "keywords",
]


def fetch() -> list[bytes]:
    with urllib.request.urlopen(JAN_URL) as r:
        jan = r.read()
    with urllib.request.urlopen(APR_URL) as r:
        apr = r.read()
    with urllib.request.urlopen(JUL_URL) as r:
        jul = r.read()
    with urllib.request.urlopen(OCT_URL) as r:
        oct_ = r.read()
    blobs = [jan, apr, jul, oct_]
    for url, blob in zip([JAN_URL, APR_URL, JUL_URL, OCT_URL], blobs):
        got = hashlib.sha256(blob).hexdigest()
        if got != SOURCE_SHA256[url]:
            raise SystemExit(
                f"{url} has changed upstream: SHA-256 {got}, expected "
                f"{SOURCE_SHA256[url]}. NOAA has regenerated it. Check the "
                "change, then update SOURCE_SHA256 here and the provenance in "
                "extension/samples/NOTICE.md."
            )
    return blobs


def main() -> None:
    blobs = fetch()
    with tempfile.TemporaryDirectory() as tmp:
        paths = []
        for k, blob in enumerate(blobs):
            p = Path(tmp) / f"month{k}.nc"
            p.write_bytes(blob)
            paths.append(p)
        sources = [netCDF4.Dataset(p) for p in paths]
        try:
            build(sources)
        finally:
            for s in sources:
                s.close()
    print(f"wrote {OUT.relative_to(ROOT)} ({OUT.stat().st_size} bytes)")


def build(sources: list[netCDF4.Dataset]) -> None:
    first = sources[0]
    for s in sources:
        s.set_auto_maskandscale(False)
        assert s["time"].units == TIME_UNITS, s["time"].units
        assert s["time"].calendar == "gregorian", s["time"].calendar
        assert s["sst"].dimensions == ("time", "lev", "lat", "lon")
        assert s["sst"].shape[:2] == (1, 1)
        assert np.array_equal(s["lat"][:], first["lat"][:])
        assert np.array_equal(s["lon"][:], first["lon"][:])
        assert s["sst"].scale_factor == 1.0 and s["sst"].add_offset == 0.0
    OUT.parent.mkdir(parents=True, exist_ok=True)
    out = netCDF4.Dataset(OUT, "w", format="NETCDF4")
    try:
        for name in KEEP_GLOBALS:
            if name in first.ncattrs():
                out.setncattr(name, first.getncattr(name))
        out.setncattr("time_coverage_start", sources[0].time_coverage_start)
        out.setncattr("time_coverage_end", sources[-1].time_coverage_end)
        out.setncattr(
            "history",
            "Fieldglass walkthrough sample: the sst field of ERSST v5 for "
            "2023-01, 2023-04, 2023-07 and 2023-10, from ersst.v5.202301.nc, "
            "ersst.v5.202304.nc, ersst.v5.202307.nc and ersst.v5.202310.nc at "
            "https://www.ncei.noaa.gov/pub/data/cmb/ersst/v5/netcdf/, joined "
            "along time by tools/build_extension_sample.py; values unchanged.",
        )

        out.createDimension("time", len(sources))
        out.createDimension("lat", first.dimensions["lat"].size)
        out.createDimension("lon", first.dimensions["lon"].size)

        time = out.createVariable("time", "f8", ("time",))
        copy_attrs(first["time"], time)
        time[:] = [s["time"][0] for s in sources]

        for axis in ("lat", "lon"):
            v = out.createVariable(axis, "f8", (axis,))
            copy_attrs(first[axis], v)
            v[:] = first[axis][:]

        src = first["sst"]
        sst = out.createVariable(
            "sst",
            "f4",
            ("time", "lat", "lon"),
            zlib=True,
            complevel=9,
            shuffle=True,
            chunksizes=(1, first.dimensions["lat"].size, first.dimensions["lon"].size),
            fill_value=src._FillValue,
        )
        sst.set_auto_maskandscale(False)
        for name in src.ncattrs():
            # `coordinates` names the dropped `lev`; lat, lon and time are
            # coordinate variables and need no such list.
            if name in ("_FillValue", "scale_factor", "add_offset", "coordinates"):
                continue
            sst.setncattr(name, src.getncattr(name))
        sst.setncattr(
            "comment",
            "Measured at the nominal buoy depth of 0.2 m (the source's singleton lev axis).",
        )
        for k, s in enumerate(sources):
            sst[k, :, :] = s["sst"][0, 0, :, :]
    finally:
        out.close()


def copy_attrs(src: netCDF4.Variable, dst: netCDF4.Variable) -> None:
    for name in src.ncattrs():
        if name == "_FillValue":
            continue
        dst.setncattr(name, src.getncattr(name))


if __name__ == "__main__":
    main()

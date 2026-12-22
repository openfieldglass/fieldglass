#!/usr/bin/env python3
"""Build the validation-budget subset fixtures from public NCEP output (#2267, #2314).

`Grib2Reader::validate` stops decoding values once the fields it has decoded
state more points than the file's budget, 64 points for each byte of the file
and at least 67,108,864. A file of one parameter across many forecast steps
is small for its points when most of its fields are constant: a constant
field packs to no bits a value, so a message of a 1.9 million point grid
takes under 200 bytes. These files are that case, cut from real output, and
the tests check that validation checks every field of them.

Each message is a whole record cut out of the operational file by HTTP range,
using the `.idx` sidecar NCEP publishes beside it: a record runs from its
offset to one byte before the next record's, unmodified. NOAA's HRRR and GFS
output is in the public domain.

`hrrr_ltng_f01_f48.grib2`: HRRR CONUS (3 km, 1799 x 1059 points), the
2026-12-09 00Z run, `LTNG:entire atmosphere` (lightning threat) for each
forecast hour from 1 to 48, in that order.

`gfs_cicep_f000_f099.grib2`: GFS 0.25 degree (1440 x 721 points), the
2026-12-09 00Z run, `CICEP:surface` (categorical ice pellets) for the
analysis and each forecast hour from 1 to 99, in that order (#2314). NCEP
packs most of these in complex packing with spatial differencing (5.3), a
field of no ice pellets as one group 0 bits wide.

Usage:  python3 tools/build_grib2_budget_subset_fixtures.py
Needs:  network access to noaa-hrrr-bdp-pds.s3.amazonaws.com and
        noaa-gfs-bdp-pds.s3.amazonaws.com.
"""

from __future__ import annotations

import pathlib
import ssl
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "fieldglass-grib2" / "tests" / "validator_fixtures"

HRRR = "https://noaa-hrrr-bdp-pds.s3.amazonaws.com/hrrr.20261209/conus"
GFS = "https://noaa-gfs-bdp-pds.s3.amazonaws.com/gfs.20261209/00/atmos"
ALLOWED_HOSTS = ("noaa-hrrr-bdp-pds.s3.amazonaws.com", "noaa-gfs-bdp-pds.s3.amazonaws.com")


def opener() -> urllib.request.OpenerDirector:
    """An opener that follows https alone and no redirect, as
    `tools/fetch_perf_data.py` builds it."""
    director = urllib.request.OpenerDirector()
    director.add_handler(urllib.request.HTTPSHandler(context=ssl.create_default_context()))
    director.add_handler(urllib.request.UnknownHandler())
    return director


def fetch(url: str, first: int | None = None, last: int | None = None) -> bytes:
    """GET `url`, or its bytes `first` to `last` inclusive, or from `first`
    to its end when `last` is `None`."""
    if not any(url.startswith(f"https://{host}/") for host in ALLOWED_HOSTS):
        raise SystemExit(f"{url}: not on {' or '.join(ALLOWED_HOSTS)}")
    request = urllib.request.Request(url)
    if first is not None:
        request.add_header("Range", f"bytes={first}-{'' if last is None else last}")
    # Bound to a name of its own: this opens a URL, not a text file.
    open_url = opener().open
    with open_url(request, timeout=120) as response:
        expected = 200 if first is None else 206
        if response.status != expected:
            raise SystemExit(f"{url}: HTTP {response.status}, expected {expected}")
        return response.read()


def cut(url: str, wanted: str) -> bytes:
    """The one record of `url` whose `.idx` text, from its fourth field on,
    is `wanted`."""
    rows = [line.split(":") for line in fetch(url + ".idx").decode("ascii").splitlines() if line]
    for i, row in enumerate(rows):
        if ":".join(row[3:]) == wanted:
            start = int(row[1])
            end = int(rows[i + 1][1]) - 1 if i + 1 < len(rows) else None
            message = fetch(url, start, end)
            if not (message.startswith(b"GRIB") and message.endswith(b"7777")):
                raise SystemExit(f"{url} {wanted}: not one whole GRIB message")
            return message
    raise SystemExit(f"{url}: no record {wanted}")


def main() -> None:
    hrrr = b"".join(
        cut(f"{HRRR}/hrrr.t00z.wrfsfcf{h:02}.grib2", f"LTNG:entire atmosphere:{h} hour fcst:")
        for h in range(1, 49)
    )
    (OUT / "hrrr_ltng_f01_f48.grib2").write_bytes(hrrr)
    print(f"wrote hrrr_ltng_f01_f48.grib2 (48 messages, {len(hrrr)} bytes)")
    gfs = b"".join(
        cut(
            f"{GFS}/gfs.t00z.pgrb2.0p25.f{h:03}",
            "CICEP:surface:anl:" if h == 0 else f"CICEP:surface:{h} hour fcst:",
        )
        for h in range(100)
    )
    (OUT / "gfs_cicep_f000_f099.grib2").write_bytes(gfs)
    print(f"wrote gfs_cicep_f000_f099.grib2 (100 messages, {len(gfs)} bytes)")


if __name__ == "__main__":
    main()

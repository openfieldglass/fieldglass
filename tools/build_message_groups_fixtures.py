#!/usr/bin/env python3
"""Build the message-grouping fixtures from public GFS output (#2292).

`Session::message_groups` puts the messages of one parameter at one level
type into a group, with the level, forecast step, ensemble member and
reference time as its dimensions. These files hold real NCEP GFS messages
cut out of the 1-degree `pgrb2` files by HTTP range, using the `.idx` sidecar
NCEP publishes beside each file: each message runs from its record's offset
to one byte before the next record's, unmodified. NOAA's GFS output is in
the public domain.

`gfs_1p00_groups.grib2`, from the 2026-12-16 00Z run (and its 06Z run, for a
second reference time), in this order:

    f024  TMP at 1000, 850, 500 and 250 mb; at 2, 80 and 100 m above ground;
          at the surface; UGRD and VGRD at 10 m above ground; APCP 18-24 h
          and 0-24 h accumulations; RH at 0.04, 0.07, 0.1, 0.2, 0.4, 0.7 and
          1 mb (the first three are written in pascals below 1 hPa); CICEP at
          the surface, instant and 18-24 h average
    f027  RH at 0.07, 0.1 and 0.2 mb; CICEP instant and 24-27 h average;
          APCP 24-27 h accumulation
    f030  RH at 0.1 mb; CICEP instant and 24-30 h average; APCP 24-30 h
          accumulation
    06Z f018  RH at 0.1 and 0.2 mb; CICEP instant and 12-18 h average
    f027, f030  APCP 0-27 h and 0-30 h accumulations (running totals)

`two_grids_groups.grib2`: the f024 RH at 0.1 and 0.2 mb, then the same two
messages with their grid moved one degree east (§3 template 3.0 `Lo1` from 0
to 1 degree and `Lo2` from 359 to 360 degrees, octets 51-54 and 60-63 of §3).
The values and every other octet are the originals'. A grid of the same size
in another place is another grid.

Usage:  python3 tools/build_message_groups_fixtures.py
Needs:  network access to noaa-gfs-bdp-pds.s3.amazonaws.com.
"""

from __future__ import annotations

import pathlib
import ssl
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "fieldglass" / "tests" / "fixtures"

BASE = "https://noaa-gfs-bdp-pds.s3.amazonaws.com/gfs.20261216"

# Each file and the `.idx` records to cut from it, by the record's text from
# its fourth field on (`TMP:850 mb:24 hour fcst:`), in fixture order.
CUTS = [
    (
        "00/atmos/gfs.t00z.pgrb2.1p00.f024",
        [
            "TMP:1000 mb:24 hour fcst:",
            "TMP:850 mb:24 hour fcst:",
            "TMP:500 mb:24 hour fcst:",
            "TMP:250 mb:24 hour fcst:",
            "TMP:2 m above ground:24 hour fcst:",
            "TMP:80 m above ground:24 hour fcst:",
            "TMP:100 m above ground:24 hour fcst:",
            "TMP:surface:24 hour fcst:",
            "UGRD:10 m above ground:24 hour fcst:",
            "VGRD:10 m above ground:24 hour fcst:",
            "APCP:surface:18-24 hour acc fcst:",
            "APCP:surface:0-1 day acc fcst:",
            "RH:0.04 mb:24 hour fcst:",
            "RH:0.07 mb:24 hour fcst:",
            "RH:0.1 mb:24 hour fcst:",
            "RH:0.2 mb:24 hour fcst:",
            "RH:0.4 mb:24 hour fcst:",
            "RH:0.7 mb:24 hour fcst:",
            "RH:1 mb:24 hour fcst:",
            "CICEP:surface:24 hour fcst:",
            "CICEP:surface:18-24 hour ave fcst:",
        ],
    ),
    (
        "00/atmos/gfs.t00z.pgrb2.1p00.f027",
        [
            "RH:0.07 mb:27 hour fcst:",
            "RH:0.1 mb:27 hour fcst:",
            "RH:0.2 mb:27 hour fcst:",
            "CICEP:surface:27 hour fcst:",
            "CICEP:surface:24-27 hour ave fcst:",
            "APCP:surface:24-27 hour acc fcst:",
        ],
    ),
    (
        "00/atmos/gfs.t00z.pgrb2.1p00.f030",
        [
            "RH:0.1 mb:30 hour fcst:",
            "CICEP:surface:30 hour fcst:",
            "CICEP:surface:24-30 hour ave fcst:",
            "APCP:surface:24-30 hour acc fcst:",
        ],
    ),
    (
        "06/atmos/gfs.t06z.pgrb2.1p00.f018",
        [
            "RH:0.1 mb:18 hour fcst:",
            "RH:0.2 mb:18 hour fcst:",
            "CICEP:surface:18 hour fcst:",
            "CICEP:surface:12-18 hour ave fcst:",
        ],
    ),    # Two running totals, after the rest so the messages above keep their
    # positions.
    ("00/atmos/gfs.t00z.pgrb2.1p00.f027", ["APCP:surface:0-27 hour acc fcst:"]),
    ("00/atmos/gfs.t00z.pgrb2.1p00.f030", ["APCP:surface:0-30 hour acc fcst:"]),
]

# The two messages of `two_grids_groups.grib2`, as positions in the GFS
# fixture: the f024 RH at 0.1 and 0.2 mb.
TWO_GRIDS = [14, 15]

ALLOWED_HOST = "noaa-gfs-bdp-pds.s3.amazonaws.com"


def opener() -> urllib.request.OpenerDirector:
    """An opener that follows https alone and no redirect, as
    `tools/fetch_perf_data.py` builds it."""
    director = urllib.request.OpenerDirector()
    director.add_handler(urllib.request.HTTPSHandler(context=ssl.create_default_context()))
    director.add_handler(urllib.request.UnknownHandler())
    return director


def fetch(url: str, first: int | None = None, last: int | None = None) -> bytes:
    """GET `url`, or its bytes `first` to `last` inclusive."""
    if not url.startswith(f"https://{ALLOWED_HOST}/"):
        raise SystemExit(f"{url}: not on {ALLOWED_HOST}")
    request = urllib.request.Request(url)
    if first is not None:
        request.add_header("Range", f"bytes={first}-{last}")
    # Bound to a name of its own: this opens a URL, not a text file.
    open_url = opener().open
    with open_url(request, timeout=120) as response:
        expected = 200 if first is None else 206
        if response.status != expected:
            raise SystemExit(f"{url}: HTTP {response.status}, expected {expected}")
        return response.read()


def records(idx: str) -> list[tuple[str, int, int | None]]:
    """Each `.idx` record as (its text from the fourth field, first byte,
    last byte), the last record's last byte `None`."""
    rows = [line.split(":") for line in idx.splitlines() if line]
    out = []
    for i, row in enumerate(rows):
        start = int(row[1])
        end = int(rows[i + 1][1]) - 1 if i + 1 < len(rows) else None
        out.append((":".join(row[3:]), start, end))
    return out


def cut(path: str, wanted: list[str]) -> list[bytes]:
    url = f"{BASE}/{path}"
    index = {text: (start, end) for text, start, end in records(fetch(url + ".idx").decode("ascii"))}
    messages = []
    for text in wanted:
        start, end = index[text]
        message = fetch(url, start, end)
        if not (message.startswith(b"GRIB") and message.endswith(b"7777")):
            raise SystemExit(f"{path} {text}: not one whole GRIB message")
        messages.append(message)
    return messages


def section_offset(message: bytes, number: int) -> int:
    """Where section `number` starts in a one-field GRIB2 message."""
    at = 16
    while at < len(message) - 4:
        if message[at + 4] == number:
            return at
        at += int.from_bytes(message[at : at + 4], "big")
    raise SystemExit(f"no section {number}")


def moved_east(message: bytes) -> bytes:
    """`message` with its template 3.0 grid one degree further east."""
    s3 = section_offset(message, 3)
    if int.from_bytes(message[s3 + 12 : s3 + 14], "big") != 0:
        raise SystemExit("not a template 3.0 grid")
    out = bytearray(message)
    for octet in (51, 60):  # Lo1 and Lo2, in micro-degrees
        at = s3 + octet - 1
        value = int.from_bytes(out[at : at + 4], "big") + 1_000_000
        out[at : at + 4] = value.to_bytes(4, "big")
    return bytes(out)


def main() -> None:
    messages = [m for path, wanted in CUTS for m in cut(path, wanted)]
    gfs = b"".join(messages)
    (OUT / "gfs_1p00_groups.grib2").write_bytes(gfs)
    print(f"wrote gfs_1p00_groups.grib2 ({len(messages)} messages, {len(gfs)} bytes)")
    pair = [messages[i] for i in TWO_GRIDS]
    two = b"".join(pair + [moved_east(m) for m in pair])
    (OUT / "two_grids_groups.grib2").write_bytes(two)
    print(f"wrote two_grids_groups.grib2 (4 messages, {len(two)} bytes)")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Build the view documents and PNGs `ViewSpec` is tested on (#1528).

Writes `crates/fieldglass/tests/fixtures/views/`:

    message.fgview.json    a GRIB2 message with every group set
    variable.fgview.json   a NetCDF variable, held by dimension names
    minimal.fgview.json    a version, a source and a field, nothing else
    extra_keys.fgview.json message.fgview.json with keys no reader knows,
                           in its groups, in its message identities and
                           in a surface within one
    newer.fgview.json      version 3
    record_v1.fgview.json  a version 1 record, the VS Code extension's own
    unknown_target.fgview.json  a map target no list holds
    short_identity.fgview.json  a message identity with only its edition
    newer_writer.fgview.json  version 2 with a scale mode this build does
                           not know, written by a newer Fieldglass
    arrows.fgview.json     a GRIB2 message with arrows from a picked u/v
                           pair of other messages (#1048)
    slice_arrows.fgview.json  a NetCDF variable with arrows from two other
                           variables held at its slice (#1048)
    arrows_elsewhere.fgview.json  slice_arrows.fgview.json with u held at
                           another time step than the map, which is refused
    identity_wrong_type.fgview.json  message.fgview.json with a parameter
                           category written as a string (#2149)
    empty_axis.fgview.json  minimal.fgview.json with no name for its x
    blank_uri.fgview.json  minimal.fgview.json with a source URI of spaces
    inverted_window.fgview.json  variable.fgview.json with its manual
                           window's south edge above its north edge
    inverted_range.fgview.json  message.fgview.json with its manual range's
                           low end above its high end
    equal_range.fgview.json  message.fgview.json with its manual range's two
                           ends equal
    equal_window.fgview.json  variable.fgview.json with its manual window's
                           south and north edges equal
    inverted_lon_window.fgview.json  variable.fgview.json with its manual
                           window's west edge east of its east edge, a
                           window across the antimeridian (#2791; refused
                           before it)
    partial_window.fgview.json  variable.fgview.json with its manual
                           window's east edge null, which is refused (#2791)
    dateline_window.fgview.json  variable.fgview.json with its manual window
                           179 to -179.5, a box across the date line (#2791)
    turn_lon_window.fgview.json  variable.fgview.json with its manual
                           window's east edge a whole turn west of its west
                           edge, which encloses no longitude and is refused
    empty_surface.fgview.json  message.fgview.json with a first surface of {},
                           which would match any level (#2153)
    partial_surface.fgview.json  message.fgview.json with a first surface of
                           its type alone, which would match any pressure level
    no_view.png            a 2 x 2 RGB picture with no view chunk
    with_view.png          no_view.png with message.fgview.json in an iTXt
                           chunk, written here rather than by the code under
                           test, so the bytes `png_with_view` writes are
                           checked against a second writer
    view_bad_crc.png       with_view.png with its view chunk's CRC wrong
    two_views.png          with_view.png with a second view chunk
    compressed_view.png    no_view.png with a compressed view chunk
    view_not_utf8.png      no_view.png with a view chunk whose text is not
                           UTF-8

The documents are written as `serde_json::to_string_pretty` writes a
`ViewSpec`: the struct's keys in declaration order, two-space indents, and
the keys of an identity in sorted order, which is the order serde_json writes
a map in with or without its `preserve_order` feature. So
`write_view(read_view(text)) == text` holds for each readable one.

The identities are the real fingerprints of `gfs_0p25_rh_2mb.grib2` (in this
directory's parent) and of the GRIB1 fixture
`crates/fieldglass-grib1/tests/fixtures/cmc_wind_300_2010052400_p012.grib`,
as `Session::message(0).fingerprint` serializes them.

The PNG chunk is checked with Pillow, an independent reader, when it is
installed: `Image.open(...).text` must hold the view under its keyword.

The collection is append-only (ADR-0023 decision 14): a view a released
Fieldglass wrote has to keep opening, so a file once committed never changes.
It starts at 0.7.0, the first release that writes views: the files were
rebuilt once before it, when #2149 renamed two keys of the unreleased format.
This script writes only the files that are missing, and refuses to run when
one already there would come out different. `tests/view_spec.rs` pins every
committed file by SHA-256 as well. A new case is a new file, with a new name.

Usage:  python3 tools/build_view_fixtures.py
"""

from __future__ import annotations

import copy
import io
import json
import pathlib
import struct
import zlib

OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/fieldglass/tests/fixtures/views"
KEYWORD = "fieldglass:view"

GRIB2_IDENTITY = {
    "edition": "grib2",
    "discipline": 0,
    "productTemplate": 0,
    "productOctets": None,
    "ensembleType": None,
    "ensembleMember": None,
    "derivedForecast": None,
    "localCentre": None,
    "parameterCategory": 1,
    "parameterNumber": 1,
    "firstSurface": {"surfaceType": 100, "scaleFactor": 0, "scaledValue": 200},
    "secondSurface": {"surfaceType": 255, "scaleFactor": 0, "scaledValue": 0},
    "referenceTime": "2026-09-04T00:00:00Z",
    "forecastTimeUnit": 1,
    "forecastTime": 0,
    "rangeEnd": None,
    "statistics": [],
    "gridTemplate": 0,
    "dimensions": [1440, 721],
    "dataPoints": 1038240,
}

GRIB1_IDENTITY = {
    "edition": "grib1",
    "tableVersion": 2,
    "parameter": 32,
    "localCentre": None,
    "levelType": 100,
    "levelOctets": [1, 44],
    "referenceTime": "2010-05-24T00:00:00Z",
    "timeUnit": 1,
    "p1": 0,
    "p2": 12,
    "timeRange": 10,
    "extensionOctets": "000000000000000000000000",
    "gridType": 5,
    "gridNumber": None,
    "dimensions": [135, 95],
}


def ordered(d):
    """`d` with its keys sorted at every depth, as serde_json writes a map."""
    if isinstance(d, dict):
        return {k: ordered(d[k]) for k in sorted(d)}
    if isinstance(d, list):
        return [ordered(x) for x in d]
    return d


def message(index: int, identity: dict) -> dict:
    return {"kind": "message", "index": index, "identity": ordered(identity)}


MESSAGE = {
    "version": 2,
    "fieldglass": "0.7.0",
    "source": {"kind": "file", "uri": "./gfs_0p25_rh_2mb.grib2"},
    "selection": message(0, GRIB2_IDENTITY),
    "colormap": {"name": "viridis", "reverse": True},
    "scaleMode": "log10",
    "range": {"mode": "manual", "min": 0.5, "max": 100.0},
    "projection": {
        "target": "polar_stereographic",
        "preset": "south",
        "centerLat": None,
        "centerLon": -45.0,
        "resampling": "bilinear",
        "orientation": "flipped",
    },
    "camera": {"mode": "auto", "latMin": None, "latMax": None, "lonMin": None, "lonMax": None},
    "overlays": {
        "layers": {
            "coastlines": {"on": True, "color": "#ff8800", "width": 1.5},
            "graticule": {"on": True, "color": None, "width": None},
        },
        "graticuleSpacing": 15.0,
        "contours": {"on": True, "color": None, "width": 0.8, "interval": 10.0, "only": False},
        "arrows": None,
    },
    "compare": {"op": "a_minus_b", "fieldB": message(0, GRIB1_IDENTITY)},
    "animation": None,
    "plots": {"zonal": True, "line": False, "lineAxis": None},
}

VARIABLE = {
    "version": 2,
    "fieldglass": "0.7.0",
    "source": {"kind": "store", "uri": "file:///data/era5.zarr"},
    "selection": {
        "kind": "variable",
        "variable": "t",
        "y": "lat",
        "x": "lon",
        "indices": {"lat": 0, "level": 1, "lon": 0, "time": 3},
    },
    "colormap": None,
    "scaleMode": "linear",
    "range": {"mode": "auto", "min": None, "max": None},
    "projection": {
        "target": "equirectangular",
        "preset": None,
        "centerLat": None,
        "centerLon": None,
        "resampling": "nearest",
        "orientation": "north_up",
    },
    "camera": {"mode": "manual", "latMin": -10.0, "latMax": 60.5, "lonMin": 170.0, "lonMax": 250.0},
    "overlays": None,
    "compare": {
        "op": "mean",
        "fieldB": {
            "kind": "variable",
            "variable": "t",
            "y": "lat",
            "x": "lon",
            "indices": {"lat": 0, "level": 0, "lon": 0, "time": 3},
        },
    },
    "animation": {"dim": "time", "speed": 2.0, "loop": True},
    "plots": {"zonal": False, "line": True, "lineAxis": "level"},
}

MINIMAL = {
    "version": 2,
    "source": {"kind": "file", "uri": "file:///data/t2m.nc"},
    "selection": {"kind": "variable", "variable": "t2m", "y": "latitude", "x": "longitude", "indices": {}},
}

EXTRA_KEYS = copy.deepcopy(MESSAGE)
EXTRA_KEYS["rotation"] = {"degrees": 90}
EXTRA_KEYS["colormap"] = {"name": "viridis", "reverse": True, "gamma": 2.2}
# A key no fingerprint has, in each identity: a reader drops it (#2149).
EXTRA_KEYS["selection"]["identity"] = ordered(
    dict(
        GRIB2_IDENTITY,
        mysteryKey={"nested": [1, 2]},
        # And one a surface does not have, within a field it does.
        firstSurface=dict(GRIB2_IDENTITY["firstSurface"], mysteryKey=7),
    )
)
EXTRA_KEYS["compare"]["fieldB"]["identity"] = ordered(dict(GRIB1_IDENTITY, productOctets="0a0b"))

NEWER = {"version": 3, "selection": {"kind": "time_series"}}

# A version 1 record as `extension/src/webview/render-panel/view-record.ts`
# writes one: control values as text, `flipY` and `log` booleans.
RECORD_V1 = {
    "version": 1,
    "source": {"kind": "file", "uri": "file:///data/gfs.grib2"},
    "selection": {"kind": "message", "index": 0, "key": GRIB2_IDENTITY},
    "scale": {"log": True},
    "projection": {"target": "source", "flipY": True},
}

UNKNOWN_TARGET = {
    "version": 2,
    "source": {"kind": "file", "uri": "gfs_0p25_rh_2mb.grib2"},
    "selection": message(0, GRIB2_IDENTITY),
    "projection": {"target": "lambert_conformal"},
}

SHORT_IDENTITY = {
    "version": 2,
    "source": {"kind": "file", "uri": "gfs_0p25_rh_2mb.grib2"},
    "selection": {"kind": "message", "index": 0, "identity": {"edition": "grib2"}},
}

NEWER_WRITER = {
    "version": 2,
    "fieldglass": "99.0.0",
    "source": {"kind": "file", "uri": "gfs_0p25_rh_2mb.grib2"},
    "selection": message(0, GRIB2_IDENTITY),
    "scaleMode": "cube_root",
}


# Arrows over the field drawn from a pair the user picked (#1048): u and v
# are named as the field drawn is, by index and identity.
UGRD_IDENTITY = dict(GRIB2_IDENTITY, parameterCategory=2, parameterNumber=2)
VGRD_IDENTITY = dict(GRIB2_IDENTITY, parameterCategory=2, parameterNumber=3)
ARROWS = {
    "version": 2,
    "fieldglass": "0.7.0",
    "source": {"kind": "file", "uri": "./gfs_t_wind.grib2"},
    "selection": message(0, GRIB2_IDENTITY),
    "overlays": {
        "layers": {},
        "graticuleSpacing": None,
        "contours": None,
        "arrows": {
            "on": True,
            "u": message(1, UGRD_IDENTITY),
            "v": message(2, VGRD_IDENTITY),
            "picked": True,
            "spacing": 40.0,
            "color": None,
            "width": 1.0,
        },
    },
}

# The same on a NetCDF slice: u and v are variables held at the slice the
# map draws, by dimension name, and the row started on them itself.
SLICE = {"y": "lat", "x": "lon", "indices": {"lat": 0, "lon": 0, "time": 1}}
SLICE_ARROWS = {
    "version": 2,
    "fieldglass": "0.7.0",
    "source": {"kind": "file", "uri": "./wind_1048.nc"},
    "selection": dict({"kind": "variable", "variable": "t2m"}, **SLICE),
    "overlays": {
        "layers": {},
        "graticuleSpacing": None,
        "contours": None,
        "arrows": {
            "on": True,
            "u": dict({"kind": "variable", "variable": "u10"}, **SLICE),
            "v": dict({"kind": "variable", "variable": "v10"}, **SLICE),
            "picked": False,
            "spacing": None,
            "color": "#202020",
            "width": None,
        },
    },
}


# A u held at another step than the map's: arrows are drawn at the map's
# slice, so a reader refuses it rather than draw it there.
ARROWS_ELSEWHERE = json.loads(json.dumps(SLICE_ARROWS))
ARROWS_ELSEWHERE["overlays"]["arrows"]["u"]["indices"]["time"] = 0

# Values a reader refuses whoever wrote them (#2149), one document each.
IDENTITY_WRONG_TYPE = copy.deepcopy(MESSAGE)
IDENTITY_WRONG_TYPE["selection"]["identity"]["parameterCategory"] = "1"
EMPTY_AXIS = copy.deepcopy(MINIMAL)
EMPTY_AXIS["selection"]["x"] = ""
BLANK_URI = copy.deepcopy(MINIMAL)
BLANK_URI["source"]["uri"] = "   "
INVERTED_WINDOW = copy.deepcopy(VARIABLE)
INVERTED_WINDOW["camera"]["latMin"] = 60.5
INVERTED_WINDOW["camera"]["latMax"] = -10.0
INVERTED_RANGE = copy.deepcopy(MESSAGE)
INVERTED_RANGE["range"]["min"] = 100.0
INVERTED_RANGE["range"]["max"] = 0.5
EQUAL_RANGE = copy.deepcopy(MESSAGE)
EQUAL_RANGE["range"]["min"] = 5.0
EQUAL_RANGE["range"]["max"] = 5.0
EQUAL_WINDOW = copy.deepcopy(VARIABLE)
EQUAL_WINDOW["camera"]["latMin"] = 20.0
EQUAL_WINDOW["camera"]["latMax"] = 20.0
INVERTED_LON_WINDOW = copy.deepcopy(VARIABLE)
INVERTED_LON_WINDOW["camera"]["lonMin"] = 250.0
INVERTED_LON_WINDOW["camera"]["lonMax"] = 170.0
PARTIAL_WINDOW = copy.deepcopy(VARIABLE)
PARTIAL_WINDOW["camera"]["lonMax"] = None
DATELINE_WINDOW = copy.deepcopy(VARIABLE)
DATELINE_WINDOW["camera"].update(latMin=-30.0, latMax=30.0, lonMin=179.0, lonMax=-179.5)
TURN_LON_WINDOW = copy.deepcopy(VARIABLE)
TURN_LON_WINDOW["camera"]["lonMin"] = 10.0
TURN_LON_WINDOW["camera"]["lonMax"] = -350.0
EMPTY_SURFACE = copy.deepcopy(MESSAGE)
EMPTY_SURFACE["selection"]["identity"]["firstSurface"] = {}
PARTIAL_SURFACE = copy.deepcopy(MESSAGE)
PARTIAL_SURFACE["selection"]["identity"]["firstSurface"] = {"surfaceType": 100}


def chunk(kind: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def png(view_text: str | None) -> bytes:
    """A 2 x 2 RGB picture, with `view_text` in an iTXt chunk before IEND."""
    ihdr = struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0)
    rows = b"\x00" + bytes([255, 0, 0, 0, 255, 0]) + b"\x00" + bytes([0, 0, 255, 255, 255, 255])
    out = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(rows, 9))
    if view_text is not None:
        # Keyword, NUL, compression flag 0, method 0, empty language tag and
        # translated keyword, the text (ISO/IEC 15948 §11.3.4.5).
        out += chunk(b"iTXt", KEYWORD.encode("latin-1") + b"\x00\x00\x00\x00\x00" + view_text.encode("utf-8"))
    return out + chunk(b"IEND", b"")


def itxt(flag: int, text: bytes) -> bytes:
    """The data of a view chunk: keyword, flag, method 0, no language tag or
    translated keyword, and `text` as it stands."""
    return KEYWORD.encode("latin-1") + bytes([0, flag, 0, 0, 0]) + text


def before_iend(picture: bytes, extra: bytes) -> bytes:
    """`picture` with the chunk bytes `extra` placed just before its IEND."""
    return picture[:-12] + extra + picture[-12:]


def pretty(doc: dict) -> str:
    return json.dumps(doc, indent=2, ensure_ascii=False) + "\n"


def write_new(name: str, data: bytes) -> None:
    """Write `data` to `name` when it is missing; refuse to change one there."""
    path = OUT / name
    if path.exists():
        if path.read_bytes() != data:
            raise SystemExit(
                f"{name} is committed and would change; the views collection is append-only "
                "(ADR-0023), so add a new file instead"
            )
        return
    path.write_bytes(data)
    print(f"wrote {name}")


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    docs = {
        "message.fgview.json": MESSAGE,
        "variable.fgview.json": VARIABLE,
        "minimal.fgview.json": MINIMAL,
        "extra_keys.fgview.json": EXTRA_KEYS,
        "newer.fgview.json": NEWER,
        "record_v1.fgview.json": RECORD_V1,
        "unknown_target.fgview.json": UNKNOWN_TARGET,
        "short_identity.fgview.json": SHORT_IDENTITY,
        "newer_writer.fgview.json": NEWER_WRITER,
        "arrows.fgview.json": ARROWS,
        "slice_arrows.fgview.json": SLICE_ARROWS,
        "arrows_elsewhere.fgview.json": ARROWS_ELSEWHERE,
        "identity_wrong_type.fgview.json": IDENTITY_WRONG_TYPE,
        "empty_axis.fgview.json": EMPTY_AXIS,
        "blank_uri.fgview.json": BLANK_URI,
        "inverted_window.fgview.json": INVERTED_WINDOW,
        "inverted_range.fgview.json": INVERTED_RANGE,
        "equal_range.fgview.json": EQUAL_RANGE,
        "equal_window.fgview.json": EQUAL_WINDOW,
        "inverted_lon_window.fgview.json": INVERTED_LON_WINDOW,
        "empty_surface.fgview.json": EMPTY_SURFACE,
        "partial_surface.fgview.json": PARTIAL_SURFACE,
        "partial_window.fgview.json": PARTIAL_WINDOW,
        "dateline_window.fgview.json": DATELINE_WINDOW,
        "turn_lon_window.fgview.json": TURN_LON_WINDOW,
    }
    compact = json.dumps(MESSAGE, separators=(",", ":"), ensure_ascii=False)
    files = {name: pretty(doc).encode("utf-8") for name, doc in docs.items()}
    files["no_view.png"] = png(None)
    files["with_view.png"] = png(compact)
    # The refusals a reader of the chunk gives, one PNG each.
    damaged = bytearray(files["with_view.png"])
    damaged[-12 - 4] ^= 0x01
    files["view_bad_crc.png"] = bytes(damaged)
    files["two_views.png"] = before_iend(files["with_view.png"], chunk(b"iTXt", itxt(0, compact.encode("utf-8"))))
    files["compressed_view.png"] = before_iend(
        files["no_view.png"], chunk(b"iTXt", itxt(1, zlib.compress(compact.encode("utf-8"), 9)))
    )
    files["view_not_utf8.png"] = before_iend(files["no_view.png"], chunk(b"iTXt", itxt(0, b"\xff\xfe")))
    # Every file is compared before any is written, so a refusal leaves the
    # collection as it was.
    for name, data in files.items():
        path = OUT / name
        if path.exists() and path.read_bytes() != data:
            write_new(name, data)
    for name, data in files.items():
        write_new(name, data)
    try:
        from PIL import PngImagePlugin
    except ImportError:
        print("Pillow is not installed; the iTXt chunk was not checked by a second reader")
        return
    # The PNG reader itself, built on the bytes: `Image.open` reads the same.
    with PngImagePlugin.PngImageFile(io.BytesIO((OUT / "with_view.png").read_bytes())) as im:
        im.load()
        assert im.text.get(KEYWORD) == compact, "Pillow reads the view chunk back"
    print("Pillow reads the view chunk back")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Build the GeoTIFF fixture matrix and its GDAL oracles (#1976, #1977, #1980).

Every fixture is the same real 64 x 48 crop of a CHIRPS v2.0 monthly
precipitation COG, rewritten by `gdal_translate` with a different layout:
classic TIFF and BigTIFF, little- and big-endian, strips and tiles, chunky and
planar, with overviews, with an internal mask, all ten sample types from 8 to
64 bits, five compressions, three predictors, and three imagery layouts (RGB
with JPEG tables, palette, RGBA with an extra sample). The multi-band data
fixtures go through a VRT that scales each band differently, so a reader that
mixes bands up can't match.

CHIRPS is in the public domain: "To the extent possible under the law, Pete
Peterson has waived all copyright and related or neighboring rights to CHIRPS.
CHIRPS data is in the public domain as registered with Creative Commons."
(https://www.chc.ucsb.edu/data/chirps). See the fixtures' NOTICE.md.

Three oracles, all GDAL 3.12.2 (see NOTICE.md for why two installs):

* `<name>.gdal.ref.json` is `gdalinfo -json <name>` verbatim, from the official
  GDAL Docker image `ghcr.io/osgeo/gdal:ubuntu-small-3.12.2`, by digest. The PyPI wheel
  ships no command-line tools, so `gdal_translate`, `gdaladdo` and `gdalinfo`
  run from the image.
* `<name>.blocks.ref.json` is where GDAL says each block of each band of the
  full image and of every overview starts and how long it is, read through
  the `TIFF` metadata domain (`BLOCK_OFFSET_x_y` / `BLOCK_SIZE_x_y`) with the
  pinned `rasterio==1.5.2` wheel, which bundles GDAL 3.12.2. Its GDAL version
  is asserted below, so a different wheel fails rather than writes. The same
  file holds each level's internal-mask blocks, read from `GetMaskBand()` with
  the image's own `osgeo.gdal`, since rasterio does not reach a mask band's
  metadata.
* `<name>.values.ref.json` is every sample GDAL reads from each band of the
  full image and of every overview, through the same rasterio wheel, for every
  fixture whose pixels the crate decodes (not the imagery). Floating-point
  samples are written as their IEEE 754 bits, so the comparison is exact.

For the array source (#1980) it writes three more fixtures (a fractional
and a NaN no-data, and three Int16 bands with their own scale, offset, units
and description in `GDAL_METADATA`) and two more oracles from the image:

* `<name>.locations.ref.json` is `gdallocationinfo -xml` at fixed pixels and
  at longitude/latitude points (`-wgs84`), on those three and three matrix
  fixtures.
* `cog_layout.ref.json` is what GDAL's COG validator
  (`osgeo_utils.samples.validate_cloud_optimized_geotiff`, full check)
  reports for every top-level fixture.

`--arrays` writes only those.

For masks (#1980) it writes three more, from the committed `strips_le_f32.tif`
(the crop as published, with no-data -9999), and one more oracle:

* `mask_internal_f32` is a 61 x 45 crop of it with an internal mask that
  hides the sea and no `GDAL_NODATA`, so only the mask can hide those cells.
  61 columns make a one-bit mask row end inside a byte.
* `mask_sparse_f32` is the same mask on the whole crop in 16 x 16 tiles,
  written with `SPARSE_OK`, so its all-sea mask tile is never written.
* `alpha_u8_gray` is a Byte gray band with an unassociated alpha band
  (`ALPHA=YES`), the alpha 0 on the sea and partly transparent on most of
  the land.
* `<name>.mask.ref.json` is, per band, `GetMaskFlags()` and every value of
  `GetMaskBand()`, from the image's own `osgeo.gdal`.

`--masks` writes only those, and `cog_layout.ref.json`, which covers them.

It also writes `tests/fixtures/hand/`: files built byte by byte here, for
what GDAL never writes but a reader must still read as GDAL does (a predictor
tag on uncompressed and PackBits blocks, and no-data values that a sample
type can't hold, on unwritten blocks and as written). Each has a
`<name>.values.ref.json` from the same rasterio wheel, one entry per IFD
(read as `GTIFF_DIR:n:`). `--hand` writes only those. One of them,
`fill_order`, holds samples stored with `FillOrder` 2, each byte's bits
reversed before (as libtiff reads it) any decompression. `--hand` also
writes two files there with no values file, since they hold images
Fieldglass lists and does not read: `mixed_sample_types` and
`complex_samples` (#2537).

And `tests/fixtures/masks/` (#1980): small mask cases, each with a
`<name>.mask.ref.json` holding per band its color interpretation,
`GetMaskFlags()`, every value of `GetMaskBand()` and of the band, and
`ComputeStatistics(False)`, from the image's own `osgeo.gdal`.

* `mask_bits3`, `mask_fill_order` and `mask_g4` are built byte by byte
  here: an internal mask of 3-bit samples that run across bytes, a one-bit
  mask stored with `FillOrder` 2 and deflated, and a one-bit mask in CCITT
  Group 4, which this crate does not decode.
* `union_f32` and `alpha_three_band` are written by GDAL, the two cases
  where the reader departs from GDAL's mask band on purpose: no-data and an
  internal mask that disagree (GDAL's mask band follows the mask, its
  statistics follow both), and alpha named by `ExtraSamples` on three bands
  (GDAL's mask band takes alpha only on 2 or 4 bands).

`--mask-cases` writes only those.

For half precision (#2064) it writes five `Float16` fixtures. GDAL 3.12.2
refuses to write `Float16` with the floating-point predictor ("PREDICTOR=3 is
only supported with Float32 or Float64"); 3.12.3 writes it, so these are
written by the GDAL 3.12.3 image, by digest, and read back for every oracle
by the same 3.12.2 installs as the rest of the matrix. Three are the
committed `strips_le_f32.tif`, whose no-data -9999 they inherit and whose
-9999 sea GDAL stores as -10000, the nearest half: big-endian tiles with
predictor 3, big-endian strips with horizontal differencing, and
little-endian uncompressed tiles with `SPARSE_OK`. The fourth is the
three-band VRT, chunky, with predictor 3. The fifth, `specials_le_f16_deflate_pred3`, holds half bit
patterns the crop can't: signed zeros, subnormals, the largest finite half,
infinities and NaNs, written through the image's `osgeo.gdal`. A `float16`
sample's value oracle is its 16 bits. `--float16` writes only those, and
`cog_layout.ref.json`.

`--float16-evidence` records where GDAL and IEEE 754 part ways on halves, in
`divergence/f16_gdal_overflow.gdal_evidence.ref.json`, for both pinned GDAL
images. It writes `divergence/f16_gdal_overflow.tif` with 3.12.3 (doubles just past the largest half,
no-data 65519, one block left unwritten), scans every `float32` from 65400 to
65600 through `gdal_translate -ot Float16` and through `WriteArray` against
NumPy's IEEE rounding, and reads GDAL's mask band and statistics on
`tiles_be_f16_deflate_pred3`.

Run from the repository root, with Docker and the pinned rasterio installed in
the pre-commit Python environment:

    python3 -m pip install rasterio==1.5.2
    python3 tools/build_geotiff_fixtures.py

The test suite needs neither GDAL install, nor the network: the fixtures and
the oracles are committed.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import urllib.request
import zlib
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
FIXTURES = REPO / "crates" / "fieldglass-geotiff" / "tests" / "fixtures"
CACHE = REPO / "target" / "geotiff-fixture-cache"

# A real CHIRPS v2.0 global monthly COG, January 2020 (final product).
SOURCE_URL = "https://data.chc.ucsb.edu/products/CHIRPS/v2.0/global_monthly/cogs/chirps-v2.0.2020.01.cog"
SOURCE_NAME = "chirps-v2.0.2020.01.cog"
SOURCE_SHA256 = "5f21b3f28eb8da71c1d56dc627ab28fbc34d6f7ddafec77444da98f5553eacf3"

# `ghcr.io/osgeo/gdal:ubuntu-small-3.12.2`, pinned by digest so a re-pushed tag
# can't change the oracle under the same name.
GDAL_IMAGE = (
    "ghcr.io/osgeo/gdal@sha256:885caba325a405ab08793feba1510170ef19d9758c41849f8554ac97e7221dd3"
)
GDAL_VERSION = "3.12.2"
RASTERIO_VERSION = "1.5.2"

# `ghcr.io/osgeo/gdal:ubuntu-small-3.12.3`, by digest: the first release that
# writes Float16 with the floating-point predictor. It only writes the
# Float16 fixtures; every oracle still reads with 3.12.2.
GDAL_F16_IMAGE = (
    "ghcr.io/osgeo/gdal@sha256:a82193802ff7a3510bd6214d47898cd194267ec608d23ef532ace07c3d07352d"
)
GDAL_F16_VERSION = "3.12.3"

# 64 x 48 pixels at 0.05 degrees: 47.6E to 50.8E, 16.0S to 18.4S, the east
# coast of Madagascar in January. Land and Indian Ocean both, so the -9999
# CHIRPS writes over the sea is in every fixture, and the top-right 16 x 16
# block is all sea (see `tiles_be_u32`).
SRCWIN = ["4552", "1320", "64", "48"]
# CHIRPS marks the sea with -9999 (its README and FAQ). The COG does not carry
# a GDAL_NODATA tag, so the crop states it, which puts tag 42113 in the matrix.
NODATA = ["-a_nodata", "-9999"]

# name -> extra gdal_translate arguments. Each row changes the axes the tests
# need covered; the comment says which.
VARIANTS: dict[str, list[str]] = {
    # Classic, II, strips with a short last strip (48 = 4 x 10 + 8), no codec.
    "strips_le_f32": [*NODATA, "-co", "TILED=NO", "-co", "BLOCKYSIZE=10", "-co", "COMPRESS=NONE"],
    # Classic, MM, 48 x 32 tiles: partial edge tiles on both axes.
    "tiles_be_f32_deflate_pred3": [
        *NODATA, "-co", "ENDIANNESS=BIG", "-co", "TILED=YES", "-co", "BLOCKXSIZE=48",
        "-co", "BLOCKYSIZE=32", "-co", "COMPRESS=DEFLATE", "-co", "PREDICTOR=3",
    ],
    # BigTIFF, II, tiles, Float64.
    "bigtiff_le_tiles_f64_zstd_pred3": [
        *NODATA, "-ot", "Float64", "-co", "BIGTIFF=YES", "-co", "TILED=YES",
        "-co", "BLOCKXSIZE=32", "-co", "BLOCKYSIZE=32", "-co", "COMPRESS=ZSTD", "-co", "PREDICTOR=3",
    ],
    # BigTIFF, MM, strips, Int16 with horizontal differencing.
    "bigtiff_be_strips_i16_lzw_pred2": [
        *NODATA, "-ot", "Int16", "-co", "BIGTIFF=YES", "-co", "ENDIANNESS=BIG",
        "-co", "BLOCKYSIZE=16", "-co", "COMPRESS=LZW", "-co", "PREDICTOR=2",
    ],
    # A COG: IFDs first, two overviews (32 x 24, 16 x 12), 16 x 16 tiles.
    "cog_f32_deflate_overviews": [
        *NODATA, "-of", "COG", "-co", "BLOCKSIZE=16", "-co", "COMPRESS=DEFLATE",
        "-co", "OVERVIEWS=AUTO",
    ],
    # An internal mask from the nodata pixels, then overviews by gdaladdo, so
    # the file has a mask IFD and reduced-resolution mask IFDs too.
    "tiles_le_f32_mask_overviews": [
        "-a_nodata", "none", "-mask", "mask,1", "-co", "TILED=YES", "-co", "BLOCKXSIZE=32",
        "-co", "BLOCKYSIZE=32", "-co", "COMPRESS=PACKBITS",
    ],
    # Two bands, planar configuration 2: a separate block grid per band.
    "planar_tiles_u16_2band": [
        "-ot", "UInt16", "-b", "1", "-b", "1", "-co", "INTERLEAVE=BAND", "-co", "TILED=YES",
        "-co", "BLOCKXSIZE=32", "-co", "BLOCKYSIZE=16", "-co", "COMPRESS=DEFLATE", "-co", "PREDICTOR=2",
    ],
    # Two bands, chunky (pixel-interleaved) strips.
    "chunky_strips_i32_2band": [
        *NODATA, "-ot", "Int32", "-b", "1", "-b", "1", "-co", "INTERLEAVE=PIXEL",
        "-co", "BLOCKYSIZE=12", "-co", "COMPRESS=ZSTD",
    ],
    # Signed 8-bit; -9999 does not fit, so the nodata is -128.
    "strips_le_i8_packbits": [
        "-a_nodata", "-128", "-ot", "Int8", "-co", "BLOCKYSIZE=24", "-co", "COMPRESS=PACKBITS",
    ],
    # Unsigned 32-bit, MM, 16 x 16 tiles, no codec. The sea's -9999 clamps to
    # 0, and SPARSE_OK leaves an all-zero block unwritten (offset and byte
    # count 0), the sparse-file case a reader must not read as a block at 0.
    "tiles_be_u32": [
        "-a_nodata", "none", "-ot", "UInt32", "-co", "ENDIANNESS=BIG", "-co", "TILED=YES",
        "-co", "BLOCKXSIZE=16", "-co", "BLOCKYSIZE=16", "-co", "SPARSE_OK=TRUE",
    ],
    # Imagery: three bands, JPEG in YCbCr, so JPEGTables (347) is present.
    "rgb_jpeg_ycbcr": [
        "-a_nodata", "none", "-ot", "Byte", "-scale", "0", "400", "0", "255",
        "-b", "1", "-b", "1", "-b", "1", "-co", "COMPRESS=JPEG", "-co", "PHOTOMETRIC=YCBCR",
        "-co", "TILED=YES", "-co", "BLOCKXSIZE=16", "-co", "BLOCKYSIZE=16",
    ],
    # Imagery: four bands, the fourth an unassociated alpha (ExtraSamples = 2).
    "rgba_u8_deflate": [
        "-a_nodata", "none", "-ot", "Byte", "-scale", "0", "400", "0", "255",
        "-b", "1", "-b", "1", "-b", "1", "-b", "1", "-co", "ALPHA=YES",
        "-co", "PHOTOMETRIC=RGB", "-co", "COMPRESS=DEFLATE",
    ],
    # --- Added for pixel decode (#1977): the sample types and predictor cases
    # the rows above leave out.
    # Byte data with horizontal differencing, odd strips (48 = 6 x 7 + 6).
    "strips_le_u8_deflate_pred2": [
        "-a_nodata", "none", "-ot", "Byte", "-co", "BLOCKYSIZE=7", "-co", "COMPRESS=DEFLATE",
        "-co", "PREDICTOR=2",
    ],
    # UInt64, MM, tiles, horizontal differencing on 64-bit words.
    "tiles_be_u64_zstd_pred2": [
        "-a_nodata", "none", "-ot", "UInt64", "-co", "ENDIANNESS=BIG", "-co", "TILED=YES",
        "-co", "BLOCKXSIZE=32", "-co", "BLOCKYSIZE=32", "-co", "COMPRESS=ZSTD",
        "-co", "PREDICTOR=2",
    ],
    # Int64, MM, strips, horizontal differencing; -9999 fits, so it's the no-data.
    "strips_be_i64_lzw_pred2": [
        *NODATA, "-ot", "Int64", "-co", "ENDIANNESS=BIG", "-co", "BLOCKYSIZE=20",
        "-co", "COMPRESS=LZW", "-co", "PREDICTOR=2",
    ],
    # Float32 with horizontal differencing, which libtiff applies to each
    # sample's bits as a 32-bit integer.
    "strips_le_f32_lzw_pred2": [
        *NODATA, "-co", "BLOCKYSIZE=16", "-co", "COMPRESS=LZW", "-co", "PREDICTOR=2",
    ],
    # SPARSE_OK with a no-data value: the all-sea block is left unwritten, and
    # GDAL reads it back as -9999, not 0.
    "tiles_le_f32_sparse_nodata": [
        *NODATA, "-co", "TILED=YES", "-co", "BLOCKXSIZE=16", "-co", "BLOCKYSIZE=16",
        "-co", "SPARSE_OK=TRUE", "-co", "COMPRESS=LZW",
    ],
    # A COG at ZSTD level 22. libtiff compresses each tile as a stream with no
    # pledged size, so every 1 KiB tile's frame states the level's window,
    # far past the tile; libzstd accepts up to 128 MiB, so must a reader.
    "cog_f32_zstd22": [
        *NODATA, "-of", "COG", "-co", "BLOCKSIZE=16", "-co", "COMPRESS=ZSTD",
        "-co", "LEVEL=22", "-co", "OVERVIEWS=NONE",
    ],
}

# Multi-band data fixtures (#1977), from `_bands.vrt` (`bands_vrt`), whose
# three bands are the crop scaled three different ways. PHOTOMETRIC=MINISBLACK
# keeps GDAL from calling three bands RGB: these are data, not imagery.
MULTIBAND: dict[str, list[str]] = {
    # Chunky Float32 tiles with the floating-point predictor across three
    # samples, so its byte differencing runs at a stride of 3.
    "chunky_tiles_f32_3band_lzw_pred3": [
        "-ot", "Float32", "-co", "PHOTOMETRIC=MINISBLACK", "-co", "INTERLEAVE=PIXEL",
        "-co", "TILED=YES", "-co", "BLOCKXSIZE=48", "-co", "BLOCKYSIZE=16",
        "-co", "COMPRESS=LZW", "-co", "PREDICTOR=3",
    ],
    # Planar Float64 strips, MM, with a short last strip (48 = 4 x 11 + 4) and
    # the floating-point predictor within each plane.
    "planar_strips_be_f64_3band_deflate_pred3": [
        "-ot", "Float64", "-co", "PHOTOMETRIC=MINISBLACK", "-co", "INTERLEAVE=BAND",
        "-co", "ENDIANNESS=BIG", "-co", "BLOCKYSIZE=11", "-co", "COMPRESS=DEFLATE",
        "-co", "PREDICTOR=3",
    ],
    # Chunky Int32 tiles, MM, horizontal differencing at a stride of 3.
    "chunky_tiles_be_i32_3band_deflate_pred2": [
        "-ot", "Int32", "-co", "PHOTOMETRIC=MINISBLACK", "-co", "INTERLEAVE=PIXEL",
        "-co", "ENDIANNESS=BIG", "-co", "TILED=YES", "-co", "BLOCKXSIZE=16",
        "-co", "BLOCKYSIZE=32", "-co", "COMPRESS=DEFLATE", "-co", "PREDICTOR=2",
    ],
}

# Array-source fixtures (#1980): no-data values a band's type can't hold as
# written, a NaN no-data, and per-band scale, offset, units and description.
# `gdalwarp` with no target grid keeps the crop's grid and rewrites its
# -9999 sea as the new no-data, cast to the band type as GDAL casts it.
WARPED: dict[str, list[str]] = {
    # Float32 with no-data -9999.9: the sea is stored as -9999.900390625.
    "nodata_frac_f32": ["-srcnodata", "-9999", "-dstnodata", "-9999.9", "-co", "COMPRESS=LZW"],
    # Float32 with no-data NaN: the sea is NaN.
    "nodata_nan_f32": ["-srcnodata", "-9999", "-dstnodata", "nan", "-co", "COMPRESS=DEFLATE"],
}

# Three Int16 bands, each the crop scaled into integers its own way, with
# GDAL_METADATA stating each band's scale, offset, units and description,
# so a reader that applies one band's rule to another can't match.
SCALED_NAME = "scaled_i16_3band"
SCALED_BANDS = [
    # (ScaleRatio, ScaleOffset) taking millimeters to the stored integer,
    # then the (scale, offset) GDAL_METADATA states to take it back, and
    # the units and description, the last with characters XML escapes.
    (10, 0, 0.1, 0.0, "mm", "precipitation"),
    (1, 50, 1.0, -50.0, "mm/month", "precipitation, offset"),
    (2, -100, 0.5, 50.0, "kg m-2", "rain & snow <crop>"),
]

# Fixtures whose `gdallocationinfo` values are recorded
# (`<name>.locations.ref.json`): the array-source fixtures, and the CHIRPS
# crop as published (Float32, no-data -9999), as a COG, and in three bands.
LOCATIONS = [
    "strips_le_f32", "cog_f32_deflate_overviews", "chunky_tiles_f32_3band_lzw_pred3",
    *WARPED, SCALED_NAME,
]
# Pixels (column, row), on land and on the sea, and points (longitude,
# latitude) that `-wgs84` looks up, inside the crop.
PIXELS = [(0, 0), (10, 5), (63, 47), (60, 2), (31, 24), (5, 40)]
POINTS = [(48.0, -16.5), (50.7, -16.05), (49.123, -17.777), (47.63, -18.37)]

# Fixtures whose pixels the crate refuses to decode (owner decision 1 on
# #1975), so no value oracle is written for them.
IMAGERY = {"rgb_jpeg_ycbcr", "rgba_u8_deflate", "palette_u8"}

# Imagery: a palette band, written from a VRT that carries a color table.
PALETTE_NAME = "palette_u8"

# Built after `gdal_translate`, by `gdaladdo` (internal overviews, and with
# them reduced-resolution mask IFDs).
ADDO = {"tiles_le_f32_mask_overviews": ["2", "4"]}


def fetch_source() -> Path:
    CACHE.mkdir(parents=True, exist_ok=True)
    path = CACHE / SOURCE_NAME
    if not path.exists():
        print(f"downloading {SOURCE_URL}")
        with urllib.request.urlopen(SOURCE_URL) as response:  # noqa: S310 (constant https URL)
            path.write_bytes(response.read())
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    if digest != SOURCE_SHA256:
        sys.exit(f"{path}: sha256 {digest}, expected {SOURCE_SHA256}")
    return path


def gdal(*args: str, config: bool = True, image: str = GDAL_IMAGE) -> str:
    """Run one GDAL command-line tool in the pinned image, cwd = the fixtures."""
    # No `.aux.xml` sidecars: what GDAL reports must come from the TIFF alone,
    # since the sidecar is not committed and the reader never sees it. A GDAL
    # tool takes it as `--config`; anything else, from the environment.
    flags = ["--config", "GDAL_PAM_ENABLED", "NO"] if config else []
    cmd = [
        "docker", "run", "--rm", "--network", "none",
        "--user", f"{os.getuid()}:{os.getgid()}", "-e", "GDAL_PAM_ENABLED=NO",
        "-v", f"{CACHE}:/src:ro", "-v", f"{FIXTURES}:/out", "-w", "/out",
        image, args[0], *flags, *args[1:],
    ]
    return subprocess.run(cmd, check=True, capture_output=True, text=True, encoding="utf-8").stdout


def palette_vrt() -> str:
    """A one-band Byte VRT over the crop with a 256-entry gray-to-blue table."""
    entries = "\n".join(
        f'      <Entry c1="{255 - i}" c2="{255 - i}" c3="255" c4="255"/>' for i in range(256)
    )
    return f"""<VRTDataset rasterXSize="64" rasterYSize="48">
  <GeoTransform>47.6, 0.05000000074505806, 0.0, -16.0, 0.0, -0.05000000074505806</GeoTransform>
  <SRS>EPSG:4326</SRS>
  <VRTRasterBand dataType="Byte" band="1">
    <ColorInterp>Palette</ColorInterp>
    <ColorTable>
{entries}
    </ColorTable>
    <ComplexSource>
      <SourceFilename relativeToVRT="0">/out/_crop.tif</SourceFilename>
      <SourceBand>1</SourceBand>
      <ScaleOffset>0</ScaleOffset>
      <ScaleRatio>0.6</ScaleRatio>
    </ComplexSource>
  </VRTRasterBand>
</VRTDataset>
"""


def bands_vrt() -> str:
    """Three Float32 bands over the crop: as is, halved plus 3.25, and times -2 plus 1000."""
    bands = []
    for i, (ratio, offset) in enumerate([(1, 0), (0.5, 3.25), (-2, 1000)], start=1):
        bands.append(f"""  <VRTRasterBand dataType="Float32" band="{i}">
    <ComplexSource>
      <SourceFilename relativeToVRT="0">/out/_crop.tif</SourceFilename>
      <SourceBand>1</SourceBand>
      <ScaleOffset>{offset}</ScaleOffset>
      <ScaleRatio>{ratio}</ScaleRatio>
    </ComplexSource>
  </VRTRasterBand>""")
    body = "\n".join(bands)
    return f"""<VRTDataset rasterXSize="64" rasterYSize="48">
  <GeoTransform>47.6, 0.05000000074505806, 0.0, -16.0, 0.0, -0.05000000074505806</GeoTransform>
  <SRS>EPSG:4326</SRS>
{body}
</VRTDataset>
"""


def scaled_vrt() -> str:
    """Three Int16 bands with their own scale, offset, units and description."""
    bands = []
    for i, (ratio, offset, scale, add, units, description) in enumerate(SCALED_BANDS, start=1):
        desc = description.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
        bands.append(f"""  <VRTRasterBand dataType="Int16" band="{i}">
    <Description>{desc}</Description>
    <NoDataValue>-9999</NoDataValue>
    <UnitType>{units}</UnitType>
    <Offset>{add}</Offset>
    <Scale>{scale}</Scale>
    <ComplexSource>
      <SourceFilename relativeToVRT="0">/out/_crop.tif</SourceFilename>
      <SourceBand>1</SourceBand>
      <ScaleOffset>{offset}</ScaleOffset>
      <ScaleRatio>{ratio}</ScaleRatio>
      <NODATA>-9999</NODATA>
    </ComplexSource>
  </VRTRasterBand>""")
    body = "\n".join(bands)
    return f"""<VRTDataset rasterXSize="64" rasterYSize="48">
  <GeoTransform>47.6, 0.05000000074505806, 0.0, -16.0, 0.0, -0.05000000074505806</GeoTransform>
  <SRS>EPSG:4326</SRS>
{body}
</VRTDataset>
"""


def build_arrays(crop: str) -> list[str]:
    """The array-source fixtures (#1980), from the crop. Returns their names."""
    names = []
    for name, extra in WARPED.items():
        gdal("gdalwarp", "-q", "-overwrite", *extra, crop, f"{name}.tif")
        names.append(name)
    (FIXTURES / "_scaled.vrt").write_text(scaled_vrt(), encoding="utf-8")
    try:
        gdal(
            "gdal_translate", "-q", "-co", "PHOTOMETRIC=MINISBLACK", "-co", "INTERLEAVE=BAND",
            "-co", "TILED=YES", "-co", "BLOCKXSIZE=32", "-co", "BLOCKYSIZE=16",
            "-co", "COMPRESS=DEFLATE", "_scaled.vrt", f"{SCALED_NAME}.tif",
        )
    finally:
        (FIXTURES / "_scaled.vrt").unlink()
    names.append(SCALED_NAME)
    return names


def locations(name: str) -> dict:
    """What `gdallocationinfo -xml` reports at each pixel and point, per band."""
    # The report is a few flat elements, so it is read with patterns rather
    # than an XML parser: `<Report pixel=".." line="..">`, then one
    # `<BandReport band="..">` with its `<Value>` per band.
    def report(x: float, y: float, *options: str) -> dict:
        text = gdal(
            "gdallocationinfo", "-xml", *options, f"{name}.tif", str(x), str(y), config=False
        )
        head = re.search(r'<Report pixel="(\d+)" line="(\d+)"', text)
        bands = re.findall(r'<BandReport band="(\d+)">\s*<Value>([^<]*)</Value>', text)
        if head is None or not bands:
            raise SystemExit(f"unexpected gdallocationinfo report: {text}")
        return {
            "pixel": int(head.group(1)),
            "line": int(head.group(2)),
            "bands": [{"band": int(b), "value": v} for b, v in bands],
        }

    pixels = [{"query": [x, y], **report(x, y)} for x, y in PIXELS]
    points = [{"query": [lon, lat], **report(lon, lat, "-wgs84")} for lon, lat in POINTS]
    return {
        "oracle": f"gdallocationinfo -xml, {GDAL_IMAGE} (GDAL {GDAL_VERSION})",
        "encoding": "values as gdallocationinfo prints them (%.15g), raw: no scale or offset",
        "pixels": pixels,
        "points": points,
    }


COG_SCRIPT = """
import json, sys
from osgeo_utils.samples.validate_cloud_optimized_geotiff import validate
out = {}
for name in sys.argv[1:]:
    warnings, errors, details = validate(name, full_check=True)
    out[name[:-4]] = {"errors": errors, "warnings": warnings}
print(json.dumps(out))
"""


def cog_layouts() -> None:
    """GDAL's COG validator on every fixture, into `cog_layout.ref.json`."""
    names = sorted(p.name for p in FIXTURES.glob("*.tif"))
    report = json.loads(gdal("python3", "-c", COG_SCRIPT, *names, config=False))
    write_json(FIXTURES / "cog_layout.ref.json", {
        "oracle": f"{GDAL_IMAGE} osgeo_utils validate_cloud_optimized_geotiff.validate, full_check",
        "fixtures": report,
    })


def write_oracles(name: str) -> None:
    """`gdalinfo -json`, the block addresses and, for data, every value."""
    info = json.loads(gdal("gdalinfo", "-json", f"{name}.tif"))
    write_json(FIXTURES / f"{name}.gdal.ref.json", info)
    write_json(FIXTURES / f"{name}.blocks.ref.json", block_addresses(name))
    if name not in IMAGERY:
        # One line: indented, each band's 3,072 numbers would be as many lines.
        values = json.dumps(pixel_values(name), sort_keys=True, separators=(",", ":"))
        (FIXTURES / f"{name}.values.ref.json").write_text(values + "\n", encoding="utf-8")


def build_arrays_only() -> None:
    """`--arrays`: the #1980 fixtures, their oracles, and the oracles that
    read every fixture, leaving the rest of the matrix as committed."""
    crop = "_crop.tif"
    gdal("gdal_translate", "-q", "-srcwin", *SRCWIN, f"/src/{SOURCE_NAME}", crop)
    try:
        names = build_arrays(crop)
    finally:
        (FIXTURES / crop).unlink()
    for name in names:
        write_oracles(name)
        print(f"{name}.tif  {(FIXTURES / f'{name}.tif').stat().st_size} bytes")
    for name in LOCATIONS:
        write_json(FIXTURES / f"{name}.locations.ref.json", locations(name))
    cog_layouts()


# Half-precision fixtures (#2064): name -> gdal_translate arguments, written
# by GDAL 3.12.3 (`GDAL_F16_IMAGE`) from the committed `strips_le_f32.tif`, whose
# no-data -9999 the band inherits. GDAL stores the -9999 sea as -10000, the
# nearest half, and keeps the tag as -9999. (`-a_nodata -9999` would not do:
# GDAL 3.12.3 drops a no-data value given that way that the type can't hold.)
FLOAT16: dict[str, list[str]] = {
    # MM tiles with partial edges and the floating-point predictor, whose
    # byte planes are most significant first whatever the file's order.
    "tiles_be_f16_deflate_pred3": [
        "-ot", "Float16", "-co", "ENDIANNESS=BIG", "-co", "TILED=YES",
        "-co", "BLOCKXSIZE=48", "-co", "BLOCKYSIZE=32", "-co", "COMPRESS=DEFLATE",
        "-co", "PREDICTOR=3",
    ],
    # MM strips, horizontal differencing on each sample's 16 bits.
    "strips_be_f16_lzw_pred2": [
        "-ot", "Float16", "-co", "ENDIANNESS=BIG", "-co", "BLOCKYSIZE=10",
        "-co", "COMPRESS=LZW", "-co", "PREDICTOR=2",
    ],
}
# II tiles, no codec, `SPARSE_OK`, no-data -9999: the all-sea block is never
# written, and GDAL reads it as -9999 as a half, -10000. `gdal_translate`
# writes every Float16 block even with `SPARSE_OK`, so this one is written
# block by block through the image's `osgeo.gdal`, skipping the blocks that
# are all sea.
FLOAT16_SPARSE = "tiles_le_f16_sparse_nodata"
SPARSE_SCRIPT = """
import sys
import numpy as np
from osgeo import gdal
gdal.UseExceptions()
src = gdal.Open(sys.argv[1])
data = src.GetRasterBand(1).ReadAsArray()
ds = gdal.GetDriverByName("GTiff").Create(
    sys.argv[2], src.RasterXSize, src.RasterYSize, 1, gdal.GDT_Float16,
    ["TILED=YES", "BLOCKXSIZE=16", "BLOCKYSIZE=16", "SPARSE_OK=TRUE"])
ds.SetGeoTransform(src.GetGeoTransform())
ds.SetProjection(src.GetProjection())
band = ds.GetRasterBand(1)
band.SetNoDataValue(-9999)
skipped = 0
for y in range(0, src.RasterYSize, 16):
    for x in range(0, src.RasterXSize, 16):
        block = data[y:y + 16, x:x + 16]
        if (block == -9999).all():
            skipped += 1
            continue
        band.WriteArray(block.astype(np.float16), x, y)
ds = None
if skipped == 0:
    sys.exit("no block was all sea, so none is unwritten")
"""
# From `_bands.vrt`: three bands chunky, so the predictor's byte differencing
# runs at a stride of three samples of two bytes.
FLOAT16_BANDS = (
    "chunky_tiles_f16_3band_zstd_pred3",
    [
        "-a_nodata", "none", "-ot", "Float16", "-co", "PHOTOMETRIC=MINISBLACK",
        "-co", "INTERLEAVE=PIXEL", "-co", "TILED=YES", "-co", "BLOCKXSIZE=32",
        "-co", "BLOCKYSIZE=16", "-co", "COMPRESS=ZSTD", "-co", "PREDICTOR=3",
    ],
)
FLOAT16_SPECIALS = "specials_le_f16_deflate_pred3"
# Every kind of half: zeros of both signs, the smallest and largest
# subnormals and normals, one, the largest finite half, infinities, quiet and
# signaling NaNs with payloads, then every 31st bit pattern up to 0xF4F9,
# which crosses every exponent of both signs. 64 x 32, in 32 x 16 tiles.
SPECIALS_SCRIPT = """
import sys
import numpy as np
from osgeo import gdal
gdal.UseExceptions()
first = [0x0000, 0x8000, 0x0001, 0x8001, 0x0002, 0x0155, 0x03FF, 0x83FF, 0x0400, 0x8400,
         0x3C00, 0xBC00, 0x3555, 0x7BFF, 0xFBFF, 0x7C00, 0xFC00, 0x7E00, 0xFE00, 0x7C01,
         0x7D55, 0xFFFF, 0x3BFF, 0x3C01]
bits = first + list(range(0, 65536, 31))
bits = np.array(bits[:64 * 32], dtype=np.uint16).reshape(32, 64)
ds = gdal.GetDriverByName("GTiff").Create(
    sys.argv[1], 64, 32, 1, gdal.GDT_Float16,
    ["TILED=YES", "BLOCKXSIZE=32", "BLOCKYSIZE=16", "COMPRESS=DEFLATE", "PREDICTOR=3"])
# Placed where the crop is, so every fixture has a geotransform.
ds.SetGeoTransform([47.6, 0.05, 0.0, -16.0, 0.0, -0.05])
ds.SetProjection("EPSG:4326")
ds.GetRasterBand(1).WriteArray(bits.view(np.float16))
ds = None
written = gdal.Open(sys.argv[1])
back = written.GetRasterBand(1).ReadAsArray().view(np.uint16)
if not np.array_equal(back, bits):
    sys.exit("GDAL changed a half's bits on the way through")
"""


def build_float16(crop: str) -> list[str]:
    """The half-precision fixtures (#2064), from `strips_le_f32.tif` and the
    crop. Returns their names."""
    version = subprocess.run(
        ["docker", "run", "--rm", GDAL_F16_IMAGE, "gdalinfo", "--version"],
        check=True, capture_output=True, text=True, encoding="utf-8",
    ).stdout
    if not version.startswith(f"GDAL {GDAL_F16_VERSION} "):
        sys.exit(f"{GDAL_F16_IMAGE} reports {version!r}")
    names = []
    for name, extra in FLOAT16.items():
        gdal("gdal_translate", "-q", *extra, "strips_le_f32.tif", f"{name}.tif", image=GDAL_F16_IMAGE)
        names.append(name)
    (FIXTURES / "_bands.vrt").write_text(bands_vrt(), encoding="utf-8")
    try:
        name, extra = FLOAT16_BANDS
        gdal("gdal_translate", "-q", *extra, "_bands.vrt", f"{name}.tif", image=GDAL_F16_IMAGE)
        names.append(name)
    finally:
        (FIXTURES / "_bands.vrt").unlink()
    gdal("python3", "-c", SPARSE_SCRIPT, "strips_le_f32.tif", f"{FLOAT16_SPARSE}.tif",
         config=False, image=GDAL_F16_IMAGE)
    names.append(FLOAT16_SPARSE)
    gdal("python3", "-c", SPECIALS_SCRIPT, f"{FLOAT16_SPECIALS}.tif", config=False,
         image=GDAL_F16_IMAGE)
    names.append(FLOAT16_SPECIALS)
    return names


def build_float16_only() -> None:
    """`--float16`: the half-precision fixtures, their oracles, and the COG report."""
    crop = "_crop.tif"
    gdal("gdal_translate", "-q", "-srcwin", *SRCWIN, f"/src/{SOURCE_NAME}", crop)
    try:
        names = build_float16(crop)
    finally:
        (FIXTURES / crop).unlink()
    for name in names:
        write_oracles(name)
        print(f"{name}.tif  {(FIXTURES / f'{name}.tif').stat().st_size} bytes")
    cog_layouts()


# Where GDAL and IEEE 754 part ways on halves (#2064 review). Written by
# 3.12.3, read by both images; stdout is the JSON for one image.
# In `divergence/`, beside the matrix, which expects every file to agree with GDAL.
FLOAT16_OVERFLOW = "divergence/f16_gdal_overflow"
OVERFLOW_VALUES = [65504.0, 65504.5, 65505.0, 65510.0, 65519.0, 65519.996, 65520.0, 65536.0,
                   -65510.0, 1.0]
OVERFLOW_WRITE_SCRIPT = """
import sys
import numpy as np
from osgeo import gdal
gdal.UseExceptions()
values = np.array([float(v) for v in sys.argv[2].split(",")])
ds = gdal.GetDriverByName("GTiff").Create(
    sys.argv[1], 32, 16, 1, gdal.GDT_Float16,
    ["TILED=YES", "BLOCKXSIZE=16", "BLOCKYSIZE=16", "SPARSE_OK=TRUE"])
ds.SetGeoTransform([47.6, 0.05, 0.0, -16.0, 0.0, -0.05])
ds.SetProjection("EPSG:4326")
band = ds.GetRasterBand(1)
band.SetNoDataValue(65519)
block = np.ones((16, 16))
block[0, :values.size] = values
# Doubles, so GDAL does the rounding. The right block is never written.
band.WriteArray(block, 0, 0)
ds = None
"""
EVIDENCE_SCRIPT = """
import json
import sys
import numpy as np
from osgeo import gdal
gdal.UseExceptions()
gdal.SetConfigOption("GDAL_PAM_ENABLED", "NO")
out = {"gdal": gdal.__version__}
# Every float32 from 65400 to 65600, through gdal_translate and WriteArray.
f32 = np.arange(np.float32(65400), np.float32(65600), np.float32(1 / 256), dtype=np.float32)
with np.errstate(over="ignore"):
    ieee = f32.astype(np.float16).view(np.uint16)
src = gdal.GetDriverByName("MEM").Create("", f32.size, 1, 1, gdal.GDT_Float32)
src.GetRasterBand(1).WriteArray(f32.reshape(1, -1))
translated = gdal.Translate("/vsimem/t.tif", src, outputType=gdal.GDT_Float16)
written = gdal.GetDriverByName("MEM").Create("", f32.size, 1, 1, gdal.GDT_Float16)
written.GetRasterBand(1).WriteArray(f32.astype(np.float64).reshape(1, -1))
scan = {"from": 65400.0, "to": 65600.0, "step": 1 / 256, "count": int(f32.size)}
for how, ds in (("gdal_translate", translated), ("WriteArray", written)):
    got = ds.GetRasterBand(1).ReadAsArray().ravel().view(np.uint16)
    differ = got != ieee
    scan[how] = {
        "differ": int(differ.sum()),
        "min": float(f32[differ].min()) if differ.any() else None,
        "max": float(f32[differ].max()) if differ.any() else None,
        "gdal_bits": sorted({int(b) for b in got[differ]}),
        "ieee_bits": sorted({int(b) for b in ieee[differ]}),
    }
out["float32_scan"] = scan
# The committed overflow fixture, as this GDAL reads it.
fixture = gdal.Open(sys.argv[1])
band = fixture.GetRasterBand(1)
cells = band.ReadAsArray().view(np.uint16)
out["overflow_fixture"] = {
    "nodata": band.GetNoDataValue(),
    "row0_bits": [int(b) for b in cells[0, :16]],
    "unwritten_block_bits": sorted({int(b) for b in cells[:, 16:].ravel()}),
}
# The mask band and statistics on the CHIRPS crop, no-data -9999 stored as -10000.
chirps = gdal.Open(sys.argv[2])
band = chirps.GetRasterBand(1)
bits = band.ReadAsArray().view(np.uint16)
mask = band.GetMaskBand().ReadAsArray()
stats = band.ComputeStatistics(False)
out["mask_band"] = {
    "fixture": sys.argv[2],
    "nodata": band.GetNoDataValue(),
    "mask_flags": band.GetMaskFlags(),
    "cells_holding_0xf0e2": int((bits == 0xF0E2).sum()),
    "cells_the_mask_hides": int((mask == 0).sum()),
    "statistics_min_max": [stats[0], stats[1]],
}
print(json.dumps(out))
"""


def build_float16_evidence() -> None:
    """`--float16-evidence`: `divergence/f16_gdal_overflow.tif`, and what both
    pinned GDALs do with halves, beside it in `.gdal_evidence.ref.json`."""
    gdal("python3", "-c", OVERFLOW_WRITE_SCRIPT, f"{FLOAT16_OVERFLOW}.tif",
         ",".join(repr(v) for v in OVERFLOW_VALUES), config=False, image=GDAL_F16_IMAGE)
    by_version = {}
    for image in (GDAL_IMAGE, GDAL_F16_IMAGE):
        report = json.loads(gdal("python3", "-c", EVIDENCE_SCRIPT, f"{FLOAT16_OVERFLOW}.tif",
                                 "tiles_be_f16_deflate_pred3.tif", config=False, image=image))
        by_version[report.pop("gdal")] = report
    write_json(FIXTURES / f"{FLOAT16_OVERFLOW}.gdal_evidence.ref.json", {
        "oracle": f"{GDAL_IMAGE} and {GDAL_F16_IMAGE}, osgeo.gdal",
        "written_by": GDAL_F16_IMAGE,
        "overflow_values": OVERFLOW_VALUES,
        "note": "Row 0 of the overflow fixture holds `overflow_values` then 1.0, "
                "written as doubles; the right 16 x 16 block is unwritten. "
                "`float32_scan` compares GDAL's half with NumPy's IEEE 754 "
                "round-to-nearest-even half for every float32 in the range.",
        "by_gdal_version": by_version,
    })
    print(f"{FLOAT16_OVERFLOW}.tif  {(FIXTURES / f'{FLOAT16_OVERFLOW}.tif').stat().st_size} bytes")


# Mask fixtures (#1980): name -> (gdal_translate arguments, the mask flags
# GDAL must report for band 1). Built from `strips_le_f32.tif`.
MASKS: dict[str, tuple[list[str], int]] = {
    # GMF_PER_DATASET (2): a mask IFD, one bit, deflated with the image.
    "mask_internal_f32": (
        ["-srcwin", "0", "0", "61", "45", "-a_nodata", "none", "-mask", "mask,1",
         "-co", "TILED=NO", "-co", "BLOCKYSIZE=10", "-co", "COMPRESS=DEFLATE"],
        2,
    ),
    # The same mask in 16 x 16 tiles with `SPARSE_OK`: the bottom-right mask
    # tile is all sea, so GDAL leaves it unwritten, and reads it as 0.
    "mask_sparse_f32": (
        ["-a_nodata", "none", "-mask", "mask,1", "-co", "TILED=YES", "-co", "BLOCKXSIZE=16",
         "-co", "BLOCKYSIZE=16", "-co", "SPARSE_OK=TRUE", "-co", "COMPRESS=DEFLATE"],
        2,
    ),
    # GMF_ALPHA | GMF_PER_DATASET (6): band 2 is the alpha.
    "alpha_u8_gray": (
        ["-co", "PHOTOMETRIC=MINISBLACK", "-co", "ALPHA=YES", "-co", "COMPRESS=LZW"],
        6,
    ),
}


def alpha_vrt() -> str:
    """Gray at a quarter of the rain, alpha at half of it: both clamp to 0
    on the sea (-9999), and the alpha is partly transparent under 510 mm."""
    def band(n: int, interp: str, ratio: str) -> str:
        return f"""  <VRTRasterBand dataType="Byte" band="{n}">
    <ColorInterp>{interp}</ColorInterp>
    <ComplexSource>
      <SourceFilename relativeToVRT="0">/out/strips_le_f32.tif</SourceFilename>
      <SourceBand>1</SourceBand>
      <ScaleOffset>0</ScaleOffset>
      <ScaleRatio>{ratio}</ScaleRatio>
    </ComplexSource>
  </VRTRasterBand>"""
    return f"""<VRTDataset rasterXSize="64" rasterYSize="48">
  <GeoTransform>47.6, 0.05000000074505806, 0.0, -16.0, 0.0, -0.05000000074505806</GeoTransform>
  <SRS>EPSG:4326</SRS>
{band(1, "Gray", "0.25")}
{band(2, "Alpha", "0.5")}
</VRTDataset>
"""


MASK_VALUES_SCRIPT = """
import json, sys
from osgeo import gdal
gdal.UseExceptions()
ds = gdal.Open(sys.argv[1])
bands = []
for i in range(1, ds.RasterCount + 1):
    b = ds.GetRasterBand(i)
    m = b.GetMaskBand().ReadAsArray()
    bands.append({"flags": b.GetMaskFlags(), "mask": [int(v) for v in m.ravel()]})
print(json.dumps(bands))
"""


def build_masks() -> list[str]:
    """The mask fixtures (#1980) and their mask oracle. Returns their names."""
    names = []
    for name, (extra, flags) in MASKS.items():
        source = "strips_le_f32.tif"
        if name == "alpha_u8_gray":
            (FIXTURES / "_alpha.vrt").write_text(alpha_vrt(), encoding="utf-8")
            source = "_alpha.vrt"
        try:
            gdal("gdal_translate", "-q", *extra, source, f"{name}.tif")
        finally:
            (FIXTURES / "_alpha.vrt").unlink(missing_ok=True)
        bands = json.loads(gdal("python3", "-c", MASK_VALUES_SCRIPT, f"{name}.tif", config=False))
        if bands[0]["flags"] != flags:
            sys.exit(f"{name}: GDAL reports mask flags {bands[0]['flags']}, expected {flags}")
        # One line, as the values are: indented, each band would be 3,000 lines.
        oracle = {
            "oracle": f"{GDAL_IMAGE} osgeo.gdal, GetMaskFlags() and GetMaskBand().ReadAsArray()",
            "encoding": "per band, row by row: 0 is masked",
            "bands": bands,
        }
        text = json.dumps(oracle, sort_keys=True, separators=(",", ":"))
        (FIXTURES / f"{name}.mask.ref.json").write_text(text + "\n", encoding="utf-8")
        names.append(name)
    return names


def build_masks_only() -> None:
    """`--masks`: the mask fixtures, their oracles, and the COG report."""
    for name in build_masks():
        write_oracles(name)
        print(f"{name}.tif  {(FIXTURES / f'{name}.tif').stat().st_size} bytes")
    cog_layouts()


def write_json(path: Path, value: object) -> None:
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def block_addresses(name: str) -> dict:
    """GDAL's own block offsets and sizes, per band, for the image and each overview."""
    import rasterio  # noqa: PLC0415 (only the oracle half needs it)

    # A raster dataset, not text: named apart from `open` so the
    # generator-encoding hook doesn't take it for text I/O.
    open_raster = rasterio.open

    if rasterio.__version__ != RASTERIO_VERSION or rasterio.__gdal_version__ != GDAL_VERSION:
        sys.exit(
            f"rasterio {rasterio.__version__} with GDAL {rasterio.__gdal_version__}; "
            f"the pin is rasterio {RASTERIO_VERSION} with GDAL {GDAL_VERSION}"
        )
    levels = []
    path = FIXTURES / f"{name}.tif"
    with open_raster(path) as src:
        overview_count = len(src.overviews(1))
    for level in [None, *range(overview_count)]:
        # Opening at `overview_level` makes the overview the dataset, so its own
        # block shape and its own blocks are what GDAL reports.
        kwargs = {} if level is None else {"overview_level": level}
        with open_raster(path, **kwargs) as src:
            bands = []
            for bidx in src.indexes:
                bh, bw = src.block_shapes[bidx - 1]
                cols, rows = -(-src.width // bw), -(-src.height // bh)
                blocks = []
                for y in range(rows):
                    for x in range(cols):
                        off = src.get_tag_item(f"BLOCK_OFFSET_{x}_{y}", "TIFF", bidx=bidx)
                        size = src.get_tag_item(f"BLOCK_SIZE_{x}_{y}", "TIFF", bidx=bidx)
                        blocks.append([None if off is None else int(off), None if size is None else int(size)])
                bands.append({"block": [bw, bh], "blocks": blocks})
            levels.append({"overview": level, "size": [src.width, src.height], "bands": bands})
    for level, masks in zip(levels, mask_addresses(name), strict=True):
        level["mask"] = masks
    return {
        "oracle": f"rasterio {RASTERIO_VERSION}, GDAL {GDAL_VERSION}, TIFF metadata domain",
        "mask_oracle": f"{GDAL_IMAGE} osgeo.gdal, GetMaskBand(), TIFF metadata domain",
        "levels": levels,
    }


# rasterio does not reach a mask band's metadata, so the internal mask's block
# addresses come from the image's own GDAL Python bindings. Only a mask GDAL
# reads from a mask IFD (flags exactly GMF_PER_DATASET) has addresses: a
# no-data or all-valid mask is computed, and an alpha mask is a band already
# in `bands`.
MASK_SCRIPT = """
import json, sys
from osgeo import gdal
gdal.UseExceptions()
ds = gdal.Open(sys.argv[1])
band = ds.GetRasterBand(1)
levels = []
for b in [band] + [band.GetOverview(i) for i in range(band.GetOverviewCount())]:
    if band.GetMaskFlags() != gdal.GMF_PER_DATASET:
        levels.append(None)
        continue
    m = b.GetMaskBand()
    bw, bh = m.GetBlockSize()
    blocks = []
    for y in range(-(-m.YSize // bh)):
        for x in range(-(-m.XSize // bw)):
            off = m.GetMetadataItem(f"BLOCK_OFFSET_{x}_{y}", "TIFF")
            size = m.GetMetadataItem(f"BLOCK_SIZE_{x}_{y}", "TIFF")
            blocks.append([None if off is None else int(off), None if size is None else int(size)])
    levels.append({"block": [bw, bh], "blocks": blocks})
print(json.dumps(levels))
"""


def pixel_values(name: str) -> dict:
    """Every sample GDAL reads, per band, for the image and each overview.

    Floating-point samples are their IEEE 754 bits as unsigned integers, so
    the JSON round trip is exact; integers are themselves.
    """
    import numpy as np  # noqa: PLC0415 (only the oracle half needs it)
    import rasterio  # noqa: PLC0415

    open_raster = rasterio.open
    path = FIXTURES / f"{name}.tif"
    with open_raster(path) as src:
        overview_count = len(src.overviews(1))
    levels = []
    for level in [None, *range(overview_count)]:
        kwargs = {} if level is None else {"overview_level": level}
        with rasterio.Env(GDAL_PAM_ENABLED="NO"), open_raster(path, **kwargs) as src:
            bands = []
            for bidx in src.indexes:
                data = src.read(bidx)
                if data.dtype == np.float32:
                    data = data.view(np.uint32)
                elif data.dtype == np.float64:
                    data = data.view(np.uint64)
                elif data.dtype == np.float16:
                    data = data.view(np.uint16)
                bands.append([int(v) for v in data.ravel()])
            levels.append({
                "overview": level,
                "size": [src.width, src.height],
                "type": src.dtypes[0],
                "bands": bands,
            })
    return {
        "oracle": f"rasterio {RASTERIO_VERSION}, GDAL {GDAL_VERSION}, DatasetReader.read",
        # Worded as before for the fixtures that hold no half, so a rebuild
        # of those stays byte-identical.
        "encoding": "row by row; float16, float32 and float64 as their IEEE 754 bits"
        if any(level["type"] == "float16" for level in levels)
        else "row by row; float32 and float64 as their IEEE 754 bits",
        "levels": levels,
    }


HAND = FIXTURES / "hand"


def hand_tiff(ifds: list[list[tuple[int, int, list]]], blobs: list[bytes]) -> bytes:
    """A little-endian classic TIFF: the blobs after the header, then the IFDs
    in a chain. An entry is (tag, type, values); type 2 (ASCII) takes one
    `bytes`, 3 and 4 integers, and an integer value ("blob", i) is blob i's
    offset."""
    out = bytearray(b"II*\0\0\0\0\0")
    at = []
    for blob in blobs:
        at.append(len(out))
        out += blob
        if len(out) % 2:
            out += b"\0"
    link = 4
    for entries in ifds:
        here = len(out)
        out[link:link + 4] = here.to_bytes(4, "little")
        entries = sorted(entries, key=lambda e: e[0])
        extra_at = here + 2 + 12 * len(entries) + 4
        extra = bytearray()
        packed = []
        for tag, kind, values in entries:
            if kind == 2:
                payload, count = values[0], len(values[0])
            else:
                size = {3: 2, 4: 4}[kind]
                values = [at[v[1]] if isinstance(v, tuple) else v for v in values]
                payload = b"".join(v.to_bytes(size, "little") for v in values)
                count = len(values)
            if len(payload) <= 4:
                field = payload.ljust(4, b"\0")
            else:
                field = (extra_at + len(extra)).to_bytes(4, "little")
                extra += payload
                if len(extra) % 2:
                    extra += b"\0"
            packed.append(tag.to_bytes(2, "little") + kind.to_bytes(2, "little")
                          + count.to_bytes(4, "little") + field)
        out += len(entries).to_bytes(2, "little") + b"".join(packed)
        link = len(out)
        out += b"\0\0\0\0" + extra
    return bytes(out)


def hand_image(width: int, bits: int, fmt: int, compression: int, predictor: int,
               blob: int, count: int, *, bands: int = 1) -> list[tuple[int, int, list]]:
    """One row in one strip, stored as blob `blob` of `count` bytes."""
    return [
        (256, 4, [width]), (257, 4, [1]), (258, 3, [bits] * bands), (259, 3, [compression]),
        (262, 3, [1]), (273, 4, [("blob", blob)]), (277, 3, [bands]), (278, 4, [1]),
        (279, 4, [count]), (284, 3, [1]), (317, 3, [predictor]), (339, 3, [fmt] * bands),
    ]


def predictor_ignored() -> bytes:
    """A predictor where libtiff applies none: GDAL reads the samples as stored.

    One IFD each: Float64 with horizontal differencing, two UInt16 bands with
    differencing at a stride of two, the floating-point predictor on Int16
    and on Byte, all uncompressed; and Byte with differencing under PackBits.
    """
    f64 = b"".join(x.to_bytes(8, "little") for x in [0x3FF0000000000000, 0, 0])  # 1.0, 0, 0
    u16 = b"".join(x.to_bytes(2, "little") for x in [1, 1000, 1, 1000, 65533, 63539])
    i16 = b"".join(x.to_bytes(2, "little", signed=True) for x in [-5, 7, 100])
    u8 = bytes([9, 3, 250])
    packbits = bytes([3, 1, 2, 3, 4])  # a literal run of four bytes
    blobs = [f64, u16, i16, u8, packbits]
    ifds = [
        hand_image(3, 64, 3, 1, 2, 0, len(f64)),
        hand_image(3, 16, 1, 1, 2, 1, len(u16), bands=2),
        hand_image(3, 16, 2, 1, 3, 2, len(i16)),
        hand_image(3, 8, 1, 1, 3, 3, len(u8)),
        hand_image(4, 8, 1, 32773, 2, 4, len(packbits)),
    ]
    return hand_tiff(ifds, blobs)


# (bits, SampleFormat, GDAL_NODATA text) for each IFD of `nodata_casts`:
# values a sample type can't hold as written, which GDAL casts when it fills
# an unwritten block.
NODATA_CASTS = [
    (8, 1, "2.5"), (8, 1, "-2.5"), (8, 1, "300"), (8, 1, "nan"), (8, 1, "1e3x"),
    (8, 2, "-2.5"), (8, 2, "127.5"), (8, 2, "-200"),
    (16, 1, "65535.5"), (16, 1, "-1"), (16, 2, "-32768.5"), (16, 2, "nan"),
    (32, 1, "4294967296"), (32, 1, "0.5"), (32, 2, "2147483648"), (32, 2, "-2.5"),
    (64, 1, "18446744073709551615"), (64, 1, "-1"), (64, 1, "1.9"),
    (64, 2, "9223372036854775807"), (64, 2, "-9223372036854775809"), (64, 2, "1e3"),
    (64, 2, " -42"),
    (32, 3, "1e40"), (32, 3, "-1e40"), (32, 3, "3.4028235e38"), (32, 3, "nan"),
    (32, 3, "0.1"), (32, 3, "1e-50"),
    (64, 3, "1e308"), (64, 3, "-inf"), (64, 3, "0.1"),
]


def nodata_casts() -> bytes:
    """A 2 x 2 image per case, in two strips that were never written."""
    ifds = []
    for bits, fmt, text in NODATA_CASTS:
        ifds.append([
            (256, 4, [2]), (257, 4, [2]), (258, 3, [bits]), (262, 3, [1]),
            (273, 4, [0, 0]), (278, 4, [1]), (279, 4, [0, 0]), (339, 3, [fmt]),
            (42113, 2, [text.encode() + b"\0"]),
        ])
    return hand_tiff(ifds, [])


def nodata_fractional() -> bytes:
    """Two one-row images whose GDAL_NODATA their type can't hold as written.

    An Int16 row with -9999.5, and a Float32 row with -9999.9. GDAL never
    writes either: it refuses a fractional no-data on an integer band ("it
    cannot be represented on its data type") and writes a Float32 band's
    as the float it holds ("-9999.900390625"). But other writers do, and
    GDAL reads both, filling an unwritten block with the cast value: -10000,
    and -9999.900390625. Each row holds that cast value, a near miss, and
    data.
    """
    i16 = b"".join(x.to_bytes(2, "little", signed=True) for x in [-10000, 5, -9999, 7])
    f32 = struct.pack("<4f", -9999.9, 1.5, -9999.0, 7.25)
    blobs = [i16, f32]
    ifds = []
    for blob, (bits, fmt, text) in enumerate([(16, 2, b"-9999.5"), (32, 3, b"-9999.9")]):
        ifds.append([
            (256, 4, [4]), (257, 4, [1]), (258, 3, [bits]), (262, 3, [1]),
            (273, 4, [("blob", blob)]), (278, 4, [1]), (279, 4, [len(blobs[blob])]),
            (339, 3, [fmt]), (42113, 2, [text + b"\0"]),
        ])
    return hand_tiff(ifds, blobs)


def fill_order() -> bytes:
    """Samples stored with `FillOrder` 2: libtiff reverses each stored
    byte's bits before it decompresses, whatever the sample size, so GDAL
    reads these as written before the reversal.

    One IFD each: Byte uncompressed, UInt16 deflated, Byte under PackBits;
    and a `FillOrder` of 7, which TIFF does not define and libtiff ignores,
    reading the bytes as stored.
    """
    def flip(data: bytes) -> bytes:
        return bytes(int(f"{b:08b}"[::-1], 2) for b in data)

    u8 = bytes([1, 2, 3, 200])
    u16 = zlib.compress(b"".join(x.to_bytes(2, "little") for x in [1, 1000, 65533]))
    packbits = bytes([2, 9, 3, 250])  # a literal run of three bytes
    plain = bytes([4, 5, 6])
    blobs = [flip(u8), flip(u16), flip(packbits), plain]
    ifds = [
        hand_image(4, 8, 1, 1, 1, 0, len(u8)) + [(266, 3, [2])],
        hand_image(3, 16, 1, 8, 1, 1, len(u16)) + [(266, 3, [2])],
        hand_image(3, 8, 1, 32773, 1, 2, len(packbits)) + [(266, 3, [2])],
        hand_image(3, 8, 1, 1, 1, 3, len(plain)) + [(266, 3, [7])],
    ]
    return hand_tiff(ifds, blobs)


def second_ifd_no_width() -> bytes:
    """Three one-row Byte images whose second IFD has no `ImageWidth`: a
    TIFF reader can't size that image, and the chain of IFDs ends before it
    (#2416). The third image, after it, is sound."""
    first = bytes([1, 2, 3, 4])
    third = bytes([5, 6, 7, 8])
    blobs = [first, b"\0" * 4, third]
    no_width = [e for e in hand_image(4, 8, 1, 1, 1, 1, 4) if e[0] != 256]
    ifds = [
        hand_image(4, 8, 1, 1, 1, 0, len(first)),
        no_width,
        hand_image(4, 8, 1, 1, 1, 2, len(third)),
    ]
    return hand_tiff(ifds, blobs)


HAND_FILES = {
    "predictor_ignored": predictor_ignored,
    "fill_order": fill_order,
    "nodata_casts": nodata_casts,
    "nodata_fractional": nodata_fractional,
    "second_ifd_no_width": second_ifd_no_width,
}


def ifd_values(path: Path) -> dict:
    """Every sample GDAL reads from each IFD of a hand-built file."""
    import numpy as np  # noqa: PLC0415
    import rasterio  # noqa: PLC0415

    open_raster = rasterio.open
    ifds = []
    index = 1
    while True:
        try:
            with rasterio.Env(GDAL_PAM_ENABLED="NO"), open_raster(f"GTIFF_DIR:{index}:{path}") as src:
                bands = []
                for bidx in src.indexes:
                    data = src.read(bidx)
                    if data.dtype == np.float32:
                        data = data.view(np.uint32)
                    elif data.dtype == np.float64:
                        data = data.view(np.uint64)
                    bands.append([int(v) for v in data.ravel()])
                ifds.append({"size": [src.width, src.height], "type": src.dtypes[0], "bands": bands})
        except rasterio.errors.RasterioIOError:
            break
        index += 1
    return {
        "oracle": f"rasterio {RASTERIO_VERSION}, GDAL {GDAL_VERSION}, DatasetReader.read of GTIFF_DIR:n:",
        "encoding": "row by row; float32 and float64 as their IEEE 754 bits",
        "ifds": ifds,
    }


def one_row(bits: list[int], fmts: list[int], blob: int) -> list[tuple[int, int, list]]:
    """Four pixels in one uncompressed strip, stored as blob `blob`, pixel by
    pixel, one sample for each entry of `bits`."""
    entries = [
        (256, 4, [4]), (257, 4, [1]), (258, 3, bits), (259, 3, [1]), (262, 3, [1]),
        (273, 4, [("blob", blob)]), (277, 3, [len(bits)]), (278, 4, [1]),
        (279, 4, [4 * sum(bits) // 8]), (284, 3, [1]), (339, 3, fmts),
    ]
    if len(bits) > 1:
        entries.append((338, 3, [0] * (len(bits) - 1)))
    return entries


def mixed_sample_types() -> bytes:
    """A Byte image, then one whose two bands are 8-bit unsigned and 16-bit
    signed."""
    ifds = [one_row([8], [1], 0), one_row([8, 16], [1, 2], 1)]
    return hand_tiff(ifds, [bytes(range(1, 5)), bytes(range(1, 13))])


def complex_samples() -> bytes:
    """One CInt16 image."""
    return hand_tiff([one_row([32], [5], 0)], [bytes(range(1, 17))])


# Images Fieldglass lists and does not read, so they have no values oracle
# (#2537).
UNREAD_FILES = {
    "mixed_sample_types": mixed_sample_types,
    "complex_samples": complex_samples,
}


def build_hand() -> None:
    HAND.mkdir(exist_ok=True)
    for name, make in UNREAD_FILES.items():
        path = HAND / f"{name}.tif"
        path.write_bytes(make())
        print(f"hand/{name}.tif  {path.stat().st_size} bytes")
    for name, make in HAND_FILES.items():
        path = HAND / f"{name}.tif"
        path.write_bytes(make())
        values = json.dumps(ifd_values(path), sort_keys=True, separators=(",", ":"))
        (HAND / f"{name}.values.ref.json").write_text(values + "\n", encoding="utf-8")
        print(f"hand/{name}.tif  {path.stat().st_size} bytes")


MASK_CASES = FIXTURES / "masks"


def pack_samples(values: list[int], bits: int) -> bytes:
    """One row of `bits`-bit samples, most significant bit first, padded
    to a byte at its end (TIFF 6.0, section 6)."""
    text = "".join(f"{v:0{bits}b}" for v in values)
    text += "0" * (-len(text) % 8)
    return bytes(int(text[i:i + 8], 2) for i in range(0, len(text), 8))


def masked_image(width: int, height: int, mask: list[tuple[int, int, list]],
                 mask_blob: bytes) -> bytes:
    """A Byte image of `width` x `height` (its values 10, 11, ...) in one
    strip, and after it an internal mask IFD: `mask` holds its entries but
    the size, offset and byte count, which this adds."""
    image = bytes(range(10, 10 + width * height))
    ifds = [
        [(256, 4, [width]), (257, 4, [height]), (258, 3, [8]), (259, 3, [1]), (262, 3, [1]),
         (273, 4, [("blob", 0)]), (277, 3, [1]), (278, 4, [height]), (279, 4, [len(image)])],
        [(254, 4, [4]), (256, 4, [width]), (257, 4, [height]), (262, 3, [4]),
         (273, 4, [("blob", 1)]), (277, 3, [1]), (278, 4, [height]),
         (279, 4, [len(mask_blob)]), *mask],
    ]
    return hand_tiff(ifds, [image, mask_blob])


def mask_bits3() -> bytes:
    """An 8 x 2 image whose internal mask has 3-bit samples. In each
    3-byte row the third and sixth samples run from one byte into the
    next; in the second row each of those is 0 in its first byte, so only
    the next byte makes it valid. GDAL reads a mask of up to 8 bits as
    Byte; a cell is valid where its sample is not 0."""
    rows = [[0, 5, 0, 7, 1, 0, 3, 0], [7, 0, 1, 0, 0, 3, 0, 4]]
    blob = b"".join(pack_samples(row, 3) for row in rows)
    return masked_image(8, 2, [(258, 3, [3]), (259, 3, [1])], blob)


def mask_fill_order() -> bytes:
    """An 8 x 1 image whose one-bit mask is deflated and stored with
    `FillOrder` 2: the zlib stream's bytes are bit-reversed, and libtiff
    reverses them back before it inflates."""
    stream = zlib.compress(pack_samples([1, 1, 0, 1, 0, 0, 1, 0], 1))
    blob = bytes(int(f"{b:08b}"[::-1], 2) for b in stream)
    return masked_image(8, 1, [(258, 3, [1]), (259, 3, [8]), (266, 3, [2])], blob)


def mask_g4() -> bytes:
    """A 4 x 1 image whose one-bit mask is CCITT Group 4 (T.6): one
    vertical-mode code (`1`) codes the row as all white, as the imaginary
    white line above it is."""
    return masked_image(4, 1, [(258, 3, [1]), (259, 3, [4])], bytes([0x80]))


HAND_MASKS = {
    "mask_bits3": mask_bits3,
    "mask_fill_order": mask_fill_order,
    "mask_g4": mask_g4,
}

# The two departures from GDAL's mask band (#1980), written by GDAL.
GDAL_MASKS_SCRIPT = """
import sys
import numpy as np
from osgeo import gdal
gdal.UseExceptions()
gdal.SetConfigOption("GDAL_TIFF_INTERNAL_MASK", "YES")
gtiff = gdal.GetDriverByName("GTiff")
# No-data -9999 on the first cell, and an internal mask that hides the third.
ds = gtiff.Create("masks/union_f32.tif", 4, 1, 1, gdal.GDT_Float32)
ds.SetGeoTransform([0, 1, 0, 1, 0, -1])
band = ds.GetRasterBand(1)
band.WriteArray(np.array([[-9999, 1, 2, 3]], dtype=np.float32))
band.SetNoDataValue(-9999)
ds.CreateMaskBand(gdal.GMF_PER_DATASET)
band.GetMaskBand().WriteArray(np.array([[255, 255, 0, 255]], dtype=np.uint8))
ds = None
# Three Byte bands, gray: `ALPHA=YES` makes the first extra sample, band 2,
# unassociated alpha (ExtraSamples 2, 0).
ds = gtiff.Create("masks/alpha_three_band.tif", 4, 1, 3, gdal.GDT_Byte,
                  ["PHOTOMETRIC=MINISBLACK", "ALPHA=YES"])
ds.GetRasterBand(1).WriteArray(np.array([[10, 11, 12, 13]], dtype=np.uint8))
ds.GetRasterBand(2).WriteArray(np.array([[0, 255, 128, 0]], dtype=np.uint8))
ds.GetRasterBand(3).WriteArray(np.array([[30, 31, 32, 33]], dtype=np.uint8))
ds = None
"""

MASK_CASE_SCRIPT = """
import json, sys
from osgeo import gdal
gdal.UseExceptions()
ds = gdal.Open(sys.argv[1])
bands = []
for i in range(1, ds.RasterCount + 1):
    b = ds.GetRasterBand(i)
    entry = {
        "color": gdal.GetColorInterpretationName(b.GetColorInterpretation()),
        "flags": b.GetMaskFlags(),
        "mask": [int(v) for v in b.GetMaskBand().ReadAsArray().ravel()],
        "values": [float(v) for v in b.ReadAsArray().ravel()],
        "nodata": b.GetNoDataValue(),
    }
    try:
        entry["statistics"] = list(b.ComputeStatistics(False))
    except RuntimeError as why:
        entry["statistics"] = str(why)
    bands.append(entry)
print(json.dumps(bands))
"""


def build_mask_cases() -> None:
    """`tests/fixtures/masks/`: the hand-built mask cases, the two GDAL
    writes, and each one's mask oracle."""
    MASK_CASES.mkdir(exist_ok=True)
    for name, make in HAND_MASKS.items():
        (MASK_CASES / f"{name}.tif").write_bytes(make())
    gdal("python3", "-c", GDAL_MASKS_SCRIPT, config=False)
    for name in [*HAND_MASKS, "union_f32", "alpha_three_band"]:
        bands = json.loads(gdal("python3", "-c", MASK_CASE_SCRIPT, f"masks/{name}.tif", config=False))
        oracle = {
            "oracle": f"{GDAL_IMAGE} osgeo.gdal: GetColorInterpretation(), GetMaskFlags(), "
                      "GetMaskBand().ReadAsArray(), ReadAsArray(), GetNoDataValue(), "
                      "ComputeStatistics(False) as [min, max, mean, stddev]",
            "encoding": "per band, row by row: a mask of 0 is masked",
            "bands": bands,
        }
        text = json.dumps(oracle, sort_keys=True, separators=(",", ":"))
        (MASK_CASES / f"{name}.mask.ref.json").write_text(text + "\n", encoding="utf-8")
        print(f"masks/{name}.tif  {(MASK_CASES / f'{name}.tif').stat().st_size} bytes")


def mask_addresses(name: str) -> list:
    """Per level, the internal mask's block grid and addresses, or None."""
    return json.loads(gdal("python3", "-c", MASK_SCRIPT, f"{name}.tif", config=False))


def main() -> None:
    if sys.argv[1:] == ["--hand"]:
        build_hand()
        return
    if shutil.which("docker") is None:
        sys.exit("docker is required: the GDAL command-line tools come from the pinned image")
    fetch_source()
    FIXTURES.mkdir(parents=True, exist_ok=True)
    version = subprocess.run(
        ["docker", "run", "--rm", GDAL_IMAGE, "gdalinfo", "--version"],
        check=True, capture_output=True, text=True, encoding="utf-8",
    ).stdout
    if not version.startswith(f"GDAL {GDAL_VERSION} "):
        sys.exit(f"{GDAL_IMAGE} reports {version!r}")
    if sys.argv[1:] == ["--arrays"]:
        build_arrays_only()
        return
    if sys.argv[1:] == ["--masks"]:
        build_masks_only()
        return
    if sys.argv[1:] == ["--mask-cases"]:
        build_mask_cases()
        return
    if sys.argv[1:] == ["--float16"]:
        build_float16_only()
        return
    if sys.argv[1:] == ["--float16-evidence"]:
        build_float16_evidence()
        return

    crop = "_crop.tif"
    gdal("gdal_translate", "-q", "-srcwin", *SRCWIN, f"/src/{SOURCE_NAME}", crop)
    try:
        names = []
        for name, extra in VARIANTS.items():
            out = f"{name}.tif"
            gdal("gdal_translate", "-q", *extra, crop, out)
            if name in ADDO:
                gdal("gdaladdo", "-q", "-r", "nearest", out, *ADDO[name])
            names.append(name)
        (FIXTURES / "_palette.vrt").write_text(palette_vrt(), encoding="utf-8")
        try:
            gdal("gdal_translate", "-q", "-co", "COMPRESS=LZW", "_palette.vrt", f"{PALETTE_NAME}.tif")
        finally:
            (FIXTURES / "_palette.vrt").unlink()
        names.append(PALETTE_NAME)
        (FIXTURES / "_bands.vrt").write_text(bands_vrt(), encoding="utf-8")
        try:
            for name, extra in MULTIBAND.items():
                gdal("gdal_translate", "-q", "-a_nodata", "none", *extra, "_bands.vrt", f"{name}.tif")
                names.append(name)
        finally:
            (FIXTURES / "_bands.vrt").unlink()
        names += build_arrays(crop)
        names += build_float16(crop)
    finally:
        (FIXTURES / crop).unlink()
    # After the matrix: built from its `strips_le_f32.tif`.
    names += build_masks()

    for name in names:
        write_oracles(name)
        size = (FIXTURES / f"{name}.tif").stat().st_size
        print(f"{name}.tif  {size} bytes")
    for name in LOCATIONS:
        write_json(FIXTURES / f"{name}.locations.ref.json", locations(name))
    cog_layouts()
    build_hand()
    build_mask_cases()
    build_float16_evidence()
    # gdalinfo never writes a sidecar without -stats, but fail loudly if one appears.
    stray = sorted(p.name for p in FIXTURES.rglob("*.aux.xml"))
    if stray:
        sys.exit(f"unexpected sidecars: {stray}")


if __name__ == "__main__":
    main()

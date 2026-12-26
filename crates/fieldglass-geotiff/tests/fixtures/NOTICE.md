# Test fixture provenance

Every `.tif` directly in this directory (not in `hand/`, `masks/` or `crs/`, which
have their own sections below) but `specials_le_f16_deflate_pred3.tif` (see
"Half precision" below) is the same real 64 x 48 crop of a CHIRPS precipitation
file, rewritten by GDAL in a different layout, by
`tools/build_geotiff_fixtures.py` in the repository root. None of the bytes
were written by this repository. The three-band fixtures go through a VRT
that scales the crop three ways (as is; halved plus 3.25; times -2 plus
1000), so each band differs from the others.

## The source

CHIRPS v2.0 global monthly precipitation, January 2020, final product, as the
Climate Hazards Center publishes it as a cloud-optimized GeoTIFF:

- URL: `https://data.chc.ucsb.edu/products/CHIRPS/v2.0/global_monthly/cogs/chirps-v2.0.2020.01.cog`
- SHA-256: `5f21b3f28eb8da71c1d56dc627ab28fbc34d6f7ddafec77444da98f5553eacf3`
  (25,616,039 bytes; the builder refuses any other)
- 7200 x 2000 Float32, 0.05 degrees, EPSG:4326, LZW, 512 x 512 tiles, four
  overviews.

The crop is pixels 4552 to 4615 across and 1320 to 1367 down: 47.6E to 50.8E,
16.0S to 18.4S, the east coast of Madagascar. Land and Indian Ocean both, so
CHIRPS's -9999 over the sea is in every fixture. The source COG carries no
`GDAL_NODATA` tag; the builder states -9999, the value CHIRPS documents for
the sea, so the tag is in the matrix.

**License.** CHIRPS is in the public domain. The Climate Hazards Center's
CHIRPS page (https://www.chc.ucsb.edu/data/chirps) says: "To the extent
possible under the law, Pete Peterson has waived all copyright and related or
neighboring rights to CHIRPS. CHIRPS data is in the public domain as
registered with Creative Commons." Citation: Funk, C., Peterson, P.,
Landsfeld, M. et al. The climate hazards infrared precipitation with
stations, a new environmental record for monitoring extremes. Sci Data 2,
150066 (2015). https://doi.org/10.1038/sdata.2015.66

## The oracle: GDAL 3.12.2

Owner decision 4 on #1975: a pinned PyPI wheel first, the official GDAL Docker
image at a fixed tag for any command-line tool the wheel lacks.

- **Wheel: `rasterio==1.5.2`**, which bundles GDAL 3.12.2, installed in the
  pre-commit Python environment (`python3 -m pip install rasterio==1.5.2`).
  The `GDAL` package on PyPI has no binary wheel, only a source build against
  a system libgdal, so rasterio is the wheel. It gives the Python API and the
  `rio` command, but none of GDAL's own tools: no `gdalinfo`,
  `gdal_translate`, `gdaladdo`, `gdaltransform` or `gdallocationinfo`. It
  reads the block addresses (`*.blocks.ref.json`).
- **Docker: `ghcr.io/osgeo/gdal:ubuntu-small-3.12.2`** (digest
  `sha256:885caba325a405ab08793feba1510170ef19d9758c41849f8554ac97e7221dd3`),
  the same GDAL version as the wheel. It runs `gdal_translate` and `gdaladdo`
  to write the fixtures and `gdalinfo -json` for the `*.gdal.ref.json`
  oracles.
- The wheel also reads every sample (`*.values.ref.json`, #1977). The image
  also runs `gdallocationinfo` (`*.locations.ref.json`) and GDAL's COG
  validator (`cog_layout.ref.json`) for the array source (#1980), and has
  `gdaltransform` for the later GeoTIFF issues. The container runs with no
  network, and with `GDAL_PAM_ENABLED=NO` so no `.aux.xml` sidecar adds to
  what GDAL reports.

The builder checks both versions and stops on a mismatch. The tests need
neither: the fixtures and oracles are committed. A rebuild is byte-identical.

Each fixture has two oracles, and each data fixture a third:

- `<name>.gdal.ref.json`: `gdalinfo -json <name>.tif`, verbatim.
- `<name>.blocks.ref.json`: for the image and each overview, its size, and
  for each band its block size and every block's offset and byte count, from
  GDAL's `TIFF` metadata domain (`BLOCK_OFFSET_x_y`, `BLOCK_SIZE_x_y`). An
  unwritten block is `[null, null]`. Each level's `mask` is the same for the
  internal mask, read from `GetMaskBand()` with the Docker image's own
  `osgeo.gdal`, since rasterio does not reach a mask band's metadata. It is
  `null` where GDAL's mask is not a mask IFD (no-data, alpha or all-valid).
- `<name>.values.ref.json`: for the image and each overview, every sample of
  every band as rasterio 1.5.2 (GDAL 3.12.2) `DatasetReader.read` returns
  it, row by row. A `float32` or `float64` sample is written as its IEEE 754
  bits, so the comparison is exact and a NaN compares too. GDAL reads an
  unwritten (sparse) block as the no-data value, or 0 without one. Not
  written for the three imagery fixtures, whose pixels the crate refuses to
  decode (owner decision 1 on #1975), nor for the one-bit masks.

The decode matches GDAL on every sample of every data fixture. Where GDAL
and the specifications could disagree, they don't on this matrix: the
predictors follow TIFF 6.0 section 14 and Adobe's TIFF Technical Note 3, and
libtiff applies them as written. libtiff applies them only with a codec that
takes one (LZW, Deflate, ZSTD and others it has), never to uncompressed or
PackBits blocks, and GDAL ignores `PREDICTOR` for those when it writes; TIFF
6.0 does not say either way. The crate follows libtiff, since that is how
every reader the files are written for reads them (`hand/predictor_ignored`
below). One place the crate is stricter than
libtiff, by choice rather than by disagreement: libtiff stops decoding a
block once it has the bytes it needs and never looks at the rest, so a
stream that would go on past its block, or is corrupt after that point,
still reads. The crate refuses both (`tests/decode.rs`).

## The matrix

| Fixture | Layout | Type | Compression | Predictor | Other |
| --- | --- | --- | --- | --- | --- |
| `strips_le_f32` | classic, II, strips of 10 rows (last 8) | Float32 | none | 1 | |
| `tiles_be_f32_deflate_pred3` | classic, MM, 48 x 32 tiles (partial edges) | Float32 | Deflate | 3 | |
| `bigtiff_le_tiles_f64_zstd_pred3` | BigTIFF, II, 32 x 32 tiles | Float64 | ZSTD | 3 | |
| `bigtiff_be_strips_i16_lzw_pred2` | BigTIFF, MM, strips of 16 | Int16 | LZW | 2 | |
| `cog_f32_deflate_overviews` | COG, 16 x 16 tiles | Float32 | Deflate | 1 | overviews 32 x 24 and 16 x 12 |
| `tiles_le_f32_mask_overviews` | classic, II, 32 x 32 tiles | Float32 | PackBits | 1 | internal mask from the sea, two overviews by `gdaladdo`, each with its mask |
| `planar_tiles_u16_2band` | planar configuration 2, 32 x 16 tiles | UInt16 x 2 | Deflate | 2 | a block grid per band |
| `chunky_strips_i32_2band` | chunky, strips of 12 | Int32 x 2 | ZSTD | 1 | one extra sample |
| `strips_le_i8_packbits` | classic, II, strips of 24 | Int8 | PackBits | 1 | no-data -128 |
| `tiles_be_u32` | classic, MM, 16 x 16 tiles | UInt32 | none | 1 | `SPARSE_OK`: one all-sea block unwritten |
| `rgb_jpeg_ycbcr` | 16 x 16 tiles | Byte x 3 | JPEG, YCbCr | 1 | `JPEGTables` |
| `rgba_u8_deflate` | strips | Byte x 4 | Deflate | 1 | photometric RGB, unassociated alpha |
| `palette_u8` | strips | Byte | LZW | 1 | photometric palette, `ColorMap` |
| `strips_le_u8_deflate_pred2` | classic, II, strips of 7 (last 6) | Byte | Deflate | 2 | |
| `tiles_be_u64_zstd_pred2` | classic, MM, 32 x 32 tiles | UInt64 | ZSTD | 2 | |
| `strips_be_i64_lzw_pred2` | classic, MM, strips of 20 | Int64 | LZW | 2 | no-data -9999 |
| `strips_le_f32_lzw_pred2` | classic, II, strips of 16 | Float32 | LZW | 2 | differencing on the samples' bits |
| `tiles_le_f32_sparse_nodata` | classic, II, 16 x 16 tiles | Float32 | LZW | 1 | `SPARSE_OK` with no-data -9999: the unwritten block reads as -9999 |
| `chunky_tiles_f32_3band_lzw_pred3` | chunky, 48 x 16 tiles | Float32 x 3 | LZW | 3 | three different bands |
| `planar_strips_be_f64_3band_deflate_pred3` | planar, MM, strips of 11 (last 4) | Float64 x 3 | Deflate | 3 | three different bands |
| `chunky_tiles_be_i32_3band_deflate_pred2` | chunky, MM, 16 x 32 tiles | Int32 x 3 | Deflate | 2 | three different bands |
| `cog_f32_zstd22` | COG, 16 x 16 tiles | Float32 | ZSTD level 22 | 1 | every tile's frame states a 128 MiB window |
| `nodata_frac_f32` | classic, II, strips of 32 | Float32 | LZW | 1 | no-data -9999.9, which GDAL writes as the float it holds, `-9999.900390625` |
| `nodata_nan_f32` | classic, II, strips of 32 | Float32 | Deflate | 1 | no-data `nan` |
| `scaled_i16_3band` | planar, 32 x 16 tiles | Int16 x 3 | Deflate | 1 | per-band scale, offset, units and description in `GDAL_METADATA` |
| `mask_internal_f32` | classic, II, strips of 10 (last 5), 61 x 45 | Float32 | Deflate | 1 | internal one-bit mask hiding the sea, no `GDAL_NODATA` |
| `mask_sparse_f32` | classic, II, 16 x 16 tiles | Float32 | Deflate | 1 | the same mask, `SPARSE_OK`: the all-sea mask tile unwritten |
| `alpha_u8_gray` | chunky, strips | Byte x 2 | LZW | 1 | gray and unassociated alpha (`ALPHA=YES`), alpha 0 on the sea and partial on land |

The integer and Byte fixtures are GDAL's casts of the precipitation values
(clamped to the type's range), so they are real values in a type GDAL wrote,
not synthetic ones. The palette fixture goes through a VRT that scales by 0.6
and attaches a 256-entry color table.

### The array source (#1980)

The last three rows are built with `python3 tools/build_geotiff_fixtures.py
--arrays`, which writes only them and the two oracles below.

- `nodata_frac_f32` and `nodata_nan_f32` are `gdalwarp` copies of the crop
  with its -9999 sea rewritten as the new no-data, so the sea is the cells
  to mask. GDAL's `gdalinfo` reports the first as -9999.9, rounded for
  display, while the band and the tag hold `-9999.900390625`; compared as
  reported, the sea would be data.
- `scaled_i16_3band` goes through a VRT that stores each band as `Int16`
  under a different `scale_factor` and offset (0.1 and 0, 1 and -50, 0.5
  and 50), with its own units and description. The third description has
  `&` and `<` in it, so `GDAL_METADATA` holds them escaped.

Two more oracles, from the Docker image:

- `<name>.locations.ref.json`: `gdallocationinfo -xml` at six pixels and at
  four longitude/latitude points (`-wgs84`), on these three fixtures and on
  `strips_le_f32`, `cog_f32_deflate_overviews` and
  `chunky_tiles_f32_3band_lzw_pred3`. Each point records the pixel GDAL
  found it in and every band's raw value there, as GDAL prints it (`%.15g`).
  The tests place each point with the file's own grid geometry and read the
  value through `ArraySource`, raw and with GDAL's scale and offset applied.
- `cog_layout.ref.json`: what `validate_cloud_optimized_geotiff.py`
  (`osgeo_utils.samples`, full check) reports for every top-level fixture.
  It reports nothing wrong with the layout of any of them but
  `tiles_le_f32_mask_overviews`, whose overviews `gdaladdo` appended after
  the full-resolution data. `Tiff::headers_before_data` is true on exactly
  the others. The validator only asks that the smallest overview's first
  block come after the last IFD; the crate asks it of every IFD and block,
  so the case where they differ in kind is built in code
  (`tests/gdal_oracle.rs`, data first).

The extension's tests (`extension/src/test/suite/geotiff.test.ts`) open
`strips_le_f32.tif` and `scaled_i16_3band.tif` from this directory and
check the probe against `gdallocationinfo` from the same Docker image, run
by hand with no network and `GDAL_PAM_ENABLED=NO`:

```
$ gdallocationinfo strips_le_f32.tif 10 5
Report:
  Location: (10P,5L)
  Band 1:
    Value: 576.933349609375
$ gdallocationinfo -wgs84 strips_le_f32.tif 49.123 -17.777
Report:
  Location: (30P,35L)
  Band 1:
    Value: 253.450622558594
$ gdallocationinfo strips_le_f32.tif 63 47
Report:
  Location: (63P,47L)
  Band 1:
    Value: -9999
$ gdallocationinfo scaled_i16_3band.tif 10 5
Report:
  Location: (10P,5L)
  Band 1:
    Value: 5769
    Descaled Value: 576.9
  Band 2:
    Value: 627
    Descaled Value: 577
  Band 3:
    Value: 1054
    Descaled Value: 577
```

The same values are in the two files' `.locations.ref.json`. -9999 is the
crop's no-data value, so the probe reads nothing there.

### Masks (#1980)

The last three rows are built with `python3 tools/build_geotiff_fixtures.py
--masks`, from the committed `strips_le_f32.tif`, the crop with no-data
-9999. It writes them, their usual oracles, `cog_layout.ref.json`, and one
more oracle from the Docker image:

- `<name>.mask.ref.json`: per band, `GetMaskFlags()` and every value of
  `GetMaskBand()`, from the image's own `osgeo.gdal`. A cell is masked
  where it is 0.

What each holds:

- `mask_internal_f32` is a 61 x 45 crop written with `-a_nodata none
  -mask mask,1`: the source's no-data mask becomes an internal one-bit mask
  IFD, and the file states no no-data value, so the mask alone hides the
  sea (850 cells; flags 2, `GMF_PER_DATASET`). 61 columns make each mask
  row end inside a byte.
- `mask_sparse_f32` is the same on the whole crop in 16 x 16 tiles with
  `SPARSE_OK`: the bottom-right mask tile is all sea, GDAL leaves it
  unwritten, and `GetMaskBand()` reads it as 0.
- `alpha_u8_gray` goes through a VRT: gray is a quarter of the rain and
  alpha half of it, both clamped to Byte, so the alpha is 0 on the sea
  (1068 cells) and between 1 and 254 on 1758 cells of land. Written with
  `PHOTOMETRIC=MINISBLACK` and `ALPHA=YES` (`ExtraSamples` 2); GDAL reports
  flags 6, `GMF_ALPHA | GMF_PER_DATASET`, and its mask band is the alpha.

GDAL writes no per-band internal mask (a write to a second band's mask is
refused), so none is committed; the crate reads one as GDAL reads it, mask
sample `n` for band `n`.

### Half precision (#2064)

Five `Float16` fixtures, built with `python3 tools/build_geotiff_fixtures.py
--float16`, which writes them, their usual oracles and `cog_layout.ref.json`.

GDAL 3.12.2 refuses to write `Float16` with the floating-point predictor
("PREDICTOR=3 is only supported with Float32 or Float64"), so these five are
written by **`ghcr.io/osgeo/gdal:ubuntu-small-3.12.3`** (digest
`sha256:a82193802ff7a3510bd6214d47898cd194267ec608d23ef532ace07c3d07352d`),
the first release that writes it. Every oracle still reads them with the
same GDAL 3.12.2 as the rest of the matrix (rasterio 1.5.2 and the 3.12.2
image), so the reader that checks them is not the one that wrote them. The
builder checks the 3.12.3 image's version too. A `float16` sample's value
oracle is its 16 bits as GDAL reads them; `tests/decode.rs` turns each
decoded `f32` back into a half's bits on its own, without the crate's
conversion, and compares those.

| Fixture | Layout | Compression | Predictor | Other |
| --- | --- | --- | --- | --- |
| `tiles_be_f16_deflate_pred3` | MM, 48 x 32 tiles (partial edges) | Deflate | 3 | no-data -9999 |
| `strips_be_f16_lzw_pred2` | MM, strips of 10 | LZW | 2 | no-data -9999, differencing on the 16 bits |
| `tiles_le_f16_sparse_nodata` | II, 16 x 16 tiles | none | 1 | no-data -9999, one all-sea block unwritten |
| `chunky_tiles_f16_3band_zstd_pred3` | chunky, 32 x 16 tiles | ZSTD | 3 | the three-band VRT |
| `specials_le_f16_deflate_pred3` | II, 32 x 16 tiles, 64 x 32 | Deflate | 3 | every kind of half |

- The first three are `gdal_translate -ot Float16` of the committed
  `strips_le_f32.tif`, whose no-data -9999 the band inherits. No half equals
  -9999: GDAL stores the sea as -10000 (`0xf0e2`), the nearest half, and
  keeps the tag's text as -9999. `gdal_translate -a_nodata -9999 -ot Float16`
  would not do: 3.12.3 then drops the no-data, saying the type can't hold it.
- `tiles_le_f16_sparse_nodata` is written block by block through the image's
  `osgeo.gdal`, with `SPARSE_OK`, skipping the one block that is all sea.
  `gdal_translate` writes every `Float16` block even with `SPARSE_OK`. GDAL
  reads the unwritten block as -9999 rounded to a half, -10000.
- `specials_le_f16_deflate_pred3` is not CHIRPS. It holds half bit patterns
  the crop can't: zeros of both signs, subnormals (`0x0001`, `0x03ff`,
  `0x8001`, `0x83ff`), the smallest normal, one, the largest finite half
  (`0x7bff`), both infinities, quiet NaNs, a signaling NaN (`0x7c01`) and NaNs
  with payloads, then every 31st bit pattern from 0 to `0xf4f9`. It is written
  through the image's `osgeo.gdal` from a NumPy `float16` array, and the
  builder checks that GDAL reads back the same 16 bits it was given.

Known divergences from GDAL 3.12, each following IEEE 754 instead:

- **The mask of a no-data no half equals.** GDAL's mask band works on a
  `Float16` band in single precision (`GetWorkDataType` in
  `gcore/gdalnodatamaskband.cpp`, v3.12.2 lines 120-124, maps `GDT_Float16`
  to `GDT_Float32`) and compares each sample with the no-data as a float,
  -9999, which no half is. So it hides none of the 1068 sea cells of the
  first three fixtures, not even the unwritten block GDAL itself reads as
  -10000. GDAL's statistics do leave them out (`ComputeStatistics` gives a
  minimum of 225.5). Both counts, for 3.12.2 and 3.12.3, are recorded in
  `divergence/f16_gdal_overflow.gdal_evidence.ref.json` (`mask_band`). The
  crate masks -10000, the no-data rounded to a half as IEEE 754 rounds it,
  and lists the repair on tag 42113. ADR-0021 has a note on this.
- **Doubles just past the largest half.** IEEE 754 rounds every x with
  65504 < |x| < 65520 to ±65504, and the crate's no-data does too. GDAL
  3.12.2 and 3.12.3 turn each of those into an infinity of its sign, in
  written data (`gdal_translate -ot Float16` from Float32, and `WriteArray`
  of doubles) and in an unwritten block's fill alike. Across every float32
  from 65400 to 65600, those 4095 values are the only ones where GDAL and
  NumPy's IEEE rounding differ. So on a `Float16` band with no-data 65519
  the crate masks 65504, while GDAL's cells that came from 65519 hold an
  infinity, which stays unmasked. `divergence/` below reproduces it.

### `divergence/`: where GDAL and IEEE 754 part ways on halves

Built with `python3 tools/build_geotiff_fixtures.py --float16-evidence`. It
sits in its own directory because the matrix above expects every file to
read as GDAL reads it.

- `f16_gdal_overflow.tif`: written by the GDAL 3.12.3 image (digest above)
  through its `osgeo.gdal`, `Float16`, 32 x 16 in 16 x 16 tiles with
  `SPARSE_OK`, no-data 65519. Row 0 of the left tile holds 65504, 65504.5,
  65505, 65510, 65519, 65519.996, 65520, 65536, -65510 and 1, written as
  doubles so GDAL does the rounding; the rest of the tile is 1. The right
  tile is never written.
- `f16_gdal_overflow.gdal_evidence.ref.json`: for each of the GDAL 3.12.2
  and 3.12.3 images, the scan of every float32 from 65400 to 65600 through
  `gdal_translate` and through `WriteArray`, compared with NumPy's IEEE
  half; the bits GDAL reads from the file's row 0 and unwritten tile; and
  GDAL's mask band and `ComputeStatistics` on
  `tiles_be_f16_deflate_pred3.tif`.

The build is reproducible (the same sha256 on a rerun).
`gdal_writes_an_infinity_where_ieee_rounds_to_the_largest_half` in
`tests/arrays.rs` reads both.

## `hand/`: built byte by byte

Seven files are not GDAL's: `tools/build_geotiff_fixtures.py` writes them
byte by byte. Five are for cases GDAL never writes but reads all the same, and its
pinned rasterio wheel (GDAL 3.12.2) gives each `<name>.values.ref.json`,
every sample of every IFD, opened as `GTIFF_DIR:n:`. They are in their own
directory so the structure oracles above, which expect one GDAL-written
image per file, don't take them.

- `predictor_ignored.tif`: five one-row images whose `Predictor` libtiff
  never applies. Float64 with horizontal differencing, two UInt16 bands
  with differencing, the floating-point predictor on Int16 and on Byte, all
  uncompressed, and Byte with differencing under PackBits. GDAL reads each
  as stored (Float64 1, 0, 0, not 1, 1, 1). libtiff runs the predictor only
  inside the codecs that set it up (`TIFFPredictorInit`: LZW, Deflate,
  ZSTD and others), and GDAL's GTiff driver says `PREDICTOR` is ignored
  for `COMPRESS=NONE`.
- `nodata_casts.tif`: 32 images of 2 x 2 samples, every block unwritten,
  each with a `GDAL_NODATA` its sample type can't hold as written: halves
  (rounded away from zero), values past the type (clamped), `nan` (0 for
  integers), text with a number at its front (`1e3x` reads as 1000),
  64-bit integers past `i64` and `u64` and negative for `u64` (as `strtoll`
  and `strtoull` read them), and doubles past `f32`. The last were thought
  to clamp to the largest float; GDAL gives infinity, as a plain cast does,
  and so does the crate.

- `nodata_fractional.tif`: two one-row images whose `GDAL_NODATA` their
  type can't hold as written, as writers other than GDAL write them: Int16
  with `-9999.5` and Float32 with `-9999.9`. GDAL refuses to write the
  first ("cannot be represented on its data type") and writes the second as
  `-9999.900390625`. Each row holds the cast value (-10000 and
  -9999.900390625), the value the text truncates to (-9999), and data. GDAL
  reads both rows as stored.
- `fill_order.tif`: four one-row images with `FillOrder` 2, each stored
  byte's bits reversed: Byte uncompressed, UInt16 deflated (the zlib
  stream's bytes reversed), Byte under PackBits; and Byte with a
  `FillOrder` of 7, stored as is. libtiff reverses each block's bytes
  before it decompresses, whatever the sample size (`TIFFFillStrip`,
  `TIFFReverseBits`, for every codec that does not set `TIFF_NOBITREV`),
  and ignores a value TIFF does not define (1 or 2), so GDAL reads each
  image as it was before the reversal, and the last as stored.
- `second_ifd_no_width.tif` (#2416): three one-row Byte images, the second
  with no `ImageWidth` (256). GDAL reads the first and nothing after it:
  its values file has one IFD, and `GTIFF_DIR:2:` and `GTIFF_DIR:3:` both
  fail with "Requested directory n not found", though the third IFD is
  sound and the second's next-IFD offset leads to it. The crate reads the
  same one image, and lists the second IFD as left out.

The other two hold images Fieldglass lists and does not read, so they have no
values file. The extension's tests open them (#2537). Both were read with the
`gdal_translate` of the GDAL 3.12.2 image on 2026-12-26.

- `mixed_sample_types.tif`: a one-row Byte image, then one whose two bands are
  8-bit unsigned and 16-bit signed. GDAL reads the first and refuses the
  second (libtiff: `Cannot handle different values per sample for
  "BitsPerSample"`).
- `complex_samples.tif`: one row of four CInt16 samples (`BitsPerSample` 32,
  `SampleFormat` 5). GDAL reads it as `CInt16`.

## `../fuzz_seeds/`: inputs the fuzz target found (#2507)

Byte-for-byte copies of four seeds from this crate's fuzz corpus
(`fuzz/corpus/parse/`), under the same names. No tool wrote them: the
`parse` fuzz target found them in CI on 2026-12-25 (Fuzz runs 51833005499,
51838224141, 51847196847 and 51852436887), each taking over the job's 10 s
limit, and they are libFuzzer's `timeout-<sha1>` artifacts as it wrote
them. Each is one IFD stating 47,361 to 65,535 samples, with one
`BitsPerSample` and one `SampleFormat` value for all, and a `GDAL_NODATA`
text. They have no oracle: `tests/stated_counts.rs` reads each as the fuzz
target does, which took 1.6 to 3.0 s in release before the fix and under
20 ms after.

One more, `many_images_of_65535_samples.tif` (#2519), was written by
`tests/band_memory.rs`, whose `many_images(256)` builds it and whose test
checks the committed bytes still match. It is 256 IFDs, each a 1x1 image of
65,535 8-bit samples compressed with Deflate, every one's strip the same
84-byte zlib stream, 23 KB in all. Opening it took 1.7 s and 1.48 GB in
release before the fix and under 1 ms after. It has no oracle.

The fuzz directory is a separate package, so `cargo package` leaves it out;
the copies in `tests/fuzz_seeds/` are what the published crate carries, and
`crates/fieldglass/tests/packaged_fixture_copies.rs` checks they still match
the corpus. They sit outside this directory because they are hostile inputs,
not fixtures.

## `masks/`: mask cases (#1980)

Five small files, each with a `<name>.mask.ref.json` from the pinned
Docker image's own `osgeo.gdal` (GDAL 3.12.2): per band, its color
interpretation, `GetMaskFlags()`, every value of `GetMaskBand()` and of
the band, `GetNoDataValue()` and `ComputeStatistics(False)` (min, max,
mean, standard deviation). `python3 tools/build_geotiff_fixtures.py
--mask-cases` writes them; the build is reproducible byte for byte. They
hold no data from anywhere: the values are small counts written by the
script.

Three are built byte by byte: a Byte image (values 10, 11, ...) in one
strip, and after it an internal mask IFD (`NewSubfileType` 4,
`PhotometricInterpretation` 4).

- `mask_bits3.tif`: 8 x 2 with a mask of 3-bit samples, three bytes a row.
  The third and sixth samples of each row run from one byte into the next;
  in the second row both are 0 in their first byte (001 and 011), so only
  the next byte makes them valid. GDAL reads the mask as Byte, 0 to 7
  (flags 2), and a cell is valid where its sample is not 0.
- `mask_fill_order.tif`: 8 x 1 with a one-bit mask, deflated, stored with
  `FillOrder` 2: the zlib stream's bytes are bit-reversed. GDAL reads
  255, 255, 0, 255, 0, 0, 255, 0.
- `mask_g4.tif`: 4 x 1 with a one-bit mask in CCITT Group 4 (T.6), one
  vertical-mode code that codes the row all white. GDAL reads it, every
  cell masked. The crate does not decode Group 4, so it lists the image as
  undecodable with the mask's refusal (`tests/mask_cases.rs`).

Two are written by GDAL (`gdal.GetDriverByName("GTiff").Create`, in the
same script), for the two departures below:

- `union_f32.tif`: Float32 -9999, 1, 2, 3 with no-data -9999 and an
  internal mask 255, 255, 0, 255 (`GDAL_TIFF_INTERNAL_MASK=YES`, deflated
  as GDAL writes it).
- `alpha_three_band.tif`: three Byte bands, `PHOTOMETRIC=MINISBLACK` and
  `ALPHA=YES`, so `ExtraSamples` is 2, 0: band 2 is unassociated alpha
  (0, 255, 128, 0), between gray 10 to 13 and a third band 30 to 33.

Malformed files are not committed here. They are built in code from valid
ones, one broken field each (`tests/common/mod.rs`, `tests/malformed.rs`).

## `crs/`: placement (#1978, #1979)

Thirty 7 x 5 GeoTIFFs, written by `tools/build_crs_fixtures.py` with GDAL
3.12.2 from the same pinned Docker image as above, with no network. The
build is reproducible byte for byte.

Twenty-seven are Byte rasters of no data: `gdal_create` makes one blank
raster, and `gdal_translate` gives each file its CRS (`-a_srs`), a
geotransform (`-a_gt`) and `AREA_OR_POINT`, so every tag is the one GDAL
writes. No data from anywhere else is in them. The other three hold real
data, all of it from `strips_le_f32.tif` above, so the CHIRPS terms above
cover them and nothing is downloaded: `chirps_4326` is a 7 x 5 cut of it
(`gdal_translate -srcwin 20 10 7 5`), and `chirps_utm39s` and
`chirps_web_mercator` are it warped by `gdalwarp -ts 7 5 -r near` to
EPSG:32739 and EPSG:3857.

The first fifteen (#1978) are one per supported projection method and per
raster-space case:

| File | CRS | Case |
| --- | --- | --- |
| `latlon_area` | EPSG:4326 | PixelIsArea, tie point and pixel scale |
| `latlon_point` | EPSG:4326 | the same pixels as PixelIsPoint: GDAL writes the tie point half a pixel in |
| `latlon_v11` | EPSG:4326 | the same as GeoTIFF 1.1 (`GEOTIFF_VERSION=1.1`) |
| `latlon_south_up` | EPSG:4326 | first row southernmost, written as a `ModelTransformation` |
| `latlon_rotated` | EPSG:4326 | rotation terms in the `ModelTransformation`, which the placement refuses |
| `web_mercator` | EPSG:3857 | |
| `mercator_sphere` | Mercator, `lat_ts` 30, sphere, false origin | |
| `utm33n_area`, `utm33n_point` | EPSG:32633 | PixelIsArea and PixelIsPoint |
| `utm33n_south_up` | EPSG:32633 | south-up |
| `laea_europe` | EPSG:3035 | |
| `lcc_sphere` | Lambert conformal conic, two parallels, sphere, false origin | |
| `lcc_south_sphere` | Lambert conformal conic, parallels -10 and -40, sphere | a cone that opens south |
| `stere_north` | polar stereographic, north, `lat_ts` 60, sphere | |
| `stere_south_k` | polar stereographic, south, `k_0` 0.97, sphere, false origin | |

The other fifteen (#1979) state a CRS each way the GeoKeys can, and are
read from the GeoKeys alone:

| File | CRS as written | What the reader makes of it |
| --- | --- | --- |
| `chirps_4326` | EPSG:4326 | placed: CHIRPS as published |
| `prism_nad83` | EPSG:4269, PRISM's 4 km CONUS grid | placed, on NAD83 |
| `chirps_utm39s` | EPSG:32739 | placed: a UTM zone by formula |
| `chirps_web_mercator` | EPSG:3857 | placed |
| `albers_5070` | EPSG:5070, NAD83 / Conus Albers | refused, naming EPSG:5070 and Albers: no Albers yet (#1983) |
| `nsidc_3413` | EPSG:3413 | refused, naming it: an ellipsoidal polar stereographic (#1982) |
| `latlon_paris` | longlat on a sphere, `+pm=paris` | refused, naming the prime meridian |
| `stere_south_ts0` | `+proj=stere +lat_0=-90 +lat_ts=0`, sphere | refused: GDAL writes no pole (below) |
| `tmerc_us_ft` | user-defined transverse Mercator in US survey feet, NAD83 | placed |
| `latlon_grads` | user-defined geographic in grads | placed |
| `ease2_north_6931` | EPSG:6931, EASE-Grid 2.0 North | placed |
| `easegrid_north_3408` | EPSG:3408, EASE-Grid North | placed: the spherical Lambert azimuthal method (EPSG 1027) |
| `osgb_27700` | EPSG:27700, British National Grid | placed: Airy 1830 from the table |
| `utm33_intl` | UTM 33N on International 1924, no datum | placed: user-defined, naming the UTM conversion |
| `lcc_1sp_sphere` | Lambert conformal conic, one parallel, sphere | placed |

**PRISM.** `prism_nad83` holds no PRISM data. It has the grid of PRISM's 4 km
CONUS rasters (NAD83, 1/24 degree pixels from (125 + 1/48) W, 49.9375 N),
cut at column 600 and row 200, and no values. PRISM's terms ask for an
arrangement before commercial use, which this repository's licenses would
allow, so only the published grid numbers are used.

The oracle, `crs/crs.gdal.ref.json`, holds for each file its geotransform and
`AREA_OR_POINT` from `gdalinfo -json`, and from `gdaltransform` the model
coordinates and the longitude and latitude of the center of each corner pixel
and of the middle pixel, on the CRS's own datum (`-t_srs` a longlat on the
same datum or ellipsoid, so no datum shift is in the numbers). The test reads
everything from the file through `Ifd::grid_geometry`. For the first fifteen
it also checks the CRS the GeoKeys give against the one #1978 stated by hand.
Every placed file matches GDAL to 6e-9 degrees or better (under a
millimetre): `laea_europe` at 5.4e-9 and `ease2_north_6931` at 3.6e-9, the
ellipsoidal Lambert azimuthal series, and 5.2e-13 degrees or better for the
rest (`cargo test -p fieldglass-geotiff --test crs_placement -- --nocapture`
prints each). A longitude on a pole is any longitude, so the test counts a
longitude's difference along its parallel.

GDAL and the GeoTIFF specification agree on every placed case here: model
space is longitude then latitude, or easting then northing, in both GeoTIFF
versions (OGC 19-008r4 section 7.3), and a PixelIsPoint raster's integer
raster coordinates are its pixel centers (Annex B.2.2), which is how GDAL has
read them since its RFC 33.

### Known divergences from GDAL and PROJ

- **No-data and an internal mask together** (`masks/union_f32.tif`,
  `no_data_and_an_internal_mask_both_mask_where_gdals_mask_band_follows_one`
  in `tests/mask_cases.rs`). GDAL's mask band follows one source, in the
  order internal mask, no-data, alpha, so with both it ignores no-data:
  `GetMaskBand()` calls the -9999 cell valid (flags 2). GDAL's own
  `ComputeStatistics` leaves out that cell and the one the mask hides (min
  1, max 3, mean 2, standard deviation 1: cells 1 and 3). The crate masks a
  cell that no-data, the mask or alpha hides, the cells the statistics
  keep, since a file that states a no-data value says those cells hold
  none. A file GDAL writes states one source, or two that agree. ADR-0021.
- **Alpha named by `ExtraSamples` on any number of bands**
  (`masks/alpha_three_band.tif`,
  `alpha_named_by_extra_samples_masks_whatever_the_band_count`). TIFF 6.0
  defines `ExtraSamples` 1 and 2 as associated and unassociated alpha. GDAL
  calls band 2 of this file Alpha, but its mask band takes an alpha band
  only as the last of 2 or 4 bands (`GetMaskFlags`), so it masks nothing
  here (flags 1). The crate takes alpha wherever `ExtraSamples` names it
  and masks where it is 0. It also leaves every alpha sample off the
  `band` axis, so on such a file a band index here is not GDAL's band
  number less one: band 1 here is GDAL's band 3. ADR-0021.

- An integer band whose `GDAL_NODATA` has a fraction
  (`hand/nodata_fractional.tif`, Int16 with -9999.5): GDAL 3.12.2 fills an
  unwritten block with the value rounded (-10000, `GDALCopyWords`), but its
  mask band hides the value truncated toward zero, since
  `GDALNoDataMaskBand::IRasterIO` compares each cell against
  `static_cast<T>(m_dfNoDataValue)` (`gcore/gdalnodatamaskband.cpp`, lines
  440 to 476 for Byte, Int16, UInt16, UInt32 and Int32). Checked with GDAL
  3.12.2 in Docker: an Int16 row of -10000, -9999, 5 and 0 with -9999.5
  masks -9999 alone; a Byte band masks 254 for 254.6, 1 for 1.5 and 0 for
  .5. The crate masks both values, the rounded one as `_FillValue`, so the
  fill an unwritten block reads as is masked, and the truncated one as
  `missing_value`, so every cell GDAL masks is masked too. It lists that
  repair as `Action::TagRepaired` on tag 42113, naming both values
  (`tests/arrays.rs`,
  `a_no_data_written_as_its_type_cannot_hold_it_masks_its_cast_and_gdals`
  and `a_fractional_no_data_on_an_integer_band_masks_rounded_and_truncated`).

  Beside it, and matching GDAL: an 8-, 16- or 32-bit integer band whose
  `GDAL_NODATA` is outside the type's range (`-9999` or `300` on a `Byte`
  band, `-1` on a `UInt16` one) or NaN has no no-data value. GDAL 3.12.2
  fills an unwritten block with the value clamped to the type, but its mask
  band (`GDALNoDataMaskBand::IsNoDataInRange`) treats every cell as valid.
  The crate does the same: `Ifd::nodata` is `None` and the array has no
  `_FillValue`, so the 0s or 255s a clamp would give stay data
  (`tests/arrays.rs`, `a_no_data_outside_an_integer_bands_range_masks_nothing`).
  The fractional case above differs from this one on purpose: there the
  text names a value in the type's range, and GDAL masks one.

- `GDAL_METADATA`, where GDAL 3.12.2's reading is a defect
  (`tests/arrays.rs`, the unit tests in `src/gdal_metadata.rs`):
  - An escape that names no character, such as `&bogus;`: GDAL's
    `CPLUnescapeString` cuts the text short at it. The crate keeps it as
    written.
  - A `sample` past the range of a C `int`, such as `4294967296`: GDAL's
    `atoi` wraps it (to band 0 there). The crate reads it as past every
    band and skips the item.

  Checked against GDAL 3.12.2's `gdalinfo` on files built for the purpose
  (not committed): an end tag in another case, unquoted attribute values and
  text outside the root are read past with a warning, or none for the text,
  and the crate reads them the same and lists each as `TagRepaired`; a comma
  decimal mark (`0,25`) is 0.25; a comment beside an item's text leaves it
  no value; an item with `domain="IMAGE_STRUCTURE"` is skipped, and one with
  any other domain (`domain="FOO"`) is read like one with none.

- **A south-pole stereographic true at the equator.** PROJ's
  `+proj=stere +lat_0=-90 +lat_ts=0` is EPSG's polar stereographic variant B
  (method 9829) with the latitude of standard parallel 0, which EPSG 9829
  places on the south pole when the parallel is not north of the equator.
  PROJ 9.7.1 puts it on the north pole instead (`cs2cs` takes `0 0` to 90 N),
  and GDAL writes it with `ProjNatOriginLatGeoKey` 0, which names neither
  pole, then reads the file back on the north pole: the oracle for
  `stere_south_ts0` has its origin at 90 N. Fieldglass follows EPSG: the core
  projection places a south-pole stereographic true at the equator on the
  south pole (pinned by
  `a_south_pole_stereographic_true_at_the_equator_is_on_the_south_pole` in
  `fieldglass-core`'s `projection/crs.rs`), and the GeoTIFF reader refuses a
  file whose keys do not say which pole
  (`a_polar_stereographic_true_at_the_equator_names_no_pole_in_a_geotiff`).
- **A negative pixel height.** GeoTIFF 1.1 Annex B.6 reads a negative ScaleY
  in `ModelPixelScaleTag` as a raster whose rows run north. GDAL reads it as
  north-up unless `GTIFF_HONOUR_NEGATIVE_SCALEY` is set, "contrary to the
  GeoTIFF specification" in the warning GDAL prints when it reads one.
  Fieldglass follows the specification (`a_negative_pixel_height_runs_north_as_the_specification_says`
  in `tests/geokeys.rs`, on a file built key by key, since GDAL never writes
  one).

### The EPSG table

The reader's EPSG table, `src/epsg_table.rs`, is generated by
`tools/gen_epsg_table.py` from the EPSG Geodetic Parameter Dataset v12.029
as PROJ 9.7.1's `proj.db` holds it, in the same pinned GDAL image. It is
IOGP's data, used under the EPSG terms of use, which travel with the crate in
its `NOTICE`.

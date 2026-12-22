# fieldglass-geotiff

Reads the structure of TIFF, BigTIFF and GeoTIFF files in pure Rust. It is
part of [Fieldglass](https://github.com/openfieldglass/fieldglass).

It reads the header and every image file directory (IFD) of classic TIFF and
BigTIFF, in either byte order, and keeps every tag. For each IFD it reports the
image size, samples, bits and sample format, compression, predictor, planar
configuration, photometric interpretation, extra samples, and whether a color
map or JPEG tables are present. It records where every strip and tile is, which
IFDs are overviews and masks of which image, the GeoTIFF tags, and GDAL's
no-data and metadata tags as stored.

It does not decode pixels yet, and it does not turn the GeoTIFF tags into a
coordinate reference system. It fetches nothing itself: it reads through
`fieldglass-core`'s `ByteSource`, so the same code reads a buffer in memory or
a file fetched by range. Its only dependency is `fieldglass-core`.

The tests compare its reading of thirteen layouts of one real CHIRPS
precipitation crop against GDAL 3.12.2. See `tests/fixtures/NOTICE.md`.

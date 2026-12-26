# fieldglass-geotiff fuzzing

A [`cargo-fuzz`](https://github.com/rust-fuzz/cargo-fuzz) target for the TIFF
structure reader and the pixel decode. `Tiff::read` follows offsets the file
chooses: the first-IFD offset, each IFD's entry count and next-IFD offset, each
entry's value offset and count, and the strip and tile arrays. The target reads
arbitrary bytes and then walks everything the result exposes, and asserts
nothing panics, loops, or reports a block outside the file, and that each
problem's IFD is either one `ifds()` lists or the one unreadable IFD that ended
the chain, which `left_out` names (#2439). It then decodes
every block of each of the first 8 IFDs whose blocks hold at most 1 MiB
(the first 256 of them), and the whole image when it has at most 4 Mi
samples, and asserts each decoded block holds exactly the cells it says it
covers (#1977). Last it
presents what was read as arrays (#1980): `GeoTiffArrays::new`, each image's
no-data value, band metadata and placement, the unpacking rule for a whole
image and for one cell, a reversed and an empty band range, and the whole
image in physical units when it is as small as above and among the first
8. The region spans the `band` axis, which leaves out alpha samples, so
an alpha image reaches the alpha path.

This crate is intentionally **not** a member of the workspace, so the standard
stable-toolchain gates (`cargo fmt/clippy/test --workspace`) never try to build
the nightly-only libFuzzer target.

## Run

```sh
# from crates/fieldglass-geotiff/fuzz
cargo +nightly fuzz run parse --target x86_64-unknown-linux-gnu
```

The seed corpus under `corpus/parse/` is nineteen of the crate's GDAL fixtures
(see `../tests/fixtures/NOTICE.md`), one of each compression, predictor and
sample type among them: classic and BigTIFF, both byte orders, strips and
tiles, a COG, a file with a mask and overviews, planar and chunky multi-band
files, a sparse file, and the JPEG and palette imagery. One more seed,
`empty_bits_per_sample.tif`, is the input that found a panic in #1976. Three
are mask cases from `../tests/fixtures/masks/`: alpha on three bands, a
3-bit mask, and a mask stored with `FillOrder` 2. The four `timeout-*`
files are inputs this target found in CI that took over 10 s each (#2507),
kept as libFuzzer wrote them: images stating 47,361 to 65,535 samples with a
`GDAL_NODATA` text. `many_images_of_65535_samples.tif` is 256 IFDs of
1x1 images of 65,535 samples each, sharing one Deflate strip, which took
1.5 GB to open (#2519). `../tests/fuzz_seeds/` holds copies, which
`../tests/stated_counts.rs` and `../tests/band_memory.rs` read, so the
published crate carries them.

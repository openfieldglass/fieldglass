//! Pixel decode (#1977), checked against GDAL 3.12.2 sample by sample on
//! every data fixture in `tests/fixtures/` (`<name>.values.ref.json`, built
//! by `tools/build_geotiff_fixtures.py`; provenance in `NOTICE.md`), and
//! against hand-built files for what GDAL never writes: streams that decode
//! past their block or end short of it, and the refusals.
//!
//! The fixtures are embedded with `include_bytes!`, so the suite runs under
//! `wasm32-wasip1`, which can't open an absolute path.

mod common;

use std::borrow::Cow;
use std::ops::Range;

use common::{CLASSIC_LE, E, LONG, SHORT, Spec, build, e};
use fieldglass_core::array::ArrayError;
use fieldglass_core::testing::Recording;
use fieldglass_geotiff::{
    Block, ByteRange, ByteSource, FieldglassError, Ifd, SampleType, Samples, Tiff,
};
use serde_json::Value;

struct Fixture {
    name: &'static str,
    tif: &'static [u8],
    values: &'static str,
}

macro_rules! fixture {
    ($name:literal) => {
        Fixture {
            name: $name,
            tif: include_bytes!(concat!("fixtures/", $name, ".tif")),
            values: include_str!(concat!("fixtures/", $name, ".values.ref.json")),
        }
    };
}

/// Every fixture whose pixels this crate decodes: the whole matrix but the
/// imagery.
const DATA: &[Fixture] = &[
    fixture!("strips_le_f32"),
    fixture!("tiles_be_f32_deflate_pred3"),
    fixture!("bigtiff_le_tiles_f64_zstd_pred3"),
    fixture!("bigtiff_be_strips_i16_lzw_pred2"),
    fixture!("cog_f32_deflate_overviews"),
    fixture!("tiles_le_f32_mask_overviews"),
    fixture!("planar_tiles_u16_2band"),
    fixture!("chunky_strips_i32_2band"),
    fixture!("strips_le_i8_packbits"),
    fixture!("tiles_be_u32"),
    fixture!("strips_le_u8_deflate_pred2"),
    fixture!("tiles_be_u64_zstd_pred2"),
    fixture!("strips_be_i64_lzw_pred2"),
    fixture!("strips_le_f32_lzw_pred2"),
    fixture!("tiles_le_f32_sparse_nodata"),
    fixture!("chunky_tiles_f32_3band_lzw_pred3"),
    fixture!("planar_strips_be_f64_3band_deflate_pred3"),
    fixture!("chunky_tiles_be_i32_3band_deflate_pred2"),
    fixture!("cog_f32_zstd22"),
    // Added for the array source (#1980).
    fixture!("nodata_frac_f32"),
    fixture!("nodata_nan_f32"),
    fixture!("scaled_i16_3band"),
    // Added for masks (#1980): the samples as stored, alpha among them.
    fixture!("mask_internal_f32"),
    fixture!("mask_sparse_f32"),
    fixture!("alpha_u8_gray"),
    // Added for half precision (#2064), written by GDAL 3.12.3.
    fixture!("tiles_be_f16_deflate_pred3"),
    fixture!("strips_be_f16_lzw_pred2"),
    fixture!("tiles_le_f16_sparse_nodata"),
    fixture!("chunky_tiles_f16_3band_zstd_pred3"),
    fixture!("specials_le_f16_deflate_pred3"),
];

/// The imagery fixtures, refused by decision (#1975).
const IMAGERY: &[(&str, &[u8], &str)] = &[
    (
        "rgb_jpeg_ycbcr",
        include_bytes!("fixtures/rgb_jpeg_ycbcr.tif"),
        "YCbCr",
    ),
    (
        "rgba_u8_deflate",
        include_bytes!("fixtures/rgba_u8_deflate.tif"),
        "RGB",
    ),
    (
        "palette_u8",
        include_bytes!("fixtures/palette_u8.tif"),
        "palette",
    ),
];

/// Each sample as an integer: an integer as itself, a float as its IEEE 754
/// bits, which is how the oracle writes it, so the comparison is exact.
fn exact(samples: &Samples) -> Vec<i128> {
    match samples {
        Samples::U8(v) => v.iter().map(|&x| i128::from(x)).collect(),
        Samples::U16(v) => v.iter().map(|&x| i128::from(x)).collect(),
        Samples::U32(v) => v.iter().map(|&x| i128::from(x)).collect(),
        Samples::U64(v) => v.iter().map(|&x| i128::from(x)).collect(),
        Samples::I8(v) => v.iter().map(|&x| i128::from(x)).collect(),
        Samples::I16(v) => v.iter().map(|&x| i128::from(x)).collect(),
        Samples::I32(v) => v.iter().map(|&x| i128::from(x)).collect(),
        Samples::I64(v) => v.iter().map(|&x| i128::from(x)).collect(),
        Samples::F32(v) => v.iter().map(|&x| i128::from(x.to_bits())).collect(),
        Samples::F64(v) => v.iter().map(|&x| i128::from(x.to_bits())).collect(),
        Samples::F16(v) => v.iter().map(|&x| i128::from(half_bits(x))).collect(),
        other => panic!("unexpected samples {other:?}"),
    }
}

/// The 16 bits of the half a decoded `f32` sample must equal, worked out
/// here from the float's own fields rather than by the crate's conversion,
/// so the oracle's bits check the conversion and not themselves. Panics on a
/// float no half equals: a half widens exactly, so a sample that is not one
/// was decoded wrong.
fn half_bits(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let fraction = bits & 0x007f_ffff;
    let magnitude = if exponent == 0xff {
        // Infinity, or a NaN whose top ten fraction bits are the half's.
        assert_eq!(fraction & 0x1fff, 0, "{x}: a NaN payload no half holds");
        0x7c00 | (fraction >> 13) as u16
    } else if exponent == 0 {
        assert_eq!(fraction, 0, "{x}: a float subnormal is no half");
        0
    } else if exponent - 127 >= -14 {
        assert!(exponent - 127 <= 15, "{x}: past the largest half");
        assert_eq!(fraction & 0x1fff, 0, "{x}: more fraction than a half holds");
        (((exponent - 127 + 15) as u16) << 10) | (fraction >> 13) as u16
    } else {
        // A half subnormal: 1.fraction x 2^e, in units of 2^-24.
        let shift = -14 - (exponent - 127) + 13;
        assert!(shift < 24, "{x}: under the smallest half");
        let significand = fraction | 0x0080_0000;
        assert_eq!(
            significand & ((1 << shift) - 1),
            0,
            "{x}: no half subnormal"
        );
        (significand >> shift) as u16
    };
    sign | magnitude
}

fn oracle_number(v: &Value) -> i128 {
    v.as_i64()
        .map(i128::from)
        .or_else(|| v.as_u64().map(i128::from))
        .unwrap()
}

/// GDAL's (rasterio's) name for a sample type.
fn numpy_type(t: SampleType) -> &'static str {
    match t {
        SampleType::U8 => "uint8",
        SampleType::U16 => "uint16",
        SampleType::U32 => "uint32",
        SampleType::U64 => "uint64",
        SampleType::I8 => "int8",
        SampleType::I16 => "int16",
        SampleType::I32 => "int32",
        SampleType::I64 => "int64",
        SampleType::F32 => "float32",
        SampleType::F64 => "float64",
        SampleType::F16 => "float16",
        other => panic!("unexpected type {other:?}"),
    }
}

fn whole(ifd: &Ifd) -> [Range<u64>; 3] {
    [
        0..u64::from(ifd.samples_per_pixel()),
        0..ifd.height(),
        0..ifd.width(),
    ]
}

/// The image and each overview, in the oracle's order.
fn levels(tiff: &Tiff) -> Vec<&Ifd> {
    let image = &tiff.images()[0];
    std::iter::once(image.ifd())
        .chain(image.overviews().iter().map(|o| o.ifd()))
        .map(|i| &tiff.ifds()[i])
        .collect()
}

/// GDAL's samples for one level, band by band, row by row.
fn oracle(level: &Value) -> Vec<i128> {
    level["bands"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|band| band.as_array().unwrap().iter().map(oracle_number))
        .collect()
}

/// Whether this build decodes the IFD's compression.
fn decodable_here(ifd: &Ifd) -> bool {
    cfg!(feature = "codecs") || ifd.compression() == 1
}

#[test]
fn values_equal_gdals_on_every_data_fixture() {
    let mut compared = 0;
    for f in DATA {
        let tiff = Tiff::read(f.tif).unwrap();
        let oracle_levels: Value = serde_json::from_str(f.values).unwrap();
        let oracle_levels = oracle_levels["levels"].as_array().unwrap();
        let ours = levels(&tiff);
        assert_eq!(ours.len(), oracle_levels.len(), "{}: levels", f.name);
        for (n, (ifd, level)) in ours.into_iter().zip(oracle_levels).enumerate() {
            let what = format!("{} level {n}", f.name);
            assert_eq!(
                [level["size"][0].as_u64(), level["size"][1].as_u64()],
                [Some(ifd.width()), Some(ifd.height())],
                "{what}: size"
            );
            let result = ifd.read_region(f.tif, &whole(ifd));
            if !decodable_here(ifd) {
                let err = result.unwrap_err();
                assert!(
                    matches!(err.kind(), FieldglassError::UnsupportedSection(m) if m.contains("`codecs`")),
                    "{what}: {err}"
                );
                continue;
            }
            let samples = result.unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(
                numpy_type(samples.sample_type()),
                level["type"].as_str().unwrap(),
                "{what}: type"
            );
            let (got, want) = (exact(&samples), oracle(level));
            assert_eq!(got.len(), want.len(), "{what}: count");
            if let Some(i) = (0..got.len()).find(|&i| got[i] != want[i]) {
                panic!(
                    "{what}: sample {i} (band {}, row {}, column {}) is {:#x}, GDAL has {:#x}",
                    i as u64 / (ifd.width() * ifd.height()),
                    i as u64 / ifd.width() % ifd.height(),
                    i as u64 % ifd.width(),
                    got[i],
                    want[i]
                );
            }
            compared += 1;
        }
    }
    // 30 images and 4 overviews; uncompressed only without `codecs`.
    let expected = if cfg!(feature = "codecs") { 34 } else { 3 };
    assert_eq!(compared, expected);
}

/// The same image, block by block through `read_block`, placed where each
/// decoded block says it goes.
#[test]
fn each_block_read_alone_lands_where_the_whole_image_has_it() {
    for f in DATA {
        let tiff = Tiff::read(f.tif).unwrap();
        for ifd in levels(&tiff) {
            if !decodable_here(ifd) {
                continue;
            }
            let all = exact(&ifd.read_region(f.tif, &whole(ifd)).unwrap());
            let (h, w) = (ifd.height(), ifd.width());
            let mut placed = vec![None; all.len()];
            for index in 0..ifd.blocks().len() {
                let block = ifd.read_block(f.tif, index).unwrap();
                let values = exact(block.samples());
                let mut it = values.into_iter();
                for band in block.bands() {
                    for row in block.rows() {
                        for column in block.columns() {
                            let at = ((band * h + row) * w + column) as usize;
                            assert!(placed[at].is_none(), "{}: two blocks hold {at}", f.name);
                            placed[at] = it.next();
                        }
                    }
                }
                assert!(it.next().is_none(), "{}: block {index} has extra", f.name);
            }
            let placed: Vec<i128> = placed.into_iter().map(Option::unwrap).collect();
            assert_eq!(placed, all, "{}", f.name);
        }
    }
}

#[test]
fn the_matrix_holds_every_sample_type_compression_and_predictor() {
    let mut types = Vec::new();
    let mut codecs = Vec::new();
    let mut predictors = Vec::new();
    for f in DATA {
        let tiff = Tiff::read(f.tif).unwrap();
        let ifd = &tiff.ifds()[0];
        types.push(format!("{:?}", ifd.sample_type().unwrap()));
        codecs.push(ifd.compression());
        predictors.push((ifd.predictor(), ifd.planar_configuration()));
    }
    types.sort();
    types.dedup();
    codecs.sort_unstable();
    codecs.dedup();
    assert_eq!(
        types,
        [
            "F16", "F32", "F64", "I16", "I32", "I64", "I8", "U16", "U32", "U64", "U8"
        ]
    );
    assert_eq!(codecs, [1, 5, 8, 32773, 50000]);
    for case in [(1, 1), (2, 1), (3, 1), (2, 2), (3, 2)] {
        assert!(predictors.contains(&case), "no fixture with {case:?}");
    }
}

fn fixture(name: &str) -> &'static Fixture {
    DATA.iter().find(|f| f.name == name).unwrap()
}

#[test]
fn an_edge_tile_is_cut_to_the_image() {
    // 64 x 48 in 48 x 32 tiles: the right column of tiles is 16 wide, the
    // bottom row 16 tall.
    let f = fixture("tiles_be_f32_deflate_pred3");
    let tiff = Tiff::read(f.tif).unwrap();
    let ifd = &tiff.ifds()[0];
    if !decodable_here(ifd) {
        return;
    }
    let corner = ifd.read_block(f.tif, 3).unwrap();
    assert_eq!(
        (corner.bands(), corner.rows(), corner.columns()),
        (0..1, 32..48, 48..64)
    );
    assert_eq!(corner.samples().len(), 16 * 16);
}

#[test]
fn a_planar_block_holds_its_one_band() {
    let f = fixture("planar_strips_be_f64_3band_deflate_pred3");
    let tiff = Tiff::read(f.tif).unwrap();
    let ifd = &tiff.ifds()[0];
    if !decodable_here(ifd) {
        return;
    }
    // Strips of 11 rows, five a band: block 9 is band 1's last, 4 rows.
    let block = ifd.read_block(f.tif, 9).unwrap();
    assert_eq!(
        (block.bands(), block.rows(), block.columns()),
        (1..2, 44..48, 0..64)
    );
    assert_eq!(block.samples().len(), 4 * 64);
}

#[test]
fn an_unwritten_block_reads_as_gdals_no_data() {
    for (name, expected) in [
        ("tiles_le_f32_sparse_nodata", (-9999f32).to_bits()),
        ("tiles_be_u32", 0),
        // -9999 as a half: the nearest is -10000 (0xf0e2), as GDAL fills it.
        ("tiles_le_f16_sparse_nodata", 0xf0e2),
    ] {
        let f = fixture(name);
        let tiff = Tiff::read(f.tif).unwrap();
        let ifd = &tiff.ifds()[0];
        let sparse: Vec<usize> = (0..ifd.blocks().len())
            .filter(|&i| ifd.blocks().get(i) == Some(Block::Sparse))
            .collect();
        assert_eq!(sparse.len(), 1, "{name}");
        if !decodable_here(ifd) {
            continue;
        }
        let block = ifd.read_block(f.tif, sparse[0]).unwrap();
        let values = exact(block.samples());
        assert!(values.iter().all(|&v| v == i128::from(expected)), "{name}");
    }
}

#[test]
fn a_region_reads_only_its_blocks_in_one_batch() {
    let f = fixture("cog_f32_deflate_overviews");
    let tiff = Tiff::read(f.tif).unwrap();
    let ifd = &tiff.ifds()[0];
    if !decodable_here(ifd) {
        return;
    }
    let all = exact(&ifd.read_region(f.tif, &whole(ifd)).unwrap());
    // Rows 10..20 and columns 20..40 of 16 x 16 tiles: tile rows 0 and 1,
    // tile columns 1 and 2.
    let region = [0..1, 10..20, 20..40];
    let source = Recording::new(f.tif);
    let part = exact(&ifd.read_region(&source, &region).unwrap());
    let expected: Vec<i128> = (10..20)
        .flat_map(|r| (20..40).map(move |c| (r, c)))
        .map(|(r, c)| all[r * 64 + c])
        .collect();
    assert_eq!(part, expected);
    let batches = source.prefetches();
    assert_eq!(batches.len(), 1, "{batches:?}");
    let wanted: Vec<ByteRange> = [(0, 1), (0, 2), (1, 1), (1, 2)]
        .iter()
        .map(|&(r, c)| match ifd.blocks().at(0, r, c) {
            Some(Block::At(range)) => range,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(batches[0], wanted);
    assert_eq!(source.reads(), wanted);
}

#[test]
fn a_region_outside_the_image_or_of_the_wrong_rank_is_refused() {
    let f = fixture("strips_le_f32");
    let tiff = Tiff::read(f.tif).unwrap();
    let ifd = &tiff.ifds()[0];
    let err = ifd.read_region(f.tif, &[0..1, 0..49, 0..64]).unwrap_err();
    assert!(
        matches!(
            err.kind(),
            FieldglassError::Array(ArrayError::PointOutOfRange {
                axis: 1,
                index: 49,
                extent: 48
            })
        ),
        "{err:?}"
    );
    let err = ifd.read_region(f.tif, &[0..48, 0..64]).unwrap_err();
    assert!(
        matches!(
            err.kind(),
            FieldglassError::Array(ArrayError::WrongRank { .. })
        ),
        "{err:?}"
    );
    assert!(
        ifd.read_region(f.tif, &[0..1, 5..5, 0..64])
            .unwrap()
            .is_empty()
    );
    let err = ifd.read_block(f.tif, 5).unwrap_err();
    assert!(
        matches!(
            err.kind(),
            FieldglassError::Array(ArrayError::ChunkIndexOutOfRange { index: 5, .. })
        ),
        "{err:?}"
    );
    // Every error names the IFD.
    assert_eq!(err.location().unwrap().message_index, Some(0));
}

#[test]
fn imagery_is_refused_with_its_reason() {
    for &(name, tif, why) in IMAGERY {
        let tiff = Tiff::read(tif).unwrap();
        let ifd = &tiff.ifds()[0];
        let err = ifd.read_region(tif, &whole(ifd)).unwrap_err();
        let FieldglassError::UnsupportedSection(message) = err.kind() else {
            panic!("{name}: {err:?}")
        };
        assert!(
            message.contains("this is an image, not a data field"),
            "{message}"
        );
        assert!(message.contains(why), "{name}: {message}");
        assert_eq!(
            ifd.decode_refusal().map(|e| e.to_string()),
            Some(err.to_string())
        );
        assert!(ifd.read_block(tif, 0).is_err());
        assert!(ifd.decode_block(0, &[]).is_err());
    }
}

#[test]
fn a_one_bit_mask_is_refused() {
    let f = fixture("tiles_le_f32_mask_overviews");
    let tiff = Tiff::read(f.tif).unwrap();
    let mask = &tiff.ifds()[tiff.images()[0].mask().unwrap()];
    let err = mask.read_region(f.tif, &whole(mask)).unwrap_err();
    assert!(
        matches!(err.kind(), FieldglassError::UnsupportedSection(m) if m.contains("transparency mask")),
        "{err:?}"
    );
}

// --- Hand-built files: what GDAL never writes. ---

/// Lay out a strip image whose strips are `streams`, appended after the IFD.
/// `entries` must not hold the offsets or byte counts.
fn with_strips(spec: Spec, entries: &[E], streams: &[Vec<u8>]) -> Vec<u8> {
    let layout = |offsets: Vec<u64>| {
        let mut all = entries.to_vec();
        all.push(e(273, LONG, &offsets));
        all.push(e(
            279,
            LONG,
            &streams.iter().map(|s| s.len() as u64).collect::<Vec<_>>(),
        ));
        build(spec, &[all]).bytes
    };
    // The offsets are not known until the file is laid out; laying it out
    // again with them changes no length.
    let mut at = layout(vec![0; streams.len()]).len() as u64;
    let offsets = streams
        .iter()
        .map(|s| {
            let here = at;
            at += s.len() as u64;
            here
        })
        .collect();
    let mut bytes = layout(offsets);
    for s in streams {
        bytes.extend_from_slice(s);
    }
    bytes
}

/// A `width` x `height` 8-bit image in strips of `rows`, compressed with
/// `compression`.
fn strip_entries(width: u64, height: u64, rows: u64, compression: u64) -> Vec<E> {
    vec![
        e(256, LONG, &[width]),
        e(257, LONG, &[height]),
        e(258, SHORT, &[8]),
        e(259, SHORT, &[compression]),
        e(278, LONG, &[rows]),
    ]
}

/// What each codec this crate decodes makes of `data`, by its code.
#[cfg(feature = "codecs")]
fn encode(compression: u64, data: &[u8]) -> Vec<u8> {
    match compression {
        5 => weezl::encode::Encoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8)
            .encode(data)
            .unwrap(),
        8 => miniz_oxide::deflate::compress_to_vec_zlib(data, 6),
        32773 => packbits(data),
        50000 => {
            ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
        }
        other => panic!("no encoder for {other}"),
    }
}

/// PackBits, literal runs only, except a run of one repeated byte, which is
/// coded as repeats so a large block stays small.
#[cfg(feature = "codecs")]
fn packbits(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let run = rest.iter().take(128).take_while(|&&b| b == rest[0]).count();
        if run >= 2 {
            out.extend_from_slice(&[(1i16 - run as i16) as i8 as u8, rest[0]]);
            rest = &rest[run..];
        } else {
            let n = rest.len().min(128);
            out.push((n - 1) as u8);
            out.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
        }
    }
    out
}

#[cfg(feature = "codecs")]
const CODECS: [u64; 4] = [5, 8, 32773, 50000];

fn first_error(bytes: &[u8]) -> FieldglassError {
    let tiff = Tiff::read(bytes).unwrap();
    let ifd = &tiff.ifds()[0];
    ifd.read_region(bytes, &whole(ifd)).unwrap_err()
}

#[cfg(feature = "codecs")]
#[test]
fn a_stream_that_fills_its_block_exactly_decodes() {
    let data: Vec<u8> = (0..64).collect();
    for c in CODECS {
        let bytes = with_strips(CLASSIC_LE, &strip_entries(16, 4, 4, c), &[encode(c, &data)]);
        let tiff = Tiff::read(&bytes[..]).unwrap();
        let ifd = &tiff.ifds()[0];
        let samples = ifd.read_region(&bytes[..], &whole(ifd)).unwrap();
        assert_eq!(samples, Samples::U8(data.clone()), "compression {c}");
    }
}

/// A stream that decodes past its block is refused, at one byte past or at
/// a megabyte past (a bomb), and the decoder never writes past the block.
#[cfg(feature = "codecs")]
#[test]
fn a_stream_that_decodes_past_its_block_is_refused() {
    for c in CODECS {
        for len in [65, 1 << 20] {
            let stream = encode(c, &vec![7; len]);
            let bytes = with_strips(CLASSIC_LE, &strip_entries(16, 4, 4, c), &[stream]);
            let err = first_error(&bytes);
            assert!(
                matches!(err.kind(), FieldglassError::Parse(m)
                    if m.contains("block 0") && m.contains("decodes past the 64 bytes")),
                "compression {c}, {len} bytes: {err}"
            );
        }
    }
}

#[cfg(feature = "codecs")]
#[test]
fn a_stream_that_ends_short_of_its_block_is_refused() {
    for c in CODECS {
        // Complete but short: 63 of the 64 bytes.
        let bytes = with_strips(
            CLASSIC_LE,
            &strip_entries(16, 4, 4, c),
            &[encode(c, &[7; 63])],
        );
        let err = first_error(&bytes);
        assert!(
            matches!(err.kind(), FieldglassError::Parse(m) if m.contains("short of the 64")),
            "compression {c}: {err}"
        );
        // Truncated: the stream cut in half.
        let data: Vec<u8> = (0..64u32).map(|i| (i * 37 % 251) as u8).collect();
        let mut stream = encode(c, &data);
        stream.truncate(stream.len() / 2);
        let bytes = with_strips(CLASSIC_LE, &strip_entries(16, 4, 4, c), &[stream]);
        let err = first_error(&bytes);
        assert!(
            matches!(err.kind(), FieldglassError::Parse(_)),
            "compression {c}: {err}"
        );
    }
}

/// The last strip holds only the image's rows that are left, and may be
/// stored padded to a whole strip, but no more.
#[cfg(feature = "codecs")]
#[test]
fn the_last_strip_may_hold_a_whole_strip_and_no_more() {
    let entries = strip_entries(16, 5, 4, 8);
    let full = encode(8, &[1; 64]);
    for (last, ok) in [(16, true), (64, true), (65, false), (15, false)] {
        let bytes = with_strips(
            CLASSIC_LE,
            &entries,
            &[full.clone(), encode(8, &vec![2; last])],
        );
        let tiff = Tiff::read(&bytes[..]).unwrap();
        let ifd = &tiff.ifds()[0];
        let result = ifd.read_region(&bytes[..], &whole(ifd));
        if ok {
            let mut want = vec![1; 64];
            want.extend([2; 16]);
            assert_eq!(result.unwrap(), Samples::U8(want), "{last}");
        } else {
            assert!(result.is_err(), "{last}");
        }
    }
}

#[test]
fn an_uncompressed_block_short_of_its_rows_is_refused_and_a_long_one_cut() {
    let entries = strip_entries(16, 5, 4, 1);
    let bytes = with_strips(CLASSIC_LE, &entries, &[vec![1; 63], vec![2; 16]]);
    let err = first_error(&bytes);
    assert!(
        matches!(err.kind(), FieldglassError::Parse(m) if m.contains("block 0 is 63 bytes, short of the 64")),
        "{err}"
    );
    let bytes = with_strips(CLASSIC_LE, &entries, &[vec![1; 64], vec![2; 100]]);
    let tiff = Tiff::read(&bytes[..]).unwrap();
    let ifd = &tiff.ifds()[0];
    let source = Recording::new(&bytes[..]);
    let samples = ifd.read_region(&source, &whole(ifd)).unwrap();
    let mut want = vec![1; 64];
    want.extend([2; 16]);
    assert_eq!(samples, Samples::U8(want));
    // Only the 16 bytes of the last strip's one row are read.
    assert_eq!(source.reads()[1].len, 16);
    // `decode_block` takes the bytes the caller holds, and ignores extra.
    assert_eq!(
        ifd.decode_block(1, &[2; 100]).unwrap().into_samples(),
        Samples::U8(vec![2; 16])
    );
    assert!(ifd.decode_block(1, &[2; 15]).is_err());
}

/// A source that says it is a terabyte and holds the file at its start.
struct Huge<'a>(&'a [u8]);

impl ByteSource for Huge<'_> {
    fn size(&self) -> u64 {
        1 << 40
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        assert!(range.len < 1 << 20, "read {range:?}");
        let start = range.start as usize;
        let mut out = self.0.get(start..).unwrap_or_default().to_vec();
        out.resize(range.len as usize, 0);
        Ok(Cow::Owned(out))
    }
}

/// Without `codecs` the IFD is refused before its blocks are looked at.
#[cfg(feature = "codecs")]
#[test]
fn a_compressed_block_stored_past_what_it_could_hold_is_refused_unread() {
    let mut entries = strip_entries(16, 4, 4, 8);
    entries.push(e(273, LONG, &[1 << 30]));
    // One byte past twice the 256 MiB a block may decode to.
    entries.push(e(279, LONG, &[2 * (256 << 20) + 1]));
    let bytes = build(CLASSIC_LE, &[entries]).bytes;
    let source = Huge(&bytes);
    let tiff = Tiff::read(&source).unwrap();
    let ifd = &tiff.ifds()[0];
    let err = ifd.read_region(&source, &whole(ifd)).unwrap_err();
    assert!(
        matches!(
            err.kind(),
            FieldglassError::Array(ArrayError::StoredChunkTooLarge { .. })
        ),
        "{err:?}"
    );
    // A 4 x 4 image cannot need 512 MiB, so the byte count is as likely
    // damaged as large, and the refusal does not call the file fine (#2508).
    assert_eq!(
        err.kind().to_string(),
        "this variable is stored in chunks of 512.0 MiB each, and a chunk is read \
         whole: more than the 256.0 MiB one chunk may decode to. The file may be \
         fine, or it may be damaged."
    );
}

/// A one-strip image of `width` x `height` samples of `bits`-bit `format`,
/// on a source that says it is a terabyte.
fn one_big_strip(width: u64, height: u64, bits: u64, format: u64) -> Vec<u8> {
    let entries = vec![
        e(256, LONG, &[width]),
        e(257, LONG, &[height]),
        e(258, SHORT, &[bits]),
        e(339, SHORT, &[format]),
        e(259, SHORT, &[1]),
        e(273, LONG, &[8]),
        e(279, LONG, &[1]),
    ];
    build(CLASSIC_LE, &[entries]).bytes
}

/// A block is decoded whole, so one past the limits is refused before
/// anything is read: more than 256 MiB (which binds for wide
/// samples), or more samples than one field holds (for narrow ones).
#[test]
fn a_block_larger_than_the_limits_is_refused_before_it_is_read() {
    // 8,192 x 4,097 doubles: 268,500,992 bytes, just over 256 MiB, in
    // 33,562,624 samples.
    let bytes = one_big_strip(8_192, 4_097, 64, 3);
    let tiff = Tiff::read(&Huge(&bytes)).unwrap();
    let err = tiff.ifds()[0].decode_refusal().unwrap();
    assert!(
        matches!(
            err.kind(),
            FieldglassError::Array(ArrayError::ChunkTooLarge {
                bytes: 268_500_992,
                ..
            })
        ),
        "{err:?}"
    );
    // The strip's size follows from the dimensions the IFD states, and the
    // file stores one byte of it, so the refusal does not call the file fine
    // (#2508).
    assert!(
        err.kind()
            .to_string()
            .ends_with("one chunk may decode to. The file may be fine, or it may be damaged."),
        "{err}"
    );
    // One row fewer fits.
    let bytes = one_big_strip(8_192, 4_096, 64, 3);
    assert!(
        Tiff::read(&Huge(&bytes)).unwrap().ifds()[0]
            .decode_refusal()
            .is_none()
    );
    // Past the 64 Mi samples one field holds, which is checked first, so
    // samples of four bytes or fewer never reach the byte limit:
    // 65,536 x 1,025 bytes, and 8,192 x 8,193 floats (268,468,224 bytes).
    // The refusal names the block's count, not a region's (#2813).
    for (bytes, samples) in [
        (one_big_strip(65_536, 1_025, 8, 1), 67_174_400u64),
        (one_big_strip(8_192, 8_193, 32, 3), 67_117_056),
    ] {
        let err = Tiff::read(&Huge(&bytes)).unwrap().ifds()[0]
            .decode_refusal()
            .unwrap();
        assert!(
            matches!(
                err.kind(),
                FieldglassError::Array(ArrayError::ChunkFieldTooLarge { elements, .. })
                    if *elements == samples
            ),
            "{err:?}"
        );
        assert!(
            err.kind().to_string().starts_with(&format!(
                "a chunk of {samples} values is decoded whole, more than the 67108864 \
                 one field may hold."
            )),
            "{err}"
        );
    }
    // A 1 x 1 image in one 16,384 x 16,384 tile: the tile, not the image,
    // is what is decoded, so it is the tile that is refused.
    let tile = vec![
        e(256, LONG, &[1]),
        e(257, LONG, &[1]),
        e(258, SHORT, &[8]),
        e(259, SHORT, &[8]),
        e(322, LONG, &[16_384]),
        e(323, LONG, &[16_384]),
        e(324, LONG, &[8]),
        e(325, LONG, &[1]),
    ];
    let bytes = build(CLASSIC_LE, &[tile]).bytes;
    let tiff = Tiff::read(&bytes[..]).unwrap();
    let err = tiff.ifds()[0].decode_refusal().unwrap();
    assert!(
        matches!(
            err.kind(),
            FieldglassError::Array(ArrayError::ChunkFieldTooLarge { .. })
        ),
        "{err:?}"
    );
}

#[test]
fn a_predictor_tiff_does_not_define_or_misapplies_is_refused() {
    // Deflate: a codec libtiff runs the predictor for. On uncompressed and
    // PackBits blocks the tag is ignored (`a_predictor_on_blocks_libtiff_
    // runs_none_over_is_ignored_as_gdal_ignores_it`).
    let mut ints = strip_entries(4, 1, 1, 8);
    ints.push(e(317, SHORT, &[3]));
    let bytes = with_strips(CLASSIC_LE, &ints, &[vec![0; 4]]);
    let err = first_error(&bytes);
    assert!(
        matches!(err.kind(), FieldglassError::Parse(m)
            if m.contains("floating-point predictor (3) is for floating-point samples, \
                           not 8-bit unsigned integer ones")),
        "{err}"
    );
    let mut signed = strip_entries(4, 1, 1, 8);
    signed[2] = e(258, SHORT, &[16]);
    signed.push(e(339, SHORT, &[2]));
    signed.push(e(317, SHORT, &[3]));
    let bytes = with_strips(CLASSIC_LE, &signed, &[vec![0; 8]]);
    let err = first_error(&bytes);
    assert!(
        matches!(err.kind(), FieldglassError::Parse(m)
            if m.contains("for floating-point samples, not 16-bit signed integer ones")),
        "{err}"
    );
    let mut unknown = strip_entries(4, 1, 1, 8);
    unknown.push(e(317, SHORT, &[4]));
    let bytes = with_strips(CLASSIC_LE, &unknown, &[vec![0; 4]]);
    let err = first_error(&bytes);
    assert!(
        matches!(err.kind(), FieldglassError::Parse(m) if m.contains("predictor 4")),
        "{err}"
    );
}

/// `SampleFormat` (339): TIFF 6.0 defines 1 to 4 and libtiff adds 5 and 6,
/// complex integer and complex floating point. A format in that list this
/// crate does not decode is a valid file it leaves alone; any other is
/// damage (#1061).
#[test]
fn a_sample_format_tiff_does_not_define_is_damage() {
    let read = |format: u64| {
        let mut entries = strip_entries(4, 1, 1, 1);
        entries.push(e(339, SHORT, &[format]));
        first_error(&with_strips(CLASSIC_LE, &entries, &[vec![0; 4]]))
    };
    for format in [4, 5, 6] {
        let err = read(format);
        assert!(
            matches!(err.kind(), FieldglassError::UnsupportedSection(_)),
            "format {format}: {err}"
        );
    }
    for format in [0, 7, 65535] {
        let err = read(format);
        assert!(
            matches!(err.kind(), FieldglassError::Parse(m)
                if m.contains(&format!("sample format {format}"))),
            "format {format}: {err}"
        );
    }
}

/// A palette image is valid imagery this crate leaves alone, but with a
/// sample format TIFF does not define the IFD is damaged, and the damage is
/// what is reported (#1061).
#[test]
fn a_bad_sample_format_wins_over_an_imagery_refusal() {
    let read = |format: u64| {
        let mut entries = strip_entries(4, 1, 1, 1);
        entries.push(e(262, SHORT, &[3]));
        entries.push(e(339, SHORT, &[format]));
        first_error(&with_strips(CLASSIC_LE, &entries, &[vec![0; 4]]))
    };
    let err = read(1);
    assert!(
        matches!(err.kind(), FieldglassError::UnsupportedSection(_)),
        "{err}"
    );
    let err = read(7);
    assert!(
        matches!(err.kind(), FieldglassError::Parse(m) if m.contains("sample format 7")),
        "{err}"
    );
}

/// A hand-built file (`tests/fixtures/hand/`) and GDAL's samples for each of
/// its IFDs.
struct Hand {
    tif: &'static [u8],
    values: &'static str,
}

macro_rules! hand {
    ($name:literal) => {
        Hand {
            tif: include_bytes!(concat!("fixtures/hand/", $name, ".tif")),
            values: include_str!(concat!("fixtures/hand/", $name, ".values.ref.json")),
        }
    };
}

/// Every IFD of a hand-built file decodes to GDAL's samples.
fn equals_gdal_per_ifd(hand: &Hand) -> Tiff {
    let tiff = Tiff::read(hand.tif).unwrap();
    let reference: Value = serde_json::from_str(hand.values).unwrap();
    let ifds = reference["ifds"].as_array().unwrap();
    assert_eq!(tiff.ifds().len(), ifds.len());
    for (i, (ifd, gdal)) in tiff.ifds().iter().zip(ifds).enumerate() {
        if !decodable_here(ifd) {
            continue;
        }
        assert_eq!(
            gdal["type"],
            numpy_type(ifd.sample_type().unwrap()),
            "IFD {i}"
        );
        let samples = ifd.read_region(hand.tif, &whole(ifd)).unwrap();
        assert_eq!(exact(&samples), oracle(gdal), "IFD {i}");
    }
    tiff
}

/// libtiff runs a predictor only inside the codecs that take one, never over
/// uncompressed or PackBits blocks, so GDAL reads those samples as stored,
/// whatever `Predictor` says: horizontal differencing on doubles and on two
/// bands, the floating-point predictor on integers, differencing under
/// PackBits. The tag is ignored, and said so.
#[test]
fn a_predictor_on_blocks_libtiff_runs_none_over_is_ignored_as_gdal_ignores_it() {
    let tiff = equals_gdal_per_ifd(&hand!("predictor_ignored"));
    for (i, ifd) in tiff.ifds().iter().enumerate() {
        assert_eq!(ifd.predictor(), 1, "IFD {i}");
        // Without `codecs` a PackBits IFD is refused as compressed.
        if cfg!(feature = "codecs") || ifd.compression() == 1 {
            assert!(ifd.decode_refusal().is_none(), "IFD {i}");
        }
        assert!(
            tiff.problems().iter().any(|p| p.ifd() == Some(i)
                && p.tag() == Some(317)
                && p.action() == fieldglass_geotiff::Action::TagIgnored),
            "IFD {i}: {:?}",
            tiff.problems()
        );
    }
}

/// `FillOrder` 2: libtiff reverses the bits of each stored byte before it
/// decompresses, whatever the sample size, so GDAL reads each IFD as it was
/// written before the reversal: Byte uncompressed, UInt16 deflated, Byte
/// under PackBits. A `FillOrder` TIFF does not define (7) is ignored, as
/// libtiff ignores it, and said so.
#[test]
fn bytes_stored_least_significant_bit_first_read_as_gdal_reads_them() {
    let tiff = equals_gdal_per_ifd(&hand!("fill_order"));
    let ignored: Vec<usize> = tiff
        .problems()
        .iter()
        .filter(|p| p.tag() == Some(266))
        .map(|p| {
            assert_eq!(p.action(), fieldglass_geotiff::Action::TagIgnored);
            p.ifd().expect("an ignored tag is in a listed IFD")
        })
        .collect();
    assert_eq!(ignored, [3]);
}

/// An unwritten block reads as GDAL fills it: its no-data text cast to the
/// sample type, rounded half away from zero and clamped for integers, NaN
/// to 0, 64-bit integers parsed as integers (`strtoll`/`strtoull`), and a
/// float out of `f32`'s range to infinity, as GDAL gives it.
#[test]
fn every_no_data_cast_equals_gdals() {
    equals_gdal_per_ifd(&hand!("nodata_casts"));
}

/// A color map or JPEG makes an image imagery whatever its photometric
/// interpretation says, here none.
#[test]
fn a_color_map_or_jpeg_is_imagery_without_its_photometric() {
    let mut mapped = strip_entries(4, 1, 1, 1);
    mapped.push(e(320, SHORT, &[0; 768]));
    let jpeg = strip_entries(4, 1, 1, 7);
    for (entries, why) in [(mapped, "color map"), (jpeg, "JPEG-compressed")] {
        let bytes = with_strips(CLASSIC_LE, &entries, &[vec![0; 4]]);
        let err = first_error(&bytes);
        assert!(
            matches!(err.kind(), FieldglassError::UnsupportedSection(m)
                if m.contains("not a data field") && m.contains(why)),
            "{why}: {err}"
        );
    }
}

#[test]
fn a_compression_this_crate_does_not_decode_is_named() {
    for (code, name) in [
        (34887, "LERC"),
        (34925, "LZMA"),
        (12345, "not one this crate knows"),
    ] {
        let bytes = with_strips(CLASSIC_LE, &strip_entries(4, 1, 1, code), &[vec![0; 4]]);
        let err = first_error(&bytes);
        assert!(
            matches!(err.kind(), FieldglassError::UnsupportedSection(m) if m.contains(name)),
            "{code}: {err}"
        );
    }
}

#[cfg(feature = "codecs")]
#[test]
fn old_style_lzw_is_refused_by_name() {
    let bytes = with_strips(CLASSIC_LE, &strip_entries(4, 1, 1, 5), &[vec![0, 1, 2, 3]]);
    let err = first_error(&bytes);
    assert!(
        matches!(err.kind(), FieldglassError::UnsupportedSection(m) if m.contains("before version 5.0")),
        "{err}"
    );
}

#[cfg(not(feature = "codecs"))]
#[test]
fn without_codecs_a_compressed_block_names_the_feature() {
    let bytes = with_strips(CLASSIC_LE, &strip_entries(4, 1, 1, 8), &[vec![0; 4]]);
    let err = first_error(&bytes);
    assert!(
        matches!(err.kind(), FieldglassError::UnsupportedSection(m) if m.contains("`codecs`")),
        "{err}"
    );
}

/// GDAL's no-data for an unwritten block, cast to each type: through a
/// double for all but the 64-bit integers, which read the text as integers.
#[test]
fn an_unwritten_blocks_no_data_is_cast_as_gdal_casts_it() {
    let cases: &[(u64, u64, &str, Samples)] = &[
        (8, 1, "-9999", Samples::U8(vec![0])),
        (8, 1, "300.5", Samples::U8(vec![255])),
        (8, 2, "-1.5", Samples::I8(vec![-2])),
        (16, 1, "2.5", Samples::U16(vec![3])),
        (32, 2, "1e3junk", Samples::I32(vec![1000])),
        (32, 2, "junk", Samples::I32(vec![0])),
        (32, 3, " nan", Samples::F32(vec![f32::NAN])),
        (
            64,
            2,
            "-9223372036854775807",
            Samples::I64(vec![-9_223_372_036_854_775_807]),
        ),
        (64, 2, "99999999999999999999", Samples::I64(vec![i64::MAX])),
        (64, 1, "18446744073709551615", Samples::U64(vec![u64::MAX])),
        (64, 3, "-9999", Samples::F64(vec![-9999.0])),
        // Rounded to the nearest half, ties to even, as IEEE 754 rounds.
        (16, 3, "-9999", Samples::F16(vec![-10000.0])),
        (16, 3, "0.1", Samples::F16(vec![0.099_975_586])),
        (16, 3, "3e-8", Samples::F16(vec![5.960_464_5e-8])),
        (16, 3, "1e-8", Samples::F16(vec![0.0])),
        (16, 3, "-99999", Samples::F16(vec![f32::NEG_INFINITY])),
        (16, 3, "65519", Samples::F16(vec![65504.0])),
    ];
    for (bits, format, text, want) in cases {
        let mut entries = vec![
            e(256, LONG, &[1]),
            e(257, LONG, &[1]),
            e(258, SHORT, &[*bits]),
            e(339, SHORT, &[*format]),
            // An unwritten strip: offset 0.
            e(273, LONG, &[0]),
            e(279, LONG, &[0]),
        ];
        entries.push(common::text(42113, text));
        let bytes = build(CLASSIC_LE, &[entries]).bytes;
        let tiff = Tiff::read(&bytes[..]).unwrap();
        let got = tiff.ifds()[0]
            .read_block(&bytes[..], 0)
            .unwrap()
            .into_samples();
        match (&got, want) {
            (Samples::F32(g), Samples::F32(w)) if w[0].is_nan() => assert!(g[0].is_nan()),
            _ => assert_eq!(&got, want, "{bits} bits, format {format}, {text:?}"),
        }
    }
}

/// `PhotometricInterpretation`: a value no TIFF specification or registered
/// extension defines is damage, refused as `Parse` before any imagery
/// refusal (#1061, #1980). One that is defined is imagery this crate leaves
/// alone, as before.
#[test]
fn a_photometric_interpretation_nothing_defines_is_damage() {
    let read = |photometric: u64| {
        let mut entries = strip_entries(4, 1, 1, 1);
        entries.push(e(262, SHORT, &[photometric]));
        let bytes = with_strips(CLASSIC_LE, &entries, &[vec![0; 4]]);
        let tiff = Tiff::read(&bytes).unwrap();
        let refusal = tiff.ifds()[0].decode_refusal();
        let err = tiff.ifds()[0].read_region(&bytes[..], &whole(&tiff.ifds()[0]));
        (refusal, err.err())
    };
    for p in [7, 11, 999, 32_767, 65_535] {
        let (refusal, err) = read(p);
        let err = err.expect("refused");
        assert!(
            matches!(err.kind(), FieldglassError::Parse(m)
                if m.contains(&format!("photometric interpretation {p} is none"))),
            "{p}: {err}"
        );
        assert_eq!(refusal.map(|r| r.to_string()), Some(err.to_string()));
    }
    for p in [
        2, 3, 5, 6, 8, 9, 10, 32_803, 32_844, 32_845, 34_892, 51_177, 52_527,
    ] {
        let err = read(p).1.expect("refused");
        assert!(
            matches!(err.kind(), FieldglassError::UnsupportedSection(m) if m.contains("not a data field")),
            "{p}: {err}"
        );
    }
    // Black- and white-is-zero decode.
    for p in [0, 1] {
        assert!(read(p).0.is_none(), "{p}");
    }
}

/// A compressed IFD in a build without `codecs` is refused before anything
/// is read, so `decode_refusal` says so; with the feature it decodes
/// (#1980).
#[test]
fn whether_a_compressed_ifd_decodes_is_known_before_reading() {
    for code in [5, 8, 32_946, 32_773, 50_000] {
        let bytes = with_strips(CLASSIC_LE, &strip_entries(4, 1, 1, code), &[vec![0; 4]]);
        let tiff = Tiff::read(&bytes).unwrap();
        let refusal = tiff.ifds()[0].decode_refusal();
        if cfg!(feature = "codecs") {
            assert!(refusal.is_none(), "{code}: {refusal:?}");
        } else {
            assert!(
                matches!(refusal.as_ref().map(FieldglassError::kind),
                    Some(FieldglassError::UnsupportedSection(m)) if m.contains("`codecs`")),
                "{code}: {refusal:?}"
            );
        }
    }
    let bytes = with_strips(CLASSIC_LE, &strip_entries(4, 1, 1, 1), &[vec![0; 4]]);
    assert!(
        Tiff::read(&bytes).unwrap().ifds()[0]
            .decode_refusal()
            .is_none()
    );
}

/// libtiff runs a predictor inside its LZW, Deflate, PixarLog, LZMA and
/// ZSTD codecs and no other (#1980): under any other compression the tag
/// reads as 1 and is listed as ignored.
#[test]
fn the_predictor_is_kept_only_where_libtiff_runs_one() {
    let read = |compression: u64| {
        let mut entries = strip_entries(4, 1, 1, compression);
        entries.push(e(317, SHORT, &[2]));
        let bytes = with_strips(CLASSIC_LE, &entries, &[vec![0; 4]]);
        Tiff::read(&bytes).unwrap()
    };
    let ignored = |tiff: &Tiff| {
        tiff.problems()
            .iter()
            .any(|p| p.tag() == Some(317) && p.action() == fieldglass_geotiff::Action::TagIgnored)
    };
    for code in [5, 8, 32_909, 32_946, 34_925, 50_000] {
        let tiff = read(code);
        assert_eq!(tiff.ifds()[0].predictor(), 2, "{code}");
        assert!(!ignored(&tiff), "{code}");
    }
    for code in [1, 2, 7, 32_773, 34_887, 50_001, 12_345] {
        let tiff = read(code);
        assert_eq!(tiff.ifds()[0].predictor(), 1, "{code}");
        assert!(ignored(&tiff), "{code}: {:?}", tiff.problems());
    }
}

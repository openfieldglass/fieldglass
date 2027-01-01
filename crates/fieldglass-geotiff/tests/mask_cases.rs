//! Small mask cases through the array source (#1980): mask samples of any
//! depth to 8 bits, `FillOrder` 2, a mask this crate can't decode, several
//! alpha samples, a mask with a sample each behind alpha samples, and the two
//! places the reader departs from GDAL's mask band on purpose.
//!
//! The oracle for each file in `tests/fixtures/masks/` is GDAL 3.12.2
//! (`<name>.mask.ref.json`): per band, its color interpretation, the mask
//! flags, every value of `GetMaskBand()` and of the band, and
//! `ComputeStatistics(False)`. Built by `tools/build_geotiff_fixtures.py
//! --mask-cases`; provenance in `tests/fixtures/NOTICE.md`. Embedded with
//! `include_bytes!`, so the suite runs under `wasm32-wasip1`.

mod common;

use common::{CLASSIC_LE, LONG, SHORT, build, data, e};
use fieldglass_core::array::{ArraySource, LeftOutCause};
use fieldglass_geotiff::{BAND_DATA, FieldglassError, GeoTiffArrays};
use serde_json::Value;

struct Case {
    tif: &'static [u8],
    oracle: &'static str,
}

macro_rules! case {
    ($name:literal) => {
        Case {
            tif: include_bytes!(concat!("fixtures/masks/", $name, ".tif")),
            oracle: include_str!(concat!("fixtures/masks/", $name, ".mask.ref.json")),
        }
    };
}

/// GDAL's report on band `band` (from 0, in GDAL's band order).
fn gdal(case: &Case, band: usize) -> Value {
    let oracle: Value = serde_json::from_str(case.oracle).unwrap();
    oracle["bands"][band].clone()
}

fn numbers(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}

fn open(case: &Case) -> GeoTiffArrays<Vec<u8>> {
    GeoTiffArrays::open(case.tif.to_vec()).expect("opens")
}

/// The whole of band 0 of a one-band file in physical units, which must be
/// GDAL's value where its mask band is not 0, and masked where it is.
#[cfg_attr(not(feature = "codecs"), allow(dead_code))]
fn equals_gdals_mask(case: &Case) {
    let arrays = open(case);
    let ifd = arrays.ifd(BAND_DATA).unwrap();
    let (height, width) = (ifd.height(), ifd.width());
    let ours = arrays
        .read_region_physical(BAND_DATA, &[0..1, 0..height, 0..width])
        .unwrap();
    let band = gdal(case, 0);
    assert_eq!(band["flags"], 2, "GDAL reads the internal mask");
    let expected: Vec<Option<f64>> = numbers(&band["mask"])
        .into_iter()
        .zip(numbers(&band["values"]))
        .map(|(mask, value)| (mask != 0.0).then_some(value))
        .collect();
    assert_eq!(ours, expected);
}

/// A mask of 3-bit samples: in each 3-byte row the third and sixth samples
/// run from one byte into the next. GDAL reads the samples as Byte (0 to
/// 7), and a cell is valid where its sample is not 0.
#[test]
fn a_three_bit_mask_reads_samples_that_run_across_bytes() {
    let case = case!("mask_bits3");
    let arrays = open(&case);
    assert!(arrays.undecodable().is_empty());
    let ours = arrays
        .read_region_physical(BAND_DATA, &[0..1, 0..2, 0..8])
        .unwrap();
    let band = gdal(&case, 0);
    let mask = numbers(&band["mask"]);
    // The straddling samples of the second row are 0 in their first byte
    // (001 and 011 at bits 6 and 15), so only their next byte makes them
    // valid.
    assert_eq!((mask[2], mask[5], mask[10], mask[13]), (0.0, 0.0, 1.0, 3.0));
    let expected: Vec<Option<f64>> = mask
        .iter()
        .zip(numbers(&band["values"]))
        .map(|(&m, v)| (m != 0.0).then_some(v))
        .collect();
    assert_eq!(ours, expected);
    // A region that starts inside a byte, on a straddling sample.
    let part = arrays
        .read_region_physical(BAND_DATA, &[0..1, 1..2, 2..6])
        .unwrap();
    assert_eq!(part, expected[10..14]);
}

/// A one-bit mask stored with `FillOrder` 2 and deflated: each stored byte
/// is bit-reversed before it is inflated, as libtiff reverses it.
#[cfg(feature = "codecs")]
#[test]
fn a_mask_stored_least_significant_bit_first_reads_as_gdal_reads_it() {
    equals_gdals_mask(&case!("mask_fill_order"));
}

/// Without `codecs`, the same file's image is uncompressed but its mask is
/// not, so every physical read would refuse: the image is listed as
/// undecodable, with the mask's refusal.
#[cfg(not(feature = "codecs"))]
#[test]
fn a_mask_this_build_cant_decompress_lists_its_image_as_undecodable() {
    let arrays = open(&case!("mask_fill_order"));
    let listed = arrays.undecodable();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].name, BAND_DATA);
    assert!(
        listed[0].reason.contains("`codecs` feature"),
        "{}",
        listed[0].reason
    );
    let err = arrays
        .read_region_physical(BAND_DATA, &[0..1, 0..1, 0..8])
        .unwrap_err();
    assert_eq!(err.to_string(), listed[0].reason);
}

/// A CCITT Group 4 mask, which GDAL reads (every cell masked) and this
/// crate does not decode: the image is listed as undecodable with the
/// mask's refusal, which every physical read gives, rather than offered
/// and then refused, and the mask's compression is named as a codec this
/// build does not decode (#1136). Its raw samples still read.
#[test]
fn a_mask_in_a_compression_not_decoded_lists_its_image_as_undecodable() {
    let case = case!("mask_g4");
    assert_eq!(gdal(&case, 0)["flags"], 2, "GDAL reads the mask");
    let arrays = open(&case);
    let listed = arrays.undecodable();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].name, BAND_DATA);
    assert_eq!(
        listed[0].cause,
        LeftOutCause::unsupported_codec("CCITT Group 4")
    );
    assert!(
        listed[0].reason.contains("compression 4 (CCITT Group 4)"),
        "{}",
        listed[0].reason
    );
    let region = [0..1, 0..1, 0..4];
    let err = arrays.read_region_physical(BAND_DATA, &region).unwrap_err();
    assert!(matches!(err.kind(), FieldglassError::UnsupportedSection(_)));
    assert_eq!(err.to_string(), listed[0].reason);
    let raw = arrays.read_region(BAND_DATA, &region).unwrap();
    assert_eq!(
        raw,
        numbers(&gdal(&case, 0)["values"])
            .into_iter()
            .map(Some)
            .collect::<Vec<_>>()
    );
}

/// Known divergence: no-data and an internal mask that disagree. GDAL's
/// mask band follows only the internal mask, so it calls the -9999 cell
/// valid; but GDAL's own statistics leave out both that cell and the one
/// the mask hides (min 1, max 3, mean 2, standard deviation 1: cells 1 and
/// 3). The reader masks a cell either one hides, as the statistics do.
/// GDAL deflates the mask, so this needs `codecs`.
#[cfg(feature = "codecs")]
#[test]
fn no_data_and_an_internal_mask_both_mask_where_gdals_mask_band_follows_one() {
    let case = case!("union_f32");
    let band = gdal(&case, 0);
    assert_eq!(band["nodata"], -9999.0);
    assert_eq!(numbers(&band["mask"]), [255.0, 255.0, 0.0, 255.0]);
    let ours = open(&case)
        .read_region_physical(BAND_DATA, &[0..1, 0..1, 0..4])
        .unwrap();
    assert_eq!(ours, [None, Some(1.0), None, Some(3.0)]);
    // GDAL's statistics are those of exactly the cells kept here.
    let kept: Vec<f64> = ours.iter().flatten().copied().collect();
    let mean = kept.iter().sum::<f64>() / kept.len() as f64;
    let variance = kept.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / kept.len() as f64;
    let min = kept.iter().copied().fold(f64::INFINITY, f64::min);
    let max = kept.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert_eq!(
        numbers(&band["statistics"]),
        [min, max, mean, variance.sqrt()]
    );
}

/// Known divergence: alpha named by `ExtraSamples` on three bands. GDAL
/// writes band 2 as unassociated alpha (`ALPHA=YES`) and calls it Alpha,
/// but its mask band takes alpha only on 2 or 4 bands, so it masks nothing
/// here. The reader takes alpha wherever TIFF 6.0 names it: the band axis
/// holds GDAL's bands 1 and 3, so band 1 here is GDAL's band 3, and the
/// cells whose alpha is 0 are masked.
#[test]
fn alpha_named_by_extra_samples_masks_whatever_the_band_count() {
    let case = case!("alpha_three_band");
    assert_eq!(gdal(&case, 1)["color"], "Alpha");
    for band in 0..3 {
        assert_eq!(gdal(&case, band)["flags"], 1, "GDAL masks nothing");
    }
    let arrays = open(&case);
    let ifd = arrays.ifd(BAND_DATA).unwrap();
    assert_eq!(ifd.extra_samples(), [2, 0]);
    let region = [0..2, 0..1, 0..4];
    let raw = arrays.read_region(BAND_DATA, &region).unwrap();
    let mut expected = numbers(&gdal(&case, 0)["values"]);
    expected.extend(numbers(&gdal(&case, 2)["values"]));
    assert_eq!(raw, expected.iter().copied().map(Some).collect::<Vec<_>>());
    let alpha = numbers(&gdal(&case, 1)["values"]);
    let physical = arrays.read_region_physical(BAND_DATA, &region).unwrap();
    let masked: Vec<Option<f64>> = expected
        .iter()
        .zip(alpha.iter().cycle())
        .map(|(&v, &a)| (a != 0.0).then_some(v))
        .collect();
    assert_eq!(physical, masked);
    assert_eq!(masked.iter().filter(|v| v.is_none()).count(), 4);
}

/// A 2 x 1 image of four Byte samples whose `ExtraSamples` are
/// `extra_samples`, uncompressed: pixel 0 is `[10, 0, 255, 13]` and
/// pixel 1 `[20, 255, 0, 23]`.
fn four_samples(extra_samples: &[u64]) -> GeoTiffArrays<Vec<u8>> {
    let spec = CLASSIC_LE;
    let mut image = vec![
        e(256, LONG, &[2]),
        e(257, LONG, &[1]),
        e(258, SHORT, &[8, 8, 8, 8]),
        e(262, SHORT, &[1]),
        e(273, LONG, &[data(spec.big)]),
        e(277, SHORT, &[4]),
        e(278, LONG, &[1]),
        e(279, LONG, &[8]),
    ];
    if !extra_samples.is_empty() {
        image.push(e(338, SHORT, extra_samples));
    }
    let mut built = build(spec, &[image]);
    let strip = built.bytes.len() as u64;
    built
        .bytes
        .extend_from_slice(&[10, 0, 255, 13, 20, 255, 0, 23]);
    built.set_value_field(0, 4, strip);
    GeoTiffArrays::open(built.bytes).expect("opens")
}

/// Two alpha samples (`ExtraSamples` 2, 2, 0): both leave the band axis,
/// which holds samples 0 and 3, in the raw read and the physical one. The
/// first alpha masks.
#[test]
fn every_alpha_sample_leaves_the_band_axis() {
    let arrays = four_samples(&[2, 2, 0]);
    let region = [0..2, 0..1, 0..2];
    assert_eq!(
        arrays.read_region(BAND_DATA, &region).unwrap(),
        [Some(10.0), Some(20.0), Some(13.0), Some(23.0)]
    );
    assert_eq!(
        arrays.read_region_physical(BAND_DATA, &region).unwrap(),
        [None, Some(20.0), None, Some(23.0)]
    );
    // One band at a time, the second band is sample 3.
    assert_eq!(
        arrays.read_region(BAND_DATA, &[1..2, 0..1, 0..2]).unwrap(),
        [Some(13.0), Some(23.0)]
    );
}

/// A band range that runs backward is refused, with alpha or without, and an
/// empty one holds no band: the two read paths agree (#2748, which made a
/// backward range a refusal where it read as empty).
#[test]
fn a_reversed_band_range_is_refused_and_an_empty_one_reads_nothing_with_alpha_or_without() {
    let alpha = four_samples(&[2, 2, 0]);
    let plain = four_samples(&[]);
    for (arrays, bands) in [(&alpha, 2), (&plain, 4)] {
        // Past the axis as well: the start is never used to index it.
        for region in [[bands..1, 0..1, 0..2], [bands + 1..1, 0..1, 0..2]] {
            let said = format!("the range {}..1 on axis 0 runs backward", region[0].start);
            for err in [
                arrays.read_region(BAND_DATA, &region).unwrap_err(),
                arrays.read_region_physical(BAND_DATA, &region).unwrap_err(),
            ] {
                match err.kind() {
                    FieldglassError::InvalidRequest { detail, .. } => {
                        assert!(detail.contains(&said), "{region:?}: {detail}");
                    }
                    other => panic!("{region:?}: not InvalidRequest: {other:?}"),
                }
            }
        }
        let region = [1..1, 0..1, 0..2];
        assert_eq!(arrays.read_region(BAND_DATA, &region).unwrap(), []);
        assert_eq!(arrays.read_region_physical(BAND_DATA, &region).unwrap(), []);
    }
}

/// A 5 x 1 image of five Byte samples whose `ExtraSamples` are 2, 0, 2, 0,
/// so samples 1 and 3 are alpha and the bands are samples 0, 2 and 4. Data
/// sample `s` of pixel `x` holds `10 * x + s`, and each alpha sample is 255.
/// Its internal mask has a sample for each of the five, stored as
/// `planar_configuration` says, and mask sample `s` is 0 at pixel `s` alone.
fn alpha_between_bands_with_a_mask_for_each_sample(planar_configuration: u64) -> Vec<u8> {
    let image = vec![
        e(256, LONG, &[5]),
        e(257, LONG, &[1]),
        e(258, SHORT, &[8; 5]),
        e(262, SHORT, &[1]),
        e(273, LONG, &[0]),
        e(277, SHORT, &[5]),
        e(278, LONG, &[1]),
        e(279, LONG, &[25]),
        e(338, SHORT, &[2, 0, 2, 0]),
    ];
    // One strip of 25 bytes, or one of 5 bytes for each sample's plane.
    let (strips, strip_len) = if planar_configuration == 2 {
        (5, 5)
    } else {
        (1, 25)
    };
    let mask = vec![
        e(254, LONG, &[4]),
        e(256, LONG, &[5]),
        e(257, LONG, &[1]),
        e(258, SHORT, &[8; 5]),
        e(262, SHORT, &[4]),
        e(273, LONG, &vec![0; strips]),
        e(277, SHORT, &[5]),
        e(278, LONG, &[1]),
        e(279, LONG, &vec![strip_len; strips]),
        e(284, SHORT, &[planar_configuration]),
    ];
    let mut built = build(CLASSIC_LE, &[image, mask]);

    let image_at = built.bytes.len() as u64;
    for x in 0..5u8 {
        built
            .bytes
            .extend_from_slice(&[10 * x, 255, 10 * x + 2, 255, 10 * x + 4]);
    }
    built.set_value_field(0, 4, image_at);

    let cell = |pixel: u8, sample: u8| if pixel == sample { 0u8 } else { 255 };
    let mask_at = built.bytes.len() as u64;
    if planar_configuration == 2 {
        for sample in 0..5 {
            built.bytes.extend((0..5).map(|pixel| cell(pixel, sample)));
        }
        // The five strip offsets are out of line: write them, then point
        // the entry at them.
        let offsets_at = built.bytes.len() as u64;
        for strip in 0..5 {
            let at = built.bytes.len();
            built.bytes.extend_from_slice(&[0; 4]);
            built.put(at, mask_at + 5 * strip, 4);
        }
        built.set_value_field(1, 5, offsets_at);
    } else {
        for pixel in 0..5 {
            built.bytes.extend((0..5).map(|sample| cell(pixel, sample)));
        }
        built.set_value_field(1, 5, mask_at);
    }
    built.bytes
}

/// Band `n` of the array is not sample `n` when alpha samples sit between the
/// bands, and a mask with a sample each is indexed by the sample (#2529): each
/// band is hidden at the one pixel its own sample's mask hides. Read whole, a
/// band at a time and from band 1 on, since a read may start at any band.
///
/// The hidden pixels are worked out by hand. GDAL 3.12.2 (rasterio 1.5.2,
/// `read_masks`), which numbers the alpha samples as bands, gives its bands
/// 1, 3 and 5 the same three masks for both layouts.
#[test]
fn a_mask_for_each_sample_follows_the_bands_sample_past_alpha() {
    const BANDS: [[Option<f64>; 5]; 3] = [
        // Sample 0, hidden at pixel 0.
        [None, Some(10.0), Some(20.0), Some(30.0), Some(40.0)],
        // Sample 2, hidden at pixel 2.
        [Some(2.0), Some(12.0), None, Some(32.0), Some(42.0)],
        // Sample 4, hidden at pixel 4.
        [Some(4.0), Some(14.0), Some(24.0), Some(34.0), None],
    ];
    for planar_configuration in [1, 2] {
        let bytes = alpha_between_bands_with_a_mask_for_each_sample(planar_configuration);
        let arrays = GeoTiffArrays::open(bytes).expect("opens");
        assert_eq!(arrays.tiff().images()[0].mask(), Some(1));
        assert_eq!(arrays.group().dimensions[0].length, 3);
        for bands in [0..3, 0..1, 1..2, 2..3, 1..3] {
            let expected: Vec<Option<f64>> =
                BANDS[bands.start as usize..bands.end as usize].concat();
            assert_eq!(
                arrays
                    .read_region_physical(BAND_DATA, &[bands.clone(), 0..1, 0..5])
                    .unwrap(),
                expected,
                "bands {bands:?}, mask PlanarConfiguration {planar_configuration}"
            );
        }
    }
}

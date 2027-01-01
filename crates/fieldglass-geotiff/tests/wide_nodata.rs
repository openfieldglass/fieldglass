//! A 64-bit integer band's no-data masks only its own value (#2772).
//!
//! `GDAL_NODATA` on an `Int64` or `UInt64` band is read as an integer
//! ([`Ifd::nodata`](fieldglass_geotiff::Ifd::nodata)), and GDAL's mask band
//! compares each sample with it as that integer (`GDALNoDataMaskBand`).
//! Widened to `f64`, `i64::MAX` and `i64::MAX - 1` are both 2^63, so a
//! physical read that compared in `f64` masked the neighbor too. It now
//! compares each sample as stored. The file is built in code, one row of
//! four samples in one uncompressed strip.

mod common;

use common::{CLASSIC_LE, LONG, SHORT, build, e, text};
use fieldglass_core::array::ArraySource;
use fieldglass_geotiff::{BAND_DATA, GeoTiffArrays};

/// A 4 by 1 image of one 64-bit band in `format` (1 unsigned, 2 signed),
/// holding `samples`, with `GDAL_NODATA` `nodata`.
fn image(format: u64, samples: [u64; 4], nodata: &str) -> GeoTiffArrays<Vec<u8>> {
    let entries = vec![
        e(256, LONG, &[4]),
        e(257, LONG, &[1]),
        e(258, SHORT, &[64]),
        e(262, SHORT, &[1]),
        e(273, LONG, &[0]),
        e(277, SHORT, &[1]),
        e(278, LONG, &[1]),
        e(279, LONG, &[32]),
        e(339, SHORT, &[format]),
        text(42113, nodata),
    ];
    let mut built = build(CLASSIC_LE, &[entries]);
    let strip = built.bytes.len() as u64;
    for sample in samples {
        built.bytes.extend_from_slice(&sample.to_le_bytes());
    }
    built.set_value_field(0, 4, strip);
    GeoTiffArrays::open(built.bytes).expect("opens")
}

#[test]
#[allow(
    clippy::cast_precision_loss,
    reason = "the samples as a read widens them"
)]
fn a_64_bit_no_data_masks_its_own_sample_and_not_the_neighbor_one_f64_away() {
    let stored = [i64::MIN, i64::MAX, i64::MAX - 1, 0];
    let signed = image(2, stored.map(|v| v as u64), "9223372036854775807");
    let physical = signed
        .read_region_physical(BAND_DATA, &[0..1, 0..1, 0..4])
        .expect("reads");
    assert_eq!(
        physical,
        [
            Some(i64::MIN as f64),
            None,
            Some((i64::MAX - 1) as f64),
            Some(0.0)
        ]
    );
    let stored = [0, u64::MAX, u64::MAX - 1, 1];
    let unsigned = image(1, stored, "18446744073709551615");
    let physical = unsigned
        .read_region_physical(BAND_DATA, &[0..1, 0..1, 0..4])
        .expect("reads");
    assert_eq!(
        physical,
        [Some(0.0), None, Some((u64::MAX - 1) as f64), Some(1.0)]
    );
    // The raw read masks nothing.
    let raw = unsigned
        .read_region(BAND_DATA, &[0..1, 0..1, 0..4])
        .expect("reads");
    assert!(raw.iter().all(Option::is_some), "{raw:?}");
}

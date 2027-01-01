//! A window with a range that starts after it ends is the caller's mistake,
//! refused as `InvalidRequest` naming the axis and both bounds (#2748), by
//! `Ifd::read_region` and by `GeoTiffArrays::read_region` and
//! `read_region_physical`, on an image with an alpha band and on one
//! without. Until 0.7.0 each read such a window as empty.
//!
//! A range that starts where it ends is empty, not backward, and still reads
//! as nothing.
#![cfg(feature = "codecs")]
// The windows below are written backward on purpose.
#![allow(clippy::reversed_empty_ranges)]

use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArraySource;
use fieldglass_geotiff::{BAND_DATA, GeoTiffArrays, Samples, Tiff};

/// One gray band and an alpha band, 64 x 48: the array is `(1, 48, 64)`.
const ALPHA: &[u8] = include_bytes!("fixtures/alpha_u8_gray.tif");
/// Two bands and no alpha, 64 x 48: the array is `(2, 48, 64)`.
const PLAIN: &[u8] = include_bytes!("fixtures/chunky_strips_i32_2band.tif");

fn refused(err: &FieldglassError, region: &[Range<u64>], axis: usize) {
    let range = &region[axis];
    let said = format!(
        "the range {}..{} on axis {axis} runs backward",
        range.start, range.end
    );
    match err.kind() {
        FieldglassError::InvalidRequest { detail, .. } => {
            assert!(detail.contains(&said), "{region:?}: {detail}");
        }
        other => panic!("{region:?}: not InvalidRequest: {other:?}"),
    }
    assert!(!err.is_source_failure(), "{err}");
}

/// Backward on the band axis, on a later axis, on a later axis after an
/// empty one, and past the image as well as backward (said as backward).
fn backward() -> [([Range<u64>; 3], usize); 5] {
    [
        ([1..0, 0..48, 0..64], 0),
        ([0..1, 40..10, 0..64], 1),
        ([0..1, 0..48, 64..3], 2),
        ([0..0, 5..5, 9..2], 2),
        ([0..1, 99..98, 0..64], 1),
    ]
}

fn empty() -> [[Range<u64>; 3]; 4] {
    [
        [1..1, 0..48, 0..64],
        [0..1, 48..48, 0..64],
        [0..1, 0..48, 7..7],
        [0..0, 0..0, 0..0],
    ]
}

#[test]
fn a_window_that_runs_backward_is_refused_on_any_axis() {
    for tif in [ALPHA, PLAIN] {
        let arrays = GeoTiffArrays::open(tif.to_vec()).expect("opens");
        let tiff = Tiff::read(tif).expect("reads");
        let ifd = &tiff.ifds()[0];
        for (region, axis) in backward() {
            refused(
                &arrays.read_region(BAND_DATA, &region).unwrap_err(),
                &region,
                axis,
            );
            refused(
                &arrays.read_region_physical(BAND_DATA, &region).unwrap_err(),
                &region,
                axis,
            );
            refused(&ifd.read_region(tif, &region).unwrap_err(), &region, axis);
        }
    }
}

#[test]
fn a_window_that_starts_where_it_ends_still_reads_as_empty() {
    for tif in [ALPHA, PLAIN] {
        let arrays = GeoTiffArrays::open(tif.to_vec()).expect("opens");
        let tiff = Tiff::read(tif).expect("reads");
        let ifd = &tiff.ifds()[0];
        for region in empty() {
            assert_eq!(arrays.read_region(BAND_DATA, &region).unwrap(), []);
            assert_eq!(arrays.read_region_physical(BAND_DATA, &region).unwrap(), []);
            match ifd.read_region(tif, &region).unwrap() {
                Samples::U8(v) => assert!(v.is_empty(), "{region:?}"),
                Samples::I32(v) => assert!(v.is_empty(), "{region:?}"),
                other => panic!("not these fixtures' type: {other:?}"),
            }
        }
    }
}

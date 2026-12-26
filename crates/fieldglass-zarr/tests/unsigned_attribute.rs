//! `_Unsigned = "true"` in a Zarr v2 array's `.zattrs` reads its signed
//! stored values as unsigned (#2550), through core's CF rule, which a Zarr
//! store takes by `ArraySource`'s default.
//!
//! The store is built here, two `<i2` arrays of the values -32767, -1, -2
//! and 2 with `scale_factor` 0.5, `a` with no `fill_value` and `b` with a
//! `fill_value` of -1. xarray 2026.7.0 (`open_zarr`, zarr-python 3.3.0)
//! decodes the same bytes, written to disk, as
//! `a = [16384.5, 32767.5, 32767.0, 1.0]` and
//! `b = [16384.5, nan, 32767.0, 1.0]`: unsigned, then scaled, the fill
//! compared as the stored bits it is. `c` is an `<i8` of -1, -2, -100 and
//! 2 with a `fill_value` of -1 and no scale: only -1 is the fill, which a
//! compare of the values widened to unsigned `f64` would not tell from the
//! next thousand or so.
//!
//! xarray agrees with Fieldglass for the fill and the scale. It accepts only
//! the text `true`, never applies `valid_range`, `valid_min` or
//! `valid_max`, and does not view `missing_value`; for those Fieldglass
//! follows netCDF4-python, as it does for a NetCDF file.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::ZarrStore;

fn store() -> MemoryObjects {
    let chunk: Vec<u8> = [-32767_i16, -1, -2, 2]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let zarray = |fill: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": [4], "chunks": [4], "dtype": "<i2",
                "compressor": null, "fill_value": {fill}, "filters": null, "order": "C"}}"#
        )
        .into_bytes()
    };
    let zattrs =
        br#"{"_ARRAY_DIMENSIONS": ["x"], "_Unsigned": "true", "scale_factor": 0.5}"#.to_vec();
    let long: Vec<u8> = [-1_i64, -2, -100, 2]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let long_array = br#"{"zarr_format": 2, "shape": [4], "chunks": [4], "dtype": "<i8",
        "compressor": null, "fill_value": -1, "filters": null, "order": "C"}"#
        .to_vec();
    MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray".to_owned(), zarray("null")),
        ("a/.zattrs".to_owned(), zattrs.clone()),
        ("a/0".to_owned(), chunk.clone()),
        ("b/.zarray".to_owned(), zarray("-1")),
        ("b/.zattrs".to_owned(), zattrs),
        ("b/0".to_owned(), chunk),
        ("c/.zarray".to_owned(), long_array),
        (
            "c/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["x"], "_Unsigned": "true"}"#.to_vec(),
        ),
        ("c/0".to_owned(), long),
    ])
}

#[test]
fn an_unsigned_zarr_array_reads_as_unsigned_then_scales() {
    let objects = store();
    let store = ZarrStore::open(&objects).expect("the store opens");
    // The raw read is the stored codes.
    assert_eq!(
        store.read_region("a", &[0..4]).expect("reads"),
        [Some(-32767.0), Some(-1.0), Some(-2.0), Some(2.0)]
    );
    assert_eq!(
        store.read_region_physical("a", &[0..4]).expect("reads"),
        [Some(16384.5), Some(32767.5), Some(32767.0), Some(1.0)]
    );
    assert_eq!(
        store.read_region_physical("b", &[0..4]).expect("reads"),
        [Some(16384.5), None, Some(32767.0), Some(1.0)]
    );
    // 2^64 - 2 and 2^64 - 100 are the `f64` 2^64, but are not the fill.
    let top = 18_446_744_073_709_551_616.0;
    assert_eq!(
        store.read_region_physical("c", &[0..4]).expect("reads"),
        [None, Some(top), Some(top), Some(2.0)]
    );
}

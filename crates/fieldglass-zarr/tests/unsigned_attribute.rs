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
//! compared as the stored bits it is.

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
    MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray".to_owned(), zarray("null")),
        ("a/.zattrs".to_owned(), zattrs.clone()),
        ("a/0".to_owned(), chunk.clone()),
        ("b/.zarray".to_owned(), zarray("-1")),
        ("b/.zattrs".to_owned(), zattrs),
        ("b/0".to_owned(), chunk),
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
}

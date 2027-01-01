//! A CF sentinel or bound a Zarr array states as a JSON value that is
//! neither numbers nor one string, such as a list of strings, a boolean or
//! an object, and a `scale_factor` or `add_offset` stated as anything but
//! numbers, is not used, and each is one ignored
//! `cf.attribute.value-of-type` finding (#2783). Before, each was passed
//! over without a word. kerchunk's real output for a netCDF-4 file of
//! `NC_STRING` lists is read in
//! `fieldglass/tests/kerchunk_netcdf_string_array_attributes.rs`.
//!
//! The store is built here, a Zarr v2 group of `<i2` arrays of -1, 0, 1, 2
//! with no `fill_value`:
//!
//! - `f`, with a `_FillValue` of `["1", "2"]`;
//! - `b`, with a `missing_value` of `true`;
//! - `o`, with a `valid_range` of `{"low": 0}`;
//! - `p`, with a `scale_factor` of `[0.5, "x"]` and an `add_offset` of
//!   `"1"`;
//! - `n`, with a `missing_value` of `[1, 2]` and a `scale_factor` of 2,
//!   numbers, which are used and no finding;
//! - `t`, a `<U1` text array with a `missing_value` of `["a", "b"]` and a
//!   `scale_factor` of `"2"`, which no number is read from and no finding.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::ZarrStore;

fn store() -> MemoryObjects {
    let zarray = |dtype: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": [4], "chunks": [4], "dtype": "{dtype}",
                "compressor": null, "fill_value": null, "filters": null, "order": "C"}}"#
        )
        .into_bytes()
    };
    let zattrs = |more: &str| format!(r#"{{"_ARRAY_DIMENSIONS": ["x"], {more}}}"#).into_bytes();
    let shorts: Vec<u8> = [-1_i16, 0, 1, 2]
        .iter()
        .flat_map(|x| x.to_le_bytes())
        .collect();
    let mut objects = vec![(".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec())];
    for (name, attrs) in [
        ("f", r#""_FillValue": ["1", "2"]"#),
        ("b", r#""missing_value": true"#),
        ("o", r#""valid_range": {"low": 0}"#),
        ("p", r#""scale_factor": [0.5, "x"], "add_offset": "1""#),
        ("n", r#""missing_value": [1, 2], "scale_factor": 2"#),
    ] {
        objects.push((format!("{name}/.zarray"), zarray("<i2")));
        objects.push((format!("{name}/.zattrs"), zattrs(attrs)));
        objects.push((format!("{name}/0"), shorts.clone()));
    }
    objects.push(("t/.zarray".to_owned(), zarray("<U1")));
    objects.push((
        "t/.zattrs".to_owned(),
        zattrs(r#""missing_value": ["a", "b"], "scale_factor": "2""#),
    ));
    MemoryObjects::from_iter(objects)
}

#[test]
fn a_cf_attribute_of_no_number_is_not_used_and_said() {
    let objects = store();
    let store = ZarrStore::open(&objects).expect("the store opens");
    let stored = vec![Some(-1.0), Some(0.0), Some(1.0), Some(2.0)];
    for name in ["f", "b", "o", "p"] {
        let read = store.read_region_physical(name, &[0..4]).expect("reads");
        assert_eq!(read, stored, "{name}");
    }
    // Numbers are used.
    assert_eq!(
        store.read_region_physical("n", &[0..4]).expect("reads"),
        [Some(-2.0), Some(0.0), None, None]
    );

    let found: Vec<_> = store
        .findings()
        .into_iter()
        .map(|f| {
            assert_eq!(f.rule().id(), "cf.attribute.value-of-type");
            assert_eq!(f.action(), ReaderAction::Ignored);
            assert_eq!(f.used(), None);
            (
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.expected().unwrap_or_default().to_string(),
            )
        })
        .collect();
    let row = |var: &str, attribute: &str, found: &str, expected: &str| {
        (
            var.to_string(),
            format!("attribute \"{attribute}\""),
            found.to_string(),
            expected.to_string(),
        )
    };
    assert_eq!(
        found,
        [
            row("b", "missing_value", "true", "numbers of int16"),
            row("f", "_FillValue", r#"[\"1\",\"2\"]"#, "numbers of int16"),
            row("o", "valid_range", r#"{\"low\":0}"#, "numbers of int16"),
            row("p", "scale_factor", r#"[0.5,\"x\"]"#, "a number"),
            row("p", "add_offset", "1", "a number"),
        ]
    );
}

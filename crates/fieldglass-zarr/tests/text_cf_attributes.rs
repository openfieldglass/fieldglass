//! A `_FillValue`, `missing_value`, `valid_min`, `valid_max` or
//! `valid_range` a Zarr array states as a JSON string is read as the
//! numbers the text holds, when it holds as many as the attribute takes and
//! nothing else, and is not used
//! otherwise; either way it is a `cf.attribute.value-of-type` finding
//! (#2719). kerchunk 0.2.10's `NetCDF3ToZarr` writes every such attribute
//! as the text numpy prints (`"[    0 10000]"`); its real output is read in
//! `fieldglass/tests/kerchunk_netcdf_text_attribute.rs`.
//!
//! The store is built here, a Zarr v2 group:
//!
//! - `a`, an `<i2` of -1, 0, 10, 11 with a `valid_range` of `"[0 10]"`;
//! - `b`, an `<f4` of 1, 1.5, 2, 3 with a `missing_value` of `"1.5"`;
//! - `c`, an `<i2` with a `valid_min` of `"[0"`, which is no list;
//! - `d`, an `<i2` with a `valid_min` of `" 1, 2 "`, two numbers where a
//!   `valid_min` takes one, so it is not read;
//! - `s`, a `<U1` text array with a `_FillValue` of `"5"`, which is text of
//!   its type and no finding.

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
    let shorts = |v: &[i16]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray".to_owned(), zarray("<i2")),
        ("a/.zattrs".to_owned(), zattrs(r#""valid_range": "[0 10]""#)),
        ("a/0".to_owned(), shorts(&[-1, 0, 10, 11])),
        ("b/.zarray".to_owned(), zarray("<f4")),
        ("b/.zattrs".to_owned(), zattrs(r#""missing_value": "1.5""#)),
        (
            "b/0".to_owned(),
            [1_f32, 1.5, 2.0, 3.0]
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect(),
        ),
        ("c/.zarray".to_owned(), zarray("<i2")),
        ("c/.zattrs".to_owned(), zattrs(r#""valid_min": "[0""#)),
        ("c/0".to_owned(), shorts(&[-1, 0, 10, 11])),
        ("d/.zarray".to_owned(), zarray("<i2")),
        ("d/.zattrs".to_owned(), zattrs(r#""valid_min": " 1, 2 ""#)),
        ("d/0".to_owned(), shorts(&[-1, 0, 10, 11])),
        ("s/.zarray".to_owned(), zarray("<U1")),
        ("s/.zattrs".to_owned(), zattrs(r#""_FillValue": "5""#)),
    ])
}

#[test]
fn a_zarr_cf_attribute_stated_as_text_is_read_as_its_numbers_or_not_used_and_said() {
    let objects = store();
    let store = ZarrStore::open(&objects).expect("the store opens");
    let physical = |array: &str| store.read_region_physical(array, &[0..4]).expect("reads");
    assert_eq!(physical("a"), [None, Some(0.0), Some(10.0), None]);
    assert_eq!(physical("b"), [Some(1.0), None, Some(2.0), Some(3.0)]);
    assert_eq!(
        physical("c"),
        [Some(-1.0), Some(0.0), Some(10.0), Some(11.0)]
    );
    assert_eq!(physical("d"), physical("c"));

    let found: Vec<_> = store
        .findings()
        .into_iter()
        .map(|f| {
            assert_eq!(f.rule().id(), "cf.attribute.value-of-type");
            (
                f.location().variable.clone().unwrap_or_default(),
                f.action(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.expected().unwrap_or_default().to_string(),
                f.used().map(str::to_string),
            )
        })
        .collect();
    let row = |var: &str, attribute: &str, text: &str, ty: &str, read: Option<&str>| {
        (
            var.to_string(),
            if read.is_some() {
                ReaderAction::Repaired
            } else {
                ReaderAction::Ignored
            },
            format!("attribute \"{attribute}\""),
            text.to_string(),
            format!("numbers of {ty}"),
            read.map(str::to_string),
        )
    };
    assert_eq!(
        found,
        [
            row("a", "valid_range", "[0 10]", "int16", Some("0, 10")),
            row("b", "missing_value", "1.5", "float32", Some("1.5")),
            row("c", "valid_min", "[0", "int16", None),
            row("d", "valid_min", " 1, 2 ", "int16", None),
        ]
    );
}

/// A coordinate's `missing_value` stated as text is read as the number it
/// holds, as the data's rule reads it, so a latitude at it is no position
/// (#2719). A Zarr read masks nothing before the CF rule, so placement
/// reads the text itself.
#[test]
fn a_latitude_at_a_missing_value_stated_as_text_is_refused() {
    let doubles = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let zarray = |shape: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": {shape}, "chunks": {shape}, "dtype": "<f8",
                "compressor": null, "fill_value": null, "filters": null, "order": "C"}}"#
        )
        .into_bytes()
    };
    let objects = MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        ("lat/.zarray".to_owned(), zarray("[3]")),
        (
            "lat/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["lat"], "units": "degrees_north", "missing_value": "20"}"#
                .to_vec(),
        ),
        ("lat/0".to_owned(), doubles(&[10.0, 20.0, 30.0])),
        ("lon/.zarray".to_owned(), zarray("[4]")),
        (
            "lon/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["lon"], "units": "degrees_east"}"#.to_vec(),
        ),
        ("lon/0".to_owned(), doubles(&[0.0, 90.0, 180.0, 270.0])),
        ("t/.zarray".to_owned(), zarray("[3, 4]")),
        (
            "t/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["lat", "lon"]}"#.to_vec(),
        ),
        ("t/0.0".to_owned(), doubles(&[0.0; 12])),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let message = fieldglass_core::cf::slice_placement(&store, "t", 0, 1)
        .expect_err("refused")
        .to_string();
    assert!(message.contains("a fill value at index 1"), "{message}");
}

/// A Zarr `|i1` array with a valid range of 0 to 255 reads as signed bytes
/// whether the range is stated as JSON numbers or as text (#2784): a Zarr
/// attribute has no type of its own, so the NUG's byte exception, a bound
/// "of a signed integral type", never applies here. 255 is no byte, so the
/// range and the `missing_value` are not used either way, and nothing is
/// masked. A netCDF reader reads the numeric form as unsigned and the text
/// one as signed (`fieldglass-netcdf` `tests/text_cf_attributes.rs`).
#[test]
fn a_zarr_byte_range_reads_as_signed_stated_as_numbers_or_as_text() {
    let zarray = br#"{"zarr_format": 2, "shape": [4], "chunks": [4], "dtype": "|i1",
        "compressor": null, "fill_value": null, "filters": null, "order": "C"}"#;
    let bytes = [0_i8, 100, -128, -1].map(i8::to_ne_bytes).concat();
    let objects = MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        ("t/.zarray".to_owned(), zarray.to_vec()),
        (
            "t/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["x"], "valid_range": "0 255", "missing_value": "255"}"#
                .to_vec(),
        ),
        ("t/0".to_owned(), bytes.clone()),
        ("n/.zarray".to_owned(), zarray.to_vec()),
        (
            "n/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["x"], "valid_range": [0, 255], "missing_value": 255}"#
                .to_vec(),
        ),
        ("n/0".to_owned(), bytes),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let signed = [Some(0.0), Some(100.0), Some(-128.0), Some(-1.0)];
    for array in ["t", "n"] {
        assert_eq!(
            store.read_region_physical(array, &[0..4]).expect("reads"),
            signed,
            "{array}"
        );
        let found: Vec<_> = store
            .findings()
            .into_iter()
            .filter(|f| f.location().variable.as_deref() == Some(array))
            .map(|f| {
                (
                    f.rule().id().to_string(),
                    f.action(),
                    f.object().map(str::to_string),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    "cf.attribute.value-of-type".to_string(),
                    ReaderAction::Ignored,
                    Some("attribute \"missing_value\"".to_string())
                ),
                (
                    "cf.attribute.value-of-type".to_string(),
                    ReaderAction::Ignored,
                    Some("attribute \"valid_range\"".to_string())
                ),
            ],
            "{array}"
        );
    }
}

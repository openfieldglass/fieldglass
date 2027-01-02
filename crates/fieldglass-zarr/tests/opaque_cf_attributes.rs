//! A CF sentinel or bound a Zarr array states as a JSON value that is
//! neither numbers nor one string, such as a list of strings, a boolean or
//! an object, is not used, and is one ignored `cf.attribute.value-of-type`
//! finding (#2783). A `scale_factor` or `add_offset` stated as anything but
//! numbers is not used, nor is the other of the pair, so the array is not
//! unpacked, and it is one ignored `cf.attribute.packing-type` finding.
//! Before, each was passed over without a word, and a numeric
//! `scale_factor` beside a string `add_offset` was applied alone. kerchunk's
//! real output for a netCDF-4 file of `NC_STRING` lists is read in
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
//! - `q`, with a `scale_factor` of 2 and an `add_offset` of `"10"`;
//! - `w`, with a `scale_factor` of `["2"]` and an `add_offset` of 10;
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
        ("q", r#""scale_factor": 2, "add_offset": "10""#),
        ("w", r#""scale_factor": ["2"], "add_offset": 10"#),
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
    for name in ["f", "b", "o", "p", "q", "w"] {
        let read = store.read_region_physical(name, &[0..4]).expect("reads");
        assert_eq!(read, stored, "{name}");
    }
    // Numbers are used.
    assert_eq!(
        store.read_region_physical("n", &[0..4]).expect("reads"),
        [Some(-2.0), Some(0.0), None, None]
    );

    let findings = store.findings();
    let found: Vec<_> = findings
        .iter()
        .map(|f| {
            assert_eq!(f.action(), ReaderAction::Ignored);
            assert_eq!(f.used(), None);
            (
                f.rule().id(),
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.expected().unwrap_or_default().to_string(),
            )
        })
        .collect();
    let row = |rule, var: &str, attribute: &str, found: &str, expected: &str| {
        (
            rule,
            var.to_string(),
            format!("attribute \"{attribute}\""),
            found.to_string(),
            expected.to_string(),
        )
    };
    let sentinel = "cf.attribute.value-of-type";
    let packing = "cf.attribute.packing-type";
    let int16 = "numbers of int16";
    assert_eq!(
        found,
        [
            row(sentinel, "b", "missing_value", "true", int16),
            row(sentinel, "f", "_FillValue", r#"["1","2"]"#, int16),
            row(sentinel, "o", "valid_range", r#"{"low":0}"#, int16),
            row(packing, "p", "scale_factor", r#"[0.5,"x"]"#, "a number"),
            row(packing, "p", "add_offset", "1", "a number"),
            row(packing, "q", "add_offset", "10", "a number"),
            row(packing, "w", "scale_factor", r#"["2"]"#, "a number"),
        ]
    );
    let messages: Vec<_> = findings.iter().map(|f| f.message()).collect();
    assert_eq!(
        messages,
        [
            r#"missing_value is stated as the JSON value true on the int16 "b", not as numbers of its type, so it is not used"#,
            r#"_FillValue is stated as several strings, "1" and "2", on the int16 "f", not as numbers of its type, so it is not used"#,
            r#"valid_range is stated as the JSON value {"low":0} on the int16 "o", not as numbers of its type, so it is not used"#,
            r#"scale_factor is stated as the JSON value [0.5,"x"] on the int16 "p", not as a number, so the variable is not unpacked"#,
            r#"add_offset is stated as the text "1" on the int16 "p", not as a number, so the variable is not unpacked"#,
            r#"add_offset is stated as the text "10" on the int16 "q", not as a number, so the variable is not unpacked"#,
            r#"scale_factor is stated as a list of one string, "2", on the int16 "w", not as a number, so the variable is not unpacked"#,
        ]
    );
}

/// A long list names its first eight strings and counts the rest, and a
/// string's own quote, a control character and an invisible one show as
/// escapes, the list's own quotes as written.
#[test]
fn a_long_list_of_strings_is_named_in_part_and_escaped() {
    let zattrs = r#"{"_ARRAY_DIMENSIONS": ["x"], "missing_value":
        ["a\"b", "\u0007", "\u200b", "4", "5", "6", "7", "8", "9", "10"]}"#;
    let objects = MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        (
            "v/.zarray".to_owned(),
            br#"{"zarr_format": 2, "shape": [1], "chunks": [1], "dtype": "<i2",
                "compressor": null, "fill_value": null, "filters": null, "order": "C"}"#
                .to_vec(),
        ),
        ("v/.zattrs".to_owned(), zattrs.as_bytes().to_vec()),
        ("v/0".to_owned(), vec![0, 0]),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let findings = store.findings();
    let [finding] = &findings[..] else {
        panic!("one finding, not {findings:?}");
    };
    assert_eq!(
        finding.message(),
        r#"missing_value is stated as 10 strings, "a\"b", "\u{7}", "\u{200b}", "4", "5", "6", "7", "8" and 2 more, on the int16 "v", not as numbers of its type, so it is not used"#
    );
    assert_eq!(
        finding.found(),
        Some(r#"["a\"b","\u0007","\u{200b}","4","5","6","7","8","9","10"]"#)
    );
}

/// A JSON `null`, which zarr-python writes for an attribute set to `None`,
/// is no attribute stated: a `null` `add_offset` leaves the `scale_factor`
/// beside it used, and a `null` `scale_factor` the `add_offset`, as xarray
/// 2026.7.0 reads both, and a `null` `missing_value` is no finding (#2783).
/// An empty list is no number, and still unpacks neither of its pair, as
/// xarray refuses it.
#[test]
fn a_null_cf_attribute_is_absent_and_an_empty_list_is_not() {
    let zarray = br#"{"zarr_format": 2, "shape": [4], "chunks": [4], "dtype": "<i2",
        "compressor": null, "fill_value": null, "filters": null, "order": "C"}"#;
    let shorts: Vec<u8> = [-50_i16, 0, 1, 2]
        .iter()
        .flat_map(|x| x.to_le_bytes())
        .collect();
    let mut objects = vec![(".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec())];
    for (name, attrs) in [
        ("sn", r#""scale_factor": 2.0, "add_offset": null"#),
        ("ns", r#""scale_factor": null, "add_offset": 10"#),
        ("mn", r#""missing_value": null"#),
        ("se", r#""scale_factor": 2.0, "add_offset": []"#),
    ] {
        objects.push((format!("{name}/.zarray"), zarray.to_vec()));
        objects.push((
            format!("{name}/.zattrs"),
            format!(r#"{{"_ARRAY_DIMENSIONS": ["x"], {attrs}}}"#).into_bytes(),
        ));
        objects.push((format!("{name}/0"), shorts.clone()));
    }
    let objects = MemoryObjects::from_iter(objects);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let read = |name: &str| store.read_region_physical(name, &[0..4]).expect("reads");
    assert_eq!(read("sn"), [Some(-100.0), Some(0.0), Some(2.0), Some(4.0)]);
    assert_eq!(
        read("ns"),
        [Some(-40.0), Some(10.0), Some(11.0), Some(12.0)]
    );
    assert_eq!(read("mn"), [Some(-50.0), Some(0.0), Some(1.0), Some(2.0)]);
    assert_eq!(read("se"), [Some(-50.0), Some(0.0), Some(1.0), Some(2.0)]);

    let findings = store.findings();
    let [finding] = &findings[..] else {
        panic!("one finding, for the empty list, not {findings:?}");
    };
    assert_eq!(finding.rule().id(), "cf.attribute.packing-type");
    assert_eq!(finding.object(), Some("attribute \"add_offset\""));
    assert_eq!(
        finding.message(),
        r#"add_offset is stated as the JSON value [] on the int16 "se", not as a number, so the variable is not unpacked"#
    );
}

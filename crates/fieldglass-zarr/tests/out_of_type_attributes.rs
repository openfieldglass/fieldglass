//! A `_FillValue`, `missing_value`, `valid_min`, `valid_max` or
//! `valid_range` a Zarr array's attributes state that is no value of its
//! data type is not used, and each one is a finding (#2570), as for a
//! NetCDF variable: core's CF rule reads both.
//!
//! The store is built here, a Zarr v2 group of six arrays:
//!
//! - `a`, an `<i2` of 5 to 8 with a `valid_min` of 40000, which no `int16`
//!   is. Taken as stated it masked every value;
//! - `b`, an `<i2` with a `fill_value` of 40000 and no `_FillValue`
//!   attribute, whose second chunk is never written. That `fill_value` is
//!   no value of an `int16`, so the absent chunk reads as missing and the
//!   store presents no `_FillValue` for it (#2619). It is no attribute the
//!   array states, so it is no finding of this rule;
//! - `c`, a `<u2` with a `_FillValue` of -1;
//! - `d`, an `_Unsigned` `<i2` with a `_FillValue` of 65535, the unsigned
//!   value of its stored -1, which the stored type does not hold. A NetCDF
//!   reader repairs that one (#2550); a Zarr store reads it as stated, and
//!   says it matches no stored value;
//! - `e`, an `<f4` of 1 to 4 with a `valid_min` of 1e40, past every
//!   `float32`. Taken as stated it masked every value;
//! - `f`, an `|i1` with a `valid_range` of 0 and 255. A netCDF reader takes
//!   that as a range of unsigned bytes, as the NUG allows a byte's bounds
//!   of a wider type. A Zarr number carries no type, and Zarr has `|u1`
//!   and `_Unsigned` for unsigned bytes, so here 255 is a mis-stated bound:
//!   it is no `int8`, the range is not used, and the bytes stay signed.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::ZarrStore;

fn store() -> MemoryObjects {
    let zarray = |dtype: &str, chunks: u32, fill: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": [4], "chunks": [{chunks}], "dtype": "{dtype}",
                "compressor": null, "fill_value": {fill}, "filters": null, "order": "C"}}"#
        )
        .into_bytes()
    };
    let zattrs = |more: &str| format!(r#"{{"_ARRAY_DIMENSIONS": ["x"]{more}}}"#).into_bytes();
    let shorts = |v: &[i16]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray".to_owned(), zarray("<i2", 4, "null")),
        ("a/.zattrs".to_owned(), zattrs(r#", "valid_min": 40000"#)),
        ("a/0".to_owned(), shorts(&[5, 6, 7, 8])),
        ("b/.zarray".to_owned(), zarray("<i2", 2, "40000")),
        ("b/.zattrs".to_owned(), zattrs("")),
        ("b/0".to_owned(), shorts(&[5, 6])),
        ("c/.zarray".to_owned(), zarray("<u2", 4, "null")),
        ("c/.zattrs".to_owned(), zattrs(r#", "_FillValue": -1"#)),
        (
            "c/0".to_owned(),
            [1_u16, 2, 3, 65535]
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect(),
        ),
        ("d/.zarray".to_owned(), zarray("<i2", 4, "null")),
        (
            "d/.zattrs".to_owned(),
            zattrs(r#", "_Unsigned": "true", "_FillValue": 65535"#),
        ),
        ("d/0".to_owned(), shorts(&[-1, 1, 2, 3])),
        ("f/.zarray".to_owned(), zarray("|i1", 4, "null")),
        (
            "f/.zattrs".to_owned(),
            zattrs(r#", "valid_range": [0, 255]"#),
        ),
        ("f/0".to_owned(), vec![0, 1, 0xFF, 0x80]),
        ("e/.zarray".to_owned(), zarray("<f4", 4, "null")),
        ("e/.zattrs".to_owned(), zattrs(r#", "valid_min": 1e40"#)),
        (
            "e/0".to_owned(),
            [1_f32, 2.0, 3.0, 4.0]
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect(),
        ),
    ])
}

#[test]
fn a_zarr_entry_of_no_value_of_its_type_is_not_used_and_said() {
    let objects = store();
    let store = ZarrStore::open(&objects).expect("the store opens");
    let physical = |array: &str| store.read_region_physical(array, &[0..4]).expect("reads");
    assert_eq!(physical("a"), [Some(5.0), Some(6.0), Some(7.0), Some(8.0)]);
    // The absent chunk is missing, its `fill_value` being no `int16`.
    assert_eq!(
        store.read_region("b", &[0..4]).expect("reads"),
        [Some(5.0), Some(6.0), None, None]
    );
    assert_eq!(physical("b"), [Some(5.0), Some(6.0), None, None]);
    assert_eq!(
        physical("c"),
        [Some(1.0), Some(2.0), Some(3.0), Some(65535.0)]
    );
    assert_eq!(
        physical("d"),
        [Some(65535.0), Some(1.0), Some(2.0), Some(3.0)]
    );
    assert_eq!(physical("e"), [Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
    assert_eq!(
        physical("f"),
        [Some(0.0), Some(1.0), Some(-1.0), Some(-128.0)]
    );

    let found: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "cf.attribute.value-of-type")
        .map(|f| {
            assert_eq!(f.action(), ReaderAction::Ignored);
            assert_eq!(f.used(), None);
            (
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.expected().unwrap_or_default().to_string(),
                f.message().to_string(),
            )
        })
        .collect();
    let row = |var: &str, attribute: &str, value: &str, ty: &str, so: &str| {
        (
            var.to_string(),
            format!("attribute \"{attribute}\""),
            value.to_string(),
            format!("a value of {ty}"),
            format!("{attribute} {value} on the {ty} \"{var}\" is no value of its type, so {so}"),
        )
    };
    assert_eq!(
        found,
        [
            row("a", "valid_min", "40000", "int16", "it is not used"),
            row(
                "c",
                "_FillValue",
                "-1",
                "uint16",
                "no stored value matches it"
            ),
            row(
                "d",
                "_FillValue",
                "65535",
                "int16",
                "no stored value matches it"
            ),
            row("e", "valid_min", "1e40", "float32", "it is not used"),
            row("f", "valid_range", "255", "int8", "the range is not used"),
        ]
    );
    assert!(
        fieldglass_zarr::RULES
            .iter()
            .any(|r| r.id() == "cf.attribute.value-of-type")
    );
}

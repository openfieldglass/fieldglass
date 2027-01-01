//! A CF sentinel or bound a netCDF-4 file states as several `NC_STRING`s,
//! and a `scale_factor` or `add_offset` stated as a string, is no number
//! of the variable's type. The rule uses none of them, and each is one
//! ignored `cf.attribute.value-of-type` finding (#2783). Before, each was
//! passed over without a word: several strings are listed as an opaque
//! value, which the text check of #2719 did not look at, and no text
//! `scale_factor` or `add_offset` was checked at all.
//!
//! netCDF4-python 1.7.4 uses none of them either: it warns that each
//! sentinel or bound "cannot be safely cast", does no unpacking by a
//! `scale_factor` of two strings, and fails on a read by one of one string.
//!
//! `string_array_cf_attributes.nc` is built by
//! `tools/build_netcdf4_string_array_cf_attribute_fixtures.py` (provenance
//! in `tests/fixtures/NOTICE.md`): on `x` (4), the `short`s -50, 0, 1 and 2,
//! as each of `m` (`missing_value` "1", "2"), `r` (`valid_range` "0",
//! "1"), `lo` (`valid_min` "1", "2"), `hi` (`valid_max` "0", "1"), `s`
//! (`scale_factor` "0.5"), `sa` (`scale_factor` "0.5", "0.25") and `o`
//! (`add_offset` the `NC_CHAR` "10"). netCDF-C refuses to write a
//! `_FillValue` of strings on a `short`, so h5py adds one, "1" and "2", to
//! `f`, of -50, 0, 1 and -32767, netCDF's default `short` fill: that fill is
//! masked in its place, as netCDF4-python masks it.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};

const FILE: &[u8] = include_bytes!("fixtures/string_array_cf_attributes.nc");

const VARIABLES: [&str; 7] = ["m", "r", "lo", "hi", "s", "sa", "o"];

fn open() -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(FILE.to_vec()).expect("opens")).expect("lists")
}

/// No cell is masked or unpacked, raw or physical, as netCDF4-python reads
/// the sentinels and bounds and as its raw read reads the packed ones.
#[test]
fn no_string_attribute_masks_or_unpacks_a_cell() {
    let arrays = open();
    let stored = vec![Some(-50.0), Some(0.0), Some(1.0), Some(2.0)];
    for name in VARIABLES {
        let physical = arrays.read_region_physical(name, &[0..4]).expect("reads");
        assert_eq!(physical, stored, "{name} physical");
        let raw = arrays.read_region(name, &[0..4]).expect("reads");
        assert_eq!(raw, stored, "{name} raw");
    }
    let filled = vec![Some(-50.0), Some(0.0), Some(1.0), None];
    let physical = arrays.read_region_physical("f", &[0..4]).expect("reads");
    assert_eq!(physical, filled, "f physical");
    assert_eq!(
        arrays.read_region("f", &[0..4]).expect("reads"),
        filled,
        "f raw"
    );
}

/// One ignored finding per variable, in the listing's order, by name,
/// naming the attribute and why it is not used.
#[test]
fn each_string_attribute_is_one_ignored_finding() {
    let findings = open().findings();
    let got: Vec<_> = findings
        .iter()
        .map(|f| {
            (
                f.rule().id(),
                f.action(),
                f.location().variable.as_deref(),
                f.object(),
                f.found(),
                f.expected(),
                f.used(),
            )
        })
        .collect();
    let id = "cf.attribute.value-of-type";
    let ignored = ReaderAction::Ignored;
    let several = |v, a, found| {
        (
            id,
            ignored,
            Some(v),
            Some(a),
            Some(found),
            Some("numbers of short"),
            None,
        )
    };
    let packing = |v, a, found| {
        (
            id,
            ignored,
            Some(v),
            Some(a),
            Some(found),
            Some("a number"),
            None,
        )
    };
    assert_eq!(
        got,
        [
            (
                id,
                ignored,
                Some("f"),
                Some("attribute \"_FillValue\""),
                Some(r#"\"1\", \"2\""#),
                Some("numbers of short"),
                Some("-32767"),
            ),
            several("hi", "attribute \"valid_max\"", r#"\"0\", \"1\""#),
            several("lo", "attribute \"valid_min\"", r#"\"1\", \"2\""#),
            several("m", "attribute \"missing_value\"", r#"\"1\", \"2\""#),
            packing("o", "attribute \"add_offset\"", "10"),
            several("r", "attribute \"valid_range\"", r#"\"0\", \"1\""#),
            packing("s", "attribute \"scale_factor\"", "0.5"),
            packing("sa", "attribute \"scale_factor\"", r#"\"0.5\", \"0.25\""#),
        ]
    );
    let message = |v: &str| {
        findings
            .iter()
            .find(|f| f.location().variable.as_deref() == Some(v))
            .map(|f| f.message().to_string())
            .expect("listed")
    };
    assert_eq!(
        message("m"),
        r#"missing_value is stated as "\"1\", \"2\"" on the short "m", which is neither numbers of its type nor one text, so it is not used"#
    );
    assert_eq!(
        message("f"),
        r#"_FillValue is stated as "\"1\", \"2\"" on the short "f", which is neither numbers of its type nor one text, so it is not used; its default fill -32767 is masked in its place"#
    );
    assert_eq!(
        message("s"),
        r#"scale_factor is stated as the text "0.5" on the short "s", not as a number, so it is not used"#
    );
    assert_eq!(
        message("sa"),
        r#"scale_factor is stated as "\"0.5\", \"0.25\"" on the short "sa", not as a number, so it is not used"#
    );
}

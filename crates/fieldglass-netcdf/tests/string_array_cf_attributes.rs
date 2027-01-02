//! A CF sentinel or bound a netCDF-4 file states as several `NC_STRING`s is
//! no number of the variable's type: the rule does not use it, and it is one
//! ignored `cf.attribute.value-of-type` finding (#2783). A `scale_factor`
//! or `add_offset` stated as a string is no number either: neither of the
//! pair is used, so the variable is not unpacked, and it is one ignored
//! `cf.attribute.packing-type` finding. Before, each was passed over
//! without a word, and a numeric `scale_factor` beside a text `add_offset`
//! was applied alone, so `po` read as -100, 0, 2 and 4.
//!
//! netCDF4-python 1.7.4 uses none of them either: it warns that each
//! sentinel or bound "cannot be safely cast", does no unpacking by a pair
//! that holds a list of strings, and fails on a read by one of one string.
//!
//! `string_array_cf_attributes.nc` is built by
//! `tools/build_netcdf4_string_array_cf_attribute_fixtures.py` (provenance
//! in `tests/fixtures/NOTICE.md`): on `x` (4), the `short`s -50, 0, 1 and 2,
//! as each of `m` (`missing_value` "1", "2"), `r` (`valid_range` "0",
//! "1"), `lo` (`valid_min` "1", "2"), `hi` (`valid_max` "0", "1"), `s`
//! (`scale_factor` "0.5"), `sa` (`scale_factor` "0.5", "0.25"), `o`
//! (`add_offset` the `NC_CHAR` "10"), `po`, `ps` and `pl` (`scale_factor`
//! the `float` 2, and `add_offset` the `NC_CHAR` "10", the `NC_STRING`
//! "10", or the `NC_STRING`s "10", "20"), and `pt` (`scale_factor` the
//! `NC_STRING` "2", `add_offset` the `float` 10). netCDF-C refuses to
//! write a `_FillValue` of strings on a `short`, so h5py adds one, "1" and
//! "2", to `f`, of -50, 0, 1 and -32767, netCDF's default `short` fill: that
//! fill is masked in its place, as netCDF4-python masks it.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};

const FILE: &[u8] = include_bytes!("fixtures/string_array_cf_attributes.nc");

const VARIABLES: [&str; 11] = ["m", "r", "lo", "hi", "s", "sa", "o", "po", "ps", "pl", "pt"];

fn open() -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(FILE.to_vec()).expect("opens")).expect("lists")
}

/// No cell is masked or unpacked, raw or physical, as netCDF4-python reads
/// the sentinels and bounds and as it reads the pairs it does not unpack.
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
    let ignored = ReaderAction::Ignored;
    let several = |v, a, found| {
        (
            "cf.attribute.value-of-type",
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
            "cf.attribute.packing-type",
            ignored,
            Some(v),
            Some(a),
            Some(found),
            Some("a number"),
            None,
        )
    };
    let offset = "attribute \"add_offset\"";
    let scale = "attribute \"scale_factor\"";
    assert_eq!(
        got,
        [
            (
                "cf.attribute.value-of-type",
                ignored,
                Some("f"),
                Some("attribute \"_FillValue\""),
                Some(r#""1", "2""#),
                Some("numbers of short"),
                Some("-32767"),
            ),
            several("hi", "attribute \"valid_max\"", r#""0", "1""#),
            several("lo", "attribute \"valid_min\"", r#""1", "2""#),
            several("m", "attribute \"missing_value\"", r#""1", "2""#),
            packing("o", offset, "10"),
            packing("pl", offset, r#""10", "20""#),
            packing("po", offset, "10"),
            packing("ps", offset, "10"),
            packing("pt", scale, "2"),
            several("r", "attribute \"valid_range\"", r#""0", "1""#),
            packing("s", scale, "0.5"),
            packing("sa", scale, r#""0.5", "0.25""#),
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
        r#"missing_value is stated as several strings, "1" and "2", on the short "m", not as numbers of its type, so it is not used"#
    );
    assert_eq!(
        message("f"),
        r#"_FillValue is stated as several strings, "1" and "2", on the short "f", not as numbers of its type, so it is not used; its default fill -32767 is masked in its place"#
    );
    assert_eq!(
        message("s"),
        r#"scale_factor is stated as the text "0.5" on the short "s", not as a number, so the variable is not unpacked"#
    );
    assert_eq!(
        message("sa"),
        r#"scale_factor is stated as several strings, "0.5" and "0.25", on the short "sa", not as a number, so the variable is not unpacked"#
    );
    assert_eq!(
        message("po"),
        r#"add_offset is stated as the text "10" on the short "po", not as a number, so the variable is not unpacked"#
    );
}

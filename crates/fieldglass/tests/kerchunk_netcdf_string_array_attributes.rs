//! A netCDF-4 file whose CF sentinels and bounds are several `NC_STRING`s,
//! and whose `scale_factor` and `add_offset` are strings, read through
//! kerchunk 0.2.10's `SingleHdf5ToZarr` reference and against the file, and
//! through a `Session` over each (#2783).
//!
//! The reference states each list of strings as a JSON list of strings and
//! each one string as a JSON string. A `scale_factor` or `add_offset` of
//! strings is a `cf.attribute.packing-type` finding, and neither of the pair
//! is used, so `po`, `ps` and `pl`, whose `scale_factor` is 2, read as
//! stored. It leaves out `f`, whose `_FillValue`
//! of two strings h5py wrote: kerchunk fails on it and drops the variable. The store, like the file, uses none of
//! them, and reports each as one ignored `cf.attribute.value-of-type`
//! finding, where before it said nothing. netCDF4-python 1.7.4 uses none of
//! them either.
//!
//! The file is `fieldglass-netcdf/tests/fixtures/string_array_cf_attributes.nc`
//! and the reference is kerchunk's own output over it, both built by
//! `tools/build_netcdf4_string_array_cf_attribute_fixtures.py` (provenance
//! in `tests/fixtures/NOTICE.md`). The inputs are embedded with
//! `include_bytes!`, so the `wasm32-wasip1` run reads no file.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass::Session;
use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

const NAME: &str = "string_array_cf_attributes.nc";
const FILE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/string_array_cf_attributes.nc");
const REFS: &str =
    include_str!("fixtures/kerchunk_netcdf/string_array_cf_attributes.nc.kerchunk.json");

const SENTINEL: &str = "cf.attribute.value-of-type";
const PACKING: &str = "cf.attribute.packing-type";

/// Each variable, the attribute it states as strings and the rule its
/// finding cites, by name.
const STATED: [(&str, &str, &str); 11] = [
    ("hi", "valid_max", SENTINEL),
    ("lo", "valid_min", SENTINEL),
    ("m", "missing_value", SENTINEL),
    ("o", "add_offset", PACKING),
    ("pl", "add_offset", PACKING),
    ("po", "add_offset", PACKING),
    ("ps", "add_offset", PACKING),
    ("pt", "scale_factor", PACKING),
    ("r", "valid_range", SENTINEL),
    ("s", "scale_factor", PACKING),
    ("sa", "scale_factor", PACKING),
];

fn objects() -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(REFS).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(NAME, FILE.to_vec());
    objects
}

#[test]
fn the_reference_uses_no_string_attribute_and_says_so_of_each() {
    let objects = objects();
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let stored = vec![Some(-50.0), Some(0.0), Some(1.0), Some(2.0)];
    for (name, _, _) in STATED {
        let read = store.read_region_physical(name, &[0..4]).expect("reads");
        assert_eq!(read, stored, "{name}");
    }

    let findings = store.findings();
    let got: Vec<_> = findings
        .iter()
        .map(|f| {
            (
                f.rule().id(),
                f.action(),
                f.location().variable.clone().unwrap_or_default(),
                f.object().map(str::to_string),
            )
        })
        .collect();
    let expected: Vec<_> = STATED
        .iter()
        .map(|&(v, a, rule)| {
            (
                rule,
                ReaderAction::Ignored,
                v.to_string(),
                Some(format!("attribute \"{a}\"")),
            )
        })
        .collect();
    assert_eq!(got, expected);

    let m = &findings[2];
    assert_eq!(m.found(), Some(r#"["1","2"]"#));
    assert_eq!(m.expected(), Some("numbers of int16"));
    assert_eq!(m.used(), None);
    assert_eq!(
        m.message(),
        r#"missing_value is stated as several strings, "1" and "2", on the int16 "m", not as numbers of its type, so it is not used"#
    );
    let pl = &findings[4];
    assert_eq!(pl.found(), Some(r#"["10","20"]"#));
    assert_eq!(
        pl.message(),
        r#"add_offset is stated as several strings, "10" and "20", on the int16 "pl", not as a number, so the variable is not unpacked"#
    );
    let s = &findings[9];
    assert_eq!(s.found(), Some("0.5"));
    assert_eq!(s.expected(), Some("a number"));
    assert_eq!(
        s.message(),
        r#"scale_factor is stated as the text "0.5" on the int16 "s", not as a number, so the variable is not unpacked"#
    );
}

/// A host reads the same findings from a `Session` over the file and over
/// the reference.
#[test]
fn a_session_over_either_reports_each_string_attribute() {
    let expected = |with_fill: bool| -> Vec<_> {
        with_fill
            .then_some(("_FillValue", SENTINEL))
            .into_iter()
            .chain(STATED.iter().map(|&(_, a, rule)| (a, rule)))
            .map(|(a, rule)| (rule.to_string(), Some(format!("attribute \"{a}\""))))
            .collect()
    };
    let listed = |session: Session| -> Vec<_> {
        session
            .findings()
            .into_iter()
            .map(|f| (f.rule().to_string(), f.object().map(str::to_string)))
            .collect()
    };
    let file = Session::open(FILE.to_vec()).expect("the file opens");
    assert_eq!(listed(file), expected(true), "the file");
    let store = Session::open_store(objects()).expect("the reference opens");
    assert_eq!(listed(store), expected(false), "the reference");
}

//! A v2 array that states both a `fill_value` and a `_FillValue` attribute
//! (#2692).
//!
//! The Zarr v2 spec makes `fill_value` the value for "uninitialized
//! portions of the array", and the CF conventions make `_FillValue` the
//! value that marks a stored element missing. So both are honored: a
//! physical read masks the attribute's value, and a chunk the store never
//! wrote holds the `fill_value`. netCDF-C 4.9.3 reads the store so, and its
//! NCZarr writes both, always the same value. xarray 2026.7.0 masks the
//! `fill_value` whatever the attribute says, a known difference the crate
//! doc records. When the two differ the store says so, under
//! `zarr.attributes.fill-value`, naming the array and both values.
//!
//! The store is `tests/fixtures/zips/fill_value_attribute_v2.zarr.zip`
//! (`tools/build_zarr_fill_value_attribute_fixture.py`), with the oracle in
//! `tests/fixtures/NOTICE.md`. Every array is 8 elements in chunks of 4,
//! the second chunk never written.
#![cfg(feature = "zip")]
// A region of one axis is one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_zarr::{ZarrStore, ZipObjects};

const ZIPPED: &[u8] = include_bytes!("fixtures/zips/fill_value_attribute_v2.zarr.zip");

fn store() -> ZarrStore<ZipObjects<Vec<u8>>> {
    ZarrStore::open(ZipObjects::new(ZIPPED.to_vec()).expect("an archive")).expect("opens")
}

fn physical(store: &ZarrStore<ZipObjects<Vec<u8>>>, name: &str) -> Vec<Option<f64>> {
    store.read_region_physical(name, &[0..8]).expect("reads")
}

/// The stored 0, -9999, 1, 2 and then four unwritten cells of `fill`.
fn floats(fill: Option<f64>) -> Vec<Option<f64>> {
    let mut cells = vec![Some(0.0), None, Some(1.0), Some(2.0)];
    cells.extend([fill; 4]);
    cells
}

#[test]
fn the_fill_value_attribute_masks_stored_values_and_the_fill_value_fills_unwritten_chunks() {
    let store = store();
    // `v` and `text`: fill 0, `_FillValue` -9999. The stored -9999 is
    // missing and the stored 0 and the unwritten chunk, 0, are values, as
    // netCDF-C reads them. xarray reads `[nan, -9999, 1, 2, nan x 4]`.
    assert_eq!(physical(&store, "v"), floats(Some(0.0)), "v");
    assert_eq!(physical(&store, "text"), floats(Some(0.0)), "text");
    // The fill is what an unwritten chunk holds, raw.
    let raw = store.read_region("v", &[0..8]).expect("reads");
    assert_eq!(raw[1], Some(-9999.0));
    assert_eq!(raw[4..], [Some(0.0); 4]);
    assert!(!store.presents_attribute("v", "_FillValue"));
    // `agree`: both -9999, as NCZarr writes them, so the unwritten chunk is
    // missing too.
    assert_eq!(physical(&store, "agree"), floats(None), "agree");
    // `unfilled`: no fill, so an unwritten chunk is missing.
    assert_eq!(physical(&store, "unfilled"), floats(None), "unfilled");
    // `nan`: both NaN, one value, so the stored -9999 is a value.
    let mut nan = floats(None);
    nan[1] = Some(-9999.0);
    assert_eq!(physical(&store, "nan"), nan, "nan");
    // `unread`: a `_FillValue` of "none" holds no number and masks
    // nothing, which its own finding says, and the fill is no mask.
    let mut unread = floats(Some(0.0));
    unread[1] = Some(-9999.0);
    assert_eq!(physical(&store, "unread"), unread, "unread");
}

#[test]
fn an_explicit_fill_value_attribute_on_a_bool_array_masks_its_value() {
    let store = store();
    // `flag`: fill false, `_FillValue` 1, stored false, true, true, false.
    // A v2 bool's fill masks nothing and an unwritten chunk is missing
    // (#2699), but a `_FillValue` the array states is the CF statement that
    // a true is missing. xarray masks the false instead.
    assert_eq!(
        physical(&store, "flag"),
        [Some(0.0), None, None, Some(0.0), None, None, None, None]
    );
    assert_eq!(
        store.read_region("flag", &[0..8]).expect("reads"),
        [
            Some(0.0),
            Some(1.0),
            Some(1.0),
            Some(0.0),
            None,
            None,
            None,
            None
        ]
    );
}

#[test]
fn a_fill_value_and_fill_value_attribute_that_differ_are_reported_with_both_values() {
    let store = store();
    let findings: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "zarr.attributes.fill-value")
        .collect();
    let shown: Vec<_> = findings
        .iter()
        .map(|f| {
            assert_eq!(f.action(), ReaderAction::ReadAsWritten);
            (
                f.location().variable.as_deref(),
                f.object(),
                f.found(),
                f.expected(),
                f.used(),
            )
        })
        .collect();
    // Not `agree`, whose two values are one, nor `nan`, whose two are NaN;
    // not `unfilled`, whose fill is null; not `unread`, whose `_FillValue`
    // masks nothing; not `count`, whose `_FillValue` 65535 is the stored -1
    // its fill is, under `_Unsigned`.
    assert_eq!(
        shown,
        [
            (
                Some("flag"),
                Some("flag/.zarray"),
                Some("false"),
                Some("1"),
                Some("1")
            ),
            (
                Some("text"),
                Some("text/.zarray"),
                Some("0"),
                Some("-9999"),
                Some("-9999")
            ),
            (
                Some("v"),
                Some("v/.zarray"),
                Some("0"),
                Some("-9999"),
                Some("-9999")
            ),
        ]
    );
    assert_eq!(
        findings[2].message(),
        "the fill_value 0 in \"v/.zarray\" of the float32 \"v\" is not its _FillValue \
         attribute, -9999; a physical read masks -9999, as netCDF-C reads the two, and a \
         chunk the store never wrote holds the fill_value, where xarray masks 0 and reads \
         -9999 as a value"
    );
    // A text `_FillValue` is named as written, and read as its number.
    assert!(
        findings[1]
            .message()
            .contains("is not its _FillValue attribute, \"-9999\"; a physical read masks -9999"),
        "{}",
        findings[1].message()
    );
    // A bool's unwritten chunk is missing, not its fill (#2699).
    assert_eq!(
        findings[0].message(),
        "the fill_value false in \"flag/.zarray\" of the bool \"flag\" is not its _FillValue \
         attribute, 1; a physical read masks 1, as netCDF-C reads the two, where xarray masks \
         false and reads 1 as a value"
    );
}

/// `unread`'s `_FillValue` is listed only as the text that holds no
/// number (#2719).
#[test]
fn a_fill_value_attribute_that_masks_nothing_is_said_once() {
    let store = store();
    let unread: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.location().variable.as_deref() == Some("unread"))
        .map(|f| (f.rule().id(), f.action()))
        .collect();
    assert_eq!(
        unread,
        [("cf.attribute.value-of-type", ReaderAction::Ignored)]
    );
}

#[test]
fn an_unsigned_fill_value_attribute_is_compared_as_the_stored_value_it_stands_for() {
    let store = store();
    // `count`: `_Unsigned` int16, fill -1, `_FillValue` 65535, which is the
    // stored -1. The stored -1 and the unwritten chunk are missing.
    assert_eq!(
        physical(&store, "count"),
        [
            None,
            Some(0.0),
            Some(1.0),
            Some(2.0),
            None,
            None,
            None,
            None
        ]
    );
    assert!(
        store
            .findings()
            .iter()
            .all(|f| f.location().variable.as_deref() != Some("count")
                || f.rule().id() != "zarr.attributes.fill-value")
    );
}

/// A crafted `_FillValue` of many numbers, or a long text, gives a finding
/// of a bounded size: at most four values, and a long text by its length.
#[test]
fn a_huge_fill_value_attribute_gives_a_short_finding() {
    use fieldglass_core::bytes::MemoryObjects;
    let zarray = br#"{"zarr_format":2,"shape":[4],"chunks":[4],"dtype":"<f4","compressor":null,"fill_value":0.0,"filters":null,"order":"C"}"#;
    let many: Vec<String> = (1..=100_000).map(|n| n.to_string()).collect();
    let padded = format!("5{}", " ".repeat(100));
    let objects = MemoryObjects::from_iter([
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("many/.zarray".to_string(), zarray.to_vec()),
        (
            "many/.zattrs".to_string(),
            format!(r#"{{"_FillValue":[{}]}}"#, many.join(",")).into_bytes(),
        ),
        ("padded/.zarray".to_string(), zarray.to_vec()),
        (
            "padded/.zattrs".to_string(),
            serde_json::json!({ "_FillValue": padded })
                .to_string()
                .into_bytes(),
        ),
    ]);
    let store = ZarrStore::open(objects).expect("opens");
    let findings: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "zarr.attributes.fill-value")
        .collect();
    let [many, padded] = &findings[..] else {
        panic!("two findings, not {findings:?}");
    };
    assert_eq!(many.used(), Some("1, 2, 3, 4 and 99996 more"));
    assert!(many.message().len() < 400, "{}", many.message());
    assert_eq!(padded.used(), Some("5"));
    assert!(
        padded
            .message()
            .contains("_FillValue attribute, a text of 101 characters;"),
        "{}",
        padded.message()
    );
}

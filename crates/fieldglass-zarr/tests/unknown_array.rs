//! A read of an array the store does not hold is the caller's request,
//! `NoSuchArray`, not `Parse`, which says the store is damaged (#2697).
//! An array the store names but left out is the store's, refused for its
//! cause as `LeftOut::refusal` gives it: `Parse` for a document that does
//! not read, `UnsupportedSection` for a type this build does not read. Read
//! through `ArraySource`, and `chunk_keys`, as a host reads it.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ArraySource, LeftOutCause};
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::ZarrStore;

const ZARRAY: &str = r#"{"zarr_format": 2, "shape": [2], "chunks": [2],
    "dtype": "<i2", "fill_value": 0, "compressor": null, "filters": null, "order": "C"}"#;
const NOT_METADATA: &str = r#"{"zarr_format": 2, "shape": [2], "chunks": [2],
    "dtype": "<q9", "fill_value": 0, "compressor": null, "filters": null, "order": "C"}"#;

/// A complex dtype, which the Zarr v2 spec defines and this crate does not
/// read.
const WIDE: &str = r#"{"zarr_format": 2, "shape": [2], "chunks": [2],
    "dtype": "<c16", "fill_value": 0, "compressor": null, "filters": null, "order": "C"}"#;

fn store() -> ZarrStore<MemoryObjects> {
    ZarrStore::open(MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("v/.zarray", ZARRAY.as_bytes().to_vec()),
        ("bad/.zarray", NOT_METADATA.as_bytes().to_vec()),
        ("notjson/.zarray", b"{not json".to_vec()),
        ("wide/.zarray", WIDE.as_bytes().to_vec()),
    ]))
    .expect("the store opens")
}

#[test]
fn a_read_of_an_array_the_store_does_not_hold_is_the_callers() {
    let store = store();
    assert!(store.read_region("v", &[0..2]).is_ok());
    for err in [
        store.read_region("nothing", &[0..1]).unwrap_err(),
        store.read_region_physical("nothing", &[0..1]).unwrap_err(),
        store.chunk_keys("nothing", &[0..1]).unwrap_err(),
    ] {
        match err.kind() {
            FieldglassError::NoSuchArray { name, .. } => assert_eq!(name, "nothing"),
            other => panic!("not NoSuchArray: {other:?}"),
        }
        assert_eq!(err.to_string(), r#"no array is called "nothing""#);
    }
}

#[test]
fn a_read_of_an_array_the_store_left_out_is_refused_for_its_cause() {
    let store = store();
    let left_out = store.left_out();
    let cause = |name: &str| {
        left_out
            .iter()
            .find(|l| l.name == name)
            .unwrap_or_else(|| panic!("{name} left out: {left_out:?}"))
            .clone()
    };
    let damaged = cause("notjson");
    assert!(
        matches!(damaged.cause, LeftOutCause::UnreadableDocument { .. }),
        "{damaged:?}"
    );
    let wide = cause("wide");
    assert!(
        matches!(wide.cause, LeftOutCause::UnsupportedDtype { .. }),
        "{wide:?}"
    );
    for (entry, is_damage) in [(&damaged, true), (&wide, false)] {
        for err in [
            store.read_region(&entry.name, &[0..1]).unwrap_err(),
            store.chunk_keys(&entry.name, &[0..1]).unwrap_err(),
        ] {
            if is_damage {
                assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err}");
            } else {
                assert!(
                    matches!(err.kind(), FieldglassError::UnsupportedSection(_)),
                    "{err}"
                );
            }
            assert_eq!(err.to_string(), entry.refusal().to_string());
        }
    }
}

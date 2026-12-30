//! A read of an array the store does not hold is the caller's request,
//! `InvalidRequest`, not `Parse`, which says the store is damaged (#2697).
//! An array the store names but left out, because its metadata does not
//! read, is still refused with the store's reason, as `Parse`: that one is
//! the store's. Read through `ArraySource`, as a host reads it.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::ZarrStore;

const ZARRAY: &str = r#"{"zarr_format": 2, "shape": [2], "chunks": [2],
    "dtype": "<i2", "fill_value": 0, "compressor": null, "filters": null, "order": "C"}"#;
const NOT_METADATA: &str = r#"{"zarr_format": 2, "shape": [2], "chunks": [2],
    "dtype": "<q9", "fill_value": 0, "compressor": null, "filters": null, "order": "C"}"#;

fn store() -> ZarrStore<MemoryObjects> {
    ZarrStore::open(MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("v/.zarray", ZARRAY.as_bytes().to_vec()),
        ("bad/.zarray", NOT_METADATA.as_bytes().to_vec()),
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
    ] {
        match err.kind() {
            FieldglassError::InvalidRequest { detail, .. } => {
                assert_eq!(detail, "this store holds no readable array \"nothing\"");
            }
            other => panic!("not InvalidRequest: {other:?}"),
        }
    }
}

#[test]
fn a_read_of_an_array_the_store_left_out_is_the_stores() {
    let store = store();
    assert!(
        store.left_out().iter().any(|l| l.name == "bad"),
        "{:?}",
        store.left_out()
    );
    let err = store.read_region("bad", &[0..1]).unwrap_err();
    match err.kind() {
        FieldglassError::Parse(said) => {
            assert!(
                said.starts_with("this store holds no readable array \"bad\": "),
                "{said}"
            );
        }
        other => panic!("not Parse: {other:?}"),
    }
}

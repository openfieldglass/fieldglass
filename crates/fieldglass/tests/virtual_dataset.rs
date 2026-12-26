//! An HDF5 virtual dataset, through `Session` (#2389, #2444).
//!
//! `hdf5_virtual_dataset.h5` (provenance in the NetCDF fixtures'
//! `NOTICE.md`, built by `tools/build_hdf5_virtual_dataset_fixture.py`)
//! holds `mosaic`, a virtual dataset whose halves map `west` and `east` in
//! the same file, beside `field`, which reads, on the same `y` and `x`.
//! Embedded so the `wasm32-wasip1` run reads it.
//!
//! The listing reads each dataset's layout, so `mosaic` is listed, marked
//! unreadable with the `virtual_dataset` code, and named in `undecodable`
//! with the refusal a read of it returns (#2444). Before, it was listed as
//! readable and only a read said it is virtual.

use fieldglass::{DecodeOptions, LeftOutCause, Selection, Session};

const VIRTUAL: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_virtual_dataset.h5");

/// What a read of `mosaic` returns, and what the listing names it with.
const REFUSAL: &str = "unsupported: HDF5 virtual dataset layout (class 3) is not read";

#[test]
fn a_virtual_dataset_is_listed_unreadable_and_its_read_names_the_layout() {
    let session = Session::open(VIRTUAL.to_vec()).expect("opens");
    let variables = session.variables();
    let names: Vec<&str> = variables.iter().map(|v| v.name.as_str()).collect();
    // Still listed, so every index is as it was.
    assert_eq!(names, ["east", "field", "mosaic", "west"]);
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    let undecodable = session.undecodable();
    assert_eq!(undecodable.len(), 1, "{undecodable:?}");
    assert_eq!(undecodable[0].name, "mosaic");
    assert_eq!(undecodable[0].cause, LeftOutCause::VirtualDataset);
    assert_eq!(undecodable[0].reason, REFUSAL);
    assert_eq!(undecodable[0].tracking_issue, None, "no issue tracks it");
    // The host is not offered it to draw: its entry says why, and no other
    // entry is marked.
    for v in &variables {
        match v.name.as_str() {
            "mosaic" => {
                let unreadable = v.unreadable.as_ref().expect("mosaic is marked");
                assert_eq!(unreadable.cause, LeftOutCause::VirtualDataset);
                assert_eq!(unreadable.reason, REFUSAL);
            }
            other => assert!(v.unreadable.is_none(), "{other} reads"),
        }
    }
    let read = |name: &str| {
        let v = variables.iter().find(|v| v.name == name).expect("listed");
        session.decode_slice(
            v.index,
            v.default_y_dim,
            v.default_x_dim,
            &Selection::new(),
            &DecodeOptions::default(),
        )
    };
    // The field beside it reads, on the same axes.
    let field = read("field").expect("field reads");
    assert_eq!(field.stats.min, Some(50.0));
    let err = read("mosaic").expect_err("a virtual layout is not read");
    assert_eq!(err.code(), "unsupported", "{err:?}");
    assert!(err.message().starts_with(REFUSAL), "{}", err.message());
}

/// The code crosses the wire as `virtual_dataset`, with no payload.
#[test]
fn the_code_is_virtual_dataset_on_the_wire() {
    let session = Session::open(VIRTUAL.to_vec()).expect("opens");
    let wire = serde_json::to_value(session.undecodable()).expect("serializes");
    assert_eq!(
        wire[0]["cause"],
        serde_json::json!({"code": "virtual_dataset"})
    );
}

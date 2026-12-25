//! An HDF5 virtual dataset, through `Session` (#2389).
//!
//! `hdf5_virtual_dataset.h5` (provenance in the NetCDF fixtures'
//! `NOTICE.md`, built by `tools/build_hdf5_virtual_dataset_fixture.py`)
//! holds `mosaic`, a virtual dataset whose halves map `west` and `east` in
//! the same file, beside `field`, which reads, on the same `y` and `x`.
//! Embedded so the `wasm32-wasip1` run reads it.
//!
//! The listing reads no dataset's layout unless its filter pipeline may be
//! refused, so `mosaic` is listed as a variable and named in no list, and
//! only a read of it says it is virtual. Naming it in `undecodable` with the
//! `virtual_dataset` code is the listing's to do, in the HDF5 walk.

use fieldglass::{DecodeOptions, Selection, Session};

const VIRTUAL: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_virtual_dataset.h5");

#[test]
fn a_virtual_dataset_is_listed_and_its_read_names_the_layout() {
    let session = Session::open(VIRTUAL.to_vec()).expect("opens");
    let variables = session.variables();
    let names: Vec<&str> = variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["east", "field", "mosaic", "west"]);
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    assert!(
        session.undecodable().is_empty(),
        "{:?}",
        session.undecodable()
    );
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
    assert!(
        err.message()
            .starts_with("unsupported: HDF5 virtual dataset layout (class 3) is not read"),
        "{}",
        err.message()
    );
}

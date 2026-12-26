//! An HDF5 dataset whose values are stored in external files, through
//! `Session` and the NetCDF reader (#2444).
//!
//! `hdf5_external_storage.h5` (provenance in the NetCDF fixtures'
//! `NOTICE.md`, built by `tools/build_hdf5_external_storage_fixture.py`)
//! holds `outside`, whose values libhdf5 reads from the external file
//! `hdf5_external_storage.bin`, which is not committed, beside `field`,
//! which reads, on the same `y` and `x`. Embedded so the `wasm32-wasip1` run
//! reads it.
//!
//! The layout of such a dataset is contiguous with no address, which a read
//! took for storage nothing was written to: `outside` was drawn as 24 zeros,
//! its fill value. It is now listed unreadable, named in `undecodable`, and
//! every read and plan of it is refused.

use fieldglass::{DecodeOptions, LeftOutCause, Selection, Session};

const EXTERNAL: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_external_storage.h5");

/// What a read of `outside` returns, and what the listing names it with.
const REFUSAL: &str = "unsupported: HDF5 dataset values stored in external files are not read";

#[test]
fn a_dataset_in_external_files_is_listed_unreadable_and_its_read_is_refused() {
    let session = Session::open(EXTERNAL.to_vec()).expect("opens");
    let variables = session.variables();
    let names: Vec<&str> = variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["field", "outside"]);
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    let undecodable = session.undecodable();
    assert_eq!(undecodable.len(), 1, "{undecodable:?}");
    assert_eq!(undecodable[0].name, "outside");
    assert_eq!(undecodable[0].cause, LeftOutCause::Unsupported);
    assert_eq!(undecodable[0].reason, REFUSAL);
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
    let outside = variables
        .iter()
        .find(|v| v.name == "outside")
        .expect("listed");
    let unreadable = outside.unreadable.as_ref().expect("outside is marked");
    assert_eq!(unreadable.cause, LeftOutCause::Unsupported);
    assert!(
        variables
            .iter()
            .find(|v| v.name == "field")
            .is_some_and(|v| v.unreadable.is_none())
    );
    let field = read("field").expect("field reads");
    assert_eq!(field.stats.min, Some(50.0));
    // Read, not drawn as its fill value.
    let err = read("outside").expect_err("values in other files are not read");
    assert_eq!(err.code(), "unsupported", "{err:?}");
    assert!(err.message().starts_with(REFUSAL), "{}", err.message());
}

/// The reader's own calls refuse it as the read does: the raw decode, the
/// fetch plan, which would have planned no bytes, and the storage
/// description, which would have called it unallocated.
#[test]
fn the_reader_refuses_its_decode_plan_and_storage() {
    let reader = fieldglass::netcdf::NetcdfReader::from_bytes(EXTERNAL.to_vec()).expect("opens");
    let (_, unread) = reader.hdf5_metadata_with_unread().expect("lists");
    let named = unread.undecodable();
    assert_eq!(named.len(), 1, "{named:?}");
    let index = named[0].decode_index;
    let refused = |got: Result<(), fieldglass_core::FieldglassError>| {
        let e = got.expect_err("refused");
        assert_eq!(e.to_string(), REFUSAL);
    };
    refused(reader.decode_variable_raw(index).map(drop));
    refused(reader.fetch_plan(index).map(drop));
    refused(reader.variable_storage(index).map(drop));
}

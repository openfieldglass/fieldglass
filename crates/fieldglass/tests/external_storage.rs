//! An HDF5 dataset whose values are stored in external files, through
//! `Session` and the NetCDF reader (#2444).
//!
//! `hdf5_external_storage.h5` (provenance in the NetCDF fixtures'
//! `NOTICE.md`, built by `tools/build_hdf5_external_storage_fixture.py`)
//! holds `outside`, whose values libhdf5 reads from an external file that is
//! not committed, `unwritten`, external with a fill value of 7 and never
//! written, the coordinate `z`, external too, the text `names`, external
//! too, and the text `packed_names`, LZF-compressed, beside `field` and
//! `layered`, which read. Embedded so the
//! `wasm32-wasip1` run reads it.
//!
//! The layout of such a dataset is contiguous with no address, which a read
//! took for storage nothing was written to: `outside` was drawn as 24 zeros,
//! its fill value. It is now listed unreadable with the `external_storage`
//! code, named in `undecodable`, and every read and plan of it is refused.

use fieldglass::{DecodeOptions, LeftOutCause, Selection, Session};

const EXTERNAL: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_external_storage.h5");

/// What a read of an external dataset returns, and what the listing names
/// it with.
const REFUSAL: &str = "unsupported: HDF5 dataset values stored in external files are not read";

#[test]
fn a_dataset_in_external_files_is_listed_unreadable_and_its_read_is_refused() {
    let session = Session::open(EXTERNAL.to_vec()).expect("opens");
    let variables = session.variables();
    let names: Vec<&str> = variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["field", "layered", "outside", "unwritten"]);
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    // The coordinate `z` is named too. The text `names` and `packed_names`
    // are not, neither for external storage nor for LZF, since a read
    // refuses each as text first, and each is listed as text.
    let undecodable = session.undecodable();
    let named: Vec<&str> = undecodable.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(named, ["outside", "unwritten", "z"], "{undecodable:?}");
    for u in &undecodable {
        assert_eq!(u.cause, LeftOutCause::ExternalStorage, "{}", u.name);
        assert_eq!(u.reason, REFUSAL, "{}", u.name);
    }
    let undrawable = session.undrawable();
    for name in ["names", "packed_names"] {
        let text = undrawable
            .iter()
            .find(|u| u.name == name)
            .expect("undrawable");
        assert_eq!(text.cause, LeftOutCause::Text, "{name}");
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
    for v in &variables {
        match v.name.as_str() {
            "outside" | "unwritten" => {
                let unreadable = v.unreadable.as_ref().expect("marked");
                assert_eq!(unreadable.cause, LeftOutCause::ExternalStorage);
                // Read, not drawn as its fill value: zero for `outside`, 7
                // for `unwritten`, which was never written.
                let err = read(&v.name).expect_err("values in other files are not read");
                assert_eq!(err.code(), "unsupported", "{err:?}");
                assert!(err.message().starts_with(REFUSAL), "{}", err.message());
            }
            other => assert!(v.unreadable.is_none(), "{other} reads"),
        }
    }
    let field = read("field").expect("field reads");
    assert_eq!(field.stats.min, Some(50.0));
}

/// A variable on the external coordinate `z` reads, and its `z` axis comes
/// back without coordinates, as an axis whose coordinate array is not read.
#[test]
fn a_field_on_an_external_coordinate_reads_and_its_axis_has_no_values() {
    let session = Session::open(EXTERNAL.to_vec()).expect("opens");
    let variables = session.variables();
    let layered = variables
        .iter()
        .find(|v| v.name == "layered")
        .expect("listed");
    let axis = session.axis_values(layered.index, 0).expect("an axis");
    assert_eq!(axis.dimension, "z");
    assert_eq!(axis.length, 2);
    assert_eq!(axis.coordinates, None);
    // `y` beside it is read.
    let y = session.axis_values(layered.index, 1).expect("an axis");
    assert_eq!(y.coordinates, Some(vec![0.0, 1.0, 2.0, 3.0]));
    let slice = session
        .decode_slice(
            layered.index,
            layered.default_y_dim,
            layered.default_x_dim,
            // Its second step, chosen by index, since `z` has no values.
            &Selection::new().with_index("z", 1),
            &DecodeOptions::default(),
        )
        .expect("layered reads");
    assert_eq!(slice.stats.min, Some(206.0));
}

/// The reader's own calls refuse it as the read does: the raw decode, the
/// fetch plan, which would have planned no bytes, and the storage
/// description, which would have called it unallocated. The text `names`
/// is refused as text, as the listing says.
#[test]
fn the_reader_refuses_its_decode_plan_and_storage() {
    let reader = fieldglass::netcdf::NetcdfReader::from_bytes(EXTERNAL.to_vec()).expect("opens");
    let (meta, unread) = reader.hdf5_metadata_with_unread().expect("lists");
    let named = unread.undecodable();
    assert_eq!(named.len(), 3, "{named:?}");
    let refused = |got: Result<(), fieldglass_core::FieldglassError>, why: &str| {
        let e = got.expect_err("refused");
        assert!(e.to_string().starts_with(why), "{e}");
    };
    for u in named {
        let index = u.decode_index;
        refused(reader.decode_variable_raw(index).map(drop), REFUSAL);
        refused(reader.fetch_plan(index).map(drop), REFUSAL);
        refused(reader.variable_storage(index).map(drop), REFUSAL);
    }
    for name in ["names", "packed_names"] {
        let text = meta
            .variables
            .iter()
            .find(|v| v.name == name)
            .expect("listed");
        refused(
            reader.decode_variable_raw(text.decode_index).map(drop),
            "unsupported: HDF5 string dataset holds text",
        );
    }
}

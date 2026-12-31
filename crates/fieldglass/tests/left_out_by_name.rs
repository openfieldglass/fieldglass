//! A name lookup of an array the file holds and this build left out refuses
//! it for its cause, as every reader's read of it does, and not as a name no
//! array has (#2729).
//!
//! `Session::variable` and the name-keyed `line_through` and `axis_values`
//! searched only the variables, so they called `station_info` in
//! `netcdf4_unsupported_type.nc` absent, `no_such_variable`, while
//! `Session::left_out` named it and the reader refused it as `unsupported`.
//! Each refusal here is compared with the reader's own, converted as every
//! reader error is.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass::{
    DecodeOptions, Dtype, Error, MemoryObjects, Selection, Session, axis_values, line_through,
    variable_named,
};
use fieldglass_core::array::ArraySource;

const UNSUPPORTED_TYPE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unsupported_type.nc");

/// A Zarr v2 array document of `dtype` and `shape`.
fn zarray(dtype: &str, shape: &str) -> Vec<u8> {
    format!(
        r#"{{"zarr_format":2,"shape":{shape},"chunks":{shape},"dtype":"{dtype}","compressor":null,"fill_value":0,"order":"C","filters":null}}"#
    )
    .into_bytes()
}

/// A v2 store holding a readable 2-D `v`, a `<c16` `wide` (a dtype the v2
/// spec defines and this build does not read), a `notjson` whose `.zarray`
/// does not parse, a nested `<c16` `g/deep`, and a `t` both readable (`a/t`)
/// and left out (`b/t`).
fn store_objects() -> MemoryObjects {
    let group = br#"{"zarr_format":2}"#.to_vec();
    MemoryObjects::from_iter([
        (".zgroup".to_string(), group.clone()),
        ("v/.zarray".to_string(), zarray("<f4", "[2,2]")),
        ("wide/.zarray".to_string(), zarray("<c16", "[2,2]")),
        ("notjson/.zarray".to_string(), b"{not json".to_vec()),
        ("g/.zgroup".to_string(), group.clone()),
        ("g/deep/.zarray".to_string(), zarray("<c16", "[2,2]")),
        ("a/.zgroup".to_string(), group.clone()),
        ("a/t/.zarray".to_string(), zarray("<f4", "[2,2]")),
        ("b/.zgroup".to_string(), group),
        ("b/t/.zarray".to_string(), zarray("<c16", "[2,2]")),
    ])
}

/// What the reader's own read of `name`, over the 2-D arrays the store
/// holds, refuses with, as the `fieldglass` crate converts it.
fn read_refusal(source: &dyn ArraySource, name: &str) -> Error {
    Error::from(
        source
            .read_region(name, &[0..1, 0..1])
            .expect_err("a left-out array does not read"),
    )
}

fn netcdf_arrays() -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(UNSUPPORTED_TYPE.to_vec()).expect("reader"))
        .expect("arrays")
}

fn assert_same(what: &str, got: &Error, want: &Error) {
    assert_eq!(got.code(), want.code(), "{what}: {got:?} / {want:?}");
    assert_eq!(got.message(), want.message(), "{what}");
}

/// `station_info` (compound) and `visits` (vlen) are refused as the NetCDF
/// reader refuses them, `unsupported` with its reason, through
/// `Session::variable` and the hidden `variable_named` a host without a
/// `Session` calls.
#[test]
fn a_netcdf_dataset_left_out_is_refused_for_its_cause() {
    let session = Session::open(UNSUPPORTED_TYPE.to_vec()).expect("opens");
    let left: Vec<String> = session.left_out().into_iter().map(|l| l.name).collect();
    assert_eq!(left, ["station_info", "visits"]);
    let arrays = netcdf_arrays();
    let entries = arrays.left_out();
    for name in ["station_info", "visits"] {
        // The reader reads one dimension: its refusal is of the name, not
        // the region, as it is checked first.
        let want = Error::from(
            arrays
                .read_region(name, &[0..1])
                .expect_err("a left-out dataset does not read"),
        );
        assert_eq!(want.code(), "unsupported", "{want:?}");
        assert!(
            want.message().contains(&format!("\"{name}\" was left out")),
            "{want}"
        );
        for (via, got) in [
            ("Session::variable", session.variable(name)),
            ("anchored", session.variable(&format!("/{name}"))),
            (
                "variable_named",
                variable_named(&session.variables(), &entries, name),
            ),
        ] {
            assert_same(&format!("{via} {name}"), &got.expect_err(name), &want);
        }
    }
    // A name the file does not hold stays absent.
    for absent in ["nothing", "station", "/visits/x", "info", ""] {
        let err = session.variable(absent).expect_err(absent);
        assert_eq!(err.code(), "no_such_variable", "{absent:?}: {err:?}");
    }
}

/// A Zarr store's `<c16` array is `unsupported` and one whose `.zarray` does
/// not parse is `decode`, each as the store's read refuses it, found by its
/// whole name, from the root, and, nested, by its end.
#[test]
fn a_zarr_array_left_out_is_refused_for_its_cause() {
    let session = Session::open_store(store_objects()).expect("opens");
    let store = fieldglass_zarr::ZarrStore::open(store_objects()).expect("opens");
    for (name, asked, code) in [
        ("wide", "wide", "unsupported"),
        ("wide", "/wide", "unsupported"),
        ("notjson", "notjson", "decode"),
        ("g/deep", "g/deep", "unsupported"),
        ("g/deep", "deep", "unsupported"),
        ("g/deep", "/g/deep", "unsupported"),
        ("b/t", "b/t", "unsupported"),
    ] {
        let want = read_refusal(&store, name);
        assert_eq!(want.code(), code, "{name}: {want:?}");
        let got = session.variable(asked).expect_err(asked);
        assert_same(asked, &got, &want);
    }
    // The readable ones still answer.
    assert_eq!(session.variable("v").expect("listed").name, "v");
    assert_eq!(session.variable("a/t").expect("listed").name, "a/t");
    // `t` is the end of a readable and a left-out array, so either could be
    // the one meant: refused with both, readable first.
    let err = session.variable("t").expect_err("ambiguous");
    let Error::AmbiguousVariable { candidates, .. } = &err else {
        panic!("not ambiguous: {err:?}");
    };
    assert_eq!(candidates, &["a/t", "b/t"]);
    // Not a name of anything, or a path from the root to a nested one.
    for absent in ["/deep", "/t", "c16", "g", "nothing"] {
        let err = session.variable(absent).expect_err(absent);
        assert_eq!(err.code(), "no_such_variable", "{absent:?}: {err:?}");
    }
}

/// `axis_values` and `line_through`, keyed by name, refuse a left-out array
/// for its cause and any other unlisted name as `no_such_variable`, the
/// refusals `Session::variable` gives.
#[test]
fn the_name_keyed_reads_refuse_as_variable_does() {
    let opts = DecodeOptions::new(Dtype::Auto);
    let arrays = netcdf_arrays();
    let store = fieldglass_zarr::ZarrStore::open(store_objects()).expect("opens");
    let netcdf_want = Error::from(
        arrays
            .read_region("station_info", &[0..1])
            .expect_err("left out"),
    );
    let cases: [(&dyn ArraySource, &str, Error); 5] = [
        (&arrays, "station_info", netcdf_want),
        (&store, "wide", read_refusal(&store, "wide")),
        (&store, "notjson", read_refusal(&store, "notjson")),
        (&store, "nothing", Error::no_such_variable("nothing")),
        // Matched by whole name only: `deep` is the end of the left-out
        // `g/deep`, and these calls do not take the end of a name.
        (&store, "deep", Error::no_such_variable("deep")),
    ];
    for (source, name, want) in cases {
        for (via, got) in [
            ("axis_values", axis_values(source, name, 0).map(|_| ())),
            (
                "line_through",
                line_through(source, name, 0, &Selection::new(), &opts).map(|_| ()),
            ),
        ] {
            assert_same(&format!("{via} {name}"), &got.expect_err(name), &want);
        }
    }
    // A coordinate is listed by the source but is no variable.
    assert_eq!(
        axis_values(&arrays, "time", 0)
            .expect_err("a coordinate")
            .code(),
        "no_such_variable"
    );
}

/// A left-out array's whole name is that array, even when it is also the end
/// of a readable one's path: a root `t` this build does not read, beside a
/// readable `g/t`, is refused for its cause, and `g/t` is not picked for it.
#[test]
fn a_whole_left_out_name_wins_over_the_end_of_a_readable_one() {
    let objects = || {
        let group = br#"{"zarr_format":2}"#.to_vec();
        MemoryObjects::from_iter([
            (".zgroup".to_string(), group.clone()),
            ("t/.zarray".to_string(), zarray("<c16", "[2,2]")),
            ("g/.zgroup".to_string(), group),
            ("g/t/.zarray".to_string(), zarray("<f4", "[2,2]")),
        ])
    };
    let session = Session::open_store(objects()).expect("opens");
    let store = fieldglass_zarr::ZarrStore::open(objects()).expect("opens");
    let want = read_refusal(&store, "t");
    assert_eq!(want.code(), "unsupported", "{want:?}");
    for asked in ["t", "/t"] {
        assert_same(asked, &session.variable(asked).expect_err(asked), &want);
    }
    assert_eq!(session.variable("g/t").expect("listed").name, "g/t");
}

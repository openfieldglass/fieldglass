//! A coordinate's values keep a fill value the container only presents, as
//! placement keeps them (#2796, after #1305).
//!
//! A Zarr v2 array's `fill_value` is presented as its `_FillValue` when its
//! attributes state none, as xarray reads a data array. zarr-python writes
//! one for every array, and kerchunk writes a plain HDF5 dataset's default
//! fill of 0 there, so on a coordinate it says nothing about which values
//! are missing: CF §2.5.1 allows a coordinate variable no missing data.
//! Placement masks a coordinate only by the fill values it states (owner
//! decision on #1305, 2026-10-23), and the axis values a host labels a
//! slice with, and the coordinates a variable is held at, now read it the
//! same way. A `_FillValue` or `missing_value` the coordinate states still
//! masks.
//!
//! `plain_hdf5_coordinates.h5` and its reference are built by
//! `tools/build_kerchunk_hdf5_default_fill_fixture.py` (provenance in
//! `tests/fixtures/NOTICE.md`). The inputs are embedded with
//! `include_bytes!`, so the `wasm32-wasip1` run reads no file. The Zarr
//! stores are built here.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A region of one axis is one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass::{AxisValues, DecodeOptions, MemoryObjects, Selection, Session};
use fieldglass_core::array::ArraySource;
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

const NAME: &str = "plain_hdf5_coordinates.h5";
const FILE: &[u8] = include_bytes!("fixtures/kerchunk_netcdf/plain_hdf5_coordinates.h5");
const REFS: &str = include_str!("fixtures/kerchunk_netcdf/plain_hdf5_coordinates.h5.kerchunk.json");

/// The reference, with the file under the template's name.
fn objects() -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(REFS).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(NAME, FILE.to_vec());
    objects
}

/// The position of a variable in `Session::variables`.
fn variable(session: &Session, name: &str) -> u32 {
    session
        .variables()
        .iter()
        .position(|v| v.name == name)
        .map(|i| i as u32)
        .unwrap_or_else(|| panic!("{name} is renderable"))
}

/// `variable`'s axis `dim`, through the file and through its reference.
fn both(variable_name: &str, dim: u32) -> [AxisValues; 2] {
    let file = Session::open(FILE.to_vec()).expect("the file opens");
    let reference = Session::open_store(objects()).expect("the reference opens");
    [&file, &reference].map(|session| {
        session
            .axis_values(variable(session, variable_name), dim)
            .expect("an axis")
    })
}

#[test]
fn a_dimension_scale_keeps_its_zero_through_a_reference_as_through_the_file() {
    // The review's case: `x` is `arange(100)`, int64, with no fill set, so
    // the reference's `fill_value` is HDF5's default 0, and `lat` is on
    // `x, x`. Through the file `x` reads 0 to 99, as netCDF4-python and
    // xarray read it; xarray through the reference reads its 0 as NaN.
    let whole: Vec<f64> = (0..100).map(f64::from).collect();
    for dim in 0..2 {
        let [file, reference] = both("lat", dim);
        assert_eq!(
            file.coordinates.as_ref(),
            Some(&whole),
            "the file, dim {dim}"
        );
        assert_eq!(file, reference, "dim {dim}");
    }
    // A line along it carries the same coordinates.
    let reference = Session::open_store(objects()).expect("the reference opens");
    let tas = variable(&reference, "tas");
    let along = Selection::new().with_index("time", 0).with_index("y", 0);
    let line = reference
        .decode_line(tas, 2, &along, &DecodeOptions::default())
        .expect("a line");
    assert_eq!(line.coordinates, Some(whole));
    assert_eq!(line.coordinates_with_gaps, None);

    // The array's own read still masks it, as the reference states and its
    // `zarr.reference.fill-value` finding says.
    let objects = objects();
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let read = store.read_region_physical("x", &[0..3]).expect("reads");
    assert_eq!(read, [None, Some(1.0), Some(2.0)]);
    let mut listed: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "zarr.reference.fill-value")
        .filter_map(|f| f.location().variable.clone())
        .collect();
    listed.sort();
    assert_eq!(listed, ["lat", "tas", "x", "y"]);
}

#[test]
fn a_missing_value_the_coordinate_states_still_masks_it() {
    // `y` is 0, 1, -999, 3 with a `missing_value` of -999, which kerchunk
    // keeps as an attribute: both paths mask -999 and keep the 0.
    let [file, reference] = both("tas", 1);
    assert_eq!(file.coordinates, None);
    let gaps = file.coordinates_with_gaps.as_ref().expect("some values");
    assert_eq!(gaps.values, [0.0, 1.0, 0.0, 3.0]);
    assert_eq!(gaps.mask, [1, 1, 0, 1]);
    assert_eq!(file, reference);
}

#[test]
fn a_dated_time_has_no_fill_value_through_a_reference() {
    // The control: kerchunk writes no `fill_value` for a dataset whose
    // `units` count time since a date, so `time` kept its 0 on master too.
    let [file, reference] = both("tas", 0);
    assert_eq!(file.coordinates, Some(vec![0.0, 6.0, 12.0]));
    assert_eq!(
        file.dates.as_deref(),
        Some(
            &[
                "2000-01-01T00:00:00".to_string(),
                "2000-01-01T06:00:00".to_string(),
                "2000-01-01T12:00:00".to_string(),
            ][..]
        )
    );
    assert_eq!(file, reference);
}

/// A Zarr v2 store of `time(time)`, `t0(t0)` and `t6(t6)`, int64 in hours
/// since 2000, each with a `fill_value` of 0 and the attributes `stated`
/// beside its dimension, and `tas(time, y, x)`, `u(t0, y, x)` and
/// `v(t6, y, x)` over them, as zarr-python writes an `int64` array with
/// its default fill.
fn zarr_times(stated: &str) -> Session {
    let i64s = |v: &[i64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let f64s = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let array = |shape: &str, dtype: &str, fill: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":{shape},"chunks":{shape},"dtype":"{dtype}","compressor":null,"fill_value":{fill},"order":"C","filters":null}}"#
        )
        .into_bytes()
    };
    let time = |name: &str| {
        format!(r#"{{"_ARRAY_DIMENSIONS":["{name}"],"units":"hours since 2000-01-01"{stated}}}"#)
            .into_bytes()
    };
    let field = |first: &str| format!(r#"{{"_ARRAY_DIMENSIONS":["{first}","y","x"]}}"#);
    let mut objects = vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("x/.zarray".to_string(), array("[2]", "<f8", "null")),
        (
            "x/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["x"]}"#.to_vec(),
        ),
        ("x/0".to_string(), f64s(&[10.0, 20.0])),
        ("y/.zarray".to_string(), array("[2]", "<f8", "null")),
        (
            "y/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["y"]}"#.to_vec(),
        ),
        ("y/0".to_string(), f64s(&[30.0, 40.0])),
        ("time/.zarray".to_string(), array("[3]", "<i8", "0")),
        ("time/.zattrs".to_string(), time("time")),
        ("time/0".to_string(), i64s(&[0, 6, 12])),
        ("tas/.zarray".to_string(), array("[3,2,2]", "<f8", "null")),
        ("tas/.zattrs".to_string(), field("time").into_bytes()),
        ("tas/0.0.0".to_string(), f64s(&[1.0; 12])),
    ];
    for (name, at, data) in [("t0", 0, "u"), ("t6", 6, "v")] {
        objects.extend([
            (format!("{name}/.zarray"), array("[1]", "<i8", "0")),
            (format!("{name}/.zattrs"), time(name)),
            (format!("{name}/0"), i64s(&[at])),
            (format!("{data}/.zarray"), array("[1,2,2]", "<f8", "null")),
            (format!("{data}/.zattrs"), field(name).into_bytes()),
            (format!("{data}/0.0.0"), f64s(&[1.0; 4])),
        ]);
    }
    Session::open_store(MemoryObjects::from_iter(objects)).expect("opens")
}

#[test]
fn a_time_axis_whose_first_value_is_zero_keeps_its_dates() {
    let session = zarr_times("");
    let tas = variable(&session, "tas");
    let axis = session.axis_values(tas, 0).expect("time");
    assert_eq!(axis.coordinates, Some(vec![0.0, 6.0, 12.0]));
    assert_eq!(axis.coordinates_with_gaps, None);
    assert_eq!(
        axis.dates.expect("dated"),
        [
            "2000-01-01T00:00:00",
            "2000-01-01T06:00:00",
            "2000-01-01T12:00:00"
        ]
    );
    let along = Selection::new().with_index("y", 0).with_index("x", 0);
    let line = session
        .decode_line(tas, 0, &along, &DecodeOptions::default())
        .expect("a line");
    assert_eq!(line.coordinates, Some(vec![0.0, 6.0, 12.0]));
    assert_eq!(
        line.coordinate_dates
            .expect("dated")
            .first()
            .map(String::as_str),
        Some("2000-01-01T00:00:00")
    );
}

#[test]
fn a_variable_held_at_a_time_of_zero_is_compared_at_it() {
    // `u` is held at `t0` = 0 hours and `v` at `t6` = 6: a pair at two
    // times. With the 0 masked, `u` was held at no time, and the pair was
    // not said to differ.
    let session = zarr_times("");
    let (u, v) = (variable(&session, "u"), variable(&session, "v"));
    let mismatch = session.vector_mismatch(u, v).expect("compares");
    assert_eq!(
        mismatch.time,
        Some([
            "0 hours since 2000-01-01".to_string(),
            "6 hours since 2000-01-01".to_string()
        ])
    );
}

#[test]
fn a_fill_value_the_time_states_still_masks_it() {
    // The same stores, with `time`, `t0` and `t6` stating a `_FillValue` of
    // 0: each 0 is missing, as CF says.
    let session = zarr_times(r#","_FillValue":0"#);
    let tas = variable(&session, "tas");
    let axis = session.axis_values(tas, 0).expect("time");
    assert_eq!(axis.coordinates, None);
    let gaps = axis.coordinates_with_gaps.expect("some values");
    assert_eq!(
        (gaps.values, gaps.mask),
        (vec![0.0, 6.0, 12.0], vec![0, 1, 1])
    );
    assert_eq!(
        gaps.dates.expect("dated"),
        ["", "2000-01-01T06:00:00", "2000-01-01T12:00:00"]
    );
    // `u` is held at no time, so no difference is said.
    let (u, v) = (variable(&session, "u"), variable(&session, "v"));
    assert_eq!(session.vector_mismatch(u, v).expect("compares").time, None);
}

/// The axis of a Zarr v2 store's `f(c, x)`, whose coordinate `c` is stored
/// as `dtype` with the `bytes` given, a `fill_value` of 0 and the JSON
/// attributes `stated` beside its dimension.
fn zarr_axis(dtype: &str, n: usize, bytes: Vec<u8>, stated: &str) -> AxisValues {
    let array = |shape: &str, dtype: &str, fill: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":{shape},"chunks":{shape},"dtype":"{dtype}","compressor":null,"fill_value":{fill},"order":"C","filters":null}}"#
        )
        .into_bytes()
    };
    let session = Session::open_store(MemoryObjects::from_iter(vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        (
            "c/.zarray".to_string(),
            array(&format!("[{n}]"), dtype, "0"),
        ),
        (
            "c/.zattrs".to_string(),
            format!(r#"{{"_ARRAY_DIMENSIONS":["c"]{stated}}}"#).into_bytes(),
        ),
        ("c/0".to_string(), bytes),
        (
            "f/.zarray".to_string(),
            array(&format!("[{n},1]"), "<f8", "null"),
        ),
        (
            "f/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["c","x"]}"#.to_vec(),
        ),
        (
            "f/0.0".to_string(),
            (0..n).flat_map(|_| 1.0f64.to_le_bytes()).collect(),
        ),
    ]))
    .expect("opens");
    let f = variable(&session, "f");
    session.axis_values(f, 0).expect("the axis")
}

#[test]
fn the_rest_of_the_rule_a_coordinate_states_still_applies() {
    // A packed `int16` coordinate with a `fill_value` of 0: the 0 is a
    // value, the scale applies, and a stored value past `valid_max` is
    // missing.
    let bytes = [0i16, 2, 4].iter().flat_map(|v| v.to_le_bytes()).collect();
    let axis = zarr_axis("<i2", 3, bytes, r#","scale_factor":0.5,"valid_max":2"#);
    let gaps = axis.coordinates_with_gaps.expect("some values");
    assert_eq!(
        (gaps.values, gaps.mask),
        (vec![0.0, 1.0, 0.0], vec![1, 1, 0])
    );
}

#[test]
fn a_64_bit_sentinel_the_coordinate_states_masks_only_its_own_value() {
    // In `f64`, `i64::MAX` and the value below it are one number (#2772):
    // the stated `missing_value` masks only its own value, beside a
    // `fill_value` of 0 that masks nothing.
    let stored = [0i64, i64::MAX - 1, i64::MAX];
    let bytes = stored.iter().flat_map(|v| v.to_le_bytes()).collect();
    let axis = zarr_axis("<i8", 3, bytes, r#","missing_value":9223372036854775807"#);
    let gaps = axis.coordinates_with_gaps.expect("some values");
    assert_eq!(gaps.mask, [1, 1, 0]);
    assert_eq!(gaps.values[..2], [0.0, (i64::MAX - 1) as f64]);
}

#[test]
fn a_time_chunk_the_store_never_wrote_is_its_fill_and_said_so() {
    // `time` is 4 long in chunks of 2, `fill_value` 0, and only its first
    // chunk is written: the axis reads 6, 12 and then its fill, 0, as the
    // Zarr spec and placement read an unwritten chunk, and the variable's
    // note names the chunk, so the 0 is never silent (#1305, #2796).
    let i64s = |v: &[i64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let f64s = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let array = |shape: &str, chunks: &str, dtype: &str, fill: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":{shape},"chunks":{chunks},"dtype":"{dtype}","compressor":null,"fill_value":{fill},"order":"C","filters":null}}"#
        )
        .into_bytes()
    };
    let session = Session::open_store(MemoryObjects::from_iter(vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("time/.zarray".to_string(), array("[4]", "[2]", "<i8", "0")),
        (
            "time/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["time"],"units":"hours since 2000-01-01"}"#.to_vec(),
        ),
        ("time/0".to_string(), i64s(&[6, 12])),
        (
            "tas/.zarray".to_string(),
            array("[4,1,1]", "[4,1,1]", "<f8", "null"),
        ),
        (
            "tas/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["time","y","x"]}"#.to_vec(),
        ),
        ("tas/0.0.0".to_string(), f64s(&[1.0; 4])),
    ]))
    .expect("opens");
    let tas = variable(&session, "tas");
    let axis = session.axis_values(tas, 0).expect("time");
    assert_eq!(axis.coordinates, Some(vec![6.0, 12.0, 0.0, 0.0]));
    assert_eq!(
        session.variables()[tas as usize]
            .coordinates_not_written
            .as_deref(),
        Some("the store holds no \"time/1\", so those values of \"time\" are its fill value, 0")
    );
}

#[test]
fn an_axis_named_twice_is_said_once() {
    // `f` is on `x, x`, and `x`'s second chunk was never written.
    let f64s = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let array = |shape: &str, chunks: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":{shape},"chunks":{chunks},"dtype":"<f8","compressor":null,"fill_value":0,"order":"C","filters":null}}"#
        )
        .into_bytes()
    };
    let session = Session::open_store(MemoryObjects::from_iter(vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("x/.zarray".to_string(), array("[4]", "[2]")),
        (
            "x/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["x"]}"#.to_vec(),
        ),
        ("x/0".to_string(), f64s(&[1.0, 2.0])),
        ("f/.zarray".to_string(), array("[4,4]", "[4,4]")),
        (
            "f/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["x","x"]}"#.to_vec(),
        ),
        ("f/0.0".to_string(), f64s(&[1.0; 16])),
    ]))
    .expect("opens");
    let f = variable(&session, "f");
    assert_eq!(
        session.variables()[f as usize]
            .coordinates_not_written
            .as_deref(),
        Some("the store holds no \"x/1\", so those values of \"x\" are its fill value, 0")
    );
}

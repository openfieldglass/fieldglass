//! `check_slice_request` and `check_slice_axes`, the checks of a slice
//! request (#1804).
//!
//! `decode_slice`, the window calls and the napi NetCDF handle's plane read
//! refuse a bad request through `check_slice_request`; `place_slice` and the
//! napi handle's placement through `check_slice_axes`. So each says the same
//! thing in the same words, and a request wrong in more than one way is
//! refused for the same reason everywhere: the length, then the axis pair,
//! then the held indices.
//! The napi side is held to it in `fieldglass-napi`'s conformance host, the
//! window calls in `zarr_window.rs`, `place_slice` in `place_slice.rs`.
//!
//! Paths are relative for the `wasm32-wasip1` run's sandbox.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2394).
#![cfg_attr(
    not(all(feature = "grib2", feature = "netcdf")),
    allow(dead_code, unused_imports)
)]

use fieldglass::Selection;
use fieldglass::{DecodeOptions, Error, Session, check_slice_axes, check_slice_request};
use fieldglass_core::array::Dimension;

/// `sst(time, lev, lat, lon)`; `lev` holds one level.
const ERSST: &str = "../fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc";

fn dims() -> Vec<Dimension> {
    [("time", 2), ("lev", 1), ("lat", 3), ("lon", 4)]
        .into_iter()
        .map(|(name, length)| Dimension {
            name: name.to_string(),
            length,
        })
        .collect()
}

fn refused(y: usize, x: usize, indices: &[u32]) -> Error {
    check_slice_request("sst", &dims(), y, x, indices).expect_err("refused")
}

/// Each refusal, word for word, so a reword is a decision and not an accident.
/// The wording is an explanation, not API; the codes are API.
#[test]
fn each_refusal_is_worded_once() {
    let short = refused(2, 3, &[0, 0]);
    assert_eq!(short.code(), "invalid_option");
    assert_eq!(
        short.message(),
        "2 indices given for \"sst\", which has 4 dimensions \
         (one per dimension; the two drawn are ignored)"
    );
    assert_eq!(
        refused(2, 3, &[0]).message(),
        "1 index given for \"sst\", which has 4 dimensions \
         (one per dimension; the two drawn are ignored)"
    );

    // The same axis twice, both in range.
    let same = "Y and X are both dimension 3 of \"sst\"; a slice draws two different dimensions";
    // An axis past the rank names the first one past it, Y before X, even
    // when both are past it or the two are the same.
    let past =
        |d: usize| format!("dimension {d} is out of bounds for \"sst\", which has 4 dimensions");
    for (y, x, want) in [
        (3, 3, same.to_string()),
        (5, 3, past(5)),
        (2, 4, past(4)),
        (9, 7, past(9)),
        (7, 9, past(7)),
        (9, 9, past(9)),
    ] {
        let err = refused(y, x, &[0, 0, 0, 0]);
        assert_eq!(err.code(), "invalid_option", "({y}, {x})");
        assert_eq!(err.message(), want, "({y}, {x})");
        // Placing a slice has no held indices and is told the same thing.
        let placed = check_slice_axes("sst", &dims(), y, x).expect_err("refused");
        assert_eq!(
            (placed.code(), placed.message()),
            (err.code(), err.message())
        );
    }

    let past = refused(2, 3, &[0, 1, 0, 0]);
    assert_eq!(past.code(), "invalid_option");
    assert_eq!(
        past.message(),
        "index 1 is past the end of \"sst\"'s dimension 1 (\"lev\", length 1)"
    );
}

/// A request wrong two ways is refused for the first check it fails.
#[test]
fn the_length_then_the_axis_pair_then_the_held_indices() {
    let length = |err: &Error| err.message().contains("given for");
    let pair = |err: &Error| {
        let m = err.message();
        m.contains("a slice draws two different") || m.contains("is out of bounds")
    };

    // The length before the axis pair, either way the pair is wrong.
    assert!(length(&refused(3, 3, &[0, 0])));
    assert!(length(&refused(9, 3, &[0])));
    // The axis pair before the held indices.
    assert!(pair(&refused(3, 3, &[0, 1, 0, 0])));
    assert!(pair(&refused(2, 9, &[0, 1, 0, 0])));
    // And an axis of length 0 is the held-index check's, after the pair.
    let mut empty = dims();
    empty[0].length = 0;
    let err = check_slice_request("sst", &empty, 3, 3, &[0, 0, 0, 0]).expect_err("refused");
    assert!(pair(&err), "{err}");
    let err = check_slice_request("sst", &empty, 2, 3, &[0, 0, 0, 0]).expect_err("refused");
    assert_eq!(err.code(), "unsupported", "{err}");
}

/// `check_slice_axes` checks the axis pair alone: every bad pair is refused,
/// and a slice placed on an empty axis is placed, as `place_slice` places one.
#[test]
fn check_slice_axes_checks_the_axis_pair_alone() {
    for (y, x) in [(3, 3), (0, 0), (4, 3), (2, 4), (9, 9)] {
        let err = check_slice_axes("sst", &dims(), y, x).expect_err("not a pair");
        assert_eq!(err.code(), "invalid_option", "({y}, {x}): {err}");
    }
    let mut empty = dims();
    empty[0].length = 0;
    assert!(check_slice_axes("sst", &empty, 2, 3).is_ok());
    assert!(check_slice_axes("sst", &dims(), 2, 3).is_ok());
    assert!(check_slice_axes("sst", &dims(), 3, 2).is_ok());
    assert!(check_slice_request("sst", &dims(), 2, 3, &[0, 0, 0, 0]).is_ok());
}

/// A variable of one dimension is named in the singular, by the count refusal
/// and by the axis refusal (#1804).
#[test]
fn one_dimension_is_one_dimension() {
    let one = vec![Dimension {
        name: "time".to_string(),
        length: 5,
    }];
    let count = check_slice_request("t", &one, 0, 0, &[0, 0]).expect_err("two for one");
    assert_eq!(
        count.message(),
        "2 indices given for \"t\", which has 1 dimension \
         (one per dimension; the two drawn are ignored)"
    );
    let axis = check_slice_axes("t", &one, 0, 1).expect_err("dimension 1 is past it");
    assert_eq!(
        axis.message(),
        "dimension 1 is out of bounds for \"t\", which has 1 dimension"
    );
}

/// Through a real file: `decode_slice` refuses with exactly what the check
/// says of the indices its selection names (#1075). The axis pair is checked
/// first, so a bad pair is refused in its words whatever the selection holds.
#[cfg(feature = "netcdf")]
#[test]
fn decode_slice_refuses_with_the_check() {
    let session = Session::open(std::fs::read(ERSST).expect("the fixture")).expect("opens");
    let var = session
        .variables()
        .into_iter()
        .find(|v| v.name == "sst")
        .expect("sst");
    let dims: Vec<Dimension> = var
        .dims
        .iter()
        .map(|d| Dimension {
            name: d.name.clone(),
            length: d.length,
        })
        .collect();
    let lev = |i: u32| Selection::new().with_index("lev", i);
    for (y, x, selection, indices) in [
        (3, 3, Selection::new(), vec![0, 0, 0, 0]),
        (3, 3, lev(1), vec![0, 1, 0, 0]),
        (9, 3, lev(1), vec![0, 1, 0, 0]),
        (2, 3, lev(1), vec![0, 1, 0, 0]),
    ] {
        let err = session
            .decode_slice(var.index, y, x, &selection, &DecodeOptions::default())
            .expect_err("refused");
        let want = check_slice_request("sst", &dims, y as usize, x as usize, &indices)
            .expect_err("the check refuses it too");
        assert_eq!(
            (err.code(), err.message()),
            (want.code(), want.message()),
            "({y}, {x}, {selection:?})"
        );
    }
}

/// `resolve_selection` gives the step a value picks, 0 on the drawn axes, and
/// refuses a drawn axis past the variable's rank before it reads the
/// selection (#1075).
#[cfg(all(feature = "grib2", feature = "netcdf"))]
#[test]
fn a_selection_resolves_to_one_index_per_axis() {
    let session = Session::open(std::fs::read(ERSST).expect("the fixture")).expect("opens");
    let sst = session
        .variables()
        .into_iter()
        .find(|v| v.name == "sst")
        .expect("sst")
        .index;
    let line = Selection::new()
        .with_value("lat", 0.0)
        .with_index("lon", 90);
    assert_eq!(
        session
            .resolve_selection(sst, &[0], &line)
            .expect("resolves"),
        vec![0, 0, 44, 90]
    );
    let refused = session
        .resolve_selection(sst, &[2, 7], &Selection::new())
        .expect_err("axis 7 of four");
    assert_eq!(
        refused.message(),
        "\"sst\" has 4 dimensions, so axis 7 is outside them"
    );
    assert_eq!(refused.code(), "invalid_option");
    let grib = Session::open(
        std::fs::read("../fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2")
            .expect("the fixture"),
    )
    .expect("opens");
    assert_eq!(
        grib.resolve_selection(0, &[0, 1], &Selection::new())
            .expect_err("a message stream")
            .code(),
        "wrong_addressing"
    );
}

/// A selection's own refusals, through a real file, word for word for the
/// reason `each_refusal_is_worded_once` gives: a name the variable does not
/// have (with the nearest), a drawn axis, and a value no step's coordinate
/// is (with the nearest step). `lev` and `time` have one step each, so
/// leaving them out is no refusal.
// The "did you mean" rule is in the build only with `render` or `analysis`.
#[cfg(all(feature = "netcdf", any(feature = "render", feature = "analysis")))]
#[test]
fn a_selection_is_refused_by_name() {
    let session = Session::open(std::fs::read(ERSST).expect("the fixture")).expect("opens");
    let sst = session
        .variables()
        .into_iter()
        .find(|v| v.name == "sst")
        .expect("sst")
        .index;
    let refused = |y: u32, x: u32, selection: Selection| {
        session
            .decode_slice(sst, y, x, &selection, &DecodeOptions::default())
            .expect_err("refused")
            .message()
    };
    assert_eq!(
        refused(2, 3, Selection::new().with_index("Lev", 0)),
        "\"sst\" has no dimension \"Lev\"; did you mean \"lev\"? (its dimensions are \
         \"time\", \"lev\", \"lat\", \"lon\")"
    );
    assert_eq!(
        refused(2, 3, Selection::new().with_index("lon", 0)),
        "dimension \"lon\" of \"sst\" is read whole by this slice, so it takes no step; \
         leave it out of the selection"
    );
    assert_eq!(
        refused(2, 3, Selection::new().with_value("lev", 5.0)),
        "no coordinate of dimension \"lev\" of \"sst\" is 5; the nearest is 0 (index 0)"
    );
    assert_eq!(
        refused(2, 3, Selection::new().with_value("lev", f64::NAN)),
        "NaN is not a coordinate value, for dimension \"lev\" of \"sst\""
    );
    // Held at latitude 0 by its value, the line along time is the one held
    // there by its index, 44.
    let by_value = Selection::new()
        .with_value("lat", 0.0)
        .with_value("lon", 180.0);
    let by_index = Selection::new().with_index("lat", 44).with_index("lon", 90);
    let line = |s: &Selection| {
        session
            .decode_line(sst, 0, s, &DecodeOptions::default())
            .expect("the line")
    };
    assert_eq!(line(&by_value), line(&by_index));
}

/// A Zarr v2 store, built in memory: `v(level, y, x)` and `w(a, b, y, x)`,
/// with `level` a 32-bit float coordinate holding `0.1, 0.5, 0.5`;
/// `e(epoch, y, x)` on hourly epoch seconds stored as `f64`; `z(zero, y, x)`
/// on `f64` `0, 1, 2`; and `f(fl, y, x)` on 32-bit floats `0, 0.2, 0.4`.
fn picked_store() -> fieldglass::MemoryObjects {
    let array = |shape: &str, dtype: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":{shape},"chunks":{shape},"dtype":"{dtype}","compressor":null,"fill_value":null,"order":"C","filters":null}}"#
        )
        .into_bytes()
    };
    let attrs = |dims: &str| format!(r#"{{"_ARRAY_DIMENSIONS":{dims}}}"#).into_bytes();
    let f64s = |n: u32| {
        (0..n)
            .flat_map(|i| f64::from(i).to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let f32s =
        |values: &[f32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let f64_values =
        |values: &[f64]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let level = f32s(&[0.1, 0.5, 0.5]);
    fieldglass::MemoryObjects::from_iter(vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("v/.zarray".to_string(), array("[3,2,2]", "<f8")),
        ("v/.zattrs".to_string(), attrs(r#"["level","y","x"]"#)),
        ("v/0.0.0".to_string(), f64s(12)),
        ("level/.zarray".to_string(), array("[3]", "<f4")),
        ("level/.zattrs".to_string(), attrs(r#"["level"]"#)),
        ("level/0".to_string(), level),
        ("w/.zarray".to_string(), array("[2,3,2,2]", "<f8")),
        ("w/.zattrs".to_string(), attrs(r#"["a","b","y","x"]"#)),
        ("w/0.0.0.0".to_string(), f64s(24)),
        ("e/.zarray".to_string(), array("[3,2,2]", "<f8")),
        ("e/.zattrs".to_string(), attrs(r#"["epoch","y","x"]"#)),
        ("e/0.0.0".to_string(), f64s(12)),
        ("epoch/.zarray".to_string(), array("[3]", "<f8")),
        ("epoch/.zattrs".to_string(), attrs(r#"["epoch"]"#)),
        (
            "epoch/0".to_string(),
            f64_values(&[1_700_000_000.0, 1_700_003_600.0, 1_700_007_200.0]),
        ),
        ("z/.zarray".to_string(), array("[3,2,2]", "<f8")),
        ("z/.zattrs".to_string(), attrs(r#"["zero","y","x"]"#)),
        ("z/0.0.0".to_string(), f64s(12)),
        ("zero/.zarray".to_string(), array("[3]", "<f8")),
        ("zero/.zattrs".to_string(), attrs(r#"["zero"]"#)),
        ("zero/0".to_string(), f64_values(&[0.0, 1.0, 2.0])),
        ("f/.zarray".to_string(), array("[3,2,2]", "<f8")),
        ("f/.zattrs".to_string(), attrs(r#"["fl","y","x"]"#)),
        ("f/0.0.0".to_string(), f64s(12)),
        ("fl/.zarray".to_string(), array("[3]", "<f4")),
        ("fl/.zattrs".to_string(), attrs(r#"["fl"]"#)),
        ("fl/0".to_string(), f32s(&[0.0, 0.2, 0.4])),
    ])
}

/// A value is matched at single precision when no coordinate equals it, and
/// one that two steps hold is refused rather than either taken (#1075).
#[test]
fn a_value_is_matched_exactly_or_at_single_precision_and_never_twice() {
    let session = Session::open_store(picked_store()).expect("opens");
    let index = |name: &str| {
        session
            .variables()
            .into_iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("{name} is listed"))
            .index
    };
    let (v, w) = (index("v"), index("w"));
    let slice = |variable: u32, y: u32, x: u32, selection: Selection| {
        session.decode_slice(variable, y, x, &selection, &DecodeOptions::default())
    };
    let first = |selection: Selection| {
        let field = slice(v, 1, 2, selection).expect("decodes");
        field.values.to_f64()[0]
    };
    // `0.1` is no `f64` the coordinate holds: its 32-bit float is
    // 0.10000000149011612. Equal at single precision, it is step 0.
    assert_eq!(first(Selection::new().with_value("level", 0.1)), 0.0);
    assert_eq!(first(Selection::new().with_index("level", 1)), 4.0);
    assert_eq!(
        slice(v, 1, 2, Selection::new().with_value("level", 0.5))
            .expect_err("two steps hold it")
            .message(),
        "dimension \"level\" of \"v\" has 0.5 at more than one step (indices 1, 2); pick its \
         step by index"
    );
    // Every held axis left out is named, in one refusal.
    assert_eq!(
        slice(w, 2, 3, Selection::new())
            .expect_err("two left out")
            .message(),
        "no step chosen for \"a\" (2 steps) and \"b\" (3 steps) of \"w\": name each in the \
         selection, by index or by coordinate value"
    );
    // A name of a megabyte is shown in part.
    let long = "a".repeat(1 << 20);
    let text = slice(v, 1, 2, Selection::new().with_index(long, 0))
        .expect_err("no such dimension")
        .message();
    assert!(text.len() < 300, "{} bytes", text.len());
    assert!(text.contains(&format!("\"{}…\"", "a".repeat(64))), "{text}");
}

/// The single-precision match is for a coordinate stored as a 32-bit float
/// only. One stored as an `f64` is what it says, so a value it does not hold
/// finds no step, where narrowing both to `f32` would take a step the value
/// is not (#1075).
#[test]
fn a_value_is_narrowed_only_for_a_coordinate_stored_narrow() {
    let session = Session::open_store(picked_store()).expect("opens");
    let index = |name: &str| {
        session
            .variables()
            .into_iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("{name} is listed"))
            .index
    };
    let resolve = |variable: &str, selection: Selection| {
        session.resolve_selection(index(variable), &[1, 2], &selection)
    };
    // Thirty seconds past the first hour. As `f32`s the two are one number
    // (the spacing there is 128), so narrowing took step 0; the axis is
    // stored as `f64`s, which hold no such step, and the nearest is named.
    assert_eq!(
        resolve("e", Selection::new().with_value("epoch", 1_700_000_030.0))
            .expect_err("not a step")
            .message(),
        "no coordinate of dimension \"epoch\" of \"e\" is 1700000030; the nearest is \
         1700000000 (index 0)"
    );
    assert_eq!(
        resolve("e", Selection::new().with_value("epoch", 1_700_003_600.0)).expect("an hour"),
        vec![1, 0, 0]
    );
    // 1e-50 is 0 as an `f32`, but not the step at 0 on an `f64` axis.
    assert!(
        resolve("z", Selection::new().with_value("zero", 1e-50)).is_err(),
        "1e-50 is not the step at 0"
    );
    // A 32-bit float coordinate still finds the decimal a person types.
    assert_eq!(
        resolve("f", Selection::new().with_value("fl", 0.2)).expect("0.2 as an f32"),
        vec![1, 0, 0]
    );
}

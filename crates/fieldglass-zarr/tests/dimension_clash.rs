//! An array that gives a dimension of its group another length is listed on
//! anonymous axes of its own lengths, with a note, as the NetCDF-4 reader
//! lists a variable on a dimension scale of another length (#2459, #2412).
//!
//! The stores are written by `tools/build_zarr_dimension_clash_fixtures.py`:
//! one layout in four shapes, v2 and v3, each walked and consolidated, and a
//! kerchunk reference document of the v2 one in `fieldglass-fetchplan`'s
//! tests. Embedded, so the `wasm32-wasip1` run reads them too. Each array's
//! values are its own (`base + index`), so a read of the wrong one fails.
#![cfg(all(feature = "zip", feature = "codecs"))]

use fieldglass_core::array::ArraySource;
use fieldglass_zarr::{ZarrStore, ZipObjects};

/// Each archive and the edition it is.
const STORES: [(&str, &[u8], u8); 4] = [
    (
        "clash_v2",
        include_bytes!("fixtures/zips/clash_v2.zarr.zip"),
        2,
    ),
    (
        "clash_v2_consolidated",
        include_bytes!("fixtures/zips/clash_v2_consolidated.zarr.zip"),
        2,
    ),
    (
        "clash_v3",
        include_bytes!("fixtures/zips/clash_v3.zarr.zip"),
        3,
    ),
    (
        "clash_v3_consolidated",
        include_bytes!("fixtures/zips/clash_v3_consolidated.zarr.zip"),
        3,
    ),
];

/// Each array: its axes as listed, the clause of its note if it has one, and
/// the base of its values.
const ARRAYS: [(&str, &[&str], Option<&str>, i64); 12] = [
    // Sorts before the coordinate `x`, which gives `x` 3 values.
    (
        "a",
        &["phony_dim_1"],
        Some(r#"its dimension "x" has 3 values but this axis has 5"#),
        10,
    ),
    ("grid", &["x", "y"], None, 100),
    // A dimension its writer named `phony_dim_0`, which no anonymous axis
    // takes.
    ("phony_named", &["phony_dim_0"], None, 200),
    (
        "twice",
        &["phony_dim_2", "phony_dim_3"],
        Some(r#"it names its dimension "z" for axes of 2 and 3 values"#),
        300,
    ),
    // `x` fits, `y` does not: every axis is anonymous all the same.
    (
        "wide",
        &["phony_dim_3", "phony_dim_4"],
        Some(r#"its dimension "y" has 4 values but this axis has 6"#),
        400,
    ),
    ("x", &["x"], None, 0),
    // No coordinate in `g`: the first by path gives `t`.
    ("g/p", &["t"], None, 500),
    (
        "g/q",
        &["phony_dim_1"],
        Some(r#"its dimension "t" has 2 values but this axis has 4"#),
        600,
    ),
    // Dimensions are the group's, so `g`'s `x` is not the root's.
    ("g/r", &["x"], None, 700),
    ("g/u", &["s"], None, 800),
    (
        "g/v",
        &["phony_dim_2"],
        Some(r#"its dimension "s" has 1 value but this axis has 2"#),
        900,
    ),
    // No names, and after `g/q`: it keeps the `phony_dim_0` it had when a
    // clashing array was left out, as the clashing arrays' anonymous axes
    // are numbered after every other array's.
    ("g/w", &["phony_dim_0"], None, 1000),
];

/// Each group's dimensions, in the order they are listed.
/// The clashing arrays' anonymous axes come last.
const DIMENSIONS: [(&str, u64); 13] = [
    ("x", 3),
    ("y", 4),
    ("phony_dim_0", 7),
    ("phony_dim_1", 5),
    ("phony_dim_2", 2),
    ("phony_dim_3", 3),
    ("phony_dim_4", 6),
    ("g/t", 2),
    ("g/x", 9),
    ("g/s", 1),
    ("g/phony_dim_0", 8),
    ("g/phony_dim_1", 4),
    ("g/phony_dim_2", 2),
];

fn open(bytes: &[u8]) -> ZarrStore<ZipObjects<Vec<u8>>> {
    ZarrStore::open(ZipObjects::new(bytes.to_vec()).expect("an archive")).expect("opens")
}

/// What one store lists, against [`ARRAYS`] and [`DIMENSIONS`], with each
/// note worded for `edition`.
fn check(name: &str, store: &dyn ArraySource, edition: u8) {
    assert!(
        store.left_out().is_empty(),
        "{name}: {:?}",
        store.left_out()
    );
    assert!(
        store.findings().is_empty(),
        "{name}: {:?}",
        store.findings()
    );
    let listed: Vec<String> = store
        .group()
        .arrays_qualified()
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    let mut want: Vec<&str> = ARRAYS.iter().map(|(path, ..)| *path).collect();
    want.sort_unstable();
    let mut got: Vec<&str> = listed.iter().map(String::as_str).collect();
    got.sort_unstable();
    assert_eq!(got, want, "{name}: every array is listed");
    let dimensions: Vec<(String, u64)> = store
        .group()
        .dimensions_qualified()
        .into_iter()
        .map(|(path, d)| (path, d.length))
        .collect();
    let want: Vec<(String, u64)> = DIMENSIONS
        .iter()
        .map(|(path, length)| ((*path).to_string(), *length))
        .collect();
    assert_eq!(dimensions, want, "{name}: dimensions");
    let list = if edition == 3 {
        r#""dimension_names""#
    } else {
        r#"attribute "_ARRAY_DIMENSIONS""#
    };
    for (path, axes, clause, _) in ARRAYS {
        let array = store.array(path).expect("listed");
        assert_eq!(array.dimensions, axes, "{name}/{path}: axes");
        let note = clause.map(|c| format!("{list} not read: {c}, so its axes are unnamed."));
        assert_eq!(store.attributes_not_read(path), note, "{name}/{path}: note");
        // No attribute is lost, so none is named or counted, and the names
        // are `Some` exactly when the note is, as the trait promises.
        let names = store.unread_attribute_names(path);
        assert_eq!(names.is_some(), clause.is_some(), "{name}/{path}");
        assert!(names.is_none_or(|n| n.is_empty()), "{name}/{path}");
    }
}

/// Every edition, walked or consolidated, lists every array, each clashing
/// one on anonymous axes of its own lengths with the note, and the names no
/// anonymous axis takes.
#[test]
fn every_store_lists_each_clashing_array_on_its_own_axes() {
    for (name, bytes, edition) in STORES {
        check(name, &open(bytes), edition);
    }
}

/// A clashing array reads its own values, whole.
#[test]
fn a_clashing_array_reads_its_own_values() {
    for (name, bytes, _) in STORES {
        let store = open(bytes);
        for (path, _, _, base) in ARRAYS {
            let shape = store
                .array(path)
                .and_then(|a| a.chunk_grid.as_ref())
                .expect("listed and chunked")
                .shape()
                .to_vec();
            let count: u64 = shape.iter().product();
            let region: Vec<_> = shape.iter().map(|n| 0..*n).collect();
            let values = store
                .read_region(path, &region)
                .unwrap_or_else(|e| panic!("{name}/{path}: {e}"));
            let want: Vec<Option<f64>> = (0..count)
                .map(|i| Some((base + i64::try_from(i).unwrap()) as f64))
                .collect();
            assert_eq!(values, want, "{name}/{path}");
        }
    }
}

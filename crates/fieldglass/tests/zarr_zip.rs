//! A Zarr store zipped into one file opens through `Session` from its bytes,
//! and reads as the same store unzipped (#2066).
//!
//! The archives are `fieldglass-zarr`'s, written by zarr-python's `ZipStore`
//! (`tools/build_zarr_fixtures.py --zips-only`). The unzipped side is the
//! committed store each one copies, opened with `Session::open_store` as the
//! directory host opens it. Paths are relative for the `wasm32-wasip1` run's
//! sandbox.
#![cfg(feature = "zarr")]

use std::path::Path;

use fieldglass::Selection;
use fieldglass::{Addressing, DecodeOptions, Error, Session, SourceFormat, VariableInfo};
use fieldglass_core::bytes::MemoryObjects;

const FIXTURES: &str = "../fieldglass-zarr/tests/fixtures";

/// Each archive, the store it copies, and the name a root array would take.
const TWINS: [(&str, &str); 7] = [
    ("v2_nested", "v2_nested"),
    ("v2_slash", "v2_slash"),
    ("v3_nested", "v3_nested"),
    ("v3_nested_zip64", "v3_nested"),
    ("v3_sharded", "v3_sharded"),
    ("v3_sharded_deflated", "v3_sharded"),
    ("v2_nested_in_folder", "v2_nested"),
];

fn archive(name: &str) -> Vec<u8> {
    let path = format!("{FIXTURES}/zips/{name}.zarr.zip");
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A fixture store directory as the objects a host would hand over.
fn load(dir: &str) -> MemoryObjects {
    fn walk(root: &Path, dir: &Path, out: &mut MemoryObjects) {
        for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{dir:?}: {e}")) {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let key = path
                    .strip_prefix(root)
                    .expect("under the root")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(key, std::fs::read(&path).expect("read"));
            }
        }
    }
    let root = format!("{FIXTURES}/stores/{dir}");
    let mut objects = MemoryObjects::new();
    walk(Path::new(&root), Path::new(&root), &mut objects);
    objects
}

/// Every variable's listing and its first slice, as text to compare.
fn everything(session: &Session) -> Vec<String> {
    session
        .variables()
        .iter()
        .map(|v: &VariableInfo| {
            let listing = format!("{v:?}");
            let rank = v.dims.len() as u32;
            if rank < 2 {
                return listing;
            }
            let (y, x) = (
                v.detected_y_dim.unwrap_or(rank - 2),
                v.detected_x_dim.unwrap_or(rank - 1),
            );
            let slice = session
                .decode_slice(v.index, y, x, &Selection::new(), &DecodeOptions::default())
                .map(|f| format!("{:?}", (f.values, f.mask, f.ni, f.nj, f.stats, f.units)))
                .unwrap_or_else(|e| format!("refused: {e}"));
            format!("{listing}\n{slice}")
        })
        .collect()
}

#[test]
fn a_zipped_store_opens_from_its_bytes_as_its_unzipped_twin() {
    for (zipped, store) in TWINS {
        let plain = Session::open_store(load(store)).expect("the store opens");
        let want = everything(&plain);
        assert!(!want.is_empty(), "{store} lists nothing");
        for session in [
            Session::open(archive(zipped)),
            Session::open_source(archive(zipped)),
        ] {
            let session = session.unwrap_or_else(|e| panic!("{zipped}: {e}"));
            assert_eq!(session.format(), SourceFormat::Zarr, "{zipped}");
            assert_eq!(session.addressing(), Addressing::Variables, "{zipped}");
            assert_eq!(everything(&session), want, "{zipped}");
            assert_eq!(
                format!("{:?}", session.left_out()),
                format!("{:?}", plain.left_out()),
                "{zipped}"
            );
        }
    }
}

/// A ZIP archive with no store in it is refused, in words that say what a
/// store's root holds; it is not "a format this build does not know".
#[test]
fn an_archive_holding_no_store_is_refused_as_not_a_store() {
    let mut empty = b"PK\x05\x06".to_vec();
    empty.extend_from_slice(&[0; 18]);
    let err = Session::open(empty).expect_err("no store");
    assert!(format!("{err:?}").contains("zarr.json"), "{err:?}");
    assert!(!matches!(err, Error::UnsupportedFormat { .. }), "{err:?}");
}

/// A truncated archive is refused, never opened as part of a store.
#[test]
fn a_truncated_archive_is_refused() {
    let bytes = archive("v3_nested");
    for len in [4, bytes.len() / 2, bytes.len() - 1] {
        let err = Session::open(bytes[..len].to_vec()).expect_err("truncated");
        assert!(format!("{err:?}").contains("ZIP"), "{len}: {err:?}");
    }
}

/// `open_message_at` opens one GRIB message, and names a ZIP archive as what
/// it found instead.
#[cfg(any(feature = "grib1", feature = "grib2"))]
#[test]
fn a_message_open_names_a_zip_archive() {
    let err = Session::open_message_at(archive("v2_nested"), 0).expect_err("not a message");
    assert!(err.to_string().contains("ZIP archive"), "{err}");
}

/// An array shorter than its dimension is offered on it, at the dimension's
/// length, and draws its own values with the cells past them missing, with
/// a finding (#2694). `clash_v2` is written by
/// `tools/build_zarr_dimension_clash_fixtures.py`: `grid`, 3 x 4, names `x`
/// and `y`, which `wide`, 3 x 6, gives 6. The arrays longer than their
/// coordinate, on anonymous axes with a note (#2459), are one-dimensional,
/// so no variable: `tests/dimension_clash.rs` in `fieldglass-zarr` holds
/// them.
#[test]
fn an_array_shorter_than_its_dimension_is_offered_at_its_length() {
    let session = Session::open(archive("clash_v2")).expect("the store opens");
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    let variables = session.variables();
    let find = |name: &str| {
        variables
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("{name} is offered"))
    };
    let dims = |name: &str| -> Vec<(String, u64)> {
        find(name)
            .dims
            .iter()
            .map(|d| (d.name.clone(), d.length))
            .collect()
    };
    let on_x_y = [("x".to_string(), 3), ("y".to_string(), 6)];
    assert_eq!(dims("wide"), on_x_y);
    assert_eq!(dims("grid"), on_x_y);
    assert_eq!(find("wide").attributes_not_read, None);
    assert_eq!(find("grid").attributes_not_read, None);
    assert!(
        session
            .findings()
            .iter()
            .any(|f| f.rule() == "zarr.dimension.length"
                && f.location().variable.as_deref() == Some("grid")),
        "{:?}",
        session.findings()
    );

    let draw = |name: &str| {
        let v = find(name);
        let zeros = Selection::from_indices(&v.dims, &[0, 1], &[0, 0]).expect("one index per axis");
        session
            .decode_slice(v.index, 0, 1, &zeros, &DecodeOptions::default())
            .unwrap_or_else(|e| panic!("{name} draws: {e}"))
    };
    let wide = draw("wide");
    assert_eq!((wide.ni, wide.nj), (6, 3));
    let want: Vec<f32> = (400..418).map(|v| v as f32).collect();
    assert_eq!(
        format!("{:?}", wide.values),
        format!("{:?}", fieldglass::Values::F32(want))
    );
    let grid = draw("grid");
    assert_eq!((grid.ni, grid.nj), (6, 3));
    let values = match &grid.values {
        fieldglass::Values::F32(v) => v.clone(),
        other => panic!("{other:?}"),
    };
    let mut stored = 100.0_f32;
    for (cell, (value, present)) in values.iter().zip(&grid.mask).enumerate() {
        if cell % 6 < 4 {
            assert_eq!((*value, *present), (stored, 1), "cell {cell}");
            stored += 1.0;
        } else {
            assert_eq!(*present, 0, "cell {cell} is past grid's own 4 columns");
        }
    }
}

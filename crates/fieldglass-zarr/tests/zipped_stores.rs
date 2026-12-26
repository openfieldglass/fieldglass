//! Zarr stores zipped into one file (#2066), read through `ZipObjects` and
//! checked two ways: against the values zarr-python reads back from each
//! archive, and, for the archives that copy a committed store, against that
//! store read unzipped.
//!
//! The archives and `tests/fixtures/zips_oracle.json` are written by
//! `tools/build_zarr_fixtures.py --zips-only` through zarr-python's `ZipStore`
//! (see `tests/fixtures/NOTICE.md`). Paths are relative for the reason
//! `real_stores.rs` gives: the suite also runs under `wasmtime --dir=. --dir=..`.
//!
//! It needs `codecs` as well as `zip`, because the stores it opens are
//! compressed.
#![cfg(all(feature = "zip", feature = "codecs"))]

use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;

use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::{MemoryObjects, ObjectSource};
use fieldglass_zarr::{ZarrStore, ZipObjects};
use serde_json::Value;

const FIXTURES: &str = "tests/fixtures";

fn oracle() -> Value {
    let path = format!("{FIXTURES}/zips_oracle.json");
    serde_json::from_str(&std::fs::read_to_string(&path).expect("the zips oracle"))
        .expect("the oracle is JSON")
}

fn archive(name: &str) -> Vec<u8> {
    let path = format!("{FIXTURES}/zips/{name}.zarr.zip");
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn zipped(name: &str) -> ZarrStore<ZipObjects<Vec<u8>>> {
    let objects = ZipObjects::new(archive(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    ZarrStore::open(objects).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// A committed directory store as the objects a host hands over.
fn unzipped(dir: &str) -> ZarrStore<MemoryObjects> {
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
    let root = format!("{FIXTURES}/{dir}");
    let mut objects = MemoryObjects::new();
    walk(Path::new(&root), Path::new(&root), &mut objects);
    ZarrStore::open(objects).unwrap_or_else(|e| panic!("{dir}: {e}"))
}

fn whole(shape: &[u64]) -> Vec<Range<u64>> {
    shape.iter().map(|&n| 0..n).collect()
}

fn number(value: &Value) -> f64 {
    match value {
        Value::String(s) if s == "NaN" => f64::NAN,
        Value::String(s) if s == "Infinity" => f64::INFINITY,
        Value::String(s) if s == "-Infinity" => f64::NEG_INFINITY,
        other => other.as_f64().expect("a number"),
    }
}

fn same(a: f64, b: f64) -> bool {
    a == b || (a.is_nan() && b.is_nan())
}

/// The arrays a store lists.
fn arrays(store: &dyn ArraySource) -> BTreeSet<String> {
    store
        .group()
        .arrays_qualified()
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// An array's shape as the oracle records it.
fn shape(array: &Value) -> Vec<u64> {
    array["shape"]
        .as_array()
        .expect("a shape")
        .iter()
        .map(|n| n.as_u64().expect("a length"))
        .collect()
}

/// Every array zarr-python reads from each archive reads the same here,
/// value by value, and the archive lists no array zarr-python does not.
#[test]
fn every_zipped_store_reads_what_zarr_python_reads() {
    let oracle = oracle();
    let mut compared = 0;
    for (name, case) in oracle.as_object().expect("an object") {
        let store = zipped(name);
        let source: &dyn ArraySource = &store;
        let expected = case["arrays"].as_object().expect("arrays");
        let listed = arrays(source);
        let wanted: BTreeSet<String> = expected.keys().cloned().collect();
        assert_eq!(listed, wanted, "{name}: the arrays");
        for (path, array) in expected {
            let got = source
                .read_region(path, &whole(&shape(array)))
                .unwrap_or_else(|e| panic!("{name}/{path}: {e}"));
            let want = array["values"].as_array().expect("values");
            assert_eq!(got.len(), want.len(), "{name}/{path}: length");
            for (i, (g, w)) in got.iter().zip(want).enumerate() {
                let g = g.unwrap_or_else(|| panic!("{name}/{path}[{i}] masked"));
                assert!(same(g, number(w)), "{name}/{path}[{i}]: {g} != {w}");
                compared += 1;
            }
        }
        let folder = case["root_folder"].as_str();
        let objects = ZipObjects::new(archive(name)).expect("opens");
        assert_eq!(objects.root_folder(), folder, "{name}: the root folder");
    }
    assert!(compared > 300, "only {compared} values compared");
}

/// An archive that copies a committed store reads as that store unzipped:
/// the same tree, attributes and dimensions, the same arrays left out, and
/// the same values, raw and physical, for every array.
#[test]
fn every_copied_store_reads_as_its_unzipped_twin() {
    let oracle = oracle();
    let mut twins = 0;
    for (name, case) in oracle.as_object().expect("an object") {
        let Some(dir) = case["unzipped"].as_str() else {
            continue;
        };
        let (zip, plain) = (zipped(name), unzipped(dir));
        assert_eq!(
            format!("{:?}", zip.group()),
            format!("{:?}", plain.group()),
            "{name}: the tree"
        );
        assert_eq!(zip.left_out(), plain.left_out(), "{name}: left out");
        assert_eq!(arrays(&zip), arrays(&plain), "{name}: the arrays");
        for (path, array) in case["arrays"].as_object().expect("arrays") {
            let region = whole(&shape(array));
            let a = zip.read_region(path, &region).expect("reads zipped");
            let b = plain.read_region(path, &region).expect("reads unzipped");
            assert_eq!(a.len(), b.len());
            for (x, y) in a.iter().zip(&b) {
                assert!(
                    match (x, y) {
                        (Some(x), Some(y)) => same(*x, *y),
                        (None, None) => true,
                        _ => false,
                    },
                    "{name}/{path}: {x:?} != {y:?}"
                );
            }
            let a = zip.read_region_physical(path, &region).expect("zipped");
            let b = plain.read_region_physical(path, &region).expect("unzipped");
            assert_eq!(format!("{a:?}"), format!("{b:?}"), "{name}/{path} physical");
        }
        twins += 1;
    }
    assert!(twins >= 7, "only {twins} archives had a twin");
}

/// What the corpus has to cover for the reads above to mean what the issue
/// asks: both editions, stored and deflated entries, a Zip64 archive, a
/// sharded store read by range, a duplicate name, and a store in a folder.
#[test]
fn the_archives_cover_what_a_zipped_store_can_be() {
    let oracle = oracle();
    let cases = oracle.as_object().expect("an object");
    let methods: BTreeSet<u64> = cases
        .values()
        .flat_map(|c| c["methods"].as_array().expect("methods").clone())
        .map(|m| m.as_u64().expect("a method"))
        .collect();
    assert_eq!(methods, BTreeSet::from([0, 8]), "stored and deflated");
    for edition in ["zarr.json", ".zgroup"] {
        assert!(
            cases.keys().any(|n| {
                let objects = ZipObjects::new(archive(n)).expect("opens");
                objects.get(edition).expect("reads").is_some()
            }),
            "no archive holds {edition}"
        );
    }
    assert!(cases.contains_key("v3_nested_zip64"));
    let zip64 = archive("v3_nested_zip64");
    assert_eq!(&zip64[zip64.len() - 22 - 20..][..4], b"PK\x06\x07");
    assert!(
        cases
            .values()
            .any(|c| !c["duplicates"].as_array().unwrap().is_empty())
    );
    assert!(cases.values().any(|c| c["root_folder"].is_string()));
    assert_eq!(cases["v3_sharded"]["methods"], serde_json::json!([0]));
}

/// zarr-python consolidates a zipped store by writing its root document
/// again, and the store opened is the consolidated one: the later entry.
#[test]
fn a_consolidated_zip_store_reads_its_later_root_document() {
    for (name, key, marker) in [
        ("written_v3", "zarr.json", "consolidated_metadata"),
        ("written_v2", ".zattrs", "title"),
    ] {
        let objects = ZipObjects::new(archive(name)).expect("opens");
        let root = objects.get(key).expect("reads").expect("present");
        let text = String::from_utf8(root.into_owned()).expect("JSON text");
        assert!(text.contains(marker), "{name}/{key}: {text}");
    }
}

/// A ZIP archive that holds no Zarr store is refused as one, in the store's
/// own words.
#[test]
fn an_archive_with_no_store_in_it_is_refused() {
    let objects = ZipObjects::new(archive("v2_nested_in_folder")).expect("opens");
    assert!(objects.root_folder().is_some());
    // An empty archive: twenty-two bytes of end record.
    let mut empty = b"PK\x05\x06".to_vec();
    empty.extend_from_slice(&[0; 18]);
    let objects = ZipObjects::new(empty).expect("an empty archive opens");
    assert!(objects.is_empty());
    let err = ZarrStore::open(objects).expect_err("no store");
    assert!(err.to_string().contains("zarr.json"), "{err}");
}

/// `left_out_v3` (`tools/build_zarr_left_out_fixture.py`, #2389) leaves out
/// two arrays, each with a code of its own, and reads the third: `ragged`
/// for its rectilinear chunk grid, and `broken` for a `zarr.json` that is
/// not JSON, named.
#[test]
fn a_store_names_what_it_leaves_out_by_code() {
    use fieldglass_core::array::LeftOutCause;
    let store = zipped("left_out_v3");
    let left: Vec<(String, LeftOutCause)> = store
        .left_out()
        .into_iter()
        .map(|l| (l.name, l.cause))
        .collect();
    assert_eq!(
        left,
        [
            (
                "broken".to_string(),
                LeftOutCause::unreadable_document("zarr.json")
            ),
            ("ragged".to_string(), LeftOutCause::RectilinearChunks),
        ]
    );
    let values = store
        .read_region("tas", &whole(&[2, 3]))
        .expect("tas reads");
    let want: Vec<Option<f64>> = (0..6).map(|v| Some(f64::from(v))).collect();
    assert_eq!(values, want);
}

/// `left_out_consolidated_v3` (`tools/build_zarr_left_out_fixture.py`,
/// #2511) holds no document but the root `zarr.json`, as a store built from
/// references may. The array it leaves out names the root's
/// `consolidated_metadata`, and each finding the root's `zarr.json` and the
/// entry as written, since no `broken/zarr.json` or `g/zarr.json` is there
/// to open.
#[test]
fn a_store_of_only_consolidated_metadata_names_the_root_document() {
    use fieldglass_core::array::LeftOutCause;
    let store = zipped("left_out_consolidated_v3");
    let left: Vec<(String, LeftOutCause)> = store
        .left_out()
        .into_iter()
        .map(|l| (l.name, l.cause))
        .collect();
    assert_eq!(
        left,
        [(
            "broken".to_string(),
            LeftOutCause::unreadable_document("consolidated_metadata")
        )]
    );
    let findings = store.findings();
    let found: Vec<(&str, &str)> = findings
        .iter()
        .map(|f| (f.object().unwrap_or_default(), f.message()))
        .collect();
    assert_eq!(
        found,
        [
            (
                "zarr.json",
                "the attributes in the consolidated_metadata entry \"g\" of \"zarr.json\" are a \
                 number, not an object, so none of them were read"
            ),
            (
                "zarr.json",
                "the consolidated_metadata entry \"/h\" of \"zarr.json\" states no \
                 zarr_format; read as 3, the edition of the zarr.json that holds it"
            ),
        ]
    );
    let values = store
        .read_region("tas", &whole(&[2, 3]))
        .expect("tas reads");
    let want: Vec<Option<f64>> = (0..6).map(|v| Some(f64::from(v))).collect();
    assert_eq!(values, want);
}

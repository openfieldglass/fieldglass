//! Whole Zarr stores, walked and read through `ArraySource`, against the
//! reference implementation (#658).
//!
//! `real_stores.rs` proves a chunk decodes. This proves the store around it:
//! that the walker sees the groups, arrays, dimensions and attributes
//! zarr-python sees, that a region read returns the values zarr-python reads,
//! that the physical read is xarray's, and that the reads it makes to get
//! there are the ones it should. Every expectation comes from
//! `tests/fixtures/stores_oracle.json`, which `tools/build_zarr_fixtures.py`
//! records from zarr-python and xarray — never from this crate.
//!
//! Everything goes through `&dyn ArraySource`, the way a caller that also reads
//! NetCDF will hold a store.
//!
//! Paths are relative for the reason `real_stores.rs` gives: the suite also
//! runs under `wasmtime --dir=. --dir=..`.

// A region over a one-dimensional array is a slice of one range — `&[0..4]` is
// exactly the value meant, not a mistyped `(0..4).collect()`.
#![allow(clippy::single_range_in_vec_init)]

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

use fieldglass_core::ReaderAction;
use fieldglass_core::array::{
    ArraySource, AttributeValue, ElementType, Group, LeftOutCause, PhonyDimensions,
};
use fieldglass_core::bytes::{MemoryObjects, ObjectSource, PrefetchedObjects};
use fieldglass_core::testing::Recording;
use fieldglass_zarr::ZarrStore;
use serde_json::{Value, json};

/// A fixture directory as the objects a host would hand over: every file,
/// keyed by its path under the store root with `/` separators.
///
/// Wrapped in a recorder, because what several of these tests say is what the
/// walk *asked the store for* and not only what it returned.
fn load(dir: &str) -> Recording<MemoryObjects> {
    Recording::new(MemoryObjects::from_iter(files(dir)))
}

/// Every file of a fixture directory, keyed as [`load`] keys them.
fn files(dir: &str) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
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
                out.push((key, std::fs::read(&path).expect("read")));
            }
        }
    }
    let root = Path::new(dir);
    let mut entries = Vec::new();
    walk(root, root, &mut entries);
    entries
}

fn oracle(name: &str) -> Value {
    let path = format!("tests/fixtures/{name}");
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}")))
        .expect("oracle is JSON")
}

/// A number as the oracle spells it, NaN and the infinities included.
fn number(value: &Value) -> f64 {
    match value {
        Value::String(s) if s == "NaN" => f64::NAN,
        Value::String(s) if s == "Infinity" => f64::INFINITY,
        Value::String(s) if s == "-Infinity" => f64::NEG_INFINITY,
        other => other
            .as_f64()
            .unwrap_or_else(|| panic!("{other} is not a number")),
    }
}

/// The oracle's spelling of a number, so a model value can be compared as
/// JSON with a NaN in it.
fn spelled(value: f64) -> Value {
    if value.is_nan() {
        json!("NaN")
    } else if value.is_infinite() {
        json!(if value > 0.0 { "Infinity" } else { "-Infinity" })
    } else {
        json!(value)
    }
}

fn cells(list: &Value) -> Vec<Option<f64>> {
    list.as_array()
        .expect("a list of cells")
        .iter()
        .map(|v| (!v.is_null()).then(|| number(v)))
        .collect()
}

fn assert_cells(got: &[Option<f64>], want: &[Option<f64>], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: length");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        let same = match (g, w) {
            (Some(g), Some(w)) => g == w || (g.is_nan() && w.is_nan()),
            (None, None) => true,
            _ => false,
        };
        assert!(same, "{what}: cell {i} is {g:?}, expected {w:?}");
    }
}

fn attribute_json(value: &AttributeValue) -> Value {
    match value {
        AttributeValue::Numbers(values) => {
            json!({ "numbers": values.iter().map(|v| spelled(*v)).collect::<Vec<_>>() })
        }
        AttributeValue::Text(text) => json!({ "text": text }),
        AttributeValue::Opaque(text) => json!({ "opaque": text }),
        other => panic!("an attribute kind the oracle does not spell: {other:?}"),
    }
}

fn element_json(element: &ElementType) -> Value {
    match element {
        ElementType::Float(bits) => json!({ "kind": "float", "bits": bits }),
        ElementType::Int(bits) => json!({ "kind": "int", "bits": bits }),
        ElementType::Uint(bits) => json!({ "kind": "uint", "bits": bits }),
        other => json!({ "kind": format!("{other:?}") }),
    }
}

/// Every group in the tree, by the path `arrays_qualified` uses for them.
fn groups_by_path(group: &Group) -> BTreeMap<String, &Group> {
    fn walk<'a>(group: &'a Group, path: String, out: &mut BTreeMap<String, &'a Group>) {
        for child in &group.groups {
            let child_path = if path.is_empty() {
                child.name.clone()
            } else {
                format!("{path}/{}", child.name)
            };
            walk(child, child_path, out);
        }
        out.insert(path, group);
    }
    let mut out = BTreeMap::new();
    walk(group, String::new(), &mut out);
    out
}

fn ranges(list: &Value) -> Vec<Range<u64>> {
    list.as_array()
        .expect("ranges")
        .iter()
        .map(|pair| pair[0].as_u64().unwrap()..pair[1].as_u64().unwrap())
        .collect()
}

fn whole(shape: &Value) -> Vec<Range<u64>> {
    shape
        .as_array()
        .expect("shape")
        .iter()
        .map(|n| 0..n.as_u64().unwrap())
        .collect()
}

/// Each committed store, opened, with its oracle entry.
fn stores() -> Vec<(String, Recording<MemoryObjects>, Value)> {
    let oracle = oracle("stores_oracle.json");
    oracle
        .as_object()
        .expect("an object of stores")
        .iter()
        .map(|(name, want)| {
            (
                name.clone(),
                load(&format!("tests/fixtures/stores/{name}")),
                want.clone(),
            )
        })
        .collect()
}

/// The structure: groups and their attributes, and for every array its
/// element type, dimensions, chunk grid and attributes — and exactly the
/// arrays zarr-python lists, less the ones this crate leaves out and says so.
#[test]
fn every_store_lists_what_zarr_python_lists() {
    let mut arrays_checked = 0;
    for (name, objects, want) in stores() {
        let store = ZarrStore::open(&objects).unwrap_or_else(|e| panic!("{name}: {e}"));
        let source: &dyn ArraySource = &store;

        let groups = groups_by_path(source.group());
        let want_groups = want["groups"].as_object().unwrap();
        assert_eq!(
            groups.keys().cloned().collect::<BTreeSet<_>>(),
            want_groups.keys().cloned().collect::<BTreeSet<_>>(),
            "{name}: groups"
        );
        for (path, group) in &groups {
            let got: serde_json::Map<String, Value> = group
                .attributes
                .iter()
                .map(|a| (a.name.clone(), attribute_json(&a.value)))
                .collect();
            assert_eq!(
                Value::Object(got),
                want_groups[path],
                "{name}: group {path:?} attributes"
            );
        }

        let listed: BTreeMap<String, _> = source.group().arrays_qualified().into_iter().collect();
        let want_arrays = want["arrays"].as_object().unwrap();
        assert_eq!(
            listed.keys().cloned().collect::<BTreeSet<_>>(),
            want_arrays.keys().cloned().collect::<BTreeSet<_>>(),
            "{name}: arrays"
        );
        // The walker names an unnamed axis by netCDF-C's phony rule, one
        // allocator per group, in listing order — replayed here with core's
        // allocator, so the expectation is the rule and not the walker's copy
        // of it.
        let mut phony: BTreeMap<String, PhonyDimensions> = BTreeMap::new();
        // An array whose names give a dimension another length is on
        // anonymous axes, every one (#2459).
        let unnamed: BTreeSet<&str> = want["unnamed"]
            .as_array()
            .expect("the arrays listed on anonymous axes")
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for (path, array) in &listed {
            let expected = &want_arrays[path];
            let grid = array.chunk_grid.as_ref().expect("a Zarr array is chunked");
            assert_eq!(
                json!(grid.shape()),
                expected["shape"],
                "{name}/{path}: shape"
            );
            assert_eq!(
                json!(grid.chunk_shape()),
                expected["chunks"],
                "{name}/{path}: chunks"
            );
            assert_eq!(
                element_json(&array.element_type),
                expected["element"],
                "{name}/{path}: element type"
            );
            let stated: Vec<Option<String>> = (0..grid.rank())
                .map(|axis| {
                    expected["dimensions"]
                        .get(axis)
                        .and_then(Value::as_str)
                        .filter(|_| !unnamed.contains(path.as_str()))
                        .map(str::to_string)
                })
                .collect();
            let unnamed: Vec<u64> = stated
                .iter()
                .zip(grid.shape())
                .filter(|(name, _)| name.is_none())
                .map(|(_, length)| *length)
                .collect();
            let group = path.rsplit_once('/').map_or("", |(g, _)| g).to_string();
            let mut invented = phony
                .entry(group)
                .or_default()
                .axes_for(&unnamed, &[])
                .into_iter();
            let want_dims: Vec<String> = stated
                .into_iter()
                .map(|name| name.or_else(|| invented.next()).unwrap_or_default())
                .collect();
            assert_eq!(array.dimensions, want_dims, "{name}/{path}: dimensions");
            let got: serde_json::Map<String, Value> = array
                .attributes
                .iter()
                .map(|a| (a.name.clone(), attribute_json(&a.value)))
                .collect();
            assert_eq!(
                Value::Object(got),
                expected["attributes"],
                "{name}/{path}: attributes"
            );
            arrays_checked += 1;
        }

        let left_out: BTreeSet<String> = store.left_out().into_iter().map(|l| l.name).collect();
        let want_left_out: BTreeSet<String> = want["left_out"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(left_out, want_left_out, "{name}: arrays left out");
    }
    assert!(
        arrays_checked >= 15,
        "only {arrays_checked} arrays compared"
    );
}

/// The values: every array's full read and a region crossing chunk
/// boundaries, as zarr-python reads them — absent chunks as the fill value,
/// ragged edges trimmed, shards unpacked.
#[test]
fn every_array_reads_what_zarr_python_reads() {
    let mut reads = 0;
    for (name, objects, want) in stores() {
        let store = ZarrStore::open(&objects).unwrap_or_else(|e| panic!("{name}: {e}"));
        let source: &dyn ArraySource = &store;
        let unreadable: BTreeSet<&str> = want["unreadable"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for (path, expected) in want["arrays"].as_object().unwrap() {
            if unreadable.contains(path.as_str()) {
                continue;
            }
            let full = source
                .read_region(path, &whole(&expected["shape"]))
                .unwrap_or_else(|e| panic!("{name}/{path}: {e}"));
            assert_cells(
                &full,
                &cells(&expected["values"]),
                &format!("{name}/{path} full"),
            );
            let region = ranges(&expected["region"]["ranges"]);
            let part = source
                .read_region(path, &region)
                .unwrap_or_else(|e| panic!("{name}/{path} {region:?}: {e}"));
            assert_cells(
                &part,
                &cells(&expected["region"]["values"]),
                &format!("{name}/{path} {region:?}"),
            );
            reads += 2;
        }
    }
    assert!(reads >= 30, "only {reads} reads compared");
}

/// The physical values of xarray's CF encoding, in both editions, equal what
/// xarray decodes — through core's one CF rule and the two presentation rules
/// the walker applies to `_FillValue`.
#[test]
fn physical_reads_match_xarray() {
    let mut compared = 0;
    for (name, objects, want) in stores() {
        let store = ZarrStore::open(&objects).unwrap_or_else(|e| panic!("{name}: {e}"));
        let source: &dyn ArraySource = &store;
        for (path, expected) in want["arrays"].as_object().unwrap() {
            let Some(physical) = expected.get("physical") else {
                continue;
            };
            let got = source
                .read_region_physical(path, &whole(&expected["shape"]))
                .unwrap_or_else(|e| panic!("{name}/{path}: {e}"));
            assert_cells(&got, &cells(physical), &format!("{name}/{path} physical"));
            compared += 1;
        }
    }
    // `t`, `a`, `lat`, `lon`, in each of two editions.
    assert_eq!(compared, 8, "physical arrays compared");
}

/// Looking an array up by name finds what listing the tree finds, for every
/// name in every committed store.
///
/// `Group::array_qualified` descends by path segment where `arrays_qualified`
/// builds the whole list, and the two have to agree exactly or a cheap lookup is
/// a wrong lookup (#709). Equality is checked **by address**, not by value: two
/// arrays in one store can describe the same shape, dtype and attributes, and a
/// descent that landed on the wrong one of those would compare equal.
#[test]
fn array_lookup_agrees_with_listing_on_every_fixture() {
    let mut checked = 0usize;
    for (name, objects, _) in stores() {
        let store = ZarrStore::open(&objects).unwrap_or_else(|e| panic!("{name}: {e}"));
        let group = store.group();
        let listed = group.arrays_qualified();
        assert!(!listed.is_empty(), "{name} lists no arrays");
        for (qualified, array) in &listed {
            let found = group.array_qualified(qualified).unwrap_or_else(|| {
                panic!("{name}: listing spells {qualified:?}, lookup misses it")
            });
            assert!(
                std::ptr::eq(found, *array),
                "{name}: {qualified:?} resolved to a different array than the listing names"
            );
            checked += 1;
        }
        // A name no listing produced resolves to nothing, rather than to
        // whatever the descent bumped into on the way.
        assert!(group.array_qualified("no/such/array").is_none(), "{name}");
        assert!(group.array_qualified("").is_none(), "{name}");
    }
    assert!(checked > 10, "only {checked} names compared");
}

/// A store of enough arrays that it answers from its index (#2495), in
/// nested groups and at the root, finds what the descent finds, by address,
/// for every name and for names it does not hold, asked more than once each.
#[test]
fn an_indexed_lookup_agrees_with_the_descent() {
    let array = json!({
        "zarr_format": 3, "node_type": "array", "shape": [1], "data_type": "float64",
        "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [1]}},
        "chunk_key_encoding": {"name": "default", "configuration": {"separator": "/"}},
        "fill_value": 0.0, "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}],
        "dimension_names": ["x"], "attributes": {},
    });
    let group = br#"{"zarr_format":3,"node_type":"group","attributes":{}}"#.to_vec();
    let mut objects = MemoryObjects::new();
    for key in ["zarr.json", "g/zarr.json", "g/h/zarr.json"] {
        objects.insert(key.to_string(), group.clone());
    }
    let n = fieldglass_core::ArrayIndex::BUILT_FROM;
    for i in 0..n {
        for prefix in ["", "g/", "g/h/"] {
            objects.insert(
                format!("{prefix}v{i}/zarr.json"),
                array.to_string().into_bytes(),
            );
        }
    }
    let store = ZarrStore::open(&objects).expect("opens");
    let tree = store.group();
    let listed = tree.arrays_qualified();
    assert_eq!(listed.len(), 3 * n);
    let mut names: Vec<String> = listed.iter().map(|(name, _)| name.clone()).collect();
    names.extend(["", "g", "g/", "g/h", "g/h/v", "h/v0", "v1000"].map(String::from));
    for _ in 0..2 {
        for name in &names {
            let want = tree.array_qualified(name).map(std::ptr::from_ref);
            assert_eq!(store.array(name).map(std::ptr::from_ref), want, "{name:?}");
        }
    }
}

/// The region cap is core's field cap, and it is one element wide.
///
/// Three crates used to state this number and two of them disagreed while their
/// doc comments claimed to match, so a field between 67 M and 200 M points was
/// accepted by one reader and refused by another (#707). What is checked here is
/// that this reader's threshold *is* `fieldglass_core::MAX_FIELD_POINTS` — both
/// as a constant and in the number the refusal names, since a caller reads the
/// message and not the constant.
///
/// A region of exactly the cap is not refused, and that follows from the
/// comparison rather than from a second fixture: the guard is `count <= CAP`, so
/// naming `CAP` as the bound it exceeded proves `CAP` itself passes. Running it
/// would mean letting the decode allocate a gigabyte.
#[test]
fn the_region_cap_is_the_core_field_cap() {
    const CAP: u64 = fieldglass_core::MAX_FIELD_POINTS as u64;
    assert_eq!(
        fieldglass_zarr::MAX_REGION_ELEMENTS,
        CAP,
        "this crate's cap must be core's, not a second copy of the number"
    );

    let over = CAP + 1;
    // One chunk spanning the whole array, so the chunk-count cap cannot be what
    // refuses this and the element count is what is under test.
    let zarray = format!(
        r#"{{"zarr_format": 2, "shape": [{over}], "chunks": [{over}],
            "dtype": "<f8", "fill_value": 0, "compressor": null, "filters": null,
            "order": "C"}}"#
    );
    let objects = MemoryObjects::from_iter([
        (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec()),
        ("wide/.zarray".to_string(), zarray.into_bytes()),
    ]);
    let store = ZarrStore::open(&objects).expect("describing it costs nothing");
    let source: &dyn ArraySource = &store;

    let err = source
        .read_region("wide", &[0..over])
        .expect_err("one element past the cap");
    let msg = err.to_string();
    assert!(
        msg.contains(&CAP.to_string()),
        "the refusal must name the cap it enforces: {msg}"
    );
    assert!(
        msg.contains(&over.to_string()) || msg.contains("elements"),
        "and what was asked for: {msg}"
    );
}

/// An array whose codec the crate does not decode is listed and fails only
/// when read, naming the codec; the array beside it reads.
#[test]
fn an_undecodable_codec_fails_only_its_array() {
    let objects = load("tests/fixtures/stores/v2_problems");
    let store = ZarrStore::open(&objects).expect("the store opens");
    let source: &dyn ArraySource = &store;
    assert!(source.array("bz").is_some(), "listed");
    let err = source
        .read_region("bz", &[0..4])
        .expect_err("bz2 is refused");
    assert!(err.to_string().contains("bz2"), "{err}");
    assert!(source.read_region("ok", &[0..4]).is_ok());
    // The two left out say why.
    let left_out = source.left_out();
    let why: BTreeMap<&str, &str> = left_out
        .iter()
        .map(|l| (l.name.as_str(), l.reason.as_str()))
        .collect();
    assert!(!why["names"].is_empty());
    // `x2` gives `x` a second length, and is listed on an anonymous axis of
    // its own, so it reads its own values (#2459).
    assert!(!why.contains_key("x2"), "{why:?}");
    assert_eq!(
        source.read_region("x2", &[0..5]).expect("listed"),
        [Some(5.0); 5]
    );
}

/// Each array `v2_problems` leaves out says why as a code as well as in prose
/// (#1129): `names` is text. `x2`, which gives `x` a second length, is listed
/// (#2459).
#[test]
fn each_array_left_out_says_why_in_a_code() {
    let objects = load("tests/fixtures/stores/v2_problems");
    let store = ZarrStore::open(&objects).expect("the store opens");
    let causes: BTreeMap<String, LeftOutCause> = store
        .left_out()
        .into_iter()
        .map(|l| (l.name, l.cause))
        .collect();
    assert_eq!(
        causes,
        BTreeMap::from([("names".to_string(), LeftOutCause::Text)])
    );
}

/// The codes `v2_problems` does not reach, each from the one document that
/// earns it: a type this crate does not decode, a valid feature it does not
/// read, and a document that does not parse (#1129).
#[test]
fn every_kind_of_refused_document_gets_its_own_code() {
    // `dtype` last, so a case can follow it with a key that overrides one
    // above (JSON objects keep the last of a repeated key here).
    let v2 = |dtype: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": [4], "chunks": [4], "fill_value": 0,
                "compressor": null, "filters": null, "order": "C", "dtype": {dtype}}}"#
        )
        .into_bytes()
    };
    let v3 = |data_type: &str, grid: &str| {
        format!(
            r#"{{"zarr_format": 3, "node_type": "array", "shape": [4], "data_type": {data_type},
                "chunk_grid": {{"name": "{grid}", "configuration": {{"chunk_shape": [4]}}}},
                "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
                "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}]}}"#
        )
        .into_bytes()
    };
    let dtype = |d: &str| LeftOutCause::unsupported_dtype(d);
    let cases: Vec<(&str, Vec<u8>, u8, LeftOutCause)> = vec![
        ("half", v2(r#""<f2""#), 2, dtype("<f2")),
        ("complex", v2(r#""<c8""#), 2, dtype("<c8")),
        ("bytes", v2(r#""|S4""#), 2, LeftOutCause::Text),
        ("record", v2(r#"[["a", "<f4"]]"#), 2, dtype("structured")),
        ("odd_order", v2(r#""=f4""#), 2, dtype("=f4")),
        // A kind or byte order the v2 spec does not define is a broken
        // document, not a type this crate leaves alone (#1061).
        (
            "bad_kind",
            v2(r#""<x4""#),
            2,
            LeftOutCause::unreadable_document(".zarray"),
        ),
        (
            "bad_order",
            v2(r#""!f4""#),
            2,
            LeftOutCause::unreadable_document(".zarray"),
        ),
        // A datetime or timedelta with its unit is a valid type this crate
        // does not decode (#1061).
        ("datetime", v2(r#""<M8[ns]""#), 2, dtype("<M8[ns]")),
        ("timedelta", v2(r#""<m8[s]""#), 2, dtype("<m8[s]")),
        (
            "no_dtype",
            br#"{"zarr_format": 2, "shape": [4], "chunks": [4]}"#.to_vec(),
            2,
            LeftOutCause::unreadable_document(".zarray"),
        ),
        // zarr-python 2 and xarray write strings as objects with a string
        // codec; an object array with none is not text.
        (
            "vlen_utf8",
            v2(r#""|O", "filters": [{"id": "vlen-utf8"}]"#),
            2,
            LeftOutCause::Text,
        ),
        (
            "vlen_bytes",
            v2(r#""|O", "filters": [{"id": "vlen-bytes"}]"#),
            2,
            LeftOutCause::Text,
        ),
        ("objects", v2(r#""|O""#), 2, dtype("|O")),
        // A broken shape is what refused this one, though its type is one
        // this crate does not decode either: the code follows the refusal.
        (
            "bad_shape",
            br#"{"zarr_format": 2, "shape": "four", "chunks": [4], "dtype": "<f2"}"#.to_vec(),
            2,
            LeftOutCause::unreadable_document(".zarray"),
        ),
        (
            "ragged_half",
            v3(r#""float16""#, "rectilinear"),
            3,
            LeftOutCause::RectilinearChunks,
        ),
        ("text3", v3(r#""string""#, "regular"), 3, LeftOutCause::Text),
        (
            "utf8_3",
            v3(r#""variable_length_utf8""#, "regular"),
            3,
            LeftOutCause::Text,
        ),
        (
            "utf32_3",
            v3(
                r#"{"name": "fixed_length_utf32", "configuration": {"length_bytes": 16}}"#,
                "regular",
            ),
            3,
            LeftOutCause::Text,
        ),
        (
            "raw3",
            v3(
                r#"{"name": "raw_bytes", "configuration": {"length_bytes": 4}}"#,
                "regular",
            ),
            3,
            dtype("raw_bytes"),
        ),
        (
            "ext3",
            v3(r#"{"name": "numpy.datetime64"}"#, "regular"),
            3,
            dtype("numpy.datetime64"),
        ),
        (
            "ragged",
            v3(r#""float32""#, "rectilinear"),
            3,
            LeftOutCause::RectilinearChunks,
        ),
        // Any other chunk grid has no code of its own.
        (
            "irregular",
            v3(r#""float32""#, "irregular"),
            3,
            LeftOutCause::Unsupported,
        ),
    ];
    for (name, document, edition, want) in cases {
        let (root, key) = if edition == 3 {
            (
                (
                    "zarr.json".to_string(),
                    br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
                ),
                format!("{name}/zarr.json"),
            )
        } else {
            (
                (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec()),
                format!("{name}/.zarray"),
            )
        };
        let objects = MemoryObjects::from_iter([root, (key, document)]);
        let store = ZarrStore::open(&objects).expect("one bad array does not fail the store");
        let left = store.left_out();
        assert_eq!(left.len(), 1, "{name}: {left:?}");
        assert_eq!(left[0].name, name);
        assert!(!left[0].reason.is_empty(), "{name}: and the prose");
        assert_eq!(left[0].cause, want, "{name}: {}", left[0].reason);
    }
}

/// An array document whose `zarr_format` names no edition is damaged, and one
/// that names an edition above 3 is valid and not read (#2260). Version 1 had
/// no `.zarray` or `zarr.json`, so 1 in one is damage, and so is v3's number
/// in a `.zarray` or v2's in a `zarr.json`: a document at odds with itself.
#[test]
fn an_array_documents_zarr_format_follows_the_edition_rule() {
    let v2 = |format: u64| {
        format!(
            r#"{{"zarr_format": {format}, "shape": [4], "chunks": [4], "dtype": "<f4",
                "fill_value": 0, "compressor": null, "filters": null, "order": "C"}}"#
        )
        .into_bytes()
    };
    let v3 = |format: u64| {
        format!(
            r#"{{"zarr_format": {format}, "node_type": "array", "shape": [4],
                "data_type": "float32",
                "chunk_grid": {{"name": "regular", "configuration": {{"chunk_shape": [4]}}}},
                "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
                "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}]}}"#
        )
        .into_bytes()
    };
    for (format, damaged) in [(0, true), (1, true), (4, false), (255, false)] {
        for edition in [2u8, 3] {
            let (root, key, document) = if edition == 3 {
                (
                    (
                        "zarr.json".to_string(),
                        br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
                    ),
                    "a/zarr.json",
                    v3(format),
                )
            } else {
                (
                    (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec()),
                    "a/.zarray",
                    v2(format),
                )
            };
            let objects = MemoryObjects::from_iter([root, (key.to_string(), document)]);
            let store = ZarrStore::open(&objects).expect("one array does not fail the store");
            let left = store.left_out();
            assert_eq!(left.len(), 1, "{key} {format}: {left:?}");
            // Damage names the document it is in (#2389).
            let want = if damaged {
                LeftOutCause::unreadable_document(document_of(key))
            } else {
                LeftOutCause::Unsupported
            };
            assert_eq!(left[0].cause, want, "{key} {format}: {}", left[0].reason);
        }
    }
    // The other edition's number stays damage.
    for (key, document) in [("a/zarr.json", v3(2)), ("a/.zarray", v2(3))] {
        let root = if key.ends_with("zarr.json") {
            (
                "zarr.json".to_string(),
                br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
            )
        } else {
            (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec())
        };
        let objects = MemoryObjects::from_iter([root, (key.to_string(), document)]);
        let store = ZarrStore::open(&objects).expect("opens");
        let left = store.left_out();
        assert_eq!(left.len(), 1, "{key}: {left:?}");
        assert_eq!(
            left[0].cause,
            LeftOutCause::unreadable_document(document_of(key)),
            "{key}"
        );
    }
}

/// The file name of a store key: what an unreadable document's code names.
fn document_of(key: &str) -> &str {
    key.rsplit('/').next().unwrap_or(key)
}

/// A group's document states the edition too, and is held to the rule its
/// arrays are (#2291). A group whose stated version is refused, the root's
/// included (#2338), is listed with no attributes and a finding naming its
/// document, and the arrays under it, which state their own edition, are
/// read. One that states none is read as the edition its file name fixes,
/// with a finding, and keeps its attributes (#2338). Before #2291 a group's
/// `zarr_format` was never read, and every one of these opened as a group.
#[test]
fn a_group_documents_zarr_format_follows_the_edition_rule() {
    let v2_array = br#"{"zarr_format": 2, "shape": [4], "chunks": [4], "dtype": "<f4",
        "fill_value": 0, "compressor": null, "filters": null, "order": "C"}"#;
    let v3_array = br#"{"zarr_format": 3, "node_type": "array", "shape": [4],
        "data_type": "float32",
        "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [4]}},
        "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
        "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]}"#;
    let attrs = br#"{"title": "kept"}"#;
    // Each stated value (`None`: no `zarr_format`), and whether it is damage,
    // for a v2 and a v3 document. The other edition's number is damage.
    // A `.zgroup` stating none is read as 2, and a `zarr.json` stating none
    // as 3, below.
    let rows: [(Option<&str>, Option<&str>, bool); 9] = [
        (Some("0"), Some("0"), true),
        (Some("1"), Some("1"), true),
        (Some("4"), Some("4"), false),
        (Some("255"), Some("255"), false),
        (Some("3"), Some("2"), true),
        (None, Some("null"), true),
        (Some(r#""2""#), Some(r#""3""#), true),
        (Some("2.5"), Some("3.5"), true),
        (Some("-2"), Some("-3"), true),
    ];
    let v2_group = |stated: Option<&str>| match stated {
        Some(v) => format!(r#"{{"zarr_format": {v}}}"#),
        None => "{}".to_string(),
    };
    let v3_group = |stated: Option<&str>| match stated {
        Some(v) => format!(
            r#"{{"zarr_format": {v}, "node_type": "group", "attributes": {{"title": "kept"}}}}"#
        ),
        None => r#"{"node_type": "group", "attributes": {"title": "kept"}}"#.to_string(),
    };
    let consolidated = |root: &str, nested: &str| {
        let doc = format!(
            r#"{{"zarr_consolidated_format": 1, "metadata": {{
                ".zgroup": {root}, ".zattrs": {{"title": "kept"}},
                "g/.zgroup": {nested}, "g/.zattrs": {{"title": "kept"}},
                "g/a/.zarray": {array}}}}}"#,
            array = std::str::from_utf8(v2_array).unwrap()
        );
        MemoryObjects::from_iter([(".zmetadata".to_string(), doc.into_bytes())])
    };
    let good2 = Some("2");
    let good3 = Some("3");
    for (v2, v3, damaged) in rows {
        let label = format!("{v2:?}/{v3:?}");
        let walked2 = |root: Option<&str>, nested: Option<&str>| {
            MemoryObjects::from_iter([
                (".zgroup".to_string(), v2_group(root).into_bytes()),
                (".zattrs".to_string(), attrs.to_vec()),
                ("g/.zgroup".to_string(), v2_group(nested).into_bytes()),
                ("g/.zattrs".to_string(), attrs.to_vec()),
                ("g/a/.zarray".to_string(), v2_array.to_vec()),
            ])
        };
        let walked3 = |root: Option<&str>, nested: Option<&str>| {
            MemoryObjects::from_iter([
                ("zarr.json".to_string(), v3_group(root).into_bytes()),
                ("g/zarr.json".to_string(), v3_group(nested).into_bytes()),
                ("g/a/zarr.json".to_string(), v3_array.to_vec()),
            ])
        };
        // The root group, then a group below it, in each layout: listed,
        // the refused one without its attributes, and g/a read.
        // `true` for a document read from the `.zmetadata`, which a
        // finding names, and the key in its message (#2577).
        let cases = [
            (".zgroup", false, true, v2, walked2(v2, good2)),
            (
                ".zgroup",
                true,
                true,
                v2,
                consolidated(&v2_group(v2), &v2_group(good2)),
            ),
            ("zarr.json", false, true, v3, walked3(v3, good3)),
            ("g/.zgroup", false, false, v2, walked2(good2, v2)),
            (
                "g/.zgroup",
                true,
                false,
                v2,
                consolidated(&v2_group(good2), &v2_group(v2)),
            ),
            ("g/zarr.json", false, false, v3, walked3(good3, v3)),
        ];
        for (key, in_zmetadata, root, stated, objects) in cases {
            let what = format!("{key} {label}");
            let (object, shown) = if in_zmetadata {
                (
                    ".zmetadata",
                    format!("the metadata entry \"{key}\" of \".zmetadata\""),
                )
            } else {
                (key, format!("\"{key}\""))
            };
            let store = ZarrStore::open(&objects).unwrap_or_else(|e| panic!("{what}: {e}"));
            let group = if root {
                store.group()
            } else {
                &store.group().groups[0]
            };
            let findings = store.findings();
            assert_eq!(findings.len(), 1, "{what}: {findings:?}");
            let f = &findings[0];
            // Damage breaks the edition's rule; a version newer than this
            // reader reads breaks none, and is the reader's limit.
            let rule = if damaged {
                "zarr.metadata.zarr-format"
            } else {
                "fieldglass.zarr.edition-limit"
            };
            assert_eq!(f.rule().id(), rule, "{what}");
            assert_eq!(f.object(), Some(object), "{what}");
            if stated.is_none() {
                // Read as 2, which `.zgroup` fixes, keeping its attributes.
                assert_eq!(f.action(), ReaderAction::Repaired, "{what}");
                assert_eq!(group.attributes.len(), 1, "{what}");
            } else {
                assert_eq!(f.action(), ReaderAction::Ignored, "{what}");
                assert!(
                    f.message().contains("zarr_format"),
                    "{what}: {}",
                    f.message()
                );
                // The reader's words, without the lead its error's text
                // opens with (#2408).
                let words = f.message();
                assert!(
                    words.starts_with(&format!("{shown} is not read (")),
                    "{what}: {words}"
                );
                assert!(
                    !words.contains("parse error:") && !words.contains("unsupported:"),
                    "{what}: {words}"
                );
                let unread = if root {
                    store.global_attributes_not_read()
                } else {
                    store.attributes_not_read("g")
                };
                let unread = unread.unwrap_or_default();
                assert!(
                    !unread.contains("parse error:") && !unread.contains("unsupported:"),
                    "{what}: {unread}"
                );
                assert!(
                    group.attributes.is_empty(),
                    "{what}: {:?}",
                    group.attributes
                );
                assert_eq!(store.global_attributes_not_read().is_some(), root, "{what}");
            }
            assert_eq!(
                store.group().arrays_qualified().len(),
                1,
                "{what}: g/a is read"
            );
            assert!(store.left_out().is_empty(), "{what}");
        }
    }
    // Each layout with every document right keeps the group's attributes, and
    // a version written as a whole number with a fraction of 0 is that number,
    // as JSON Schema reads an integer.
    for (what, objects) in [
        ("v2", walked_ok(v2_array, attrs, "2")),
        ("v2 2.0", walked_ok(v2_array, attrs, "2.0")),
    ] {
        let store = ZarrStore::open(&objects).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(store.group().groups[0].attributes.len(), 1, "{what}");
    }
    let whole = MemoryObjects::from_iter([
        ("zarr.json".to_string(), v3_group(Some("3.0")).into_bytes()),
        ("g/zarr.json".to_string(), v3_group(good3).into_bytes()),
    ]);
    let store = ZarrStore::open(&whole).expect("3.0 is 3");
    assert_eq!(store.group().groups[0].attributes.len(), 1);
    assert_eq!(store.group().attributes.len(), 1);

    // A `zarr.json` that states no `zarr_format` is read as 3, which its
    // name fixes, root, group and array alike, keeping its attributes and
    // its arrays (orchestrator decision under the owner's repair rule).
    let v3_array_without = std::str::from_utf8(v3_array)
        .unwrap()
        .replace(r#""zarr_format": 3, "#, "");
    assert!(!v3_array_without.contains("zarr_format"));
    let without = MemoryObjects::from_iter([
        ("zarr.json".to_string(), v3_group(None).into_bytes()),
        ("g/zarr.json".to_string(), v3_group(None).into_bytes()),
        ("g/a/zarr.json".to_string(), v3_array_without.into_bytes()),
    ]);
    let store = ZarrStore::open(&without).expect("read as v3");
    assert_eq!(store.group().attributes.len(), 1);
    let g = &store.group().groups[0];
    assert_eq!(g.attributes.len(), 1);
    assert_eq!(g.arrays.len(), 1);
    assert!(store.left_out().is_empty());
}

/// A v2 store whose root and `g` groups state `zarr_format` as `stated`.
fn walked_ok(array: &[u8], attrs: &[u8], stated: &str) -> MemoryObjects {
    MemoryObjects::from_iter([
        (
            ".zgroup".to_string(),
            format!(r#"{{"zarr_format": {stated}}}"#).into_bytes(),
        ),
        (
            "g/.zgroup".to_string(),
            format!(r#"{{"zarr_format": {stated}}}"#).into_bytes(),
        ),
        ("g/.zattrs".to_string(), attrs.to_vec()),
        ("g/a/.zarray".to_string(), array.to_vec()),
    ])
}

/// A `.zmetadata` states the version of the consolidated format, of which
/// only 1 is defined (#2291): 0 or a non-numeric one is damage, and one
/// above 1 may be newer and is not read. Either refuses the open. One that
/// is absent is read as 1.
/// Before, it was never read.
#[test]
fn a_consolidated_formats_version_follows_the_rule() {
    use fieldglass_core::FieldglassError;
    let store = |stated: &str| {
        let field = if stated.is_empty() {
            String::new()
        } else {
            format!(r#""zarr_consolidated_format": {stated}, "#)
        };
        let doc = format!(r#"{{{field}"metadata": {{".zgroup": {{"zarr_format": 2}}}}}}"#);
        ZarrStore::open(MemoryObjects::from_iter([(
            ".zmetadata".to_string(),
            doc.into_bytes(),
        )]))
    };
    // Absent, it is read as 1, the only version (orchestrator decision under
    // the owner's repair rule).
    for stated in ["1", "1.0", ""] {
        assert!(store(stated).is_ok(), "{stated}");
    }
    for stated in ["0", r#""1""#, "0.5", "null"] {
        assert!(
            matches!(store(stated), Err(FieldglassError::Parse(_))),
            "{stated}"
        );
    }
    for stated in ["2", "255"] {
        assert!(
            matches!(store(stated), Err(FieldglassError::UnsupportedSection(_))),
            "{stated}"
        );
    }
}

/// Opening a consolidated store reads its root documents and nothing else, in
/// one prefetch batch; a region read prefetches exactly the chunk keys it
/// covers, once, and reads each of them — absent ones included, since asking is
/// how absence is learned.
#[test]
fn reads_are_what_they_should_be() {
    let root_batch = vec![
        "zarr.json".to_string(),
        ".zmetadata".to_string(),
        ".zgroup".to_string(),
        ".zarray".to_string(),
        ".zattrs".to_string(),
    ];

    let v3 = load("tests/fixtures/stores/v3_nested");
    let store = ZarrStore::open(&v3).expect("opens");
    assert_eq!(v3.key_prefetches(), vec![root_batch.clone()]);
    assert_eq!(v3.gets(), vec!["zarr.json".to_string()]);

    v3.clear();
    let source: &dyn ArraySource = &store;
    // Rows 1..3 and columns 2..5 of a 2x3-chunked 5x7 array touch chunks
    // (0,0), (0,1), (1,0) and (1,1).
    source.read_region("temp", &[1..3, 2..5]).expect("reads");
    let keys: Vec<String> = ["c/0/0", "c/0/1", "c/1/0", "c/1/1"]
        .iter()
        .map(|k| format!("temp/{k}"))
        .collect();
    assert_eq!(v3.key_prefetches(), vec![keys.clone()]);
    assert_eq!(v3.gets(), keys);

    let v2 = load("tests/fixtures/stores/v2_nested");
    ZarrStore::open(&v2).expect("opens");
    assert_eq!(v2.key_prefetches(), vec![root_batch]);
    assert_eq!(
        v2.gets(),
        vec!["zarr.json".to_string(), ".zmetadata".to_string()]
    );

    // Without consolidated metadata the store is descended, one batch of
    // metadata documents per level — not one request per document, and not a
    // listing of the whole store.
    let listed = load("tests/fixtures/stores/v2_slash");
    ZarrStore::open(&listed).expect("opens");
    let batches = listed.key_prefetches();
    assert_eq!(
        batches.len(),
        4,
        "the root batch, then one per level of the hierarchy: {batches:?}"
    );
    assert!(
        batches[1..]
            .iter()
            .flatten()
            .all(|k| V2_DOCS.iter().any(|doc| k.ends_with(doc))),
        "every batch after the root holds only metadata documents: {batches:?}"
    );
}

/// `chunk_keys` names exactly the objects a read of the same region fetches,
/// in the same order, for every key spelling and for shards (#1083). A host
/// that plans with it and fetches only what it names holds everything the read
/// will ask for.
#[test]
fn the_planned_keys_are_the_ones_a_read_fetches() {
    for (store, array, region) in [
        // `c/` keys, v3.
        ("stores/v3_nested", "temp", vec![1..3, 2..5]),
        // `.` keys, v2, ragged at both far edges.
        ("stores/v2_nested", "temp", vec![3..5, 4..7]),
        // `/` keys under the v2 encoding.
        ("stores/v2_slash", "temp", vec![0..5, 0..7]),
        // v3 with v2 keys.
        ("stores/v3_v2keys", "k", vec![0..4, 2..4]),
        // Shards: the objects are the shards, one of them never written.
        ("stores/v3_sharded", "s", vec![0..5, 3..5]),
        // The window store: three axes, one step of the leading one.
        ("windows/window_v3", "t2m", vec![1..2, 3..7, 2..5]),
    ] {
        let objects = load(&format!("tests/fixtures/{store}"));
        let zarr = ZarrStore::open(&objects).expect("opens");
        let planned = zarr.chunk_keys(array, &region).expect("plans");
        objects.clear();
        let source: &dyn ArraySource = &zarr;
        source.read_region(array, &region).expect("reads");
        let keys: Vec<String> = planned.iter().map(|(_, key)| key.clone()).collect();
        assert_eq!(objects.gets(), keys, "{store}: the read fetched other keys");
        for (index, key) in &planned {
            let rebuilt = zarr.chunk_keys(array, &chunk_region(source, array, index));
            assert_eq!(
                rebuilt.expect("plans").first().map(|(_, k)| k),
                Some(key),
                "{store}: chunk {index:?}"
            );
        }
    }

    let zarr = ZarrStore::open(load("tests/fixtures/windows/window_v2")).expect("opens");
    let planned = zarr.chunk_keys("t2m", &[2..3, 0..2, 8..12]).expect("plans");
    assert_eq!(
        planned,
        vec![(vec![2, 0, 2], "t2m/2.0.2".to_string())],
        "the v2 spelling, from the store's root"
    );
    assert!(zarr.chunk_keys("missing", &[0..1]).is_err());
    assert!(
        zarr.chunk_keys("t2m", &[0..1, 0..1]).is_err(),
        "a region of the wrong rank"
    );
    assert!(
        zarr.chunk_keys("t2m", &[0..1, 0..9, 0..1]).is_err(),
        "a region past the shape"
    );
}

/// The element region one chunk covers, from its index.
fn chunk_region(source: &dyn ArraySource, array: &str, index: &[u64]) -> Vec<Range<u64>> {
    let grid = source
        .array(array)
        .and_then(|a| a.chunk_grid.clone())
        .expect("a chunked array");
    index
        .iter()
        .zip(grid.chunk_shape())
        .zip(grid.shape())
        .map(|((i, c), n)| i * c..((i + 1) * c).min(*n))
        .collect()
}

/// The v2 metadata documents, which is all an unconsolidated walk ever fetches.
const V2_DOCS: [&str; 3] = [".zgroup", ".zarray", ".zattrs"];

/// An unconsolidated walk never lists a chunk key.
///
/// The property that decides whether opening a store on a bucket is a handful
/// of requests or a paged walk of every chunk in it. `list("")` — what this
/// walk used to do — names every chunk of every array; descending through
/// `list_children` names a directory once and never looks inside one that
/// turned out to be an array.
///
/// `v2_slash` is the fixture for it because it has both shapes of chunk key:
/// `temp/` uses `/` as its dimension separator, so its chunks are two levels
/// down, and `sub/inner/` stores its chunks directly beside its own documents.
/// A walk that listed either directory would name them.
#[test]
fn an_unconsolidated_walk_lists_no_chunk_key() {
    let listed = load("tests/fixtures/stores/v2_slash");
    let store = ZarrStore::open(&listed).expect("opens");
    // The fixture really does hold chunks, or this proves nothing.
    let chunks: Vec<String> = listed
        .inner()
        .list("")
        .expect("list")
        .into_iter()
        .filter(|k| !V2_DOCS.iter().any(|doc| k.ends_with(doc)))
        .collect();
    assert_eq!(chunks.len(), 6, "{chunks:?}");

    for key in listed.listed_keys() {
        assert!(
            key.ends_with('/') || V2_DOCS.iter().any(|doc| key.ends_with(doc)),
            "the walk listed {key:?}, which is neither a directory nor a metadata document"
        );
    }
    // It descended: the root, and the one group under it. Not the two arrays.
    assert_eq!(
        listed
            .listings()
            .iter()
            .map(|(prefix, _)| prefix.clone())
            .collect::<Vec<_>>(),
        ["", "sub/"]
    );

    // And it found the whole hierarchy anyway.
    let source: &dyn ArraySource = &store;
    let mut names: Vec<String> = source
        .group()
        .arrays_qualified()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    names.sort();
    assert_eq!(names, ["sub/inner", "temp"]);
}

/// Every non-sharded store of the codec corpus (#657) — one root array per
/// store — reads through the walker to the array it was written from. The
/// codec tests prove each chunk decodes; this proves the walk finds them,
/// spells their keys and assembles them, over every codec.
#[test]
fn every_codec_store_reads_through_the_walker() {
    let oracle = oracle("oracle.json");
    let mut compared = 0;
    for (case, entry) in oracle.as_object().unwrap() {
        if entry["sharded"].as_bool().unwrap_or(false) {
            continue;
        }
        let objects = load(&format!("tests/fixtures/{case}"));
        let store = ZarrStore::open(&objects).unwrap_or_else(|e| panic!("{case}: {e}"));
        let source: &dyn ArraySource = &store;
        let (name, array) = source
            .group()
            .arrays_qualified()
            .into_iter()
            .next()
            .expect("one array");
        let grid = array.chunk_grid.clone().expect("chunked");
        let (shape, chunk) = (grid.shape().to_vec(), grid.chunk_shape().to_vec());

        // The expected array, assembled from the oracle's chunk records by a
        // loop of this test's own rather than the walker's copy.
        let total: u64 = shape.iter().product();
        let mut expected = vec![None; total as usize];
        for record in entry["chunks"].as_array().unwrap() {
            let index: Vec<u64> = record["index"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            let values: Vec<f64> = if let Some(ramp) = record.get("ramp") {
                let (start, step) = (number(&ramp["start"]), number(&ramp["step"]));
                (0..ramp["count"].as_u64().unwrap())
                    .map(|i| start + step * i as f64)
                    .collect()
            } else {
                record["values"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(number)
                    .collect()
            };
            for (local, value) in values.iter().enumerate() {
                let mut rest = local as u64;
                let mut point = vec![0u64; chunk.len()];
                for axis in (0..chunk.len()).rev() {
                    point[axis] = index[axis] * chunk[axis] + rest % chunk[axis];
                    rest /= chunk[axis];
                }
                if point.iter().zip(&shape).all(|(p, n)| p < n) {
                    let flat = point
                        .iter()
                        .zip(&shape)
                        .fold(0u64, |acc, (p, n)| acc * n + p);
                    expected[flat as usize] = Some(*value);
                }
            }
        }

        let region: Vec<Range<u64>> = shape.iter().map(|&n| 0..n).collect();
        let got = source
            .read_region(&name, &region)
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_cells(&got, &expected, case);
        compared += 1;
    }
    assert!(compared >= 30, "only {compared} codec stores read");
}

/// An array's shape and chunk shape are numbers out of a document somebody
/// else wrote. Opening a store that declares a trillion elements allocates
/// nothing, and reading it is refused rather than attempted: the whole array
/// by the field cap, which bounds a region, and one cell of a chunk that
/// large by what the chunk holds (#2813). Stored uncompressed, it must be a
/// trillion elements long; compressed, it is past what one chunk may decode
/// to.
#[test]
fn a_hostile_shape_is_refused_rather_than_allocated() {
    let objects = MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        (
            "huge/.zarray",
            br#"{"zarr_format": 2, "shape": [1000000, 1000000], "chunks": [1000000, 1000000],
                "dtype": "<f8", "fill_value": 0, "compressor": null, "filters": null,
                "order": "C"}"#
                .to_vec(),
        ),
        ("huge/0.0", vec![0u8; 16]),
        (
            "packed/.zarray",
            br#"{"zarr_format": 2, "shape": [1000000, 1000000], "chunks": [1000000, 1000000],
                "dtype": "<f8", "fill_value": 0, "compressor": {"id": "zlib", "level": 1},
                "filters": null, "order": "C"}"#
                .to_vec(),
        ),
        ("packed/0.0", vec![0u8; 16]),
    ]);
    let store = ZarrStore::open(&objects).expect("describing it costs nothing");
    let source: &dyn ArraySource = &store;
    assert!(source.array("huge").is_some());

    let err = source
        .read_region("huge", &[0..1_000_000, 0..1_000_000])
        .expect_err("a trillion cells");
    // Core's one-field refusal, the one a NetCDF region meets too (#942).
    assert!(
        matches!(
            err,
            fieldglass_core::FieldglassError::Array(
                fieldglass_core::array::ArrayError::FieldTooLarge {
                    elements: 1_000_000_000_000,
                    ..
                }
            )
        ),
        "{err}"
    );

    // One cell, but of a chunk its 16 stored bytes cannot be. On a 32-bit
    // target its length overflows an address first, also a parse error.
    let err = source
        .read_region("huge", &[0..1, 0..1])
        .expect_err("the chunk is the problem");
    assert!(
        matches!(err, fieldglass_core::FieldglassError::Parse(_)),
        "{err}"
    );
    // One cell of a compressed chunk no read may decode.
    let err = source
        .read_region("packed", &[0..1, 0..1])
        .expect_err("the chunk is the problem");
    assert!(
        matches!(
            err,
            fieldglass_core::FieldglassError::Array(
                fieldglass_core::array::ArrayError::ChunkTooLarge {
                    bytes: 8_000_000_000_000,
                    ..
                }
            )
        ),
        "{err}"
    );

    // And a region past the shape is the array model's refusal, not a panic.
    assert!(source.read_region("huge", &[0..1_000_001, 0..1]).is_err());
}

#[test]
fn a_read_names_the_chunks_its_source_was_never_given() {
    // #1124: over what a host fetched, a chunk it was never given is not one
    // the store left unwritten, so it is refused, not read as the fill value.
    // The walk itself asks for documents speculatively, so it still opens on
    // the metadata alone, unconsolidated v2 included.
    let is_metadata = |k: &str| {
        ["zarr.json", ".zmetadata", ".zgroup", ".zarray", ".zattrs"]
            .iter()
            .any(|d| k == *d || k.ends_with(&format!("/{d}")))
    };
    for (store, array, region, given, absent) in [
        (
            "windows/window_v2",
            "t2m",
            vec![0..1, 0..3, 0..8],
            "t2m/0.0.0",
            "t2m/0.0.1",
        ),
        (
            "stores/v2_slash",
            "temp",
            vec![0..2, 0..6],
            "temp/0/0",
            "temp/0/1",
        ),
    ] {
        let all = files(&format!("tests/fixtures/{store}"));
        let mut objects = PrefetchedObjects::new();
        for (key, bytes) in &all {
            if is_metadata(key) || key == given {
                objects.insert(key.clone(), bytes.clone());
            }
        }
        let recorded = Recording::new(objects);
        let zarr = ZarrStore::open(&recorded).expect("opens on the metadata");
        let planned: Vec<String> = zarr
            .chunk_keys(array, &region)
            .expect("plans")
            .into_iter()
            .map(|(_, k)| k)
            .collect();
        assert!(planned.iter().any(|k| k == given) && planned.iter().any(|k| k == absent));
        recorded.clear();
        let err = zarr
            .read_region(array, &region)
            .expect_err("one chunk owed");
        let message = err.to_string();
        assert!(
            message.contains(&format!("{absent:?}")),
            "{store}: {message}"
        );
        assert!(
            !message.contains(&format!("{given:?}")),
            "{store}: {message}"
        );
        assert!(
            recorded.gets().is_empty(),
            "{store}: refused before any chunk is read"
        );
    }
}

#[test]
fn an_unconsolidated_node_whose_zattrs_was_never_given_is_refused() {
    // `temp/.zattrs` holds the array's dimension names and CF attributes, so a
    // store opened without it would read `temp` without them. Never given, it
    // is refused naming the key; given as absent (a 404), the array has none.
    let all = files("tests/fixtures/stores/v2_slash");
    let build = |zattrs_absent: bool| {
        let mut objects = PrefetchedObjects::new();
        for (key, bytes) in &all {
            if key == "temp/.zattrs" {
                if zattrs_absent {
                    objects.insert_absent(key.clone());
                }
            } else if V2_DOCS.iter().any(|doc| key.ends_with(doc)) {
                objects.insert(key.clone(), bytes.clone());
            }
        }
        objects
    };
    let Err(err) = ZarrStore::open(build(false)) else {
        panic!("a .zattrs is owed, so the store must not open");
    };
    assert!(err.to_string().contains(r#""temp/.zattrs""#), "{err}");
    let zarr = ZarrStore::open(build(true)).expect("opens");
    assert!(
        zarr.group()
            .arrays_qualified()
            .into_iter()
            .any(|(name, _)| name == "temp"),
        "temp opens, with no attributes"
    );
}

/// A host may hand over a path or a URL rather than a bare name; the array is
/// named by its last segment, as every other array is, and stays readable
/// (#1468). A name with nothing left, or one a listed node already holds, is
/// not used: it would leave the array unreadable or replace the node.
#[test]
fn a_root_name_is_reduced_to_its_last_segment() {
    let region: [Range<u64>; 2] = [0..1, 0..1];
    let objects = load("tests/fixtures/stores/v3_v2keys/k");
    for (given, name) in [
        ("air", "air"),
        ("data/air", "air"),
        ("air.zarr/", "air.zarr"),
        ("https://host/data/air//", "air"),
        ("/", ""),
        ("//", ""),
    ] {
        let store = ZarrStore::open_named(&objects, given).expect("opens");
        assert_eq!(listed_names(&store), [name], "{given:?}");
        store
            .read_region(name, &region)
            .unwrap_or_else(|e| panic!("{given:?} reads: {e}"));
    }

    // A consolidated document that lists a child under a root array: an
    // array has no children, so the child is ignored, with a finding, and
    // the root takes the name (#2469 note 2).
    let mut document: Value = serde_json::from_slice(
        &std::fs::read("tests/fixtures/stores/v3_v2keys/k/zarr.json").expect("read"),
    )
    .expect("json");
    let child = document.clone();
    document["consolidated_metadata"] =
        json!({ "kind": "inline", "must_understand": false, "metadata": { "air": child } });
    let collided =
        MemoryObjects::from_iter([("zarr.json".to_string(), document.to_string().into_bytes())]);
    let store = ZarrStore::open_named(&collided, "air").expect("opens");
    assert_eq!(listed_names(&store), ["air"]);
    let findings = store.findings();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].object(), Some("zarr.json"));
    assert_eq!(findings[0].found(), Some("air"));
    assert_eq!(findings[0].action(), ReaderAction::Ignored);
}

/// The qualified names of every array in `store`, in listing order.
fn listed_names<O: ObjectSource>(store: &ZarrStore<O>) -> Vec<String> {
    store
        .group()
        .arrays_qualified()
        .into_iter()
        .map(|(qualified, _)| qualified)
        .collect()
}

/// An array at the store's root has no name inside the store, so `open_named`
/// gives it the host's (#1468): listed and read under one name, for both
/// editions. `open` still lists it as the empty string, and a store whose root
/// is a group ignores the name.
#[test]
fn a_root_array_takes_the_name_the_host_gives_it() {
    for (dir, name) in [
        ("tests/fixtures/stores/v3_v2keys/k", "k"),
        ("tests/fixtures/stores/v2_nested/temp", "temp"),
    ] {
        let objects = load(dir);
        let named = ZarrStore::open_named(&objects, name).expect("opens");
        assert_eq!(listed_names(&named), [name], "{dir}");
        let region: [Range<u64>; 2] = [0..1, 0..1];
        let by_name = named.read_region(name, &region).expect("reads by name");
        assert!(by_name.iter().any(Option::is_some), "{dir}: holds values");

        let unnamed = ZarrStore::open(&objects).expect("opens");
        assert_eq!(
            listed_names(&unnamed),
            [""],
            "{dir}: unchanged without a name"
        );
        let by_empty = unnamed.read_region("", &region).expect("reads");
        assert_eq!(by_name, by_empty, "{dir}: the same array under either name");
    }

    let group = load("tests/fixtures/stores/v3_v2keys");
    let store = ZarrStore::open_named(&group, "ignored").expect("opens");
    assert_eq!(
        listed_names(&store),
        ["k"],
        "a group keeps its arrays' own names"
    );
}

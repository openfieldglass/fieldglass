//! Metadata the Zarr specs do not allow is never accepted without a word
//! (#1970): attributes that are not an object, a consolidated key with a
//! leading `/`, and a filter or order of the wrong type.
//!
//! Each goes through the real `ZarrStore` over in-memory objects, read as a
//! host reads it, through `ArraySource`.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::{ArrayMetadata, ZarrStore};

const ZARRAY: &str = r#"{"zarr_format": 2, "shape": [2, 2], "chunks": [2, 2],
    "dtype": "<i2", "fill_value": 0, "compressor": null, "filters": null, "order": "C"}"#;

fn v2_store(zattrs: &str) -> MemoryObjects {
    MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("v/.zarray", ZARRAY.as_bytes().to_vec()),
        ("v/.zattrs", zattrs.as_bytes().to_vec()),
    ])
}

fn v3_store(attributes: &str) -> MemoryObjects {
    let array = format!(
        r#"{{"zarr_format": 3, "node_type": "array", "shape": [2, 2],
        "data_type": "int16", "chunk_grid": {{"name": "regular",
        "configuration": {{"chunk_shape": [2, 2]}}}},
        "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
        "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}],
        "attributes": {attributes}}}"#
    );
    MemoryObjects::from_iter([
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("v/zarr.json", array.into_bytes()),
    ])
}

/// What a v2 `.zattrs` that is not an object does: the array still opens, its
/// attributes are empty, and the store says why instead of saying nothing.
#[cfg(feature = "codecs")]
#[test]
fn a_v2_zattrs_that_is_not_an_object_is_named() {
    for (zattrs, kind) in [("[]", "a list"), ("\"text\"", "a string"), ("null", "null")] {
        let store = ZarrStore::open(v2_store(zattrs)).expect("the store opens");
        let (_, array) = &store.group().arrays_qualified()[0];
        // Only the `_FillValue` the store presents from `fill_value`.
        assert!(
            array.attributes.iter().all(|a| a.name == "_FillValue"),
            "{zattrs}"
        );
        let note = store
            .attributes_not_read("v")
            .unwrap_or_else(|| panic!("{zattrs}: nothing said its attributes were lost"));
        assert!(note.contains(".zattrs") && note.contains(kind), "{note}");
        assert_eq!(store.global_attributes_not_read(), None, "{zattrs}");
        // The data is still readable.
        assert!(store.read_region("v", &[0..2, 0..2]).is_ok(), "{zattrs}");
    }
}

#[test]
fn a_v3_attributes_that_is_not_an_object_is_named() {
    for (attributes, kind) in [("[]", "a list"), ("\"x\"", "a string"), ("null", "null")] {
        let store = ZarrStore::open(v3_store(attributes)).expect("the store opens");
        let note = store
            .attributes_not_read("v")
            .unwrap_or_else(|| panic!("{attributes}: nothing said its attributes were lost"));
        assert!(note.contains("attributes") && note.contains(kind), "{note}");
    }
}

/// A group's attributes go on the one channel a container has for them.
#[test]
fn a_group_whose_attributes_are_not_an_object_is_named() {
    let store = ZarrStore::open(MemoryObjects::from_iter([(
        "zarr.json",
        br#"{"zarr_format": 3, "node_type": "group", "attributes": 5}"#.to_vec(),
    )]))
    .expect("opens");
    let note = store.global_attributes_not_read().expect("said");
    assert!(note.contains("a number"), "{note}");
}

/// What a valid store says: nothing.
#[test]
fn valid_attributes_and_absent_ones_say_nothing() {
    for zattrs in [r#"{"units": "K"}"#, "{}"] {
        let store = ZarrStore::open(v2_store(zattrs)).expect("opens");
        assert_eq!(store.attributes_not_read("v"), None);
        assert_eq!(store.global_attributes_not_read(), None);
    }
    let store = ZarrStore::open(v3_store("{}")).expect("opens");
    assert_eq!(store.attributes_not_read("v"), None);
}

fn consolidated(keys: &[(&str, &str)]) -> MemoryObjects {
    let mut metadata = serde_json::Map::new();
    for (key, shape) in keys {
        let document: serde_json::Value = if key.ends_with(".zarray") {
            let mut doc: serde_json::Value = serde_json::from_str(ZARRAY).expect("json");
            doc["shape"] = serde_json::from_str(shape).expect("shape");
            doc
        } else {
            serde_json::json!({"zarr_format": 2})
        };
        metadata.insert((*key).to_string(), document);
    }
    let zmetadata = serde_json::json!({"zarr_consolidated_format": 1, "metadata": metadata});
    MemoryObjects::from_iter([(".zmetadata", zmetadata.to_string().into_bytes())])
}

const SQUARE: &str = "[2, 2]";

/// `/v/.zarray` is the array `v`: it lists as `v` and asking for `v` finds
/// it, however many slashes lead. A `.zmetadata` key is a store key, which
/// zarr-python 2.18.3 copies from the store as it is, so a plan fetches the
/// chunk from where the document was stored, `/v/0.0` (#2402).
#[test]
fn a_consolidated_key_with_leading_slashes_is_read_without_them() {
    for key in ["/v/.zarray", "//v/.zarray"] {
        let store =
            ZarrStore::open(consolidated(&[("/.zgroup", SQUARE), (key, SQUARE)])).expect("opens");
        assert_eq!(store.group().arrays_qualified()[0].0, "v", "{key}");
        assert!(store.left_out().is_empty());
        let keys = store.chunk_keys("v", &[0..2, 0..2]).expect("v is readable");
        let stored = format!("{}0.0", key.trim_end_matches(".zarray"));
        assert_eq!(keys, vec![(vec![0, 0], stored)], "{key}");
    }
}

/// The v3 core spec writes a path with a leading `/`, so it is the spec's own
/// spelling and is read as `v` all the same.
#[test]
fn a_v3_consolidated_path_with_a_leading_slash_is_read_without_it() {
    let array: serde_json::Value = serde_json::from_str(
        r#"{"zarr_format": 3, "node_type": "array", "shape": [2, 2], "data_type": "int16",
        "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2, 2]}},
        "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
        "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]}"#,
    )
    .expect("json");
    let root = serde_json::json!({"zarr_format": 3, "node_type": "group",
        "consolidated_metadata": {"kind": "inline", "must_understand": false,
        "metadata": {"/v": array}}});
    let objects = MemoryObjects::from_iter([("zarr.json", root.to_string().into_bytes())]);
    let store = ZarrStore::open(objects).expect("opens");
    assert_eq!(
        store.chunk_keys("v", &[0..2, 0..2]).expect("readable")[0].1,
        "v/c/0/0"
    );
}

/// Two keys that are one once the slash is gone: the spelling without it
/// wins, whatever the order the keys sort in.
#[test]
fn the_plain_key_wins_a_collision() {
    let store = ZarrStore::open(consolidated(&[
        ("/v/.zarray", "[4, 4]"),
        ("v/.zarray", "[2, 2]"),
    ]))
    .expect("opens");
    let arrays = store.group().arrays_qualified();
    assert_eq!(arrays.len(), 1);
    assert_eq!(arrays[0].1.chunk_grid.as_ref().unwrap().shape(), [2, 2]);
}

#[cfg(feature = "codecs")]
fn v2_with_filter(filter: &str, dtype: &str, chunk: Vec<u8>) -> ZarrStore<MemoryObjects> {
    let zarray = format!(
        r#"{{"zarr_format": 2, "shape": [2], "chunks": [2], "dtype": "{dtype}",
        "compressor": null, "filters": [{filter}], "fill_value": 0, "order": "C"}}"#
    );
    ZarrStore::open(MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("v/.zarray", zarray.into_bytes()),
        ("v/0", chunk),
    ]))
    .expect("opens")
}

#[cfg(feature = "codecs")]
#[test]
fn a_shuffle_elementsize_of_the_wrong_type_is_refused_not_replaced() {
    for bad in [r#""4""#, "null", "1.5", "-4"] {
        let store = v2_with_filter(
            &format!(r#"{{"id": "shuffle", "elementsize": {bad}}}"#),
            "<f4",
            vec![0; 8],
        );
        let err = store.read_region("v", &[0..2]).expect_err("refused");
        assert!(err.to_string().contains("elementsize"), "{bad}: {err}");
    }
}

/// numcodecs' `Shuffle` takes `elementsize=4` when it is not given one,
/// whatever the array holds, so a bare filter over float64 is a shuffle at
/// width 4: 16 bytes written as 4 groups of 4.
#[cfg(feature = "codecs")]
#[test]
fn a_bare_shuffle_filter_is_numcodecs_default_width_of_four() {
    let plain: Vec<u8> = [1.0f64, 2.0].iter().flat_map(|v| v.to_le_bytes()).collect();
    let shuffled: Vec<u8> = (0..4)
        .flat_map(|byte| (0..4).map(move |element| (element, byte)))
        .map(|(element, byte)| plain[element * 4 + byte])
        .collect();
    let store = v2_with_filter(r#"{"id": "shuffle"}"#, "<f8", shuffled);
    assert_eq!(
        store.read_region("v", &[0..2]).expect("reads"),
        vec![Some(1.0), Some(2.0)]
    );
}

#[test]
fn a_v2_order_of_the_wrong_type_is_refused_not_read_as_c() {
    for order in ["1", "null", "true", "\"c\""] {
        let doc = format!(
            r#"{{"zarr_format": 2, "shape": [2], "chunks": [2], "dtype": "<i2",
            "compressor": null, "filters": null, "fill_value": 0, "order": {order}}}"#
        );
        let err = ArrayMetadata::from_v2(&doc).expect_err("refused");
        assert!(err.to_string().contains("neither"), "{order}: {err}");
    }
}

/// An `endian` that is not a string is refused: `1` and `true` used to read as
/// little-endian, and big-endian bytes read that way are other numbers.
#[cfg(feature = "codecs")]
#[test]
fn a_bytes_endian_of_the_wrong_type_is_refused_not_read_as_little() {
    let store = |endian: &str, bytes: Vec<u8>| {
        let array = format!(
            r#"{{"zarr_format": 3, "node_type": "array", "shape": [2], "data_type": "int16",
            "chunk_grid": {{"name": "regular", "configuration": {{"chunk_shape": [2]}}}},
            "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
            "codecs": [{{"name": "bytes", "configuration": {{"endian": {endian}}}}}]}}"#
        );
        ZarrStore::open(MemoryObjects::from_iter([
            (
                "zarr.json",
                br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
            ),
            ("v/zarr.json", array.into_bytes()),
            ("v/c/0", bytes),
        ]))
    };
    let big = vec![0, 1, 0, 2];
    let read = |endian: &str| store(endian, big.clone()).and_then(|s| s.read_region("v", &[0..2]));
    assert_eq!(read(r#""big""#).expect("reads"), vec![Some(1.0), Some(2.0)]);
    for bad in ["1", "true", "null", "[]"] {
        let err = read(bad).expect_err(bad);
        assert!(err.to_string().contains("endian"), "{bad}: {err}");
    }
}

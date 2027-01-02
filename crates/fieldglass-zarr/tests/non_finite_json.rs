//! Metadata that writes a non-finite float as Python's bare `NaN`,
//! `Infinity` or `-Infinity` (#2800).
//!
//! JSON has no such number (RFC 8259, section 6), but Python's `json`
//! module writes one so by default, and zarr-python 3.3.0 writes every
//! attribute with it, in a v2 `.zattrs` and a v3 `zarr.json` alike, and
//! reads every metadata document with `json.loads`, which takes them. A
//! document that writes one is read, each token as the float it names, and
//! named in a `zarr.metadata.json` finding. Before, the whole document was
//! refused as not JSON, so the array lost every attribute in it.
//!
//! The stores under `tests/fixtures/stores/non_finite_*` were written by
//! zarr-python 3.3.0 (`tools/build_zarr_non_finite_json_fixtures.py`, what
//! zarr-python and xarray read from them in `tests/fixtures/NOTICE.md`):
//! v2 and v3, each unconsolidated and consolidated. Each has a group
//! attribute `g` of NaN and `title` of the text `"NaN"`, and two float32
//! arrays of 4 on `x`: `v`, storing 1, -999, NaN, 2, with `missing_value`
//! `[-999, NaN]`, `valid_min` -Infinity, `valid_max` Infinity, and `units`
//! the text `"NaN"`; and `b`, whose `fill_value` is rewritten bare as
//! `Infinity`, with chunk 1 never written.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use std::path::Path;

use fieldglass_core::ReaderAction;
use fieldglass_core::array::{ArraySource, Attribute, AttributeValue};
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::ZarrStore;

/// Every file of a fixture store, keyed by its path under the store root.
fn load(dir: &str) -> MemoryObjects {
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
    let root = format!("tests/fixtures/stores/{dir}");
    let mut files = Vec::new();
    walk(Path::new(&root), Path::new(&root), &mut files);
    MemoryObjects::from_iter(files)
}

/// An attribute as text a test can compare, NaN included: `text "NaN"`,
/// `numbers [-999.0, NaN]`, `opaque ...`.
fn shown(value: &AttributeValue) -> String {
    match value {
        AttributeValue::Text(text) => format!("text {text:?}"),
        AttributeValue::Numbers(numbers) => format!("numbers {numbers:?}"),
        AttributeValue::Opaque(json) => format!("opaque {json}"),
        other => format!("{other:?}"),
    }
}

fn attributes(list: &[Attribute]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = list
        .iter()
        .map(|a| (a.name.clone(), shown(&a.value)))
        .collect();
    out.sort();
    out
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = list
        .iter()
        .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
        .collect();
    out.sort();
    out
}

/// Each `zarr.metadata.json` finding: its object, variable and found.
fn non_finite_findings(store: &ZarrStore<MemoryObjects>) -> Vec<(String, String, String)> {
    let mut out: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "zarr.metadata.json")
        .map(|f| {
            assert_eq!(f.action(), ReaderAction::Repaired, "{f:?}");
            (
                f.object().unwrap_or_default().to_string(),
                f.location().variable.clone().unwrap_or_default(),
                f.found().unwrap_or_default().to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

fn triples(list: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    let mut out: Vec<_> = list
        .iter()
        .map(|(a, b, c)| ((*a).to_string(), (*b).to_string(), (*c).to_string()))
        .collect();
    out.sort();
    out
}

/// `cells` as text, NaN included, for a comparison.
fn cells(cells: &[Option<f64>]) -> String {
    format!("{cells:?}")
}

#[test]
fn a_bare_nan_attribute_keeps_the_other_attributes_in_its_document() {
    for name in [
        "non_finite_v2",
        "non_finite_v2_consolidated",
        "non_finite_v3",
        "non_finite_v3_consolidated",
    ] {
        let store = ZarrStore::open(load(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let v2 = name.starts_with("non_finite_v2");
        assert_eq!(
            attributes(&store.group().attributes),
            pairs(&[("g", "numbers [NaN]"), ("title", "text \"NaN\"")]),
            "{name}: the group"
        );
        let v = store
            .group()
            .arrays
            .iter()
            .find(|a| a.name == "v")
            .unwrap_or_else(|| panic!("{name}: v is listed"));
        // The text "NaN" stays text; the bare tokens are the floats.
        let mut want = vec![
            ("missing_value", "numbers [-999.0, NaN]"),
            ("valid_min", "numbers [-inf]"),
            ("valid_max", "numbers [inf]"),
            ("units", "text \"NaN\""),
            ("long_name", "text \"v\""),
        ];
        if v2 {
            want.push(("_ARRAY_DIMENSIONS", "opaque [\"x\"]"));
            // The fill presented as the array's `_FillValue`.
            want.push(("_FillValue", "numbers [NaN]"));
        }
        assert_eq!(attributes(&v.attributes), pairs(&want), "{name}: v");
        assert_eq!(store.attributes_not_read("v"), None, "{name}");
        assert_eq!(
            v.dimensions.iter().map(|d| d.as_str()).collect::<Vec<_>>(),
            ["x"],
            "{name}"
        );

        // `missing_value` masks the stored -999 and NaN, as netCDF-C's
        // CF rule does; xarray 2026.7.0 masks both too.
        assert_eq!(
            cells(&store.read_region_physical("v", &[0..4]).expect("reads")),
            cells(&[Some(1.0), None, None, Some(2.0)]),
            "{name}: v"
        );
        // `b`'s chunk 1 was never written: it holds the fill, Infinity,
        // whether written bare (`.zarray`) or as the string (consolidated,
        // as zarr-python rewrites it), as zarr-python 3.3.0 reads it.
        assert_eq!(
            cells(&store.read_region("b", &[0..4]).expect("reads")),
            cells(&[
                Some(1.0),
                Some(2.0),
                Some(f64::INFINITY),
                Some(f64::INFINITY)
            ]),
            "{name}: b"
        );

        // Each document that writes one is named once, with its tokens.
        let want = match name {
            "non_finite_v2" => triples(&[
                (".zattrs", "", "NaN"),
                ("v/.zattrs", "v", "NaN, Infinity, -Infinity"),
                ("b/.zarray", "b", "Infinity"),
            ]),
            "non_finite_v2_consolidated" => triples(&[
                (".zmetadata", "", "NaN"),
                (".zmetadata", "v", "NaN, Infinity, -Infinity"),
            ]),
            "non_finite_v3" => triples(&[
                ("zarr.json", "", "NaN"),
                ("v/zarr.json", "v", "NaN, Infinity, -Infinity"),
                ("b/zarr.json", "b", "Infinity"),
            ]),
            _ => triples(&[
                ("zarr.json", "", "NaN"),
                ("zarr.json", "v", "NaN, Infinity, -Infinity"),
            ]),
        };
        assert_eq!(non_finite_findings(&store), want, "{name}");
    }
}

#[test]
fn the_finding_names_the_document_and_each_token() {
    let store = ZarrStore::open(load("non_finite_v2")).expect("opens");
    let messages: Vec<String> = store
        .findings()
        .into_iter()
        .filter(|f| f.object() == Some("v/.zattrs") && f.rule().id() == "zarr.metadata.json")
        .map(|f| f.message().to_string())
        .collect();
    assert_eq!(
        messages,
        [
            "\"v/.zattrs\" writes NaN, Infinity and -Infinity bare, as Python's json module \
             writes a number JSON has no way to write; each is read as the float it names, as \
             zarr-python reads it"
        ]
    );
}

/// A v2 store built here, one array `a` of `dtype` stating `fill` as its
/// `fill_value` and `attrs` as its `.zattrs`.
fn built(dtype: &str, fill: &str, attrs: &str) -> MemoryObjects {
    MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        (
            "a/.zarray".to_owned(),
            format!(
                r#"{{"zarr_format": 2, "shape": [2], "chunks": [1], "dtype": "{dtype}",
                    "compressor": null, "fill_value": {fill}, "filters": null, "order": "C"}}"#
            )
            .into_bytes(),
        ),
        ("a/.zattrs".to_owned(), attrs.as_bytes().to_vec()),
    ])
}

#[test]
fn a_bare_token_is_no_integer_fill_and_a_string_is_no_token() {
    // zarr-python 3.3.0 refuses an integer array whose fill is a bare NaN;
    // here the fill is no value of the type, so an unwritten chunk is
    // missing, and its finding names the token as written.
    let store = ZarrStore::open(built("<i2", "NaN", "{}")).expect("opens");
    assert_eq!(
        store.read_region("a", &[0..2]).expect("reads"),
        [None, None]
    );
    let fill: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "zarr.metadata.fill-value")
        .collect();
    assert_eq!(fill.len(), 1, "{fill:?}");
    assert_eq!(fill[0].action(), ReaderAction::Ignored);
    assert_eq!(fill[0].found(), Some("NaN"));
    assert!(
        fill[0]
            .message()
            .starts_with("the fill_value NaN in \"a/.zarray\""),
        "{}",
        fill[0].message()
    );

    // A bare `-Infinity` fill on a float type is the float.
    let store = ZarrStore::open(built("<f8", "-Infinity", "{}")).expect("opens");
    assert_eq!(
        store.read_region("a", &[0..2]).expect("reads"),
        [Some(f64::NEG_INFINITY); 2]
    );

    // A token inside a string is text, escapes and all, and the string
    // the reader writes for a bare one is never mistaken for a dimension.
    let store = ZarrStore::open(built(
        "<f4",
        "\"NaN\"",
        r#"{"_ARRAY_DIMENSIONS": [NaN], "s": "a \"NaN\" b", "t": "\\", "u": ["NaN", NaN],
            "n": {"deep": [Infinity]}, "k": NaN, "units": [NaN]}"#,
    ))
    .expect("opens");
    let a = &store.group().arrays[0];
    assert_eq!(
        attributes(&a.attributes),
        pairs(&[
            // A list of numbers, which names no axis.
            ("_ARRAY_DIMENSIONS", "numbers [NaN]"),
            ("s", "text \"a \\\"NaN\\\" b\""),
            ("t", "text \"\\\\\""),
            ("u", "opaque [\"NaN\",NaN]"),
            ("n", "opaque {\"deep\":[Infinity]}"),
            ("k", "numbers [NaN]"),
            // A list of one number, not of one string.
            ("units", "numbers [NaN]"),
            ("_FillValue", "numbers [NaN]"),
        ])
    );
    assert!(
        a.dimensions.iter().all(|d| !d.contains('\u{0}')),
        "{:?}",
        a.dimensions
    );
}

/// A `.zgroup` beside a `.zarray` is not read, so what it writes is not
/// named (#2800).
#[test]
fn a_zgroup_beside_a_zarray_is_not_named() {
    let mut objects = built("<f4", "0", r#"{"k": NaN}"#);
    objects.insert(
        "a/.zgroup".to_owned(),
        br#"{"zarr_format": 2, "x": Infinity}"#.to_vec(),
    );
    let store = ZarrStore::open(objects).expect("opens");
    let named: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "zarr.metadata.json")
        .map(|f| f.object().unwrap_or_default().to_string())
        .collect();
    assert_eq!(named, ["a/.zattrs"]);
}

#[test]
fn malformed_json_is_still_refused() {
    for attrs in [
        // No token Python writes.
        r#"{"a": nan}"#,
        r#"{"a": -NaN}"#,
        r#"{"a": +Infinity}"#,
        r#"{"a": NaNa}"#,
        r#"{"a": Infinityy}"#,
        // A bare word where JSON has a name, or a second value.
        r#"{NaN: 1}"#,
        r#"{"a": 1 NaN}"#,
        r#"{"a": 1, NaN : 2}"#,
        "{\"a\":1,\nNaN\n:2}",
        "{\"units\":\"K\", -Infinity\t: NaN}",
        r#"{"n": {"b": 1, Infinity : 2}}"#,
        // Broken elsewhere, though it also writes a token.
        r#"{"a": NaN,}"#,
        r#"{"a": [NaN}"#,
        // A document that is a bare token is no object either way.
        "NaN",
    ] {
        let store = ZarrStore::open(built("<f4", "null", attrs)).expect("opens");
        let unread = store.attributes_not_read("a");
        assert!(
            unread
                .as_deref()
                .is_some_and(|why| why.contains("is not JSON")),
            "{attrs}: {unread:?}"
        );
        assert!(
            store
                .findings()
                .iter()
                .all(|f| f.rule().id() != "zarr.metadata.json"),
            "{attrs}"
        );
    }
}

/// Where a document states something that is no object or no name, a bare
/// token is named as the number it is, as written (#2800).
#[test]
fn a_bare_token_in_place_of_attributes_or_a_node_type_is_named_as_written() {
    let array = r#"{"zarr_format": 3, "node_type": "array", "shape": [1], "data_type": "float32",
        "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [1]}},
        "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
        "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}], "attributes": NaN}"#;
    let store = ZarrStore::open(MemoryObjects::from_iter([
        (
            "zarr.json".to_owned(),
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("a/zarr.json".to_owned(), array.as_bytes().to_vec()),
        (
            "g/zarr.json".to_owned(),
            br#"{"zarr_format": 3, "node_type": -Infinity}"#.to_vec(),
        ),
    ]))
    .expect("opens");
    let unread = store.attributes_not_read("a").expect("not read");
    assert!(unread.contains("holds a number, not an object"), "{unread}");
    let findings = store.findings();
    let attributes = findings
        .iter()
        .find(|f| f.rule().id() == "zarr.attributes.object")
        .expect("a finding");
    assert_eq!(attributes.found(), Some("NaN"));
    assert!(
        attributes.message().contains("are a number, not an object"),
        "{}",
        attributes.message()
    );
    let node_type = findings
        .iter()
        .find(|f| f.rule().id() == "zarr.metadata.node-type")
        .expect("a finding");
    assert_eq!(node_type.found(), Some("-Infinity"));
    assert!(
        node_type.message().contains("states node_type -Infinity;"),
        "{}",
        node_type.message()
    );
}

/// An int64 `missing_value` of `[i64::MAX, NaN]`, with the NaN bare, masks
/// `i64::MAX` exactly and not the value one `f64` below it; the NaN masks
/// no integer (#2800 with #2772's exact sentinels). Read as `f64`s, the
/// list would state 2^63, past the type, and mask nothing.
#[test]
fn a_bare_nan_beside_an_exact_64_bit_sentinel_masks_only_the_sentinel() {
    let values = [i64::MAX, i64::MAX - 1, 0, 1];
    let mut objects = built(
        "<i8",
        "null",
        r#"{"missing_value": [9223372036854775807, NaN]}"#,
    );
    objects.insert(
        "a/.zarray".to_owned(),
        br#"{"zarr_format": 2, "shape": [4], "chunks": [4], "dtype": "<i8",
            "compressor": null, "fill_value": null, "filters": null, "order": "C"}"#
            .to_vec(),
    );
    objects.insert(
        "a/0".to_owned(),
        values.iter().flat_map(|v| v.to_le_bytes()).collect(),
    );
    let store = ZarrStore::open(objects).expect("opens");
    let physical = store.read_region_physical("a", &[0..4]).expect("reads");
    assert_eq!(
        cells(&physical),
        cells(&[None, Some((i64::MAX - 1) as f64), Some(0.0), Some(1.0)])
    );
    // The sentinel is the integer stated, not 2^63, which no int64 is.
    assert!(
        store
            .findings()
            .iter()
            .all(|f| !f.message().contains("9223372036854775808")),
        "{:?}",
        store.findings()
    );
    assert_eq!(
        non_finite_findings(&store).len(),
        1,
        "{:?}",
        store.findings()
    );
}

/// A bare token in a CF attribute is the number it names, not a JSON value
/// that is no number (#2783): a `NaN` `scale_factor` is used, beside a
/// `null` `add_offset` that is no attribute, as xarray multiplies by it, and
/// an `Infinity` `add_offset` beside a number; a `NaN` `missing_value` is
/// no value of an integer type, and masks nothing while its neighbor in a
/// list masks its own value (#2800).
#[test]
fn a_bare_token_in_a_cf_attribute_is_a_number() {
    let zarray = br#"{"zarr_format": 2, "shape": [4], "chunks": [4], "dtype": "<i2",
        "compressor": null, "fill_value": null, "filters": null, "order": "C"}"#;
    let shorts: Vec<u8> = [-50_i16, 0, 1, 2]
        .iter()
        .flat_map(|x| x.to_le_bytes())
        .collect();
    let arrays = [
        ("sn", r#""scale_factor": NaN, "add_offset": null"#),
        ("oi", r#""scale_factor": 2, "add_offset": Infinity"#),
        ("mn", r#""missing_value": NaN"#),
        ("ml", r#""missing_value": [1, NaN]"#),
    ];
    let mut objects = vec![(".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec())];
    for (name, attrs) in arrays {
        objects.push((format!("{name}/.zarray"), zarray.to_vec()));
        objects.push((
            format!("{name}/.zattrs"),
            format!(r#"{{"_ARRAY_DIMENSIONS": ["x"], {attrs}}}"#).into_bytes(),
        ));
        objects.push((format!("{name}/0"), shorts.clone()));
    }
    let store = ZarrStore::open(MemoryObjects::from_iter(objects)).expect("opens");
    let read = |name: &str| cells(&store.read_region_physical(name, &[0..4]).expect("reads"));
    assert_eq!(read("sn"), cells(&[Some(f64::NAN); 4]));
    assert_eq!(read("oi"), cells(&[Some(f64::INFINITY); 4]));
    assert_eq!(
        read("mn"),
        cells(&[Some(-50.0), Some(0.0), Some(1.0), Some(2.0)])
    );
    assert_eq!(
        read("ml"),
        cells(&[Some(-50.0), Some(0.0), None, Some(2.0)])
    );

    let mut findings: Vec<(String, String)> = store
        .findings()
        .iter()
        .map(|f| (f.rule().id().to_owned(), f.message().to_owned()))
        .filter(|(id, _)| id != "zarr.metadata.json")
        .collect();
    findings.sort();
    assert_eq!(
        findings,
        [
            (
                "cf.attribute.value-of-type".to_owned(),
                r#"missing_value NaN on the int16 "ml" is no value of its type, so no stored value matches it"#.to_owned()
            ),
            (
                "cf.attribute.value-of-type".to_owned(),
                r#"missing_value NaN on the int16 "mn" is no value of its type, so no stored value matches it"#.to_owned()
            ),
        ]
    );
    assert_eq!(non_finite_findings(&store).len(), arrays.len());
}

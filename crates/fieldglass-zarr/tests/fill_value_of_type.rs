//! An array's `fill_value` is read as a value of its data type.
//!
//! - **One that is no value of it reads as missing (#2619).** A `fill_value`
//!   of 40000 on an `int16`, a fraction or `"NaN"` on any integer type, or
//!   -1 on a `uint8`, is no value any element of the array holds. A chunk
//!   the store never wrote read as that number, which looked like data.
//!   It now reads as missing, and the store lists a
//!   `zarr.metadata.fill-value` finding naming the array, the value and the
//!   type. zarr-python 3.3.0 refuses to open such an array
//!   (`OverflowError: Python integer 40000 out of bounds for int16`,
//!   `TypeError: Invalid type: 0.5. Expected an integer.`); the owner's rule
//!   is to read past bad input and say so. It reads a string that is an
//!   integer, such as `"100"` or `"-5"`, as that integer (it refuses
//!   `"100.0"`, and `"-5"` on a `uint8`), and `true` and `false` as 1 and 0,
//!   where these read as missing, as v3 permits only a number there
//!   (#2663).
//! - **A `float32` one is the nearest `float32` (#2620).** The Zarr v3 data
//!   types say a float `fill_value` number "will be rounded to the nearest
//!   representable value", and zarr-python 3.3.0 reads a v2 one so too: 0.1
//!   on a `float32` is 0.10000000149011612, the value a stored 0.1 holds,
//!   and 1e40 is an infinity. An absent chunk read as the `f64` 0.1, which
//!   no `float32` is, so a v2 array, whose `fill_value` is presented as its
//!   `_FillValue` as xarray reads it, masked its absent chunks but not the
//!   stored 0.1 that xarray masks. One that rounds to zero, such as 1e-46,
//!   is that zero (#2663): as a v2 `_FillValue` it masks every stored zero,
//!   as xarray does, and that is said.
//! - **A `float32` sentinel attribute is read as the nearest `float32`
//!   (#2620).** A JSON number has no type of its own, so a `missing_value`
//!   of 0.1 on a `float32` can only mean the `float32` 0.1, and CF gives a
//!   sentinel the type of its variable. It masks the stored 0.1, and is
//!   reported as repaired. xarray 2026.12.0 does the same: it casts a float
//!   `_FillValue` or `missing_value` within the type's range to the stored
//!   type (pydata/xarray#11824). xarray 2026.7.0 compared it as a `double`
//!   and masked nothing. One divergence from xarray 2026.12.0: a sentinel
//!   that rounds to zero, such as 1e-46, is kept as stated here, where
//!   xarray casts it to 0 and masks every stored zero.
//! - **A `bool` array's `fill_value`** of `false`, `true`, 0 or 1 is 0 or 1,
//!   as zarr-python 3.3.0 reads it.
//! - **A fill written as v3 does not write one is said (#2701).** An integer
//!   fill of `100.0` or `1e2`, or a `bool` one of 0 or `1.0`, is read as its
//!   value, as zarr-python 3.3.0 reads it, and on v3, which permits "a JSON
//!   number with no fraction or exponent part" and "a JSON boolean" there,
//!   a finding names it as written. v2 states no spelling for either.
//! - **A number the JSON parser cannot hold is read as written (#2693).**
//!   1e-400 reaches the reader as 0. On a float type it is 0, as zarr-python
//!   3.3.0 reads it, and on a v2 `_FillValue` that masks every stored zero,
//!   as xarray 2026.12.0 does, so it is said, naming `1e-400`. On an integer
//!   type or a `bool` it is a fraction, so no value of the type, where
//!   zarr-python reads it as 0 or `False`. So is `9007199254740993.5` on an
//!   `int64`, which zarr-python reads as 9007199254740994; and
//!   `-9223372036854775809` is out of the `int64` range, which zarr-python
//!   refuses (`OverflowError`).
//!
//! zarr-python 3.3.0 (numpy 2.4.6) reads the same documents as the values
//! below, but for the divergences named.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::ZarrStore;

/// A v2 `.zarray` of four elements in two chunks of two.
fn zarray(dtype: &str, fill: &str) -> Vec<u8> {
    format!(
        r#"{{"zarr_format": 2, "shape": [4], "chunks": [2], "dtype": "{dtype}",
            "compressor": null, "fill_value": {fill}, "filters": null, "order": "C"}}"#
    )
    .into_bytes()
}

/// A v3 array `zarr.json` of four elements in two chunks of two.
fn zarr_json(data_type: &str, fill: &str, attributes: &str) -> Vec<u8> {
    format!(
        r#"{{"zarr_format": 3, "node_type": "array", "shape": [4],
            "data_type": "{data_type}",
            "chunk_grid": {{"name": "regular", "configuration": {{"chunk_shape": [2]}}}},
            "chunk_key_encoding": {{"name": "default"}}, "fill_value": {fill},
            "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}],
            "dimension_names": ["x"], "attributes": {{{attributes}}}}}"#
    )
    .into_bytes()
}

fn shorts(v: &[i16]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn zattrs(more: &str) -> Vec<u8> {
    format!(r#"{{"_ARRAY_DIMENSIONS": ["x"]{more}}}"#).into_bytes()
}

fn open(objects: &[(&str, Vec<u8>)]) -> ZarrStore<MemoryObjects> {
    let objects =
        MemoryObjects::from_iter(objects.iter().map(|(k, v)| ((*k).to_string(), v.clone())));
    ZarrStore::open(objects).expect("the store opens")
}

fn raw(store: &ZarrStore<MemoryObjects>, array: &str) -> Vec<Option<f64>> {
    store
        .read_region(array, &[0..4])
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

fn physical(store: &ZarrStore<MemoryObjects>, array: &str) -> Vec<Option<f64>> {
    store
        .read_region_physical(array, &[0..4])
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

/// Every finding of `rule`: variable, object, found, expected, used.
fn found(store: &ZarrStore<MemoryObjects>, rule: &str) -> Vec<[String; 5]> {
    store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == rule)
        .map(|f| {
            [
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.expected().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
            ]
        })
        .collect()
}

fn row(var: &str, object: &str, stated: &str, ty: &str) -> [String; 5] {
    [
        var.to_string(),
        object.to_string(),
        stated.to_string(),
        format!("a value of {ty}"),
        "missing".to_string(),
    ]
}

const FILL: &str = "zarr.metadata.fill-value";

#[test]
fn a_v2_fill_value_of_no_value_of_its_type_reads_as_missing_and_is_said() {
    let store = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray", zarray("<i2", "40000")),
        ("a/.zattrs", zattrs("")),
        ("a/0", shorts(&[1, 2])),
        ("half/.zarray", zarray("<i2", "0.5")),
        ("half/.zattrs", zattrs("")),
        ("half/0", shorts(&[1, 2])),
        ("neg/.zarray", zarray("|u1", "-1")),
        ("neg/.zattrs", zattrs("")),
        ("neg/0", vec![1, 2]),
        ("nan/.zarray", zarray("<i4", r#""NaN""#)),
        ("nan/.zattrs", zattrs("")),
        ("nan/0", 7_i32.to_le_bytes().repeat(2)),
        // Whole numbers in range, however spelled, are values, as
        // zarr-python 3.3.0 reads them.
        ("whole/.zarray", zarray("<i2", "100.0")),
        ("whole/.zattrs", zattrs("")),
        ("exp/.zarray", zarray("<i2", "1e2")),
        ("exp/.zattrs", zattrs("")),
        // 64 bits, compared exactly: 2^63 is no `int64`, 2^63 - 1 is.
        ("big/.zarray", zarray("<i8", "9223372036854775808")),
        ("big/.zattrs", zattrs("")),
        ("max/.zarray", zarray("<i8", "9223372036854775807")),
        ("max/.zattrs", zattrs("")),
        ("umax/.zarray", zarray("<u8", "18446744073709551615")),
        ("umax/.zattrs", zattrs("")),
    ]);
    let missing = [Some(1.0), Some(2.0), None, None];
    for name in ["a", "half", "neg"] {
        assert_eq!(raw(&store, name), missing, "{name}");
        assert_eq!(physical(&store, name), missing, "{name}");
    }
    assert_eq!(raw(&store, "nan"), [Some(7.0), Some(7.0), None, None]);
    assert_eq!(raw(&store, "whole"), [Some(100.0); 4]);
    assert_eq!(raw(&store, "exp"), [Some(100.0); 4]);
    assert_eq!(raw(&store, "big"), [None; 4]);
    assert_eq!(raw(&store, "max"), [Some(i64::MAX as f64); 4]);
    assert_eq!(raw(&store, "umax"), [Some(u64::MAX as f64); 4]);
    // No `_FillValue` is presented for a fill that is none.
    let attributes = |name: &str| store.array(name).expect("listed").attributes.clone();
    assert!(attributes("a").iter().all(|a| a.name != "_FillValue"));
    assert!(attributes("whole").iter().any(|a| a.name == "_FillValue"));

    assert_eq!(
        found(&store, FILL),
        [
            row("a", "a/.zarray", "40000", "int16"),
            row("big", "big/.zarray", "9223372036854775808", "int64"),
            row("half", "half/.zarray", "0.5", "int16"),
            row("nan", "nan/.zarray", "NaN", "int32"),
            row("neg", "neg/.zarray", "-1", "uint8"),
        ]
    );
    let first = store
        .findings()
        .into_iter()
        .find(|f| f.rule().id() == FILL)
        .expect("a finding");
    assert_eq!(first.action(), ReaderAction::Ignored);
    assert_eq!(
        first.message(),
        "the fill_value 40000 in \"a/.zarray\" of the int16 \"a\" is no value of its data \
         type, so a chunk the store never wrote reads as missing"
    );
    // The presented `_FillValue` it would have been is no finding of its
    // own.
    assert!(
        store
            .findings()
            .iter()
            .all(|f| f.rule().id() != "cf.attribute.value-of-type")
    );
    assert!(fieldglass_zarr::RULES.iter().any(|r| r.id() == FILL));
}

#[test]
fn a_v3_fill_value_of_no_value_of_its_type_reads_as_missing_and_is_said() {
    let store = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("a/zarr.json", zarr_json("int16", "40000", "")),
        ("a/c/0", shorts(&[1, 2])),
        ("u/zarr.json", zarr_json("uint8", "300", "")),
        ("u/c/0", vec![1, 2]),
        // A hex bit pattern is a float's spelling, no integer's.
        ("hex/zarr.json", zarr_json("int32", r#""0x3dcccccd""#, "")),
    ]);
    assert_eq!(raw(&store, "a"), [Some(1.0), Some(2.0), None, None]);
    assert_eq!(physical(&store, "a"), [Some(1.0), Some(2.0), None, None]);
    assert_eq!(raw(&store, "u"), [Some(1.0), Some(2.0), None, None]);
    assert_eq!(raw(&store, "hex"), [None; 4]);
    assert_eq!(
        found(&store, FILL),
        [
            row("a", "a/zarr.json", "40000", "int16"),
            row("hex", "hex/zarr.json", "0x3dcccccd", "int32"),
            row("u", "u/zarr.json", "300", "uint8"),
        ]
    );
}

#[test]
fn a_consolidated_fill_value_finding_names_the_document_it_was_read_from() {
    // v2: the `.zmetadata` holds the `.zarray` (#2577).
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format": 1, "metadata": {{
            ".zgroup": {{"zarr_format": 2}},
            "a/.zarray": {},
            "a/.zattrs": {{"_ARRAY_DIMENSIONS": ["x"]}}}}}}"#,
        String::from_utf8(zarray("<i2", "40000")).expect("text")
    );
    let v2 = open(&[
        (".zmetadata", zmetadata.into_bytes()),
        ("a/0", shorts(&[1, 2])),
    ]);
    assert_eq!(raw(&v2, "a"), [Some(1.0), Some(2.0), None, None]);
    assert_eq!(found(&v2, FILL), [row("a", ".zmetadata", "40000", "int16")]);
    let message = |store: &ZarrStore<MemoryObjects>| {
        store
            .findings()
            .into_iter()
            .find(|f| f.rule().id() == FILL)
            .expect("a finding")
            .message()
            .to_string()
    };
    assert_eq!(
        message(&v2),
        "the fill_value 40000 in the metadata entry \"a/.zarray\" of \".zmetadata\" of the \
         int16 \"a\" is no value of its data type, so a chunk the store never wrote reads as \
         missing"
    );

    // v3: the root's `consolidated_metadata` holds the entry (#2511).
    let entry = String::from_utf8(zarr_json("int16", "40000", "")).expect("text");
    let root = format!(
        r#"{{"zarr_format": 3, "node_type": "group", "consolidated_metadata": {{
            "kind": "inline", "must_understand": false, "metadata": {{"a": {entry}}}}}}}"#
    );
    let v3 = open(&[("zarr.json", root.into_bytes()), ("a/c/0", shorts(&[1, 2]))]);
    assert_eq!(raw(&v3, "a"), [Some(1.0), Some(2.0), None, None]);
    assert_eq!(found(&v3, FILL), [row("a", "zarr.json", "40000", "int16")]);
    assert_eq!(
        message(&v3),
        "the fill_value 40000 in the consolidated_metadata entry \"a\" of \"zarr.json\" of the \
         int16 \"a\" is no value of its data type, so a chunk the store never wrote reads as \
         missing"
    );
    // An entry keyed otherwise than its name is named as written (#2511).
    let root = format!(
        r#"{{"zarr_format": 3, "node_type": "group", "consolidated_metadata": {{
            "kind": "inline", "must_understand": false, "metadata": {{"/a": {entry}}}}}}}"#
    );
    let v3 = open(&[("zarr.json", root.into_bytes()), ("a/c/0", shorts(&[1, 2]))]);
    assert_eq!(raw(&v3, "a"), [Some(1.0), Some(2.0), None, None]);
    assert_eq!(
        message(&v3),
        "the fill_value 40000 in the consolidated_metadata entry \"/a\" of \"zarr.json\" of the \
         int16 \"a\" is no value of its data type, so a chunk the store never wrote reads as \
         missing"
    );
}

#[test]
fn a_float32_fill_value_is_the_nearest_float32() {
    let tenth = f64::from(0.1_f32);
    let store = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray", zarray("<f4", "0.1")),
        ("a/.zattrs", zattrs("")),
        ("a/0", floats(&[0.1, 2.0])),
        ("big/.zarray", zarray("<f4", "1e40")),
        ("big/.zattrs", zattrs("")),
        ("big/0", floats(&[0.1, 2.0])),
        // A `float64` keeps the number as stated.
        ("d/.zarray", zarray("<f8", "0.1")),
        ("d/.zattrs", zattrs("")),
    ]);
    // zarr-python 3.3.0: [0.1f, 2, 0.1f, 0.1f]. xarray 2026.7.0 and
    // 2026.12.0, which read the v2 `fill_value` as the `_FillValue`:
    // [nan, 2, nan, nan].
    assert_eq!(
        raw(&store, "a"),
        [Some(tenth), Some(2.0), Some(tenth), Some(tenth)]
    );
    assert_eq!(physical(&store, "a"), [None, Some(2.0), None, None]);
    // Past the `float32` range is an infinity, as zarr-python reads it;
    // xarray masks it as the `_FillValue`.
    let inf = Some(f64::INFINITY);
    assert_eq!(raw(&store, "big"), [Some(tenth), Some(2.0), inf, inf]);
    assert_eq!(
        physical(&store, "big"),
        [Some(tenth), Some(2.0), None, None]
    );
    assert_eq!(raw(&store, "d"), [Some(0.1); 4]);
    assert!(store.findings().is_empty(), "{:?}", store.findings());

    // v3's `fill_value` is no `_FillValue`, so it is not masked, as xarray
    // reads it.
    let v3 = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("a/zarr.json", zarr_json("float32", "0.1", "")),
        ("a/c/0", floats(&[0.1, 2.0])),
    ]);
    let read = [Some(tenth), Some(2.0), Some(tenth), Some(tenth)];
    assert_eq!(raw(&v3, "a"), read);
    assert_eq!(physical(&v3, "a"), read);
    assert!(v3.findings().is_empty(), "{:?}", v3.findings());
}

#[test]
fn a_decimal_sentinel_on_a_float32_masks_the_float32_it_rounds_to() {
    let tenth = f64::from(0.1_f32);
    let store = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        (
            "mv/zarr.json",
            zarr_json("float32", "0", r#""missing_value": 0.1"#),
        ),
        ("mv/c/0", floats(&[0.1, 2.0])),
        ("mv/c/1", floats(&[0.2, 3.0])),
        (
            "list/zarr.json",
            zarr_json("float32", "0", r#""missing_value": [0.1, 0.2]"#),
        ),
        ("list/c/0", floats(&[0.1, 2.0])),
        ("list/c/1", floats(&[0.2, 3.0])),
        // Past the range it rounds to nothing finite, and matches nothing.
        (
            "far/zarr.json",
            zarr_json("float32", "0", r#""missing_value": 1e40"#),
        ),
        ("far/c/0", floats(&[0.1, 2.0])),
        ("far/c/1", floats(&[f32::INFINITY, 3.0])),
        // A `float64` compares the number as stated.
        (
            "d/zarr.json",
            zarr_json("float64", "0", r#""missing_value": 0.1"#),
        ),
        (
            "d/c/0",
            [0.1_f64, tenth]
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect(),
        ),
    ]);
    assert_eq!(
        physical(&store, "mv"),
        [None, Some(2.0), Some(f64::from(0.2_f32)), Some(3.0)]
    );
    assert_eq!(physical(&store, "list"), [None, Some(2.0), None, Some(3.0)]);
    assert_eq!(
        physical(&store, "far"),
        [Some(tenth), Some(2.0), Some(f64::INFINITY), Some(3.0)]
    );
    assert_eq!(
        physical(&store, "d"),
        [None, Some(tenth), Some(0.0), Some(0.0)]
    );
    // The raw read is the stored values.
    assert_eq!(raw(&store, "mv")[0], Some(tenth));

    let findings: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "cf.attribute.value-of-type")
        .map(|f| {
            (
                f.location().variable.clone().unwrap_or_default(),
                f.action(),
                f.found().unwrap_or_default().to_string(),
                f.used().map(str::to_string),
                f.message().to_string(),
            )
        })
        .collect();
    let repaired = |var: &str, stated: &str, used: f32| {
        (
            var.to_string(),
            ReaderAction::Repaired,
            stated.to_string(),
            Some(format!("{:?}", f64::from(used))),
            format!(
                "missing_value {stated} on the float32 \"{var}\" is no value of its type; it \
                 is read as the nearest float32, {:?}",
                f64::from(used)
            ),
        )
    };
    assert_eq!(
        findings,
        [
            (
                "far".to_string(),
                ReaderAction::Ignored,
                "1e40".to_string(),
                None,
                "missing_value 1e40 on the float32 \"far\" is no value of its type, so no \
                 stored value matches it"
                    .to_string(),
            ),
            repaired("list", "0.1", 0.1),
            repaired("list", "0.2", 0.2),
            repaired("mv", "0.1", 0.1),
        ]
    );
}

/// A v2 `.zattrs` `_FillValue`, which the store does not replace with the
/// `fill_value`, is read so too.
#[test]
fn a_v2_decimal_fill_value_attribute_on_a_float32_masks_its_float32() {
    let store = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray", zarray("<f4", "null")),
        ("a/.zattrs", zattrs(r#", "_FillValue": 0.1"#)),
        ("a/0", floats(&[0.1, 2.0])),
        ("a/1", floats(&[3.0, 0.1])),
    ]);
    assert_eq!(physical(&store, "a"), [None, Some(2.0), Some(3.0), None]);
    let finding = store.findings().pop().expect("a finding");
    assert_eq!(finding.action(), ReaderAction::Repaired);
    assert_eq!(finding.object(), Some("attribute \"_FillValue\""));
}

/// Placement reads a coordinate's sentinels as the store's rule reads them:
/// a 2-D `float32` latitude or longitude with a `missing_value` of 0.1 masks
/// its stored 0.1 (#2620), where it read it as a position. A latitude is
/// masked by the rule, and a longitude, which placement scales without the
/// rule, by placement's own mask.
#[test]
fn a_decimal_sentinel_on_a_float32_coordinate_is_masked_in_placement() {
    let zarray = br#"{"zarr_format": 2, "shape": [2, 2], "chunks": [2, 2], "dtype": "<f4",
        "compressor": null, "fill_value": null, "filters": null, "order": "C"}"#;
    let zattrs = |units: &str| {
        format!(r#"{{"_ARRAY_DIMENSIONS": ["y", "x"], "units": "{units}", "missing_value": 0.1}}"#)
            .into_bytes()
    };
    let store = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("lat/.zarray", zarray.to_vec()),
        ("lat/.zattrs", zattrs("degrees_north")),
        ("lat/0.0", floats(&[0.1, 10.0, 20.0, 30.0])),
        ("lon/.zarray", zarray.to_vec()),
        ("lon/.zattrs", zattrs("degrees_east")),
        ("lon/0.0", floats(&[0.1, 10.0, 20.0, 30.0])),
    ]);
    for name in ["lat", "lon"] {
        let placed = fieldglass_core::cf::coordinate_plane(&store, name).expect("placed");
        assert!(placed[0].is_nan(), "{name}: {placed:?}");
        assert_eq!(placed[1..], [10.0, 20.0, 30.0], "{name}");
    }
}

/// A `bool` array's `fill_value` of `false`, `true`, 0 or 1 is 0 or 1, as
/// zarr-python 3.3.0 reads it. On v3 an absent chunk holds it. A v2 one is
/// no `_FillValue` (#2699): a raw or physical read keeps the stored
/// `false`s of a fill of `false`, where xarray masks them, and reads only the
/// chunk never written as missing, where zarr-python reads it as the fill. Anything else, such as 2, is no value of
/// a `bool`: zarr-python 3.3.0 reads 2 as `True`.
#[test]
fn a_bool_fill_value_is_read_as_zero_or_one() {
    let v2_bool = |fill: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": [4], "chunks": [2], "dtype": "|b1",
                "compressor": null, "fill_value": {fill}, "filters": null, "order": "C"}}"#
        )
        .into_bytes()
    };
    let v2 = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("f/.zarray", v2_bool("false")),
        ("f/.zattrs", zattrs("")),
        ("f/0", vec![1, 0]),
        ("t/.zarray", v2_bool("true")),
        ("t/.zattrs", zattrs("")),
        ("t/0", vec![1, 0]),
        ("one/.zarray", v2_bool("1")),
        ("one/.zattrs", zattrs("")),
        ("zero/.zarray", v2_bool("0")),
        ("zero/.zattrs", zattrs("")),
        ("two/.zarray", v2_bool("2")),
        ("two/.zattrs", zattrs("")),
        ("onef/.zarray", v2_bool("1.0")),
        ("onef/.zattrs", zattrs("")),
        ("zerof/.zarray", v2_bool("0.0")),
        ("zerof/.zattrs", zattrs("")),
        ("nan/.zarray", v2_bool(r#""NaN""#)),
        ("nan/.zattrs", zattrs("")),
    ]);
    // A chunk never written is missing, and the stored `false` is 0.
    for name in ["f", "t"] {
        assert_eq!(raw(&v2, name), [Some(1.0), Some(0.0), None, None], "{name}");
        assert_eq!(physical(&v2, name), [Some(1.0), Some(0.0), None, None]);
    }
    // A number is no different: 0 and 1 are a `bool`'s fill all the same.
    for name in ["one", "zero", "onef", "zerof"] {
        assert_eq!(raw(&v2, name), [None; 4], "{name}");
        assert_eq!(physical(&v2, name), [None; 4], "{name}");
    }
    // So is a fill of 0 or 1 read: `1.0` is 1, as `100.0` is 100 on an
    // integer type.
    let fill = |stated: &str| {
        let zarray = String::from_utf8(v2_bool(stated)).expect("utf-8");
        fieldglass_zarr::ArrayMetadata::from_v2(&zarray)
            .expect("reads")
            .fill_value()
    };
    for (stated, want) in [
        ("false", Some(0.0)),
        ("true", Some(1.0)),
        ("1", Some(1.0)),
        ("0", Some(0.0)),
        ("1.0", Some(1.0)),
        ("0.0", Some(0.0)),
        ("2", None),
        (r#""NaN""#, None),
    ] {
        assert_eq!(fill(stated), want, "{stated}");
    }
    // A `bool` presents no `_FillValue` it does not state.
    for name in ["f", "t", "one", "zero"] {
        assert!(!v2.presents_attribute(name, "_FillValue"), "{name}");
        let attributes = &v2.array(name).expect("listed").attributes;
        assert!(
            attributes.iter().all(|a| a.name != "_FillValue"),
            "{name}: {attributes:?}"
        );
    }
    assert_eq!(raw(&v2, "two"), [None; 4]);
    assert_eq!(raw(&v2, "nan"), [None; 4]);
    assert_eq!(
        found(&v2, FILL),
        [
            row("nan", "nan/.zarray", "NaN", "bool"),
            row("two", "two/.zarray", "2", "bool"),
        ]
    );

    let v3 = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("f/zarr.json", zarr_json("bool", "false", "")),
        ("f/c/0", vec![1, 0]),
        ("t/zarr.json", zarr_json("bool", "true", "")),
        ("one/zarr.json", zarr_json("bool", "1", "")),
        ("zero/zarr.json", zarr_json("bool", "0", "")),
    ]);
    // v3's `fill_value` is no `_FillValue`, so nothing is masked.
    assert_eq!(
        physical(&v3, "f"),
        [Some(1.0), Some(0.0), Some(0.0), Some(0.0)]
    );
    assert_eq!(raw(&v3, "t"), [Some(1.0); 4]);
    assert_eq!(raw(&v3, "one"), [Some(1.0); 4]);
    assert_eq!(raw(&v3, "zero"), [Some(0.0); 4]);
    // v3 writes a `bool` fill as `false` or `true`, so a number there is
    // said, as read (#2701); v2 states no spelling for one.
    let said: Vec<_> = fill_rows(&v3)
        .into_iter()
        .map(|row| (row.0, row.4))
        .collect();
    assert_eq!(
        said,
        [
            ("one".to_string(), "true".to_string()),
            ("zero".to_string(), "false".to_string())
        ]
    );
}

/// The v2 `bool` arrays zarr-python 2.18.7 writes: a `fill_value` of
/// `false`, its default, or `true`, two rows written and the third never
/// (`tools/build_zarr_bool_fill_fixture.py`, #2699). The fill hides no
/// stored value: every stored `false` and `true` reads as 0 and 1, and only
/// the row never written reads as missing, in a raw read and a physical one
/// alike. xarray 2026.12.0 masks the stored `false`s of `flag_false` and
/// the stored `true`s of `flag_true`, which is the difference
/// `fieldglass_zarr`'s crate doc records; zarr-python 2.18.7 and 3.5.0 read
/// the row never written as the fill. `count`, a `uint8` whose fill is 0,
/// still masks its stored zeros in a physical read, as xarray does.
#[cfg(feature = "zip")]
#[test]
fn a_v2_bool_fill_value_hides_no_stored_value() {
    const ZIPPED: &[u8] = include_bytes!("fixtures/zips/bool_fill_v2.zarr.zip");
    let objects = fieldglass_zarr::ZipObjects::new(ZIPPED.to_vec()).expect("an archive");
    let store = ZarrStore::open(objects).expect("the store opens");
    let read = |name: &str, region: &[std::ops::Range<u64>]| {
        (
            store.read_region(name, region).expect("reads"),
            store.read_region_physical(name, region).expect("reads"),
        )
    };
    let flags = [Some(0.0), Some(1.0), Some(1.0), Some(0.0), None, None];
    for name in ["flag_false", "flag_true"] {
        assert_eq!(
            read(name, &[0..3, 0..2]),
            (flags.to_vec(), flags.to_vec()),
            "{name}"
        );
        assert!(!store.presents_attribute(name, "_FillValue"), "{name}");
    }
    // A read of the row never written alone, and of a part of the others.
    assert_eq!(read("flag_false", &[2..3, 0..2]).1, [None, None]);
    assert_eq!(read("flag_true", &[1..3, 1..2]).1, [Some(0.0), None]);
    let level = [Some(0.0), Some(1.0), None];
    assert_eq!(read("level", &[0..3]), (level.to_vec(), level.to_vec()));
    // A numeric fill is still the array's `_FillValue`.
    let (raw, physical) = read("count", &[0..3, 0..2]);
    assert_eq!(raw, [0.0, 1.0, 2.0, 0.0, 0.0, 0.0].map(Some));
    assert_eq!(physical, [None, Some(1.0), Some(2.0), None, None, None]);
    assert!(store.presents_attribute("count", "_FillValue"));
    // A right fill is no finding.
    assert!(store.findings().iter().all(|f| f.rule().id() != FILL));
    // The fill is still the value the document states, the one zarr-python
    // reads an unwritten chunk as.
    for (fill, want) in [("false", 0.0), ("true", 1.0), ("0", 0.0), ("1.0", 1.0)] {
        let zarray = format!(
            r#"{{"zarr_format": 2, "shape": [3, 2], "chunks": [1, 2], "dtype": "|b1",
                "compressor": null, "fill_value": {fill}, "filters": null, "order": "C"}}"#
        );
        let decoder = fieldglass_zarr::ChunkDecoder::from_v2_metadata(&zarray).expect("reads");
        assert_eq!(decoder.fill_value(), Some(want), "{fill}");
        let meta = fieldglass_zarr::ArrayMetadata::from_v2(&zarray).expect("reads");
        assert_eq!(meta.fill_value(), Some(want), "{fill}");
    }
}

/// A float's bit pattern is read as the bits of the data type, as v3
/// states it, and one of another width is said. zarr-python 3.3.0 reads
/// its width from its digits instead: `"0x3f800000"` on a `float64` is 1.0
/// to it, and here the `float64` of those bits, 5.26e-315.
#[test]
fn a_bit_pattern_of_another_width_is_read_as_the_types_bits_and_said() {
    let store = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("d/zarr.json", zarr_json("float64", r#""0x3f800000""#, "")),
        ("f/zarr.json", zarr_json("float32", r#""0x3f800000""#, "")),
        (
            "wide/zarr.json",
            zarr_json("float32", r#""0x3ff0000000000000""#, ""),
        ),
        // Leading zeros make it 16 digits for a `float32`: read as 1.0.
        (
            "padded/zarr.json",
            zarr_json("float32", r#""0x000000003f800000""#, ""),
        ),
        // A sign is no hex digit.
        (
            "signed/zarr.json",
            zarr_json("float32", r#""0x+3f800000""#, ""),
        ),
    ]);
    let bits = f64::from_bits(0x3f80_0000);
    assert_eq!(raw(&store, "d"), [Some(bits); 4]);
    assert_eq!(raw(&store, "f"), [Some(1.0); 4]);
    // More bits than a `float32` has is no value of it.
    assert_eq!(raw(&store, "wide"), [None; 4]);
    assert_eq!(raw(&store, "signed"), [None; 4]);
    assert_eq!(raw(&store, "padded"), [Some(1.0); 4]);
    let findings: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == FILL)
        .map(|f| {
            (
                f.object().unwrap_or_default().to_string(),
                f.action(),
                f.found().unwrap_or_default().to_string(),
                f.expected().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            (
                "d/zarr.json".to_string(),
                ReaderAction::ReadAsWritten,
                "0x3f800000".to_string(),
                "16 hex digits".to_string(),
                format!("{bits:e}"),
            ),
            (
                "padded/zarr.json".to_string(),
                ReaderAction::ReadAsWritten,
                "0x000000003f800000".to_string(),
                "8 hex digits".to_string(),
                // In decimal, not `1e0`.
                "1".to_string(),
            ),
            (
                "signed/zarr.json".to_string(),
                ReaderAction::Ignored,
                "0x+3f800000".to_string(),
                "a value of float32".to_string(),
                "missing".to_string(),
            ),
            (
                "wide/zarr.json".to_string(),
                ReaderAction::Ignored,
                "0x3ff0000000000000".to_string(),
                "a value of float32".to_string(),
                "missing".to_string(),
            ),
        ]
    );
    let message = store
        .findings()
        .into_iter()
        .find(|f| f.rule().id() == FILL)
        .expect("a finding")
        .message()
        .to_string();
    assert_eq!(
        message,
        format!(
            "the fill_value \"0x3f800000\" in \"d/zarr.json\" of the float64 \"d\" is a bit \
             pattern of 8 hex digits, where a float64's has 16; it is read as those bits, \
             {bits:e}"
        )
    );
}

/// An array the store leaves out, such as one whose `shape` is no list, has
/// no chunk read as anything, so its `fill_value` is not said to be wrong:
/// what is said is that the array is left out.
#[test]
fn an_array_the_store_leaves_out_has_no_fill_value_finding() {
    let unreadable = String::from_utf8(zarr_json("int16", "40000", ""))
        .unwrap()
        .replace(r#""shape": [4]"#, r#""shape": "x""#);
    let store = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("a/zarr.json", unreadable.into_bytes()),
        ("b/zarr.json", zarr_json("int16", "40000", "")),
    ]);
    let source: &dyn ArraySource = &store;
    let listed: Vec<String> = source
        .group()
        .arrays_qualified()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(listed, ["b"]);
    assert_eq!(
        found(&store, FILL),
        [row("b", "b/zarr.json", "40000", "int16")]
    );
}

/// A `float32` `fill_value` that is not zero but rounds to zero, such as
/// 1e-46, is read as that zero, as zarr-python 3.3.0 reads it (#2663). A
/// v2 one is the array's `_FillValue`, so a physical read masks every
/// stored zero, as xarray 2026.12.0 does: it can only mask the unwritten
/// chunks, which hold zero, by masking zero. That is said. Where the fill
/// is no `_FillValue`, in v3 or beside a `.zattrs` `_FillValue`, 0 is just
/// the fill's value, as v3 rounds a float fill, and nothing is said. The
/// same 1e-46 as a `.zattrs` `_FillValue` matches no stored value and is
/// reported as ignored, as it masks nothing.
///
/// zarr-python 3.3.0 reads the v2 `fill_value` 1e-46 as `float32(0.0)` and
/// -1e-46 as `float32(-0.0)`; xarray 2026.12.0 reads stored [0, 2 | 0, 3]
/// under either as [nan, 2, nan, 3], and the v3 one as [0, 2, 0, 3].
#[test]
fn a_float32_fill_value_that_rounds_to_zero_is_read_as_zero_and_said() {
    let stored = [floats(&[0.0, 2.0]), floats(&[0.0, 3.0])];
    let store = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray", zarray("<f4", "1e-46")),
        ("a/.zattrs", zattrs("")),
        ("a/0", stored[0].clone()),
        ("a/1", stored[1].clone()),
        ("neg/.zarray", zarray("<f4", "-1e-46")),
        ("neg/.zattrs", zattrs("")),
        ("neg/0", stored[0].clone()),
        // The same number as the `.zattrs` `_FillValue` is kept as stated.
        ("attr/.zarray", zarray("<f4", "null")),
        ("attr/.zattrs", zattrs(r#", "_FillValue": 1e-46"#)),
        ("attr/0", stored[0].clone()),
        ("attr/1", stored[1].clone()),
        // A `.zattrs` `_FillValue` of its own takes the `fill_value`'s place.
        ("both/.zarray", zarray("<f4", "1e-46")),
        ("both/.zattrs", zattrs(r#", "_FillValue": 2.0"#)),
        ("both/0", stored[0].clone()),
        ("both/1", stored[1].clone()),
        // The smallest `float32` is near 1.4e-45, so 1e-45 is no zero.
        ("sub/.zarray", zarray("<f4", "1e-45")),
        ("sub/.zattrs", zattrs("")),
        ("sub/0", stored[0].clone()),
        // A `float64` holds 1e-46.
        ("d/.zarray", zarray("<f8", "1e-46")),
        ("d/.zattrs", zattrs("")),
        // A zero stated is no number read as one.
        ("zero/.zarray", zarray("<f4", "-0.0")),
        ("zero/.zattrs", zattrs("")),
    ]);
    let zeros = [Some(0.0), Some(2.0), Some(0.0), Some(3.0)];
    assert_eq!(raw(&store, "a"), zeros);
    assert_eq!(physical(&store, "a"), [None, Some(2.0), None, Some(3.0)]);
    let neg = raw(&store, "neg");
    assert_eq!(neg, [Some(0.0), Some(2.0), Some(-0.0), Some(-0.0)]);
    assert!(neg[2].is_some_and(|v| v.is_sign_negative()), "{neg:?}");
    assert_eq!(physical(&store, "neg"), [None, Some(2.0), None, None]);
    assert_eq!(physical(&store, "attr"), zeros);
    assert_eq!(
        physical(&store, "both"),
        [Some(0.0), None, Some(0.0), Some(3.0)]
    );
    let tiny = f64::from(1e-45_f32);
    assert_eq!(
        raw(&store, "sub"),
        [Some(0.0), Some(2.0), Some(tiny), Some(tiny)]
    );
    assert_eq!(physical(&store, "sub")[0], Some(0.0));
    assert_eq!(raw(&store, "d"), [Some(1e-46); 4]);

    let zeroed = |var: &str, used: &str| {
        [
            var.to_string(),
            format!("{var}/.zarray"),
            if used == "0" { "1e-46" } else { "-1e-46" }.to_string(),
            "a value of float32".to_string(),
            used.to_string(),
        ]
    };
    assert_eq!(
        found(&store, FILL),
        // Not `both`, whose `fill_value` is no `_FillValue`: 0 hides nothing
        // there.
        [zeroed("a", "0"), zeroed("neg", "-0")]
    );
    let messages: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == FILL)
        .map(|f| (f.action(), f.message().to_string()))
        .collect();
    assert_eq!(
        messages[0],
        (
            ReaderAction::Repaired,
            "the fill_value 1e-46 in \"a/.zarray\" of the float32 \"a\" rounds to 0 in its \
             data type, so it is read as 0, and as the array's _FillValue it masks every \
             stored zero in a physical read"
                .to_string()
        )
    );
    // The attribute is said under its own rule, as ignored.
    let attr: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "cf.attribute.value-of-type")
        .map(|f| {
            (
                f.location().variable.clone().unwrap_or_default(),
                f.action(),
                f.found().unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert_eq!(
        attr,
        [(
            "attr".to_string(),
            ReaderAction::Ignored,
            "1e-46".to_string()
        )]
    );

    // v3's `fill_value` is no `_FillValue`: an unwritten chunk reads as 0.
    let v3 = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("a/zarr.json", zarr_json("float32", "1e-46", "")),
        ("a/c/0", stored[0].clone()),
    ]);
    let read = [Some(0.0), Some(2.0), Some(0.0), Some(0.0)];
    assert_eq!(raw(&v3, "a"), read);
    assert_eq!(physical(&v3, "a"), read);
    // v3 rounds a float fill to the nearest value of its type, so 0 is its
    // value there, as 0.1's is the nearest `float32`: no finding.
    assert!(v3.findings().is_empty(), "{:?}", v3.findings());
}

/// A fill finding's message writes a string fill in its quotes, so the
/// string `"100"` on an `int16` is not taken for the number 100, which is
/// a value of it (#2663). `found` holds the value bare, as every finding's
/// does (#2408).
///
/// zarr-python 3.3.0 reads `"100"` as 100, and `true` and `false` on an
/// `int16` as 1 and 0, in both editions, where these read as missing, as
/// v3 permits only a number there. It reads `"nan"` on a `float32` as NaN,
/// where v3 spells it `"NaN"`.
#[test]
fn a_fill_value_finding_writes_a_string_in_its_quotes() {
    let store = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("s/zarr.json", zarr_json("int16", r#""100""#, "")),
        ("s/c/0", shorts(&[0, 2])),
        ("t/zarr.json", zarr_json("int16", "true", "")),
        ("f/zarr.json", zarr_json("int16", "false", "")),
        ("n/zarr.json", zarr_json("float32", r#""nan""#, "")),
        ("q/zarr.json", zarr_json("int16", r#""a\"b\n""#, "")),
        ("l/zarr.json", zarr_json("int16", "[1]", "")),
    ]);
    assert_eq!(raw(&store, "s"), [Some(0.0), Some(2.0), None, None]);
    assert_eq!(raw(&store, "t"), [None; 4]);
    assert_eq!(raw(&store, "f"), [None; 4]);
    assert_eq!(raw(&store, "n"), [None; 4]);
    let findings: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == FILL)
        .map(|f| {
            (
                f.location().variable.clone().unwrap_or_default(),
                f.found().unwrap_or_default().to_string(),
                f.message().to_string(),
            )
        })
        .collect();
    let row = |var: &str, found: &str, written: &str, ty: &str| {
        (
            var.to_string(),
            found.to_string(),
            format!(
                "the fill_value{written} in \"{var}/zarr.json\" of the {ty} \"{var}\" is no \
                 value of its data type, so a chunk the store never wrote reads as missing"
            ),
        )
    };
    assert_eq!(
        findings,
        [
            row("f", "false", " false", "int16"),
            row("l", "a list", ", a list,", "int16"),
            row("n", "nan", " \"nan\"", "float32"),
            row("q", "a\\\"b\\n", " \"a\\\"b\\n\"", "int16"),
            row("s", "100", " \"100\"", "int16"),
            row("t", "true", " true", "int16"),
        ]
    );

    // A v2 one, and a bit pattern's, are written so too.
    let v2 = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("s/.zarray", zarray("<i2", r#""100""#)),
        ("s/.zattrs", zattrs("")),
        ("s/0", shorts(&[0, 100])),
    ]);
    assert_eq!(raw(&v2, "s"), [Some(0.0), Some(100.0), None, None]);
    // No `_FillValue` is presented, so the stored 100 is no fill.
    assert_eq!(physical(&v2, "s"), [Some(0.0), Some(100.0), None, None]);
    let finding = v2.findings().pop().expect("a finding");
    assert_eq!(finding.found(), Some("100"));
    assert_eq!(
        finding.message(),
        "the fill_value \"100\" in \"s/.zarray\" of the int16 \"s\" is no value of its data \
         type, so a chunk the store never wrote reads as missing"
    );
}

fn doubles(v: &[f64]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Every finding of [`FILL`]: variable, action, found, expected, used.
fn fill_rows(
    store: &ZarrStore<MemoryObjects>,
) -> Vec<(String, ReaderAction, String, String, String)> {
    store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == FILL)
        .map(|f| {
            (
                f.location().variable.clone().unwrap_or_default(),
                f.action(),
                f.found().unwrap_or_default().to_string(),
                f.expected().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

fn fill_row(
    var: &str,
    action: ReaderAction,
    found: &str,
    expected: &str,
    used: &str,
) -> (String, ReaderAction, String, String, String) {
    (
        var.to_string(),
        action,
        found.to_string(),
        expected.to_string(),
        used.to_string(),
    )
}

fn message(store: &ZarrStore<MemoryObjects>, var: &str) -> String {
    store
        .findings()
        .into_iter()
        .find(|f| f.rule().id() == FILL && f.location().variable.as_deref() == Some(var))
        .unwrap_or_else(|| panic!("a finding for {var}"))
        .message()
        .to_string()
}

/// An integer fill written with a fraction or an exponent part, such as
/// `100.0` or `1e2`, is still read as 100, as zarr-python 3.3.0 reads it,
/// and on v3, which permits only "a JSON number with no fraction or
/// exponent part" there, it is said, as repaired (owner decision on #2701).
/// So is a v3 `bool` fill written as a number, where v3 permits only "a
/// JSON boolean". v2 states no spelling for either, so a v2 one is no
/// finding.
#[test]
fn a_v3_integer_fill_value_written_with_a_fraction_or_exponent_is_said() {
    let store = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("whole/zarr.json", zarr_json("int16", "100.0", "")),
        ("whole/c/0", shorts(&[1, 2])),
        ("exp/zarr.json", zarr_json("int16", "1e2", "")),
        ("exp/c/0", shorts(&[1, 2])),
        ("plain/zarr.json", zarr_json("int16", "100", "")),
        ("plain/c/0", shorts(&[1, 2])),
        // `-0` has no fraction or exponent part; `-0.0` has.
        ("negzero/zarr.json", zarr_json("int16", "-0", "")),
        ("zerof/zarr.json", zarr_json("int16", "-0.0", "")),
        ("u/zarr.json", zarr_json("uint8", "2.55E+2", "")),
        ("zero/zarr.json", zarr_json("bool", "0", "")),
        ("onef/zarr.json", zarr_json("bool", "1.0", "")),
        ("t/zarr.json", zarr_json("bool", "true", "")),
    ]);
    let hundred = [Some(1.0), Some(2.0), Some(100.0), Some(100.0)];
    for name in ["whole", "exp", "plain"] {
        assert_eq!(raw(&store, name), hundred, "{name}");
    }
    assert_eq!(raw(&store, "negzero"), [Some(0.0); 4]);
    assert_eq!(raw(&store, "zerof"), [Some(0.0); 4]);
    assert_eq!(raw(&store, "u"), [Some(255.0); 4]);
    assert_eq!(raw(&store, "zero"), [Some(0.0); 4]);
    assert_eq!(raw(&store, "onef"), [Some(1.0); 4]);
    assert_eq!(raw(&store, "t"), [Some(1.0); 4]);

    let integer = "a number with no fraction or exponent part";
    let repaired = ReaderAction::Repaired;
    assert_eq!(
        fill_rows(&store),
        [
            fill_row("exp", repaired, "1e2", integer, "100"),
            fill_row("onef", repaired, "1.0", "false or true", "true"),
            fill_row("u", repaired, "2.55E+2", integer, "255"),
            fill_row("whole", repaired, "100.0", integer, "100"),
            fill_row("zero", repaired, "0", "false or true", "false"),
            fill_row("zerof", repaired, "-0.0", integer, "0"),
        ]
    );
    assert_eq!(
        message(&store, "whole"),
        "the fill_value 100.0 in \"whole/zarr.json\" of the int16 \"whole\" is written with a \
         fraction or an exponent part, where v3 writes int16 fills as a number with no \
         fraction or exponent part; it is read as 100"
    );
    assert_eq!(
        message(&store, "zero"),
        "the fill_value 0 in \"zero/zarr.json\" of the bool \"zero\" is a number, where v3 \
         writes bool fills as false or true; it is read as false"
    );

    // v2 states no spelling: the same fills are values, and no finding.
    let v2 = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("whole/.zarray", zarray("<i2", "100.0")),
        ("whole/.zattrs", zattrs("")),
        ("exp/.zarray", zarray("<i2", "1e2")),
        ("exp/.zattrs", zattrs("")),
        ("zero/.zarray", zarray("|b1", "0")),
        ("zero/.zattrs", zattrs("")),
    ]);
    assert_eq!(raw(&v2, "whole"), [Some(100.0); 4]);
    assert_eq!(raw(&v2, "exp"), [Some(100.0); 4]);
    assert!(fill_rows(&v2).is_empty(), "{:?}", fill_rows(&v2));
}

/// An integer fill the JSON parser cannot hold as written is compared as
/// written, in both editions (#2693): `-9223372036854775809` reads as the
/// double nearest it, `i64::MIN`, and 1e-400 as 0, but neither is a value
/// of an integer type, so a chunk never written reads as missing, as for
/// any other number out of range or fraction (#2619).
#[test]
fn an_integer_fill_value_the_parser_cannot_hold_is_compared_as_written() {
    let v2 = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("min/.zarray", zarray("<i8", "-9223372036854775809")),
        ("min/.zattrs", zattrs("")),
        ("min/0", (-5_i64).to_le_bytes().repeat(2)),
        ("tiny/.zarray", zarray("<i2", "1e-400")),
        ("tiny/.zattrs", zattrs("")),
        ("tiny/0", shorts(&[0, 2])),
        ("flag/.zarray", zarray("|b1", "1e-400")),
        ("flag/.zattrs", zattrs("")),
        // Past 2^53, a fraction the double rounds away.
        ("half/.zarray", zarray("<i8", "9007199254740993.5")),
        ("half/.zattrs", zattrs("")),
        // i64::MIN itself, as written, is a value.
        ("edge/.zarray", zarray("<i8", "-9223372036854775808")),
        ("edge/.zattrs", zattrs("")),
    ]);
    assert_eq!(raw(&v2, "min"), [Some(-5.0), Some(-5.0), None, None]);
    assert_eq!(raw(&v2, "tiny"), [Some(0.0), Some(2.0), None, None]);
    // No `_FillValue` of 0 hides the stored zero.
    assert_eq!(physical(&v2, "tiny"), [Some(0.0), Some(2.0), None, None]);
    assert_eq!(raw(&v2, "flag"), [None; 4]);
    assert_eq!(raw(&v2, "half"), [None; 4]);
    assert_eq!(raw(&v2, "edge"), [Some(i64::MIN as f64); 4]);
    assert_eq!(
        found(&v2, FILL),
        [
            row("flag", "flag/.zarray", "1e-400", "bool"),
            row("half", "half/.zarray", "9007199254740993.5", "int64"),
            row("min", "min/.zarray", "-9223372036854775809", "int64"),
            row("tiny", "tiny/.zarray", "1e-400", "int16"),
        ]
    );
    assert_eq!(
        message(&v2, "tiny"),
        "the fill_value 1e-400 in \"tiny/.zarray\" of the int16 \"tiny\" is no value of its \
         data type, so a chunk the store never wrote reads as missing"
    );

    let v3 = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        (
            "min/zarr.json",
            zarr_json("int64", "-9223372036854775809", ""),
        ),
        ("tiny/zarr.json", zarr_json("int16", "1e-400", "")),
    ]);
    assert_eq!(raw(&v3, "min"), [None; 4]);
    assert_eq!(raw(&v3, "tiny"), [None; 4]);
    // The metadata read from text alone compares it as written too.
    let metadata = fieldglass_zarr::ArrayMetadata::from_v3(
        &String::from_utf8(zarr_json("int16", "1e-400", "")).expect("text"),
    )
    .expect("reads");
    assert_eq!(metadata.fill_value(), None);
    assert_eq!(
        found(&v3, FILL),
        [
            row("min", "min/zarr.json", "-9223372036854775809", "int64"),
            row("tiny", "tiny/zarr.json", "1e-400", "int16"),
        ]
    );
}

/// A float fill too small for a double, such as 1e-400, is read as 0, as
/// the JSON parser reads it, as zarr-python 3.3.0 reads it, and as v3
/// rounds a float fill "to the nearest representable value" (#2693). Where
/// it is a v2 array's `_FillValue` it then masks every stored zero, as
/// xarray 2026.12.0 does, and that is said, as for a `float32` fill that
/// rounds to zero (#2663), naming the number as written. On v3 it is no
/// `_FillValue`, so it hides nothing and is no finding.
#[test]
fn a_fill_value_too_small_for_a_double_is_read_as_zero_and_said_on_v2() {
    let stored = doubles(&[0.0, 2.0]);
    let v2 = open(&[
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray", zarray("<f8", "1e-400")),
        ("a/.zattrs", zattrs("")),
        ("a/0", stored.clone()),
        ("neg/.zarray", zarray("<f8", "-1E-400")),
        ("neg/.zattrs", zattrs("")),
        ("neg/0", stored.clone()),
        ("f/.zarray", zarray("<f4", "0.5e-400")),
        ("f/.zattrs", zattrs("")),
        ("f/0", floats(&[0.0, 2.0])),
        // A `.zattrs` `_FillValue` of its own takes the `fill_value`'s place.
        ("both/.zarray", zarray("<f8", "1e-400")),
        ("both/.zattrs", zattrs(r#", "_FillValue": 2.0"#)),
        ("both/0", stored.clone()),
        // Zeros as written are no number read as zero.
        ("zero/.zarray", zarray("<f8", "0e-400")),
        ("zero/.zattrs", zattrs("")),
        ("zero/0", stored.clone()),
        ("negzero/.zarray", zarray("<f8", "-0")),
        ("negzero/.zattrs", zattrs("")),
    ]);
    let masked = [None, Some(2.0), None, None];
    assert_eq!(raw(&v2, "a"), [Some(0.0), Some(2.0), Some(0.0), Some(0.0)]);
    assert_eq!(physical(&v2, "a"), masked);
    let neg = raw(&v2, "neg");
    assert!(
        neg[2].is_some_and(|v| v == 0.0 && v.is_sign_negative()),
        "{neg:?}"
    );
    assert_eq!(physical(&v2, "neg"), masked);
    assert_eq!(physical(&v2, "f"), masked);
    assert_eq!(
        physical(&v2, "both"),
        [Some(0.0), None, Some(0.0), Some(0.0)]
    );
    assert_eq!(physical(&v2, "zero"), masked);
    let negzero = raw(&v2, "negzero");
    assert!(negzero[0].is_some_and(f64::is_sign_negative), "{negzero:?}");

    let repaired = ReaderAction::Repaired;
    assert_eq!(
        fill_rows(&v2),
        [
            fill_row("a", repaired, "1e-400", "a value of float64", "0"),
            fill_row("f", repaired, "0.5e-400", "a value of float32", "0"),
            fill_row("neg", repaired, "-1E-400", "a value of float64", "-0"),
        ]
    );
    assert_eq!(
        message(&v2, "a"),
        "the fill_value 1e-400 in \"a/.zarray\" of the float64 \"a\" rounds to 0 in its data \
         type, so it is read as 0, and as the array's _FillValue it masks every stored zero in \
         a physical read"
    );
    let metadata = fieldglass_zarr::ArrayMetadata::from_v2(
        &String::from_utf8(zarray("<f8", "1e-400")).expect("text"),
    )
    .expect("reads");
    assert_eq!(metadata.fill_value(), Some(0.0));

    // Consolidated, the `.zmetadata` holds the number as written.
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format": 1, "metadata": {{
            ".zgroup": {{"zarr_format": 2}},
            "a/.zarray": {},
            "a/.zattrs": {{"_ARRAY_DIMENSIONS": ["x"]}}}}}}"#,
        String::from_utf8(zarray("<f8", "1e-400")).expect("text")
    );
    let consolidated = open(&[
        (".zmetadata", zmetadata.into_bytes()),
        ("a/0", stored.clone()),
    ]);
    assert_eq!(physical(&consolidated, "a"), masked);
    assert_eq!(
        fill_rows(&consolidated),
        [fill_row("a", repaired, "1e-400", "a value of float64", "0")]
    );

    // v3: read as 0, as the spec rounds it, and no `_FillValue`.
    let v3 = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("a/zarr.json", zarr_json("float64", "1e-400", "")),
        ("a/c/0", stored.clone()),
    ]);
    let read = [Some(0.0), Some(2.0), Some(0.0), Some(0.0)];
    assert_eq!(raw(&v3, "a"), read);
    assert_eq!(physical(&v3, "a"), read);
    assert!(v3.findings().is_empty(), "{:?}", v3.findings());
}

/// Only an array document's own `fill_value` is kept as written: an
/// attribute shaped like an array document keeps its number, in a
/// `.zattrs`, through a `.zmetadata`, and in a v3 `attributes` object.
#[test]
fn an_attribute_shaped_like_an_array_document_keeps_its_numbers() {
    use fieldglass_core::array::AttributeValue;
    let shaped = r#""shape": [1], "dtype": "<i2", "fill_value": 1.5"#;
    let v2 = |consolidated: bool| {
        let zattrs = format!(r#"{{"_ARRAY_DIMENSIONS": ["x"], {shaped}}}"#);
        let mut objects = vec![
            (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
            ("a/.zarray", zarray("<i2", "1")),
            ("a/.zattrs", zattrs.clone().into_bytes()),
        ];
        if consolidated {
            let zarray = String::from_utf8(zarray("<i2", "1")).expect("UTF-8");
            objects.push((
                ".zmetadata",
                format!(
                    r#"{{"zarr_consolidated_format": 1, "metadata": {{
                        ".zgroup": {{"zarr_format": 2}},
                        "a/.zarray": {zarray}, "a/.zattrs": {zattrs}}}}}"#
                )
                .into_bytes(),
            ));
        }
        open(&objects)
    };
    for consolidated in [false, true] {
        let store = v2(consolidated);
        let attributes = &store.array("a").expect("listed").attributes;
        let fill = attributes
            .iter()
            .find(|a| a.name == "fill_value")
            .expect("the attribute");
        assert_eq!(
            fill.value,
            AttributeValue::Numbers(vec![1.5]),
            "{consolidated}"
        );
    }

    let store = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        (
            "a/zarr.json",
            zarr_json("int16", "1", &format!(r#""orig": {{{shaped}}}"#)),
        ),
    ]);
    let attributes = &store.array("a").expect("listed").attributes;
    let orig = attributes
        .iter()
        .find(|a| a.name == "orig")
        .expect("the attribute");
    let AttributeValue::Opaque(text) = &orig.value else {
        panic!("an object attribute: {:?}", orig.value);
    };
    assert!(text.contains("1.5") && !text.contains("written"), "{text}");
}

/// A fill written as an object of the shape a fill kept as written takes
/// is an object still, and no value of the type, as any object is.
#[test]
fn a_fill_value_shaped_like_a_kept_text_is_no_value() {
    let store = open(&[
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        (
            "a/zarr.json",
            zarr_json("int16", r#"{"\u0000written": "5"}"#, ""),
        ),
        ("a/c/0", shorts(&[5, 2])),
    ]);
    assert_eq!(raw(&store, "a"), [Some(5.0), Some(2.0), None, None]);
    assert_eq!(
        found(&store, FILL),
        [row("a", "a/zarr.json", "an object", "int16")]
    );
}

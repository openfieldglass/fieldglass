//! A `_FillValue` or `missing_value` stated as the unsigned value of a
//! stored one on an `_Unsigned` Zarr array, such as 65535 on an `<i2`, is
//! read as that stored value, -1, masked, and reported as a repair under
//! `netcdf.attribute.unsigned-sentinel` (#2718), as a NetCDF reader reads it
//! (#2550). Core's CF rule makes the repair, so a Zarr v2 store, a v3 store
//! and a kerchunk reference (the `fieldglass` crate's
//! `tests/kerchunk_unsigned_sentinel.rs`) read it as a netCDF file does.
//!
//! The stores are built here, the same arrays in each edition:
//!
//! - `mv`, an `_Unsigned` `int16` of -1, 1, 2 and 3 with a `missing_value`
//!   of 65535;
//! - `fv`, the same with a `_FillValue` of 65535;
//! - `two`, of -1, -2, 1 and 2, with a `missing_value` of 65534 and 65535;
//! - `int`, an `_Unsigned` `int32` with a `_FillValue` of 4294967295;
//! - `byte`, an `_Unsigned` `int8` with a `missing_value` of 255;
//! - `long`, an `_Unsigned` `int64` with a `_FillValue` of 2^64 - 1, which
//!   is not repaired, as a NetCDF reader does not repair it: nothing past
//!   32 bits is, a cap kept as policy (this one is no exact `f64` either);
//! - `signed` and `off`, `int16`s with a `missing_value` of 65535 and no
//!   `_Unsigned`, or `_Unsigned = "false"`: no repair, and 65535 is no
//!   value of the type;
//! - `lat`, a 2-D `_Unsigned` latitude of -1, -2, 1000 and 2000 with a
//!   `scale_factor` of 0.001 and a `missing_value` of 65534 and 65535, which
//!   placement masks as the rule does.
//!
//! xarray 2026.7.0 (zarr-python 3.3.0) reads every `missing_value` here
//! from the same bytes as this does, in either edition: `mv` and `byte` as
//! `[nan, 1, 2, 3]`, `two` as `[nan, nan, 1, 2]`. It refuses `fv`, `int` and
//! `long` with `OverflowError` ("Python integer 65535 out of bounds for
//! int16"), where this reads the first two as `mv` and leaves `long`'s
//! unused, a known divergence (`tests/fixtures/NOTICE.md`).

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_core::cf::coordinate_plane;
use fieldglass_zarr::ZarrStore;
use serde_json::{Value, json};

const RULE: &str = "netcdf.attribute.unsigned-sentinel";

/// One array: its name, data type, shape, stored values and attributes.
struct Array {
    name: &'static str,
    dtype: (&'static str, &'static str),
    shape: &'static [u64],
    bytes: Vec<u8>,
    attributes: Value,
}

fn le<T: Copy, const N: usize>(values: &[T], bytes: impl Fn(T) -> [u8; N]) -> Vec<u8> {
    values.iter().flat_map(|&v| bytes(v)).collect()
}

fn arrays() -> Vec<Array> {
    let shorts = |v: &[i16]| le(v, i16::to_le_bytes);
    let unsigned = |more: Value| {
        let mut attributes = json!({ "_Unsigned": "true" });
        attributes
            .as_object_mut()
            .expect("an object")
            .extend(more.as_object().expect("an object").clone());
        attributes
    };
    let short = ("<i2", "int16");
    vec![
        Array {
            name: "mv",
            dtype: short,
            shape: &[4],
            bytes: shorts(&[-1, 1, 2, 3]),
            attributes: unsigned(json!({ "missing_value": 65535 })),
        },
        Array {
            name: "fv",
            dtype: short,
            shape: &[4],
            bytes: shorts(&[-1, 1, 2, 3]),
            attributes: unsigned(json!({ "_FillValue": 65535 })),
        },
        Array {
            name: "two",
            dtype: short,
            shape: &[4],
            bytes: shorts(&[-1, -2, 1, 2]),
            attributes: unsigned(json!({ "missing_value": [65534, 65535] })),
        },
        Array {
            name: "int",
            dtype: ("<i4", "int32"),
            shape: &[4],
            bytes: le(&[-1_i32, 1, 2, 3], i32::to_le_bytes),
            attributes: unsigned(json!({ "_FillValue": 4_294_967_295_u32 })),
        },
        Array {
            name: "byte",
            dtype: ("|i1", "int8"),
            shape: &[4],
            bytes: le(&[-1_i8, 1, 2, 3], i8::to_le_bytes),
            attributes: unsigned(json!({ "missing_value": 255 })),
        },
        Array {
            name: "long",
            dtype: ("<i8", "int64"),
            shape: &[4],
            bytes: le(&[-1_i64, 1, 2, 3], i64::to_le_bytes),
            attributes: unsigned(json!({ "_FillValue": u64::MAX })),
        },
        Array {
            name: "signed",
            dtype: short,
            shape: &[4],
            bytes: shorts(&[-1, 1, 2, 3]),
            attributes: json!({ "missing_value": 65535 }),
        },
        Array {
            name: "off",
            dtype: short,
            shape: &[4],
            bytes: shorts(&[-1, 1, 2, 3]),
            attributes: json!({ "_Unsigned": "false", "missing_value": 65535 }),
        },
        Array {
            name: "lat",
            dtype: short,
            shape: &[2, 2],
            bytes: shorts(&[-1, -2, 1000, 2000]),
            attributes: unsigned(json!({
                "units": "degrees_north",
                "scale_factor": 0.001,
                "missing_value": [65534, 65535],
            })),
        },
    ]
}

fn axes(shape: &[u64]) -> Value {
    json!(if shape.len() == 2 {
        vec!["y", "x"]
    } else {
        vec!["x"]
    })
}

/// The arrays as a Zarr v2 store.
fn v2() -> MemoryObjects {
    let mut objects = vec![(".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec())];
    for a in arrays() {
        let zarray = json!({
            "zarr_format": 2, "shape": a.shape, "chunks": a.shape, "dtype": a.dtype.0,
            "compressor": null, "fill_value": null, "filters": null, "order": "C",
        });
        let mut zattrs = a.attributes.clone();
        zattrs["_ARRAY_DIMENSIONS"] = axes(a.shape);
        objects.push((
            format!("{}/.zarray", a.name),
            zarray.to_string().into_bytes(),
        ));
        objects.push((
            format!("{}/.zattrs", a.name),
            zattrs.to_string().into_bytes(),
        ));
        let chunk = if a.shape.len() == 2 { "0.0" } else { "0" };
        objects.push((format!("{}/{chunk}", a.name), a.bytes));
    }
    MemoryObjects::from_iter(objects)
}

/// The arrays as a Zarr v3 store.
fn v3() -> MemoryObjects {
    let mut objects = vec![(
        "zarr.json".to_owned(),
        br#"{"zarr_format": 3, "node_type": "group", "attributes": {}}"#.to_vec(),
    )];
    for a in arrays() {
        let document = json!({
            "zarr_format": 3, "node_type": "array", "shape": a.shape,
            "data_type": a.dtype.1,
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": a.shape}},
            "chunk_key_encoding": {"name": "default", "configuration": {"separator": "/"}},
            "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}],
            "dimension_names": axes(a.shape),
            "attributes": a.attributes,
        });
        objects.push((
            format!("{}/zarr.json", a.name),
            document.to_string().into_bytes(),
        ));
        let chunk = if a.shape.len() == 2 { "c/0/0" } else { "c/0" };
        objects.push((format!("{}/{chunk}", a.name), a.bytes));
    }
    MemoryObjects::from_iter(objects)
}

/// Each repair: variable, object, found, used and message.
fn repairs(store: &dyn ArraySource) -> Vec<[String; 5]> {
    store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == RULE)
        .map(|f| {
            assert_eq!(f.action(), ReaderAction::Repaired, "{}", f.message());
            [
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
                f.message().to_string(),
            ]
        })
        .collect()
}

/// The arrays with a `cf.attribute.value-of-type` finding, and the entry.
fn out_of_type(store: &dyn ArraySource) -> Vec<(String, String)> {
    store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "cf.attribute.value-of-type")
        .map(|f| {
            (
                f.location().variable.clone().unwrap_or_default(),
                f.found().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

fn repair(var: &str, attribute: &str, ty: &str, stated: &str, stored: &str) -> [String; 5] {
    [
        var.to_string(),
        format!("attribute \"{attribute}\""),
        stated.to_string(),
        stored.to_string(),
        format!(
            "{attribute} {stated} is stated as an unsigned value on the _Unsigned {ty} \
             \"{var}\", which is no value of its stored type; read as the stored value {stored}"
        ),
    ]
}

fn check(edition: &str, objects: &MemoryObjects) {
    let store = ZarrStore::open(objects).expect("the store opens");
    let physical = |array: &str| {
        store
            .read_region_physical(array, &[0..4])
            .unwrap_or_else(|e| panic!("{edition} {array}: {e}"))
    };
    let masked_first = [None, Some(1.0), Some(2.0), Some(3.0)];
    assert_eq!(physical("mv"), masked_first, "{edition} mv");
    assert_eq!(physical("fv"), masked_first, "{edition} fv");
    assert_eq!(
        physical("two"),
        [None, None, Some(1.0), Some(2.0)],
        "{edition} two"
    );
    assert_eq!(physical("int"), masked_first, "{edition} int");
    assert_eq!(physical("byte"), masked_first, "{edition} byte");
    // Not repaired: -1 reads as 2^64 - 1, the nearest `f64` 2^64.
    assert_eq!(
        physical("long")[0],
        Some(18_446_744_073_709_551_616.0),
        "{edition} long"
    );
    assert_eq!(physical("signed")[0], Some(-1.0), "{edition} signed");
    assert_eq!(physical("off")[0], Some(-1.0), "{edition} off");
    // The raw read is the stored codes, as for any Zarr array.
    assert_eq!(
        store.read_region("mv", &[0..4]).expect("reads"),
        [Some(-1.0), Some(1.0), Some(2.0), Some(3.0)],
        "{edition} raw"
    );
    // The rule holds the stored values the sentinels stand for.
    let rule = |array: &str| store.unpacking(array, &[0..4]).expect("a rule");
    assert_eq!(rule("mv").fill_values(), [-1.0], "{edition}");
    assert_eq!(rule("two").fill_values(), [-2.0, -1.0], "{edition}");
    assert_eq!(rule("signed").fill_values(), [65535.0], "{edition}");

    assert_eq!(
        repairs(&store),
        // By array name, as the store lists them.
        [
            repair("byte", "missing_value", "int8", "255", "-1"),
            repair("fv", "_FillValue", "int16", "65535", "-1"),
            repair("int", "_FillValue", "int32", "4294967295", "-1"),
            repair("lat", "missing_value", "int16", "65534", "-2"),
            repair("lat", "missing_value", "int16", "65535", "-1"),
            repair("mv", "missing_value", "int16", "65535", "-1"),
            repair("two", "missing_value", "int16", "65534", "-2"),
            repair("two", "missing_value", "int16", "65535", "-1"),
        ],
        "{edition}"
    );
    // A repaired entry is no longer one that matches no stored value.
    assert_eq!(
        out_of_type(&store),
        [
            ("long".to_string(), "1.8446744073709552e19".to_string()),
            ("off".to_string(), "65535".to_string()),
            ("signed".to_string(), "65535".to_string()),
        ],
        "{edition}"
    );
    assert!(fieldglass_zarr::RULES.iter().any(|r| r.id() == RULE));

    // Placement masks both, as the rule does.
    let placed = coordinate_plane(&store, "lat").expect("placed");
    assert!(
        placed[0].is_nan() && placed[1].is_nan(),
        "{edition} {placed:?}"
    );
    assert_eq!(placed[2..], [1.0, 2.0], "{edition}");
}

#[test]
fn a_zarr_v2_unsigned_sentinel_is_read_as_its_stored_value_and_said() {
    check("v2", &v2());
}

#[test]
fn a_zarr_v3_unsigned_sentinel_is_read_as_its_stored_value_and_said() {
    check("v3", &v3());
}

/// An `_Unsigned` array at a v3 store's root, which has no name there: the
/// repair is at no variable.
#[test]
fn a_root_array_s_repair_is_at_no_variable() {
    let document = json!({
        "zarr_format": 3, "node_type": "array", "shape": [4], "data_type": "int16",
        "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [4]}},
        "chunk_key_encoding": {"name": "default", "configuration": {"separator": "/"}},
        "fill_value": 0,
        "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}],
        "attributes": {"_Unsigned": "true", "missing_value": 65535},
    });
    let objects = MemoryObjects::from_iter([
        ("zarr.json".to_owned(), document.to_string().into_bytes()),
        ("c/0".to_owned(), le(&[-1_i16, 1, 2, 3], i16::to_le_bytes)),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    assert_eq!(
        store.read_region_physical("", &[0..4]).expect("reads"),
        [None, Some(1.0), Some(2.0), Some(3.0)]
    );
    let found = repairs(&store);
    assert_eq!(found.len(), 1, "{found:?}");
    // At no variable, not at one named "".
    let repair = store
        .findings()
        .into_iter()
        .find(|f| f.rule().id() == RULE)
        .expect("the repair");
    assert!(repair.location().variable.is_none(), "{repair:?}");
    assert_eq!(
        found[0][4],
        "missing_value 65535 is stated as an unsigned value on the _Unsigned int16 array, \
         which is no value of its stored type; read as the stored value -1"
    );
}

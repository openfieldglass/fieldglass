//! The type a listed variable's values read as (#2561): `readsAs` on the
//! wire, beside `dtype`, the type the file declares. It differs from `dtype`
//! only where the reader reads a signed integer's stored bits as unsigned:
//! `_Unsigned = "true"` (#2550) in NetCDF classic, NetCDF-4 and Zarr, and a
//! NetCDF `byte` whose valid range is one of unsigned bytes (#2570, #2596).
//! A Zarr byte with such a range stays signed (#2590), and so do its values.
//!
//! Checked on the wire form a host reads, and against the values a slice of
//! the same variable decodes to. Paths are relative for the `wasm32-wasip1`
//! run.

#![cfg(all(feature = "netcdf", feature = "zarr"))]

use fieldglass::{DecodeOptions, MemoryObjects, Selection, Session, Values};

const UNSIGNED_CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_unsigned_classic.nc");
const UNSIGNED_NETCDF4: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unsigned.nc");
const NUG_BYTE_CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_nug_byte_classic.nc");
const NUG_BYTE_NETCDF4: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_nug_byte.nc");
const GOES: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/goes16_abi_cmip.nc");
const CF_PACKED: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/cf_packed_data.nc");

/// Each listed variable's name, `dtype` and `readsAs`, as the wire has them.
fn types(session: &Session) -> Vec<(String, String, String)> {
    session
        .variables()
        .iter()
        .map(|v| {
            let wire = serde_json::to_value(v).expect("serializes");
            let text = |key: &str| {
                wire[key]
                    .as_str()
                    .unwrap_or_else(|| panic!("{}: {key} is {}", v.name, wire[key]))
                    .to_string()
            };
            (
                v.name.trim_start_matches('/').to_string(),
                text("dtype"),
                text("readsAs"),
            )
        })
        .collect()
}

/// `name`'s `dtype` and `readsAs`.
fn of(listed: &[(String, String, String)], name: &str) -> (String, String) {
    listed
        .iter()
        .find(|(n, ..)| n == name)
        .map(|(_, dtype, reads_as)| (dtype.clone(), reads_as.clone()))
        .unwrap_or_else(|| panic!("{name} not listed in {listed:?}"))
}

fn pair(dtype: &str, reads_as: &str) -> (String, String) {
    (dtype.to_string(), reads_as.to_string())
}

/// The present values of `name`'s default slice, in order.
fn values(session: &Session, name: &str) -> Vec<f64> {
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name.trim_start_matches('/') == name)
        .expect("listed");
    let field = session
        .decode_slice(
            v.index,
            v.default_y_dim,
            v.default_x_dim,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect("decodes");
    let all: Vec<f64> = match field.values {
        Values::F32(v) => v.into_iter().map(f64::from).collect(),
        Values::F64(v) => v,
        other => panic!("{other:?}"),
    };
    all.into_iter()
        .zip(field.mask)
        .filter(|&(_, m)| m == 1)
        .map(|(v, _)| v)
        .collect()
}

#[test]
fn an_unsigned_netcdf_short_reads_as_ushort_on_both_backings() {
    for (backing, file) in [("classic", UNSIGNED_CLASSIC), ("netcdf4", UNSIGNED_NETCDF4)] {
        let session = Session::open(file.to_vec()).expect("opens");
        let listed = types(&session);
        // `g` is a `short` with `_Unsigned = "true"`; `t` and `c` are floats.
        assert_eq!(of(&listed, "g"), pair("short", "ushort"), "{backing}");
        assert_eq!(of(&listed, "t"), pair("float", "float"), "{backing}");
        assert_eq!(of(&listed, "c"), pair("float", "float"), "{backing}");
        // The values agree: 65533 is no `short`.
        assert!(values(&session, "g").contains(&65533.0), "{backing}");
    }
}

/// A `short` attribute: its name and values.
type ShortAttribute<'a> = (&'a str, &'a [i16]);

/// A CDF-1 file on `y` and `x` of 2 each, of 2 x 2 `byte` variables
/// holding -1, 0, 5 and -128, each with the `short` attributes given.
fn classic_bytes(vars: &[(&str, &[ShortAttribute<'_>])]) -> Vec<u8> {
    fn be(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_be_bytes());
    }
    fn name(out: &mut Vec<u8>, name: &str) {
        be(out, u32::try_from(name.len()).expect("short"));
        out.extend_from_slice(name.as_bytes());
        out.resize(out.len().next_multiple_of(4), 0);
    }
    const NC_BYTE: u32 = 1;
    const NC_SHORT: u32 = 3;
    let header = |begin: u32| {
        let mut out = b"CDF\x01".to_vec();
        be(&mut out, 0); // numrecs
        be(&mut out, 0x0A); // NC_DIMENSION
        be(&mut out, 2);
        for dim in ["y", "x"] {
            name(&mut out, dim);
            be(&mut out, 2);
        }
        out.extend_from_slice(&[0; 8]); // no global attributes
        be(&mut out, 0x0B); // NC_VARIABLE
        be(&mut out, u32::try_from(vars.len()).expect("few"));
        for (i, (var, attributes)) in vars.iter().enumerate() {
            name(&mut out, var);
            be(&mut out, 2);
            be(&mut out, 0);
            be(&mut out, 1);
            be(&mut out, 0x0C); // NC_ATTRIBUTE
            be(&mut out, u32::try_from(attributes.len()).expect("few"));
            for (attribute, values) in *attributes {
                name(&mut out, attribute);
                be(&mut out, NC_SHORT);
                be(&mut out, u32::try_from(values.len()).expect("few"));
                for v in *values {
                    out.extend_from_slice(&v.to_be_bytes());
                }
                out.resize(out.len().next_multiple_of(4), 0);
            }
            be(&mut out, NC_BYTE);
            be(&mut out, 4); // vsize
            be(&mut out, begin + 4 * u32::try_from(i).expect("few"));
        }
        out
    };
    let begin = u32::try_from(header(0).len()).expect("small");
    let mut out = header(begin);
    for _ in vars {
        out.extend_from_slice(&[0xFF, 0x00, 0x05, 0x80]);
    }
    out
}

/// The same variables as written by netCDF-C, as the conformance suite's
/// `reads_as/nug_byte/` cases open them
/// (`tools/build_netcdf_nug_byte_listed_fixture.py`, #2632).
const NUG_BYTE_LISTED: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_nug_byte_listed_classic.nc");

#[test]
fn a_netcdf_byte_with_an_unsigned_range_reads_as_ubyte() {
    // The `short` range GDAL's netCDF driver writes on a byte band, which
    // the NUG allows for byte data (#2570).
    let built = classic_bytes(&[
        ("gdal", &[("valid_range", &[0, 255])]),
        ("minmax", &[("valid_min", &[0]), ("valid_max", &[255])]),
        ("b200", &[("valid_range", &[0, 200])]),
        // A range of signed bytes, an `_Unsigned`-free byte with none, and
        // one whose range is not of unsigned bytes: all read as signed.
        ("signed", &[("valid_range", &[-100, 100])]),
        ("plain", &[]),
        ("past", &[("valid_range", &[0, 300])]),
    ]);
    for (file, bytes) in [("built", built), ("committed", NUG_BYTE_LISTED.to_vec())] {
        let session = Session::open(bytes).expect("opens");
        let listed = types(&session);
        let want: [(&str, &str, &[f64]); 6] = [
            ("gdal", "ubyte", &[255.0, 0.0, 5.0, 128.0]),
            ("minmax", "ubyte", &[255.0, 0.0, 5.0, 128.0]),
            ("b200", "ubyte", &[0.0, 5.0, 128.0]),
            ("signed", "byte", &[-1.0, 0.0, 5.0]),
            ("plain", "byte", &[-1.0, 0.0, 5.0, -128.0]),
            ("past", "byte", &[-1.0, 0.0, 5.0, -128.0]),
        ];
        assert_eq!(listed.len(), want.len(), "{file}: {listed:?}");
        for (name, reads_as, read) in want {
            assert_eq!(of(&listed, name), pair("byte", reads_as), "{file}: {name}");
            // The values read as the type the listing names.
            assert_eq!(values(&session, name), read, "{file}: {name}");
        }
    }
}

#[test]
fn the_nug_byte_fixtures_list_only_their_floats_and_none_reads_otherwise() {
    // Their unsigned bytes and `_Unsigned` short are coordinates, which a
    // listing does not offer; what it does offer reads as declared.
    for (backing, file) in [("classic", NUG_BYTE_CLASSIC), ("netcdf4", NUG_BYTE_NETCDF4)] {
        let listed = types(&Session::open(file.to_vec()).expect("opens"));
        assert!(!listed.is_empty(), "{backing}");
        for (name, dtype, reads_as) in &listed {
            assert_eq!(dtype, reads_as, "{backing}: {name}");
        }
    }
}

#[test]
fn a_goes_abi_image_and_its_quality_flags_read_as_unsigned() {
    // NOAA's GOES-16 ABI L2 CMIP: `CMI` is a `short` and `DQF` a `byte`,
    // each with `_Unsigned = "true"`, as the product writes them.
    let session = Session::open(GOES.to_vec()).expect("opens");
    let listed = types(&session);
    assert_eq!(of(&listed, "CMI"), pair("short", "ushort"));
    assert_eq!(of(&listed, "DQF"), pair("byte", "ubyte"));
}

#[test]
fn a_plain_short_reads_as_its_declared_type() {
    let session = Session::open(CF_PACKED.to_vec()).expect("opens");
    let listed = types(&session);
    assert_eq!(of(&listed, "temp"), pair("short", "short"));
    // Every other variable there reads as its declared type too.
    for (name, dtype, reads_as) in &listed {
        assert_eq!(dtype, reads_as, "{name}");
    }
}

/// A Zarr v2 store of 2 x 2 arrays, each holding the stored values -1, 0,
/// 1 and 2, with `.zattrs` as given.
fn zarr() -> MemoryObjects {
    let array = |dtype: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":[2,2],"chunks":[2,2],"dtype":"{dtype}","compressor":null,"fill_value":null,"order":"C","filters":null}}"#
        )
        .into_bytes()
    };
    let shorts: Vec<u8> = [-1_i16, 0, 1, 2]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let bytes: Vec<u8> = [-1_i8, 0, 1, 2]
        .iter()
        .map(|&v| v.to_le_bytes()[0])
        .collect();
    let dims = r#""_ARRAY_DIMENSIONS":["y","x"]"#;
    let arrays: [(&str, &str, &[u8], String); 6] = [
        (
            "us",
            "<i2",
            &shorts,
            format!(r#"{{{dims},"_Unsigned":"true"}}"#),
        ),
        ("s", "<i2", &shorts, format!("{{{dims}}}")),
        (
            "sf",
            "<i2",
            &shorts,
            format!(r#"{{{dims},"_Unsigned":"false"}}"#),
        ),
        (
            "ub",
            "|i1",
            &bytes,
            format!(r#"{{{dims},"_Unsigned":"True"}}"#),
        ),
        // A byte with the range GDAL writes: Zarr keeps it signed (#2590).
        (
            "b",
            "|i1",
            &bytes,
            format!(r#"{{{dims},"valid_range":[0,255]}}"#),
        ),
        (
            "bm",
            "|i1",
            &bytes,
            format!(r#"{{{dims},"valid_min":0,"valid_max":255}}"#),
        ),
    ];
    let mut objects = vec![(".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec())];
    for (name, dtype, chunk, attrs) in arrays {
        objects.push((format!("{name}/.zarray"), array(dtype)));
        objects.push((format!("{name}/.zattrs"), attrs.into_bytes()));
        objects.push((format!("{name}/0.0"), chunk.to_vec()));
    }
    MemoryObjects::from_iter(objects)
}

/// `zarr()` zipped, as the conformance suite's `zarr/reads_as_v2/` cases
/// open it (`tools/build_zarr_reads_as_fixture.py`, #2632).
const ZIPPED: &[u8] =
    include_bytes!("../../fieldglass-zarr/tests/fixtures/zips/reads_as_v2.zarr.zip");

#[test]
fn a_zarr_array_reads_as_unsigned_under_unsigned_only() {
    for (store, session) in [
        ("memory", Session::open_store(zarr()).expect("opens")),
        ("zipped", Session::open(ZIPPED.to_vec()).expect("opens")),
    ] {
        let listed = types(&session);
        // The stored -1 reads as a value of the type the listing names. `b`'s
        // `valid_range` and `bm`'s `valid_max` of 255 are no byte, so they
        // are not used (#2570), and `bm`'s `valid_min` of 0 masks the -1.
        let want: [(&str, &str, &str, &[f64]); 6] = [
            ("us", "short", "ushort", &[65535.0, 0.0, 1.0, 2.0]),
            ("s", "short", "short", &[-1.0, 0.0, 1.0, 2.0]),
            ("sf", "short", "short", &[-1.0, 0.0, 1.0, 2.0]),
            ("ub", "byte", "ubyte", &[255.0, 0.0, 1.0, 2.0]),
            ("b", "byte", "byte", &[-1.0, 0.0, 1.0, 2.0]),
            ("bm", "byte", "byte", &[0.0, 1.0, 2.0]),
        ];
        assert_eq!(listed.len(), want.len(), "{store}: {listed:?}");
        for (name, dtype, reads_as, read) in want {
            assert_eq!(of(&listed, name), pair(dtype, reads_as), "{store}: {name}");
            assert_eq!(values(&session, name), read, "{store}: {name}");
        }
    }
}

#[test]
fn the_zipped_zarr_store_reports_each_byte_bound_past_a_byte() {
    // `b`'s `valid_range` and `bm`'s `valid_max` of 255 are no byte, so the
    // rule leaves them out (#2570) and says so, through the host's path.
    let session = Session::open(ZIPPED.to_vec()).expect("opens");
    let found: Vec<[String; 4]> = session
        .findings()
        .iter()
        .map(|f| {
            let wire = serde_json::to_value(f).expect("serializes");
            let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
            [
                text(&wire["rule"]),
                text(&wire["action"]),
                text(&wire["location"]["variable"]),
                text(&wire["object"]),
            ]
        })
        .collect();
    let past = |variable: &str, attribute: &str| {
        [
            "cf.attribute.value-of-type".to_string(),
            "ignored".to_string(),
            variable.to_string(),
            format!("attribute \"{attribute}\""),
        ]
    };
    assert_eq!(found, [past("b", "valid_range"), past("bm", "valid_max")]);
}

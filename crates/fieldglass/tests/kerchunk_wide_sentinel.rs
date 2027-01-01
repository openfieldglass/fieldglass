//! A kerchunk reference to a NetCDF-4 file of 64-bit integers masks what
//! the file masks (#2772).
//!
//! `wide_sentinel.nc` holds `int64` `[i64::MIN, i64::MAX, i64::MAX - 1, 0]`
//! and `uint64` `[0, u64::MAX, u64::MAX - 1, 1]`, whose sentinels sit one
//! `f64` from a neighbor: `i64::MAX` and `i64::MAX - 1` both widen to 2^63.
//! The netCDF decode compares each stored integer with the sentinel's
//! (#2496, #2719). kerchunk 0.2.10 writes the `missing_value` as a JSON
//! integer or the text it is, and the `_FillValue` as the array's
//! `fill_value`, and the Zarr store now compares those as integers too, so
//! the reference masks only the sentinel's own cell, as the file does and
//! as netCDF4-python 1.7.4 does. Before, the reference masked the neighbor
//! as well.
//!
//! The file and its reference are built by
//! `tools/build_wide_sentinel_fixtures.py`, with provenance in
//! `tests/fixtures/NOTICE.md`, and embedded with `include_bytes!`, so the
//! `wasm32-wasip1` run reads no file.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A region of one axis is one range.
#![allow(clippy::single_range_in_vec_init)]
// The stored integers, widened as a read widens them.
#![allow(clippy::cast_precision_loss)]

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::array::ArraySource;
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

const NAME: &str = "wide_sentinel.nc";
const FILE: &[u8] = include_bytes!("fixtures/kerchunk_netcdf/wide_sentinel.nc");
const REFS: &str = include_str!("fixtures/kerchunk_netcdf/wide_sentinel.nc.kerchunk.json");

fn objects() -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(REFS).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(NAME, FILE.to_vec());
    objects
}

const I64: [i64; 4] = [i64::MIN, i64::MAX, i64::MAX - 1, 0];
const U64: [u64; 4] = [0, u64::MAX, u64::MAX - 1, 1];

fn ints(masked: usize) -> Vec<Option<f64>> {
    I64.iter()
        .enumerate()
        .map(|(at, &v)| (at != masked).then_some(v as f64))
        .collect()
}

fn uints(masked: usize) -> Vec<Option<f64>> {
    U64.iter()
        .enumerate()
        .map(|(at, &v)| (at != masked).then_some(v as f64))
        .collect()
}

#[test]
fn a_reference_masks_a_64_bit_sentinel_as_the_file_does() {
    let direct =
        NetcdfArrays::open(NetcdfReader::from_bytes(FILE.to_vec()).expect("opens")).expect("lists");
    let objects = objects();
    let reference = ZarrStore::open(&objects).expect("the reference opens");
    // What netCDF4-python 1.7.4 masks, but for `i64_text`, whose text
    // `missing_value` it does not use and Fieldglass reads as its numbers
    // (#2719).
    let expected = [
        ("i64_number", ints(1)),
        ("i64_text", ints(1)),
        ("u64_number", uints(1)),
        ("i64_fill", ints(2)),
    ];
    for (name, expected) in expected {
        let file = direct.read_region_physical(name, &[0..4]).expect("reads");
        let through = reference
            .read_region_physical(name, &[0..4])
            .expect("reads");
        assert_eq!(file, expected, "{name}: the file");
        assert_eq!(through, expected, "{name}: the reference");
    }
    // The `_FillValue` reaches the reference as the `fill_value`, presented.
    assert!(reference.presents_attribute("i64_fill", "_FillValue"));
}

#[test]
fn a_session_over_the_reference_says_what_one_over_the_file_says() {
    // The text `missing_value` of `i64_text` is a repair, and its second
    // number, past the type, is shown as stated, through either.
    let said = |session: Session| -> Vec<(String, Option<String>, String)> {
        session
            .findings()
            .into_iter()
            .map(|f| {
                (
                    f.rule().to_string(),
                    f.found().map(str::to_string),
                    f.message().to_string(),
                )
            })
            .collect()
    };
    let file = said(Session::open(FILE.to_vec()).expect("the file opens"));
    let reference = said(Session::open_store(objects()).expect("the reference opens"));
    assert_eq!(file, reference);
    assert_eq!(file.len(), 2, "{file:?}");
    assert_eq!(file[1].1.as_deref(), Some("9223372036854775808"));
}

/// `wide_sentinel_v3.zarr.zip`, whose `x` is an `int64` coordinate of the
/// same cells as `i64_number`, `missing_value` `i64::MAX`, and whose
/// unwritten chunk holds its `fill_value`, `i64::MAX - 1`; `field` is on
/// `(x, y)`.
const V3: &[u8] =
    include_bytes!("../../fieldglass-zarr/tests/fixtures/zips/wide_sentinel_v3.zarr.zip");

#[test]
fn an_axis_of_64_bit_coordinates_masks_only_the_sentinel() {
    let store = ZarrStore::open(fieldglass_zarr::ZipObjects::new(V3.to_vec()).expect("a zip"))
        .expect("opens");
    let axis = fieldglass::axis_values(&store, "field", 0).expect("reads");
    assert_eq!(axis.dimension, "x");
    assert_eq!(axis.coordinates, None, "one is missing");
    let gaps = axis.coordinates_with_gaps.expect("some are missing");
    // `i64::MIN`, a gap, `i64::MAX - 1`, 0, and four unwritten cells of
    // the fill, `i64::MAX - 1`, which is data.
    assert_eq!(gaps.mask, [1, 0, 1, 1, 1, 1, 1, 1]);
    let big = (i64::MAX - 1) as f64;
    assert_eq!(
        gaps.values,
        [i64::MIN as f64, 0.0, big, 0.0, big, big, big, big]
    );
}

#[test]
fn a_64_bit_latitude_one_f64_from_its_missing_value_is_no_fill() {
    // `lat` is an `int64` of 10, `i64::MAX - 1` and `i64::MAX`, with a
    // `missing_value` of `i64::MAX`: only the last is a fill. Before #2772
    // placement compared in `f64` and took the second for one too.
    let ints = |v: &[i64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let doubles = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let zarray = |shape: &str, dtype: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": {shape}, "chunks": {shape}, "dtype": "{dtype}",
                "compressor": null, "fill_value": null, "filters": null, "order": "C"}}"#
        )
        .into_bytes()
    };
    let objects = fieldglass_core::MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        ("lat/.zarray".to_owned(), zarray("[3]", "<i8")),
        (
            "lat/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["lat"], "units": "degrees_north",
                "missing_value": 9223372036854775807}"#
                .to_vec(),
        ),
        ("lat/0".to_owned(), ints(&[10, i64::MAX - 1, i64::MAX])),
        ("lon/.zarray".to_owned(), zarray("[4]", "<f8")),
        (
            "lon/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["lon"], "units": "degrees_east"}"#.to_vec(),
        ),
        ("lon/0".to_owned(), doubles(&[0.0, 90.0, 180.0, 270.0])),
        ("t/.zarray".to_owned(), zarray("[3, 4]", "<f8")),
        (
            "t/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["lat", "lon"]}"#.to_vec(),
        ),
        ("t/0.0".to_owned(), doubles(&[0.0; 12])),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let message = fieldglass_core::cf::slice_placement(&store, "t", 0, 1)
        .expect_err("refused")
        .to_string();
    assert!(message.contains("a fill value at index 2"), "{message}");
}

#[test]
fn a_variable_held_at_a_64_bit_time_one_f64_from_its_sentinel_is_held_there() {
    // `u` is held at `tu`, one `int64` time of `i64::MAX - 1` whose
    // `missing_value` is `i64::MAX`, and `v` at `tv`, a time of 0. Before
    // #2772 `tu` read as missing, so `u` was held at no time and the two
    // were not told apart.
    let long = |v: i64| v.to_le_bytes().to_vec();
    let zarray = |shape: &str, dtype: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": {shape}, "chunks": {shape}, "dtype": "{dtype}",
                "compressor": null, "fill_value": null, "filters": null, "order": "C"}}"#
        )
        .into_bytes()
    };
    let time = |missing: &str| {
        format!(
            r#"{{"_ARRAY_DIMENSIONS": ["{missing}"], "units": "seconds since 1970-01-01",
                "standard_name": "time", "missing_value": 9223372036854775807}}"#
        )
        .into_bytes()
    };
    let field = |dim: &str| format!(r#"{{"_ARRAY_DIMENSIONS": ["{dim}", "y", "x"]}}"#).into_bytes();
    let objects = fieldglass_core::MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        ("tu/.zarray".to_owned(), zarray("[1]", "<i8")),
        ("tu/.zattrs".to_owned(), time("tu")),
        ("tu/0".to_owned(), long(i64::MAX - 1)),
        ("tv/.zarray".to_owned(), zarray("[1]", "<i8")),
        ("tv/.zattrs".to_owned(), time("tv")),
        ("tv/0".to_owned(), long(0)),
        ("u/.zarray".to_owned(), zarray("[1, 2, 2]", "<f8")),
        ("u/.zattrs".to_owned(), field("tu")),
        ("u/0.0.0".to_owned(), vec![0; 32]),
        ("v/.zarray".to_owned(), zarray("[1, 2, 2]", "<f8")),
        ("v/.zattrs".to_owned(), field("tv")),
        ("v/0.0.0".to_owned(), vec![0; 32]),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let names: Vec<_> = fieldglass::variables_of(&store)
        .into_iter()
        .map(|v| v.name)
        .collect();
    let at = |name: &str| u32::try_from(names.iter().position(|n| n == name).expect(name)).unwrap();
    let mismatch = fieldglass::vector_mismatch_of(&store, at("u"), at("v")).expect("reads");
    // The label is the value as an `f64`, which 2^63 is.
    assert_eq!(
        mismatch.time,
        Some([
            "9223372036854776000 seconds since 1970-01-01".to_string(),
            "0 seconds since 1970-01-01".to_string()
        ])
    );
}

#[test]
fn a_2d_64_bit_latitude_one_f64_from_its_missing_value_is_a_position() {
    // A curvilinear `lat(y, x)`, `int64`, `scale_factor` 1e-18 and
    // `missing_value` `i64::MAX`, storing `i64::MAX - 1`, `i64::MAX`, 0 and
    // 10^18. Only the second is missing. Before, the placement of a 2-D
    // coordinate applied the rule again after masking, and its `f64`
    // compare masked the first as well.
    let ints = |v: &[i64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let doubles = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let zarray = |dtype: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": [2, 2], "chunks": [2, 2], "dtype": "{dtype}",
                "compressor": null, "fill_value": null, "filters": null, "order": "C"}}"#
        )
        .into_bytes()
    };
    let objects = fieldglass_core::MemoryObjects::from_iter([
        (".zgroup".to_owned(), br#"{"zarr_format": 2}"#.to_vec()),
        ("lat/.zarray".to_owned(), zarray("<i8")),
        (
            "lat/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["y", "x"], "units": "degrees_north",
                "scale_factor": 1e-18, "missing_value": 9223372036854775807}"#
                .to_vec(),
        ),
        (
            "lat/0.0".to_owned(),
            ints(&[i64::MAX - 1, i64::MAX, 0, 1_000_000_000_000_000_000]),
        ),
        ("lon/.zarray".to_owned(), zarray("<f8")),
        (
            "lon/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["y", "x"], "units": "degrees_east"}"#.to_vec(),
        ),
        ("lon/0.0".to_owned(), doubles(&[0.0, 1.0, 0.0, 1.0])),
        ("t/.zarray".to_owned(), zarray("<f8")),
        (
            "t/.zattrs".to_owned(),
            br#"{"_ARRAY_DIMENSIONS": ["y", "x"], "coordinates": "lat lon"}"#.to_vec(),
        ),
        ("t/0.0".to_owned(), doubles(&[0.0; 4])),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let physical = store
        .read_region_physical("lat", &[0..2, 0..2])
        .expect("reads");
    assert_eq!(physical[1], None);
    let plane = fieldglass_core::cf::coordinate_plane(&store, "lat").expect("placed");
    assert_eq!(plane.len(), 4);
    assert!(
        (plane[0] - (i64::MAX - 1) as f64 * 1e-18).abs() < 1e-12,
        "{plane:?}"
    );
    assert!(plane[1].is_nan(), "{plane:?}");
    assert_eq!(&plane[2..], [0.0, 1.0]);
}

#[test]
fn a_64_bit_fill_value_of_zero_through_a_byte_range_is_said_once() {
    // A reference to a file's `int64` chunk as a byte range, `fill_value` 0
    // and no `_FillValue`, as kerchunk writes an HDF5 dataset with no fill
    // (#2777, #2785). The fill is presented as the `_FillValue` and masks
    // the stored 0 only, compared as an integer (#2772); the reference is
    // said once, under `zarr.reference.fill-value`, and the 64-bit
    // `zarr.attributes.fill-value` compare has nothing to say.
    let refs = r#"{"version": 1, "refs": {
        ".zgroup": "{\"zarr_format\": 2}",
        "v/.zarray": "{\"zarr_format\": 2, \"shape\": [4], \"chunks\": [4], \"dtype\": \"<i8\", \"compressor\": null, \"fill_value\": 0, \"filters\": null, \"order\": \"C\"}",
        "v/.zattrs": "{\"_ARRAY_DIMENSIONS\": [\"x\"]}",
        "v/0": ["data.bin", 8, 32]
    }}"#;
    let mut file = vec![0xAA; 8];
    for v in [0, 1, i64::MAX, i64::MAX - 1] {
        file.extend_from_slice(&i64::to_le_bytes(v));
    }
    let mut objects = KerchunkObjects::new(KerchunkRefs::parse(refs).expect("parses"));
    objects.insert("data.bin", file);
    let store = ZarrStore::open(&objects).expect("the reference opens");
    assert_eq!(
        store.read_region_physical("v", &[0..4]).expect("reads"),
        [
            None,
            Some(1.0),
            Some(i64::MAX as f64),
            Some((i64::MAX - 1) as f64)
        ]
    );
    let findings: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id().contains("fill-value"))
        .map(|f| (f.rule().id().to_string(), f.message().to_string()))
        .collect();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].0, "zarr.reference.fill-value");
    assert!(
        findings[0].1.starts_with(
            "the fill_value 0 in \"v/.zarray\" of the int64 \"v\" is read as the array's \
             _FillValue, as xarray reads it"
        ),
        "{}",
        findings[0].1
    );
}

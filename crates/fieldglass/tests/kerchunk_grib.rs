//! kerchunk references whose chunks are GRIB messages read through `Session`
//! (#2065).
//!
//! Each reference is kerchunk's own `scan_grib` output over a committed GRIB
//! fixture (`tools/build_kerchunk_grib_fixtures.py`, provenance in
//! `tests/fixtures/NOTICE.md`), opened the way a host opens one: the document
//! as a `KerchunkObjects`, given the GRIB file under the URL its template
//! names, handed to `Session::open_store`. Every array decoded through
//! kerchunk's `grib` codec is checked twice: against `Session::open` over the
//! GRIB itself, exactly, and against what kerchunk's own codec (eccodes
//! underneath) decoded from the same reference, which the builder recorded.
//!
//! The inputs are embedded with `include_bytes!`, so the `wasm32-wasip1` run
//! reads no file.
//!
//! Each case runs in a build with its edition's reader, and a build without
//! one checks the refusal instead, so a GRIB2-only build
//! (`--no-default-features --features zarr,grib2`) runs the decoder too.
//! Without `fetchplan`, which has `KerchunkObjects`, the reference is
//! resolved into the objects it names here.
#![cfg(all(feature = "zarr", any(feature = "grib1", feature = "grib2")))]

use fieldglass::Selection;
use fieldglass::{DecodeOptions, Dtype, Error, LeftOutCause, Session};
use fieldglass_core::ObjectSource;
use serde_json::Value;

/// One fixture: the GRIB file, kerchunk's reference over it, and the values
/// kerchunk decoded from that reference.
struct Case {
    name: &'static str,
    grib: &'static [u8],
    refs: &'static str,
    oracle: &'static str,
}

macro_rules! case {
    ($crate_dir:literal, $name:literal) => {
        Case {
            name: $name,
            grib: include_bytes!(concat!("../../", $crate_dir, "/tests/fixtures/", $name)),
            refs: include_str!(concat!("fixtures/kerchunk_grib/", $name, ".kerchunk.json")),
            oracle: include_str!(concat!(
                "fixtures/kerchunk_grib/",
                $name,
                ".kerchunk.values.json"
            )),
        }
    };
}

const REGULAR: Case = case!("fieldglass-grib2", "regular_latlon_surface.grib2");
#[cfg(feature = "grib2")]
const BITMAP: Case = case!("fieldglass-grib2", "spd2_bitmap_leading_masked.grib2");
#[cfg(feature = "grib2")]
const LAMBERT: Case = case!("fieldglass-grib2", "alternate_row_lambert.grib2");
#[cfg(feature = "grib2")]
const J_CONSECUTIVE: Case = case!("fieldglass-grib2", "j_consecutive_latlon.grib2");
const GRIB1: Case = case!("fieldglass-grib1", "ecmwf_lfpw_msg0.grib1");

fn f64_options() -> DecodeOptions {
    DecodeOptions::new(Dtype::F64)
}

/// The reference document as JSON, to edit.
fn document(case: &Case) -> Value {
    serde_json::from_str(case.refs).expect("the committed reference is JSON")
}

/// The objects of `doc`, with `object` under the template's URL, as a host
/// hands them over.
#[cfg(feature = "fetchplan")]
fn objects(doc: &Value, object: &[u8]) -> impl ObjectSource + 'static {
    use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
    let refs = KerchunkRefs::parse(&doc.to_string()).expect("the reference parses");
    let mut objects = KerchunkObjects::new(refs);
    let url = doc["templates"]["u"].as_str().expect("a template `u`");
    objects.insert(url, object.to_vec());
    objects
}

/// The objects of `doc`, with `object` under the template's URL, for a build
/// without `KerchunkObjects`: each reference into `object` resolved to its
/// bytes, and each inline object as it is, or decoded from `base64:`.
#[cfg(not(feature = "fetchplan"))]
fn objects(doc: &Value, object: &[u8]) -> impl ObjectSource + 'static {
    let url = doc["templates"]["u"].as_str().expect("a template `u`");
    let refs = doc["refs"].as_object().expect("refs");
    fieldglass_core::MemoryObjects::from_iter(refs.iter().map(|(key, value)| {
        let bytes = match value {
            Value::String(inline) => match inline.strip_prefix("base64:") {
                Some(encoded) => base64(encoded),
                None => inline.as_bytes().to_vec(),
            },
            Value::Array(range) => {
                assert_eq!(range[0].as_str(), Some("{{u}}"), "{key}: {url}");
                let at = |k: usize| range[k].as_u64().expect("a range") as usize;
                let (offset, length) = (at(1), at(2));
                object
                    .get(offset..offset + length)
                    .expect("the range is inside the object")
                    .to_vec()
            }
            other => panic!("{key}: {other}"),
        };
        (key.clone(), bytes)
    }))
}

/// Standard padded base64, as kerchunk writes an inline chunk.
#[cfg(not(feature = "fetchplan"))]
fn base64(encoded: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    for quad in encoded.as_bytes().chunks(4) {
        let mut bits = 0u32;
        let mut count = 0;
        for &c in quad.iter().filter(|&&c| c != b'=') {
            let sextet = ALPHABET.iter().position(|&a| a == c).expect("base64") as u32;
            bits = bits << 6 | sextet;
            count += 1;
        }
        bits <<= 6 * (4 - count);
        out.extend_from_slice(&bits.to_be_bytes()[1..count]);
    }
    out
}

/// Open `doc` as a host would, with `object` under the template's URL.
fn open_with(doc: &Value, object: &[u8]) -> Result<Session, Error> {
    Session::open_store(objects(doc, object))
}

fn open(case: &Case) -> Session {
    open_with(&document(case), case.grib).unwrap_or_else(|e| panic!("{}: {e}", case.name))
}

/// Every value of variable `name`, `None` where the field marks it absent.
fn read(session: &Session, name: &str) -> Result<Vec<Option<f64>>, Error> {
    let info = session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("no variable {name}"));
    let field = session.decode_slice(info.index, 0, 1, &Selection::new(), &f64_options())?;
    Ok(field
        .values
        .to_f64()
        .iter()
        .zip(&field.mask)
        .map(|(&v, &present)| (present == 1).then_some(v))
        .collect())
}

/// One array kerchunk decoded through its `grib` codec.
struct Decoded {
    name: String,
    /// How many values it holds.
    count: usize,
    /// How many of them were NaN, the codec's missing.
    missing: usize,
    /// `values` is every `step`-th one.
    step: usize,
    values: Vec<Option<f64>>,
}

/// The arrays kerchunk decoded through its `grib` codec.
fn oracle(case: &Case) -> Vec<Decoded> {
    let doc: Value = serde_json::from_str(case.oracle).expect("the oracle is JSON");
    doc["arrays"]
        .as_object()
        .expect("arrays")
        .iter()
        .map(|(name, array)| {
            let n = |key: &str| array[key].as_u64().expect(key) as usize;
            let values = array["values"]
                .as_array()
                .expect("values")
                .iter()
                .map(Value::as_f64)
                .collect();
            Decoded {
                name: name.clone(),
                count: n("count"),
                missing: n("missing"),
                step: n("step"),
                values,
            }
        })
        .collect()
}

/// `a` and `b` agree to a few float32 ulps of the larger, both absent alike.
fn assert_close(what: &str, a: &[Option<f64>], b: &[Option<f64>], tolerance: f64) {
    assert_eq!(a.len(), b.len(), "{what}: lengths");
    for (k, (x, y)) in a.iter().zip(b).enumerate() {
        match (x, y) {
            (None, None) => {}
            (Some(x), Some(y)) => assert!(
                (x - y).abs() <= tolerance * x.abs().max(y.abs()).max(1.0),
                "{what}[{k}]: {x} != {y}"
            ),
            _ => panic!("{what}[{k}]: {x:?} != {y:?}"),
        }
    }
}

/// The field `Session::open` decodes from the GRIB itself.
fn direct(case: &Case) -> Vec<Option<f64>> {
    let session = Session::open(case.grib.to_vec()).expect("the GRIB opens");
    let field = session.decode(0, &f64_options()).expect("the GRIB decodes");
    field
        .values
        .to_f64()
        .iter()
        .zip(&field.mask)
        .map(|(&v, &present)| (present == 1).then_some(v))
        .collect()
}

/// The value array of a case: the one array whose codec `var` is not a
/// coordinate.
fn value_array(case: &Case) -> String {
    oracle(case)
        .into_iter()
        .map(|decoded| decoded.name)
        .find(|name| name != "latitude" && name != "longitude")
        .expect("a value array")
}

/// Through the reference, the field is what `Session::open` decodes from the
/// message, value for value, and what kerchunk's codec decoded from the same
/// reference, missing points included: each case this build has the reader
/// for.
#[test]
fn a_reference_reads_as_the_message_and_as_kerchunk() {
    let cases = [
        #[cfg(feature = "grib2")]
        &REGULAR,
        #[cfg(feature = "grib2")]
        &BITMAP,
        #[cfg(feature = "grib1")]
        &GRIB1,
    ];
    for case in cases {
        let session = open(case);
        let name = value_array(case);
        let through = read(&session, &name).unwrap_or_else(|e| panic!("{}: {e}", case.name));
        assert_eq!(
            through,
            direct(case),
            "{}: the reference against the message",
            case.name
        );
        for Decoded {
            name: array,
            count,
            missing,
            step,
            values,
        } in oracle(case)
        {
            if array != name {
                continue;
            }
            assert_eq!(through.len(), count, "{}: count", case.name);
            assert_eq!(
                through.iter().filter(|v| v.is_none()).count(),
                missing,
                "{}: missing",
                case.name
            );
            let sampled: Vec<Option<f64>> = through.iter().step_by(step).copied().collect();
            assert_close(case.name, &sampled, &values, 1e-9);
        }
    }
}

/// The masked points are absent, not a number: the bitmap case has some.
#[cfg(feature = "grib2")]
#[test]
fn a_bitmap_masks_points() {
    let through = read(&open(&BITMAP), "t").expect("reads");
    assert!(through.iter().any(Option::is_none));
    assert!(through.iter().any(Option::is_some));
}

/// A Lambert grid's 2-D coordinates are references into the same message,
/// decoded with `var` `latitude` and `longitude`, and they agree with what
/// eccodes placed through kerchunk.
#[cfg(feature = "grib2")]
#[test]
fn a_projected_grid_reads_its_coordinates_from_the_message() {
    let session = open(&LAMBERT);
    for Decoded {
        name: array,
        count,
        missing,
        step,
        values,
    } in oracle(&LAMBERT)
    {
        if array != "latitude" && array != "longitude" {
            continue;
        }
        let through = read(&session, &array).expect("the coordinate reads");
        assert_eq!((through.len(), missing), (count, 0), "{array}");
        let sampled: Vec<Option<f64>> = through.iter().step_by(step).copied().collect();
        assert_close(&array, &sampled, &values, 1e-6);
    }
}

/// A message that scans alternate rows in opposite directions (§3 Flag
/// Table 3.4 bit 4) reads with every row in one direction, as its
/// coordinates are. eccodes' `values` keep the stored order, so kerchunk's
/// array has every second row reversed while its `latitude` and `longitude`
/// arrays do not: the divergence `fieldglass-grib2`'s
/// `tests/fixtures/NOTICE.md` records for this fixture, pinned here through
/// the reference.
#[cfg(feature = "grib2")]
#[test]
fn alternate_rows_read_in_the_order_of_their_coordinates() {
    let through = read(&open(&LAMBERT), "t").expect("reads");
    assert_eq!(through, direct(&LAMBERT));
    let Decoded {
        count,
        step,
        values: kerchunk,
        ..
    } = oracle(&LAMBERT)
        .into_iter()
        .find(|decoded| decoded.name == "t")
        .expect("t");
    assert_eq!((count, step), (30, 1));
    let ni = 6;
    for (j, (ours, theirs)) in through.chunks(ni).zip(kerchunk.chunks(ni)).enumerate() {
        let mut stored = ours.to_vec();
        if j % 2 == 1 {
            stored.reverse();
        }
        assert_eq!(stored, theirs, "row {j}");
    }
    assert_ne!(through, kerchunk, "the fixture must tell the orders apart");
}

/// A message that stores columns (§3 Flag Table 3.4 bit 3) reads back into
/// the `(Nj, Ni)` rows its array declares. kerchunk reshapes eccodes'
/// `values`, which are in the stored, column-major order, so its array holds
/// the columns in rows; that divergence is pinned here, point for point.
#[cfg(feature = "grib2")]
#[test]
fn a_column_major_message_reads_into_the_declared_rows() {
    let through = read(&open(&J_CONSECUTIVE), "t").expect("reads");
    assert_eq!(through, direct(&J_CONSECUTIVE));
    let Decoded {
        count,
        step,
        values: kerchunk,
        ..
    } = oracle(&J_CONSECUTIVE).remove(0);
    assert_eq!((count, step), (40, 1));
    let (ni, nj) = (8, 5);
    for j in 0..nj {
        for i in 0..ni {
            assert_eq!(through[j * ni + i], kerchunk[i * nj + j], "({i}, {j})");
        }
    }
    assert_ne!(through, kerchunk, "the fixture must tell the orders apart");
}

/// A [`fieldglass_zarr::GribDecode`] that reads a message's numbers in the
/// order eccodes gives them: here, the arrays kerchunk recorded through
/// eccodes for the case, its `values` for the field and its `latitudes` and
/// `longitudes` for the coordinates. It orders them with
/// `GribDecoded::from_scan_order` and `coordinates_from_scan_order`, as the
/// trait asks.
#[cfg(feature = "grib2")]
#[derive(Debug)]
struct StoredOrder {
    values: Vec<Option<f64>>,
    latitudes: Option<Vec<Option<f64>>>,
    longitudes: Option<Vec<Option<f64>>>,
}

#[cfg(feature = "grib2")]
impl fieldglass_zarr::GribDecode for StoredOrder {
    fn decode(
        &self,
        request: fieldglass_zarr::GribRequest<'_>,
    ) -> Result<fieldglass_zarr::GribDecoded, fieldglass_core::FieldglassError> {
        use fieldglass_zarr::{GribDecoded, GribOutput};
        let reader = fieldglass_grib2::Grib2Reader::from_message_at(request.message().to_vec(), 0)?;
        let mode = reader
            .message(0)
            .and_then(|message| message.gds().scanning_mode())
            .expect("the grid states a scanning mode");
        let (rows, columns) = request.shape();
        let coordinates = |stored: &Option<Vec<Option<f64>>>| {
            let stored = stored.clone().expect("the case records the coordinate");
            GribDecoded::coordinates_from_scan_order(stored, rows, columns, mode)
        };
        match request.output() {
            GribOutput::Values => {
                GribDecoded::from_scan_order(self.values.clone(), rows, columns, mode)
            }
            GribOutput::Latitudes => coordinates(&self.latitudes),
            GribOutput::Longitudes => coordinates(&self.longitudes),
            other => panic!("{other:?}"),
        }
    }
}

/// A decoder that has eccodes' order, given the scanning mode to
/// `GribDecoded::from_scan_order` and `coordinates_from_scan_order`, reads
/// what `KerchunkGrib` reads: on the alternate-row message, values and
/// coordinates, whose eccodes orders differ from each other, and on the
/// column-major one, whose stored order is not the order
/// `GribDecode::decode` returns.
#[cfg(feature = "grib2")]
#[test]
fn a_stored_order_decoder_reads_what_the_umbrella_reads() {
    use fieldglass_zarr::ArraySource as _;
    for (case, (rows, columns)) in [(&LAMBERT, (5, 6)), (&J_CONSECUTIVE, (5, 8))] {
        let recorded = oracle(case);
        let array = |name: &str| {
            recorded
                .iter()
                .find(|decoded| decoded.name == name)
                .map(|decoded| {
                    assert_eq!(
                        (decoded.count, decoded.step),
                        (rows * columns, 1),
                        "{}: {name}",
                        case.name
                    );
                    decoded.values.clone()
                })
        };
        let name = value_array(case);
        let stored = array(&name).expect("the value array");
        let decoder = StoredOrder {
            values: stored.clone(),
            latitudes: array("latitude"),
            longitudes: array("longitude"),
        };
        let has_coordinates = decoder.latitudes.is_some();
        let store = fieldglass_zarr::ZarrStore::open(objects(&document(case), case.grib))
            .expect("the store opens")
            .with_grib_decoder(std::sync::Arc::new(decoder));
        let session = open(case);
        let region = [0..rows as u64, 0..columns as u64];
        let ordered = store
            .read_region(&name, &region)
            .unwrap_or_else(|e| panic!("{}: {e}", case.name));
        assert_eq!(
            ordered,
            read(&session, &name).expect("reads"),
            "{}",
            case.name
        );
        assert_ne!(ordered, stored, "{}: the stored order differs", case.name);
        if has_coordinates {
            for coordinate in ["latitude", "longitude"] {
                let ordered = store
                    .read_region(coordinate, &region)
                    .unwrap_or_else(|e| panic!("{}: {coordinate}: {e}", case.name));
                let umbrella = read(&session, coordinate).expect("reads");
                assert_close(coordinate, &ordered, &umbrella, 1e-6);
            }
        }
    }
}

/// A build without a GRIB edition's reader refuses a chunk of that edition,
/// naming it, rather than listing nothing or reading the bytes as numbers.
#[test]
fn a_chunk_of_an_edition_this_build_cannot_read_is_refused_by_name() {
    for (case, compiled) in [
        (&GRIB1, cfg!(feature = "grib1")),
        (&REGULAR, cfg!(feature = "grib2")),
    ] {
        if compiled {
            continue;
        }
        let edition = if case.name.ends_with("grib1") {
            "GRIB1"
        } else {
            "GRIB2"
        };
        let (said, _) = refusal(&document(case), case.grib, &value_array(case));
        assert!(
            said.contains(&format!(
                "is a {edition} message, and this build of fieldglass has no reader for that \
                 edition"
            )),
            "{}: {said}",
            case.name
        );
    }
}

/// The two grids whose rows scan east to west (Flag Table 3.4 bit 1), as
/// `fieldglass-grib2`'s `tests/fixtures/NOTICE.md` records them: copies of
/// `regular_latlon_surface.grib2` and `rotated_latlon_surface.grib2` with the
/// bit set and the longitudes swapped, the values left as they were.
#[cfg(feature = "grib2")]
const EAST_TO_WEST: [(&str, &[u8], &[u8]); 2] = [
    (
        "i_negative_latlon.grib2",
        include_bytes!("../../fieldglass-grib2/tests/fixtures/i_negative_latlon.grib2"),
        include_bytes!("../../fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2"),
    ),
    (
        "i_negative_rotated_latlon.grib2",
        include_bytes!("../../fieldglass-grib2/tests/fixtures/i_negative_rotated_latlon.grib2"),
        include_bytes!("../../fieldglass-grib2/tests/fixtures/rotated_latlon_surface.grib2"),
    ),
];

/// A store of the arrays kerchunk's `scan_grib` writes for a projected grid,
/// `t`, `latitude` and `longitude`, each one chunk of `rows` by `columns`
/// that is `message`.
#[cfg(feature = "grib2")]
fn one_message_store(message: &[u8], rows: usize, columns: usize) -> Session {
    let array = |var: &str| {
        format!(
            r#"{{"zarr_format": 2, "shape": [{rows}, {columns}], "chunks": [{rows}, {columns}],
                "dtype": "<f8", "fill_value": null, "order": "C", "compressor": null,
                "filters": [{{"id": "grib", "var": "{var}", "dtype": "float64"}}]}}"#
        )
        .into_bytes()
    };
    let mut objects = vec![(".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec())];
    for var in ["t", "latitude", "longitude"] {
        objects.push((format!("{var}/.zarray"), array(var)));
        objects.push((format!("{var}/0.0"), message.to_vec()));
    }
    Session::open_store(fieldglass_core::MemoryObjects::from_iter(objects))
        .expect("the store opens")
}

/// A grid whose rows scan east to west reads its values as the message
/// stores them, the order the contract states: the direction bits are not
/// undone, so they are the source grid's values in the same places.
#[cfg(feature = "grib2")]
#[test]
fn an_east_to_west_grid_reads_its_values_as_stored() {
    for (name, message, source) in EAST_TO_WEST {
        let session = one_message_store(message, 31, 16);
        let through = read(&session, "t").unwrap_or_else(|e| panic!("{name}: {e}"));
        let direct = |bytes: &[u8]| {
            let session = Session::open(bytes.to_vec()).expect("the GRIB opens");
            let field = session.decode(0, &f64_options()).expect("decodes");
            field
                .values
                .to_f64()
                .iter()
                .zip(&field.mask)
                .map(|(&v, &present)| (present == 1).then_some(v))
                .collect::<Vec<_>>()
        };
        assert_eq!(through, direct(message), "{name}");
        assert_eq!(
            through,
            direct(source),
            "{name}: the values are the source's"
        );
    }
}

/// Its coordinates are refused, naming why, rather than placed west to
/// east: `GridGeometry` places these families' columns west to east, so
/// every point of a row but the first would be wrong.
#[cfg(feature = "grib2")]
#[test]
fn an_east_to_west_grid_refuses_its_coordinates() {
    for (name, message, _) in EAST_TO_WEST {
        let session = one_message_store(message, 31, 16);
        for coordinate in ["latitude", "longitude"] {
            let err = read(&session, coordinate).expect_err("refused");
            assert!(
                err.message().contains("scans its rows east to west"),
                "{name} {coordinate}: {}",
                err.message()
            );
        }
    }
}

/// Set the `grib` filter of array `name` in `doc` to `filter`, and its
/// `.zarray` keys in `zarray` (merged).
#[cfg(feature = "grib2")]
fn edited(case: &Case, name: &str, edit: impl FnOnce(&mut Value)) -> Value {
    let mut doc = document(case);
    let key = format!("{name}/.zarray");
    let mut zarray: Value =
        serde_json::from_str(doc["refs"][&key].as_str().expect("an inline .zarray")).expect("JSON");
    edit(&mut zarray);
    doc["refs"][&key] = Value::String(zarray.to_string());
    doc
}

/// The refusal a read of `name` gives, as text, and the listing's cause.
fn refusal(doc: &Value, object: &[u8], name: &str) -> (String, Option<LeftOutCause>) {
    let session = open_with(doc, object).expect("the store opens");
    let err = read(&session, name).expect_err("the read is refused");
    let cause = session
        .undecodable()
        .into_iter()
        .find(|left| left.name == name)
        .map(|left| left.cause);
    // The reader's reason, not the one-line summary.
    (err.message(), cause)
}

/// Each codec option kerchunk's codec does not take is refused by name, as
/// kerchunk refuses it, and the array is listed as undecodable with why.
#[cfg(feature = "grib2")]
#[test]
fn an_option_the_codec_does_not_take_is_refused_by_name() {
    let doc = edited(&REGULAR, "t2m", |z| {
        z["filters"][0]["north_up"] = Value::Bool(true);
    });
    let (said, cause) = refusal(&doc, REGULAR.grib, "t2m");
    assert!(said.contains("\"north_up\""), "{said}");
    assert!(
        matches!(cause, Some(LeftOutCause::Unsupported)),
        "{cause:?}"
    );
}

/// The codec's options that are read and whose value a reference can get
/// wrong: each wrong one is refused, saying which.
#[cfg(feature = "grib2")]
#[test]
fn a_bad_option_value_is_refused() {
    /// What is wrong, the edit that makes it so, and what the refusal says.
    type Wrong = (&'static str, fn(&mut Value), &'static str);
    let cases: [Wrong; 6] = [
        // kerchunk's codec requires `var`.
        (
            "no var",
            |z| drop(z["filters"][0].as_object_mut().unwrap().remove("var")),
            "no `var`",
        ),
        // zarr-python views the output as the array's type without casting,
        // so a float32 decode under a float64 array is half a chunk of noise.
        (
            "float32 under <f8",
            |z| z["filters"][0]["dtype"] = "float32".into(),
            "4-byte floats",
        ),
        // Absent, the values default to float32, with the same mismatch.
        (
            "default dtype",
            |z| drop(z["filters"][0].as_object_mut().unwrap().remove("dtype")),
            "4-byte floats",
        ),
        (
            "an integer dtype",
            |z| z["filters"][0]["dtype"] = "int16".into(),
            "only `float32` and `float64`",
        ),
        (
            "not a type",
            |z| z["filters"][0]["dtype"] = "kelvin".into(),
            "\"kelvin\"",
        ),
        // An integer array of the codec's width: the floats would be read as
        // integers' bits.
        (
            "an <i8 array",
            |z| z["dtype"] = "<i8".into(),
            "8-byte signed integer",
        ),
    ];
    for (what, edit, expect) in cases {
        let doc = edited(&REGULAR, "t2m", edit);
        let (said, _) = refusal(&doc, REGULAR.grib, "t2m");
        assert!(said.contains(expect), "{what}: {said}");
    }
}

/// A `float32` array whose codec says `float32` reads kerchunk's cast: the
/// message's values rounded to single precision.
#[cfg(feature = "grib2")]
#[test]
fn a_float32_codec_rounds_as_kerchunk_casts() {
    let doc = edited(&REGULAR, "t2m", |z| {
        z["dtype"] = "<f4".into();
        z["filters"][0]["dtype"] = "float32".into();
    });
    let through = read(&open_with(&doc, REGULAR.grib).expect("opens"), "t2m").expect("reads");
    let rounded: Vec<Option<f64>> = direct(&REGULAR)
        .into_iter()
        .map(|v| v.map(|v| f64::from(v as f32)))
        .collect();
    assert_eq!(through, rounded);
}

/// The codec stands alone: beside a compressor, or in an array stored in
/// Fortran order, it is refused naming what else is there.
#[cfg(feature = "grib2")]
#[test]
fn the_codec_beside_another_is_refused() {
    let doc = edited(&REGULAR, "t2m", |z| {
        z["compressor"] = serde_json::json!({"id": "zlib"})
    });
    let (said, _) = refusal(&doc, REGULAR.grib, "t2m");
    assert!(said.contains("`zlib`"), "{said}");
    let doc = edited(&REGULAR, "t2m", |z| z["order"] = "F".into());
    let (said, _) = refusal(&doc, REGULAR.grib, "t2m");
    assert!(said.contains("`transpose`"), "{said}");
}

/// A chunk that is not one whole GRIB message of one field is refused:
/// bytes that are no message, a message cut short, one with bytes after it,
/// and a message of several fields.
#[cfg(feature = "grib2")]
#[test]
fn a_malformed_message_in_a_chunk_is_refused() {
    let doc = document(&REGULAR);
    let length = REGULAR.grib.len();
    let mut not_grib = REGULAR.grib.to_vec();
    not_grib[..4].copy_from_slice(b"GRIM");
    let (said, _) = refusal(&doc, &not_grib, "t2m");
    assert!(
        said.contains("does not begin with a GRIB message"),
        "{said}"
    );
    // Said to be in the chunk, not in a GRIB message it is not (#2375).
    assert!(said.contains("(in chunk \"t2m/0.0\""), "{said}");
    assert!(!said.contains("GRIB message in"), "{said}");

    // A message behind a WMO bulletin heading, which detection reads past
    // for a whole file (#1998): a chunk is one message, so it is refused
    // the same way.
    let mut framed = b"HTXA50 KWBC 110000\r\r\n".to_vec();
    framed.extend_from_slice(REGULAR.grib);
    let mut framed_doc = document(&REGULAR);
    framed_doc["refs"]["t2m/0.0"][2] = framed.len().into();
    let (said, _) = refusal(&framed_doc, &framed, "t2m");
    assert!(
        said.contains("does not begin with a GRIB message"),
        "{said}"
    );

    // A section whose length runs past the message: section 1, after the
    // 16-byte indicator, states its length in its first four octets.
    let mut overrun = REGULAR.grib.to_vec();
    overrun[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    let (said, _) = refusal(&doc, &overrun, "t2m");
    assert!(!said.is_empty());

    // A range longer than the message.
    let mut longer = REGULAR.grib.to_vec();
    longer.extend_from_slice(&[0; 16]);
    let mut doc = document(&REGULAR);
    doc["refs"]["t2m/0.0"][2] = (length + 16).into();
    let (said, _) = refusal(&doc, &longer, "t2m");
    assert!(said.contains(&format!("states {length}")), "{said}");

    // A range shorter than the message.
    let mut doc = document(&REGULAR);
    doc["refs"]["t2m/0.0"][2] = (length - 10).into();
    let (said, _) = refusal(&doc, REGULAR.grib, "t2m");
    assert!(!said.is_empty());

    // A message of several fields (FM 92 code form, Note 4): which one the
    // chunk is, nothing says.
    let multi =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/multi_field_repeat_4_7.grib2");
    let mut doc = document(&REGULAR);
    doc["refs"]["t2m/0.0"][2] = multi.len().into();
    let (said, _) = refusal(&doc, multi, "t2m");
    assert!(said.contains("fields"), "{said}");
}

/// Where GRIB2 section `number` starts in `message`.
#[cfg(feature = "grib2")]
fn section(message: &[u8], number: u8) -> usize {
    let mut at = 16;
    while message[at + 4] != number {
        at += u32::from_be_bytes(message[at..at + 4].try_into().expect("4 bytes")) as usize;
    }
    at
}

/// `REGULAR`'s message, stating a grid of `ni` by `nj` points of which it
/// packs `packed`, each in `bits` bits.
#[cfg(feature = "grib2")]
fn restated(ni: u32, nj: u32, points: u32, packed: u32, bits: u8) -> Vec<u8> {
    let mut message = REGULAR.grib.to_vec();
    // Template 3.0: the point count at octets 7-10, Ni at 31-34, Nj at 35-38.
    let gds = section(&message, 3);
    message[gds + 6..gds + 10].copy_from_slice(&points.to_be_bytes());
    message[gds + 30..gds + 34].copy_from_slice(&ni.to_be_bytes());
    message[gds + 34..gds + 38].copy_from_slice(&nj.to_be_bytes());
    // Template 5.0: the packed count at octets 6-9, the bit width at 20.
    let drs = section(&message, 5);
    message[drs + 5..drs + 9].copy_from_slice(&packed.to_be_bytes());
    message[drs + 19] = bits;
    message
}

/// A chunk of 1.2 KB can state a grid of 8192 by 8192 points packed in zero
/// bits, which a decode would spend a gigabyte filling. The grid is compared
/// with the array's before anything is decoded, so it is refused for the
/// grid, at no cost.
///
/// The cost is held to the refusal of a small wrong grid, 64 by 64: the huge
/// one may cost at most ten times as much (and the small one counts as at
/// least 1 ms, so a refusal too quick to measure does not make the ceiling
/// noise), though it states 16,384 times the points. The two are timed
/// alternately, five runs each, the least of each, so a burst of load falls
/// on both and a slow or instrumented runner moves both. Decoding it takes
/// seconds in a debug build.
#[cfg(feature = "grib2")]
#[test]
fn a_small_chunk_stating_a_huge_grid_is_refused_before_it_decodes() {
    let small = restated(64, 64, 64 * 64, 64 * 64, 0);
    let huge = restated(8192, 8192, 8192 * 8192, 8192 * 8192, 0);
    let doc = document(&REGULAR);
    let (mut small_cost, mut huge_cost) = (std::time::Duration::MAX, std::time::Duration::MAX);
    for _ in 0..5 {
        let started = std::time::Instant::now();
        let _ = std::hint::black_box(refusal(&doc, &small, "t2m"));
        small_cost = small_cost.min(started.elapsed());
        let started = std::time::Instant::now();
        let _ = std::hint::black_box(refusal(&doc, &huge, "t2m"));
        huge_cost = huge_cost.min(started.elapsed());
    }
    let (said, _) = refusal(&doc, &huge, "t2m");
    assert!(
        said.contains("8192 rows by 8192 columns, and the array declares 31 by 16"),
        "{said}"
    );
    let ceiling = small_cost.max(std::time::Duration::from_millis(1)) * 10;
    println!(
        "margin huge grid: {:.2}",
        ceiling.as_secs_f64() / huge_cost.as_secs_f64()
    );
    assert!(
        huge_cost <= ceiling,
        "the huge grid's refusal took {huge_cost:?}, over the {ceiling:?} that ten times the \
         {small_cost:?} for a small one (at least 1 ms) allows"
    );
}

/// A message whose grid has the array's count but not its shape, such as
/// its rows and columns swapped, is refused rather than read into the wrong
/// places. So is one whose point count is not its grid's.
#[cfg(feature = "grib2")]
#[test]
fn a_message_of_another_grid_is_refused() {
    let swapped = restated(31, 16, 496, 496, 16);
    let (said, _) = refusal(&document(&REGULAR), &swapped, "t2m");
    assert!(
        said.contains("16 rows by 31 columns, and the array declares 31 by 16"),
        "{said}"
    );
    let miscounted = restated(16, 31, 500, 496, 16);
    let (said, _) = refusal(&document(&REGULAR), &miscounted, "t2m");
    assert!(said.contains("states 500 points"), "{said}");
}

/// A reduced grid's rows differ in length, so the chunk is no rectangle:
/// refused, not widened into one, whatever shape the array declares.
#[cfg(feature = "grib2")]
#[test]
fn a_reduced_grid_in_a_chunk_is_refused() {
    let reduced =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/reduced_latlon_10deg.grib2");
    let mut doc = document(&REGULAR);
    doc["refs"]["t2m/0.0"][2] = reduced.len().into();
    let (said, _) = refusal(&doc, reduced, "t2m");
    assert!(said.contains("reduced grid"), "{said}");
}

/// `case`'s message, edited by `edit` at its `offset` in an object of 1000
/// bytes of padding and then the message, with the reference moved there.
fn padded(case: &Case, key: &str, edit: impl FnOnce(&mut Vec<u8>)) -> (Value, Vec<u8>) {
    let mut message = case.grib.to_vec();
    edit(&mut message);
    let mut object = vec![0; 1000];
    object.extend_from_slice(&message);
    let mut doc = document(case);
    doc["refs"][key][1] = 1000.into();
    (doc, object)
}

/// A reader's refusal of the message in a chunk is a Zarr error, which
/// places nothing in a GRIB message (#2375): its location names the
/// variable and no message, section, template or byte, since those count
/// within the chunk and not within anything the host gave. The words keep
/// the reader's place in the chunk's message, beside the chunk's key and,
/// through `KerchunkObjects`, the object and offset the reference reads it
/// from. A rule the check names is kept, and the `fatal` finding built from
/// the refusal places it the same way.
#[test]
fn a_refusal_in_a_chunk_places_nothing_in_a_grib_message() {
    /// The case, its array, the padded reference and object, the place the
    /// words give within the message, and the rule the check names.
    type Refused = (
        &'static Case,
        &'static str,
        Value,
        Vec<u8>,
        &'static str,
        Option<&'static str>,
    );
    let mut cases: Vec<Refused> = Vec::new();
    #[cfg(feature = "grib2")]
    {
        // Section 7's number, octet 5 of its header, made 9: a section out
        // of order, which the reader places at that octet.
        let (doc, object) = padded(&REGULAR, "t2m/0.0", |m| {
            let data = section(m, 7);
            m[data + 4] = 9;
        });
        cases.push((
            &REGULAR,
            "t2m",
            doc,
            object,
            "(at section 7, byte 191 of the GRIB message in chunk \"t2m/0.0\"",
            Some("grib2.section.order"),
        ));
    }
    #[cfg(feature = "grib1")]
    {
        // The BDS, at byte 68 after a 28-byte PDS and a 32-byte GDS, stating
        // a length past the message.
        let (doc, object) = padded(&GRIB1, "z/0.0", |m| {
            m[68..71].copy_from_slice(&[0xff; 3]);
        });
        cases.push((
            &GRIB1,
            "z",
            doc,
            object,
            "(at section 4, byte 68 of the GRIB message in chunk \"z/0.0\"",
            None,
        ));
    }
    assert!(!cases.is_empty());
    for (case, name, doc, object, place, rule) in cases {
        let session = open_with(&doc, &object).expect("the store opens");
        let err = read(&session, name).expect_err("the read is refused");
        let said = err.message();
        assert_eq!(err.code(), "decode", "{}: {said}", case.name);
        let location = err.location().expect("a decode error has a location");
        assert_eq!(location.variable.as_deref(), Some(name), "{}", case.name);
        assert_eq!(location.message_index, None, "{}: {said}", case.name);
        assert_eq!(location.section, None, "{}: {said}", case.name);
        assert_eq!(location.byte_offset, None, "{}: {said}", case.name);
        assert_eq!(location.template, None, "{}: {said}", case.name);
        assert_eq!(location.field_in_message, None, "{}: {said}", case.name);
        assert!(said.contains(place), "{}: {said}", case.name);
        // `KerchunkObjects` knows where the reference reads the chunk from;
        // the objects this test resolves itself without it do not.
        let origin = format!(", read from byte 1000 of \"{}\")", case.name);
        assert_eq!(
            said.contains(&origin),
            cfg!(feature = "fetchplan"),
            "{}: {said}",
            case.name
        );
        assert_eq!(err.rule(), rule, "{}: {said}", case.name);
        let finding = fieldglass::Finding::refused(&err);
        assert_eq!(finding.is_some(), rule.is_some(), "{}", case.name);
        if let Some(finding) = finding {
            assert_eq!(finding.location(), location, "{}", case.name);
            assert_eq!(finding.rule(), rule.expect("a rule"));
        }
    }
}

/// A GRIB2 chunk's refusal is a Zarr finding whose message is the GRIB
/// reader's words and where in the chunk they are, since a Zarr location
/// names no GRIB message or section; not the `parse error: ` its error's
/// text opens with, nor the message's offset in the chunk (#2408). With
/// `fetchplan`, whose objects say where they read a chunk from.
#[cfg(all(feature = "grib2", feature = "fetchplan"))]
#[test]
fn a_refused_chunks_finding_says_the_readers_words_and_where_in_the_chunk() {
    let doc = document(&REGULAR);
    let mut cut = REGULAR.grib.to_vec();
    let end = cut.len() - 4;
    cut[end] = b'8';
    let session = open_with(&doc, &cut).expect("the store opens");
    let err = read(&session, "t2m").expect_err("the read is refused");
    let refused = fieldglass::Finding::refused(&err).expect("a rule");
    assert_eq!(refused.rule(), "grib2.message.end-marker");
    let said = format!(
        "the message is missing its trailing 7777 marker (at section 8, byte {end} of the \
         GRIB message in chunk \"t2m/0.0\", read from byte 0 of \"{}\")",
        doc["templates"]["u"].as_str().expect("a template `u`")
    );
    assert_eq!(refused.message(), said);
    // The chunk's key is in those words and in no field (#2460).
    assert_eq!(refused.object(), None);
    assert_eq!(refused.location().variable.as_deref(), Some("t2m"));
    assert_eq!(
        err.message(),
        format!("parse error: {said} (at variable \"t2m\")")
    );
}

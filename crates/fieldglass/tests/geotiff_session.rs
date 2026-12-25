//! A GeoTIFF through `Session` (#1980): opened from its bytes or from a
//! source, listed as one variable per image on `(band, y, x)`, and decoded,
//! unpacked, placed and probed the way a NetCDF variable is. Every value is
//! checked against what `gdallocationinfo` from GDAL 3.12.2 reports for the
//! file (`fieldglass-geotiff/tests/fixtures/*.locations.ref.json`), at its
//! pixels and at its longitude and latitude points.

#![cfg(all(feature = "geotiff", feature = "render"))]

use fieldglass::Selection;
use fieldglass::api::{Addressing, Field, SourceFormat};
use fieldglass::{DecodeOptions, Session};
use serde_json::Value;

const SCALED: &[u8] =
    include_bytes!("../../fieldglass-geotiff/tests/fixtures/scaled_i16_3band.tif");
const SCALED_AT: &str =
    include_str!("../../fieldglass-geotiff/tests/fixtures/scaled_i16_3band.locations.ref.json");
const NAN: &[u8] = include_bytes!("../../fieldglass-geotiff/tests/fixtures/nodata_nan_f32.tif");
const NAN_AT: &str =
    include_str!("../../fieldglass-geotiff/tests/fixtures/nodata_nan_f32.locations.ref.json");

const MASKED: &[u8] =
    include_bytes!("../../fieldglass-geotiff/tests/fixtures/mask_internal_f32.tif");
const ALPHA: &[u8] = include_bytes!("../../fieldglass-geotiff/tests/fixtures/alpha_u8_gray.tif");

/// Where GDAL was asked.
enum At {
    /// A pixel: its column and row.
    Pixel(u32, u32),
    /// A point: its latitude and longitude.
    Point(f64, f64),
}

/// Each location GDAL was asked about, with the values it gave band by band
/// (`None` for its no-data).
fn locations(text: &str) -> Vec<(At, Vec<Option<f64>>)> {
    let doc: Value = serde_json::from_str(text).unwrap();
    let mut out = Vec::new();
    for kind in ["pixels", "points"] {
        for at in doc[kind].as_array().unwrap() {
            let place = if kind == "pixels" {
                let column = at["pixel"].as_u64().unwrap();
                let row = at["line"].as_u64().unwrap();
                At::Pixel(column as u32, row as u32)
            } else {
                // `gdallocationinfo -wgs84` takes longitude, then latitude.
                let query = at["query"].as_array().unwrap();
                At::Point(query[1].as_f64().unwrap(), query[0].as_f64().unwrap())
            };
            let values = at["bands"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| {
                    let text = b["value"].as_str().unwrap();
                    (text != "nan" && text != "-9999").then(|| text.parse::<f64>().unwrap())
                })
                .collect();
            out.push((place, values));
        }
    }
    out
}

/// The value `session` probes out of `field` where GDAL was asked. A pixel is
/// probed at its center as the field places it, so this also checks the
/// placement: a pixel off by one cell would read its neighbor.
fn probe(session: &Session, field: &Field, at: &At) -> Option<f64> {
    let (lat, lon) = match *at {
        At::Pixel(column, row) => field
            .georef
            .geometry
            .forward(column, row)
            .expect("the pixel is on the grid"),
        At::Point(lat, lon) => (lat, lon),
    };
    session
        .probe(field, lat, lon)
        .expect("inside the raster")
        .value
}

/// Band `band` of the first image, sliced on `(y, x)`.
fn band(session: &Session, band: u32) -> Field {
    let vars = session.variables();
    session
        .decode_slice(
            vars[0].index,
            1,
            2,
            &Selection::new().with_index("band", band),
            &DecodeOptions::default(),
        )
        .expect("the band decodes")
}

fn close(ours: f64, want: f64) -> bool {
    (ours - want).abs() <= 1e-9 * want.abs().max(1.0)
}

#[test]
fn a_geotiff_opens_as_variables_on_band_y_and_x() {
    for session in [
        Session::open(SCALED.to_vec()).expect("a GeoTIFF opens from its bytes"),
        Session::open_source(SCALED.to_vec()).expect("and from a source"),
    ] {
        assert_eq!(session.format(), SourceFormat::GeoTiff);
        assert_eq!(session.addressing(), Addressing::Variables);
        let vars = session.variables();
        assert_eq!(vars.len(), 1, "{vars:?}");
        let var = &vars[0];
        assert_eq!(var.name, "band_data");
        let dims: Vec<(&str, u64)> = var
            .dims
            .iter()
            .map(|d| (d.name.as_str(), d.length))
            .collect();
        assert_eq!(dims, [("band", 3), ("y", 48), ("x", 64)]);
        assert_eq!((var.default_y_dim, var.default_x_dim), (1, 2));
        assert_eq!(var.dtype, "short");
        // Each band has its own scale, so the variable as a whole is not
        // whole numbers.
        assert!(!var.whole_numbers);
    }
}

#[test]
fn each_band_reads_as_gdal_reads_it_with_its_own_scale_and_offset() {
    let session = Session::open(SCALED.to_vec()).unwrap();
    // GDAL's scale and offset for each band (`gdalinfo -json`).
    let rules = [(0.1, 0.0), (1.0, -50.0), (0.5, 50.0)];
    let at = locations(SCALED_AT);
    assert_eq!(at.len(), 10);
    for (b, (scale, offset)) in rules.into_iter().enumerate() {
        let field = band(&session, b as u32);
        assert_eq!((field.ni, field.nj), (64, 48));
        for (n, (place, gdal)) in at.iter().enumerate() {
            let ours = probe(&session, &field, place);
            match (ours, gdal[b].map(|raw| raw * scale + offset)) {
                (Some(ours), Some(want)) => {
                    assert!(
                        close(ours, want),
                        "band {b}, location {n}: {ours} against {want}"
                    );
                }
                (ours, want) => assert_eq!(ours, want, "band {b}, location {n}"),
            }
        }
    }
}

#[test]
fn a_nan_no_data_is_masked() {
    let session = Session::open(NAN.to_vec()).unwrap();
    let field = band(&session, 0);
    let mut masked = 0;
    for (n, (place, gdal)) in locations(NAN_AT).iter().enumerate() {
        let ours = probe(&session, &field, place);
        match gdal[0] {
            Some(want) => {
                let ours = ours.expect("a value");
                assert!(close(ours, want), "location {n}: {ours} against {want}");
            }
            None => {
                masked += 1;
                assert_eq!(ours, None, "location {n}");
            }
        }
    }
    assert_eq!(masked, 3);
}

/// An image's internal mask and its alpha mask a decoded field where GDAL's
/// mask band does (#1980), counted against `GetMaskBand()` in
/// `fieldglass-geotiff/tests/fixtures/*.mask.ref.json`: neither file has a
/// no-data value, so only the mask can hide those cells. The alpha is not a
/// band.
#[test]
fn an_internal_mask_and_an_alpha_mask_the_field() {
    for (bytes, bands, cells, masked) in [(MASKED, 1, 61 * 45, 850), (ALPHA, 1, 64 * 48, 1068)] {
        let session = Session::open(bytes.to_vec()).unwrap();
        assert_eq!(session.variables()[0].dims[0].length, bands);
        let field = band(&session, 0);
        assert_eq!(field.stats.valid_count, cells - masked);
    }
}

/// A raster this build can't read is listed all the same, marked
/// `unreadable` with the refusal a read gives (#1136), as every source marks
/// one. `mask_g4` stores its internal mask in CCITT Group 4, which GDAL
/// reads and this crate does not decode, so the cause names that codec. A
/// raster that reads carries no mark.
#[test]
fn a_geotiff_raster_this_build_cannot_read_is_listed_unreadable() {
    let g4 = include_bytes!("../../fieldglass-geotiff/tests/fixtures/masks/mask_g4.tif");
    let session = Session::open(g4.to_vec()).expect("a GeoTIFF opens");
    let vars = session.variables();
    assert_eq!(vars.len(), 1, "{vars:?}");
    let unreadable = vars[0].unreadable.as_ref().expect("marked unreadable");
    assert_eq!(
        serde_json::to_value(&unreadable.cause).unwrap(),
        serde_json::json!({ "code": "unsupported_codec", "codec": "CCITT Group 4" })
    );
    assert!(
        unreadable.reason.contains("compression 4 (CCITT Group 4)"),
        "{}",
        unreadable.reason
    );
    let read = session
        .decode_slice(
            vars[0].index,
            1,
            2,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect_err("a read is refused")
        .message();
    // The reason is the crate's refusal, located in the file; a read gives
    // the same refusal at the same place, with the variable added to the
    // location.
    let (refusal, at) = unreadable
        .reason
        .split_once(" (at ")
        .expect("the reason is located");
    assert!(read.contains(refusal), "{read}");
    assert!(
        read.ends_with(&format!("(at variable \"band_data\", {at}")),
        "{read} vs {at}"
    );

    let readable = Session::open(SCALED.to_vec()).expect("opens");
    assert!(readable.variables().iter().all(|v| v.unreadable.is_none()));
}

/// A GeoTIFF whose second IFD has no `ImageWidth` (#2416): the chain ends
/// before it, so the session lists the first image and names the IFD it
/// could not read among what it left out, with the reader's reason and the
/// code for damaged metadata. The third image, past the damage, is in
/// neither list, and the reason says how many IFDs it cost is not known.
#[test]
fn an_ifd_the_chain_ends_before_is_left_out_by_index() {
    let bytes =
        include_bytes!("../../fieldglass-geotiff/tests/fixtures/hand/second_ifd_no_width.tif");
    let session = Session::open(bytes.to_vec()).expect("a GeoTIFF opens");
    let names: Vec<String> = session.variables().into_iter().map(|v| v.name).collect();
    assert_eq!(names, ["band_data"]);
    let left_out = session.left_out();
    let [entry] = left_out.as_slice() else {
        panic!("{left_out:?}")
    };
    assert_eq!(entry.name, "IFD 1");
    assert_eq!(
        serde_json::to_value(&entry.cause).unwrap(),
        serde_json::json!({ "code": "unreadable_metadata" })
    );
    assert!(
        entry.reason.contains("no ImageWidth (256)"),
        "{}",
        entry.reason
    );
    assert!(
        entry
            .reason
            .contains("any IFDs after it are not read, so how many there are is not known"),
        "{}",
        entry.reason
    );
}

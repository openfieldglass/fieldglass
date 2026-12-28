//! A GeoTIFF through core's `ArraySource` (#1980): names, axes and
//! attributes; values in physical units, each band by its own scale and
//! offset; the no-data value as the band's type holds it; placement from the
//! file's own tags ahead of CF; and the values `gdallocationinfo` reports at
//! pixels and at points.
//!
//! The oracles are GDAL 3.12.2's: `gdalinfo -json` (`*.gdal.ref.json`),
//! every sample (`*.values.ref.json`) and `gdallocationinfo -xml`
//! (`*.locations.ref.json`), built by `tools/build_geotiff_fixtures.py`
//! (provenance in `tests/fixtures/NOTICE.md`). Embedded with
//! `include_bytes!`, so the suite runs under `wasm32-wasip1`.

// Without `codecs` only the tests over uncompressed fixtures run.
#![cfg_attr(not(feature = "codecs"), allow(dead_code))]

mod common;

use std::ops::Range;

use common::*;
use fieldglass_core::ReaderAction;
use fieldglass_core::array::{ArraySource, AttributeValue, ElementType, LeftOutCause, attribute};
use fieldglass_core::cf::{SOURCE_ONLY, slice_placement};
use fieldglass_geotiff::{
    Action, BAND_DATA, FieldglassError, GeoTiffArrays, GridGeometry, SampleValue, Tiff,
};
use serde_json::Value;

struct Fixture {
    name: &'static str,
    tif: &'static [u8],
    gdal: &'static str,
    values: &'static str,
    locations: &'static str,
}

macro_rules! fixture {
    ($name:literal) => {
        Fixture {
            name: $name,
            tif: include_bytes!(concat!("fixtures/", $name, ".tif")),
            gdal: include_str!(concat!("fixtures/", $name, ".gdal.ref.json")),
            values: include_str!(concat!("fixtures/", $name, ".values.ref.json")),
            locations: include_str!(concat!("fixtures/", $name, ".locations.ref.json")),
        }
    };
}

/// Every fixture the builder records `gdallocationinfo` for.
const LOCATED: &[Fixture] = &[
    fixture!("strips_le_f32"),
    fixture!("cog_f32_deflate_overviews"),
    fixture!("chunky_tiles_f32_3band_lzw_pred3"),
    fixture!("nodata_frac_f32"),
    fixture!("nodata_nan_f32"),
    fixture!("scaled_i16_3band"),
];

fn located(name: &str) -> &'static Fixture {
    LOCATED.iter().find(|f| f.name == name).unwrap()
}

fn open(bytes: &[u8]) -> GeoTiffArrays<Vec<u8>> {
    GeoTiffArrays::open(bytes.to_vec()).expect("opens")
}

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// A sample of the values oracle, as a double: floats are their bits.
fn oracle_sample(v: &Value, float32: bool) -> f64 {
    if float32 {
        f64::from(f32::from_bits(u32::try_from(v.as_u64().unwrap()).unwrap()))
    } else {
        v.as_f64().unwrap()
    }
}

/// Every band of the full image, as GDAL reads it.
fn oracle_bands(f: &Fixture) -> Vec<Vec<f64>> {
    let values = json(f.values);
    let level = &values["levels"][0];
    let float32 = level["type"] == "float32";
    level["bands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            b.as_array()
                .unwrap()
                .iter()
                .map(|v| oracle_sample(v, float32))
                .collect()
        })
        .collect()
}

fn whole(arrays: &GeoTiffArrays<Vec<u8>>) -> Vec<Range<u64>> {
    let ifd = arrays.ifd(BAND_DATA).unwrap();
    vec![
        0..u64::from(ifd.samples_per_pixel()),
        0..ifd.height(),
        0..ifd.width(),
    ]
}

/// Two numbers as `gdallocationinfo` prints them (`%.15g`) and as read.
fn same_printed(gdal: &str, ours: f64) -> bool {
    match gdal.parse::<f64>() {
        Ok(g) if g.is_nan() => ours.is_nan(),
        Ok(g) => (g - ours).abs() <= 1e-14 * g.abs().max(1.0),
        Err(_) => false,
    }
}

#[test]
fn the_first_image_is_band_data_on_band_y_and_x() {
    let f = located("strips_le_f32");
    let arrays = open(f.tif);
    let group = arrays.group();
    assert_eq!(
        group
            .arrays
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        [BAND_DATA]
    );
    assert_eq!(BAND_DATA, "band_data");
    let array = &group.arrays[0];
    assert_eq!(array.dimensions, ["band", "y", "x"]);
    assert_eq!(array.element_type, ElementType::Float(32));
    assert_eq!(
        group
            .dimensions
            .iter()
            .map(|d| (d.name.as_str(), d.length))
            .collect::<Vec<_>>(),
        [("band", 1), ("y", 48), ("x", 64)]
    );
    // Strips of 10 rows across the whole width.
    let grid = array.chunk_grid.as_ref().unwrap();
    assert_eq!(grid.chunk_shape(), [1, 10, 64]);
    assert_eq!(
        attribute(&array.attributes, "_FillValue").and_then(AttributeValue::number),
        Some(-9999.0)
    );
    assert!(arrays.undecodable().is_empty());
}

#[test]
// Its fixtures are compressed.
#[cfg(feature = "codecs")]
fn a_float32_no_data_is_the_value_the_band_holds() {
    // GDAL writes a Float32 band's no-data as the float it holds, and its
    // `gdalinfo` reports that as -9999.9: compared as reported, the sea
    // would be data.
    let f = located("nodata_frac_f32");
    assert_eq!(json(f.gdal)["bands"][0]["noDataValue"], -9999.9);
    let arrays = open(f.tif);
    let ifd = arrays.ifd(BAND_DATA).unwrap();
    assert_eq!(ifd.gdal_nodata(), Some("-9999.900390625"));
    assert_eq!(ifd.nodata(), Some(SampleValue::F32(-9999.9)));
    let fill = attribute(&arrays.group().arrays[0].attributes, "_FillValue")
        .and_then(AttributeValue::number)
        .unwrap();
    assert_eq!(fill, -9_999.900_390_625);
    // Every cell GDAL wrote as the no-data is masked, and nothing else.
    let raw = &oracle_bands(f)[0];
    let physical = arrays
        .read_region_physical(BAND_DATA, &whole(&arrays))
        .unwrap();
    let sea = raw.iter().filter(|&&v| v == fill).count();
    assert!(sea > 100, "the crop's sea is in the fixture: {sea}");
    for (cell, (&gdal, ours)) in raw.iter().zip(&physical).enumerate() {
        if gdal == fill {
            assert_eq!(*ours, None, "cell {cell}");
        } else {
            assert_eq!(*ours, Some(gdal), "cell {cell}");
        }
    }
}

/// A `Float16` band (#2064): its element type is a 16-bit float, its values
/// are GDAL's to the bit, and its no-data -9999, which no half equals, masks
/// -10000, the nearest half, which GDAL stored over the sea. That repair is
/// listed. GDAL 3.12's own mask band compares against -9999 in single
/// precision and hides none of those cells (see `Ifd::nodata`).
#[test]
// Its fixture is compressed.
#[cfg(feature = "codecs")]
fn a_float16_band_masks_the_half_its_no_data_rounds_to() {
    let tif: &[u8] = include_bytes!("fixtures/tiles_be_f16_deflate_pred3.tif");
    let values = json(include_str!(
        "fixtures/tiles_be_f16_deflate_pred3.values.ref.json"
    ));
    let gdal_info = json(include_str!(
        "fixtures/tiles_be_f16_deflate_pred3.gdal.ref.json"
    ));
    assert_eq!(gdal_info["bands"][0]["type"], "Float16");
    assert_eq!(gdal_info["bands"][0]["noDataValue"], -9999.0);
    let arrays = open(tif);
    assert_eq!(
        arrays.group().arrays[0].element_type,
        ElementType::Float(16)
    );
    let ifd = arrays.ifd(BAND_DATA).unwrap();
    assert_eq!(ifd.gdal_nodata(), Some("-9999"));
    assert_eq!(ifd.nodata(), Some(SampleValue::F16(-10_000.0)));
    let attributes = &arrays.group().arrays[0].attributes;
    assert_eq!(
        attribute(attributes, "_FillValue").and_then(AttributeValue::number),
        Some(-10_000.0)
    );
    // GDAL's samples are half bit patterns; 0xf0e2 is -10000.
    let level = &values["levels"][0];
    assert_eq!(level["type"], "float16");
    let bits: Vec<u64> = level["bands"][0]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap())
        .collect();
    let raw = arrays.read_region(BAND_DATA, &whole(&arrays)).unwrap();
    let physical = arrays
        .read_region_physical(BAND_DATA, &whole(&arrays))
        .unwrap();
    let mut sea = 0;
    for (cell, ((&gdal, raw), physical)) in bits.iter().zip(&raw).zip(&physical).enumerate() {
        if gdal == 0xf0e2 {
            sea += 1;
            assert_eq!(*raw, Some(-10_000.0), "cell {cell}");
            assert_eq!(*physical, None, "cell {cell}");
        } else {
            // Rainfall in millimeters, at most a few hundred, which halves hold.
            let value = raw.unwrap();
            assert!((0.0..2048.0).contains(&value), "cell {cell}: {value}");
            assert_eq!(*physical, Some(value), "cell {cell}");
        }
    }
    assert_eq!(sea, 1068, "the crop's sea");
    let tiff = Tiff::read(tif).unwrap();
    let said: Vec<_> = tiff
        .problems()
        .iter()
        .filter(|p| p.tag() == Some(42113))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].action(), Action::TagRepaired);
    assert!(
        said[0].message().contains("\"-9999\"")
            && said[0].message().contains("-10000 (the nearest half"),
        "{}",
        said[0].message()
    );
}

/// A half-precision no-data that a half holds is not listed as repaired,
/// and one past the largest half rounds as IEEE 754 rounds, to the largest
/// half below 65520 and to an infinity from there.
#[test]
fn a_float16_no_data_a_half_holds_is_not_repaired() {
    let read = |nodata: &str| {
        let mut entries = vec![
            e(256, LONG, &[1]),
            e(257, LONG, &[1]),
            e(258, SHORT, &[16]),
            e(339, SHORT, &[3]),
            e(273, LONG, &[0]),
            e(279, LONG, &[0]),
        ];
        entries.push(text(42113, nodata));
        build(CLASSIC_LE, &[entries]).bytes
    };
    for (nodata, value, repaired) in [
        ("-10000", -10_000.0, false),
        ("0.5", 0.5, false),
        ("-9999", -10_000.0, true),
        ("0.1", 0.099_975_585_937_5, true),
        ("65519", 65504.0, true),
        ("65520", f64::INFINITY, true),
        ("-inf", f64::NEG_INFINITY, false),
    ] {
        let bytes = read(nodata);
        let tiff = Tiff::read(&bytes).unwrap();
        assert_eq!(
            tiff.ifds()[0].nodata().map(SampleValue::to_f64),
            Some(value),
            "{nodata}"
        );
        let said = tiff
            .problems()
            .iter()
            .filter(|p| p.tag() == Some(42113))
            .count();
        assert_eq!(said, usize::from(repaired), "{nodata}");
    }
    let nan = Tiff::read(&read("nan")[..]).unwrap();
    assert!(matches!(nan.ifds()[0].nodata(), Some(SampleValue::F16(v)) if v.is_nan()));
    assert!(nan.problems().iter().all(|p| p.tag() != Some(42113)));
}

/// Where GDAL and IEEE 754 part ways on halves, from the recorded evidence
/// (`fixtures/divergence/`, both pinned GDALs). GDAL 3.12.2 and 3.12.3 turn
/// every double strictly between 65504 and 65520, of either sign, into an
/// infinity, in written data (`gdal_translate`, `WriteArray`) and in an
/// unwritten block's fill alike; IEEE 754 rounds each to ±65504, and so does
/// the crate. Everywhere else in the 51200 floats scanned they agree.
///
/// So on the GDAL-written file with no-data 65519 the crate reads each
/// written infinity as GDAL does, but masks 65504, where GDAL reads its
/// unwritten block as an infinity; the infinities GDAL wrote are not masked.
/// And GDAL's mask band on a `Float16` band with no-data -9999 hides none of
/// the 1068 cells holding -10000, while its statistics leave them out.
#[test]
fn gdal_writes_an_infinity_where_ieee_rounds_to_the_largest_half() {
    use fieldglass_core::bits::f64_to_half;
    let tif: &[u8] = include_bytes!("fixtures/divergence/f16_gdal_overflow.tif");
    let evidence = json(include_str!(
        "fixtures/divergence/f16_gdal_overflow.gdal_evidence.ref.json"
    ));
    let versions = evidence["by_gdal_version"].as_object().unwrap();
    assert_eq!(
        versions.keys().map(String::as_str).collect::<Vec<_>>(),
        ["3.12.2", "3.12.3"]
    );
    for (version, report) in versions {
        let scan = &report["float32_scan"];
        assert_eq!(scan["count"], 51200, "{version}");
        for how in ["gdal_translate", "WriteArray"] {
            let s = &scan[how];
            // Every float32 strictly between 65504 and 65520 (2^-8 apart),
            // and nothing else.
            assert_eq!(s["differ"], 4095, "{version} {how}");
            let (min, max) = (s["min"].as_f64().unwrap(), s["max"].as_f64().unwrap());
            assert_eq!((min, max), (65504.0 + 1.0 / 256.0, 65520.0 - 1.0 / 256.0));
            assert_eq!(
                s["gdal_bits"],
                serde_json::json!([0x7c00]),
                "{version} {how}"
            );
            assert_eq!(
                s["ieee_bits"],
                serde_json::json!([0x7bff]),
                "{version} {how}"
            );
            // The crate rounds as IEEE does.
            assert_eq!((f64_to_half(min), f64_to_half(max)), (0x7bff, 0x7bff));
        }
        let mask = &report["mask_band"];
        assert_eq!(mask["cells_holding_0xf0e2"], 1068, "{version}");
        assert_eq!(mask["cells_the_mask_hides"], 0, "{version}");
        assert_eq!(mask["statistics_min_max"][0], 225.5, "{version}");
        let fixture = &report["overflow_fixture"];
        assert_eq!(fixture["nodata"], 65519.0, "{version}");
        assert_eq!(
            fixture["unwritten_block_bits"],
            serde_json::json!([0x7c00]),
            "{version}"
        );
    }
    let written: Vec<f64> = evidence["overflow_values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let gdal_row: Vec<u16> = versions["3.12.2"]["overflow_fixture"]["row0_bits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| u16::try_from(v.as_u64().unwrap()).unwrap())
        .collect();
    for (&value, &gdal) in written.iter().zip(&gdal_row) {
        let between = value.abs() > 65504.0 && value.abs() < 65520.0;
        let ieee = f64_to_half(value);
        if between {
            assert_eq!((gdal & 0x7fff, ieee & 0x7fff), (0x7c00, 0x7bff), "{value}");
        } else {
            assert_eq!(gdal, ieee, "{value}");
        }
    }

    let arrays = open(tif);
    let ifd = arrays.ifd(BAND_DATA).unwrap();
    assert_eq!(ifd.nodata(), Some(SampleValue::F16(65504.0)));
    let raw = arrays.read_region(BAND_DATA, &whole(&arrays)).unwrap();
    let physical = arrays
        .read_region_physical(BAND_DATA, &whole(&arrays))
        .unwrap();
    // Row 0, the left block: what GDAL wrote, read as GDAL reads it.
    for (x, &gdal) in gdal_row.iter().enumerate() {
        let want = f64::from(fieldglass_core::bits::half_to_f32(gdal));
        assert_eq!(raw[x], Some(want), "x {x}");
    }
    // 65505 to 65519.996 were written as infinity: not the no-data, kept.
    assert_eq!(physical[4], Some(f64::INFINITY), "65519 as GDAL wrote it");
    // 65504 was written as itself, so it is masked with the unwritten block.
    assert_eq!(physical[0], None);
    // The right block was never written: GDAL reads infinity, the crate the
    // no-data as IEEE rounds it, and masks it.
    for y in 0..16 {
        for x in 16..32 {
            assert_eq!(raw[y * 32 + x], Some(65504.0), "{x},{y}");
            assert_eq!(physical[y * 32 + x], None, "{x},{y}");
        }
    }
    let tiff = Tiff::read(tif).unwrap();
    let said: Vec<_> = tiff
        .problems()
        .iter()
        .filter(|p| p.tag() == Some(42113))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].message().contains("\"65519\"") && said[0].message().contains("65504 (the nearest"),
        "{}",
        said[0].message()
    );
}

#[test]
fn a_no_data_written_as_its_type_cannot_hold_it_masks_its_cast_and_gdals() {
    // An Int16 band with -9999.5 and a Float32 band with -9999.9, as
    // writers other than GDAL write them.
    let tif = include_bytes!("fixtures/hand/nodata_fractional.tif");
    let values = json(include_str!(
        "fixtures/hand/nodata_fractional.values.ref.json"
    ));
    let arrays = open(tif);
    let cases = [
        (BAND_DATA, "-9999.5", SampleValue::I16(-10_000), -10_000.0),
        (
            "image_1",
            "-9999.9",
            SampleValue::F32(-9999.9),
            -9_999.900_390_625,
        ),
    ];
    for (n, (array, text, cast, fill)) in cases.into_iter().enumerate() {
        let ifd = arrays.ifd(array).unwrap();
        assert_eq!(ifd.gdal_nodata(), Some(text));
        assert_eq!(ifd.nodata(), Some(cast));
        assert_eq!(
            attribute(&arrays.group().arrays[n].attributes, "_FillValue")
                .and_then(AttributeValue::number),
            Some(fill)
        );
        let level = &values["ifds"][n];
        let float32 = level["type"] == "float32";
        let gdal: Vec<Option<f64>> = level["bands"][0]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| Some(oracle_sample(v, float32)))
            .collect();
        let region = [0..1, 0..1, 0..4];
        assert_eq!(arrays.read_region(array, &region).unwrap(), gdal);
        // The cast value, which an unwritten block of the band reads as, is
        // the fill. On the Int16 band GDAL's mask hides the value the text
        // truncates to, -9999, so that is masked too, as `missing_value`.
        assert_eq!(gdal[0], Some(fill));
        let mut expected = gdal.clone();
        expected[0] = None;
        let missing = attribute(&arrays.group().arrays[n].attributes, "missing_value")
            .map(AttributeValue::numbers);
        if float32 {
            assert_eq!(missing, None);
        } else {
            assert_eq!(gdal[2], Some(-9999.0));
            assert_eq!(missing, Some(&[-9999.0][..]));
            expected[2] = None;
        }
        assert_eq!(
            arrays.read_region_physical(array, &region).unwrap(),
            expected,
            "{array}"
        );
    }
}

#[test]
// Its fixtures are compressed.
#[cfg(feature = "codecs")]
fn a_nan_no_data_is_read_exactly() {
    let f = located("nodata_nan_f32");
    let arrays = open(f.tif);
    let ifd = arrays.ifd(BAND_DATA).unwrap();
    assert_eq!(ifd.gdal_nodata(), Some("nan"));
    assert!(matches!(ifd.nodata(), Some(SampleValue::F32(v)) if v.is_nan()));
    let info = json(f.gdal);
    assert_eq!(info["bands"][0]["noDataValue"], "NaN");
    let raw = &oracle_bands(f)[0];
    let physical = arrays
        .read_region_physical(BAND_DATA, &whole(&arrays))
        .unwrap();
    let mut nan = 0;
    for (cell, (&gdal, ours)) in raw.iter().zip(&physical).enumerate() {
        if gdal.is_nan() {
            nan += 1;
            // No number: every host masks a cell that isn't finite.
            assert!(ours.is_none_or(f64::is_nan), "cell {cell}: {ours:?}");
        } else {
            assert_eq!(*ours, Some(gdal), "cell {cell}");
        }
    }
    assert!(nan > 100, "{nan}");
}

#[test]
// Its fixtures are compressed.
#[cfg(feature = "codecs")]
fn each_band_is_unpacked_by_its_own_scale_and_offset() {
    let f = located("scaled_i16_3band");
    let arrays = open(f.tif);
    let info = json(f.gdal);
    let ifd = arrays.ifd(BAND_DATA).unwrap();
    let raw = oracle_bands(f);
    let gdal_bands = info["bands"].as_array().unwrap();
    let mut rules = Vec::new();
    for (b, band) in gdal_bands.iter().enumerate() {
        let meta = ifd.band_metadata(u16::try_from(b).unwrap());
        let (scale, offset) = (band["scale"].as_f64(), band["offset"].as_f64());
        assert_eq!(meta.scale(), scale, "band {b}");
        assert_eq!(meta.offset(), offset, "band {b}");
        assert_eq!(meta.units(), band["unit"].as_str(), "band {b}");
        assert_eq!(meta.description(), band["description"].as_str(), "band {b}");
        rules.push((scale.unwrap(), offset.unwrap()));
    }
    assert!(ifd.band_metadata(3).is_empty());
    assert!(
        rules.windows(2).all(|w| w[0] != w[1]),
        "every band differs: {rules:?}"
    );

    // Every band, in one read and band by band, as GDAL's scale and offset
    // take the stored values.
    let nodata = gdal_bands[0]["noDataValue"].as_f64().unwrap();
    let all = arrays
        .read_region_physical(BAND_DATA, &whole(&arrays))
        .unwrap();
    let per_band = 64 * 48;
    for (b, (&(scale, offset), stored)) in rules.iter().zip(&raw).enumerate() {
        let expected: Vec<Option<f64>> = stored
            .iter()
            .map(|&v| (v != nodata).then_some(v * scale + offset))
            .collect();
        assert_eq!(
            &all[b * per_band..(b + 1) * per_band],
            &expected[..],
            "band {b}"
        );
        let b64 = b as u64;
        let one = arrays
            .read_region_physical(BAND_DATA, &[b64..b64 + 1, 0..48, 0..64])
            .unwrap();
        assert_eq!(one, expected, "band {b} alone");
        // And the rule for a region of the band is the one that gave it.
        let rule = arrays
            .unpacking(BAND_DATA, &[b64..b64 + 1, 3..9, 0..64])
            .unwrap();
        assert_eq!((rule.scale(), rule.offset()), (scale, offset), "band {b}");
        assert_eq!(rule.fill_values(), [nodata]);
    }
    // Across the bands no one rule holds, and the array states none; nor
    // over no band, or past the last.
    for bands in [0..3, 1..3, 0..2, 1..1, 2..4, 3..4] {
        assert_eq!(
            arrays.unpacking(BAND_DATA, &[bands.clone(), 0..48, 0..64]),
            None,
            "{bands:?}"
        );
    }
    let attributes = &arrays.group().arrays[0].attributes;
    for name in ["scale_factor", "add_offset", "units", "long_name"] {
        assert!(attribute(attributes, name).is_none(), "{name}");
    }
    assert!(attribute(attributes, "_FillValue").is_some());
}

#[test]
fn a_band_rule_every_band_shares_is_the_arrays() {
    // One band: its units and description are the array's.
    let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
    entries.push(e(258, SHORT, &[8]));
    entries.push(text(
        42112,
        r#"<GDALMetadata><Item name="SCALE" sample="0" role="scale">2</Item><Item name="U" sample="0" role="unittype">K</Item><Item name="D" sample="0" role="description">air</Item></GDALMetadata>"#,
    ));
    let built = build(CLASSIC_LE, &[entries]);
    let arrays = open(&built.bytes);
    let attributes = &arrays.group().arrays[0].attributes;
    let number = |n| attribute(attributes, n).and_then(AttributeValue::number);
    let words = |n| attribute(attributes, n).and_then(AttributeValue::text);
    assert_eq!(number("scale_factor"), Some(2.0));
    // No band states an offset, so the array states none.
    assert_eq!(number("add_offset"), None);
    assert_eq!(words("units"), Some("K"));
    assert_eq!(words("long_name"), Some("air"));
    // The data area is a ramp from 0.
    assert_eq!(
        arrays
            .read_region_physical(BAND_DATA, &[0..1, 0..1, 0..4])
            .unwrap(),
        [Some(0.0), Some(2.0), Some(4.0), Some(6.0)]
    );
    let rule = arrays.unpacking(BAND_DATA, &[0..1, 0..1, 0..4]).unwrap();
    assert_eq!(rule.scale(), 2.0);
}

#[test]
fn a_gdal_metadata_that_is_not_xml_is_ignored_and_listed() {
    let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
    entries.push(e(258, SHORT, &[8]));
    entries.push(text(42112, "<GDALMetadata><Item>"));
    let built = build(CLASSIC_LE, &[entries]);
    let tiff = Tiff::read(&built.bytes).unwrap();
    assert!(tiff.ifds()[0].band_metadata(0).is_empty());
    let problem = tiff
        .problems()
        .iter()
        .find(|p| p.tag() == Some(42112))
        .expect("listed");
    assert!(
        problem.message().contains("not well-formed XML"),
        "{problem}"
    );
}

#[test]
// Its fixtures are compressed.
#[cfg(feature = "codecs")]
fn values_at_pixels_and_points_are_gdallocationinfos() {
    for f in LOCATED {
        let arrays = open(f.tif);
        let locations = json(f.locations);
        let info = json(f.gdal);
        let name = f.name;
        let placed = slice_placement(&arrays, BAND_DATA, 1, 2).unwrap();
        let ifd = arrays.ifd(BAND_DATA).unwrap();
        assert_eq!(Some(placed.geometry.clone()), ifd.grid_geometry().unwrap());
        let inverse = placed.geometry.inverse_at();
        for (kind, list) in [("pixel", "pixels"), ("point", "points")] {
            for p in locations[list].as_array().unwrap() {
                let (column, row) = (p["pixel"].as_u64().unwrap(), p["line"].as_u64().unwrap());
                if kind == "point" {
                    // The point lands in the pixel GDAL found it in.
                    let q = p["query"].as_array().unwrap();
                    let (lon, lat) = (q[0].as_f64().unwrap(), q[1].as_f64().unwrap());
                    let at = inverse(lat, lon).unwrap_or_else(|| panic!("{name}: {q:?}"));
                    assert_eq!(
                        (at.i.round() as u64, at.j.round() as u64),
                        (column, row),
                        "{name}: {q:?}"
                    );
                }
                for band in p["bands"].as_array().unwrap() {
                    let b = band["band"].as_u64().unwrap() - 1;
                    let region = [b..b + 1, row..row + 1, column..column + 1];
                    let raw = arrays.read_region(BAND_DATA, &region).unwrap()[0].unwrap();
                    let gdal = band["value"].as_str().unwrap();
                    assert!(same_printed(gdal, raw), "{name} {p}: {raw} vs {gdal}");
                    // In physical units, as GDAL's scale and offset take it.
                    let physical = arrays.read_region_physical(BAND_DATA, &region).unwrap()[0];
                    let gband = &info["bands"][b as usize];
                    // GDAL reports a Float32 band's no-data rounded
                    // (-9999.9); the band holds it as a float.
                    let nodata = gband["noDataValue"].as_f64().map(|n| {
                        if gband["type"] == "Float32" {
                            f64::from(n as f32)
                        } else {
                            n
                        }
                    });
                    if nodata == Some(raw) || (gdal == "nan" && raw.is_nan()) {
                        assert!(physical.is_none_or(f64::is_nan), "{name} {p}");
                        continue;
                    }
                    let scale = gband["scale"].as_f64().unwrap_or(1.0);
                    let offset = gband["offset"].as_f64().unwrap_or(0.0);
                    assert_eq!(physical, Some(raw * scale + offset), "{name} {p}");
                }
            }
        }
    }
}

#[test]
fn the_placement_is_the_files_own_on_its_y_and_x_axes_only() {
    let arrays = open(located("strips_le_f32").tif);
    let geometry = arrays
        .ifd(BAND_DATA)
        .unwrap()
        .grid_geometry()
        .unwrap()
        .unwrap();
    let stated = arrays.stated_placement(BAND_DATA, 1, 2).unwrap().unwrap();
    assert_eq!(stated.geometry, geometry);
    assert!(matches!(geometry, GridGeometry::LatLon(_)));
    // Any other pair of axes, and any other name, is left to CF.
    assert!(arrays.stated_placement(BAND_DATA, 2, 1).is_none());
    assert!(arrays.stated_placement(BAND_DATA, 0, 2).is_none());
    assert!(arrays.stated_placement("image_1", 1, 2).is_none());
    let across = slice_placement(&arrays, BAND_DATA, 0, 2).unwrap();
    assert_eq!(across.geometry.label(), SOURCE_ONLY);
}

#[test]
fn a_crs_not_placed_is_drawn_in_its_own_raster() {
    let albers = include_bytes!("fixtures/crs/albers_5070.tif");
    let nsidc = include_bytes!("fixtures/crs/nsidc_3413.tif");
    let mut declared = Vec::new();
    for bytes in [&albers[..], &nsidc[..]] {
        let arrays = open(bytes);
        assert!(arrays.ifd(BAND_DATA).unwrap().grid_geometry().is_err());
        let placed = slice_placement(&arrays, BAND_DATA, 1, 2).unwrap();
        let GridGeometry::Unsupported { label, declared: d } = placed.geometry else {
            panic!("{:?}", placed.geometry);
        };
        assert_eq!(label, SOURCE_ONLY);
        declared.push(d.expect("a fingerprint"));
    }
    // Two CRSs declined are still two grids.
    assert_ne!(declared[0], declared[1]);
    // And each one's fingerprint is its size and tags, written out field by
    // field, so it is the same from one version of the crate to the next.
    let hex: Vec<String> = declared.into_iter().map(String::from).collect();
    assert_eq!(hex, ["ed191147c64aaef7", "9c8d048b0d852bb2"]);
}

#[test]
fn model_tags_without_a_crs_are_the_placements_error() {
    // A tie point and pixel scale, and no GeoKey directory to say in what CRS:
    // damaged, so placing the slice fails rather than guessing.
    let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
    entries.push(e(258, SHORT, &[8]));
    entries.push(e(
        33550,
        DOUBLE,
        &[1f64.to_bits(), 1f64.to_bits(), 0f64.to_bits()],
    ));
    entries.push(e(
        33922,
        DOUBLE,
        &[0u64, 0, 0, 10f64.to_bits(), 50f64.to_bits(), 0],
    ));
    let built = build(CLASSIC_LE, &[entries]);
    let arrays = open(&built.bytes);
    let err = slice_placement(&arrays, BAND_DATA, 1, 2).unwrap_err();
    assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err}");
    assert!(err.to_string().contains("no GeoKey directory"), "{err}");
}

#[test]
fn later_pages_are_image_n_and_overviews_are_no_arrays() {
    let s = CLASSIC_LE;
    let page = |width, height, subfile| {
        let mut entries = strip_image(s, width, height, width * height);
        entries.push(e(254, LONG, &[subfile]));
        entries.push(e(258, SHORT, &[8]));
        entries
    };
    let built = build(
        s,
        &[
            page(4, 2, 0),
            page(2, 1, 1), // an overview of the first page
            page(4, 3, 2), // a second page: as wide, taller
            page(4, 2, 2), // a third, the first's size
        ],
    );
    let arrays = open(&built.bytes);
    let group = arrays.group();
    let described: Vec<(&str, Vec<&str>)> = group
        .arrays
        .iter()
        .map(|a| {
            (
                a.name.as_str(),
                a.dimensions.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        described,
        [
            ("band_data", vec!["band", "y", "x"]),
            ("image_1", vec!["band", "y_1", "x"]),
            ("image_2", vec!["band", "y", "x"]),
        ]
    );
    assert_eq!(arrays.ifd("image_1").unwrap().index(), 2);
    assert_eq!(arrays.ifd("image_2").unwrap().index(), 3);
    assert_eq!(
        group
            .dimensions
            .iter()
            .map(|d| (d.name.as_str(), d.length))
            .collect::<Vec<_>>(),
        [("band", 1), ("y", 2), ("x", 4), ("y_1", 3)]
    );
    // Each page reads its own strip: the ramp from the data area's start.
    assert_eq!(
        arrays.read_region("image_1", &[0..1, 2..3, 0..2]).unwrap(),
        [Some(8.0), Some(9.0)]
    );

    // An array is found by the number its name spells (#2495): each listed
    // name finds its own array and IFD, and a name spelled otherwise finds
    // nothing, though `image_01` and `image_+1` parse to a listed number.
    for (i, listed) in group.arrays.iter().enumerate() {
        let found = arrays.array(&listed.name).expect("listed");
        assert!(std::ptr::eq(found, listed), "{}", listed.name);
        assert_eq!(arrays.ifd(&listed.name).unwrap().index(), [0, 2, 3][i]);
    }
    for name in [
        "image_0", "image_01", "image_+1", "image_3", "image_", "image_x", "band",
    ] {
        assert!(arrays.array(name).is_none(), "{name}");
        assert!(arrays.ifd(name).is_none(), "{name}");
    }
}

#[test]
fn imagery_and_damage_are_listed_with_the_refusal_a_read_gives() {
    let rgb = open(include_bytes!("fixtures/rgb_jpeg_ycbcr.tif"));
    let listed = rgb.undecodable();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, BAND_DATA);
    assert_eq!(listed[0].cause, LeftOutCause::imagery("YCbCr"));
    let read = rgb.read_region(BAND_DATA, &[0..1, 0..1, 0..1]).unwrap_err();
    assert_eq!(listed[0].reason, read.to_string());

    let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
    entries.push(e(258, SHORT, &[8]));
    entries.push(e(262, SHORT, &[7]));
    let damaged = open(&build(CLASSIC_LE, &[entries]).bytes);
    let listed = damaged.undecodable();
    assert_eq!(listed[0].cause, LeftOutCause::UnreadableMetadata);

    let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
    entries.push(e(258, SHORT, &[1]));
    let one_bit = open(&build(CLASSIC_LE, &[entries]).bytes);
    let listed = one_bit.undecodable();
    assert!(
        matches!(&listed[0].cause, LeftOutCause::UnsupportedDtype { dtype, .. } if dtype == "1-bit unsigned integer"),
        "{listed:?}"
    );
    assert!(matches!(
        one_bit.group().arrays[0].element_type,
        ElementType::Other(_)
    ));
}

/// Samples of a type the model doesn't name are named in TIFF's words, as
/// the type and in the refusal, not as Rust lists (#2470): a size or format
/// TIFF defines and this crate doesn't read, libtiff's complex formats, and
/// samples that differ. Each of the `SamplesPerPixel` samples takes its own
/// value with the crate's repair: a short list of one value gives the rest
/// that value, and extra values are ignored. A long list of types is cut
/// short.
#[test]
fn a_sample_type_this_crate_does_not_read_is_named_in_words() {
    let named = |samples: u64, bits: &[u64], formats: Option<&[u64]>| {
        let arrays = open(&sample_image(samples, bits, formats));
        let listed = arrays.undecodable();
        assert_eq!(listed.len(), 1, "{listed:?}");
        let LeftOutCause::UnsupportedDtype { dtype, .. } = &listed[0].cause else {
            panic!("{listed:?}");
        };
        assert_eq!(
            arrays.group().arrays[0].element_type,
            ElementType::Other(dtype.clone())
        );
        (dtype.clone(), listed[0].reason.clone())
    };
    let (twelve, reason) = named(1, &[12], None);
    assert_eq!(twelve, "12-bit unsigned integer");
    assert!(
        reason.contains("TIFF: 12-bit unsigned integer samples are not decoded;"),
        "{reason}"
    );
    assert_eq!(named(1, &[24], Some(&[3])).0, "24-bit floating point");
    assert_eq!(
        named(1, &[8], Some(&[4])).0,
        "8-bit data of undefined format"
    );
    assert_eq!(
        named(1, &[32], Some(&[5])).0,
        "32-bit complex signed integer (two 16-bit parts)"
    );
    assert_eq!(
        named(1, &[64], Some(&[6])).0,
        "64-bit complex floating point (two 32-bit parts)"
    );
    assert_eq!(
        named(1, &[33], Some(&[5])).0,
        "33-bit complex signed integer"
    );

    let (mixed, reason) = named(2, &[8, 16], Some(&[1, 2]));
    assert_eq!(
        mixed,
        "mixed samples: 8-bit unsigned integer, 16-bit signed integer"
    );
    assert!(
        reason.contains(
            "TIFF: mixed samples (8-bit unsigned integer, 16-bit signed integer) are not decoded;"
        ),
        "{reason}"
    );
    // One value stands for every sample; a type is named once.
    assert_eq!(
        named(3, &[8], Some(&[1, 2, 1])).0,
        "mixed samples: 8-bit unsigned integer, 8-bit signed integer"
    );
    // Fewer values than samples, all the same: the rest are that value.
    assert_eq!(
        named(3, &[8, 8], Some(&[1, 2, 1])).0,
        "mixed samples: 8-bit unsigned integer, 8-bit signed integer"
    );
    // More values than samples: the extra ones name no sample.
    assert_eq!(
        named(2, &[8, 16, 32], Some(&[1, 2, 3])).0,
        "mixed samples: 8-bit unsigned integer, 16-bit signed integer"
    );
    assert_eq!(
        named(5, &[8, 16, 32, 64, 8], Some(&[1, 1, 1, 1, 2])).0,
        "mixed samples: 8-bit unsigned integer, 16-bit unsigned integer, \
         32-bit unsigned integer, 64-bit unsigned integer, and 1 other type"
    );
    assert_eq!(
        named(6, &[8, 16, 32, 64, 8, 16], Some(&[1, 1, 1, 1, 2, 2])).0,
        "mixed samples: 8-bit unsigned integer, 16-bit unsigned integer, \
         32-bit unsigned integer, 64-bit unsigned integer, and 2 other types"
    );
}

/// A `BitsPerSample` or `SampleFormat` count other than 1 or
/// `SamplesPerPixel` is repaired, and the repair is listed
/// (#2470): values past the last sample are ignored, even one that would be
/// damage on a sample, and a short list whose values agree gives the rest
/// its value. One value for every sample, or one per sample, is no repair.
#[test]
fn a_per_sample_count_other_than_one_or_each_is_a_listed_repair() {
    let repairs = |tiff: &Tiff| -> Vec<(Option<u16>, Action, String)> {
        tiff.problems()
            .iter()
            .filter(|p| matches!(p.tag(), Some(258 | 339)))
            .map(|p| (p.tag(), p.action(), p.message().to_owned()))
            .collect()
    };
    let past = "the values past the last sample are ignored";
    for (bits, formats, tag, message) in [
        (
            &[8, 16][..],
            None,
            258,
            format!("BitsPerSample has 2 values for 1 sample; {past}"),
        ),
        (
            &[8, 0][..],
            None,
            258,
            format!("BitsPerSample has 2 values for 1 sample; {past}"),
        ),
        (
            &[8][..],
            Some(&[1, 3][..]),
            339,
            format!("SampleFormat has 2 values for 1 sample; {past}"),
        ),
        (
            &[8][..],
            Some(&[1, 7][..]),
            339,
            format!("SampleFormat has 2 values for 1 sample; {past}"),
        ),
    ] {
        let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
        entries.push(e(258, SHORT, bits));
        if let Some(formats) = formats {
            entries.push(e(339, SHORT, formats));
        }
        let bytes = build(CLASSIC_LE, &[entries]).bytes;
        let tiff = Tiff::read(&bytes).unwrap();
        assert_eq!(
            repairs(&tiff),
            [(Some(tag), Action::TagRepaired, message)],
            "{bits:?} {formats:?}"
        );
        let arrays = open(&bytes);
        assert_eq!(arrays.undecodable(), [], "{bits:?} {formats:?}");
        assert_eq!(arrays.group().arrays[0].element_type, ElementType::Uint(8));
        assert_eq!(
            arrays
                .read_region(BAND_DATA, &[0..1, 0..1, 0..1])
                .unwrap()
                .len(),
            1
        );
    }

    // A list longer than the samples whose first values differ: the extra
    // value is ignored, and the samples are mixed. libtiff refuses this
    // IFD, so the message credits it with nothing.
    let bytes = sample_image(2, &[8, 16, 32], None);
    assert_eq!(
        repairs(&Tiff::read(&bytes).unwrap()),
        [(
            Some(258),
            Action::TagRepaired,
            "BitsPerSample has 3 values for 2 samples; the values past the last sample are \
             ignored"
                .to_owned()
        )]
    );

    // A short list whose values agree: the rest are that value.
    let bytes = sample_image(3, &[8, 8], Some(&[1, 2, 1]));
    assert_eq!(
        repairs(&Tiff::read(&bytes).unwrap()),
        [(
            Some(258),
            Action::TagRepaired,
            "BitsPerSample has 2 values for 3 samples; the rest read as 8 (libtiff refuses \
             this)"
                .to_owned()
        )]
    );
    // One value for all, and one per sample, are no repair.
    for (bits, formats) in [
        (&[8][..], Some(&[1, 2, 1][..])),
        (&[8, 8, 16][..], Some(&[1][..])),
    ] {
        let bytes = sample_image(3, bits, formats);
        assert_eq!(repairs(&Tiff::read(&bytes).unwrap()), [], "{bits:?}");
    }
}

/// Damage is no type (#2470): a sample format no TIFF defines, a sample of
/// no bits, a tag with no values, or one with fewer values than samples that
/// differ (which libtiff refuses) is listed as metadata not read, and the
/// array's type says what the tags hold.
#[test]
fn damaged_sample_tags_are_unreadable_metadata_not_a_type() {
    for (samples, bits, formats, element, why) in [
        (
            1,
            &[8][..],
            Some(&[7][..]),
            "sample format 7",
            "sample format 7 is none",
        ),
        (
            1,
            &[8][..],
            Some(&[0][..]),
            "sample format 0",
            "sample format 0 is none",
        ),
        (
            2,
            &[8, 8][..],
            Some(&[1, 9][..]),
            "mixed samples: 8-bit unsigned integer, sample format 9",
            "sample format 9",
        ),
        (
            1,
            &[0][..],
            None,
            "0-bit unsigned integer",
            "a sample has 0 bits",
        ),
        (
            1,
            &[0][..],
            Some(&[5][..]),
            "0-bit complex signed integer",
            "a sample has 0 bits",
        ),
        (
            1,
            &[][..],
            None,
            "unstated sample type",
            "BitsPerSample has no values",
        ),
        (
            1,
            &[8][..],
            Some(&[][..]),
            "unstated sample type",
            "SampleFormat has no values",
        ),
        // Fewer values than samples, and they differ: no value is the rest's.
        (
            3,
            &[8, 16][..],
            Some(&[1][..]),
            "unstated sample type",
            "BitsPerSample has 2 values for 3 samples, and they differ",
        ),
        (
            3,
            &[8][..],
            Some(&[1, 2][..]),
            "unstated sample type",
            "SampleFormat has 2 values for 3 samples, and they differ",
        ),
    ] {
        let bytes = sample_image(samples, bits, formats);
        // Damage is no repair: nothing is listed against the tags.
        let tiff = Tiff::read(&bytes).unwrap();
        assert!(
            !tiff
                .problems()
                .iter()
                .any(|p| matches!(p.tag(), Some(258 | 339))),
            "{:?}",
            tiff.problems()
        );
        let arrays = open(&bytes);
        let listed = arrays.undecodable();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(
            listed[0].cause,
            LeftOutCause::UnreadableMetadata,
            "{listed:?}"
        );
        assert!(listed[0].reason.contains(why), "{listed:?}");
        assert_eq!(
            arrays.group().arrays[0].element_type,
            ElementType::Other(element.to_owned())
        );
    }
}

/// A one-row, four-pixel strip image of `samples` samples with these
/// `BitsPerSample` and, when given, `SampleFormat` values.
fn sample_image(samples: u64, bits: &[u64], formats: Option<&[u64]>) -> Vec<u8> {
    let mut entries = strip_image(CLASSIC_LE, 4, 1, 64);
    entries.push(e(258, SHORT, bits));
    entries.push(e(277, SHORT, &[samples]));
    if let Some(formats) = formats {
        entries.push(e(339, SHORT, formats));
    }
    build(CLASSIC_LE, &[entries]).bytes
}

/// A compression this build doesn't decode is named as data, beside the
/// refusal a read gives (#1136): one the crate names (`LZMA`), one it
/// doesn't know (`compression 40000`), and, without the `codecs` feature,
/// one it decodes only with the feature (`Deflate`). JPEG stays a refusal
/// of imagery, not of a codec.
#[test]
fn a_compression_this_build_does_not_decode_is_named() {
    let with = |compression: u64| {
        let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
        entries.push(e(258, SHORT, &[8]));
        entries.push(e(259, SHORT, &[compression]));
        open(&build(CLASSIC_LE, &[entries]).bytes)
    };
    let deflate = if cfg!(feature = "codecs") {
        None
    } else {
        Some("Deflate")
    };
    for (compression, codec) in [
        (34925, Some("LZMA")),
        (40000, Some("compression 40000")),
        (8, deflate),
        (1, None),
    ] {
        let arrays = with(compression);
        let listed = arrays.undecodable();
        let Some(codec) = codec else {
            assert!(listed.is_empty(), "{compression}: {listed:?}");
            continue;
        };
        assert_eq!(listed.len(), 1, "{compression}");
        assert_eq!(
            listed[0].cause,
            LeftOutCause::unsupported_codec(codec),
            "{compression}"
        );
        let read = arrays
            .read_region(&listed[0].name, &[0..1, 0..1, 0..1])
            .unwrap_err();
        assert_eq!(listed[0].reason, read.to_string(), "{compression}");
    }
    let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
    entries.push(e(258, SHORT, &[8]));
    entries.push(e(259, SHORT, &[7]));
    let jpeg = open(&build(CLASSIC_LE, &[entries]).bytes);
    assert_eq!(jpeg.undecodable()[0].cause, LeftOutCause::imagery("JPEG"));
}

/// Every kind of image is named by its kind in the code (#2389), so a host
/// says "a color image (RGB)" rather than "stored in a way Fieldglass doesn't
/// read". A transparency mask is no image: its one-bit samples are what is
/// refused.
#[test]
fn imagery_names_its_kind_in_the_code() {
    for (photometric, kind) in [
        (2, "RGB"),
        (3, "palette"),
        (5, "separated color"),
        (6, "YCbCr"),
        (8, "CIE L*a*b*"),
        (9, "CIE L*a*b*"),
        (10, "CIE L*a*b*"),
        (32844, "photometric interpretation 32844"),
    ] {
        let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
        entries.push(e(258, SHORT, &[8]));
        entries.push(e(262, SHORT, &[photometric]));
        let arrays = open(&build(CLASSIC_LE, &[entries]).bytes);
        let listed = arrays.undecodable();
        assert_eq!(listed.len(), 1, "{photometric}");
        assert_eq!(
            listed[0].cause,
            LeftOutCause::imagery(kind),
            "{photometric}: {}",
            listed[0].reason
        );
    }
    let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
    entries.push(e(258, SHORT, &[8]));
    entries.push(e(262, SHORT, &[4]));
    let mask = open(&build(CLASSIC_LE, &[entries]).bytes);
    assert!(
        mask.undecodable()
            .iter()
            .all(|l| !matches!(l.cause, LeftOutCause::Imagery { .. })),
        "{:?}",
        mask.undecodable()
    );
}

#[test]
fn a_name_that_is_no_array_is_refused() {
    let arrays = open(located("strips_le_f32").tif);
    for read in [
        arrays.read_region("image_1", &[0..1, 0..1, 0..1]),
        arrays.read_region_physical("image_1", &[0..1, 0..1, 0..1]),
    ] {
        assert!(matches!(read, Err(FieldglassError::Parse(_))), "{read:?}");
    }
    assert_eq!(arrays.unpacking("image_1", &[0..1, 0..1, 0..1]), None);
}

/// A no-data value an integer band can't hold masks nothing, as GDAL masks
/// nothing (`GDALNoDataMaskBand::IsNoDataInRange`): GDAL 3.12.2 reports
/// such a band's mask as all valid. Clamped, `-9999` on a `Byte` band would
/// mask every 0 and `300` every 255 (#1980). It is listed, naming the text and
/// the band's type (#2621). An unwritten block still reads
/// as the clamped value (`decode.rs`,
/// `an_unwritten_blocks_no_data_is_cast_as_gdal_casts_it`).
#[test]
fn a_no_data_outside_an_integer_bands_range_masks_nothing() {
    // A 4 x 1 strip over the test builder's ramp.
    let read = |bits: u64, format: u64, nodata: &str| {
        let mut entries = strip_image(CLASSIC_LE, 4, 1, 4 * bits / 8);
        entries.push(e(258, SHORT, &[bits]));
        entries.push(e(339, SHORT, &[format]));
        entries.push(text(42113, nodata));
        open(&build(CLASSIC_LE, &[entries]).bytes)
    };
    let (u8_, i8_) = ("8-bit unsigned integer", "8-bit signed integer");
    let (u16_, i16_) = ("16-bit unsigned integer", "16-bit signed integer");
    let (u32_, i32_) = ("32-bit unsigned integer", "32-bit signed integer");
    // The band, the text, the text as `found` gives it, and the band's type.
    for (bits, format, nodata, found, band) in [
        (8, 1, "-9999", "-9999", u8_),
        (8, 1, "-1", "-1", u8_),
        (8, 1, " -1", "-1", u8_),
        (8, 1, "-1 ", "-1", u8_),
        (8, 1, "300", "300", u8_),
        (8, 1, "+300", "+300", u8_),
        (8, 1, "256e0", "256e0", u8_),
        (8, 1, "-0.4", "-0.4", u8_),
        (8, 1, "255.6", "255.6", u8_),
        (8, 1, "-9999,5", "-9999,5", u8_),
        (8, 1, "nan", "nan", u8_),
        (8, 1, "1.#QNAN", "1.#QNAN", u8_),
        (8, 1, "inf", "inf", u8_),
        (8, 1, "-inf", "-inf", u8_),
        (8, 2, "128", "128", i8_),
        (8, 2, "-129", "-129", i8_),
        (16, 1, "-1", "-1", u16_),
        (16, 1, "65536", "65536", u16_),
        (16, 2, "40000", "40000", i16_),
        (16, 2, "70000", "70000", i16_),
        (16, 2, "-32768.5", "-32768.5", i16_),
        (16, 2, "nan", "nan", i16_),
        (32, 1, "-1", "-1", u32_),
        (32, 1, "4294967296", "4294967296", u32_),
        (32, 2, "3e9", "3e9", i32_),
        (32, 2, "-inf", "-inf", i32_),
    ] {
        let arrays = read(bits, format, nodata);
        let what = format!("{bits}-bit format {format}, {nodata:?}");
        assert_eq!(arrays.ifd(BAND_DATA).unwrap().nodata(), None, "{what}");
        let attributes = &arrays.group().arrays[0].attributes;
        assert!(attribute(attributes, "_FillValue").is_none(), "{what}");
        let region = [0..1, 0..1, 0..4];
        let raw = arrays.read_region(BAND_DATA, &region).unwrap();
        assert!(raw.iter().all(Option::is_some), "{what}");
        assert_eq!(
            arrays.read_region_physical(BAND_DATA, &region).unwrap(),
            raw,
            "{what}"
        );
        let findings = arrays.findings();
        let [finding] = findings.as_slice() else {
            panic!("{what}: {findings:?}");
        };
        assert_eq!(finding.rule().id(), "gdal.tiff.nodata", "{what}");
        assert_eq!(finding.action(), ReaderAction::Ignored, "{what}");
        assert_eq!(finding.object(), Some("tag 42113"), "{what}");
        assert_eq!(finding.found(), Some(found), "{what}");
        assert_eq!(finding.used(), None, "{what}");
        assert!(finding.byte_length().is_some(), "{what}");
        let said = format!(
            "tag 42113 gives the no-data value {nodata:?}, which the band's type, {band}, \
             cannot hold; no cells are masked by it"
        );
        assert!(
            finding.message().starts_with(&said),
            "{what}: {}",
            finding.message()
        );
    }
    // Nothing is said of an empty text, or of a NaN on a float band.
    for (bits, format, nodata) in [(8, 1, ""), (64, 3, "nan")] {
        let arrays = read(bits, format, nodata);
        let findings = arrays.findings();
        assert!(
            findings.is_empty(),
            "{bits} {format} {nodata:?}: {findings:?}"
        );
    }
    // In range, the edges among them, it masks the cast value.
    for (bits, format, nodata, cast) in [
        (8, 1, "2", SampleValue::U8(2)),
        (8, 1, "0", SampleValue::U8(0)),
        (8, 1, "255", SampleValue::U8(255)),
        (8, 1, "1.5", SampleValue::U8(2)),
        (8, 2, "-128", SampleValue::I8(-128)),
        (16, 1, "65535", SampleValue::U16(65_535)),
    ] {
        let arrays = read(bits, format, nodata);
        assert_eq!(
            arrays.ifd(BAND_DATA).unwrap().nodata(),
            Some(cast),
            "{nodata}"
        );
        let actions: Vec<_> = arrays.findings().iter().map(|f| f.action()).collect();
        let repaired = (nodata == "1.5").then_some(ReaderAction::Repaired);
        assert_eq!(actions, Vec::from_iter(repaired), "{nodata}");
    }
    let arrays = read(8, 1, "2");
    assert_eq!(
        arrays
            .read_region_physical(BAND_DATA, &[0..1, 0..1, 0..4])
            .unwrap(),
        [Some(0.0), Some(1.0), None, Some(3.0)]
    );
}

/// An integer band's no-data with a fraction masks the value rounded, which
/// an unwritten block reads as, and the value truncated, which GDAL's mask
/// band hides (`gdalnodatamaskband.cpp` compares against
/// `static_cast<T>(nodata)`), and the repair is listed (#1980).
#[test]
fn a_fractional_no_data_on_an_integer_band_masks_rounded_and_truncated() {
    let read = |bits: u64, format: u64, nodata: &str| {
        let mut entries = strip_image(CLASSIC_LE, 4, 1, 4 * bits / 8);
        entries.push(e(258, SHORT, &[bits]));
        entries.push(e(339, SHORT, &[format]));
        entries.push(text(42113, nodata));
        build(CLASSIC_LE, &[entries]).bytes
    };
    for (bits, format, nodata, rounded, truncated) in [
        (16, 2, "-9999.5", -10_000.0, Some(-9999.0)),
        (8, 1, "254.6", 255.0, Some(254.0)),
        (8, 1, ".5", 1.0, Some(0.0)),
        (8, 1, "1.5", 2.0, Some(1.0)),
        (16, 2, "-2,5", -3.0, Some(-2.0)),
        (8, 1, "2", 2.0, None),
        (8, 1, "2.0", 2.0, None),
    ] {
        let bytes = read(bits, format, nodata);
        let arrays = open(&bytes);
        let attributes = &arrays.group().arrays[0].attributes;
        assert_eq!(
            attribute(attributes, "_FillValue").and_then(AttributeValue::number),
            Some(rounded),
            "{nodata}"
        );
        assert_eq!(
            attribute(attributes, "missing_value").map(AttributeValue::numbers),
            truncated.as_ref().map(std::slice::from_ref),
            "{nodata}"
        );
        let tiff = Tiff::read(&bytes).unwrap();
        let said: Vec<_> = tiff
            .problems()
            .iter()
            .filter(|p| p.tag() == Some(42113))
            .collect();
        match truncated {
            Some(truncated) => {
                assert_eq!(said.len(), 1, "{nodata}: {said:?}");
                assert_eq!(said[0].action(), Action::TagRepaired);
                let message = said[0].message();
                assert!(
                    message.contains(&format!("both {rounded} (rounded"))
                        && message.contains(&format!("and {truncated} (truncated")),
                    "{message}"
                );
            }
            None => assert!(said.is_empty(), "{nodata}: {said:?}"),
        }
    }
    // Over the builder's ramp, 0 to 3: `.5` masks 1 and 0.
    let arrays = open(&read(8, 1, ".5"));
    assert_eq!(
        arrays
            .read_region_physical(BAND_DATA, &[0..1, 0..1, 0..4])
            .unwrap(),
        [None, None, Some(2.0), Some(3.0)]
    );
}

/// A no-data text of a megabyte is read in time in proportion to it: the
/// longest number at its front is found in one pass, not by parsing every
/// shorter prefix (#1980). Parsed prefix by prefix it took 147 s in a
/// test build; in one pass, under a second.
///
/// Timed as a scaling: a text eight times as long is read in under 24 times
/// the time. Prefix by prefix is quadratic, which is 64.
#[test]
fn a_no_data_of_a_megabyte_is_read_quickly() {
    let file_of = |digits: usize| {
        // Digits, then a run GDAL's span takes in but no number continues into.
        let nodata = format!("{}{}", "1".repeat(digits), "-1".repeat(digits / 2));
        let mut entries = strip_image(CLASSIC_LE, 1, 1, 8);
        entries.push(e(258, SHORT, &[64]));
        entries.push(e(339, SHORT, &[3]));
        entries.push(text(42113, &nodata));
        build(CLASSIC_LE, &[entries]).bytes
    };
    let read = |bytes: &[u8]| {
        let arrays = open(bytes);
        arrays.ifd(BAND_DATA).unwrap().nodata()
    };
    let (small, big) = (file_of(62_500), file_of(500_000));
    for bytes in [&small, &big] {
        assert_eq!(read(bytes), Some(SampleValue::F64(f64::INFINITY)));
    }
    let (small, big) = alternating(9, 36, || read(&small), || read(&big));
    assert_scales_linearly("a no-data text", 8, small, big);
}

/// GDAL reads a no-data text with `CPLAtofM`: a comma before any point is
/// the decimal mark, and Windows' `1.#QNAN` is NaN (#1980).
#[test]
fn a_no_data_is_read_as_cpl_atof_m_reads_it() {
    let read = |bits: u64, format: u64, nodata: &str| {
        let mut entries = strip_image(CLASSIC_LE, 1, 1, bits / 8);
        entries.push(e(258, SHORT, &[bits]));
        entries.push(e(339, SHORT, &[format]));
        entries.push(text(42113, nodata));
        open(&build(CLASSIC_LE, &[entries]).bytes)
            .ifd(BAND_DATA)
            .unwrap()
            .nodata()
    };
    assert_eq!(read(64, 3, "-9999,5"), Some(SampleValue::F64(-9999.5)));
    assert_eq!(read(64, 3, "1.5,2"), Some(SampleValue::F64(1.5)));
    assert_eq!(read(16, 2, "-2,5"), Some(SampleValue::I16(-3)));
    for text in ["1.#QNAN", "-1.#IND", "nan"] {
        assert!(
            matches!(read(32, 3, text), Some(SampleValue::F32(v)) if v.is_nan()),
            "{text}"
        );
    }
    assert_eq!(
        read(64, 3, "-1.#INF"),
        Some(SampleValue::F64(f64::NEG_INFINITY))
    );
}

/// The three faults GDAL's XML parser reads past are read past here too,
/// and each is listed as repaired (#1980).
#[test]
fn gdal_metadata_gdal_reads_past_is_read_and_listed_as_repaired() {
    for (metadata, note) in [
        (
            r#"<GDALMetadata><Item name="S" sample="0" role="scale">2</item></GDALMetadata>"#,
            "another case",
        ),
        (
            r#"<GDALMetadata><Item name=S sample=0 role=scale>2</Item></GDALMetadata>"#,
            "no quotes",
        ),
        (
            r#"<GDALMetadata><Item name="S" sample="0" role="scale">2</Item></GDALMetadata>junk"#,
            "outside the root",
        ),
    ] {
        let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
        entries.push(e(258, SHORT, &[8]));
        entries.push(text(42112, metadata));
        let built = build(CLASSIC_LE, &[entries]);
        let tiff = Tiff::read(&built.bytes).unwrap();
        assert_eq!(tiff.ifds()[0].band_metadata(0).scale(), Some(2.0), "{note}");
        let repaired: Vec<_> = tiff
            .problems()
            .iter()
            .filter(|p| p.tag() == Some(42112))
            .collect();
        assert_eq!(repaired.len(), 1, "{note}: {repaired:?}");
        assert_eq!(repaired[0].action(), Action::TagRepaired, "{note}");
        assert!(
            repaired[0].message().contains(note),
            "{note}: {}",
            repaired[0]
        );
    }
}

/// An image of 65,535 bands, each with its own scale in `GDAL_METADATA`
/// (3.6 MB of it), opens in time in proportion to its bands: the band
/// metadata is kept by band, not searched band by band (#1980). Searched,
/// it took 42 s in a test build (8 s optimized); kept by band, under 1 s.
///
/// Timed as a scaling: eight times the bands open in under 24 times the
/// time. Searched band by band is quadratic, which is 64.
#[test]
fn an_image_of_every_band_a_tiff_may_hold_opens_quickly() {
    let file_of = |bands: u64| {
        let mut metadata = String::from("<GDALMetadata>");
        for b in 0..bands {
            metadata.push_str(&format!(
                r#"<Item name="SCALE" sample="{b}" role="scale">{}</Item>"#,
                b + 1
            ));
        }
        metadata.push_str("</GDALMetadata>");
        let entries = vec![
            e(256, LONG, &[1]),
            e(257, LONG, &[1]),
            e(258, SHORT, &[8]),
            e(277, SHORT, &[bands]),
            // An unwritten strip.
            e(273, LONG, &[0]),
            e(279, LONG, &[0]),
            text(42112, &metadata),
        ];
        build(CLASSIC_LE, &[entries]).bytes
    };
    let check = |bytes: &[u8], bands: u64| {
        let arrays = open(bytes);
        let ifd = arrays.ifd(BAND_DATA).unwrap();
        assert_eq!(u64::from(ifd.samples_per_pixel()), bands);
        assert_eq!(
            ifd.band_metadata(u16::try_from(bands - 1).unwrap()).scale(),
            Some(bands as f64)
        );
        // Every band differs, so no one rule covers two of them.
        assert_eq!(arrays.unpacking(BAND_DATA, &[0..bands, 0..1, 0..1]), None);
        assert_eq!(
            arrays
                .unpacking(BAND_DATA, &[7..8, 0..1, 0..1])
                .map(|r| r.scale()),
            Some(8.0)
        );
    };
    let (small, big) = (file_of(8_191), file_of(65_535));
    assert!(big.len() > 3_500_000, "{}", big.len());
    check(&small, 8_191);
    check(&big, 65_535);
    let (small, big) = alternating(9, 36, || open(&small), || open(&big));
    assert_scales_linearly("the bands of an image", 8, small, big);
}

/// A `GDAL_NODATA` text GDAL reads as other than it states is listed as a
/// repair, naming the text and the value masked, and that value is masked as
/// GDAL 3.12.2 masks it (#2621).
#[test]
fn a_no_data_read_as_other_than_stated_names_the_value_masked() {
    let number = "which GDAL does not read whole as a number";
    let as_written =
        |band: &str| format!("which the band's type, {band}, does not read as written");
    let (f64_, f32_, f16_) = (
        as_written("64-bit floating point"),
        as_written("32-bit floating point"),
        as_written("16-bit floating point"),
    );
    let (u8_, u64_, i64_) = (
        as_written("8-bit unsigned integer"),
        as_written("64-bit unsigned integer"),
        as_written("64-bit signed integer"),
    );
    let max = "18446744073709551615";
    let comma = "whose comma GDAL reads as a decimal mark, not between thousands";
    // `strtoll` and `strtoull` stop at the comma instead.
    let stops = "which GDAL reads only up to its comma, not across thousands";
    // The band, the text, why it is listed, and the value masked.
    let cases: &[(u64, u64, &str, &str, &str)] = &[
        (64, 3, "abc", number, "0"),
        (64, 3, "-nan", number, "0"),
        (64, 3, "-nan(ind)", number, "0"),
        (64, 3, "nanx", number, "NaN"),
        (64, 3, "infx", number, "inf"),
        (64, 3, "1.#QNAN1", number, "NaN"),
        (64, 3, "+-5", number, "-5"),
        (64, 3, "- 5", number, "0"),
        (64, 3, "0x10", number, "0"),
        (64, 3, "1e", number, "1"),
        (64, 3, "1.000,5", number, "1"),
        (64, 3, "1,000", comma, "1"),
        (64, 3, "-9,999", comma, "-9.999"),
        (32, 3, "1,500", comma, "1.5"),
        (16, 3, "1,000", comma, "1"),
        (8, 1, "1,000", comma, "1"),
        (64, 1, "1,000", stops, "1"),
        (64, 1, "\x0b1,000", stops, "1"),
        // Not a whole part and three digits, so not thousands.
        (64, 3, "x,000", number, "0"),
        (64, 3, "1.5,000", number, "1.5"),
        (64, 1, "1,500", stops, "1"),
        (64, 2, "-9,999", stops, "-9"),
        (64, 3, "\x0b5", number, "0"),
        (64, 3, "  ", number, "0"),
        (64, 3, "1e400", &f64_, "inf"),
        (64, 3, "1e-400", &f64_, "0"),
        (32, 3, "1e40", &f32_, "inf"),
        (32, 3, "-1e40", &f32_, "-inf"),
        (32, 3, "3.5e38", &f32_, "inf"),
        (32, 3, "1e-50", &f32_, "0"),
        (16, 3, "abc", number, "0"),
        (16, 3, "nanx", number, "NaN"),
        (16, 3, "1e-400", &f16_, "0"),
        (8, 1, "abc", number, "0"),
        (8, 1, "0x10", number, "0"),
        (8, 1, "5abc", number, "5"),
        (8, 1, "  ", number, "0"),
        // Space GDAL does not skip stays in `found`, where it is the cause.
        (8, 1, "\u{a0}5", number, "0"),
        (8, 1, "\u{2003}5", number, "0"),
        (8, 1, "\x0b5", number, "0"),
        (8, 1, "\x0c5", number, "0"),
        (8, 1, "5\u{a0}", number, "5"),
        (64, 1, "\u{2003}5", number, "0"),
        (8, 1, "0.2", &u8_, "0"),
        (8, 1, "2.4", &u8_, "2"),
        (8, 1, "1e-50", &u8_, "0"),
        (8, 1, "1e-400", &u8_, "0"),
        (64, 1, "abc", number, "0"),
        (64, 1, "+", number, "0"),
        (64, 1, "  ", number, "0"),
        (64, 1, "0ex", number, "0"),
        (64, 1, "0x10", number, "0"),
        (64, 1, "+-7", number, "0"),
        (64, 1, "1e", number, "1"),
        // No-break space is no space to `strtoull`, which GDAL reads with.
        (64, 1, "\u{a0}7", number, "0"),
        (64, 1, "-1", &u64_, max),
        (64, 1, "-18446744073709551615", &u64_, "1"),
        // Past 2^64 `strtoull` overflows to the largest value, sign or not.
        (64, 1, "-18446744073709551616", &u64_, max),
        (64, 1, "-99999999999999999999", &u64_, max),
        (64, 1, "18446744073709551616", &u64_, max),
        (64, 1, "nan", &u64_, "0"),
        (64, 1, "inf", &u64_, "0"),
        (64, 1, "1e40", &u64_, "1"),
        (64, 1, "10e-1", &u64_, "10"),
        (64, 1, "1.9", &u64_, "1"),
        (64, 1, "1,5", &u64_, "1"),
        (64, 1, "5,0", &u64_, "5"),
        (64, 1, "0,000", &u64_, "0"),
        (64, 2, "-5,0", &i64_, "-5"),
        (64, 1, ".5", &u64_, "0"),
        (64, 2, "1e3", &i64_, "1"),
        (64, 2, "99999999999999999999", &i64_, "9223372036854775807"),
        (64, 2, "-9223372036854775809", &i64_, "-9223372036854775808"),
        (64, 2, "nan", &i64_, "0"),
    ];
    for &(bits, format, nodata, why, masked) in cases {
        let what = format!("{bits}-bit format {format}, {nodata:?}");
        let arrays = no_data_band(bits, format, nodata);
        let findings = arrays.findings();
        let [finding] = findings.as_slice() else {
            panic!("{what}: {findings:?}");
        };
        assert_eq!(finding.rule().id(), "gdal.tiff.nodata", "{what}");
        assert_eq!(finding.action(), ReaderAction::Repaired, "{what}");
        assert_eq!(finding.used(), Some(masked), "{what}");
        // Only what GDAL skips is left off: C's white space on a 64-bit
        // band, and `CPLAtofM`'s four characters on any other.
        let skipped: &[char] = if bits == 64 && format != 3 {
            &[' ', '\t', '\n', '\x0b', '\x0c', '\r']
        } else {
            &[' ', '\t', '\n', '\r']
        };
        let trimmed = nodata.trim_matches(skipped);
        let found = if trimmed.is_empty() {
            "blank text".to_owned()
        } else {
            fieldglass_core::bare_text(trimmed)
        };
        assert_eq!(finding.found(), Some(found.as_str()), "{what}");
        assert_eq!(
            finding.message(),
            format!(
                "tag 42113 gives the no-data value {nodata:?}, {why}; {masked} is masked, as \
                 GDAL reads it"
            ),
            "{what}"
        );
    }
}

/// A text that states the value GDAL reads from it lists nothing, however it
/// is written. A float band's rounding to its own precision is not a
/// difference, and a comma is GDAL's decimal mark on any band but a 64-bit
/// integer one, where `strtoll` and `strtoull` stop at it.
#[test]
fn a_no_data_read_as_stated_lists_nothing() {
    for (bits, format, nodata) in [
        (64, 3, "NaN"),
        (64, 3, "+inf"),
        (64, 3, "-Infinity"),
        (64, 3, "1.#QNAN000"),
        (64, 3, "-1.#IND"),
        (64, 3, "1.#INF"),
        (64, 3, "-1.#INF "),
        (64, 3, "-9999,5"),
        (64, 3, "0,5"),
        (64, 3, "0,500"),
        (64, 3, "00,500"),
        (64, 3, "12,34"),
        (64, 3, "1,5e1"),
        (64, 3, "1,0000"),
        (64, 3, "1."),
        (64, 3, " 5\x0b"),
        (64, 3, "-0.0"),
        (32, 3, "0.1"),
        (32, 3, "16777217"),
        (32, 3, "-3.4028234663853e+38"),
        (16, 3, "-10000"),
        (8, 1, "+7"),
        (8, 1, "007 "),
        (8, 1, "2.0"),
        (8, 1, "0e5"),
        (64, 1, "+7"),
        (64, 1, "007"),
        (64, 1, "5.0"),
        (64, 1, "7e+0"),
        (64, 1, "0e5"),
        (64, 1, "-0"),
        (64, 1, "\x0b7\n"),
        (64, 1, "18446744073709551615"),
        (64, 2, " -42"),
        (64, 2, "-9223372036854775808"),
        (64, 2, "9007199254740993"),
    ] {
        let findings = no_data_band(bits, format, nodata).findings();
        assert!(
            findings.is_empty(),
            "{bits} {format} {nodata:?}: {findings:?}"
        );
    }
}

/// The value named is the value the mask hides, and no other.
#[test]
fn a_misread_no_data_masks_the_value_it_names() {
    for (bits, format, nodata, masked, kept) in [
        (8, 1, "abc", 0u64, 1u64),
        (8, 1, "2.4", 2, 3),
        (64, 1, "-1", u64::MAX, 1),
        (64, 1, "-18446744073709551616", u64::MAX, 1),
        (64, 1, "1e40", 1, 0),
        (64, 2, "99999999999999999999", i64::MAX as u64, 1),
        (32, 3, "1e40", f32::INFINITY.to_bits().into(), 0),
    ] {
        let width = usize::try_from(bits / 8).unwrap();
        let mut entries = strip_image(CLASSIC_LE, 2, 1, 2 * bits / 8);
        entries.push(e(258, SHORT, &[bits]));
        entries.push(e(339, SHORT, &[format]));
        entries.push(text(42113, nodata));
        let mut bytes = build(CLASSIC_LE, &[entries]).bytes;
        let at = usize::try_from(data(false)).unwrap();
        bytes[at..at + width].copy_from_slice(&masked.to_le_bytes()[..width]);
        bytes[at + width..at + 2 * width].copy_from_slice(&kept.to_le_bytes()[..width]);
        let cells = open(&bytes)
            .read_region_physical(BAND_DATA, &[0..1, 0..1, 0..2])
            .unwrap();
        assert_eq!(cells[0], None, "{nodata}");
        assert!(cells[1].is_some(), "{nodata}");
    }
}

/// A 4 x 1 strip with a `GDAL_NODATA`.
fn no_data_band(bits: u64, format: u64, nodata: &str) -> GeoTiffArrays<Vec<u8>> {
    let mut entries = strip_image(CLASSIC_LE, 4, 1, 4 * bits / 8);
    entries.push(e(258, SHORT, &[bits]));
    entries.push(e(339, SHORT, &[format]));
    entries.push(text(42113, nodata));
    open(&build(CLASSIC_LE, &[entries]).bytes)
}

/// A comma between thousands is said in whichever finding the text gets.
#[test]
fn a_comma_between_thousands_is_named_in_the_repair_or_refusal_it_comes_with() {
    let clause = "; its comma is read as a decimal mark, not between thousands";
    for (bits, format, nodata, action) in [
        (8, 1, "1,500", ReaderAction::Repaired),
        (16, 2, "-9,999", ReaderAction::Repaired),
        (16, 3, "1,001", ReaderAction::Repaired),
        (8, 1, "-9,999", ReaderAction::Ignored),
    ] {
        let findings = no_data_band(bits, format, nodata).findings();
        let [finding] = findings.as_slice() else {
            panic!("{nodata}: {findings:?}");
        };
        assert_eq!(finding.action(), action, "{nodata}");
        assert!(finding.message().ends_with(clause), "{}", finding.message());
    }
    // No clause on a text without one.
    for nodata in ["1.5", "-1", "1,5"] {
        let findings = no_data_band(8, 1, nodata).findings();
        assert!(!findings[0].message().contains("thousands"), "{nodata}");
    }
}

/// A long text is quoted by its start and its length, in every finding that
/// quotes one, so that findings do not grow with the file's text.
#[test]
fn a_long_text_is_quoted_by_its_start() {
    let long = |start: &str, fill: &str| format!("{start}{}", fill.repeat(5000));
    let metadata = |value: &str| {
        let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
        entries.push(e(258, SHORT, &[8]));
        entries.push(text(
            42112,
            &format!(
                "<GDALMetadata><Item name=\"SCALE\" sample=\"0\" role=\"scale\">{value}\
                 </Item></GDALMetadata>"
            ),
        ));
        open(&build(CLASSIC_LE, &[entries]).bytes)
    };
    for (what, arrays, value) in [
        ("out of range", long("", "9"), None),
        ("not a number", long("5", "\x01"), None),
        ("fraction", long("2.5", "x"), None),
        ("half", long("0.1", "x"), None),
        ("scale", long("5", "x"), Some(())),
    ]
    .map(|(what, value, scale)| {
        let arrays = match (what, scale) {
            (_, Some(())) => metadata(&value),
            ("half", _) => no_data_band(16, 3, &value),
            _ => no_data_band(8, 1, &value),
        };
        (what, arrays, value)
    }) {
        let findings = arrays.findings();
        let [finding] = findings.as_slice() else {
            panic!("{what}: {findings:?}");
        };
        let length = format!("... ({} bytes)", value.len());
        let found = finding.found().unwrap();
        assert!(found.ends_with(&length), "{what}: {found}");
        // 64 characters, each at most six escaped.
        assert!(found.len() <= 64 * 6 + 24, "{what}: {found}");
        assert!(finding.message().contains(&length), "{what}");
        assert!(finding.message().len() < 700, "{what}");
    }
    // One past 64 characters is cut.
    let past = "5".to_owned() + &"x".repeat(64);
    let findings = no_data_band(8, 1, &past).findings();
    let cut = format!("{}... (65 bytes)", &past[..64]);
    assert_eq!(findings[0].found(), Some(cut.as_str()));
    // A text of 64 characters is quoted whole.
    let whole = "5".to_owned() + &"x".repeat(63);
    let findings = no_data_band(8, 1, &whole).findings();
    assert_eq!(findings[0].found(), Some(whole.as_str()));
}

/// An item whose `sample` is not wholly the band it states is applied to
/// the band GDAL's `atoi` reads, and listed; one that names no band of the
/// image is skipped, as GDAL skips it, and listed (#2641). Each case is the
/// one rasterio 1.5.2 (GDAL 3.12.2) reads from a two-band file.
#[test]
fn a_sample_not_read_as_the_band_it_states_is_listed() {
    let misread = "which GDAL does not read whole as a number";
    let read = |items: &str| {
        let mut entries = strip_image(CLASSIC_LE, 4, 1, 8);
        entries.push(e(258, SHORT, &[8, 8]));
        entries.push(e(277, SHORT, &[2]));
        entries.push(text(
            42112,
            &format!("<GDALMetadata>{items}</GDALMetadata>"),
        ));
        open(&build(CLASSIC_LE, &[entries]).bytes)
    };
    let item = |sample: &str, role: &str, value: &str| {
        format!("<Item name=\"{role}\" sample=\"{sample}\" role=\"{role}\">{value}</Item>")
    };
    let scales = |arrays: &GeoTiffArrays<Vec<u8>>| {
        let ifd = arrays.ifd(BAND_DATA).unwrap();
        (ifd.band_metadata(0).scale(), ifd.band_metadata(1).scale())
    };
    // Read as stated: a band, another spelling of it, or the dataset.
    for sample in [
        "1", " 1", "+1", "01", "1.0", "1e0", " 1 ", "\t1", "&#32;1", "0", "-0", "-1",
    ] {
        let arrays = read(&item(sample, "scale", "3"));
        let want = match sample {
            "0" | "-0" => (Some(3.0), None),
            "-1" => (None, None),
            _ => (None, Some(3.0)),
        };
        assert_eq!(scales(&arrays), want, "{sample:?}");
        let findings = arrays.findings();
        assert!(findings.is_empty(), "{sample:?}: {findings:?}");
    }
    // Not wholly a number: applied to the band GDAL reads, and repaired.
    for (sample, band, want) in [
        ("x", 0, (Some(3.0), None)),
        ("", 0, (Some(3.0), None)),
        ("+-1", 0, (Some(3.0), None)),
        ("0x1", 0, (Some(3.0), None)),
        ("\u{a0}1", 0, (Some(3.0), None)),
        ("1.9", 1, (None, Some(3.0))),
        ("1abc", 1, (None, Some(3.0))),
        // `atoi` stops at a comma, which is no decimal mark to it.
        ("1,000", 1, (None, Some(3.0))),
        ("1,0", 1, (None, Some(3.0))),
        ("0,000", 0, (Some(3.0), None)),
    ] {
        let arrays = read(&item(sample, "scale", "3"));
        assert_eq!(scales(&arrays), want, "{sample:?}");
        let findings = arrays.findings();
        let [finding] = findings.as_slice() else {
            panic!("{sample:?}: {findings:?}");
        };
        assert_eq!(finding.rule().id(), "gdal.tiff.metadata");
        assert_eq!(finding.action(), ReaderAction::Repaired);
        assert_eq!(finding.object(), Some("tag 42112"));
        let bare = if sample.is_empty() {
            "an empty string"
        } else {
            sample
        };
        assert_eq!(finding.found(), Some(bare));
        assert_eq!(finding.used(), Some(band.to_string().as_str()));
        assert_eq!(
            finding.message(),
            format!(
                "tag 42112 gives a scale to sample {sample:?}, {misread}; sample {band} is \
                 given it, as GDAL reads it"
            )
        );
    }
    // Naming no band: skipped, as GDAL skips it, or past a C int, which
    // GDAL wraps.
    for (sample, why) in [
        (
            "2",
            ", and the image has 2 samples; no sample is given it, as GDAL gives none".to_owned(),
        ),
        (
            "99",
            ", and the image has 2 samples; no sample is given it, as GDAL gives none".to_owned(),
        ),
        (
            "-2",
            ", and the image has 2 samples; no sample is given it, as GDAL gives none".to_owned(),
        ),
        (
            "65536",
            ", and the image has 2 samples; no sample is given it, as GDAL gives none".to_owned(),
        ),
        (
            "99x",
            format!(
                ", {misread}; GDAL reads it as 99, and the image has 2 samples, so no sample is given it"
            ),
        ),
        (
            "-1.5",
            format!(", {misread}; GDAL reads it as -1, the dataset, so no sample is given it"),
        ),
        (
            "-1x",
            format!(", {misread}; GDAL reads it as -1, the dataset, so no sample is given it"),
        ),
        (
            "-1,0",
            format!(", {misread}; GDAL reads it as -1, the dataset, so no sample is given it"),
        ),
        (
            "4294967296",
            ", which is past a C int; no sample is given it, where GDAL wraps it to 0".to_owned(),
        ),
        (
            "-4294967295",
            ", which is past a C int; no sample is given it, where GDAL wraps it to 1".to_owned(),
        ),
        // `strtol` saturates at a 64-bit `long`, whose low 32 bits are the
        // band: `i64::MIN`'s are 0, one above it 1.
        (
            "-99999999999999999999",
            ", which is past a C int; no sample is given it, where GDAL wraps it to 0".to_owned(),
        ),
        (
            "-9223372036854775808",
            ", which is past a C int; no sample is given it, where GDAL wraps it to 0".to_owned(),
        ),
        (
            "-9223372036854775807",
            ", which is past a C int; no sample is given it, where GDAL wraps it to 1".to_owned(),
        ),
        // GDAL gives these no band either.
        (
            "4294967298",
            ", which is past a C int; no sample is given it, as GDAL gives none, wrapping it \
             to 2"
                .to_owned(),
        ),
        (
            "2147483648",
            ", which is past a C int; no sample is given it, as GDAL gives none, wrapping it \
             to -2147483648"
                .to_owned(),
        ),
        (
            "-2147483649",
            ", which is past a C int; no sample is given it, as GDAL gives none, wrapping it \
             to 2147483647"
                .to_owned(),
        ),
        (
            "99999999999999999999",
            ", which is past a C int; no sample is given it, as GDAL gives none, wrapping it \
             to -1, the dataset"
                .to_owned(),
        ),
    ] {
        let arrays = read(&item(sample, "scale", "3"));
        assert_eq!(scales(&arrays), (None, None), "{sample:?}");
        let findings = arrays.findings();
        let [finding] = findings.as_slice() else {
            panic!("{sample:?}: {findings:?}");
        };
        assert_eq!(finding.rule().id(), "gdal.tiff.metadata");
        assert_eq!(finding.action(), ReaderAction::Ignored);
        assert_eq!(finding.found(), Some(sample));
        assert_eq!(finding.used(), None);
        assert_eq!(
            finding.message(),
            format!("tag 42112 gives a scale to sample {sample:?}{why}")
        );
    }
    // Every role read is said in its own words; a role not read is not.
    for (role, what) in [
        ("offset", "an offset"),
        ("unittype", "units"),
        ("description", "a description"),
    ] {
        let findings = read(&item("x", role, "3")).findings();
        let [finding] = findings.as_slice() else {
            panic!("{role}: {findings:?}");
        };
        assert!(
            finding
                .message()
                .starts_with(&format!("tag 42112 gives {what} to sample \"x\", ")),
            "{role}: {finding:?}"
        );
    }
    assert!(
        read(&item("x", "colorinterp", "Gray"))
            .findings()
            .is_empty()
    );
    assert!(
        read(&item("99", "colorinterp", "Gray"))
            .findings()
            .is_empty()
    );
    // A later item for the same band and role replaces the misplaced one,
    // which then has nothing to say; one for another role does not.
    let later = item("x", "scale", "3") + &item("0", "scale", "5");
    let arrays = read(&later);
    assert_eq!(scales(&arrays), (Some(5.0), None));
    assert!(arrays.findings().is_empty());
    let earlier = item("0", "scale", "5") + &item("x", "scale", "3") + &item("0", "offset", "1");
    let arrays = read(&earlier);
    assert_eq!(scales(&arrays), (Some(3.0), None));
    assert_eq!(arrays.findings().len(), 1);
    // A misread sample and a misread scale on one item are two findings.
    let both = read(&item("x", "scale", "abc")).findings();
    let found: Vec<_> = both.iter().map(|f| f.found().unwrap().to_owned()).collect();
    assert_eq!(found, ["abc", "x"]);
    // Past the cap, each is counted, and the ones kept are the first found,
    // in full.
    let cap = fieldglass_core::FINDINGS_PER_RULE;
    let many = item("0", "scale", "abc") + &item("99", "scale", "3").repeat(cap + 20);
    // One band is one sample.
    let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
    entries.push(e(258, SHORT, &[8]));
    entries.push(text(
        42112,
        &format!("<GDALMetadata>{}</GDALMetadata>", item("1", "scale", "3")),
    ));
    let findings = open(&build(CLASSIC_LE, &[entries]).bytes).findings();
    assert_eq!(
        findings[0].message(),
        "tag 42112 gives a scale to sample \"1\", and the image has 1 sample; no sample is \
         given it, as GDAL gives none"
    );
    let findings = read(&many).findings();
    assert_eq!(findings.len(), cap);
    assert_eq!(findings[0].found(), Some("abc"));
    for finding in &findings[1..] {
        assert_eq!(
            finding.message(),
            "tag 42112 gives a scale to sample \"99\", and the image has 2 samples; no \
             sample is given it, as GDAL gives none"
        );
    }
    let unlisted: u64 = findings.iter().map(|f| f.unlisted()).sum();
    assert_eq!(unlisted, 21);
}

/// `SCALE` and `OFFSET` read as other than stated are listed, each naming
/// the value used, which is the one rasterio 1.5.2 (GDAL 3.12.2) reports in
/// `scales` and `offsets` for the same text.
#[test]
fn a_scale_or_offset_read_as_other_than_stated_is_listed() {
    let number = "which GDAL does not read whole as a number";
    let range = "which a double does not hold";
    let comma = "whose comma GDAL reads as a decimal mark, not between thousands";
    let read = |items: &str| {
        let mut entries = strip_image(CLASSIC_LE, 4, 1, 4);
        entries.push(e(258, SHORT, &[8]));
        entries.push(text(
            42112,
            &format!("<GDALMetadata>{items}</GDALMetadata>"),
        ));
        open(&build(CLASSIC_LE, &[entries]).bytes)
    };
    let item = |role: &str, value: &str| {
        format!("<Item name=\"{role}\" sample=\"0\" role=\"{role}\">{value}</Item>")
    };
    for (value, why, gdal) in [
        ("abc", number, 0.0),
        ("0x10", number, 0.0),
        ("5abc", number, 5.0),
        ("+-2", number, -2.0),
        ("++3", number, 0.0),
        ("1e", number, 1.0),
        ("1.5,2", number, 1.5),
        ("1,000,000", number, 1.0),
        ("1e400", range, f64::INFINITY),
        ("-1e400", range, f64::NEG_INFINITY),
        ("1e-400", range, 0.0),
        ("1,000", comma, 1.0),
        ("-9,999", comma, -9.999),
    ] {
        for role in ["scale", "offset"] {
            let arrays = read(&item(role, value));
            let meta = arrays.ifd(BAND_DATA).unwrap().band_metadata(0);
            let read_as = if role == "scale" {
                meta.scale()
            } else {
                meta.offset()
            };
            assert_eq!(read_as, Some(gdal), "{role} {value}");
            let findings = arrays.findings();
            let [finding] = findings.as_slice() else {
                panic!("{role} {value}: {findings:?}");
            };
            assert_eq!(finding.rule().id(), "gdal.tiff.metadata");
            assert_eq!(finding.action(), ReaderAction::Repaired);
            assert_eq!(finding.object(), Some("tag 42112"));
            assert_eq!(finding.found(), Some(value));
            assert_eq!(finding.used(), Some(gdal.to_string().as_str()));
            assert_eq!(
                finding.message(),
                format!(
                    "tag 42112 gives sample 0 the {role} {value:?}, {why}; {gdal} is used, as \
                     GDAL reads it"
                )
            );
        }
    }
    for value in [
        "0,01", "2.5", " 3 ", "  7", "nan", "inf", "-inf", "0,500", "-0",
    ] {
        let findings = read(&item("scale", value)).findings();
        assert!(findings.is_empty(), "{value}: {findings:?}");
    }
    // The last item for a band and role is the one read, so only it counts.
    let later = item("scale", "abc") + &item("scale", "2") + &item("offset", "3");
    assert!(read(&later).findings().is_empty());
    let both = item("offset", "x") + &item("scale", "2") + &item("scale", "y");
    let used: Vec<_> = read(&both)
        .findings()
        .iter()
        .map(|f| f.found().unwrap().to_owned())
        .collect();
    assert_eq!(used, ["y", "x"]);
}

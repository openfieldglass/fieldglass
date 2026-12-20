//! The GeoKey directory and the CRS it states, on files built key by key
//! (#1979): every refusal says whether the file is damaged
//! ([`FieldglassError::Parse`]) or valid and not placed
//! ([`FieldglassError::UnsupportedSection`]), per #1061's rule, and names
//! what it refuses. The GDAL-written files are `crs_placement.rs`'s; these
//! are the cases GDAL does not write, or writes only one way.

mod common;

use common::*;
use fieldglass_geotiff::{Action, FieldglassError, GeoKeyValue, GridGeometry, Tiff};

/// A key's value as the builder lays it out.
enum K {
    S(u16),
    D(f64),
    A(&'static str),
}

use K::{A, D, S};

/// The model tags of a file.
enum Model {
    /// A tie point at the raster origin and a pixel scale.
    Tie([f64; 2], [f64; 2]),
    /// Tie points only, as ground control points.
    TiePointsOnly,
    /// A pixel scale with no tie point.
    ScaleOnly,
    None,
}

const W: u64 = 4;
const H: u64 = 4;

/// A 4 x 4 one-strip file with these GeoKeys and model tags. `raw` replaces
/// the key directory with these values, to state what `keys` can't.
fn build_file(keys: &[(u16, K)], model: Model, raw: Option<&[u16]>) -> Vec<u8> {
    let mut dir: Vec<u16> = vec![1, 1, 0, keys.len() as u16];
    let mut doubles: Vec<f64> = Vec::new();
    let mut ascii = String::new();
    for (id, value) in keys {
        match value {
            S(v) => dir.extend([*id, 0, 1, *v]),
            D(v) => {
                dir.extend([*id, 34736, 1, doubles.len() as u16]);
                doubles.push(*v);
            }
            A(text) => {
                let with_bar = format!("{text}|");
                dir.extend([*id, 34737, with_bar.len() as u16, ascii.len() as u16]);
                ascii.push_str(&with_bar);
            }
        }
    }
    let dir = raw.map_or(dir, <[u16]>::to_vec);
    let mut entries = strip_image(CLASSIC_LE, W, H, W * H);
    let bits = |v: &[f64]| v.iter().map(|d| d.to_bits()).collect::<Vec<u64>>();
    match model {
        Model::Tie(origin, scale) => {
            entries.push(e(33550, DOUBLE, &bits(&[scale[0], scale[1], 0.0])));
            entries.push(e(
                33922,
                DOUBLE,
                &bits(&[0.0, 0.0, 0.0, origin[0], origin[1], 0.0]),
            ));
        }
        Model::TiePointsOnly => entries.push(e(
            33922,
            DOUBLE,
            &bits(&[
                0.0, 0.0, 0.0, 10.0, 50.0, 0.0, 3.0, 3.0, 0.0, 13.0, 47.0, 0.0,
            ]),
        )),
        Model::ScaleOnly => entries.push(e(33550, DOUBLE, &bits(&[1.0, 1.0, 0.0]))),
        Model::None => {}
    }
    if !keys.is_empty() || raw.is_some() {
        let values: Vec<u64> = dir.iter().map(|&v| u64::from(v)).collect();
        entries.push(e(34735, SHORT, &values));
    }
    if !doubles.is_empty() {
        entries.push(e(34736, DOUBLE, &bits(&doubles)));
    }
    if !ascii.is_empty() {
        entries.push(text(34737, &ascii));
    }
    entries.sort_by_key(|entry| entry.tag);
    build(CLASSIC_LE, &[entries]).bytes
}

fn geometry(bytes: &[u8]) -> Result<Option<GridGeometry>, FieldglassError> {
    Tiff::read(bytes).expect("the TIFF reads").ifds()[0].grid_geometry()
}

fn placed(keys: &[(u16, K)], model: Model) -> GridGeometry {
    geometry(&build_file(keys, model, None))
        .unwrap_or_else(|e| panic!("{e}"))
        .expect("placed")
}

/// The refusal's text, checked to be damage or not as `damaged` says, and
/// located at the IFD.
fn refusal(bytes: &[u8], damaged: bool) -> String {
    let err = geometry(bytes).expect_err("refused");
    assert!(err.location().is_some(), "{err:?} has no location");
    match (err.kind(), damaged) {
        (FieldglassError::Parse(m), true) | (FieldglassError::UnsupportedSection(m), false) => {
            m.clone()
        }
        _ => panic!(
            "expected {}, got {err:?}",
            if damaged {
                "Parse"
            } else {
                "UnsupportedSection"
            }
        ),
    }
}

fn refused(keys: &[(u16, K)], model: Model, damaged: bool, says: &str) {
    let message = refusal(&build_file(keys, model, None), damaged);
    assert!(message.contains(says), "{message:?} does not say {says:?}");
}

/// UTM zone 33N by EPSG code, 10 km pixels.
const UTM: Model = Model::Tie([300_000.0, 5_600_000.0], [10_000.0, 10_000.0]);
/// One-degree pixels from 10 E, 50 N.
const LATLON: Model = Model::Tie([10.0, 50.0], [1.0, 1.0]);

fn projected() -> (u16, K) {
    (1024, S(1))
}

fn geographic() -> (u16, K) {
    (1024, S(2))
}

fn close(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
}

#[test]
fn a_file_with_no_model_tags_has_nothing_to_place() {
    assert_eq!(geometry(&build_file(&[], Model::None, None)).unwrap(), None);
    // A CRS alone says nothing about where the pixels are.
    let keys = [geographic(), (2048, S(4326))];
    assert_eq!(
        geometry(&build_file(&keys, Model::None, None)).unwrap(),
        None
    );
}

#[test]
fn an_epsg_code_is_placed_from_the_table_and_a_utm_zone_by_formula() {
    let g = placed(&[projected(), (3072, S(32633))], UTM);
    assert_eq!(g.kind(), "transverse_mercator");
    // UTM 33N's central meridian is 15 E: the formula, not a neighbor zone.
    let (_, lon) = g.forward(0, 0).unwrap();
    assert!((12.0..13.0).contains(&lon), "{lon}");
    // The same zone in the south, 10 000 km false northing.
    let south = placed(
        &[projected(), (3072, S(32733))],
        Model::Tie([300_000.0, 5_600_000.0], [10_000.0, 10_000.0]),
    );
    let (lat, _) = south.forward(0, 0).unwrap();
    assert!((-40.0..-39.0).contains(&lat), "{lat}");
    // A user-defined CRS that names the UTM conversion: 16133 is 33S.
    let by_conversion = placed(
        &[
            projected(),
            (3072, S(32767)),
            (2048, S(4326)),
            (3074, S(16133)),
        ],
        Model::Tie([300_000.0, 5_600_000.0], [10_000.0, 10_000.0]),
    );
    assert_eq!(by_conversion, south);
}

#[test]
fn a_code_the_table_does_not_hold_is_refused_naming_it() {
    // EPSG:4035, a deprecated sphere whose axes are in a sexagesimal unit, is
    // left out of the table rather than listed in degrees.
    refused(&[geographic(), (2048, S(4035))], LATLON, false, "EPSG:4035");
    // CH1903+ / LV95 and NTF (Paris): real, valid, not in the table.
    refused(&[projected(), (3072, S(2056))], UTM, false, "EPSG:2056");
    refused(&[geographic(), (2048, S(4807))], LATLON, false, "EPSG:4807");
    refused(
        &[
            projected(),
            (3072, S(32767)),
            (2048, S(4326)),
            (3074, S(19914)),
        ],
        UTM,
        false,
        "the projection EPSG:19914",
    );
    refused(
        &[geographic(), (2048, S(32767)), (2050, S(6807))],
        LATLON,
        false,
        "datum EPSG:6807",
    );
    refused(
        &[geographic(), (2048, S(32767)), (2056, S(7099))],
        LATLON,
        false,
        "ellipsoid EPSG:7099",
    );
}

#[test]
fn a_prime_meridian_other_than_greenwich_is_refused_naming_it() {
    // By code, on a user-defined geographic CRS.
    refused(
        &[
            geographic(),
            (2048, S(32767)),
            (2056, S(7030)),
            (2051, S(8903)),
        ],
        LATLON,
        false,
        "Paris meridian (EPSG:8903, 2.33722917 degrees east of Greenwich)",
    );
    // By longitude.
    refused(
        &[
            geographic(),
            (2048, S(32767)),
            (2056, S(7030)),
            (2061, D(2.5969213)),
        ],
        LATLON,
        false,
        "prime meridian 2.5969213",
    );
    // On the base of a projected CRS stated by code: the keys still count.
    refused(
        &[projected(), (3072, S(32633)), (2051, S(8903))],
        UTM,
        false,
        "Paris",
    );
    // User-defined with no longitude is damage.
    refused(
        &[
            geographic(),
            (2048, S(32767)),
            (2056, S(7030)),
            (2051, S(32767)),
        ],
        LATLON,
        true,
        "PrimeMeridianLongitudeGeoKey",
    );
    // Greenwich, by code or by a zero longitude, is placed.
    for pm in [(2051, S(8901)), (2061, D(0.0))] {
        let g = placed(
            &[geographic(), (2048, S(32767)), (2056, S(7030)), pm],
            LATLON,
        );
        assert_eq!(g.forward(0, 0), Some((49.5, 10.5)));
    }
}

#[test]
fn a_user_defined_unit_scales_the_model_coordinates() {
    let tm = |unit: (u16, K), extra: Option<(u16, K)>, fe: f64, scale: f64, x0: f64| {
        let mut keys = vec![
            projected(),
            (3072, S(32767)),
            (2048, S(4269)),
            (3075, S(1)),
            (3081, D(0.0)),
            (3080, D(-93.0)),
            (3092, D(0.9996)),
            (3082, D(fe)),
            (3083, D(0.0)),
            unit,
        ];
        keys.extend(extra);
        placed(
            &keys,
            Model::Tie(
                [x0, 16_000_000.0 * scale],
                [30_000.0 * scale, 30_000.0 * scale],
            ),
        )
    };
    let foot = 0.3048;
    let us_foot = 1200.0 / 3937.0;
    let in_m = tm((3076, S(9001)), None, 500_000.0, 1.0, 400_000.0);
    // International feet, by code and as a user-defined size in metres.
    let ft = tm(
        (3076, S(9002)),
        None,
        500_000.0 / foot,
        1.0 / foot,
        400_000.0 / foot,
    );
    let ft_size = tm(
        (3076, S(32767)),
        Some((3077, D(foot))),
        500_000.0 / foot,
        1.0 / foot,
        400_000.0 / foot,
    );
    // US survey feet.
    let us = tm(
        (3076, S(9003)),
        None,
        500_000.0 / us_foot,
        1.0 / us_foot,
        400_000.0 / us_foot,
    );
    for (i, j) in [(0, 0), (3, 3)] {
        let m = in_m.forward(i, j).unwrap();
        for (name, g) in [("ft", &ft), ("ft size", &ft_size), ("us ft", &us)] {
            let got = g.forward(i, j).unwrap();
            assert!(close(m, got), "{name} ({i}, {j}): {got:?} vs {m:?}");
        }
    }
    // A unit code the table does not hold, or a size that is missing.
    refused(
        &[projected(), (3072, S(32633)), (3076, S(9999))],
        UTM,
        false,
        "linear unit EPSG:9999",
    );
    refused(
        &[projected(), (3072, S(32633)), (3076, S(32767))],
        UTM,
        true,
        "ProjLinearUnitSizeGeoKey",
    );
    // An angle where a length belongs is damage.
    refused(
        &[projected(), (3072, S(32633)), (3076, S(9102))],
        UTM,
        true,
        "not a length",
    );
}

#[test]
fn an_angular_unit_converts_coordinates_and_parameters_to_degrees() {
    // Model coordinates in grads: 10 grads is 9 degrees.
    let grads = |unit: Vec<(u16, K)>| {
        let mut keys = vec![geographic(), (2048, S(4326))];
        keys.extend(unit);
        placed(&keys, Model::Tie([10.0, 50.0], [1.0, 1.0]))
    };
    let by_code = grads(vec![(2054, S(9105))]);
    let by_size = grads(vec![
        (2054, S(32767)),
        (2055, D(std::f64::consts::PI / 200.0)),
    ]);
    let (lat, lon) = by_code.forward(0, 0).unwrap();
    assert!(close((lat, lon), (49.5 * 0.9, 10.5 * 0.9)), "{lat} {lon}");
    assert!(close(
        by_size.forward(3, 3).unwrap(),
        by_code.forward(3, 3).unwrap()
    ));
    // A user-defined projection's angles are in the same unit: a central
    // meridian of -100 grads is 90 W.
    let tm = |unit: u16, lon: f64| {
        placed(
            &[
                projected(),
                (3072, S(32767)),
                (2048, S(32767)),
                (2056, S(7030)),
                (2054, S(unit)),
                (3075, S(1)),
                (3081, D(0.0)),
                (3080, D(lon)),
                (3092, D(1.0)),
            ],
            Model::Tie([-100_000.0, 100_000.0], [50_000.0, 50_000.0]),
        )
    };
    assert!(close(
        tm(9105, -100.0).forward(2, 2).unwrap(),
        tm(9102, -90.0).forward(2, 2).unwrap()
    ));
    // A sexagesimal unit is no scale.
    refused(
        &[geographic(), (2048, S(4326)), (2054, S(9110))],
        LATLON,
        false,
        "angular unit EPSG:9110",
    );
}

#[test]
fn a_latitude_past_a_pole_in_the_keys_is_damage() {
    let user = |method: u16, rest: Vec<(u16, K)>| {
        let mut keys = vec![
            projected(),
            (3072, S(32767)),
            (2048, S(32767)),
            (2056, S(7048)),
            (3075, S(method)),
        ];
        keys.extend(rest);
        keys
    };
    let t = Model::Tie([0.0, 0.0], [1000.0, 1000.0]);
    refused(
        &user(1, vec![(3081, D(95.0)), (3080, D(0.0)), (3092, D(1.0))]),
        t,
        true,
        "latitude of origin of 95",
    );
    refused(
        &user(10, vec![(3089, D(-95.0)), (3088, D(0.0))]),
        Model::Tie([0.0, 0.0], [1000.0, 1000.0]),
        true,
        "latitude of center of -95",
    );
    refused(
        &user(7, vec![(3078, D(90.0)), (3080, D(0.0))]),
        Model::Tie([0.0, 0.0], [1000.0, 1000.0]),
        true,
        "on the pole",
    );
}

#[test]
fn a_damaged_directory_is_parse_and_an_unknown_version_unsupported() {
    let base = [geographic(), (2048, S(4326))];
    let damaged = |raw: &[u16], says: &str| {
        let bytes = build_file(&base, LATLON, Some(raw));
        let message = refusal(&bytes, true);
        assert!(message.contains(says), "{message:?} does not say {says:?}");
        let tiff = Tiff::read(&bytes[..]).unwrap();
        assert!(matches!(
            tiff.ifds()[0].geo_keys().unwrap_err().kind(),
            FieldglassError::Parse(_)
        ));
    };
    damaged(&[1, 1], "fewer than its four-value header");
    damaged(&[1, 1, 0, 2, 1024, 0, 1, 2], "counts 2 keys and holds 1");
    damaged(
        &[1, 1, 0, 2, 1024, 0, 1, 2, 1024, 0, 1, 2],
        "GTModelTypeGeoKey is stored twice",
    );
    damaged(
        &[1, 1, 0, 1, 1024, 0, 2, 2],
        "states 2 values in its own entry",
    );
    damaged(
        &[1, 1, 0, 1, 2057, 34736, 1, 0],
        "in GeoDoubleParamsTag, which the IFD does not have",
    );
    damaged(
        &[1, 1, 0, 1, 2048, 34735, 2, 7],
        "runs past the end of the GeoKey directory",
    );
    damaged(&[1, 1, 0, 1, 2048, 33550, 1, 0], "tag 33550");
    // The control: the same layout, undamaged, is placed.
    let bytes = build_file(
        &[],
        LATLON,
        Some(&[1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326]),
    );
    assert!(geometry(&bytes).unwrap().is_some());
}

#[test]
fn a_value_past_its_parameter_tag_is_damage() {
    // A double index past `GeoDoubleParamsTag`, and text past the ASCII tag.
    let mut keys = vec![geographic(), (2048, S(32767)), (2057, D(6_371_000.0))];
    keys.push((2058, D(6_371_000.0)));
    let good = build_file(&keys, LATLON, None);
    assert!(geometry(&good).unwrap().is_some());
    let raw = [
        1, 1, 0, 3, 1024, 0, 1, 2, 2048, 0, 1, 32767, 2057, 34736, 1, 5,
    ];
    let message = refusal(&build_file(&keys, LATLON, Some(&raw)), true);
    assert!(
        message.contains("runs past the end of GeoDoubleParamsTag"),
        "{message}"
    );
    let keys = [geographic(), (2048, S(4326)), (1026, A("a citation"))];
    let raw = [
        1, 1, 0, 3, 1024, 0, 1, 2, 2048, 0, 1, 4326, 1026, 34737, 40, 0,
    ];
    let message = refusal(&build_file(&keys, LATLON, Some(&raw)), true);
    assert!(message.contains("GeoAsciiParamsTag"), "{message}");
}

#[test]
fn a_directory_version_other_than_1_is_valid_and_not_read() {
    let bytes = build_file(
        &[],
        LATLON,
        Some(&[2, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326]),
    );
    let message = refusal(&bytes, false);
    assert!(message.contains("version 2"), "{message}");
}

/// Version 0 is no version of the directory, so the file is damaged
/// (#2260).
#[test]
fn a_directory_version_of_0_is_damaged() {
    let bytes = build_file(
        &[],
        LATLON,
        Some(&[0, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326]),
    );
    let message = refusal(&bytes, true);
    assert!(message.contains("version 0"), "{message}");
}

#[test]
fn the_keys_are_read_with_their_values() {
    let bytes = build_file(
        &[
            geographic(),
            (1026, A("WGS 84 lat/lon")),
            (2048, S(4326)),
            (2057, D(6_378_137.0)),
        ],
        LATLON,
        None,
    );
    let tiff = Tiff::read(&bytes[..]).unwrap();
    let keys = tiff.ifds()[0].geo_keys().unwrap().unwrap();
    assert_eq!(keys.version(), [1, 1, 0]);
    assert_eq!(keys.keys().len(), 4);
    assert_eq!(keys.get(1024), Some(&GeoKeyValue::Short(2)));
    assert_eq!(
        keys.get(1026),
        Some(&GeoKeyValue::Ascii("WGS 84 lat/lon".into()))
    );
    assert_eq!(
        keys.get(2057),
        Some(&GeoKeyValue::Doubles(vec![6_378_137.0]))
    );
    assert_eq!(keys.get(3072), None);
}

#[test]
fn a_model_type_or_raster_type_geotiff_does_not_define_is_damage() {
    refused(
        &[(1024, S(5)), (2048, S(4326))],
        LATLON,
        true,
        "GTModelTypeGeoKey is 5",
    );
    refused(&[(1024, S(3))], LATLON, false, "geocentric");
    refused(
        &[(1024, S(32767))],
        LATLON,
        false,
        "user-defined model type",
    );
    refused(&[(1025, S(1))], LATLON, true, "no model type and no CRS");
    refused(
        &[geographic(), (2048, S(4326)), (1025, S(3))],
        LATLON,
        true,
        "GTRasterTypeGeoKey is 3",
    );
    // No model type, and a CRS: read as that CRS says, as libgeotiff does.
    let g = placed(&[(2048, S(4326))], LATLON);
    assert_eq!(g.kind(), "latlon");
}

#[test]
fn model_tags_without_a_crs_or_an_anchor_are_damage_and_tie_points_alone_unsupported() {
    refused(&[], LATLON, true, "no GeoKey directory");
    refused(
        &[geographic(), (2048, S(4326))],
        Model::ScaleOnly,
        true,
        "without a ModelTiepointTag",
    );
    refused(
        &[geographic(), (2048, S(4326))],
        Model::TiePointsOnly,
        false,
        "ground control points",
    );
}

/// GeoTIFF 1.1 Annex B.6: a negative ScaleY is a raster whose rows run
/// north. GDAL reads it as north-up unless `GTIFF_HONOUR_NEGATIVE_SCALEY` is
/// set, "contrary to the GeoTIFF specification" in the warning it prints; the crate
/// follows the specification. A known divergence, in the fixtures' NOTICE.
#[test]
fn a_negative_pixel_height_runs_north_as_the_specification_says() {
    let g = placed(
        &[geographic(), (2048, S(4326))],
        Model::Tie([10.0, 40.0], [1.0, -1.0]),
    );
    assert_eq!(g.forward(0, 0), Some((40.5, 10.5)));
    assert_eq!(g.forward(0, 3), Some((43.5, 10.5)));
}

#[test]
fn a_user_defined_projection_needs_its_parameters_and_a_method_it_has() {
    let base = |method: u16| {
        vec![
            projected(),
            (3072, S(32767)),
            (2048, S(4326)),
            (3075, S(method)),
        ]
    };
    // No central meridian.
    let mut keys = base(1);
    keys.extend([(3081, D(0.0)), (3092, D(0.9996))]);
    refused(&keys, UTM, true, "has no ProjNatOriginLongGeoKey");
    refused(&base(11), UTM, false, "Albers equal-area");
    refused(&base(99), UTM, false, "coordinate transformation 99");
    refused(
        &[projected(), (3072, S(32767)), (2048, S(4326))],
        UTM,
        true,
        "no ProjMethodGeoKey",
    );
    // A polar stereographic true at 70 N and also scaled is not one form.
    let mut keys = base(15);
    keys[2] = (2048, S(4047));
    keys.extend([(3081, D(70.0)), (3095, D(-45.0)), (3092, D(0.98))]);
    refused(&keys, UTM, false, "also scaled by 0.98");
    // Mercator off the equator.
    let mut keys = base(7);
    keys[2] = (2048, S(4047));
    keys.extend([(3081, D(10.0)), (3080, D(0.0)), (3092, D(1.0))]);
    refused(&keys, UTM, false, "off the equator");
}

#[test]
fn an_ellipsoid_needs_a_second_axis_or_flattening() {
    refused(
        &[geographic(), (2048, S(32767)), (2057, D(6_378_137.0))],
        LATLON,
        true,
        "neither a semi-minor axis nor an inverse flattening",
    );
    refused(
        &[geographic(), (2048, S(32767))],
        LATLON,
        true,
        "states no datum, ellipsoid or axes",
    );
    // A semi-major axis that repeats the code's is the code's figure.
    let g = placed(
        &[
            geographic(),
            (2048, S(32767)),
            (2056, S(7030)),
            (2057, D(6_378_137.0)),
        ],
        LATLON,
    );
    assert_eq!(g.kind(), "latlon");
}

/// OGC 19-008r4 requirement 7.3 defines `GTRasterTypeGeoKey` 0 (undefined)
/// and 32767 (user-defined) as well as 1 and 2. Neither says where a pixel's
/// coordinates fall, so both are the Annex B.2.2 default, PixelIsArea, as
/// GDAL reads them.
#[test]
fn an_undefined_or_user_defined_raster_type_is_pixel_is_area() {
    let area = placed(&[geographic(), (2048, S(4326)), (1025, S(1))], LATLON);
    for value in [0, 32767] {
        let g = placed(&[geographic(), (2048, S(4326)), (1025, S(value))], LATLON);
        assert_eq!(g, area, "GTRasterTypeGeoKey {value}");
    }
    let point = placed(&[geographic(), (2048, S(4326)), (1025, S(2))], LATLON);
    assert_ne!(point, area);
}

/// Requirement 8.1: `GTModelTypeGeoKey` 0 is undefined. The file is valid
/// and says nothing of its model space, so it is not placed, and not damage.
#[test]
fn an_undefined_model_type_is_valid_and_not_placed() {
    refused(
        &[(1024, S(0)), (2048, S(4326))],
        LATLON,
        false,
        "the model CRS is undefined (GTModelTypeGeoKey 0)",
    );
}

/// `GeoAsciiParamsTag` is indexed by byte. A citation in Latin-1, whose é is
/// one byte and not UTF-8, must move no other key's text, and a key that
/// starts right after that byte must read.
#[test]
fn ascii_values_are_sliced_by_byte_before_they_are_decoded() {
    // "R\xE9seau|UTM|": GTCitation at 0..7, PCSCitation at 7..11, and
    // GeogCitation over "seau|", starting just past the é.
    let ascii: &[u8] = b"R\xE9seau|UTM|";
    let dir: Vec<u16> = vec![
        1, 1, 0, 5, //
        1024, 0, 1, 2, //
        1026, 34737, 7, 0, //
        2048, 0, 1, 4326, //
        2049, 34737, 5, 2, //
        3073, 34737, 4, 7,
    ];
    let mut entries = strip_image(CLASSIC_LE, W, H, W * H);
    let bits = |v: &[f64]| v.iter().map(|d| d.to_bits()).collect::<Vec<u64>>();
    entries.push(e(33550, DOUBLE, &bits(&[1.0, 1.0, 0.0])));
    entries.push(e(33922, DOUBLE, &bits(&[0.0, 0.0, 0.0, 10.0, 50.0, 0.0])));
    let dir: Vec<u64> = dir.into_iter().map(u64::from).collect();
    entries.push(e(34735, SHORT, &dir));
    let mut text: Vec<u64> = ascii.iter().map(|&b| u64::from(b)).collect();
    text.push(0);
    entries.push(e(34737, ASCII, &text));
    let bytes = build(CLASSIC_LE, &[entries]).bytes;
    let tiff = Tiff::read(&bytes[..]).unwrap();
    let keys = tiff.ifds()[0].geo_keys().unwrap().unwrap();
    assert_eq!(
        keys.get(1026),
        Some(&GeoKeyValue::Ascii("R\u{FFFD}seau".into()))
    );
    assert_eq!(keys.get(2049), Some(&GeoKeyValue::Ascii("seau".into())));
    assert_eq!(keys.get(3073), Some(&GeoKeyValue::Ascii("UTM".into())));
    assert!(tiff.ifds()[0].grid_geometry().unwrap().is_some());
}

/// Keys out of ascending order are read, as libgeotiff reads them; a key
/// stored twice is damage wherever the two copies are, and finding it costs
/// a sort, not a scan per key.
#[test]
fn keys_in_any_order_are_read_and_a_repeat_anywhere_is_damage() {
    let in_order = [1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326];
    let reversed = [1, 1, 0, 2, 2048, 0, 1, 4326, 1024, 0, 1, 2];
    let a = geometry(&build_file(&[], LATLON, Some(&in_order))).unwrap();
    let b = geometry(&build_file(&[], LATLON, Some(&reversed))).unwrap();
    assert!(a.is_some());
    assert_eq!(a, b);
    // Read as written, and said: GeoTIFF 1.1 asks for ascending keys.
    let said = |dir: &[u16]| -> Vec<(Action, &'static str)> {
        Tiff::read(&build_file(&[], LATLON, Some(dir))[..])
            .unwrap()
            .problems()
            .iter()
            .map(|p| (p.action(), p.rule().id()))
            .collect()
    };
    assert_eq!(said(&in_order), []);
    assert_eq!(
        said(&reversed),
        [(Action::ReadAsWritten, "geotiff.geokey.order")]
    );
    // The most keys a directory can count, 65 535, in descending order: all
    // distinct, then the same with the last id repeating the first. A scan
    // per key compares about two billion pairs on the distinct one (6 s in a
    // debug build); a sort takes milliseconds. Only the read is timed, and as
    // a scaling: eight times the keys read in under 24 times the time (a sort
    // is n log n, which measures about 10 here). A scan per key is quadratic,
    // which is 64.
    let directory = |n: u16, repeat: bool| {
        let mut dir: Vec<u16> = vec![1, 1, 0, n];
        for k in 0..n {
            let id = if repeat && k == n - 1 {
                u16::MAX
            } else {
                u16::MAX - k
            };
            dir.extend([id, 0, 1, 0]);
        }
        build_file(&[], LATLON, Some(&dir))
    };
    for repeat in [false, true] {
        let (small, big) = (directory(8191, repeat), directory(u16::MAX, repeat));
        let (small, big) = (
            Tiff::read(&small[..]).unwrap(),
            Tiff::read(&big[..]).unwrap(),
        );
        for (tiff, n) in [(&small, 8191u16), (&big, u16::MAX)] {
            match (repeat, tiff.ifds()[0].geo_keys()) {
                (false, Ok(Some(keys))) => assert_eq!(keys.keys().len(), usize::from(n)),
                (true, Err(err)) => assert!(
                    matches!(err.kind(), FieldglassError::Parse(m) if m.contains("is stored twice")),
                    "{err:?}"
                ),
                (repeat, other) => panic!("repeat {repeat}: {other:?}"),
            }
        }
        let (small, big) = alternating(
            9,
            36,
            || small.ifds()[0].geo_keys(),
            || big.ifds()[0].geo_keys(),
        );
        assert_scales_linearly(&format!("repeat {repeat}"), 8, small, big);
    }
}

/// A user-defined polar stereographic whose latitude of origin is π/2
/// radians or 100 grads misses 90 by rounding once it is in degrees, and
/// is on the pole all the same.
#[test]
fn a_pole_stated_in_radians_or_grads_is_the_pole() {
    let polar = |unit: u16, pole: f64| {
        placed(
            &[
                projected(),
                (3072, S(32767)),
                (2048, S(32767)),
                (2056, S(32767)),
                (2057, D(6_371_229.0)),
                (2058, D(6_371_229.0)),
                (2054, S(unit)),
                (3075, S(15)),
                (3081, D(pole)),
                (3095, D(0.0)),
                (3092, D(0.97)),
            ],
            Model::Tie([-200_000.0, 200_000.0], [100_000.0, 100_000.0]),
        )
    };
    let degrees = polar(9102, 90.0);
    for (unit, pole) in [(9101, std::f64::consts::FRAC_PI_2), (9105, 100.0)] {
        let g = polar(unit, pole);
        for (i, j) in [(0, 0), (2, 2), (3, 1)] {
            let (got, want) = (g.forward(i, j).unwrap(), degrees.forward(i, j).unwrap());
            assert!(
                close(got, want),
                "unit {unit} ({i}, {j}): {got:?} vs {want:?}"
            );
        }
    }
    // A Lambert azimuthal centered on the pole: the latitude reaches core's
    // constructor unsnapped, and core snaps it.
    let laea = |unit: u16, pole: f64| {
        placed(
            &[
                projected(),
                (3072, S(32767)),
                (2048, S(32767)),
                (2056, S(7048)),
                (2054, S(unit)),
                (3075, S(10)),
                (3089, D(pole)),
                (3088, D(0.0)),
            ],
            Model::Tie([-200_000.0, 200_000.0], [100_000.0, 100_000.0]),
        )
    };
    let degrees = laea(9102, 90.0);
    for (unit, pole) in [(9101, std::f64::consts::FRAC_PI_2), (9105, 100.0)] {
        let g = laea(unit, pole);
        for (i, j) in [(0, 0), (2, 2), (3, 1)] {
            let (got, want) = (g.forward(i, j).unwrap(), degrees.forward(i, j).unwrap());
            assert!(
                close(got, want),
                "unit {unit} ({i}, {j}): {got:?} vs {want:?}"
            );
        }
    }
}

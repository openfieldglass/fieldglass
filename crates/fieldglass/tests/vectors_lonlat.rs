//! Arrows from two fields over an optional third, as one `Session` operation
//! (#2201): the alignment checks, the component frame and the pairing, in
//! the order the Node addon asked them before it bound this.
//!
//! The oracle for a grid-relative pair is the Lambert conformal convergence
//! angle, not the renderer's own reading of the grid. On a Lambert conformal
//! grid the grid's `+y` at longitude `λ` leans from true north by
//! `n · (λ − λ0)`, with `n` the cone constant of the two standard parallels
//! (Snyder, *Map Projections: A Working Manual*, eq. 15-3), which is how
//! NCEP's `wgrib2 -new_grid_winds earth` turns HRRR's winds. The renderer
//! reads the same angle from the chords to the neighboring rows, which on
//! 1,000 km cells is off the tangent by up to about a degree on an edge row,
//! so the two are held to [`TOLERANCE_DEG`].

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2429).
#![cfg_attr(
    not(all(feature = "grib2", feature = "netcdf")),
    allow(dead_code, unused_imports)
)]

use fieldglass::{
    ComponentFrame, Error, GridField, LonLatVectors, Selection, Session, SliceRequest, VectorPair,
    VectorPairing,
};

/// Built by `tools/build_conformance_uv_fixtures.py`: 0 u and 1 v of the eta
/// Lambert grid, both grid-relative; 2 a v on it that states earth-relative
/// components; 3 a message on a latitude and longitude grid.
const FRAMES: &[u8] = include_bytes!("fixtures/uv_frames.grib2");
/// Built by the same script: `gx`/`gy` (`x_wind`, `y_wind`) and `ue`/`vn`
/// (`eastward_wind`, `northward_wind`) on a CF Lambert grid, 10 along the
/// first component and 0 along the second, and `far`, 2 x 2 on axes of its
/// own.
const LAMBERT: &[u8] = include_bytes!("fixtures/uv_lambert.nc");

/// How far a turned arrow may point from the convergence-angle oracle.
const TOLERANCE_DEG: f64 = 1.5;

fn message(i: u32) -> GridField {
    GridField::message(i)
}

/// A variable of `uv_lambert.nc` by name, as a slice of its whole grid.
fn slice(session: &Session, name: &str) -> GridField {
    let var = session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    let rank = var.dims.len();
    GridField::slice(SliceRequest::new(
        var.index,
        u32::try_from(rank - 2).expect("small"),
        u32::try_from(rank - 1).expect("small"),
        Selection::new(),
    ))
}

/// Variable `name` of `uv_lambert.nc` at time step `step` of its leading
/// axis, which `ut` and `vt` have.
fn slice_at(session: &Session, name: &str, step: u32) -> GridField {
    let var = session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    assert_eq!(var.dims.len(), 3, "{name} has a time axis");
    GridField::slice(SliceRequest::new(
        var.index,
        1,
        2,
        Selection::new().with_index("t", step),
    ))
}

fn refused(result: Result<impl std::fmt::Debug, Error>) -> Error {
    result.expect_err("refused")
}

fn frames() -> Session {
    Session::open(FRAMES.to_vec()).expect("opens")
}

fn lambert() -> Session {
    Session::open(LAMBERT.to_vec()).expect("opens")
}

/// The pair 0/1 states grid-relative components, is a recognized pair, and
/// is drawn: the operation reports what `resolve_vector_pair` resolves.
#[cfg(feature = "grib2")]
#[test]
fn a_grib_pair_reports_its_frame_and_pairing() {
    let session = frames();
    let pair = VectorPair::new(message(0), message(1)).with_spacing(16);
    let resolved = session.resolve_vector_pair(&pair).expect("resolves");
    assert_eq!(resolved.component_frame(), ComponentFrame::GridRelative);
    assert_eq!(resolved.pairing(), VectorPairing::Recognized);
    let arrows = session.vectors_lonlat(&pair).expect("arrows");
    assert_eq!(arrows.component_frame(), ComponentFrame::GridRelative);
    assert_eq!(arrows.pairing(), VectorPairing::Recognized);
    // 93 x 65 at a spacing of 16: 6 columns and 5 rows of cells.
    assert_eq!(arrows.arrows().len(), 30, "{:?}", arrows.arrows());
    for [lon, lat, east, north] in arrows.arrows() {
        assert!((-180.0..=180.0).contains(lon), "{lon}");
        assert!((-90.0..=90.0).contains(lat), "{lat}");
        assert!(east.is_finite() && north.is_finite());
    }

    // Swapped, the pair still draws, and says so.
    let swapped = session
        .vectors_lonlat(&VectorPair::new(message(1), message(0)).with_spacing(16))
        .expect("arrows");
    assert_eq!(swapped.pairing(), VectorPairing::Swapped);

    // Asked for in the earth-relative frame, the same values are drawn east
    // and north: the components are not turned.
    let east = session
        .vectors_lonlat(
            &pair
                .clone()
                .with_component_frame(ComponentFrame::EarthRelative),
        )
        .expect("arrows");
    assert_eq!(east.component_frame(), ComponentFrame::EarthRelative);
    assert_ne!(
        east.arrows(),
        arrows.arrows(),
        "a Lambert grid's +x is not east"
    );
}

/// A pair whose two messages state different frames is refused, whatever the
/// caller asks for (#805), by both halves of the operation.
#[cfg(feature = "grib2")]
#[test]
fn a_grib_pair_in_two_frames_is_refused() {
    let session = frames();
    for asked in [
        None,
        Some(ComponentFrame::EarthRelative),
        Some(ComponentFrame::GridRelative),
    ] {
        let mut pair = VectorPair::new(message(0), message(2));
        if let Some(frame) = asked {
            pair = pair.with_component_frame(frame);
        }
        for e in [
            refused(session.resolve_vector_pair(&pair)),
            refused(session.vectors_lonlat(&pair)),
        ] {
            assert_eq!(e.code(), "unsupported", "{e}");
            assert!(
                e.to_string().contains(
                    "their component frame differs (u: grid-relative, v: earth-relative)"
                ),
                "{e}"
            );
        }
    }
}

/// `over` on another grid than `u` is refused, naming the map's grid as `A`;
/// over its own grid it changes nothing. A `u` and `v` on two grids are
/// named first, `u` as `A`.
#[cfg(feature = "grib2")]
#[test]
fn over_another_grid_is_refused_after_u_against_v() {
    let session = frames();
    let pair = VectorPair::new(message(0), message(1)).with_spacing(16);
    let alone = session.vectors_lonlat(&pair).expect("arrows");
    let over_own = session
        .vectors_lonlat(&pair.clone().with_over(message(2)))
        .expect("over a message on the pair's grid");
    assert_eq!(over_own, alone);

    let shapes = |e: &Error| {
        let text = e.to_string();
        assert_eq!(e.code(), "unsupported", "{text}");
        assert!(
            text.contains("the two fields are on different grids and cannot be combined"),
            "{text}"
        );
        let a = text.split("(A: ").nth(1).expect("names A").to_string();
        let (a, b) = a.split_once(", B: ").expect("names B");
        (a.to_string(), b.trim_end_matches(')').to_string())
    };
    let over = pair.clone().with_over(message(3));
    let e = refused(session.resolve_vector_pair(&over));
    assert_eq!(shapes(&refused(session.vectors_lonlat(&over))), shapes(&e));
    let (map, u) = shapes(&e);
    assert_eq!((map.as_str(), u.as_str()), ("16x31", "93x65"), "{e}");

    // u against v is the more basic mismatch, so it is named even when the
    // map is on v's grid.
    let both = VectorPair::new(message(0), message(3)).with_over(message(3));
    let e = refused(session.resolve_vector_pair(&both));
    assert_eq!(shapes(&e), ("93x65".into(), "16x31".into()), "{e}");
}

/// A message index on a container of variables, and a slice on a message
/// stream, are refused as every other call refuses them.
#[cfg(all(feature = "grib2", feature = "netcdf"))]
#[test]
fn a_field_of_the_other_addressing_is_refused() {
    let grib = frames();
    let nc = lambert();
    let gx = slice(&nc, "gx");
    for (session, pair) in [
        (&grib, VectorPair::new(message(0), gx.clone())),
        (
            &grib,
            VectorPair::new(message(0), message(1)).with_over(gx.clone()),
        ),
        (&nc, VectorPair::new(gx.clone(), message(0))),
        (&nc, VectorPair::new(message(0), gx.clone())),
    ] {
        // Refused before anything is read, naming the call made rather than
        // a call it makes inside.
        let called = |e: &Error| serde_json::to_value(e).expect("serializes")["called"].clone();
        let e = refused(session.resolve_vector_pair(&pair));
        assert_eq!(e.code(), "wrong_addressing", "{e}");
        assert_eq!(called(&e), "resolve_vector_pair", "{e}");
        let e = refused(session.vectors_lonlat(&pair));
        assert_eq!(e.code(), "wrong_addressing", "{e}");
        assert_eq!(called(&e), "vectors_lonlat", "{e}");
        assert_eq!(called(&e.in_javascript()), "vectorsLonLat");
    }
    let e = refused(grib.resolve_vector_pair(&VectorPair::new(message(0), message(9))));
    assert_eq!(e.code(), "no_such_message", "{e}");
}

/// The Lambert cone constant of standard parallels `phi1` and `phi2`, in
/// degrees (Snyder eq. 15-3).
fn cone_constant(phi1: f64, phi2: f64) -> f64 {
    let (p1, p2) = (phi1.to_radians(), phi2.to_radians());
    let t = |p: f64| (std::f64::consts::FRAC_PI_4 + p / 2.0).tan();
    (p1.cos() / p2.cos()).ln() / (t(p2) / t(p1)).ln()
}

/// CF's `x_wind` and `y_wind` run along the grid's axes (#1048): the pair is
/// read grid-relative and turned to east and north by the grid's convergence
/// angle; `eastward_wind` and `northward_wind` are drawn as they are; one of
/// each is refused; and a frame asked for replaces the stated one.
#[cfg(feature = "netcdf")]
#[test]
fn an_x_wind_pair_is_turned_to_east_and_north() {
    let nc = lambert();
    let pair = |u: &str, v: &str| VectorPair::new(slice(&nc, u), slice(&nc, v)).with_spacing(1);

    let grid = nc
        .vectors_lonlat(&pair("gx", "gy"))
        .expect("x_wind and y_wind");
    assert_eq!(grid.component_frame(), ComponentFrame::GridRelative);
    assert_eq!(grid.pairing(), VectorPairing::Recognized);
    assert_eq!(grid.arrows().len(), 12, "one arrow a cell");
    let n = cone_constant(33.0, 45.0);
    let mut turned = 0;
    for [lon, _, east, north] in grid.arrows() {
        // Grid +x at the cell is true east turned by the convergence angle.
        let gamma = n * (lon - -97.0);
        let wanted = 90.0 + gamma;
        let got = east.atan2(*north).to_degrees();
        let off = (got - wanted + 540.0).rem_euclid(360.0) - 180.0;
        assert!(
            off.abs() < TOLERANCE_DEG,
            "at {lon}: {got} against {wanted}"
        );
        assert!(
            (east.hypot(*north) - 10.0).abs() < 1e-9,
            "the speed is kept"
        );
        if gamma.abs() > 5.0 {
            turned += 1;
        }
    }
    assert!(
        turned > 0,
        "some cell is far enough off the central meridian to turn"
    );

    let earth = nc
        .vectors_lonlat(&pair("ue", "vn"))
        .expect("eastward and northward");
    assert_eq!(earth.component_frame(), ComponentFrame::EarthRelative);
    for [_, _, east, north] in earth.arrows() {
        assert_eq!((*east, *north), (10.0, 0.0));
    }
    // The grid pair asked for as east and north is drawn as `ue`/`vn` are,
    // and the earth pair asked for along the grid as `gx`/`gy` are.
    let asked = nc
        .vectors_lonlat(&pair("gx", "gy").with_component_frame(ComponentFrame::EarthRelative))
        .expect("asked earth-relative");
    assert_eq!(asked.arrows(), earth.arrows());
    let asked = nc
        .vectors_lonlat(&pair("ue", "vn").with_component_frame(ComponentFrame::GridRelative))
        .expect("asked grid-relative");
    assert_eq!(asked.arrows(), grid.arrows());

    // One of each frame is refused, as a GRIB pair whose flags differ is.
    let e = refused(nc.resolve_vector_pair(&pair("gx", "vn")));
    assert!(
        e.to_string()
            .contains("their component frame differs (u: grid-relative, v: earth-relative)"),
        "{e}"
    );
    // A variable with no `standard_name` states no frame: its partner's is
    // used, and the pairing is unknown.
    let far = nc
        .resolve_vector_pair(&VectorPair::new(slice(&nc, "far"), slice(&nc, "far")))
        .expect("resolves");
    assert_eq!(far.component_frame(), ComponentFrame::EarthRelative);
    assert_eq!(far.pairing(), VectorPairing::Unknown);
}

/// A slice `over` another variable's grid is refused, naming the map's
/// shape first; over a variable on the pair's grid it changes nothing.
#[cfg(feature = "netcdf")]
#[test]
fn a_slice_over_another_grid_is_refused() {
    let nc = lambert();
    let pair = VectorPair::new(slice(&nc, "gx"), slice(&nc, "gy")).with_spacing(1);
    let alone = nc.vectors_lonlat(&pair).expect("arrows");
    let over_own = nc
        .vectors_lonlat(&pair.clone().with_over(slice(&nc, "ue")))
        .expect("over a variable on the grid");
    assert_eq!(over_own, alone);
    let e = refused(nc.vectors_lonlat(&pair.with_over(slice(&nc, "far"))));
    assert_eq!(e.code(), "unsupported", "{e}");
    assert!(e.to_string().contains("(A: 2x2, B: 4x3)"), "{e}");
}

/// The answer serializes as the wire documents it: its keys, every arrow
/// four numbers, longitude first.
#[cfg(feature = "netcdf")]
#[test]
fn the_answer_is_its_keys_on_the_wire() {
    let nc = lambert();
    let arrows: LonLatVectors = nc
        .vectors_lonlat(&VectorPair::new(slice(&nc, "ue"), slice(&nc, "vn")).with_spacing(3))
        .expect("arrows");
    let wire = serde_json::to_value(&arrows).expect("serializes");
    let keys: Vec<&str> = wire
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "arrows",
            "componentFrame",
            "frameBasis",
            "frameNote",
            "pairing"
        ]
    );
    assert_eq!(wire["componentFrame"], "earth_relative");
    // `eastward_wind` states its frame, so nothing is said of it (#2199).
    assert_eq!(wire["frameBasis"], "stated");
    assert_eq!(wire["frameNote"], serde_json::Value::Null);
    assert_eq!(wire["pairing"], "recognized");
    // A spacing of 3 on 4 x 3 cells samples columns 0 and 3 of row 0.
    assert_eq!(wire["arrows"].as_array().expect("an array").len(), 2);
}

/// Each field is read at its own slice, not at the first: `ut` and `vt` are
/// 10 and 0 at step 0, 20 and 5 at step 1, and a pair of two steps is read as
/// it is asked.
#[cfg(feature = "netcdf")]
#[test]
fn each_slice_is_read_at_its_own_step() {
    let nc = lambert();
    let first = |pair: VectorPair| {
        let arrows = nc.vectors_lonlat(&pair.with_spacing(1)).expect("arrows");
        assert_eq!(arrows.arrows().len(), 12, "one arrow a cell");
        assert_eq!(arrows.component_frame(), ComponentFrame::EarthRelative);
        let [_, _, east, north] = arrows.arrows()[0];
        for [_, _, e, n] in arrows.arrows() {
            assert_eq!((*e, *n), (east, north), "the same everywhere");
        }
        (east, north)
    };
    let at = |u, v| VectorPair::new(slice_at(&nc, "ut", u), slice_at(&nc, "vt", v));
    assert_eq!(first(at(0, 0)), (10.0, 0.0));
    assert_eq!(first(at(1, 1)), (20.0, 5.0));
    assert_eq!(first(at(1, 0)), (20.0, 0.0));
    assert_eq!(first(at(0, 1)), (10.0, 5.0));
    // The steps are the same grid, so the checks pass across them.
    let resolved = nc.resolve_vector_pair(&at(0, 1)).expect("resolves");
    assert_eq!(resolved.component_frame(), ComponentFrame::EarthRelative);

    // A field reads back as it was built.
    let u = slice_at(&nc, "ut", 1);
    assert_eq!(u.as_message(), None);
    assert_eq!(
        u.as_slice().map(|s| s.selection.clone()),
        Some(Selection::new().with_index("t", 1))
    );
    assert_eq!(message(3).as_message(), Some(3));
    assert!(message(3).as_slice().is_none());
}

/// No arrow starts on a pole row, where east and north have no direction,
/// though the pole cells hold a flow: `up` and `vp` are 1 everywhere on rows
/// at 90, 0 and -90, so only the equator's four cells are drawn.
#[cfg(feature = "netcdf")]
#[test]
fn no_arrow_starts_at_a_pole() {
    let nc = lambert();
    let arrows = nc
        .vectors_lonlat(&VectorPair::new(slice(&nc, "up"), slice(&nc, "vp")).with_spacing(1))
        .expect("arrows");
    let lats: Vec<f64> = arrows.arrows().iter().map(|a| a[1]).collect();
    assert_eq!(lats, [0.0; 4], "{:?}", arrows.arrows());
}

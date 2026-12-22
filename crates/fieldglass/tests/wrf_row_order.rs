//! A WRF domain is placed, drawn and given arrows the way its rows are stored
//! (#2222).
//!
//! WRF's `DY` is a spacing with no sign, and a Lambert or polar stereographic
//! domain is anchored at its first point, so a file whose `south_north` runs
//! north to south was placed mirrored about its first row. The committed
//! fixtures run the usual way; each is also written here as a Zarr store with
//! its rows turned over, from the fixture's own `XLAT`, `XLONG` and `T2`.
//!
//! The oracle is the file's own `XLAT` and `XLONG`: every cell has to be
//! placed where they put it, the top of the source view has to be the
//! northern row, and an arrow whose grid-relative components point along the
//! grid's `+y` has to point up the projection, which on these domains is
//! within a few degrees of north.

#![cfg(all(feature = "netcdf", feature = "zarr", feature = "render"))]

use fieldglass::render::{VectorOptions, probe_pixel, vector_polylines};
use fieldglass::{
    ComponentFrame, DecodeOptions, MemoryObjects, Projection, RenderOptions, Resampling, Selection,
    Session,
};

const LAMBERT: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/wrf_lambert.nc");
const POLAR: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/wrf_polar.nc");

/// The two fixtures' global attributes, as `ncdump` prints them.
const LAMBERT_GLOBALS: &str = r#"{"MAP_PROJ":1,"TRUELAT1":30.0,"TRUELAT2":60.0,
    "STAND_LON":-97.5,"MOAD_CEN_LAT":38.5,"DX":30000.0,"DY":30000.0}"#;
const POLAR_GLOBALS: &str = r#"{"MAP_PROJ":2,"TRUELAT1":60.0,"TRUELAT2":60.0,
    "STAND_LON":-100.0,"MOAD_CEN_LAT":60.0,"DX":15000.0,"DY":15000.0}"#;

/// One plane of a variable: `(ni, nj, values)`, row-major.
type Plane = (u32, u32, Vec<f64>);

/// A variable's first plane, read through `Session` on its trailing axes.
fn plane(session: &Session, name: &str) -> Plane {
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    let last = v.dims.len() as u32 - 1;
    let first = Selection::from_indices(&v.dims, &[last - 1, last], &vec![0; v.dims.len()])
        .expect("one index per axis");
    let f = session
        .decode_slice(v.index, last - 1, last, &first, &DecodeOptions::default())
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let values = (0..f.mask.len())
        .map(|k| f.values.get(k).expect("every cell holds a value"))
        .collect();
    (f.ni, f.nj, values)
}

/// `plane` with its rows in the other order.
fn turned((ni, nj, values): &Plane) -> Plane {
    let rows: Vec<&[f64]> = values.chunks(*ni as usize).rev().collect();
    (*ni, *nj, rows.concat())
}

/// A WRF domain as a Zarr v2 store: `XLAT`, `XLONG`, `T2` and the wind
/// components `U` and `V` on `Time × south_north × west_east`, uncompressed.
fn store(globals: &str, planes: &[(&str, &Plane)]) -> MemoryObjects {
    let mut objects = vec![
        (".zgroup".to_owned(), br#"{"zarr_format":2}"#.to_vec()),
        (".zattrs".to_owned(), globals.as_bytes().to_vec()),
    ];
    for (name, (ni, nj, values)) in planes {
        objects.push((
            format!("{name}/.zarray"),
            format!(
                r#"{{"shape":[1,{nj},{ni}],"chunks":[1,{nj},{ni}],"dtype":"<f8",
                    "fill_value":null,"order":"C","filters":null,"compressor":null,
                    "zarr_format":2}}"#
            )
            .into_bytes(),
        ));
        objects.push((
            format!("{name}/.zattrs"),
            br#"{"_ARRAY_DIMENSIONS":["Time","south_north","west_east"]}"#.to_vec(),
        ));
        objects.push((
            format!("{name}/0.0.0"),
            values.iter().flat_map(|v| v.to_le_bytes()).collect(),
        ));
    }
    MemoryObjects::from_iter(objects)
}

/// The fixture as it is, and as a store both ways round, each with the `XLAT`
/// and `XLONG` it states.
fn domains(fixture: &[u8], globals: &str) -> Vec<(String, Session, Plane, Plane)> {
    let file = Session::open(fixture.to_vec()).expect("the fixture opens");
    let (lat, lon, t) = (
        plane(&file, "XLAT"),
        plane(&file, "XLONG"),
        plane(&file, "T2"),
    );
    let cells = t.2.len();
    let still = |value: f64| (t.0, t.1, vec![value; cells]);
    let (u, v) = (still(0.0), still(1.0));
    let mut out = Vec::new();
    for turn in [false, true] {
        let (lat, lon, t) = if turn {
            (turned(&lat), turned(&lon), turned(&t))
        } else {
            (lat.clone(), lon.clone(), t.clone())
        };
        let objects = store(
            globals,
            &[
                ("XLAT", &lat),
                ("XLONG", &lon),
                ("T2", &t),
                ("U", &u),
                ("V", &v),
            ],
        );
        let session = Session::open_store(objects).expect("the store opens");
        let name = if turn { "turned over" } else { "as written" };
        out.push((name.to_owned(), session, lat, lon));
    }
    out.push((
        "the fixture".to_owned(),
        file,
        plane_of(fixture, "XLAT"),
        plane_of(fixture, "XLONG"),
    ));
    out
}

/// `plane` on a fresh session over `fixture`.
fn plane_of(fixture: &[u8], name: &str) -> Plane {
    plane(&Session::open(fixture.to_vec()).expect("opens"), name)
}

/// A variable's index, its `(y, x)` axes (the trailing pair), and its first
/// step on every other axis.
fn axes(session: &Session, name: &str) -> (u32, u32, u32, Selection) {
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    let last = v.dims.len() as u32 - 1;
    let first = Selection::from_indices(&v.dims, &[last - 1, last], &vec![0; v.dims.len()])
        .expect("one index per axis");
    (v.index, last - 1, last, first)
}

#[test]
fn a_wrf_domain_stored_either_way_is_placed_where_its_coordinates_say() {
    for (fixture, globals, family) in [
        (LAMBERT, LAMBERT_GLOBALS, "lambert"),
        (POLAR, POLAR_GLOBALS, "polar_stereo"),
    ] {
        for (name, session, lat, lon) in domains(fixture, globals) {
            let (index, y, x, _) = axes(&session, "T2");
            let placed = session.place_slice(index, y, x).expect("places");
            assert_eq!(placed.family(), family, "{family}, {name}");
            let (ni, nj) = (placed.ni(), placed.nj());
            let mut worst = 0.0f64;
            for j in 0..nj {
                for i in 0..ni {
                    let k = (j * ni + i) as usize;
                    let (plat, plon) = placed.geometry().forward(i, j).expect("placed");
                    worst = worst
                        .max((plat - lat.2[k]).abs())
                        .max((plon - lon.2[k]).abs());
                }
            }
            // The fixtures' coordinates are `f32`, and WRF's sphere is not
            // quite the one they were computed on: hundredths of a degree.
            assert!(worst < 0.02, "{family}, {name}: off by {worst} degrees");
            // Rows that rise up the projection scan `+y`; turned over, they
            // don't.
            assert_eq!(
                placed.scan().j_positive,
                name != "turned over",
                "{family}, {name}: the scan"
            );
        }
    }
}

#[test]
fn a_wrf_domain_stored_either_way_faces_north_up_in_the_source_view() {
    for (fixture, globals) in [(LAMBERT, LAMBERT_GLOBALS), (POLAR, POLAR_GLOBALS)] {
        for (name, session, lat, _) in domains(fixture, globals) {
            let (index, y, x, first) = axes(&session, "T2");
            let field = session
                .decode_slice(index, y, x, &first, &DecodeOptions::default())
                .expect("decodes");
            let source = field.source();
            let values: Vec<Option<f64>> =
                (0..field.mask.len()).map(|k| field.values.get(k)).collect();
            let (ni, nj) = (source.ni, source.nj);
            let top = probe_pixel(&source, &values, &RenderOptions::default(), ni / 2, 0)
                .expect("the probe runs")
                .and_then(|p| p.grid_j)
                .expect("the top row is a cell");
            let at = |j: u32| lat.2[(j * ni + ni / 2) as usize];
            let northern = if at(nj - 1) > at(0) { nj - 1 } else { 0 };
            assert_eq!(top, northern as i32, "{name}: the top row");
        }
    }
}

/// How far each grid-relative arrow on `session`'s `U`/`V` points from
/// straight up the picture, in degrees clockwise, drawn on `options`. One
/// arrow a cell.
fn arrow_bearings(session: &Session, options: &RenderOptions) -> Vec<f64> {
    let decode = |var: &str| {
        let (index, y, x, first) = axes(session, var);
        session
            .decode_slice(index, y, x, &first, &DecodeOptions::default())
            .expect("decodes")
    };
    let (u, v) = (decode("U"), decode("V"));
    let cells = |f: &fieldglass::Field| -> Vec<Option<f64>> {
        (0..f.mask.len()).map(|k| f.values.get(k)).collect()
    };
    let mut vectors = VectorOptions::new();
    vectors.component_frame = ComponentFrame::GridRelative;
    vectors.spacing = Some(1);
    let arrows = vector_polylines(
        &u.source(),
        &cells(&u),
        &v.source(),
        &cells(&v),
        options,
        &vectors,
    )
    .expect("arrows project");
    let xy = &arrows.runs.xy;
    let mut at = 0usize;
    let mut bearings = Vec::new();
    for &len in &arrows.runs.seg_lengths {
        let (tail, tip) = (
            (xy[at * 2], xy[at * 2 + 1]),
            (xy[at * 2 + 2], xy[at * 2 + 3]),
        );
        at += len as usize;
        // Pixel rows run down, so up is `tail.y - tip.y`.
        bearings.push((tip.0 - tail.0).atan2(tail.1 - tip.1).to_degrees());
    }
    bearings
}

/// The stores, written either way round, whose wind runs along the grid's
/// `+y` (`U = 0`, `V = 1`, grid-relative). The fixture itself holds no wind.
fn stores(fixture: &[u8], globals: &str) -> Vec<(String, Session)> {
    domains(fixture, globals)
        .into_iter()
        .filter(|(name, ..)| name != "the fixture")
        .map(|(name, session, ..)| (name, session))
        .collect()
}

#[test]
fn grid_relative_arrows_on_a_wrf_lambert_domain_point_north() {
    // The Lambert domain's `+y` is within 2° of north at every cell: its
    // columns lie 0.9° to 2.5° west of `STAND_LON`, and the cone turns a
    // meridian by `sin(lat0)`, about 0.6, of that. Up the equirectangular
    // picture is north.
    let options = RenderOptions::new(Projection::Equirectangular, Resampling::Nearest);
    for (name, session) in stores(LAMBERT, LAMBERT_GLOBALS) {
        let bearings = arrow_bearings(&session, &options);
        assert!(!bearings.is_empty(), "{name}: no arrows were drawn");
        for bearing in bearings {
            assert!(
                bearing.abs() < 10.0,
                "{name}: an arrow points {bearing:.1}° from north"
            );
        }
    }
}

#[test]
fn grid_relative_arrows_on_a_wrf_polar_domain_point_up_its_y_axis() {
    // The polar domain lies 19° from its `STAND_LON`, so its `+y` is that far
    // off north. Drawn on a polar stereographic map turned to the same
    // `STAND_LON`, -100°, the grid's `+y` is the picture's up at every cell,
    // so the arrows point straight up.
    let mut options = RenderOptions::new(Projection::PolarStereographic, Resampling::Nearest);
    options.center_lon = Some(-100.0);
    for (name, session) in stores(POLAR, POLAR_GLOBALS) {
        let bearings = arrow_bearings(&session, &options);
        assert!(!bearings.is_empty(), "{name}: no arrows were drawn");
        let worst = bearings.iter().fold(0.0f64, |w, b| w.max(b.abs()));
        assert!(worst < 1.0, "{name}: an arrow points {worst:.3}° from up");
    }
}

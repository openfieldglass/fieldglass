//! A latitude past a pole, in a Bounds box or an orthographic center (#2810).
//!
//! The renderer drew a Bounds window with an edge past ±90, and an
//! orthographic view centered past one (the center was clamped to the pole).
//! A saved view refuses both, so a host that drew one could not save it.
//! Both surfaces that take a window, the four `RenderOptions::bounds_*`
//! fields and `WarpOptions::bounds`, now refuse such an edge, naming it, and
//! so does `RenderOptions` for an orthographic center. The words after the
//! edge's name are the ones `ViewSpec::check` gives.
//!
//! Through the real path: a committed global grid opened and decoded by a
//! `Session`, then rendered and warped.

use fieldglass::{
    DecodeOptions, Error, Projection, RenderOptions, Resampling, Session, WarpOptions,
};

/// A global 0.25° grid, 1440 × 721.
const ECMWF: &str = "../fieldglass-grib2/tests/fixtures/ecmwf_ccsds_latlon.grib2";

/// The two targets that draw a Bounds box.
const BOX_TARGETS: [Projection; 2] = [Projection::Equirectangular, Projection::WebMercator];

struct Subject {
    session: Session,
    field: fieldglass::Field,
    cells: Vec<Option<f64>>,
}

fn subject() -> Subject {
    let bytes = std::fs::read(ECMWF).unwrap_or_else(|e| panic!("{ECMWF}: {e}"));
    let session = Session::open(bytes).expect("opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let cells: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    Subject {
        session,
        field,
        cells,
    }
}

fn options(projection: Projection, [s, n, w, e]: [f64; 4]) -> RenderOptions {
    let mut o = RenderOptions::new(projection, Resampling::Nearest);
    o.bounds_lat_min = Some(s);
    o.bounds_lat_max = Some(n);
    o.bounds_lon_min = Some(w);
    o.bounds_lon_max = Some(e);
    o.width = Some(24);
    o.height = Some(12);
    o
}

fn warp_options(b: [f64; 4]) -> WarpOptions {
    let mut o = WarpOptions::new(Resampling::Nearest);
    o.bounds = Some(b);
    o.width = Some(24);
    o.height = Some(12);
    o
}

fn invalid_option(result: Result<impl std::fmt::Debug, Error>, what: &str) -> String {
    match result {
        Err(e @ Error::InvalidOption { .. }) => e.to_string(),
        Err(e) => panic!("{what}: refused as another kind: {e}"),
        Ok(drawn) => panic!("{what}: drawn: {drawn:?}"),
    }
}

/// The clause the view gives a latitude past a pole, after the key.
fn past_a_pole(lat: f64) -> String {
    format!("is {lat}, a latitude past a pole; it runs from -90 to 90")
}

/// Each box with one latitude edge past a pole: the box, the edge's name and
/// its value.
fn past_the_poles() -> Vec<([f64; 4], &'static str, f64)> {
    vec![
        ([-90.0001, 30.0, 10.0, 60.0], "south", -90.0001),
        ([-30.0, 90.0001, 10.0, 60.0], "north", 90.0001),
        ([-95.0, 30.0, 10.0, 60.0], "south", -95.0),
        ([-30.0, 95.0, 10.0, 60.0], "north", 95.0),
        // Past both poles, and past one with the two edges the wrong way
        // round: the south edge is named first, as the view names
        // `camera.latMin` first.
        ([-95.0, 95.0, 10.0, 60.0], "south", -95.0),
        ([95.0, 30.0, 10.0, 60.0], "south", 95.0),
        ([-30.0, -95.0, 10.0, 60.0], "north", -95.0),
    ]
}

/// A box with a latitude past a pole is refused on both targets that draw
/// one, naming the edge, in the view's words.
#[test]
fn a_bounds_latitude_past_a_pole_is_refused_naming_the_edge() {
    let s = subject();
    for projection in BOX_TARGETS {
        for (b, edge, lat) in past_the_poles() {
            let what = format!("{projection:?} {b:?}");
            let message = invalid_option(
                fieldglass::render::project(&s.field.source(), &s.cells, &options(projection, b)),
                &what,
            );
            assert!(
                message.ends_with(&format!("the window's {edge} edge {}", past_a_pole(lat))),
                "{what}: {message}"
            );
        }
    }
}

/// `WarpOptions::bounds`, the window the browser host's warp takes, reads the
/// box the same way.
#[test]
fn a_warp_window_past_a_pole_is_refused_the_same_way() {
    let s = subject();
    for (b, edge, lat) in past_the_poles() {
        let message = invalid_option(
            s.session.warp(&s.field, &warp_options(b)),
            &format!("{b:?}"),
        );
        assert!(
            message.ends_with(&format!("the window's {edge} edge {}", past_a_pole(lat))),
            "{b:?}: {message}"
        );
    }
}

/// A box that reaches a pole exactly, or both, is drawn, on both targets and
/// through the warp. Web Mercator draws it inside its own ±85.0511° band.
#[test]
fn a_bounds_latitude_at_a_pole_is_drawn() {
    let s = subject();
    for b in [
        [-90.0, 30.0, 10.0, 60.0],
        [-30.0, 90.0, 10.0, 60.0],
        [-90.0, 90.0, 10.0, 60.0],
    ] {
        for projection in BOX_TARGETS {
            let drawn =
                fieldglass::render::project(&s.field.source(), &s.cells, &options(projection, b))
                    .unwrap_or_else(|e| panic!("{projection:?} {b:?}: {e}"));
            let [south, north, west, east] = drawn.bounds.expect("a lat/lon target echoes its box");
            assert_eq!([west, east], [10.0, 60.0], "{projection:?} {b:?}");
            if projection == Projection::Equirectangular {
                assert_eq!([south, north], [b[0], b[1]], "{b:?}");
            } else {
                let band = 85.051_128_779_806_59;
                assert!((-band..=band).contains(&south) && (-band..=band).contains(&north));
            }
        }
        let warped = s
            .session
            .warp(&s.field, &warp_options(b))
            .unwrap_or_else(|e| panic!("warp {b:?}: {e}"));
        assert_eq!(warped.bounds, b, "warp {b:?}");
    }
}

/// A target that does not draw the Bounds box ignores it, past a pole or
/// not, as it ignores a partial box (#2766).
#[test]
fn a_target_that_ignores_the_window_ignores_one_past_a_pole() {
    let s = subject();
    for projection in [
        Projection::Source,
        Projection::Mollweide,
        Projection::Robinson,
        Projection::EqualEarth,
        Projection::PolarStereographic,
    ] {
        let mut none = RenderOptions::new(projection, Resampling::Nearest);
        none.width = Some(24);
        none.height = Some(12);
        let own = fieldglass::render::project(&s.field.source(), &s.cells, &none)
            .unwrap_or_else(|e| panic!("{projection:?}: {e}"));
        let past = fieldglass::render::project(
            &s.field.source(),
            &s.cells,
            &options(projection, [-30.0, 95.0, 10.0, 60.0]),
        )
        .unwrap_or_else(|e| panic!("{projection:?} past a pole: {e}"));
        assert_eq!((past.width, past.height), (own.width, own.height));
        assert_eq!(past.mask, own.mask, "{projection:?}");
    }
}

/// An orthographic view centered past a pole is refused, in the view's
/// words, where it was drawn centered on the pole. One centered on a pole
/// is drawn. A center that is not a number is refused too.
#[test]
fn an_orthographic_center_past_a_pole_is_refused() {
    let s = subject();
    let ortho = |lat: f64| {
        let mut o = RenderOptions::new(Projection::Orthographic, Resampling::Nearest);
        o.center_lat = Some(lat);
        o.center_lon = Some(10.0);
        o
    };
    for lat in [90.0001, -90.0001, 95.0, -95.0] {
        let message = invalid_option(
            fieldglass::render::project(&s.field.source(), &s.cells, &ortho(lat)),
            &format!("center {lat}"),
        );
        assert!(
            message.ends_with(&format!(
                "the orthographic center latitude {}",
                past_a_pole(lat)
            )),
            "{lat}: {message}"
        );
    }
    for lat in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let message = invalid_option(
            fieldglass::render::project(&s.field.source(), &s.cells, &ortho(lat)),
            &format!("center {lat}"),
        );
        assert!(
            message.ends_with(&format!(
                "the orthographic center latitude is {lat}, not a number"
            )),
            "{lat}: {message}"
        );
    }
    for lat in [90.0, -90.0, 0.0] {
        fieldglass::render::project(&s.field.source(), &s.cells, &ortho(lat))
            .unwrap_or_else(|e| panic!("center {lat}: {e}"));
    }
    // The other targets don't read a center latitude, and don't refuse one.
    let mut polar = RenderOptions::new(Projection::PolarStereographic, Resampling::Nearest);
    polar.center_lat = Some(95.0);
    fieldglass::render::project(&s.field.source(), &s.cells, &polar).expect("polar ignores it");
}

/// A center longitude that is not a number is refused, in the view's words,
/// on every target that reads one: the orthographic center, the polar
/// view's central meridian and the world maps' (#2810). It was drawn. A
/// finite one is drawn, and a lat/lon-box target, which reads none, ignores
/// it.
#[test]
fn a_center_longitude_that_is_not_a_number_is_refused() {
    let s = subject();
    let with = |projection: Projection, lon: f64| {
        let mut o = RenderOptions::new(projection, Resampling::Nearest);
        o.center_lon = Some(lon);
        o.width = Some(24);
        o.height = Some(12);
        o
    };
    for (projection, name) in [
        (Projection::Orthographic, "orthographic"),
        (Projection::PolarStereographic, "polar_stereographic"),
        (Projection::Mollweide, "mollweide"),
        (Projection::Robinson, "robinson"),
        (Projection::EqualEarth, "equal_earth"),
    ] {
        for lon in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let message = invalid_option(
                fieldglass::render::project(&s.field.source(), &s.cells, &with(projection, lon)),
                &format!("{name} {lon}"),
            );
            assert!(
                message.ends_with(&format!(
                    "the \"{name}\" center longitude is {lon}, not a number"
                )),
                "{name} {lon}: {message}"
            );
        }
        fieldglass::render::project(&s.field.source(), &s.cells, &with(projection, 190.0))
            .unwrap_or_else(|e| panic!("{name} 190: {e}"));
    }
    for projection in [
        Projection::Source,
        Projection::Equirectangular,
        Projection::WebMercator,
    ] {
        fieldglass::render::project(&s.field.source(), &s.cells, &with(projection, f64::NAN))
            .unwrap_or_else(|e| panic!("{projection:?} ignores it: {e}"));
    }
}

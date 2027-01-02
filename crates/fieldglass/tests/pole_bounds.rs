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

/// [`ECMWF`] with one of its corner latitudes coded one microdegree past its
/// pole, as a GRIB2 writer's rounding can leave it: La1 as 90.000001°
/// (octets 47 to 50 of section 3, template 3.0) or La2 as -90.000001°
/// (octets 56 to 59, the sign in the top bit). The bytes are patched here
/// rather than committed.
fn corner_past_a_pole(north: bool) -> Vec<u8> {
    let mut bytes = std::fs::read(ECMWF).unwrap_or_else(|e| panic!("{ECMWF}: {e}"));
    let mut at = 16;
    while bytes[at + 4] != 3 {
        at += u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    }
    assert_eq!(
        u16::from_be_bytes([bytes[at + 12], bytes[at + 13]]),
        0,
        "template 3.0"
    );
    let (octets, sign) = if north {
        (at + 46..at + 50, 0)
    } else {
        (at + 55..at + 59, 1 << 31)
    };
    assert_eq!(
        bytes[octets.clone()],
        (sign | 90_000_000u32).to_be_bytes(),
        "the corner is the pole"
    );
    bytes[octets].copy_from_slice(&(sign | 90_000_001u32).to_be_bytes());
    bytes
}

fn digest(values: &[f64], mask: &[u8], dims: (u32, u32), bounds: [f64; 4]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    values
        .iter()
        .map(|v| v.to_bits())
        .collect::<Vec<_>>()
        .hash(&mut h);
    (mask, dims, bounds.map(f64::to_bits)).hash(&mut h);
    h.finish()
}

/// A grid with a corner latitude coded past a pole draws on Auto, and the
/// window it echoes stays inside -90 to 90, so sending the echo back as the
/// Bounds box draws the same picture, as the docs say it does (#2810). The
/// same holds for the warp's window.
#[test]
fn a_grid_coded_past_a_pole_echoes_a_window_that_reads_back() {
    for north in [true, false] {
        a_corner_past_a_pole_reads_back(north);
    }
}

fn a_corner_past_a_pole_reads_back(north: bool) {
    let session = Session::open(corner_past_a_pole(north)).expect("opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let cells: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    for projection in BOX_TARGETS {
        let mut auto = RenderOptions::new(projection, Resampling::Nearest);
        auto.width = Some(24);
        auto.height = Some(12);
        let own = fieldglass::render::project(&field.source(), &cells, &auto)
            .unwrap_or_else(|e| panic!("{projection:?} auto: {e}"));
        let echo = own.bounds.expect("a lat/lon target echoes its window");
        assert!(
            (-90.0..=90.0).contains(&echo[0]) && (-90.0..=90.0).contains(&echo[1]),
            "{projection:?}: {echo:?}"
        );
        let again =
            fieldglass::render::project(&field.source(), &cells, &options(projection, echo))
                .unwrap_or_else(|e| panic!("{projection:?} the echo {echo:?}: {e}"));
        assert_eq!(
            digest(
                &again.values,
                &again.mask,
                (again.width, again.height),
                again.bounds.unwrap()
            ),
            digest(&own.values, &own.mask, (own.width, own.height), echo),
            "{projection:?}: the echo draws the same picture"
        );
    }
    let mut auto = WarpOptions::new(Resampling::Nearest);
    auto.width = Some(24);
    auto.height = Some(12);
    let own = session.warp(&field, &auto).expect("warps");
    assert_eq!(
        [own.bounds[0], own.bounds[1]],
        [-90.0, 90.0],
        "the edge is held to the pole"
    );
    let again = session
        .warp(&field, &warp_options(own.bounds))
        .unwrap_or_else(|e| panic!("warp the echo {:?}: {e}", own.bounds));
    let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(
        (
            bits(&again.values),
            &again.mask,
            again.bounds.map(f64::to_bits)
        ),
        (bits(&own.values), &own.mask, own.bounds.map(f64::to_bits))
    );
}

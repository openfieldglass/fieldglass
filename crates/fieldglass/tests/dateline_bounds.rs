//! A Bounds box across the date line, written the natural way (#2695).
//!
//! `lon_min 179`, `lon_max -179.5` names the 1.5° box east from 179°E, the
//! same box as `179` to `180.5`. Both surfaces that take a window, the four
//! `RenderOptions::bounds_*` fields and `WarpOptions::bounds`, used to drop the
//! first spelling, or refuse it, and draw the grid's own window. A box that
//! encloses no area, zero wide or zero high, was dropped the same way and is
//! now refused with a message.
//!
//! Through the real path: a committed global grid opened and decoded by a
//! `Session`, then rendered and warped. The oracle is the same box written
//! with `lon_max + 360`, which drew correctly before.

use fieldglass::{DecodeOptions, Error, RenderOptions, Session, WarpOptions};

/// A global 0.25° grid, 1440 × 721.
const ECMWF: &str = "../fieldglass-grib2/tests/fixtures/ecmwf_ccsds_latlon.grib2";

/// The issue's box, as typed, and as the `+360` box that already worked.
const WRAPPED: [f64; 4] = [-30.0, 30.0, 179.0, -179.5];
const PAST_180: [f64; 4] = [-30.0, 30.0, 179.0, 180.5];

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

fn render_options(b: [f64; 4]) -> RenderOptions {
    let mut o = RenderOptions::new(
        fieldglass::Projection::Equirectangular,
        fieldglass::Resampling::Bilinear,
    );
    o.bounds_lat_min = Some(b[0]);
    o.bounds_lat_max = Some(b[1]);
    o.bounds_lon_min = Some(b[2]);
    o.bounds_lon_max = Some(b[3]);
    o
}

fn warp_options(b: [f64; 4]) -> WarpOptions {
    let mut o = WarpOptions::new(fieldglass::Resampling::Bilinear);
    o.bounds = Some(b);
    o
}

#[test]
fn a_box_across_the_date_line_renders_as_its_plus_360_twin() {
    let s = subject();
    let project = |b| {
        fieldglass::render::project(&s.field.source(), &s.cells, &render_options(b))
            .unwrap_or_else(|e| panic!("{b:?}: {e}"))
    };
    let (wrapped, twin) = (project(WRAPPED), project(PAST_180));
    assert_eq!(twin.bounds, Some(PAST_180), "the oracle draws its own box");
    assert_eq!(wrapped.bounds, twin.bounds, "the window drawn");
    assert_eq!((wrapped.width, wrapped.height), (twin.width, twin.height));
    assert_ne!(
        (wrapped.width, wrapped.height),
        (s.field.ni, s.field.nj),
        "not the grid's own raster"
    );
    assert_eq!(wrapped.mask, twin.mask);
    assert!(
        wrapped.mask.iter().all(|&m| m == 1),
        "every pixel on the grid"
    );
    assert_eq!(
        wrapped
            .values
            .iter()
            .map(|v| v.to_bits())
            .collect::<Vec<_>>(),
        twin.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "the same raster, bit for bit"
    );
}

#[test]
fn a_warp_across_the_date_line_matches_its_plus_360_twin() {
    let s = subject();
    let warp = |b| {
        s.session
            .warp(&s.field, &warp_options(b))
            .unwrap_or_else(|e| panic!("{b:?}: {e}"))
    };
    let (wrapped, twin) = (warp(WRAPPED), warp(PAST_180));
    assert_eq!(twin.bounds, PAST_180);
    assert_eq!(wrapped.bounds, twin.bounds);
    assert_eq!((wrapped.width, wrapped.height), (twin.width, twin.height));
    assert_eq!(wrapped.mask, twin.mask);
    assert_eq!(
        wrapped
            .values
            .iter()
            .map(|v| v.to_bits())
            .collect::<Vec<_>>(),
        twin.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
    );
}

/// The batch-72 boxes: zero wide and zero high. Each drew the grid's own
/// 1440 × 721 window through `RenderOptions`; both surfaces now refuse them.
#[test]
fn a_box_with_no_area_is_refused_on_both_surfaces() {
    let s = subject();
    for b in [[0.0, 60.0, 10.0, 10.0], [10.0, 10.0, 0.0, 60.0]] {
        // Both targets that read the window refuse it.
        for projection in [
            fieldglass::Projection::Equirectangular,
            fieldglass::Projection::WebMercator,
        ] {
            let mut o = render_options(b);
            o.projection = projection;
            match fieldglass::render::project(&s.field.source(), &s.cells, &o) {
                Err(e @ Error::InvalidOption { .. }) => {
                    assert!(
                        e.to_string().contains("encloses no area"),
                        "{projection:?} {b:?}: {e}"
                    );
                }
                Err(e) => panic!("{projection:?} {b:?}: refused as another kind: {e}"),
                Ok(p) => panic!(
                    "{projection:?} {b:?}: drawn as {} × {} over {:?}",
                    p.width, p.height, p.bounds
                ),
            }
        }
        match s.session.warp(&s.field, &warp_options(b)) {
            Err(e @ Error::InvalidOption { .. }) => {
                assert!(e.to_string().contains("encloses no area"), "{b:?}: {e}");
            }
            other => panic!("{b:?}: {:?}", other.map(|w| (w.width, w.height))),
        }
    }
}

/// Only Equirectangular and Web Mercator read the window. Every other target
/// ignores the four fields, so a box with no area left set from a lat/lon map
/// is not refused there: the picture is the one drawn with no box at all.
/// `Session::warp` is always a lat/lon window, so it has no such target.
#[test]
fn a_target_that_ignores_the_window_ignores_a_box_with_no_area() {
    use fieldglass::Projection as P;
    let s = subject();
    for projection in [
        P::Source,
        P::Mollweide,
        P::Orthographic,
        P::PolarStereographic,
    ] {
        let mut plain = RenderOptions::new(projection, fieldglass::Resampling::Bilinear);
        let none = fieldglass::render::project(&s.field.source(), &s.cells, &plain)
            .unwrap_or_else(|e| panic!("{projection:?}: {e}"));
        for b in [[0.0, 60.0, 10.0, 10.0], [10.0, 10.0, 0.0, 60.0]] {
            plain.bounds_lat_min = Some(b[0]);
            plain.bounds_lat_max = Some(b[1]);
            plain.bounds_lon_min = Some(b[2]);
            plain.bounds_lon_max = Some(b[3]);
            let set = fieldglass::render::project(&s.field.source(), &s.cells, &plain)
                .unwrap_or_else(|e| panic!("{projection:?} with {b:?}: {e}"));
            assert_eq!(
                (set.width, set.height, set.bounds),
                (none.width, none.height, none.bounds),
                "{projection:?} with {b:?}"
            );
            assert_eq!(set.mask, none.mask, "{projection:?} with {b:?}");
            assert_eq!(
                set.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                none.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                "{projection:?} with {b:?}"
            );
        }
    }
}

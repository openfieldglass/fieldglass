//! A Bounds box with only some of its edges (#2766).
//!
//! `RenderOptions` takes the box as four optional edges. With one to three of
//! them set, the box was dropped and the grid's own window drawn, with no
//! word. On the two targets that read the window, Equirectangular and Web
//! Mercator, it is now refused as `Error::InvalidOption`, and the message
//! names the edges left out. Every other target still ignores the four
//! fields, whatever they hold.
//!
//! Through the real path: a committed global grid opened and decoded by a
//! `Session`, then rendered with `render::project`.

use fieldglass::{DecodeOptions, Error, Projection, RenderOptions, Resampling, Session};

/// A global 0.25° grid, 1440 × 721.
const ECMWF: &str = "../fieldglass-grib2/tests/fixtures/ecmwf_ccsds_latlon.grib2";

/// The box the partial ones are cut from, and the name of each edge as the
/// message gives it.
const BOX: [f64; 4] = [-30.0, 30.0, 10.0, 60.0];
const NAMES: [&str; 4] = ["south", "north", "west", "east"];

struct Subject {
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
    Subject { field, cells }
}

/// Every box with one, two or three of the four edges set: bit `k` of the
/// mask sets edge `k` of [`BOX`]. Fourteen in all.
fn partial_masks() -> impl Iterator<Item = u8> {
    1..15u8
}

fn with_edges(projection: Projection, mask: u8) -> RenderOptions {
    let mut o = RenderOptions::new(projection, Resampling::Nearest);
    let edge = |k: usize| (mask & (1 << k) != 0).then_some(BOX[k]);
    o.bounds_lat_min = edge(0);
    o.bounds_lat_max = edge(1);
    o.bounds_lon_min = edge(2);
    o.bounds_lon_max = edge(3);
    o
}

fn missing(mask: u8) -> Vec<&'static str> {
    (0..4)
        .filter(|k| mask & (1 << k) == 0)
        .map(|k| NAMES[k])
        .collect()
}

#[test]
fn a_box_with_only_some_of_its_edges_is_refused_naming_the_missing_ones() {
    let s = subject();
    assert_eq!(partial_masks().count(), 14);
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        for mask in partial_masks() {
            let o = with_edges(projection, mask);
            let gone = missing(mask);
            match fieldglass::render::project(&s.field.source(), &s.cells, &o) {
                Err(e @ Error::InvalidOption { .. }) => {
                    let message = e.to_string();
                    let (_, named) = message
                        .split_once("missing its ")
                        .unwrap_or_else(|| panic!("{projection:?} {gone:?}: {message}"));
                    let (named, _) = named
                        .split_once(':')
                        .unwrap_or_else(|| panic!("{projection:?} {gone:?}: {message}"));
                    for name in NAMES {
                        assert_eq!(
                            named.contains(name),
                            gone.contains(&name),
                            "{projection:?}, missing {gone:?}: {message}"
                        );
                    }
                    assert!(
                        message.contains("it needs all four edges, or none"),
                        "{projection:?} {gone:?}: {message}"
                    );
                }
                Err(e) => panic!("{projection:?} {gone:?}: refused as another kind: {e}"),
                Ok(p) => panic!(
                    "{projection:?}, missing {gone:?}: drawn as {} × {} over {:?}",
                    p.width, p.height, p.bounds
                ),
            }
        }
    }
}

/// The message in full, for one edge, two and three.
#[test]
fn the_refusal_lists_the_missing_edges_in_words() {
    let s = subject();
    for (mask, expected) in [
        (0b0111, "the window is missing its east edge"),
        (0b0101, "the window is missing its north and east edges"),
        (
            0b0100,
            "the window is missing its south, north and east edges",
        ),
    ] {
        let o = with_edges(Projection::Equirectangular, mask);
        let e = fieldglass::render::project(&s.field.source(), &s.cells, &o)
            .err()
            .unwrap_or_else(|| panic!("{mask:04b}: drawn"));
        assert_eq!(
            e.to_string(),
            format!("{expected}: it needs all four edges, or none for the grid's own window")
        );
    }
}

/// No edge is the grid's own window, and all four the box, as before.
#[test]
fn no_edge_is_the_grids_own_window_and_all_four_the_box() {
    let s = subject();
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        let own =
            fieldglass::render::project(&s.field.source(), &s.cells, &with_edges(projection, 0))
                .unwrap_or_else(|e| panic!("{projection:?}: {e}"));
        assert_ne!(own.bounds, Some(BOX), "{projection:?}");
        let boxed =
            fieldglass::render::project(&s.field.source(), &s.cells, &with_edges(projection, 15))
                .unwrap_or_else(|e| panic!("{projection:?}: {e}"));
        assert_eq!(boxed.bounds, Some(BOX), "{projection:?}");
    }
}

/// Only Equirectangular and Web Mercator read the window. Every other target
/// ignores the four fields, so a partial box left set from a lat/lon map is
/// not refused there: the picture is the one drawn with no box at all.
///
/// All fourteen on the source view and Mollweide, and one box each of one,
/// two and three edges on the other targets, which cost a full warp apiece.
#[test]
fn a_target_that_ignores_the_window_ignores_a_partial_box() {
    let s = subject();
    let all: Vec<u8> = partial_masks().collect();
    let some = vec![0b0001, 0b1010, 0b0111];
    for (projection, masks) in [
        (Projection::Source, &all),
        (Projection::Mollweide, &all),
        (Projection::Robinson, &some),
        (Projection::EqualEarth, &some),
        (Projection::Orthographic, &some),
        (Projection::PolarStereographic, &some),
    ] {
        let none =
            fieldglass::render::project(&s.field.source(), &s.cells, &with_edges(projection, 0))
                .unwrap_or_else(|e| panic!("{projection:?}: {e}"));
        for &mask in masks {
            let set = fieldglass::render::project(
                &s.field.source(),
                &s.cells,
                &with_edges(projection, mask),
            )
            .unwrap_or_else(|e| panic!("{projection:?} with {:?} missing: {e}", missing(mask)));
            assert_eq!(
                (set.width, set.height, set.bounds),
                (none.width, none.height, none.bounds),
                "{projection:?} with {:?} missing",
                missing(mask)
            );
            assert_eq!(set.mask, none.mask, "{projection:?}");
            assert_eq!(
                set.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                none.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                "{projection:?} with {:?} missing",
                missing(mask)
            );
        }
    }
}

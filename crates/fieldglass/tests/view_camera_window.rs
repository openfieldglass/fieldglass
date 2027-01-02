//! A saved view's manual window agrees with `RenderOptions` (#2791).
//!
//! `RenderOptions` refuses a Bounds box with one to three of its edges
//! (#2766) and reads a west edge east of the east one as a box across the
//! date line (#2695). `ViewSpec::check` took the partial box, which then drew
//! the grid's own window with no word, and refused the date-line box. Both
//! now read the window the same way.
//!
//! Through the real path: each view is read with `read_view`, and its window
//! is drawn with `render::project` over a committed global grid opened and
//! decoded by a `Session`.

use fieldglass::view::{ViewMode, read_view};
use fieldglass::{DecodeOptions, Error, Projection, RenderOptions, Resampling, Session};
use serde_json::{Value, json};

/// A global 0.25° grid, 1440 × 721.
const ECMWF: &str = "../fieldglass-grib2/tests/fixtures/ecmwf_ccsds_latlon.grib2";

/// The box the partial windows are cut from, and each edge's key.
const BOX: [f64; 4] = [-30.0, 30.0, 10.0, 60.0];
const KEYS: [&str; 4] = ["latMin", "latMax", "lonMin", "lonMax"];

fn fixture(name: &str) -> String {
    let path = format!("tests/fixtures/views/{name}");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// `minimal.fgview.json` with a manual camera of these four edges.
fn view_with(edges: [Option<f64>; 4]) -> String {
    let mut doc: Value = serde_json::from_str(&fixture("minimal.fgview.json")).unwrap();
    let mut camera = json!({ "mode": "manual" });
    for (key, edge) in KEYS.iter().zip(edges) {
        camera[*key] = edge.map_or(Value::Null, Value::from);
    }
    doc["camera"] = camera;
    doc.to_string()
}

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

/// The request a host sends for a view's camera: its four edges as the
/// Bounds box, on the equirectangular target, on a small raster.
fn render_options(edges: [Option<f64>; 4]) -> RenderOptions {
    let mut o = RenderOptions::new(Projection::Equirectangular, Resampling::Nearest);
    [
        o.bounds_lat_min,
        o.bounds_lat_max,
        o.bounds_lon_min,
        o.bounds_lon_max,
    ] = edges;
    o.width = Some(24);
    o.height = Some(12);
    o
}

fn refusal(text: &str) -> String {
    match read_view(text) {
        Err(e @ Error::InvalidView { .. }) => e.to_string(),
        Err(e) => panic!("refused as another kind: {e}"),
        Ok(_) => panic!("read: {text}"),
    }
}

/// Each of the fourteen windows with one to three edges is refused, and the
/// message names exactly the keys left out.
#[test]
fn a_manual_window_with_only_some_of_its_edges_is_refused_naming_them() {
    let masks = 1..15u8;
    assert_eq!(masks.clone().count(), 14);
    for mask in masks {
        let edges: [Option<f64>; 4] =
            std::array::from_fn(|k| (mask & (1 << k) != 0).then_some(BOX[k]));
        let message = refusal(&view_with(edges));
        let (named, rest) = message
            .split_once(" missing: ")
            .unwrap_or_else(|| panic!("{mask:04b}: {message}"));
        for (k, key) in KEYS.iter().enumerate() {
            assert_eq!(
                named.contains(&format!("camera.{key}")),
                edges[k].is_none(),
                "{mask:04b}: {message}"
            );
        }
        assert_eq!(
            rest, "a manual window needs all four edges, or none for the grid's own window",
            "{mask:04b}"
        );
    }
}

/// The message in full, for one key, two and three.
#[test]
fn the_refusal_lists_the_missing_keys_in_words() {
    let some = |mask: u8| -> [Option<f64>; 4] {
        std::array::from_fn(|k| (mask & (1 << k) != 0).then_some(BOX[k]))
    };
    for (mask, expected) in [
        (0b0111, "camera.lonMax is missing"),
        (0b0101, "camera.latMax and camera.lonMax are missing"),
        (
            0b0100,
            "camera.latMin, camera.latMax and camera.lonMax are missing",
        ),
    ] {
        assert!(
            refusal(&view_with(some(mask))).ends_with(&format!(
                "{expected}: a manual window needs all four edges, or none for the grid's \
                 own window"
            )),
            "{mask:04b}"
        );
    }
    // The committed case, a view written with its east edge null.
    assert!(refusal(&fixture("partial_window.fgview.json")).contains("camera.lonMax is missing"));
}

/// No edge is the grid's own window, as `RenderOptions` reads it; all four
/// are the box; an automatic window keeps whatever it holds.
#[test]
fn a_manual_window_of_no_edges_or_all_four_is_read() {
    assert!(read_view(&view_with([None; 4])).is_ok());
    assert!(read_view(&view_with(BOX.map(Some))).is_ok());
    let mut auto: Value = serde_json::from_str(&view_with([Some(1.0), None, None, None])).unwrap();
    auto["camera"]["mode"] = "auto".into();
    assert!(read_view(&auto.to_string()).is_ok());
}

/// A window across the date line is read in both spellings, `179` to
/// `-179.5` and `179` to `180.5`, and its four edges drawn as a Bounds box
/// give the picture the `180.5` box gives.
#[test]
fn a_date_line_window_is_read_in_both_forms_and_draws_the_same_box() {
    let s = subject();
    let draw = |edges: [Option<f64>; 4]| {
        fieldglass::render::project(&s.field.source(), &s.cells, &render_options(edges))
            .unwrap_or_else(|e| panic!("{edges:?}: {e}"))
    };
    let oracle = draw([Some(-30.0), Some(30.0), Some(179.0), Some(180.5)]);
    assert_eq!(oracle.bounds, Some([-30.0, 30.0, 179.0, 180.5]));
    let committed = read_view(&fixture("dateline_window.fgview.json")).expect("the committed view");
    let past_180 = read_view(&view_with([
        Some(-30.0),
        Some(30.0),
        Some(179.0),
        Some(180.5),
    ]))
    .expect("the 180.5 form");
    for view in [committed, past_180] {
        let c = view.camera.expect("a camera");
        assert_eq!(c.mode, ViewMode::Manual);
        let drawn = draw([c.lat_min, c.lat_max, c.lon_min, c.lon_max]);
        assert_eq!(
            (drawn.width, drawn.height, drawn.bounds),
            (oracle.width, oracle.height, oracle.bounds)
        );
        assert_eq!(drawn.mask, oracle.mask);
        assert_eq!(
            drawn.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            oracle
                .values
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        );
    }
    // The committed view across 0° (250 to 170) reads too.
    assert!(read_view(&fixture("inverted_lon_window.fgview.json")).is_ok());
}

/// The view takes exactly the windows the renderer draws: for each pair of
/// edges, `read_view` reads the view if and only if `render::project` draws
/// the same four edges as a Bounds box, on the Equirectangular target. The
/// pairs straddle every rule: equal edges, an east edge just under, at and
/// just over a turn west of the west one, boxes wider than a turn, and
/// latitudes at a pole, just past one and well past one (#2810).
#[test]
fn the_view_takes_exactly_the_windows_the_renderer_draws() {
    let s = subject();
    let (mut read, mut refused) = (0, 0);
    let lats = [
        (-30.0, 30.0),
        (30.0, 30.0),
        (30.0, -30.0),
        (-90.0, 90.0),
        (-90.0001, 30.0),
        (-30.0, 90.0001),
        (-95.0, 30.0),
        (-30.0, 95.0),
        (95.0, 100.0),
    ];
    let wests = [-180.0, 0.0, 10.0, 179.0, 250.0];
    let deltas = [
        -720.0, -360.5, -360.0, -359.5, -180.0, -0.5, 0.0, 0.5, 180.0, 359.5, 360.0, 400.0,
    ];
    for (south, north) in lats {
        for west in wests {
            for delta in deltas {
                let edges = [Some(south), Some(north), Some(west), Some(west + delta)];
                let drawn = fieldglass::render::project(
                    &s.field.source(),
                    &s.cells,
                    &render_options(edges),
                );
                let viewed = read_view(&view_with(edges));
                assert_eq!(
                    viewed.is_ok(),
                    drawn.is_ok(),
                    "{edges:?}: view {:?}, render {:?}",
                    viewed.err().map(|e| e.to_string()),
                    drawn.err().map(|e| e.to_string())
                );
                if viewed.is_ok() {
                    read += 1;
                } else {
                    refused += 1;
                }
            }
        }
    }
    assert!(read > 0 && refused > 0, "{read} read, {refused} refused");
}

/// The refusals in words: equal longitudes, and an east edge a whole turn
/// west of the west one.
#[test]
fn a_window_of_no_longitude_is_refused_in_words() {
    let lats = [Some(-30.0), Some(30.0)];
    let with = |west: f64, east: f64| view_with([lats[0], lats[1], Some(west), Some(east)]);
    assert!(refusal(&with(20.0, 20.0)).ends_with(
        "camera.lonMin is 20, the same as camera.lonMax: a manual window needs two \
             different longitudes"
    ));
    for (west, east) in [(180.0, -180.0), (10.0, -400.0)] {
        assert!(
            refusal(&with(west, east)).ends_with(&format!(
                "camera.lonMax is {east}, a whole turn or more west of camera.lonMin ({west}): \
                 a window runs east from its west edge, so its east edge must lie less than a \
                 turn west of it"
            )),
            "{west} to {east}"
        );
    }
    assert!(refusal(&fixture("turn_lon_window.fgview.json")).contains("a whole turn or more"));
}

/// A latitude past a pole is refused by the view and by the renderer in the
/// same words after the edge's name (#2810).
#[test]
fn a_latitude_past_a_pole_is_refused_in_the_renderers_words() {
    let s = subject();
    for (edges, key, edge, lat) in [
        ([-95.0, 30.0, 10.0, 60.0], "latMin", "south", -95.0),
        ([-30.0, 90.0001, 10.0, 60.0], "latMax", "north", 90.0001),
    ] {
        let edges = edges.map(Some);
        let clause = format!("is {lat}, a latitude past a pole; it runs from -90 to 90");
        let viewed = refusal(&view_with(edges));
        assert!(
            viewed.ends_with(&format!("camera.{key} {clause}")),
            "{viewed}"
        );
        let drawn =
            fieldglass::render::project(&s.field.source(), &s.cells, &render_options(edges))
                .expect_err("refused");
        assert!(
            drawn
                .to_string()
                .ends_with(&format!("the window's {edge} edge {clause}")),
            "{drawn}"
        );
    }
}

/// The view refuses only what no box target draws. A window Web Mercator
/// can't draw, a band wholly past its ±85.0511°, is read: the same camera
/// draws on Equirectangular, which a reader may switch to, and the renderer
/// refuses it on Web Mercator when it is drawn there.
#[test]
fn a_window_only_web_mercator_refuses_is_read() {
    let s = subject();
    let edges = [Some(86.0), Some(89.0), Some(10.0), Some(60.0)];
    let mut doc: Value = serde_json::from_str(&view_with(edges)).unwrap();
    doc["projection"] = json!({ "target": "web_mercator" });
    let view = read_view(&doc.to_string()).expect("read");
    assert_eq!(
        view.projection.and_then(|p| p.target),
        Some(Projection::WebMercator)
    );
    let mut mercator = render_options(edges);
    mercator.projection = Projection::WebMercator;
    let refused = fieldglass::render::project(&s.field.source(), &s.cells, &mercator)
        .expect_err("outside the Mercator band");
    assert!(refused.to_string().contains("±85.0511°"), "{refused}");
    fieldglass::render::project(&s.field.source(), &s.cells, &render_options(edges))
        .expect("drawn on Equirectangular");
}

//! A Web Mercator map drawn with no size named keeps the shape its window has
//! on the map (#2664).
//!
//! The target spaces its rows evenly in Mercator `y`, so a raster whose width
//! to height is the window's longitude span in radians over its span in `y`
//! has square pixels on the ground, as a web map's tiles do. The raster used
//! to take the Equirectangular one's shape instead, its window in degrees or
//! an array grid's `ni × nj`, and a host that draws the image at the raster's
//! own aspect, as the extension's render panel does, squashed it by about
//! `1 / cos(lat)` away from the equator.
//!
//! The expected ratio is worked here from EPSG:3857's
//! `y = ln(tan(π/4 + φ/2))` over the window `render::project` reports, so the
//! check does not read the engine's own ratio back. Every grid is built in
//! the test: a regular lat/lon array, a 2-D lookup grid and a list of cells,
//! the three ways a box target sizes its raster.

#![cfg(feature = "render")]

use fieldglass::render::{Projected, RenderOptions, probe_pixel, project};
use fieldglass::{GridGeometry, Projection, Resampling, Scan, Source, SpatialIndex};
use fieldglass_core::LatLonParams;

/// Web Mercator `y` for a latitude in degrees, on the unit sphere.
fn mercator_y(lat: f64) -> f64 {
    (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
        .tan()
        .ln()
}

/// Width : height of `[lat_min, lat_max, lon_min, lon_max]` on the map.
fn mercator_aspect([lat_min, lat_max, lon_min, lon_max]: [f64; 4]) -> f64 {
    (lon_max - lon_min).to_radians() / (mercator_y(lat_max) - mercator_y(lat_min))
}

/// Width : height of the same window in degrees, the shape the raster had.
fn degree_aspect([lat_min, lat_max, lon_min, lon_max]: [f64; 4]) -> f64 {
    (lon_max - lon_min) / (lat_max - lat_min)
}

/// A regular lat/lon grid of `ni × nj` points with its first row at
/// `lat_first` and its last at `lat_last`, west to east from `lon_first`.
fn latlon(ni: u32, nj: u32, lats: (f64, f64), lons: (f64, f64)) -> GridGeometry {
    GridGeometry::LatLon(LatLonParams {
        ni,
        nj,
        lat_first: lats.0,
        lon_first: lons.0,
        lat_last: lats.1,
        lon_last: lons.1,
    })
}

/// A lookup grid placed by its centers' positions, row by row.
fn lookup(ni: u32, nj: u32, lats: &[f64], lons: &[f64]) -> GridGeometry {
    GridGeometry::Lookup(SpatialIndex::new(ni, nj, lats, lons).expect("the centers index"))
}

/// The source the map pipeline reads off a geometry.
fn source<'a>(geometry: &'a GridGeometry, family: &'a str) -> Source<'a> {
    let (ni, nj) = geometry.dims().expect("every grid here states its shape");
    Source {
        geometry: Ok(geometry),
        ni,
        nj,
        scan: Scan::north_down(),
        family,
        points_per_row: None,
    }
}

/// One value a cell, each its own index, so a pixel names its cell.
fn values(source: &Source<'_>) -> Vec<Option<f64>> {
    (0..source.ni * source.nj)
        .map(|k| Some(f64::from(k)))
        .collect()
}

/// A nearest-neighbor request on `projection`, over `bounds` when given.
fn options(projection: Projection, bounds: Option<[f64; 4]>) -> RenderOptions {
    let mut o = RenderOptions::new(projection, Resampling::Nearest);
    if let Some([lat_min, lat_max, lon_min, lon_max]) = bounds {
        o.bounds_lat_min = Some(lat_min);
        o.bounds_lat_max = Some(lat_max);
        o.bounds_lon_min = Some(lon_min);
        o.bounds_lon_max = Some(lon_max);
    }
    o
}

fn draw(source: &Source<'_>, projection: Projection, bounds: Option<[f64; 4]>) -> Projected {
    project(source, &values(source), &options(projection, bounds)).expect("projects")
}

/// The raster's width : height is `want`, to the rounding of its short edge.
#[track_caller]
fn assert_shape(label: &str, map: &Projected, want: f64) {
    let (w, h) = (f64::from(map.width), f64::from(map.height));
    let short_edge_error = if want >= 1.0 {
        (h - w / want).abs()
    } else {
        (w - h * want).abs()
    };
    assert!(
        short_edge_error <= 0.5 + 1e-9,
        "{label}: {} × {} is {:.4}:1, wanted {want:.4}:1",
        map.width,
        map.height,
        w / h
    );
}

/// A Web Mercator raster in its window's Mercator shape.
#[track_caller]
fn assert_mercator_shape(label: &str, map: &Projected) {
    let window = map.bounds.expect("a lat/lon box");
    assert_shape(label, map, mercator_aspect(window));
}

/// A regular grid drawn over a named window away from the equator, the
/// issue's first example: 50 to 51°N by 10 to 11.5°E is about 0.954:1 on the
/// map, and was drawn at the array's 2:1 floored to 720 × 360. On
/// Equirectangular the same window is 1.5:1 in degrees, and was drawn at the
/// array's 2:1 too. It is now that shape scaled by the grid's own 40 × 20
/// against its 39° by 19° window, 1.46:1, so a Bounds box equal to the
/// grid's own window draws the grid's own raster.
#[test]
fn a_named_window_at_50n_keeps_its_shape_on_web_mercator() {
    let geometry = latlon(40, 20, (60.0, 41.0), (0.0, 39.0));
    let source = source(&geometry, "regular_ll");
    let window = [50.0, 51.0, 10.0, 11.5];
    let map = draw(&source, Projection::WebMercator, Some(window));
    assert_eq!(map.bounds, Some(window));
    assert_eq!((map.width, map.height), (687, 720));
    assert_mercator_shape("named window", &map);
    let flat = draw(&source, Projection::Equirectangular, Some(window));
    assert_eq!((flat.width, flat.height), (720, 493));
}

/// A Bounds window on a lat/lon grid takes the window's shape in degrees on
/// Equirectangular, at the columns it covers. A global 1° grid over 0 to
/// 60°N by 0 to 10°E is 1:6 and was drawn at the grid's 2:1, 720 × 362; it
/// covers 10 columns, so it is 119 × 720. The shape is scaled by the
/// grid's 360 × 181 against its own window, about 0.5% here. Over its own
/// extent, with no Bounds, the grid is still the 1:1 copy at `ni × nj`
/// (#515).
#[test]
fn a_bounds_window_on_an_array_grid_keeps_its_shape_on_equirectangular() {
    let geometry = latlon(360, 181, (90.0, -90.0), (0.0, 359.0));
    let source = source(&geometry, "regular_ll");
    let own = draw(&source, Projection::Equirectangular, None);
    assert_eq!((own.width, own.height), (720, 362), "unchanged");
    let own_window = own.bounds.expect("a lat/lon box");
    let scale = (360.0 / 181.0) / degree_aspect(own_window);
    let window = [0.0, 60.0, 0.0, 10.0];
    let flat = draw(&source, Projection::Equirectangular, Some(window));
    assert_eq!(flat.bounds, Some(window));
    assert_eq!((flat.width, flat.height), (119, 720), "10 columns, floored");
    assert_shape("1:6 window", &flat, degree_aspect(window) * scale);
    let wide = [40.0, 50.0, -20.0, 40.0];
    let flat = draw(&source, Projection::Equirectangular, Some(wide));
    assert_shape("6:1 window", &flat, degree_aspect(wide) * scale);
    assert_eq!(flat.width, 720, "floored");
}

/// A narrow Bounds box on a fine global grid is drawn at about the columns
/// it covers, not at the grid's whole width. 0 to 50°N by 0 to 1°E on a
/// 0.25° grid covers 4 columns: drawn 1440 wide it was 1157 × 57966 on
/// Equirectangular, 67 million pixels and 1.6 s, and 1076 × 62338 on Web
/// Mercator. At 4 columns it is a 720-tall strip on either.
#[test]
fn a_narrow_bounds_box_is_drawn_at_the_columns_it_covers() {
    let geometry = latlon(1_440, 721, (90.0, -90.0), (0.0, 359.75));
    let source = source(&geometry, "regular_ll");
    let window = [0.0, 50.0, 0.0, 1.0];
    for (projection, want) in [
        (Projection::Equirectangular, degree_aspect(window)),
        (Projection::WebMercator, mercator_aspect(window)),
    ] {
        let map = draw(&source, projection, Some(window));
        let pixels = u64::from(map.width) * u64::from(map.height);
        assert_eq!(map.height, 720, "{projection:?}: floored");
        assert!(map.width <= 16, "{projection:?}: {} wide", map.width);
        assert!(pixels < 16 * 720, "{projection:?}: {pixels} pixels");
        // Within the 0.07% the lat/lon grid's own-window scale adds.
        assert!(
            (f64::from(map.width) - 720.0 * want).abs() <= 1.0,
            "{projection:?}: {} × {}",
            map.width,
            map.height
        );
    }
}

/// A Bounds box equal to an array grid's own window draws the grid's own
/// raster, so the panel's first zoom tick, which turns Bounds on over the
/// window drawn, does not change the map's shape. A 16 × 31 grid of 2° cells
/// spans 30° by 60°: unscaled, that window's 0.5:1 drew it 3% shorter than
/// its 16:31.
#[test]
fn a_bounds_box_over_the_grids_own_window_draws_its_own_raster() {
    for (ni, nj, lats, lons) in [
        (16, 31, (60.0, 0.0), (0.0, 30.0)),
        (40, 20, (60.0, 41.0), (0.0, 39.0)),
        (360, 181, (90.0, -90.0), (0.0, 359.0)),
    ] {
        let geometry = latlon(ni, nj, lats, lons);
        let source = source(&geometry, "regular_ll");
        let auto = draw(&source, Projection::Equirectangular, None);
        let boxed = draw(&source, Projection::Equirectangular, auto.bounds);
        assert_eq!(
            (boxed.width, boxed.height),
            (auto.width, auto.height),
            "{ni} × {nj}"
        );
        assert_eq!(boxed.bounds, auto.bounds, "{ni} × {nj}");
    }
}

/// A regular 20 × 20 grid over 50 to 70°N, the issue's second example, over
/// its own window: about 0.48:1 on the map, and drawn 720 × 720.
#[test]
fn a_square_array_far_from_the_equator_is_drawn_tall_on_web_mercator() {
    let geometry = latlon(20, 20, (70.0, 50.0), (0.0, 20.0));
    let source = source(&geometry, "regular_ll");
    let map = draw(&source, Projection::WebMercator, None);
    let window = map.bounds.expect("a lat/lon box");
    assert!(mercator_aspect(window) < 0.55, "{window:?}");
    assert_eq!((map.width, map.height), (347, 720));
    assert_mercator_shape("20 × 20 at 50–70°N", &map);
}

/// An array grid past the display floor keeps its width, every column of
/// longitude, and takes the Mercator shape for the height: 1,000 × 500 over
/// 40° by 20° at 50 to 70°N is about 0.96:1 on the map, and was drawn at the
/// array's own 2:1. Equirectangular keeps the array's shape.
#[test]
fn an_array_past_the_floor_keeps_its_width_in_the_mercator_shape() {
    let geometry = latlon(1_000, 500, (70.0, 50.0), (0.0, 40.0));
    let source = source(&geometry, "regular_ll");
    let map = draw(&source, Projection::WebMercator, None);
    assert_eq!(map.width, 1_000);
    assert_mercator_shape("1,000 × 500 at 50–70°N", &map);
    let flat = draw(&source, Projection::Equirectangular, None);
    assert_eq!((flat.width, flat.height), (1_000, 500), "unchanged");
}

/// A window much taller than wide keeps every column of the grid. A 0.1°
/// grid over 0 to 85°N by 0 to 10°E is 101 × 851, about 0.056:1 on the map.
/// Sized at its long edge on the height, 851 tall made it 47 wide, dropping
/// more than half its longitude columns; at its width it is 101 wide.
#[test]
fn a_tall_window_keeps_every_column_on_web_mercator() {
    let geometry = latlon(101, 851, (85.0, 0.0), (0.0, 10.0));
    let source = source(&geometry, "regular_ll");
    let map = draw(&source, Projection::WebMercator, None);
    assert_eq!(map.width, 101);
    assert!(map.height > 1_700, "{} tall", map.height);
    assert_mercator_shape("0.1° over 0–85°N", &map);
}

/// The whole ±85.0511° band is the square web map, where Equirectangular
/// keeps a global grid's 2:1: a 1° grid is drawn 720 × 720, not 720 × 362.
#[test]
fn a_global_grid_is_the_square_web_map() {
    let geometry = latlon(360, 181, (90.0, -90.0), (0.0, 359.0));
    let source = source(&geometry, "regular_ll");
    let map = draw(&source, Projection::WebMercator, None);
    assert_eq!((map.width, map.height), (720, 720));
    assert_mercator_shape("global", &map);
}

/// A 2-D lookup grid takes its shape from its window, and on Web Mercator
/// that is the window's shape on the map. A 4 × 4 grid over 50 to 70°N by 0
/// to 20°E was drawn in the window's square shape in degrees.
#[test]
fn a_lookup_grid_far_from_the_equator_takes_its_mercator_shape() {
    let (ni, nj) = (4, 4);
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    for j in 0..nj {
        for i in 0..ni {
            lats.push(70.0 - 20.0 * f64::from(j) / f64::from(nj - 1));
            lons.push(20.0 * f64::from(i) / f64::from(ni - 1));
        }
    }
    let geometry = lookup(ni, nj, &lats, &lons);
    let source = source(&geometry, "curvilinear");
    let map = draw(&source, Projection::WebMercator, None);
    let window = map.bounds.expect("a lat/lon box");
    assert!(
        (degree_aspect(window) - 1.0).abs() < 0.2,
        "a near-square window in degrees: {window:?}"
    );
    assert_eq!(map.height, 720);
    assert_mercator_shape("4 × 4 lookup", &map);
    let flat = draw(&source, Projection::Equirectangular, None);
    assert_shape(
        "4 × 4 lookup, Equirectangular",
        &flat,
        degree_aspect(window),
    );
}

/// A list of a few cells takes its window's Mercator shape at the display
/// floor: 3 cells over 50 to 51°N by 10 to 11.5°E are 687 × 720 on Web
/// Mercator and 720 × 480 on Equirectangular (#2660).
#[test]
fn a_short_list_takes_its_windows_mercator_shape_at_the_floor() {
    let geometry = lookup(3, 1, &[50.0, 50.4, 50.8], &[10.0, 10.5, 11.0]);
    let source = source(&geometry, "curvilinear");
    let window = [50.0, 51.0, 10.0, 11.5];
    let map = draw(&source, Projection::WebMercator, Some(window));
    assert_eq!((map.width, map.height), (687, 720));
    let flat = draw(&source, Projection::Equirectangular, Some(window));
    assert_eq!((flat.width, flat.height), (720, 480), "unchanged");
}

/// A list long enough to reach the floor on its own keeps about one pixel a
/// cell, in the Mercator shape. 2,200 cells over 0.5° of latitude at 60°N by
/// 242° of longitude are about 240:1 on the map, so √(2,200 · 240) ≈ 727
/// wide by 3 tall, where the window in degrees, 484:1, gave 1,032 × 2.
#[test]
fn a_list_past_the_floor_keeps_one_pixel_a_cell_in_the_mercator_shape() {
    let n = 2_200_u32;
    let lats: Vec<f64> = (0..n)
        .map(|k| if k % 2 == 0 { 60.1 } else { 60.4 })
        .collect();
    let lons: Vec<f64> = (0..n)
        .map(|k| 242.0 * f64::from(k) / f64::from(n - 1))
        .collect();
    let geometry = lookup(n, 1, &lats, &lons);
    let source = source(&geometry, "curvilinear");
    let window = [60.0, 60.5, 0.0, 242.0];
    let map = draw(&source, Projection::WebMercator, Some(window));
    let aspect = mercator_aspect(window);
    let cells = f64::from(n);
    assert_eq!(
        (map.width, map.height),
        (
            (cells * aspect).sqrt().round() as u32,
            (cells / aspect).sqrt().round() as u32
        ),
        "one pixel a cell at {aspect:.1}:1"
    );
    assert_eq!((map.width, map.height), (727, 3));
    let flat = draw(&source, Projection::Equirectangular, Some(window));
    assert_eq!((flat.width, flat.height), (1_032, 2), "unchanged");
}

/// Every pixel the probe reads on a Web Mercator map is the one `project`
/// drew, so the readout and the overlays still register with the image at
/// the new shape: the same present or absent, and the same cell's value.
#[test]
fn the_probe_reads_every_pixel_project_draws_on_web_mercator() {
    let regular = latlon(20, 20, (70.0, 50.0), (0.0, 20.0));
    let (ni, nj) = (6, 5);
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    for j in 0..nj {
        for i in 0..ni {
            lats.push(72.0 - 4.0 * f64::from(j) + 0.3 * f64::from(i));
            lons.push(-30.0 + 5.0 * f64::from(i) + 0.2 * f64::from(j));
        }
    }
    let curvilinear = lookup(ni, nj, &lats, &lons);
    let list = lookup(3, 1, &[50.0, 50.4, 50.8], &[10.0, 10.5, 11.0]);
    let cases = [
        ("20 × 20 regular", source(&regular, "regular_ll"), None),
        ("6 × 5 lookup", source(&curvilinear, "curvilinear"), None),
        (
            "3-cell list",
            source(&list, "curvilinear"),
            Some([50.0, 51.0, 10.0, 11.5]),
        ),
    ];
    for (label, source, bounds) in cases {
        let values = values(&source);
        let options = options(Projection::WebMercator, bounds);
        let map = project(&source, &values, &options).expect("projects");
        assert_mercator_shape(label, &map);
        assert_probe_matches(label, &source, &values, &options, &map);
    }
    // And on Equirectangular over a Bounds window, which an array grid now
    // draws in the window's shape.
    let source = source(&regular, "regular_ll");
    let values = values(&source);
    let options = options(Projection::Equirectangular, Some([52.0, 68.0, 2.0, 6.0]));
    let map = project(&source, &values, &options).expect("projects");
    assert_shape("Bounds 1:4", &map, 0.25);
    assert_probe_matches("Equirectangular Bounds", &source, &values, &options, &map);
}

/// Every pixel of `map` probes to the value `project` drew there.
#[track_caller]
fn assert_probe_matches(
    label: &str,
    source: &Source<'_>,
    values: &[Option<f64>],
    options: &RenderOptions,
    map: &Projected,
) {
    let mut present = 0;
    for py in 0..map.height {
        for px in 0..map.width {
            let k = (py * map.width + px) as usize;
            let probe = probe_pixel(source, values, options, px, py)
                .expect("probes")
                .expect("a pixel of the raster");
            let drawn = (map.mask[k] == 1).then_some(map.values[k]);
            assert_eq!(probe.value, drawn, "{label}: pixel ({px}, {py})");
            present += usize::from(drawn.is_some());
        }
    }
    assert!(present > 0, "{label}: something is drawn");
}

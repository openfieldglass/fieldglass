//! An array grid's raster under a window narrower than one of its columns is
//! held to the grid's own long edge (#2703).
//!
//! Such a window covers one column, and the height its shape gives that
//! column grows as the window narrows: on a global 0.25° grid a window 60°
//! tall by 0.001° wide was 1 × 60,083 on Equirectangular and 1 × 75,456 on
//! Web Mercator, and by 1e-7° both reached the pixel budget, 1 × 67,108,864,
//! about 850 MB of buffers. `Session::warp` sizes a window by the same rule
//! without the display floor (#2688), so it reached the same budget. A grid
//! whose columns are far closer than its rows did it with no window at all.
//!
//! Each expected size is worked by hand in its test from the window and the
//! grid, not read back from the engine.

#![cfg(all(feature = "render", feature = "grib2"))]

use fieldglass::render::{RenderOptions, project};
use fieldglass::{
    DecodeOptions, Field, GridGeometry, Projection, Resampling, Scan, Session, Source, WarpOptions,
};
use fieldglass_core::LatLonParams;

/// A global 0.25° grid, 1440 × 721, as `ecmwf_ccsds_latlon.grib2` is.
const ECMWF: &str = "../fieldglass-grib2/tests/fixtures/ecmwf_ccsds_latlon.grib2";

/// Web Mercator `y` for a latitude in degrees, on the unit sphere.
fn mercator_y(lat: f64) -> f64 {
    (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
        .tan()
        .ln()
}

/// A regular lat/lon grid of `ni × nj` points.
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

/// `(width, height)` of a nearest draw of `geometry` on `projection`, over
/// `bounds` when given.
fn drawn(geometry: &GridGeometry, projection: Projection, bounds: Option<[f64; 4]>) -> (u32, u32) {
    let (ni, nj) = geometry.dims().expect("the grid states its shape");
    let source = Source {
        geometry: Ok(geometry),
        ni,
        nj,
        scan: Scan::north_down(),
        family: "latlon",
        points_per_row: None,
    };
    let cells: Vec<Option<f64>> = (0..ni * nj).map(|k| Some(f64::from(k))).collect();
    let mut options = RenderOptions::new(projection, Resampling::Nearest);
    if let Some([lat_min, lat_max, lon_min, lon_max]) = bounds {
        options.bounds_lat_min = Some(lat_min);
        options.bounds_lat_max = Some(lat_max);
        options.bounds_lon_min = Some(lon_min);
        options.bounds_lon_max = Some(lon_max);
    }
    let map = project(&source, &cells, &options).expect("projects");
    assert_eq!(
        map.values.len(),
        (map.width as usize) * (map.height as usize),
        "the buffer is the raster it says it is"
    );
    (map.width, map.height)
}

/// The global 0.25° grid, north to south, west to east from 0°E.
fn global() -> GridGeometry {
    latlon(1440, 721, (90.0, -90.0), (0.0, 359.75))
}

/// The issue's boxes on the global grid, on both box targets.
///
/// The grid closes on itself in longitude, so its own window is 360° by
/// 180°, and its `1440 × 721` is `(1440 / 721) / (360 / 180) = 0.998613` of
/// that window's shape.
///
/// Each box covers `1440 × width / 360` columns, under one, so one. Its height
/// at that column, from its shape alone, was `1 / aspect`: on
/// Equirectangular the box's degrees scaled by how `1440 × 721` differs from
/// its own window, `(0.001 / 60) × 0.998613`, so 1 × 60,083;
/// on Web Mercator its span in radians over its span in `y`,
/// `0.001° / y(60°N) = 1.7453e-5 / 1.31696`, so 1 × 75,456. The 1e-7° box
/// was larger than the budget on both.
///
/// The long edge is now held to the grid's own: `max(ni, nj)`, 1440, on
/// Equirectangular, and on Web Mercator the larger of `ni` and its `nj`
/// rows as the map draws them: times the band's span in `y` over its span
/// in latitude, in radians, and times how much taller than wide a cell is,
/// 0.998613. For 0 to 60°N the stretch is `1.31696 / 1.04720 = 1.258`, so
/// `721 × 1.258 × 0.9986 = 906`; for 80°S to 80°N, `2 × 2.43625 / 2.79253
/// = 1.745`, so 1256. Each is under 1440,
/// and the display floor, 720, is too. So every box is 1 × 1440: the width,
/// `1440 / 60,083` of a pixel and less, keeps its one pixel.
#[test]
fn a_box_narrower_than_a_column_is_held_to_the_grids_long_edge() {
    let grid = global();
    let boxes = [[0.0, 60.0, 0.0, 0.001], [-80.0, 80.0, 0.0, 1e-7]];
    for bounds in boxes {
        for projection in [Projection::Equirectangular, Projection::WebMercator] {
            assert_eq!(
                drawn(&grid, projection, Some(bounds)),
                (1, 1440),
                "{projection:?} over {bounds:?}"
            );
        }
    }
}

/// A box as narrow but short keeps the height its shape gives it: 0.001°
/// wide by 0.25° tall is one column of `0.25 / 0.001 / 0.998613 = 250.3`
/// rows, raised by the display floor `720 / 250.3 = 2.88` times, so 3 × 720,
/// as it was. The cap binds only past the grid's long edge.
#[test]
fn a_narrow_box_inside_the_long_edge_is_unchanged() {
    assert_eq!(
        drawn(
            &global(),
            Projection::Equirectangular,
            Some([10.0, 10.25, 0.0, 0.001])
        ),
        (3, 720)
    );
}

/// A grid whose columns are far closer together than its rows reaches the
/// same extreme with no window at all: 2 × 801 with its columns 1e-6° apart
/// and its rows 0.1° apart, from 0 to 80°N.
///
/// On Web Mercator its own window is `1e-6° = 1.7453e-8` rad across by
/// `y(80°N) = 2.43625` down, a 7.164e-9 aspect, so its 2 columns were
/// 2.79e8 rows, held only by the budget to 1 × 67,108,864. Its cells are
/// `0.1 / 1e-6` times taller than wide, counted as 2, so its rows as the
/// map draws them are `801 × 2.43625 / 1.39626 × 2 = 801 × 1.744834 × 2 =
/// 2795.2`, past its `ni` and the floor: 1 × 2795. On Equirectangular a
/// lat/lon grid over its own window is its `ni × nj` copy, which the floor
/// leaves alone past 720: 2 × 801.
#[test]
fn a_grid_of_hairline_columns_is_held_to_its_rows_on_web_mercator() {
    let grid = latlon(2, 801, (80.0, 0.0), (0.0, 1e-6));
    assert_eq!(drawn(&grid, Projection::WebMercator, None), (1, 2795));
    assert_eq!(drawn(&grid, Projection::Equirectangular, None), (2, 801));
}

/// The stretch is read over the band the map keeps. Bounds from 0 to 90°N
/// over the same grid is drawn from 0 to 85.0511°N, whose span in `y` is
/// `π`, over `1.484422` rad of latitude: `801 × 2.116374 × 2 = 3390.4`, so
/// 1 × 3390. Read over the 90° asked for, the stretch would be `π / (π / 2)
/// = 2` and the raster 1 × 3204.
#[test]
fn the_stretch_is_read_over_the_band_web_mercator_keeps() {
    let grid = latlon(2, 801, (80.0, 0.0), (0.0, 1e-6));
    assert_eq!(
        drawn(&grid, Projection::WebMercator, Some([0.0, 90.0, 0.0, 1e-6])),
        (1, 3390)
    );
}

/// A grid of square cells far from the equator is drawn taller than its
/// `max(ni, nj)` on Web Mercator, and keeps every column: 400 × 400 of 0.05°
/// cells from 60°N to 79.95°N by 0 to 19.95°E. Its own window is
/// `19.95° = 0.348193` rad across by `y(79.95°N) − y(60°N) = 2.43131 −
/// 1.31696 = 1.11435` down, so its 400 columns are `400 / 0.312463 = 1280.2`
/// rows. Its cells are square, so its rows as the map draws them are `400 ×
/// (19.95 / 19.95) / 0.312463 = 1280.2` too: the cap is that height and the
/// width stays 400. Held to `max(ni, nj)` and the floor, it would be
/// 225 × 720.
#[test]
fn a_high_latitude_grid_keeps_its_columns_on_web_mercator() {
    let grid = latlon(400, 400, (79.95, 60.0), (0.0, 19.95));
    assert_eq!(drawn(&grid, Projection::WebMercator, None), (400, 1280));
}

/// The 0.25° grid through `Session::warp`, which takes no floor (#2688).
fn warp(field: &Field, bounds: [f64; 4]) -> (u32, u32) {
    let mut options = WarpOptions::new(Resampling::Nearest);
    options.bounds = Some(bounds);
    let session = Session::open(std::fs::read(ECMWF).expect("reads")).expect("opens");
    let warped = session.warp(field, &options).expect("warps");
    assert_eq!(
        warped.values.len(),
        (warped.width as usize) * (warped.height as usize),
        "the buffer is the raster it says it is"
    );
    (warped.width, warped.height)
}

fn ecmwf_field() -> Field {
    let session = Session::open(std::fs::read(ECMWF).expect("reads")).expect("opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    assert_eq!((field.ni, field.nj), (1440, 721));
    field
}

/// A warp with no size named over a window narrower than a column is held
/// to the grid's long edge, 1440, as the render path is: the same two boxes
/// as above, by the same Equirectangular rule with no floor. The 1e-7° one
/// came back 1 × 67,108,864 values, 512 MiB of `f64` and 256 MiB of `f32` in
/// the browser host. A window under the long edge is the cells it covers, as
/// before: 0.01° by 1° is one column of `1 / 0.01 / 0.998613 = 100.14`
/// rows, 1 × 100.
#[test]
fn a_warp_over_a_window_narrower_than_a_column_is_held_to_the_long_edge() {
    let field = ecmwf_field();
    assert_eq!(warp(&field, [0.0, 60.0, 0.0, 0.001]), (1, 1440));
    assert_eq!(warp(&field, [-80.0, 80.0, 0.0, 1e-7]), (1, 1440));
    assert_eq!(warp(&field, [0.0, 1.0, 0.0, 0.01]), (1, 100));
}

/// The expected Mercator spans above, worked from EPSG:3857's `y`.
#[test]
fn the_worked_mercator_spans_hold() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-4;
    assert!(close(mercator_y(60.0), 1.31696));
    assert!(close(mercator_y(80.0), 2.43625));
    assert!(close(mercator_y(79.95), 2.43131));
}

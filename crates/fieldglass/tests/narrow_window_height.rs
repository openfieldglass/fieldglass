//! An array grid's raster under a window narrower than one of its columns is
//! held to the rows the grid has in that window (#2703).
//!
//! Such a window covers one column, and the height its shape gives that
//! column grows as the window narrows: on a global 0.25° grid a window 60°
//! tall by 0.001° wide was 1 × 60,083 on Equirectangular and 1 × 75,456 on
//! Web Mercator, and by 1e-7° both reached the pixel budget, 1 × 67,108,864,
//! about 850 MB of buffers. `Session::warp` sizes a window by the same rule
//! without the display floor (#2688), so it reached the same budget. A grid
//! whose columns are far closer than its rows did it with no window at all.
//!
//! The height is now held to the rows the grid's own density gives the
//! window. Any window at least a column wide is already that tall, so only
//! the narrow one, and a degenerate grid, change: a window taller than the
//! grid keeps every column it had.
//!
//! Each expected size is worked by hand in its test from the window and the
//! grid, not read back from the engine.

#![cfg(all(feature = "render", feature = "grib2"))]

use fieldglass::render::{RenderOptions, project};
use fieldglass::{
    DecodeOptions, Field, GridGeometry, Projection, Resampling, Scan, Session, Source, WarpOptions,
};
use fieldglass_core::{LatLonParams, RotatedLatLonParams};

/// A global 0.25° grid, 1440 × 721, as `ecmwf_ccsds_latlon.grib2` is.
const ECMWF: &str = "../fieldglass-grib2/tests/fixtures/ecmwf_ccsds_latlon.grib2";
/// HRRR's 1799 × 1059 Lambert grid.
const HRRR: &str = "../fieldglass-grib2/tests/fixtures/hrrr_complex_spd_lambert.grib2";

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

fn options(projection: Projection, bounds: Option<[f64; 4]>) -> RenderOptions {
    let mut options = RenderOptions::new(projection, Resampling::Nearest);
    if let Some([lat_min, lat_max, lon_min, lon_max]) = bounds {
        options.bounds_lat_min = Some(lat_min);
        options.bounds_lat_max = Some(lat_max);
        options.bounds_lon_min = Some(lon_min);
        options.bounds_lon_max = Some(lon_max);
    }
    options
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
    let map = project(&source, &cells, &options(projection, bounds)).expect("projects");
    assert_eq!(
        map.values.len(),
        (map.width as usize) * (map.height as usize),
        "the buffer is the raster it says it is"
    );
    (map.width, map.height)
}

/// [`drawn`], and the distinct grid rows the raster puts on pixels.
fn drawn_rows(
    geometry: &GridGeometry,
    projection: Projection,
    bounds: Option<[f64; 4]>,
) -> (u32, u32, usize) {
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
    let map = project(&source, &cells, &options(projection, bounds)).expect("projects");
    let rows: std::collections::BTreeSet<u32> = map
        .values
        .iter()
        .zip(&map.mask)
        .filter(|(_, m)| **m == 1)
        .map(|(v, _)| *v as u32 / ni)
        .collect();
    (map.width, map.height, rows.len())
}

/// [`drawn_rows`], and the distinct grid columns the raster puts on pixels.
fn drawn_cells(
    geometry: &GridGeometry,
    projection: Projection,
    bounds: Option<[f64; 4]>,
) -> (u32, u32, usize, usize) {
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
    let map = project(&source, &cells, &options(projection, bounds)).expect("projects");
    let shown: Vec<u32> = map
        .values
        .iter()
        .zip(&map.mask)
        .filter(|(_, m)| **m == 1)
        .map(|(v, _)| *v as u32)
        .collect();
    let rows: std::collections::BTreeSet<u32> = shown.iter().map(|v| v / ni).collect();
    let columns: std::collections::BTreeSet<u32> = shown.iter().map(|v| v % ni).collect();
    (map.width, map.height, rows.len(), columns.len())
}

/// The global 0.25° grid, north to south, west to east from 0°E.
fn global() -> GridGeometry {
    latlon(1440, 721, (90.0, -90.0), (0.0, 359.75))
}

/// The issue's boxes on the global grid, on both box targets.
///
/// The grid closes on itself in longitude, so its own window is 360° by
/// 180°, and its `1440 × 721` is `(1440 / 721) / (360 / 180) = 0.998613` of
/// that window's shape. Each box covers `1440 × width / 360` columns, under
/// one, so one. Its height at that column, from its shape alone, was
/// `1 / aspect`: on Equirectangular `(0.001 / 60) × 0.998613`, so
/// 1 × 60,083; on Web Mercator its span in radians over its span in `y`,
/// `0.001° / y(60°N) = 1.7453e-5 / 1.31696`, so 1 × 75,456. The 1e-7° box
/// was past the budget on both.
///
/// The height is now held to the rows the grid's density gives the box. On
/// Equirectangular that is 721 rows over 180°: `721 × 60 / 180 = 240.3` and
/// `721 × 160 / 180 = 640.9`, both raised to the display floor, so 1 × 720.
/// On Web Mercator it is rows per unit of `y`, the columns' density since
/// the pixels are square, `1440 / 2π = 229.18`, under twice the rows' (721
/// over the kept ±85.0511°, 2.96884 rad, so 485.7): `229.18 × 1.31696 =
/// 301.8`, raised to 1 × 720, and `229.18 × 2 × 2.43625 = 1116.7`, so
/// 1 × 1117. Its 641 rows in view are under the floor, so it keeps each of
/// them on a pixel (#2706): its rows are closest in `y` at the equator,
/// 0.25° of it, `4.8725 / 0.0043633 = 1116.7` steps over the box, so
/// 1117 steps, 1 × 1118. The 1117 rows it has already put all 641 on
/// pixels, and a raise that lands no more of them is not made (#2792).
#[test]
fn a_box_narrower_than_a_column_is_held_to_the_rows_in_view() {
    let grid = global();
    let tall = [0.0, 60.0, 0.0, 0.001];
    let hairline = [-80.0, 80.0, 0.0, 1e-7];
    assert_eq!(
        drawn(&grid, Projection::Equirectangular, Some(tall)),
        (1, 720)
    );
    assert_eq!(
        drawn(&grid, Projection::Equirectangular, Some(hairline)),
        (1, 720)
    );
    assert_eq!(drawn(&grid, Projection::WebMercator, Some(tall)), (1, 720));
    assert_eq!(
        drawn_rows(&grid, Projection::WebMercator, Some(hairline)),
        (1, 1117, 641)
    );
}

/// A box whose width is subnormal has an aspect whose reciprocal overflows
/// to infinity, and was scaled by `cap / ∞`, a NaN height: 720 × 720 on the
/// map and 1 × 1 from a warp. It takes the rows in view like any other
/// narrow box: 240.3 in 60°, raised to 1 × 720.
#[test]
fn a_box_of_subnormal_width_is_held_to_the_rows_in_view() {
    let bounds = Some([0.0, 60.0, 0.0, 1e-310]);
    assert_eq!(
        drawn(&global(), Projection::Equirectangular, bounds),
        (1, 720)
    );
}

/// A box as narrow but short is under the floor either way: 0.001° wide by
/// 0.25° tall is one column of `0.25 / 0.001 / 0.998613 = 250.3` rows,
/// raised by the floor `720 / 250.3 = 2.88` times, so 3 × 720, as it was.
/// The grid has `721 × 0.25 / 180 = 1.0` row in it, under the floor, so the
/// cap is the floor.
#[test]
fn a_narrow_box_under_the_floor_keeps_its_floored_shape() {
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
/// `0.1 / 1e-6 = 1e5` times taller than wide, step for step, so its
/// columns' density, `2 / 1.7453e-8`, is counted at `2 / 1e5` of itself,
/// as cells twice as tall as wide would give: 2291.83 per unit of `y`, and
/// `2291.83 × 2.43625 = 5583.5`, so 1 × 5583. On Equirectangular its cells
/// are not square, so it takes its window's shape rather than its `ni × nj`
/// copy (#2706), held to the 1,602 pixels that copy had: 1 × 1602, as the
/// rotated grid of the same shape is.
#[test]
fn a_grid_of_hairline_columns_is_held_to_its_rows_on_web_mercator() {
    let grid = latlon(2, 801, (80.0, 0.0), (0.0, 1e-6));
    assert_eq!(drawn(&grid, Projection::WebMercator, None), (1, 5583));
    assert_eq!(drawn(&grid, Projection::Equirectangular, None), (1, 1602));
}

/// The window's height is read over the band the map keeps. Bounds from
/// 10°S to 90°N over the same grid is drawn from 10°S to 85.0511°N, whose
/// span in `y` is `0.17543 + π = 3.31702`: `2291.83 × 3.31702 = 7602.0`,
/// so 1 × 7602.
#[test]
fn the_window_is_read_over_the_band_web_mercator_keeps() {
    let grid = latlon(2, 801, (80.0, 0.0), (0.0, 1e-6));
    assert_eq!(
        drawn(
            &grid,
            Projection::WebMercator,
            Some([-10.0, 90.0, 0.0, 1e-6])
        ),
        (1, 7602)
    );
}

/// A grid of two columns whose cells are 1.5 times as tall as wide keeps
/// both, on Web Mercator: 2 × 331 with its columns 0.1° apart and its rows
/// 0.15°, from 0 to 49.5°N. Its two columns over its own window are `2 ×
/// y(49.5°N) / 0.1° = 2 × 0.997434 / 1.745329e-3 = 1142.7` rows, so
/// 2 × 1143. The cell shape is read step for step, one step across and 330
/// down. Read as `ni` and `nj` over the spans, as the previous head did,
/// its columns' density, `2 / 0.1° = 20` a degree, was set against its
/// rows', `331 / 49.5° = 6.69`, as if its cells were 2.99 times as tall as
/// wide, and the height was held to 764: 1 × 764, one column lost. The same at 1.83 to 1:
/// 2 × 674, 0.05° apart across and 0.0915° down to 61.58°N, is `2 ×
/// y(61.58°N) / 0.05° = 3147.7` rows, 2 × 3148, where it was 1 × 1723.
#[test]
fn a_two_column_grid_of_tall_cells_keeps_both_columns_on_web_mercator() {
    let grid = latlon(2, 331, (49.5, 0.0), (0.0, 0.1));
    assert_eq!(drawn(&grid, Projection::WebMercator, None), (2, 1143));
    let grid = latlon(2, 674, (673.0 * 0.0915, 0.0), (0.0, 0.05));
    assert_eq!(drawn(&grid, Projection::WebMercator, None), (2, 3148));
}

/// A grid that closes on itself in longitude has `ni` steps round the
/// circle, not `ni - 1`. 1440 columns of 0.25° by 313 rows 0.55° apart, from
/// 85.8°S to 85.8°N, has cells `0.55 / 0.25 = 2.2` times as tall as wide,
/// so its columns' density, `1440 / 2π = 229.18`, counts at `2 / 2.2` of
/// itself, 208.35, over the kept band's `2π`: 1309.09, and the 1440 × 1440
/// map is scaled to 1309 × 1309. Read with 1439 steps across 360°, the
/// cells would be 2.1985 to 1, and the map 1310 × 1310.
#[test]
fn a_periodic_grid_counts_its_steps_round_the_circle() {
    let grid = latlon(1440, 313, (85.8, -85.8), (0.0, 359.75));
    assert_eq!(drawn(&grid, Projection::WebMercator, None), (1309, 1309));
}

/// A rotated grid whose columns are far closer than its rows is reshaped
/// over its own window, 1e-6° by 80°, to 1 column of its 2 × 801 = 1602
/// cells, and its rows are held to those cells rather than to the `80 /
/// 1e-6 = 8e7` that column's shape gives it: 1 × 1602, under Auto and under
/// Bounds over its own window alike. The pole is where it is, so the grid
/// is also its geographic self.
#[test]
fn a_degenerate_rotated_grid_is_held_to_its_cells() {
    let grid = GridGeometry::RotatedLatLon(RotatedLatLonParams {
        ni: 2,
        nj: 801,
        lat_first: 0.0,
        lon_first: 0.0,
        lat_last: 80.0,
        lon_last: 1e-6,
        south_pole_lat: -90.0,
        south_pole_lon: 0.0,
        angle_of_rotation: 0.0,
    });
    assert_eq!(drawn(&grid, Projection::Equirectangular, None), (1, 1602));
    let own = grid.render_window().expect("the grid has a window");
    let own = [own.lat_min, own.lat_max, own.lon_min, own.lon_max];
    assert_eq!(
        drawn(&grid, Projection::Equirectangular, Some(own)),
        (1, 1602)
    );
}

/// The same under the floor: 2 × 30 such cells, whose copy the floor
/// raised to 48 × 720, are held to that copy's 34,560 pixels, one column of
/// them, where the column's shape gave it `29 / 1e-6 = 2.9e7`; and that
/// column to the 32,767 pixels a canvas takes on a side (#2792): 1 × 32,767.
/// The pixels, not the 60 cells, bound it, because a grid under the floor
/// reshaped to its window can be drawn taller than 720 with no more pixels
/// than its copy had, as GOES-16's CMI is at 687 × 754.
#[test]
fn a_degenerate_rotated_grid_under_the_floor_is_held_to_its_copys_pixels() {
    let grid = GridGeometry::RotatedLatLon(RotatedLatLonParams {
        ni: 2,
        nj: 30,
        lat_first: 0.0,
        lon_first: 0.0,
        lat_last: 29.0,
        lon_last: 1e-6,
        south_pole_lat: -90.0,
        south_pole_lon: 0.0,
        angle_of_rotation: 0.0,
    });
    assert_eq!(drawn(&grid, Projection::Equirectangular, None), (1, 32_767));
}

/// A grid of square cells far from the equator is drawn taller than its
/// `max(ni, nj)` on Web Mercator, and keeps every column: 400 × 400 of 0.05°
/// cells from 60°N to 79.95°N by 0 to 19.95°E. Its own window is
/// `19.95° = 0.348193` rad across by `y(79.95°N) − y(60°N) = 2.43131 −
/// 1.31696 = 1.11435` down, so its 400 columns are `400 / 0.312463 = 1280.2`
/// rows, its columns' density over its own height. Held to `max(ni, nj)`
/// and the floor, it would be 225 × 720.
#[test]
fn a_high_latitude_grid_keeps_its_columns_on_web_mercator() {
    let grid = latlon(400, 400, (79.95, 60.0), (0.0, 19.95));
    assert_eq!(drawn(&grid, Projection::WebMercator, None), (400, 1280));
}

/// A window taller than the grid keeps the columns its density gives it,
/// and spends pixels on the part the grid does not reach (#2703's review):
/// the rows the grid's density gives it are its height already.
///
/// 100 × 100 of 0.1° cells over 40 to 49.9°N by 0 to 9.9°E, under 0 to
/// 90°N by 4 to 5°E: 10 columns, and on Equirectangular `10 × 90 /
/// 0.99 = 909.1` rows, 10 × 909. Held to `max(ni, nj)` and the floor it was
/// 8 × 720. On Web Mercator its columns' density is `100 / 0.172788 =
/// 578.7` per unit of `y` (under twice its rows', `200 / 0.172788`), over
/// the kept band's `π`: 1818.1, so 10 × 1818, where it was 4 × 720.
///
/// Both of the grid's edges are inside the box, and its 100 rows, under
/// the floor, are a strip that keeps every row (#2706). Its north and
/// south rows are drawn over only the half of their cell inside the grid,
/// 0.05°, so the box's pixel rows must be no further apart than that:
/// `90 / 0.05 + 1 = 1801` rows on Equirectangular, 20 × 1801, where 909
/// rows 0.099° apart could step over an edge row. Here they do not: the
/// 909 rows already put all 100 rows on pixels, so that raise is not made
/// (#2792). On Web Mercator the half step at 40°N is
/// `y(40.05°N) − y(40°N) = 0.00114` over the kept band's 3.1313 of `y`,
/// 2758 rows, 15 × 2758, which its 1818 rows needed. Both keep every row.
/// The box's 4 to 5°E holds 11 of the grid's columns, 4.0 to 5.0°E: Web
/// Mercator's 15 pixel columns show all 11. On Equirectangular the 10.1
/// columns the grid's density gives the box were rounded down to 10 pixel
/// columns, which showed 10 of them, so the raster is widened to the 11
/// the box holds, 11 × 990 in its shape (#2814).
#[test]
fn a_window_taller_than_the_grid_keeps_its_columns() {
    let grid = latlon(100, 100, (49.9, 40.0), (0.0, 9.9));
    let bounds = Some([0.0, 90.0, 4.0, 5.0]);
    assert_eq!(
        drawn_cells(&grid, Projection::Equirectangular, bounds),
        (11, 990, 100, 11)
    );
    assert_eq!(
        drawn_cells(&grid, Projection::WebMercator, bounds),
        (15, 2758, 100, 11)
    );
}

/// The same on a committed fixture: HRRR on Web Mercator under its own
/// window made twice as tall, the way a user zooms out. Its 1799 columns
/// over its own window are 995 rows; over twice the latitude span the
/// columns' density gives 2198, the raster master drew. Held to its long
/// edge it was 1473 × 1799, a fifth of its columns gone.
#[test]
fn hrrr_zoomed_out_keeps_its_columns_on_web_mercator() {
    let session = Session::open(std::fs::read(HRRR).expect("reads")).expect("opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let cells: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    let auto = project(
        &field.source(),
        &cells,
        &options(Projection::WebMercator, None),
    )
    .expect("projects");
    assert_eq!((auto.width, auto.height), (1799, 995));
    let [lat_min, lat_max, lon_min, lon_max] = auto.bounds.expect("a box target");
    let half = (lat_max - lat_min) / 2.0;
    let tall = [lat_min - half, lat_max + half, lon_min, lon_max];
    let map = project(
        &field.source(),
        &cells,
        &options(Projection::WebMercator, Some(tall)),
    )
    .expect("projects");
    assert_eq!((map.width, map.height), (1799, 2198));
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
/// to the rows the grid has in it, as the render path is, with no floor:
/// `721 × 60 / 180 = 240.3` rows in 60°, 640.9 in 160° and 4.0 in 1°. The
/// 1e-7° one came back 1 × 67,108,864 values, 512 MiB of `f64` and 256 MiB
/// of `f32` in the browser host, and the 1° one 1 × 100. The subnormal
/// width came back 1 × 1.
#[test]
fn a_warp_over_a_window_narrower_than_a_column_is_held_to_the_rows_in_view() {
    let field = ecmwf_field();
    assert_eq!(warp(&field, [0.0, 60.0, 0.0, 0.001]), (1, 240));
    assert_eq!(warp(&field, [-80.0, 80.0, 0.0, 1e-7]), (1, 641));
    assert_eq!(warp(&field, [0.0, 1.0, 0.0, 0.01]), (1, 4));
    assert_eq!(warp(&field, [0.0, 60.0, 0.0, 1e-310]), (1, 240));
}

/// The expected Mercator spans above, worked from EPSG:3857's `y`.
#[test]
fn the_worked_mercator_spans_hold() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-4;
    assert!(close(mercator_y(60.0), 1.31696));
    assert!(close(mercator_y(80.0), 2.43625));
    assert!(close(mercator_y(79.95), 2.43131));
    assert!(close(mercator_y(10.0), 0.17543));
}

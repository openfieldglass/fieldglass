//! A lat/lon or Gaussian grid whose cells are not square takes the shape of
//! its window in degrees on Equirectangular (#2706).
//!
//! Such a grid was drawn as a 1:1 copy at `ni × nj` (#515), which is its
//! shape in degrees only when its cells are square. MERRA-2's 576 × 361
//! cells are 0.625° × 0.5°, so the copy is 1.60:1 over a window of 2:1, 20%
//! too narrow. An octahedral Gaussian grid reaches the renderer as its
//! regular sibling, `4N + 16` columns over `2N` rows, so O32's 144 × 64 is
//! 2.25:1 over a window of 2.05:1. It is now drawn as a rotated or projected
//! grid is (#2683): with about the pixels its floored copy had, in its
//! window's shape, raised to the 720 floor again where that leaves it short.
//!
//! The expected shape is worked from the window `render::project` reports,
//! so the check does not read the engine's sizing back.

#![cfg(all(feature = "render", feature = "grib2"))]

use fieldglass::render::{Projected, RenderOptions, project};
use fieldglass::{
    DecodeOptions, Field, GridGeometry, Projection, Resampling, Scan, Session, Source, WarpOptions,
};
use fieldglass_core::{GaussianParams, LatLonParams, MercatorParams, gaussian_latitudes};

const GRIB2: &str = "../fieldglass-grib2/tests/fixtures";
#[cfg(feature = "netcdf")]
const NETCDF: &str = "../fieldglass-netcdf/tests/fixtures";

/// Every committed GRIB2 fixture on a lat/lon or Gaussian grid whose cells
/// are not square, with its cell width over height: the octahedral O32 0.90,
/// a band of N8 rows cut at 45° columns 2.06, the three second-order
/// fixtures 0.40, and `i_negative_latlon` 11. That last one's real cells are
/// 2° by 2°, scanning east to west; it is misplaced over 330° until
/// east-to-west placement lands, and reads as 22° by 2° cells until then.
const GRIB2_FIXTURES: &[&str] = &[
    "octahedral_gaussian_o32.grib2",
    "band_cut_gaussian_n8.grib2",
    "i_negative_latlon.grib2",
    "spd1_mvm1_seed_missing.grib2",
    "spd2_bitmap_leading_masked.grib2",
    "spd2_mvm1_seeds_missing.grib2",
];

/// The NetCDF and HDF5 fixtures on such a grid, by variable: cells 10 and 9
/// times as wide as tall.
#[cfg(feature = "netcdf")]
const NETCDF_FIXTURES: &[(&str, &str)] = &[
    ("hdf5_external_storage.h5", "field"),
    ("hdf5_virtual_dataset.h5", "field"),
    ("netcdf4_dimscale.nc", "temperature"),
    ("non_finite_coordinates.nc", "placed"),
];

/// Square-cell fixtures, which keep their floored `ni × nj` copy: a global
/// 0.25° grid, a 16 × 31 grid of 2° cells whose copy is 3% wider than its
/// window, a regular N32 Gaussian grid, the reduced N32 one widened to its
/// regular sibling, and a global 2.5° grid.
const SQUARE_FIXTURES: &[(&str, (u32, u32))] = &[
    ("ecmwf_ccsds_latlon.grib2", (1440, 721)),
    ("regular_latlon_surface.grib2", (372, 720)),
    ("regular_gaussian_f32.grib2", (720, 360)),
    ("reduced_gaussian_pressure_level.grib2", (720, 360)),
    ("gfs_c255_latlon.grib2", (720, 365)),
];

fn open(path: &str) -> Session {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    Session::open(bytes).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The first field of a GRIB2 fixture.
fn grib2(name: &str) -> Field {
    open(&format!("{GRIB2}/{name}"))
        .decode(0, &DecodeOptions::default())
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The first plane of a NetCDF variable, on its two trailing axes.
#[cfg(feature = "netcdf")]
fn netcdf(name: &str, variable: &str) -> Field {
    let session = open(&format!("{NETCDF}/{name}"));
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == variable)
        .unwrap_or_else(|| panic!("{name}: {variable} is listed"));
    let last = v.dims.len() as u32 - 1;
    let first =
        fieldglass::Selection::from_indices(&v.dims, &[last - 1, last], &vec![0; v.dims.len()])
            .expect("one index per axis");
    session
        .decode_slice(v.index, last - 1, last, &first, &DecodeOptions::default())
        .unwrap_or_else(|e| panic!("{name}#{variable}: {e}"))
}

/// Every non-square-cell fixture as `(label, field)`.
fn fixtures() -> Vec<(String, Field)> {
    let mut out: Vec<(String, Field)> = GRIB2_FIXTURES
        .iter()
        .map(|name| (name.to_string(), grib2(name)))
        .collect();
    #[cfg(feature = "netcdf")]
    out.extend(
        NETCDF_FIXTURES
            .iter()
            .map(|(name, variable)| (format!("{name}#{variable}"), netcdf(name, variable))),
    );
    out
}

/// The field's cells as `project` takes them.
fn cells(field: &Field) -> Vec<Option<f64>> {
    (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect()
}

fn options(bounds: Option<[f64; 4]>) -> RenderOptions {
    options_on(Projection::Equirectangular, bounds)
}

fn options_on(projection: Projection, bounds: Option<[f64; 4]>) -> RenderOptions {
    let mut o = RenderOptions::new(projection, Resampling::Nearest);
    if let Some([lat_min, lat_max, lon_min, lon_max]) = bounds {
        o.bounds_lat_min = Some(lat_min);
        o.bounds_lat_max = Some(lat_max);
        o.bounds_lon_min = Some(lon_min);
        o.bounds_lon_max = Some(lon_max);
    }
    o
}

/// Draw `field` on Equirectangular, over `bounds` when given.
fn draw(field: &Field, bounds: Option<[f64; 4]>) -> Projected {
    project(&field.source(), &cells(field), &options(bounds)).expect("the grid draws")
}

/// MERRA-2's grid: 576 × 361 points of 0.625° by 0.5°, global.
fn merra2() -> GridGeometry {
    GridGeometry::LatLon(LatLonParams {
        ni: 576,
        nj: 361,
        lat_first: 90.0,
        lon_first: -180.0,
        lat_last: -90.0,
        lon_last: 179.375,
    })
}

/// Draw `geometry` with each cell holding its index, over `bounds` when given.
fn draw_synthetic(geometry: &GridGeometry, bounds: Option<[f64; 4]>) -> Projected {
    draw_synthetic_on(geometry, Projection::Equirectangular, bounds)
}

/// [`draw_synthetic`] on `projection`.
fn draw_synthetic_on(
    geometry: &GridGeometry,
    projection: Projection,
    bounds: Option<[f64; 4]>,
) -> Projected {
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
    project(&source, &cells, &options_on(projection, bounds)).expect("projects")
}

/// The cells of an `ni`-column grid drawn by [`draw_synthetic_on`] that are
/// on some pixel, and the distinct rows among them.
fn cells_shown(map: &Projected, ni: u32) -> (usize, usize) {
    let mut cells = std::collections::BTreeSet::new();
    for (v, m) in map.values.iter().zip(&map.mask) {
        if *m == 1 {
            cells.insert(*v as u64);
        }
    }
    let rows: std::collections::BTreeSet<u64> = cells.iter().map(|k| k / u64::from(ni)).collect();
    (cells.len(), rows.len())
}

/// A global strip of `ni × nj` cells, `dlat` tall, from the equator north.
fn global_strip(ni: u32, nj: u32, dlat: f64) -> GridGeometry {
    global_band(ni, nj, dlat, 0.0)
}

/// A global band of `ni × nj` cells, `dlat` tall, its southern row at
/// `south`, stored north to south.
fn global_band(ni: u32, nj: u32, dlat: f64, south: f64) -> GridGeometry {
    let dlon = 360.0 / f64::from(ni);
    GridGeometry::LatLon(LatLonParams {
        ni,
        nj,
        lat_first: south + dlat * f64::from(nj - 1),
        lon_first: dlon / 2.0,
        lat_last: south,
        lon_last: 360.0 - dlon / 2.0,
    })
}

/// A global band on a GRIB Mercator projection (template 3.10) of `ni × nj`
/// rows from `south` to `north`, stored north to south, whose rows are even
/// in Mercator `y`, not in latitude.
fn mercator_band(ni: u32, nj: u32, south: f64, north: f64) -> GridGeometry {
    let dlon = 360.0 / f64::from(ni);
    GridGeometry::Mercator(MercatorParams {
        ni,
        nj,
        lat_first: north,
        lon_first: dlon / 2.0,
        lat_last: south,
        lon_last: 360.0 - dlon / 2.0,
    })
}

/// The Mercator ordinate of a latitude, and its inverse, worked here so the
/// scan does not read the engine's own back.
fn mercator_y(lat: f64) -> f64 {
    (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
        .tan()
        .ln()
}

fn mercator_lat(y: f64) -> f64 {
    (2.0 * y.exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees()
}

/// The latitudes row `j` of a [`mercator_band`] is drawn over: half a step
/// of `y` each side of its center, clipped to the grid, since nothing is
/// drawn past its edge rows.
fn mercator_cell(nj: u32, south: f64, north: f64) -> impl Fn(u32) -> (f64, f64) {
    let (y_n, y_s) = (mercator_y(north), mercator_y(south));
    let dy = (y_n - y_s) / f64::from(nj - 1);
    move |j| {
        let y = y_n - dy * f64::from(j);
        (
            mercator_lat(y - dy / 2.0).max(south),
            mercator_lat(y + dy / 2.0).min(north),
        )
    }
}

/// A band of the `nj` Gaussian latitudes of an N`n` grid from row `first`,
/// `ni` columns round the globe, stored north to south, and the latitudes
/// each row is drawn over: to halfway to its neighbors, and an edge row no
/// further than its own latitude.
fn gaussian_band(ni: u32, n: u32, first: usize, nj: u32) -> (GridGeometry, Vec<(f64, f64)>) {
    let lats = gaussian_latitudes(n);
    let rows = &lats[first..first + nj as usize];
    let dlon = 360.0 / f64::from(ni);
    let geometry = GridGeometry::Gaussian(GaussianParams {
        ni,
        nj,
        lat_first: rows[0],
        lon_first: dlon / 2.0,
        lat_last: rows[rows.len() - 1],
        lon_last: 360.0 - dlon / 2.0,
        n_parallels: n,
    });
    let cells = (0..rows.len())
        .map(|j| {
            let north = if j == 0 {
                rows[0]
            } else {
                (rows[j - 1] + rows[j]) / 2.0
            };
            let south = if j + 1 == rows.len() {
                rows[j]
            } else {
                (rows[j] + rows[j + 1]) / 2.0
            };
            (south, north)
        })
        .collect();
    (geometry, cells)
}

/// Width : height of `[lat_min, lat_max, lon_min, lon_max]` in degrees.
fn degree_aspect([lat_min, lat_max, lon_min, lon_max]: [f64; 4]) -> f64 {
    (lon_max - lon_min) / (lat_max - lat_min)
}

/// The drawn raster's width : height over its window's, in degrees.
fn shape_ratio(map: &Projected) -> f64 {
    let window = map.bounds.expect("a lat/lon box");
    (f64::from(map.width) / f64::from(map.height)) / degree_aspect(window)
}

/// The acceptance criterion: with no Bounds, each non-square-cell fixture's
/// raster is within 1% of its window's shape in degrees. On master O32 was
/// 1.098 of it, the N8 band 0.388, `i_negative_latlon` 0.094 and the three
/// second-order fixtures 2.368.
#[test]
fn a_grid_of_non_square_cells_takes_its_windows_shape_in_degrees() {
    for (label, field) in fixtures() {
        let map = draw(&field, None);
        let ratio = shape_ratio(&map);
        assert!(
            (ratio - 1.0).abs() < 0.01,
            "{label}: {} × {} over {:?} is {ratio:.4} of its shape",
            map.width,
            map.height,
            map.bounds,
        );
    }
}

/// MERRA-2's shape is within 1% of its window, at the 324,720 pixels its
/// floored 720 × 451 copy had: that count over a 2:1 window is 806 × 403, so
/// it keeps a pixel for each of its 576 columns and 361 rows. On master it
/// was 720 × 451, 0.798 of its shape.
#[test]
fn merra2_takes_its_windows_shape_in_degrees() {
    let map = draw_synthetic(&merra2(), None);
    let ratio = shape_ratio(&map);
    assert!((ratio - 1.0).abs() < 0.01, "{ratio}");
    assert_eq!((map.width, map.height), (806, 403));
}

/// The zoom invariant: a Bounds box over the grid's own window draws the
/// raster it has without one, pixel for pixel, so the panel's first zoom
/// tick, which sets one, does not move the map.
#[test]
fn a_bounds_box_over_its_own_window_draws_its_auto_raster() {
    let mut cases: Vec<(String, Projected, Projected)> = fixtures()
        .into_iter()
        .map(|(label, field)| {
            let auto = draw(&field, None);
            let own = draw(&field, auto.bounds);
            (label, auto, own)
        })
        .collect();
    let auto = draw_synthetic(&merra2(), None);
    let own = draw_synthetic(&merra2(), auto.bounds);
    cases.push(("MERRA-2".into(), auto, own));
    for (label, auto, own) in cases {
        assert_eq!(
            (own.width, own.height, own.bounds),
            (auto.width, auto.height, auto.bounds),
            "{label}"
        );
        assert_eq!(own.mask, auto.mask, "{label}");
        let same = own
            .values
            .iter()
            .zip(&auto.values)
            .zip(&own.mask)
            .all(|((a, b), m)| *m == 0 || a.to_bits() == b.to_bits());
        assert!(same, "{label}: the values differ");
    }
}

/// A grid of square cells does not move: it is still its `ni × nj` copy,
/// raised to the 720 floor where it is coarser (#515).
#[test]
fn a_grid_of_square_cells_keeps_its_copy() {
    for (name, want) in SQUARE_FIXTURES {
        let map = draw(&grib2(name), None);
        assert_eq!((map.width, map.height), *want, "{name}");
    }
}

/// A grid of square cells whose corner is rounded, as GRIB1 rounds corners
/// to the millidegree, keeps its copy: 11 × 11 points of 0.1° with the last
/// longitude 0.0005° east, cells 0.05% wide of square. At 0.002° east, 0.2%,
/// the cells are not square and the grid is drawn in its window's shape.
#[test]
fn a_rounded_corner_does_not_move_a_square_grid() {
    let grid = |east: f64| {
        GridGeometry::LatLon(LatLonParams {
            ni: 11,
            nj: 11,
            lat_first: 11.0,
            lon_first: 0.0,
            lat_last: 10.0,
            lon_last: 1.0 + east,
        })
    };
    let map = draw_synthetic(&grid(0.0005), None);
    assert_eq!((map.width, map.height), (720, 720));
    let map = draw_synthetic(&grid(0.002), None);
    assert_eq!((map.width, map.height), (721, 720));
}

/// `Session::warp` with no window keeps the field's own `ni × nj`; over its
/// own window named as a window it takes that window's shape, with no
/// floor, at about one value a cell (#2688): the 20 × 10 second-order
/// fixture's 200 cells over its 38° by 45° window are 13 × 15.
#[test]
fn a_warp_over_its_own_window_takes_its_shape() {
    let name = "spd1_mvm1_seed_missing.grib2";
    let session = open(&format!("{GRIB2}/{name}"));
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let options = WarpOptions::new(Resampling::Nearest);
    let none = session.warp(&field, &options).expect("warps");
    assert_eq!((none.width, none.height), (20, 10));
    let mut options = WarpOptions::new(Resampling::Nearest);
    options.bounds = Some(none.bounds);
    let own = session.warp(&field, &options).expect("warps");
    assert_eq!((own.width, own.height), (13, 15));
}

/// A strip keeps every line of its data (#2706): a lat/lon grid keeps a
/// raster row for each of its rows in view, and one with fewer columns in
/// view than the 720 display floor a raster column for each, and the other
/// edge follows from the window's shape. One pixel a cell in the window's
/// shape drew the global 720 × 2 strip of 0.5° by 0.25° cells, 1440 pixels
/// over a 360° by 0.25° window, at 1440 × 1, and one of its rows was on no
/// pixel. It is 2880 × 2. The 1440 × 3 strip of 0.25° by 0.125° cells was
/// 2494 × 2, and is 4320 × 3. A grid with fewer columns in view keeps a
/// raster column for each the same way: 2 × 700 cells of 0.05° by 0.25°,
/// 1440 pixels over a 0.05° by 174.75° window, was 1 × 1440 and lost a
/// column; it is 2 × 6990. Every cell of each is on some pixel.
#[test]
fn a_strip_keeps_every_row_and_column() {
    let strip = |ni: u32, nj: u32, dlat: f64| {
        let dlon = 360.0 / f64::from(ni);
        GridGeometry::LatLon(LatLonParams {
            ni,
            nj,
            lat_first: dlat * f64::from(nj - 1),
            lon_first: dlon / 2.0,
            lat_last: 0.0,
            lon_last: 360.0 - dlon / 2.0,
        })
    };
    let column = GridGeometry::LatLon(LatLonParams {
        ni: 2,
        nj: 700,
        lat_first: 87.375,
        lon_first: 0.0,
        lat_last: -87.375,
        lon_last: 0.05,
    });
    for (grid, want) in [
        (strip(720, 2, 0.25), (2880, 2)),
        (strip(1440, 3, 0.125), (4320, 3)),
        (column, (2, 6990)),
    ] {
        let (ni, nj) = grid.dims().expect("a shape");
        let map = draw_synthetic(&grid, None);
        assert_eq!((map.width, map.height), want, "{ni} × {nj}");
        let mut seen = vec![false; (ni * nj) as usize];
        for (v, m) in map.values.iter().zip(&map.mask) {
            if *m == 1 {
                seen[*v as usize] = true;
            }
        }
        assert!(
            seen.iter().all(|s| *s),
            "{ni} × {nj}: a cell is on no pixel"
        );
        // The zoom invariant holds for the raised raster too.
        let own = draw_synthetic(&grid, map.bounds);
        assert_eq!((own.width, own.height), want, "{ni} × {nj} under Bounds");
    }
}

/// Under Bounds a strip keeps the rows in view, not all of its rows: 720 × 20
/// cells of 0.5° by 0.25° over 0 to 4.75°N, with Bounds from 0 to 0.5°N
/// round the globe, span two of its row steps and so touch 3 rows, the
/// one at 0.25°N wholly inside and half of each beside it. One pixel a
/// cell draws that 1045 × 1; it keeps the 3 rows the box touches, at the
/// window's 720:1, 2160 × 3, and not the 14400 × 20 its whole 20 rows
/// would ask for.
#[test]
fn a_strip_under_bounds_keeps_the_rows_in_view() {
    let grid = GridGeometry::LatLon(LatLonParams {
        ni: 720,
        nj: 20,
        lat_first: 4.75,
        lon_first: 0.25,
        lat_last: 0.0,
        lon_last: 359.75,
    });
    let map = draw_synthetic(&grid, Some([0.0, 0.5, 0.0, 360.0]));
    assert_eq!((map.width, map.height), (2160, 3));
}

/// Where the rows a strip wants do not fit the 720 × 720 bound, it keeps as
/// many as fit rather than none, so a band with more rows never shows fewer
/// (#2706). Bands of 7200 columns of 0.05° by 0.025° cells: 7200 × 30 keeps
/// all 30 rows. 7200 × 35 wants 35 rows over a 423.5:1 window, 14,824 ×
/// 35 pixels, past the bound; the most that fits is 34 rows, where giving
/// up drew one pixel a cell's 24. Every band from 30 to 100 rows shows at
/// least as many rows as the one before it.
#[test]
fn a_band_past_the_bound_keeps_as_many_rows_as_fit() {
    let mut last = 0;
    for nj in [30, 32, 34, 35, 36, 40, 50, 70, 100] {
        let map = draw_synthetic(&global_strip(7200, nj, 0.025), None);
        let (_, rows) = cells_shown(&map, 7200);
        assert!(
            rows >= last,
            "7200 × {nj}: {} × {} shows {rows} rows, fewer than the {last} of a band with fewer",
            map.width,
            map.height
        );
        if nj == 30 {
            assert_eq!(rows, 30, "7200 × 30 keeps every row");
        }
        if nj == 35 {
            assert_eq!(
                (map.height, rows),
                (34, 34),
                "7200 × 35 keeps as many as fit"
            );
        }
        last = rows;
    }
}

/// A Bounds box taller than the strip keeps each of the strip's rows on a
/// pixel (#2706): its rows are counted at their density over the whole
/// window, not capped at the rows it has. The global 720 × 2 strip of 0.5°
/// by 0.25° cells, from 0 to 0.25°N, under Bounds from 0.25°S to 0.5°N
/// has both its edges inside the box. Each edge row is drawn over the half
/// of its cell inside the strip, 0.125°, so the 0.75° box takes 6 of those
/// steps, 7 pixel rows from edge to edge, 3360 × 7, where counting only its
/// 2 rows drew 1440 × 3, one pixel row on the strip.
#[test]
fn a_bounds_box_taller_than_a_strip_keeps_its_rows() {
    let map = draw_synthetic(&global_strip(720, 2, 0.25), Some([-0.25, 0.5, 0.0, 360.0]));
    assert_eq!((map.width, map.height), (3360, 7));
    assert_eq!(cells_shown(&map, 720), (1440, 2));
}

/// Web Mercator keeps every row of a strip too (#2706). It drew one at the
/// columns the window covers, which drops a row even where the cells are
/// square: the global 720 × 2 strip of 0.5° by 0.25° cells was 720 × 1,
/// and the 1440 × 2 strip of 0.25° cells 1440 × 1. Each now keeps both
/// rows, and every cell is on a pixel, with or without Bounds over its own
/// window.
#[test]
fn a_strip_keeps_every_row_on_web_mercator() {
    for (ni, dlat) in [(720, 0.25), (1440, 0.25)] {
        let grid = global_strip(ni, 2, dlat);
        let map = draw_synthetic_on(&grid, Projection::WebMercator, None);
        assert_eq!(map.height, 2, "{ni} × 2 is {} × {}", map.width, map.height);
        assert_eq!(cells_shown(&map, ni), (2 * ni as usize, 2), "{ni} × 2");
        let own = draw_synthetic_on(&grid, Projection::WebMercator, map.bounds);
        assert_eq!(
            (own.width, own.height),
            (map.width, map.height),
            "{ni} × 2 under Bounds"
        );
    }
}

/// A grid [`every_row_wholly_inside_a_bounds_box_is_drawn`] scans: its
/// target, rows, southern row, the latitudes its short boxes start from,
/// and the signs its tall boxes reach toward from the equator.
type ScanGrid = (Projection, u32, f64, &'static [f64], &'static [f64]);

/// Every row wholly inside a Bounds box over a strip is on a pixel (#2706).
/// The map's first and last pixel rows sit on the box's edges, so `h` rows
/// sample it at `h - 1` steps; counted to the nearest line, a box from 0 to
/// 0.5°N over the 0.25° rows below drew 2 pixel rows, at its two edges,
/// and missed the row at 0.25°N, the one cell wholly inside it. Boxes from
/// 2 to 6 rows tall at every 0.05° offset.
///
/// Web Mercator spaces its pixel rows evenly in `y`, where the grid's rows
/// are closest at the equator. Over a 720 × 321 grid of 0.5° by 0.25° cells
/// from 80°N to the equator, counting rows at their mean step in `y` drew a
/// box from 0 to 0.75°N at 1440 × 3 and missed a row. Boxes 2 to 6 rows
/// tall near the equator and near 75°N, and tall boxes from the equator,
/// where the rows' step in `y` doubles across the box and only the step
/// nearest the equator keeps every row, over the same grid north of the
/// equator, south of it, and across it.
///
/// A grid's north and south rows are drawn over only the half of their
/// cell inside the grid, so a box reaching past that edge must sample the
/// half step: over the 720 × 2 strip at 0 and 0.25°N, the box from 0.2°S
/// to 0.55°N showed only one row on Equirectangular, and 0.25°S to 0.5°N
/// only one on Web Mercator. Boxes past each edge of every grid here, by
/// 0.05° to 0.3°, reaching 0.1° to 0.8° into it.
///
/// Then the same over grids on a GRIB Mercator projection, and a Gaussian
/// band, read at their own row latitudes ([`scan_mercator_and_gaussian_grids`]).
#[test]
fn every_row_wholly_inside_a_bounds_box_is_drawn() {
    use Projection::{Equirectangular, WebMercator};
    let ni = 720;
    let dlat = 0.25;
    // (target, rows, southern row, short boxes at these latitudes, tall
    // boxes from the equator north, south, or both)
    let grids: [ScanGrid; 6] = [
        (Equirectangular, 2, 0.0, &[], &[]),
        (Equirectangular, 20, 0.0, &[0.0], &[]),
        (WebMercator, 2, 0.0, &[], &[]),
        (WebMercator, 321, 0.0, &[0.0, 74.0], &[1.0]),
        (WebMercator, 321, -80.0, &[-1.5, -75.5], &[-1.0]),
        (WebMercator, 321, -40.0, &[-0.75], &[1.0, -1.0]),
    ];
    for (projection, nj, south, short_at, tall_toward) in grids {
        let north = south + dlat * f64::from(nj - 1);
        let grid = global_band(ni, nj, dlat, south);
        let mut boxes = Vec::new();
        for base in short_at {
            for start in 0..=20 {
                for tall in 10..=30 {
                    let lat_min = base + f64::from(start) * 0.05;
                    boxes.push((lat_min, lat_min + f64::from(tall) * 0.05));
                }
            }
        }
        // Tall boxes from the equator, or across it to 10° the other way
        // where the grid spans it, reaching 5° to 40° toward `sign`.
        let across = if south < 0.0 && north > 0.0 {
            10.0
        } else {
            0.0
        };
        for sign in tall_toward {
            for reach in (5..=40).step_by(5) {
                let (a, b) = (sign * f64::from(reach), -sign * across);
                boxes.push((a.min(b).max(south), a.max(b).min(north)));
            }
        }
        for past in 1..=6 {
            for into in 2..=16 {
                let (past, into) = (f64::from(past) * 0.05, f64::from(into) * 0.05);
                boxes.push((south - past, south + into));
                boxes.push((north - into, north + past));
            }
        }
        for (lat_min, lat_max) in boxes {
            let bounds = Some([lat_min, lat_max, 0.0, 360.0]);
            let map = draw_synthetic_on(&grid, projection, bounds);
            assert_rows_in_box_shown(&map, (ni, nj, dlat, south), lat_min, lat_max, projection);
        }
    }
    let largest = scan_mercator_and_gaussian_grids();
    println!("largest Mercator or Gaussian raster scanned: {largest} pixels");
}

/// Every row of a [`global_band`] of `ni × nj` rows `dlat` tall from
/// `south` wholly inside `lat_min..lat_max` is on a pixel of `map`.
fn assert_rows_in_box_shown(
    map: &Projected,
    (ni, nj, dlat, south): (u32, u32, f64, f64),
    lat_min: f64,
    lat_max: f64,
    projection: Projection,
) {
    // Row `j` is centered at `south + dlat × (nj - 1 - j)` and `dlat` tall,
    // clipped to the grid, since nothing is drawn past its edge rows.
    let north = south + dlat * f64::from(nj - 1);
    let cell = |j: u32| {
        let center = south + dlat * f64::from(nj - 1 - j);
        (
            (center - dlat / 2.0).max(south),
            (center + dlat / 2.0).min(north),
        )
    };
    let label = format!("{projection:?} {nj} rows from {south}");
    assert_cells_in_box_shown(map, (ni, nj), &cell, (lat_min, lat_max), &label);
}

/// Every row `j` of an `ni × nj` grid whose latitudes `cell(j)` are wholly
/// inside `lat_min..lat_max` is on a pixel of `map`. Returns the pixels.
fn assert_cells_in_box_shown(
    map: &Projected,
    (ni, nj): (u32, u32),
    cell: &dyn Fn(u32) -> (f64, f64),
    (lat_min, lat_max): (f64, f64),
    label: &str,
) -> u64 {
    let mut shown = std::collections::BTreeSet::new();
    for (v, m) in map.values.iter().zip(&map.mask) {
        if *m == 1 {
            shown.insert(*v as u32 / ni);
        }
    }
    for j in 0..nj {
        let (south, north) = cell(j);
        if south >= lat_min - 1e-9 && north <= lat_max + 1e-9 {
            assert!(
                shown.contains(&j),
                "{label}: box [{lat_min:.2}, {lat_max:.2}] at {} × {} misses row {j}",
                map.width,
                map.height
            );
        }
    }
    u64::from(map.width) * u64::from(map.height)
}

/// [`every_row_wholly_inside_a_bounds_box_is_drawn`] over grids on a GRIB
/// Mercator projection, on both box targets (#2778). Their rows are even
/// in Mercator `y`, not in latitude, so on Equirectangular they close up
/// toward the pole, and a poleward edge row is drawn over less than half
/// its step of latitude. Left out of the rule, a 3-row strip from 0 to
/// 0.5°N drew 1247 × 2 under Auto and lost its middle row. Strips of 3 and
/// 2 rows from the equator and from
/// 60°N under Auto, coarse grids of 2 rows from 60 to 80°N and 9 rows from
/// 40 to 80°N, whose steps of latitude shrink by a third across the grid,
/// and a 720 × 321 grid from the equator to 70°N: boxes
/// past each edge, 2 to 6 rows tall, and on the large grid tall boxes from
/// the equator and from 50°N. That grid's own window is past the size
/// limit: its rows close to 0.11° at 70°N, so the whole 70° at 5.1:1 would
/// take 660 pixel rows, where 720 × 720 holds 317. Also a band of 40
/// Gaussian rows of N80 from 83.5°N, whose rows are not even, read at
/// their own latitudes. Returns the most pixels a raster in it had.
fn scan_mercator_and_gaussian_grids() -> u64 {
    use Projection::{Equirectangular, WebMercator};
    let ni = 720;
    // (rows, south, north)
    let grids: [(u32, f64, f64); 7] = [
        (3, 0.0, 0.5),
        (3, 60.0, 60.5),
        (2, 0.0, 0.25),
        (2, 60.0, 60.5),
        (2, 60.0, 80.0),
        (9, 40.0, 80.0),
        (321, 0.0, 70.0),
    ];
    let mut largest = 0;
    for projection in [Equirectangular, WebMercator] {
        for (nj, south, north) in grids {
            let grid = mercator_band(ni, nj, south, north);
            let cell = mercator_cell(nj, south, north);
            let label = format!("{projection:?} Mercator {nj} rows {south}..{north}");
            let step = (north - south) / f64::from(nj - 1);
            let mut boxes = scan_boxes(south, north, step);
            if nj == 9 {
                for base in [40.0, 60.0, 74.0] {
                    boxes.extend(short_boxes(base, 2.0));
                }
            }
            if nj > 9 {
                for base in [0.0, 68.0] {
                    boxes.extend(short_boxes(base, step));
                }
                // Tall boxes, as tall as the size limit lets every row
                // fit: rows 0.31° apart at the equator are 0.11° at 70°N.
                for (from, reach) in [(0.0, 20), (50.0, 12)] {
                    for reach in (2..=reach).step_by(2) {
                        boxes.push((from, from + f64::from(reach)));
                    }
                }
            }
            for (lat_min, lat_max) in boxes.into_iter().map(on_earth) {
                let bounds = Some([lat_min, lat_max, 0.0, 360.0]);
                let map = draw_synthetic_on(&grid, projection, bounds);
                let px =
                    assert_cells_in_box_shown(&map, (ni, nj), &cell, (lat_min, lat_max), &label);
                largest = largest.max(px);
            }
            if nj <= 3 {
                let auto = draw_synthetic_on(&grid, projection, None);
                assert_cells_in_box_shown(&auto, (ni, nj), &cell, (south, north), &label);
            }
        }
        let (grid, cells) = gaussian_band(ni, 80, 5, 40);
        let (north, south) = (cells[0].1, cells[39].0);
        let cell = |j: u32| cells[j as usize];
        let label = format!("{projection:?} Gaussian N80 rows 5..45");
        let mut boxes = scan_boxes(south, north, 90.0 / 80.0);
        for reach in (4..=40).step_by(4) {
            boxes.push((north - f64::from(reach), north));
        }
        for (lat_min, lat_max) in boxes.into_iter().map(on_earth) {
            let bounds = Some([lat_min, lat_max, 0.0, 360.0]);
            let map = draw_synthetic_on(&grid, projection, bounds);
            let px = assert_cells_in_box_shown(&map, (ni, 40), &cell, (lat_min, lat_max), &label);
            largest = largest.max(px);
        }
    }
    largest
}

/// A scanned box with an edge that would pass a pole stopped at it, since a
/// box past one is refused (#2810). The grids near 80°N reach past 90.
fn on_earth((lat_min, lat_max): (f64, f64)) -> (f64, f64) {
    (lat_min.max(-90.0), lat_max.min(90.0))
}

/// Boxes past each edge of a grid from `south` to `north` whose rows are
/// about `step` apart, by a fifth of a step to 1.2 steps, reaching 0.4 to
/// 3.2 steps into it, as the lat/lon scan's do for 0.25° rows.
fn scan_boxes(south: f64, north: f64, step: f64) -> Vec<(f64, f64)> {
    let mut boxes = Vec::new();
    for past in 1..=6 {
        for into in 2..=16 {
            let (past, into) = (f64::from(past) * step / 5.0, f64::from(into) * step / 5.0);
            boxes.push((south - past, (south + into).min(north + past)));
            boxes.push(((north - into).max(south - past), north + past));
        }
    }
    boxes
}

/// Boxes 2 to 6 steps tall from `base`, at every fifth of a step for four
/// steps.
fn short_boxes(base: f64, step: f64) -> Vec<(f64, f64)> {
    let mut boxes = Vec::new();
    for start in 0..=20 {
        for tall in 10..=30 {
            let lat_min = base + f64::from(start) * step / 5.0;
            boxes.push((lat_min, lat_min + f64::from(tall) * step / 5.0));
        }
    }
    boxes
}

/// Rows shown never drop as a grid on a GRIB Mercator projection gains rows,
/// on either box target (#2778): bands of 720 columns from the equator to
/// 35°N, of 700 to 740 rows, under a box reaching 2° past both edges.
#[test]
fn rows_shown_never_drop_as_a_mercator_grid_gains_rows() {
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        let mut last = 0;
        for nj in 700..=740 {
            let grid = mercator_band(720, nj, 0.0, 35.0);
            let map = draw_synthetic_on(&grid, projection, Some([-2.0, 37.0, 0.0, 360.0]));
            let (_, rows) = cells_shown(&map, 720);
            assert!(
                rows >= last,
                "{projection:?} Mercator 720 × {nj}: {} × {} shows {rows} rows, fewer than the {last} of a band with fewer",
                map.width,
                map.height
            );
            last = rows;
        }
    }
}

/// Rows shown never drop as a grid gains rows, on either box target (#2706).
/// Bands of 720 columns of 0.5° by 0.05° rows from the equator north, under
/// a box reaching 5° past both edges: a rule for strips under 720 rows in
/// view alone showed 206 rows on Web Mercator at 719 rows, 1933 × 268, and
/// 77 at 720, 720 × 100, where it stopped applying.
#[test]
fn rows_shown_never_drop_as_a_grid_gains_rows() {
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        let mut last = 0;
        for nj in 700..=740 {
            let grid = global_band(720, nj, 0.05, 0.0);
            let north = 0.05 * f64::from(nj - 1);
            let bounds = Some([-5.0, north + 5.0, 0.0, 360.0]);
            let map = draw_synthetic_on(&grid, projection, bounds);
            let (_, rows) = cells_shown(&map, 720);
            assert!(
                rows >= last,
                "{projection:?} 720 × {nj}: {} × {} shows {rows} rows, fewer than the {last} of a band with fewer",
                map.width,
                map.height
            );
            last = rows;
        }
    }
}

/// A Bounds box thinner than a grid row, over a full turn of longitude, is
/// not raised for the one row in view (#2792). The strip rule asked for two
/// pixel rows where the box sees one row, and the window's shape made them
/// 71,900 pixels wide on Equirectangular and 72,000 on Web Mercator for a
/// global 0.25° grid under 0.005°S to 0.005°N, past the 32,767 a browser
/// canvas takes; 0.1°S to 0.1°N drew 3595 × 2. Each now keeps the 1440
/// columns it had and shows its row. A box that sees one row of a strip
/// from inside that row to past the strip's edge is held to two pixel
/// rows, so its bottom one is on the row: over the 720 × 2 strip at 0 and
/// 0.25°N, a box from 0.2 to 0.3°N drawn one pixel row tall would put it
/// on the box's north edge, past the strip.
#[test]
fn a_box_thinner_than_a_row_is_not_raised() {
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        let strip = global_strip(720, 2, 0.25);
        let map = draw_synthetic_on(&strip, projection, Some([0.2, 0.3, 0.0, 360.0]));
        let (_, rows) = cells_shown(&map, 720);
        assert_eq!(
            (map.height, rows),
            (2, 1),
            "{projection:?} strip under 0.2..0.3: {} × {}",
            map.width,
            map.height
        );
    }
    let grid = GridGeometry::LatLon(LatLonParams {
        ni: 1440,
        nj: 721,
        lat_first: 90.0,
        lon_first: 0.0,
        lat_last: -90.0,
        lon_last: 359.75,
    });
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        for half in [0.005, 0.1] {
            let map = draw_synthetic_on(&grid, projection, Some([-half, half, 180.0, 540.0]));
            let (_, rows) = cells_shown(&map, 1440);
            assert!(
                map.width <= 1440 && rows == 1,
                "{projection:?} ±{half}°: {} × {} shows {rows} rows",
                map.width,
                map.height
            );
        }
    }
}

/// A grid far finer than the box's pixels is not raised where no more of it
/// would show (#2792): 3 × 2 points over 0.001° under a box 0.6° tall round
/// the world was drawn 15,727 × 32 with none of its cells on a pixel, where
/// 720 × 1 draws the same.
#[test]
fn a_grid_finer_than_a_pixel_is_not_raised() {
    let grid = GridGeometry::LatLon(LatLonParams {
        ni: 3,
        nj: 2,
        lat_first: 0.001,
        lon_first: 0.0,
        lat_last: 0.0,
        lon_last: 0.002,
    });
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        let map = draw_synthetic_on(&grid, projection, Some([-0.3, 0.3, -180.0, 180.0]));
        assert!(
            map.width <= 1440 && map.height <= 2,
            "{projection:?}: {} × {}",
            map.width,
            map.height
        );
    }
}

/// No raster a map target derives has an edge past 32,767 pixels, what a
/// Chromium canvas takes on a side (#2792): over boxes 0.0001° to 0.05°
/// tall round the world at offsets across a row, over a global 0.25° grid,
/// the 720 × 2 strip and a 3-row Mercator strip, on both targets; and over
/// committed fixtures that passed it by other paths. A list of cells,
/// `icon_ch2_constants.grib2`, under a box 0.0001° tall round the world was
/// 283,876 × 1, and under a box 60° tall and 0.001° wide the height a grid
/// keeps for its rows in view (#2703) drew `netcdf4_unsigned.nc` and
/// `netcdf_unsigned_classic.nc` 1 × 120,000, `goes16_abi_cmip.nc`
/// 1 × 74,339 and `wrf_polar.nc` 1 × 39,295.
#[test]
fn no_derived_edge_passes_the_limit() {
    let limit = 32_767;
    let global = GridGeometry::LatLon(LatLonParams {
        ni: 1440,
        nj: 721,
        lat_first: 90.0,
        lon_first: 0.0,
        lat_last: -90.0,
        lon_last: 359.75,
    });
    let grids = [
        global,
        global_strip(720, 2, 0.25),
        mercator_band(720, 3, 0.0, 0.5),
    ];
    let mut longest = 0;
    let both = [Projection::Equirectangular, Projection::WebMercator];
    for projection in both {
        for grid in &grids {
            for tall in [0.0001, 0.001, 0.005, 0.01, 0.02, 0.05] {
                for at in 0..10 {
                    let lat_min = -0.06 + f64::from(at) * 0.03;
                    let bounds = Some([lat_min, lat_min + tall, 180.0, 540.0]);
                    let map = draw_synthetic_on(grid, projection, bounds);
                    longest = longest.max(map.width.max(map.height));
                    assert!(
                        map.width <= limit && map.height <= limit,
                        "{projection:?} box {lat_min}..{}: {} × {}",
                        lat_min + tall,
                        map.width,
                        map.height
                    );
                }
            }
        }
    }
    let icon = open("tests/fixtures/icon_ch2_constants.grib2")
        .decode(0, &DecodeOptions::default())
        .expect("the ICON constants decode");
    let mut fields = vec![("icon_ch2_constants.grib2".to_string(), icon)];
    #[cfg(feature = "netcdf")]
    for (name, variable) in [
        ("netcdf4_unsigned.nc", "g"),
        ("netcdf_unsigned_classic.nc", "t"),
        ("goes16_abi_cmip.nc", "CMI"),
        ("wrf_polar.nc", "XLAT"),
    ] {
        fields.push((format!("{name}#{variable}"), netcdf(name, variable)));
    }
    for (label, field) in &fields {
        for projection in both {
            for bounds in [[45.09995, 45.10005, 0.0, 360.0], [0.0, 60.0, 10.0, 10.001]] {
                let opts = options_on(projection, Some(bounds));
                // Every field here draws under every box; a refusal would
                // hide an edge from the check, so it fails the test.
                let map = project(&field.source(), &cells(field), &opts)
                    .unwrap_or_else(|e| panic!("{label} {projection:?} under {bounds:?}: {e}"));
                longest = longest.max(map.width.max(map.height));
                assert!(
                    map.width <= limit && map.height <= limit,
                    "{label} {projection:?} under {bounds:?}: {} × {}",
                    map.width,
                    map.height
                );
            }
        }
    }
    println!("longest derived edge over the thin boxes: {longest}");
}

/// `Session::warp` with no size is held to the same 32,767 on a side
/// (#2828): the browser host draws its values to a canvas. Over the fixtures
/// and thin boxes of [`no_derived_edge_passes_the_limit`], the list of cells
/// `icon_ch2_constants.grib2` warped 283,876 × 1 under the box 0.0001° tall
/// round the world and 2 × 130,509 under the box 0.001° wide, and the
/// 0.0005° grid of `netcdf4_unsigned.nc` and `netcdf_unsigned_classic.nc`
/// 1 × 120,000 under that one, the rows the grid has in those 60°. Each is
/// now scaled into the limit, keeping its shape: that grid is 1 × 32,767, one
/// column at the long edge's limit.
#[test]
fn no_default_warp_edge_passes_the_limit() {
    let limit = 32_767;
    let icon = open("tests/fixtures/icon_ch2_constants.grib2")
        .decode(0, &DecodeOptions::default())
        .expect("the ICON constants decode");
    let mut fields = vec![("icon_ch2_constants.grib2".to_string(), icon)];
    #[cfg(feature = "netcdf")]
    for (name, variable) in [
        ("netcdf4_unsigned.nc", "g"),
        ("netcdf_unsigned_classic.nc", "t"),
        ("goes16_abi_cmip.nc", "CMI"),
        ("wrf_polar.nc", "XLAT"),
    ] {
        fields.push((format!("{name}#{variable}"), netcdf(name, variable)));
    }
    // `warp` reads nothing off the session it is called on.
    let session = open("tests/fixtures/icon_ch2_constants.grib2");
    let mut held = Vec::new();
    for (label, field) in &fields {
        for bounds in [
            [45.09995, 45.10005, 0.0, 360.0],
            [0.0, 60.0, 10.0, 10.001],
            [-0.00005, 0.00005, 180.0, 540.0],
        ] {
            let mut options = WarpOptions::new(Resampling::Nearest);
            options.bounds = Some(bounds);
            // As above: every field warps under every box.
            let warped = session
                .warp(field, &options)
                .unwrap_or_else(|e| panic!("{label} under {bounds:?}: {e}"));
            assert_eq!(
                warped.values.len(),
                warped.width as usize * warped.height as usize,
                "{label}: the buffer is the raster it says it is"
            );
            assert!(
                warped.width <= limit && warped.height <= limit,
                "{label} under {bounds:?}: {} × {}",
                warped.width,
                warped.height
            );
            held.push((label.clone(), bounds, (warped.width, warped.height)));
        }
    }
    let size = |label: &str, bounds: [f64; 4]| {
        held.iter()
            .find(|(l, b, _)| l == label && *b == bounds)
            .map(|(_, _, dims)| *dims)
            .unwrap_or_else(|| panic!("{label} warps under {bounds:?}"))
    };
    // The list's 283,876 × 1 is scaled by `32_767 / 283_876`, which floors
    // to 32,766, as the map's is, and its one row keeps one; its
    // 2 × 130,509 keeps one column.
    assert_eq!(
        size("icon_ch2_constants.grib2", [45.09995, 45.10005, 0.0, 360.0]),
        (32_766, 1)
    );
    assert_eq!(
        size("icon_ch2_constants.grib2", [0.0, 60.0, 10.0, 10.001]),
        (1, 32_767)
    );
    #[cfg(feature = "netcdf")]
    for label in ["netcdf4_unsigned.nc#g", "netcdf_unsigned_classic.nc#t"] {
        assert_eq!(
            size(label, [0.0, 60.0, 10.0, 10.001]),
            (1, 32_767),
            "{label}"
        );
    }
}

/// A raise that lands the pixel rows on more of a grid's rows is made even
/// where it cannot reach all of them (#2792): a gate on the share of the
/// window the grid takes left these blank where #2706 drew a row. A 2-row
/// strip of 0.05° rows under a box 10° tall round the world (4320 × 120
/// shows one row), and a 20 × 20 domain of 0.01° cells under the whole
/// world. A Mercator-projection grid of 12 rows from 79 to 80°N under a box
/// over its top rows keeps every row wholly inside it.
#[test]
fn a_raise_that_shows_more_rows_is_made() {
    let strip = GridGeometry::LatLon(LatLonParams {
        ni: 1440,
        nj: 2,
        lat_first: 0.05,
        lon_first: 0.125,
        lat_last: 0.0,
        lon_last: 359.875,
    });
    let domain = GridGeometry::LatLon(LatLonParams {
        ni: 20,
        nj: 20,
        lat_first: 40.19,
        lon_first: -100.0,
        lat_last: 40.0,
        lon_last: -99.81,
    });
    for (label, grid, ni, bounds) in [
        ("strip", &strip, 1440, [-5.0, 5.0, 0.0, 360.0]),
        ("domain", &domain, 20, [-90.0, 90.0, -180.0, 180.0]),
    ] {
        let map = draw_synthetic(grid, Some(bounds));
        let (_, rows) = cells_shown(&map, ni);
        assert!(
            rows >= 1,
            "{label}: {} × {} shows no row",
            map.width,
            map.height
        );
    }
    let mercator = mercator_band(720, 12, 79.0, 80.0);
    let cell = mercator_cell(12, 79.0, 80.0);
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        let (lat_min, lat_max) = (79.95005, 80.00217);
        let map = draw_synthetic_on(&mercator, projection, Some([lat_min, lat_max, 0.0, 360.0]));
        let label = format!("{projection:?} Mercator 12 rows 79..80");
        assert_cells_in_box_shown(&map, (720, 12), &cell, (lat_min, lat_max), &label);
    }
}

/// A box edge an ulp past a grid's edge row counts that row's half cell
/// (#2792 review): the window's edge pixel is then off the grid. A
/// Mercator-projection grid of 9 rows from 75 to 85°N under a box from
/// 84.60776°N to an ulp past 85°N showed only row 1.
#[test]
fn a_box_an_ulp_past_the_edge_keeps_the_edge_row() {
    let grid = mercator_band(720, 9, 75.0, 85.0);
    let cell = mercator_cell(9, 75.0, 85.0);
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        let (lat_min, lat_max) = (84.60776, 85.000_000_000_000_01);
        let map = draw_synthetic_on(&grid, projection, Some([lat_min, lat_max, 0.0, 360.0]));
        let label = format!("{projection:?} Mercator 9 rows 75..85");
        assert_cells_in_box_shown(&map, (720, 9), &cell, (lat_min, lat_max), &label);
    }
}

/// A reduced grid keeps the raster #2706 gave it under a thin box (#2792
/// review). The nearest warp samples it at the point nearest each pixel,
/// which can lie in the next row, so its grid's own rows do not say which
/// rows a raster shows: the octahedral O32 under 45.05 to 45.15°N round the
/// world is 7200 × 2 and puts 172 of its cells on pixels, where reading its
/// rows drew 720 × 1 and 144.
#[test]
fn a_reduced_grid_under_a_thin_box_keeps_its_cells() {
    let field = grib2("octahedral_gaussian_o32.grib2");
    let source = field.source();
    let index: Vec<Option<f64>> = (0..field.mask.len()).map(|k| Some(k as f64)).collect();
    let opts = options(Some([45.05, 45.15, 0.0, 360.0]));
    let map = project(&source, &index, &opts).expect("O32 draws");
    let shown: std::collections::BTreeSet<u64> = map
        .values
        .iter()
        .zip(&map.mask)
        .filter(|(_, m)| **m == 1)
        .map(|(v, _)| *v as u64)
        .collect();
    assert!(
        shown.len() >= 172,
        "O32 at {} × {} shows {} cells",
        map.width,
        map.height,
        shown.len()
    );
}

/// A raise up to the 32,767 pixels a canvas takes on a side is still made
/// (#2792 review): a lower limit, 16,384, blanked rows that fit. The 720 × 2
/// strip of 0.25° rows under 0.24 to 0.26°N round the world is 36,000 wide
/// at two pixel rows, and is drawn 32,767 × 2, a hair narrower than its
/// shape, so that its north row is on the bottom one: one pixel row, on the
/// box's north edge, is off the grid and shows nothing. The
/// HEALPix N2 grid under 0.01°S to 0.01°N is 31,500 × 2 and puts 28 of its
/// cells on pixels, where held to 16,384 it put 14.
#[test]
fn a_raise_up_to_the_canvas_limit_is_made() {
    let strip = global_strip(720, 2, 0.25);
    for projection in [Projection::Equirectangular, Projection::WebMercator] {
        let map = draw_synthetic_on(&strip, projection, Some([0.24, 0.26, 0.0, 360.0]));
        let (_, rows) = cells_shown(&map, 720);
        assert!(
            rows >= 1,
            "{projection:?} strip: {} × {} shows no row",
            map.width,
            map.height
        );
    }
    let field = grib2("healpix_n2_nested.grib2");
    let index: Vec<Option<f64>> = (0..field.mask.len()).map(|k| Some(k as f64)).collect();
    let opts = options(Some([-0.01, 0.01, 0.0, 360.0]));
    let map = project(&field.source(), &index, &opts).expect("HEALPix draws");
    let shown: std::collections::BTreeSet<u64> = map
        .values
        .iter()
        .zip(&map.mask)
        .filter(|(_, m)| **m == 1)
        .map(|(v, _)| *v as u64)
        .collect();
    assert!(
        shown.len() >= 28 && map.width <= 32_767,
        "HEALPix N2 at {} × {} shows {} cells",
        map.width,
        map.height,
        shown.len()
    );
}

/// The boxes the review of #2797 and a later search found, each of which a
/// near miss of the rule drops a row under, on Mercator-projection strips
/// (clipped cells, [`mercator_cell`]). An edge row's half cell read at the
/// latitude midpoint, not where the grid's inverse turns: 2 rows from 79 to
/// 80°N under 77.51012 to 80.00005°N, and under 79.0025°N to 2e-14 past
/// 80°N. The pairs narrowed to both rows in view: 2 rows under 79 to
/// 79.53704°N. The pair across the north edge dropped: 3 rows under 79 to
/// 79.26536°N. A half step counted only a nanodegree or more past the
/// grid's edge: 2 rows from 0 to 0.5°N under 0.0125°N to 4e-16 past 0.5°N,
/// and under 4e-16 south of the equator to 0.2625°N.
#[test]
fn the_review_boxes_keep_every_row() {
    let cases: [(u32, f64, f64, f64, f64); 7] = [
        (2, 79.0, 80.0, 77.51012, 80.00005),
        (2, 79.0, 80.0, 79.0025, 80.000_000_000_000_03),
        (2, 79.0, 80.0, 79.0, 79.53704),
        (3, 79.0, 80.0, 79.0, 79.53704),
        (3, 79.0, 80.0, 79.0, 79.26536),
        (2, 0.0, 0.5, 0.0125, 0.500_000_000_000_000_4),
        (2, 0.0, 0.5, -0.000_000_000_000_000_4, 0.2625),
    ];
    for (nj, south, north, lat_min, lat_max) in cases {
        let grid = mercator_band(720, nj, south, north);
        let cell = mercator_cell(nj, south, north);
        for projection in [Projection::Equirectangular, Projection::WebMercator] {
            let map = draw_synthetic_on(&grid, projection, Some([lat_min, lat_max, 0.0, 360.0]));
            let label = format!("{projection:?} Mercator {nj} rows {south}..{north}");
            assert_cells_in_box_shown(&map, (720, nj), &cell, (lat_min, lat_max), &label);
        }
    }
}

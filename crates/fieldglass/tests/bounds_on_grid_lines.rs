//! A Bounds box whose edges sit on a grid's row and column lines draws every
//! row and column on them (#2805, #2814).
//!
//! #2805: the lat/lon, Gaussian and Mercator locators test a grid's outer
//! points exactly, and the box targets put their edge pixels on the box's
//! edges (#2793). A box typed at the grid's edges as the panel shows them, to
//! three decimals, can sit a hair outside the grid, and its edge pixel row or
//! column then drew blank. A box edge outside the grid by less than half the
//! panel's last decimal, and less than half a step of the grid, is now read
//! as the grid's edge.
//!
//! #2814: the raster asked for the grid's columns at its density across the
//! box, `round(share)`, where a box whose edges are on two columns holds
//! `share + 1` of them, so one column was on no pixel.

#![cfg(all(feature = "render", feature = "grib2"))]

use std::collections::BTreeSet;

use fieldglass::render::{Projected, RenderOptions, project};
use fieldglass::{
    DecodeOptions, GridGeometry, Projection, Resampling, Scan, Session, Source, WarpOptions,
};
use fieldglass_core::{GaussianParams, LatLonParams, MercatorParams, gaussian_latitudes};

const BOX_TARGETS: [Projection; 2] = [Projection::Equirectangular, Projection::WebMercator];

/// Draw `geometry` over `bounds` (`[lat_min, lat_max, lon_min, lon_max]`),
/// each cell holding its index.
fn draw(geometry: &GridGeometry, projection: Projection, bounds: [f64; 4]) -> Projected {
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
    project(&source, &cells, &options(projection, bounds)).expect("projects")
}

fn options(
    projection: Projection,
    [lat_min, lat_max, lon_min, lon_max]: [f64; 4],
) -> RenderOptions {
    let mut o = RenderOptions::new(projection, Resampling::Nearest);
    o.bounds_lat_min = Some(lat_min);
    o.bounds_lat_max = Some(lat_max);
    o.bounds_lon_min = Some(lon_min);
    o.bounds_lon_max = Some(lon_max);
    o
}

/// The grid's own window as `[lat_min, lat_max, lon_min, lon_max]`.
fn own(geometry: &GridGeometry) -> [f64; 4] {
    geometry.render_window().expect("a window").to_array()
}

/// The distinct columns and rows of an `ni`-column grid drawn by [`draw`]
/// that are on some pixel.
fn lines_shown(map: &Projected, ni: u32) -> (BTreeSet<u32>, BTreeSet<u32>) {
    let mut columns = BTreeSet::new();
    let mut rows = BTreeSet::new();
    for (v, m) in map.values.iter().zip(&map.mask) {
        if *m == 1 {
            let k = *v as u32;
            columns.insert(k % ni);
            rows.insert(k / ni);
        }
    }
    (columns, rows)
}

/// The pixel rows and columns of `map` on its edges with no value.
fn blank_edges(map: &Projected) -> Vec<String> {
    let (w, h) = (map.width as usize, map.height as usize);
    let present = |x: usize, y: usize| map.mask[y * w + x] == 1;
    let mut out = Vec::new();
    for y in [0, h - 1] {
        if !(0..w).any(|x| present(x, y)) {
            out.push(format!("pixel row {y}"));
        }
    }
    for x in [0, w - 1] {
        if !(0..h).any(|y| present(x, y)) {
            out.push(format!("pixel column {x}"));
        }
    }
    out
}

/// A regional lat/lon grid of `ni × nj` points `d` apart, its southern row
/// at `south` and western column at `west`, stored north to south.
fn lat_lon(ni: u32, nj: u32, d: f64, south: f64, west: f64) -> GridGeometry {
    GridGeometry::LatLon(LatLonParams {
        ni,
        nj,
        lat_first: south + d * f64::from(nj - 1),
        lon_first: west,
        lat_last: south,
        lon_last: west + d * f64::from(ni - 1),
    })
}

/// Round to the panel's three decimals.
fn typed(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// The regional grids of `box_edge_pixels.rs`'s sweep, a Gaussian band and
/// Mercator grids moved in steps, each with a label.
fn edge_sweep_grids() -> Vec<(String, GridGeometry)> {
    let mut grids = Vec::new();
    for d in [1.0, 0.7] {
        // Every third offset of that sweep, to keep this one cheap.
        for k in (-117..=117).step_by(3) {
            let v = f64::from(k) * 0.7;
            let south = v.clamp(-80.0, 80.0 - 39.0 * d);
            grids.push((
                format!("{d}° rows from {south}°"),
                lat_lon(4, 40, d, south, 10.0),
            ));
            grids.push((
                format!("{d}° columns west {}°", 2.0 * v),
                lat_lon(20, 2, d, -10.0, 2.0 * v),
            ));
        }
    }
    let lats = gaussian_latitudes(48);
    for first in [3usize, 10, 20, 40, 60] {
        let rows = &lats[first..first + 20];
        grids.push((
            format!("N48 band from row {first}"),
            GridGeometry::Gaussian(GaussianParams {
                ni: 30,
                nj: 20,
                lat_first: rows[0],
                lon_first: 11.25,
                lat_last: rows[19],
                lon_last: 11.25 + 29.0 * 1.875,
                n_parallels: 48,
            }),
        ));
    }
    for k in 0..=40 {
        let south = -60.0 + f64::from(k) * 2.9;
        let west = -170.0 + f64::from(k) * 8.3;
        grids.push((
            format!("Mercator from {south}°, {west}°"),
            GridGeometry::Mercator(MercatorParams {
                ni: 40,
                nj: 10,
                lat_first: south + 9.0 * 1.3,
                lon_first: west,
                lat_last: south,
                lon_last: west + 39.0 * 1.3,
            }),
        ));
    }
    grids
}

/// #2805's acceptance: a box at a grid's edges as the panel shows them, to
/// three decimals, or moved out by as much as that rounding can, draws
/// every edge row and column, on both targets. On master the rounded sweep
/// left an edge blank in most cases.
#[test]
fn a_box_typed_at_a_grids_edges_draws_its_edge_rows() {
    let mut blank = Vec::new();
    let mut cases = 0;
    for projection in BOX_TARGETS {
        for (label, grid) in edge_sweep_grids() {
            let [s, n, w, e] = own(&grid);
            let out = 4.99e-4;
            let turn = 360.0;
            for (how, bounds) in [
                ("exact", [s, n, w, e]),
                ("typed", [typed(s), typed(n), typed(w), typed(e)]),
                ("out by the rounding", [s - out, n + out, w - out, e + out]),
                (
                    "out by the rounding a turn east",
                    [s - out, n + out, w - out + turn, e + out + turn],
                ),
            ] {
                cases += 1;
                let map = draw(&grid, projection, bounds);
                for edge in blank_edges(&map) {
                    blank.push(format!(
                        "{projection:?} {label} {how} {bounds:?} at {} × {}: {edge}",
                        map.width, map.height
                    ));
                }
            }
        }
    }
    assert!(
        blank.is_empty(),
        "{} blank edges in {cases} cases:\n{}",
        blank.len(),
        blank.join("\n")
    );
}

/// #2814's two cases: 11 columns in the box, and all 11 drawn on both
/// targets. The committed CCSDS grid under `[-89.9, 89.9, 360, 362.5]` was
/// 10 × 721 and showed 10 of them; the synthetic 100 × 100 grid of 0.1°
/// under `[0, 90, 4, 5]` was 10 × 909 and showed 10.
#[test]
fn a_box_with_its_edges_on_columns_draws_them_all() {
    let bytes = std::fs::read("../fieldglass-grib2/tests/fixtures/ccsds_flags13_12bit.grib2")
        .expect("the fixture is committed");
    let session = Session::open(bytes).expect("opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let source = field.source();
    let ccsds = source.geometry.expect("placed").clone();
    let synthetic = lat_lon(100, 100, 0.1, 40.0, 0.0);
    for (label, grid, bounds) in [
        (
            "ccsds_flags13_12bit.grib2",
            ccsds,
            [-89.9, 89.9, 360.0, 362.5],
        ),
        ("100 × 100 of 0.1°", synthetic, [0.0, 90.0, 4.0, 5.0]),
    ] {
        let (ni, _) = grid.dims().expect("a shape");
        for projection in BOX_TARGETS {
            let map = draw(&grid, projection, bounds);
            let (columns, _) = lines_shown(&map, ni);
            assert_eq!(
                columns.len(),
                11,
                "{label} under {bounds:?} on {projection:?} at {} × {}: {columns:?}",
                map.width,
                map.height
            );
        }
    }
}

/// A grid's lines by index with the latitude or longitude it is at.
type Lines = Vec<(u32, f64)>;

/// A grid's rows and columns as `project` places them, south to north and
/// west to east: `(j, latitude)` and `(i, longitude)`.
fn lines_of(grid: &GridGeometry) -> (Lines, Lines) {
    let (ni, nj) = grid.dims().expect("a shape");
    let place = grid.forward_at();
    let mut rows: Vec<(u32, f64)> = (0..nj)
        .map(|j| (j, place(0, j).expect("placed").0))
        .collect();
    rows.sort_by(|a, b| a.1.total_cmp(&b.1));
    let columns = (0..ni)
        .map(|i| (i, place(i, 0).expect("placed").1))
        .collect();
    (rows, columns)
}

/// Grids for the interior sweep: a regional 1° grid, a global 0.25° grid,
/// global regular N48 and N640 Gaussian grids, and two Mercator bands. On
/// the coarse ones the display floor leaves a pixel for every column; the
/// fine ones are tall enough in rows that it does not. The fine Mercator
/// band's cells are square on the map, 0.25° across, to 80°; it is drawn on
/// Web Mercator only, since on Equirectangular a tall box's rows near 80°,
/// 0.043° apart, are more than the pixel bound holds (past it a raster keeps
/// as many as fit, #2706).
fn interior_sweep_grids() -> Vec<(&'static str, GridGeometry)> {
    let lats = gaussian_latitudes(48);
    let fine = gaussian_latitudes(640);
    vec![
        (
            "N640 Gaussian",
            GridGeometry::Gaussian(GaussianParams {
                ni: 2560,
                nj: 1280,
                lat_first: fine[0],
                lon_first: 0.0,
                lat_last: fine[1279],
                lon_last: 360.0 - 360.0 / 2560.0,
                n_parallels: 640,
            }),
        ),
        (
            "fine Mercator",
            GridGeometry::Mercator(MercatorParams {
                ni: 1200,
                nj: 1117,
                lat_first: 80.0,
                lon_first: -100.0,
                lat_last: -80.0,
                lon_last: -100.0 + 1199.0 * 0.25,
            }),
        ),
        ("regional 1°", lat_lon(60, 40, 1.0, 10.0, -20.0)),
        (
            "global 0.25°",
            GridGeometry::LatLon(LatLonParams {
                ni: 1440,
                nj: 721,
                lat_first: 90.0,
                lon_first: 0.0,
                lat_last: -90.0,
                lon_last: 359.75,
            }),
        ),
        (
            "N48 Gaussian",
            GridGeometry::Gaussian(GaussianParams {
                ni: 192,
                nj: 96,
                lat_first: lats[0],
                lon_first: 0.0,
                lat_last: lats[95],
                lon_last: 358.125,
                n_parallels: 48,
            }),
        ),
        (
            "Mercator",
            GridGeometry::Mercator(MercatorParams {
                ni: 120,
                nj: 60,
                lat_first: 70.0,
                lon_first: -60.0,
                lat_last: -70.0,
                lon_last: -60.0 + 119.0 * 0.5,
            }),
        ),
    ]
}

/// A box whose four edges are on interior rows and columns shows every row
/// and column on its edges and between them, on both targets: boxes from
/// one column to sixty and from one row to most of the grid, so the thin
/// and tall ones that the column count left a column short are in it (#2814).
#[test]
fn a_box_with_its_edges_on_interior_lines_draws_every_line_in_it() {
    let mut misses = Vec::new();
    let mut cases = 0;
    for (label, grid) in interior_sweep_grids() {
        let (ni, _) = grid.dims().expect("a shape");
        let (rows, columns) = lines_of(&grid);
        let limit = |projection| match projection {
            Projection::WebMercator => 80.0,
            _ => 90.0,
        };
        for projection in BOX_TARGETS {
            if label == "fine Mercator" && projection == Projection::Equirectangular {
                continue;
            }
            let rows: Vec<(u32, f64)> = rows
                .iter()
                .copied()
                .filter(|(_, lat)| lat.abs() < limit(projection))
                .collect();
            let (r0, c0) = (rows.len() / 5, columns.len() / 7);
            for across in [1usize, 2, 3, 4, 7, 10, 19, 40, 59] {
                for down in [1usize, 2, 5, 13, rows.len() / 2, rows.len() - r0 - 2] {
                    let (Some(&(_, south)), Some(&(_, north))) =
                        (rows.get(r0), rows.get(r0 + down))
                    else {
                        continue;
                    };
                    let (Some(&(_, west)), Some(&(_, east))) =
                        (columns.get(c0), columns.get(c0 + across))
                    else {
                        continue;
                    };
                    cases += 1;
                    let bounds = [south, north, west, east];
                    let map = draw(&grid, projection, bounds);
                    let (shown_columns, shown_rows) = lines_shown(&map, ni);
                    let want_rows: BTreeSet<u32> =
                        rows[r0..=r0 + down].iter().map(|(j, _)| *j).collect();
                    let want_columns: BTreeSet<u32> =
                        columns[c0..=c0 + across].iter().map(|(i, _)| *i).collect();
                    let lost_rows: Vec<_> = want_rows.difference(&shown_rows).collect();
                    let lost_columns: Vec<_> = want_columns.difference(&shown_columns).collect();
                    if !lost_rows.is_empty() || !lost_columns.is_empty() {
                        misses.push(format!(
                            "{label} {projection:?} {bounds:?} at {} × {}: rows {lost_rows:?}, \
                             columns {lost_columns:?}",
                            map.width, map.height
                        ));
                    }
                }
            }
        }
    }
    assert!(
        misses.is_empty(),
        "{} of {cases} boxes lose a line:\n{}",
        misses.len(),
        misses.join("\n")
    );
}

/// Only an edge a hair past the grid is moved, onto the grid's edge, and
/// the window reported is the one drawn: a box inside the grid, or past it
/// by more than the slack or by more than half a step of a grid finer than
/// it, keeps the window it asked for.
#[test]
fn only_an_edge_a_hair_past_the_grid_is_moved() {
    let grid = lat_lon(20, 20, 1.0, 50.0, 0.0);
    let [s, n, w, e] = own(&grid);
    let reported = |grid: &GridGeometry, bounds: [f64; 4]| {
        draw(grid, Projection::Equirectangular, bounds)
            .bounds
            .expect("a box")
    };
    // A hair past: onto the grid's edges exactly.
    let past = 4.9e-4;
    assert_eq!(
        reported(&grid, [s - past, n + past, w - past, e + past]),
        [s, n, w, e]
    );
    // Inside, and past by more than the slack: as asked.
    for bounds in [
        [s + past, n - past, w + past, e - past],
        [s - 0.01, n + 0.01, w - 0.01, e + 0.01],
        [s - 5.1e-4, n + 5.1e-4, w - 5.1e-4, e + 5.1e-4],
    ] {
        assert_eq!(reported(&grid, bounds), bounds);
    }
    // A grid 0.0006° a step keeps a box 0.0004° past it: that is more than
    // half its step, past the edge row's own cell.
    let fine = lat_lon(20, 20, 0.0006, 50.0, 0.0);
    let [s, n, w, e] = own(&fine);
    let bounds = [s - 4e-4, n + 4e-4, w - 4e-4, e + 4e-4];
    assert_eq!(reported(&fine, bounds), bounds);
    // A grid that closes on itself has no edge column to move onto.
    let global = GridGeometry::LatLon(LatLonParams {
        ni: 1440,
        nj: 721,
        lat_first: 90.0,
        lon_first: 0.0,
        lat_last: -90.0,
        lon_last: 359.75,
    });
    let bounds = [-10.0, 10.0, -4e-4, 20.0004];
    assert_eq!(reported(&global, bounds), bounds);
}

/// A grid inside a wider box keeps its edge columns: past the grid's edge
/// the edge column is drawn over half its cell only, so a box that leaves
/// the grid inside it needs its pixel columns half a step apart there, as a
/// grid's edge rows do (#2778). A grid of 51 columns 0.01° apart and 11 rows
/// 1° apart, under boxes 1° wide moved across it in small steps.
#[test]
fn a_grid_inside_a_wider_box_keeps_its_edge_columns() {
    let grid = GridGeometry::LatLon(LatLonParams {
        ni: 51,
        nj: 11,
        lat_first: 10.0,
        lon_first: 10.0,
        lat_last: 0.0,
        lon_last: 10.5,
    });
    let mut misses = Vec::new();
    for projection in BOX_TARGETS {
        for k in 0..40 {
            let west = 9.5 + f64::from(k) * 0.0123;
            let bounds = [0.0, 10.0, west, west + 1.0];
            let map = draw(&grid, projection, bounds);
            let (columns, _) = lines_shown(&map, 51);
            if columns.len() != 51 {
                let lost: Vec<u32> = (0..51).filter(|i| !columns.contains(i)).collect();
                misses.push(format!(
                    "{projection:?} {bounds:?} at {} × {}: lost {lost:?}",
                    map.width, map.height
                ));
            }
        }
    }
    assert!(misses.is_empty(), "{}", misses.join("\n"));
}

/// A raster that already shows every column in its box keeps the size it
/// had: the count of columns a box holds is a raise only where it puts one
/// on a pixel (#2814). Each box is at an arbitrary place over the grid of
/// [`a_grid_inside_a_wider_box_keeps_its_edge_columns`], and each size is
/// the one master drew.
///
/// - A box narrower than a column, one center in it, already on a pixel.
///   Raised whatever it showed, it was 2 × 3618 on Web Mercator.
/// - A box narrower than a column with no center in it, whose two edge
///   pixels are in two columns' cells. Counting a column whose center is
///   outside the box as one in view raised it to 2 × 1200.
/// - Boxes whose columns the grid's density already puts on pixels. Compared
///   with the raster before that raise, not after it, they were 4 × 2144 and
///   121 × 1833.
#[test]
fn a_raster_that_shows_every_column_keeps_its_size() {
    let grid = GridGeometry::LatLon(LatLonParams {
        ni: 51,
        nj: 11,
        lat_first: 10.0,
        lon_first: 10.0,
        lat_last: 0.0,
        lon_last: 10.5,
    });
    for (projection, bounds, dims) in [
        (
            Projection::WebMercator,
            [
                0.535_490_098_435_534_6,
                9.535_490_098_435_535,
                10.177_906_375_202_67,
                10.182_906_375_202_672,
            ],
            (1, 720),
        ),
        (
            Projection::Equirectangular,
            [
                6.185_397_354_271_874,
                15.185_397_354_271_874,
                10.439_503_629_639_1,
                10.440_503_629_639_1,
            ],
            (1, 1350),
        ),
        (
            Projection::Equirectangular,
            [
                1.490_663_094_313_068,
                4.490_663_094_313_068,
                10.390_052_841_194_894,
                10.395_052_841_194_895,
            ],
            (1, 720),
        ),
        (
            Projection::WebMercator,
            [
                6.920_175_463_423_821,
                19.920_175_463_423_82,
                10.109_822_216_507_906,
                10.134_822_216_507_906,
            ],
            (3, 1608),
        ),
        (
            Projection::WebMercator,
            [
                3.126_630_218_398_749_3,
                12.126_630_218_398_748,
                10.105_016_117_087_445,
                10.705_016_117_087_444,
            ],
            (61, 924),
        ),
    ] {
        let map = draw(&grid, projection, bounds);
        assert_eq!(
            (map.width, map.height),
            dims,
            "{projection:?} under {bounds:?}"
        );
    }
}

/// Draw `geometry` over `bounds`, or the error `project` gives.
fn try_draw(
    geometry: &GridGeometry,
    projection: Projection,
    bounds: [f64; 4],
) -> Result<Projected, String> {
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
    project(&source, &cells, &options(projection, bounds)).map_err(|e| e.to_string())
}

/// A box a few ulps wide on an edge carried a turn is not moved into a box
/// of no width, and every window a render reports draws again as itself.
#[test]
fn a_moved_edge_stays_past_the_opposite_one() {
    // The review's case: the east edge's turned copy is an ulp or so off the
    // column, so the nearest value the inverse places is at or past the west
    // edge a box this narrow asks for.
    let last = 63.699_999_999_999_996 + 14.0;
    let grid = GridGeometry::LatLon(LatLonParams {
        ni: 21,
        nj: 5,
        lat_first: 10.0,
        lon_first: 63.699_999_999_999_996,
        lat_last: 6.0,
        lon_last: last,
    });
    let e = last + 360.0;
    for projection in BOX_TARGETS {
        let map = try_draw(&grid, projection, [6.0, 10.0, e.next_down(), e + 3e-4])
            .unwrap_or_else(|error| panic!("{projection:?}: {error}"));
        let [_, _, west, east] = map.bounds.expect("reports its window");
        assert!(east > west, "{projection:?} reports {:?}", map.bounds);
    }

    // A sweep of such boxes, both edges, a turn either way.
    let mut seed: u64 = 12_345;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut cases = 0;
    let mut bad = Vec::new();
    for _ in 0..400 {
        let d = [0.1, 0.25, 0.3, 0.125, 0.0625, 0.7][(next() * 6.0) as usize];
        let west = ((next() * 300.0 - 150.0) / d).round() * d + (next() * 0.001);
        let east = west + d * 20.0;
        let grid = GridGeometry::LatLon(LatLonParams {
            ni: 21,
            nj: 5,
            lat_first: 10.0,
            lon_first: west,
            lat_last: 6.0,
            lon_last: east,
        });
        for turn in [360.0, 720.0, -360.0] {
            let (e, w) = (east + turn, west + turn);
            let (mut x, mut y) = (e, w);
            for _ in 0..4 {
                x = x.next_down();
                y = y.next_up();
                for bounds in [[6.0, 10.0, x, e + 3e-4], [6.0, 10.0, w - 3e-4, y]] {
                    for projection in BOX_TARGETS {
                        cases += 1;
                        let echo = try_draw(&grid, projection, bounds).and_then(|map| {
                            let reported = map.bounds.expect("reports its window");
                            let again = try_draw(&grid, projection, reported)?;
                            Ok((map, reported, again))
                        });
                        match echo {
                            Ok((map, reported, again))
                                if reported[3] > reported[2]
                                    && again.bounds == map.bounds
                                    && again.values == map.values
                                    && again.mask == map.mask => {}
                            Ok((_, reported, again)) => bad.push(format!(
                                "{projection:?} {bounds:?} reports {reported:?}, \
                                 drawn again {:?}",
                                again.bounds
                            )),
                            Err(error) => bad.push(format!("{projection:?} {bounds:?}: {error}")),
                        }
                    }
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {cases} boxes:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

/// A box with its edges on columns draws every column at any count, past
/// the 720 the density raise stops at (#2814).
#[test]
fn a_box_with_many_columns_draws_them_all() {
    // 0.1° from 100°W to 100°E, a box 4°N to 6°N from 50°W.
    let regional = lat_lon(2001, 41, 0.1, 2.0, -100.0);
    let (ni, _) = regional.dims().expect("a shape");
    let mut lost = Vec::new();
    for (projection, counts) in [
        (Projection::WebMercator, 720..=800),
        (Projection::Equirectangular, 720..=720),
    ] {
        for k in counts {
            let (west, east) = (-50.0, -50.0 + 0.1 * f64::from(k));
            let bounds = [4.0, 6.0, west, typed(east * 10.0) / 10.0];
            let map = draw(&regional, projection, bounds);
            let (columns, _) = lines_shown(&map, ni);
            if columns.len() != k as usize + 1 {
                lost.push(format!(
                    "{projection:?} k = {k} at {} × {}: {} of {}",
                    map.width,
                    map.height,
                    columns.len(),
                    k + 1
                ));
            }
        }
    }
    // A global 0.25° grid under its own columns, 0° to 359.75°.
    let global = GridGeometry::LatLon(LatLonParams {
        ni: 1440,
        nj: 721,
        lat_first: 90.0,
        lon_first: 0.0,
        lat_last: -90.0,
        lon_last: 359.75,
    });
    for projection in BOX_TARGETS {
        let map = draw(&global, projection, [-90.0, 90.0, 0.0, 359.75]);
        let (columns, _) = lines_shown(&map, 1440);
        if columns.len() != 1440 {
            lost.push(format!(
                "global on {projection:?} at {} × {}: {} of 1440",
                map.width,
                map.height,
                columns.len()
            ));
        }
    }
    assert!(lost.is_empty(), "{}", lost.join("\n"));
}

/// The raise is only as wide as it takes to show every column in view: a
/// box 0.3° wide over a 2.5° grid holds two columns, so two pixel columns
/// show both, where the count for the worst phase asked for three and the
/// raster came out 3 × 1802.
#[test]
fn the_column_raise_is_as_narrow_as_shows_every_column() {
    let bytes = std::fs::read("../fieldglass-grib2/tests/fixtures/ccsds_flags13_12bit.grib2")
        .expect("the fixture is committed");
    let session = Session::open(bytes).expect("opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let grid = field.source().geometry.expect("placed").clone();
    let (ni, _) = grid.dims().expect("a shape");
    let map = draw(
        &grid,
        Projection::Equirectangular,
        [-90.0, 90.0, 360.0, 360.3],
    );
    let (columns, _) = lines_shown(&map, ni);
    assert_eq!(columns.len(), 2, "{columns:?}");
    assert_eq!((map.width, map.height), (2, 1202));
}

/// `Session::warp` reads a box a hair past the grid the way the render does
/// (#2805): each fixture under its own window moved out 0.000499° is warped
/// as under its own window, reports that window, and warps again as itself.
#[test]
fn a_warp_typed_a_hair_past_the_grid_is_drawn_on_its_edges() {
    for name in [
        "ccsds_regular_latlon.grib2",
        "j_consecutive_latlon.grib2",
        "multi_field_bitmap_254.grib2",
    ] {
        let bytes = std::fs::read(format!("../fieldglass-grib2/tests/fixtures/{name}"))
            .expect("the fixture is committed");
        let session = Session::open(bytes).expect("opens");
        let field = session
            .decode(0, &DecodeOptions::default())
            .expect("decodes");
        let [s, n, w, e] = own(field.source().geometry.expect("placed"));
        let d = 0.000_499;
        let warp = |bounds: [f64; 4]| {
            let mut o = WarpOptions::new(Resampling::Nearest);
            o.bounds = Some(bounds);
            session
                .warp(&field, &o)
                .unwrap_or_else(|error| panic!("{name} {bounds:?}: {error}"))
        };
        let exact = warp([s, n, w, e]);
        let past = warp([(s - d).max(-90.0), (n + d).min(90.0), w - d, e + d]);
        let again = warp(past.bounds);
        let blank = |m: &fieldglass::Warped| {
            let (wd, ht) = (m.width as usize, m.height as usize);
            let on = |x: usize, y: usize| m.mask[y * wd + x] == 1;
            [
                (0..wd).any(|x| on(x, 0)),
                (0..wd).any(|x| on(x, ht - 1)),
                (0..ht).any(|y| on(0, y)),
                (0..ht).any(|y| on(wd - 1, y)),
            ]
        };
        assert_eq!(
            blank(&past),
            [true; 4],
            "{name}: edges with a value, past {:?} against own {:?}",
            past.bounds,
            exact.bounds
        );
        assert_eq!(past.bounds, exact.bounds, "{name}: the window warped");
        assert_eq!(
            (past.width, past.height, &past.mask),
            (exact.width, exact.height, &exact.mask),
            "{name}"
        );
        assert_eq!(
            again.bounds, past.bounds,
            "{name}: the echo warps as itself"
        );
        assert_eq!(again.mask, past.mask, "{name}");
    }
}

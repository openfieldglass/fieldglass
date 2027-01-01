//! The lat/lon-box targets draw a grid's edge rows and columns at its own
//! window (#2793).
//!
//! Equirectangular and Web Mercator put their first and last pixel rows and
//! columns on the window's edges, and under Auto that window is the grid's
//! outer points, which the lat/lon, Gaussian and Mercator locators test
//! exactly. Web Mercator reached its edge rows through `y` and back, and both
//! targets reached the last row and column as `first + (n - 1) · step`, which
//! land a hair outside the grid often enough: the edge pixel row or column
//! drew blank, and a strip drawn one pixel row to each of its rows lost a
//! whole row, or both.

#![cfg(all(feature = "render", feature = "grib2"))]

use std::collections::BTreeSet;

use fieldglass::render::{Projected, RenderOptions, project};
use fieldglass::{DecodeOptions, GridGeometry, Projection, Resampling, Scan, Session, Source};
use fieldglass_core::{LatLonParams, MercatorParams};

const BOX_TARGETS: [Projection; 2] = [Projection::Equirectangular, Projection::WebMercator];

/// Draw `geometry` under Auto, each cell holding its index.
fn draw(geometry: &GridGeometry, projection: Projection) -> Projected {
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
    project(
        &source,
        &cells,
        &RenderOptions::new(projection, Resampling::Nearest),
    )
    .expect("projects")
}

/// The rows of an `ni`-column grid drawn by [`draw`] that are on some pixel.
fn rows_shown(map: &Projected, ni: u32) -> BTreeSet<u32> {
    map.values
        .iter()
        .zip(&map.mask)
        .filter(|(_, m)| **m == 1)
        .map(|(v, _)| *v as u32 / ni)
        .collect()
}

/// The pixel rows and columns of `map` with no value: where the edge loss
/// shows, as a whole row or column of the raster.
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

/// A lat/lon grid of `ni × nj` points `d` apart, its southern row at `south`
/// and western column at `west`, stored north to south. Global in longitude
/// when `west` is `None`, with its columns centered in their cells.
fn lat_lon(ni: u32, nj: u32, d: f64, south: f64, west: Option<f64>) -> GridGeometry {
    let (lon_first, lon_last) = match west {
        Some(west) => (west, west + d * f64::from(ni - 1)),
        None => {
            let dlon = 360.0 / f64::from(ni);
            (dlon / 2.0, 360.0 - dlon / 2.0)
        }
    };
    GridGeometry::LatLon(LatLonParams {
        ni,
        nj,
        lat_first: south + d * f64::from(nj - 1),
        lon_first,
        lat_last: south,
        lon_last,
    })
}

/// The acceptance case: a 1440 × 2 strip of 0.25° cells, its southern row at
/// every whole degree from the equator to 80°N, draws both rows, and every
/// cell, on Web Mercator. On master it drew neither row at 12 of these
/// latitudes (5, 6, 7, 14, 16, 23, 25, 32, 41, 50, 59 and 60°N) and one of
/// the two at 29 more. Equirectangular, which drew them all, is held to the
/// same.
#[test]
fn a_strip_draws_both_rows_at_every_latitude() {
    for projection in BOX_TARGETS {
        for south in 0..=80 {
            let grid = lat_lon(1440, 2, 0.25, f64::from(south), None);
            let map = draw(&grid, projection);
            let cells: BTreeSet<u64> = map
                .values
                .iter()
                .zip(&map.mask)
                .filter(|(_, m)| **m == 1)
                .map(|(v, _)| *v as u64)
                .collect();
            assert_eq!(
                cells.len(),
                2 * 1440,
                "{projection:?} strip from {south}°N at {} × {}: rows {:?}",
                map.width,
                map.height,
                rows_shown(&map, 1440)
            );
        }
    }
}

/// Taller grids show every row, and no edge pixel row or column is blank, on
/// both targets: a 1440 × 40 and a 1440 × 8 band of 0.25° cells from the
/// equator, which showed 39 and 7 rows on Web Mercator, and a 20 × 20 grid
/// of 1° cells from 50 to 69°N, whose bottom pixel row was blank at 354 × 720.
#[test]
fn a_grid_shows_every_row_and_fills_its_edges() {
    let grids = [
        ("1440 × 40", lat_lon(1440, 40, 0.25, 0.0, None), 40),
        ("1440 × 8", lat_lon(1440, 8, 0.25, 0.0, None), 8),
        ("20 × 20 at 50°N", lat_lon(20, 20, 1.0, 50.0, Some(0.0)), 20),
    ];
    for projection in BOX_TARGETS {
        for (label, grid, nj) in &grids {
            let map = draw(grid, projection);
            let (ni, _) = grid.dims().expect("a shape");
            assert_eq!(
                rows_shown(&map, ni).len(),
                *nj as usize,
                "{projection:?} {label} at {} × {}",
                map.width,
                map.height
            );
            assert_eq!(
                blank_edges(&map),
                Vec::<String>::new(),
                "{projection:?} {label} at {} × {}",
                map.width,
                map.height
            );
        }
    }
}

/// The sweep behind the fix: regional grids whose edges are decimal degrees,
/// with the southern row or the western column moved in small steps. On
/// master, as `first + (n - 1) · step` missed the last edge, Equirectangular
/// left the bottom pixel row blank 17 times (from 12.6°S, say) and the right
/// pixel column 22 times (from 28°W), and Web Mercator left a top or bottom
/// row blank 881 times and the right column 22 times. The rasters are long
/// and thin so the sweep stays cheap.
#[test]
fn every_edge_pixel_is_drawn_at_every_offset() {
    let mut blank = Vec::new();
    for projection in BOX_TARGETS {
        for d in [1.0, 0.7] {
            for k in -117..=117 {
                let v = f64::from(k) * 0.7;
                // The south edge at `v`: 4 columns over 40 rows, so the
                // raster is as tall as a 20 × 20 grid's and narrow.
                let south = v.clamp(-80.0, 80.0 - 39.0 * d);
                let rows = lat_lon(4, 40, d, south, Some(10.0));
                // The west edge at `2v`: 20 columns over 2 rows.
                let columns = lat_lon(20, 2, d, -10.0, Some(2.0 * v));
                for (grid, what) in [
                    (rows, format!("from {south}°")),
                    (columns, format!("west {}°", 2.0 * v)),
                ] {
                    let map = draw(&grid, projection);
                    for edge in blank_edges(&map) {
                        blank.push(format!(
                            "{projection:?} {d}° grid {what} at {} × {}: {edge}",
                            map.width, map.height
                        ));
                    }
                }
            }
        }
    }
    assert!(
        blank.is_empty(),
        "{} blank edges:\n{}",
        blank.len(),
        blank.join("\n")
    );
}

/// The Gaussian and Mercator locators test the grid's outer rows exactly as
/// the lat/lon one does, so they are held to the same: the committed N8 band
/// cut at 45° columns, and Mercator grids moved in small steps.
#[test]
fn gaussian_and_mercator_grids_fill_their_edges() {
    let bytes = std::fs::read("../fieldglass-grib2/tests/fixtures/band_cut_gaussian_n8.grib2")
        .expect("the fixture is committed");
    let session = Session::open(bytes).expect("opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let cells: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    for projection in BOX_TARGETS {
        let map = project(
            &field.source(),
            &cells,
            &RenderOptions::new(projection, Resampling::Nearest),
        )
        .expect("projects");
        assert_eq!(
            blank_edges(&map),
            Vec::<String>::new(),
            "{projection:?} N8 band at {} × {}",
            map.width,
            map.height
        );
        for k in 0..=40 {
            let south = -60.0 + f64::from(k) * 2.9;
            let west = -170.0 + f64::from(k) * 8.3;
            let grid = GridGeometry::Mercator(MercatorParams {
                ni: 40,
                nj: 10,
                lat_first: south + 9.0 * 1.3,
                lon_first: west,
                lat_last: south,
                lon_last: west + 39.0 * 1.3,
            });
            let map = draw(&grid, projection);
            assert_eq!(
                blank_edges(&map),
                Vec::<String>::new(),
                "{projection:?} Mercator grid from {south}°, {west}° at {} × {}",
                map.width,
                map.height
            );
        }
    }
}

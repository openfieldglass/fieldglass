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
use fieldglass_core::LatLonParams;

const GRIB2: &str = "../fieldglass-grib2/tests/fixtures";
#[cfg(feature = "netcdf")]
const NETCDF: &str = "../fieldglass-netcdf/tests/fixtures";

/// Every committed GRIB2 fixture on a lat/lon or Gaussian grid whose cells
/// are not square, with its cell width over height: the octahedral O32 0.90,
/// a band of N8 rows cut at 45° columns 2.06, a 16 × 31 grid of 22° by 2°
/// cells 11, and the three second-order fixtures 0.40.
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
    let mut o = RenderOptions::new(Projection::Equirectangular, Resampling::Nearest);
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
    project(&source, &cells, &options(bounds)).expect("projects")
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

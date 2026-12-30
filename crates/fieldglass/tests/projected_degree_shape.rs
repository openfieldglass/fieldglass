//! A rotated or projected grid drawn on Equirectangular with no size named
//! takes the shape of its window in degrees (#2683).
//!
//! An Equirectangular raster is linear in longitude and latitude, and the
//! panel draws the image at the raster's own aspect, so a map is undistorted
//! only when width : height is the window's longitude span over its latitude
//! span. A lat/lon or Gaussian grid's `ni × nj` is that shape over its own
//! window, which is why it is drawn as a 1:1 copy (#515). A rotated or
//! projected grid's is not: HRRR's 1799 × 1059 is 1.70:1, where its window is
//! 2.32:1, and it was drawn at 0.73 of its true width.
//!
//! The expected shape is worked from the window `render::project` reports, so
//! the check does not read the engine's sizing back. Committed fixtures only,
//! for the reason `decode_and_color.rs` gives: `samples/` is git-ignored and a
//! suite keyed on it would pass vacuously.

#![cfg(feature = "render")]

use fieldglass::render::{Projected, RenderOptions, project};
use fieldglass::{DecodeOptions, Field, Projection, Resampling, Session};

const GRIB2: &str = "../fieldglass-grib2/tests/fixtures";
#[cfg(feature = "netcdf")]
const NETCDF: &str = "../fieldglass-netcdf/tests/fixtures";

/// Every committed GRIB2 fixture on a rotated or projected grid that draws
/// on Equirectangular. `polar_stereographic_surface.grib2` is left out: its
/// window has no extent there, and it is refused before any sizing.
const GRIB2_FIXTURES: &[&str] = &[
    "rotated_latlon_surface.grib2",
    "i_negative_rotated_latlon.grib2",
    "eta_lambert_msg0.grib2",
    "png_eta_lambert.grib2",
    "hrrr_complex_spd_lambert.grib2",
    "rap_jpeg2000_lambert.grib2",
    "alternate_row_lambert.grib2",
    "southern_lambert.grib2",
    "lambert_azimuthal_efas.grib2",
    "transverse_mercator_ukv.grib2",
];

/// The NetCDF fixtures on such a grid, by variable: WRF's Lambert, Mercator
/// and polar stereographic domains, every CF projected mapping that places,
/// and a GOES space view.
#[cfg(feature = "netcdf")]
const NETCDF_FIXTURES: &[(&str, &str)] = &[
    ("wrf_lambert.nc", "T2"),
    ("wrf_mercator.nc", "T2"),
    ("wrf_polar.nc", "T2"),
    ("cf_projected_mappings.nc", "lcc"),
    ("cf_projected_mappings.nc", "polar"),
    ("cf_projected_mappings.nc", "tmerc"),
    ("cf_projected_mappings.nc", "laea"),
    ("cf_projected_mappings.nc", "merc"),
    ("goes_geostationary.nc", "Rad"),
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

/// Every projected fixture as `(label, field)`.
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

/// Draw `field` on Equirectangular, over `bounds` when given.
fn draw(field: &Field, bounds: Option<[f64; 4]>) -> Projected {
    let mut o = RenderOptions::new(Projection::Equirectangular, Resampling::Nearest);
    if let Some([lat_min, lat_max, lon_min, lon_max]) = bounds {
        o.bounds_lat_min = Some(lat_min);
        o.bounds_lat_max = Some(lat_max);
        o.bounds_lon_min = Some(lon_min);
        o.bounds_lon_max = Some(lon_max);
    }
    project(&field.source(), &cells(field), &o).expect("the grid draws")
}

/// Width : height of `[lat_min, lat_max, lon_min, lon_max]` in degrees.
fn degree_aspect([lat_min, lat_max, lon_min, lon_max]: [f64; 4]) -> f64 {
    (lon_max - lon_min) / (lat_max - lat_min)
}

/// The acceptance criterion: with no Bounds, each projected fixture's raster
/// is within 1% of its window's shape in degrees. On master HRRR was 0.731
/// of it, `eta_lambert_msg0` 0.679, `rotated_latlon_surface` 0.185 and
/// `transverse_mercator_ukv` 0.510.
#[test]
fn a_projected_grid_takes_its_windows_shape_in_degrees() {
    for (label, field) in fixtures() {
        let map = draw(&field, None);
        let window = map.bounds.expect("a lat/lon box");
        let drawn = f64::from(map.width) / f64::from(map.height);
        let ratio = drawn / degree_aspect(window);
        assert!(
            (ratio - 1.0).abs() < 0.01,
            "{label}: {} × {} over {window:?} is {ratio:.3} of its shape",
            map.width,
            map.height
        );
    }
}

/// A Bounds box over a grid's own window draws its Auto raster, so switching
/// Bounds to Manual over the window drawn does not change the map, and a
/// zoomed box, which the panel anchors on the pointer, starts from the same
/// pixels a degree.
#[test]
fn a_bounds_box_over_a_projected_grids_own_window_draws_its_auto_raster() {
    for (label, field) in fixtures() {
        let auto = draw(&field, None);
        let boxed = draw(&field, auto.bounds);
        assert_eq!(
            (boxed.width, boxed.height),
            (auto.width, auto.height),
            "{label}"
        );
        assert_eq!(boxed.bounds, auto.bounds, "{label}");
        assert_eq!(boxed.mask, auto.mask, "{label}: the same pixels");
    }
}

/// A grid past the display floor is drawn with as many pixels as it has
/// cells, as its stretched `ni × nj` copy was, so its shape changes and its
/// cost does not. HRRR is 1799 × 1059 = 1,905,141 cells over a 2.32:1
/// window: 2105 × 905 or 906, where keeping its 1799 columns was 1799 × 774.
#[test]
fn a_projected_grid_past_the_floor_keeps_one_pixel_a_cell() {
    let field = grib2("hrrr_complex_spd_lambert.grib2");
    let map = draw(&field, None);
    assert_eq!(map.width, 2105, "{} × {}", map.width, map.height);
    let cells = f64::from(field.ni) * f64::from(field.nj);
    let pixels = f64::from(map.width) * f64::from(map.height);
    assert!(
        (pixels / cells - 1.0).abs() < 0.002,
        "{} × {} for {cells} cells",
        map.width,
        map.height
    );
}

/// A Bounds box keeps the Auto raster's pixels a degree across, and takes its
/// own shape. Over CONUS, 59° of HRRR's 73.18° of longitude, that is 0.806 of
/// its 2105 columns; master drew 1799 × 1059 whatever the box.
#[test]
fn a_bounds_box_keeps_the_auto_rasters_density_on_a_projected_grid() {
    let field = grib2("hrrr_complex_spd_lambert.grib2");
    let auto = draw(&field, None);
    let own = auto.bounds.expect("a lat/lon box");
    let conus = [24.0, 50.0, -125.0, -66.0];
    let map = draw(&field, Some(conus));
    let share = (conus[3] - conus[2]) / (own[3] - own[2]);
    let want = (f64::from(auto.width) * share).round();
    assert!(
        (f64::from(map.width) - want).abs() <= 1.0,
        "{} wide, want {want}",
        map.width
    );
    let ratio = f64::from(map.width) / f64::from(map.height) / degree_aspect(conus);
    assert!((ratio - 1.0).abs() < 0.01, "{} × {}", map.width, map.height);
}

/// A NAM 218 grid: 614 × 428 points of 12.19 km on a Lambert cone tangent at
/// 25°N, as NCEP publishes it.
fn nam_218() -> fieldglass::GridGeometry {
    fieldglass::GridGeometry::Lambert(fieldglass_core::LambertParams {
        earth_radius_m: 6_371_229.0,
        ni: 614,
        nj: 428,
        lat_first: 12.19,
        lon_first: -133.459,
        lad: 25.0,
        lov: -95.0,
        dx_metres: 12_191.0,
        dy_metres: 12_191.0,
        latin1: 25.0,
        latin2: 25.0,
    })
}

/// A grid the shape of NSIDC's 25 km northern polar stereographic grid:
/// 304 × 448 points true at 70°N, first point 33.92°N 279.26°E, with the
/// pole inside it.
fn nsidc_north() -> fieldglass::GridGeometry {
    fieldglass::GridGeometry::PolarStereo(fieldglass_core::PolarStereoParams {
        earth_radius_m: 6_371_229.0,
        ni: 304,
        nj: 448,
        lat_first: 33.92,
        lon_first: 279.26,
        lov: -45.0,
        lad: 70.0,
        dx_metres: 25_000.0,
        dy_metres: 25_000.0,
        south_pole: false,
    })
}

/// Draw `geometry` with one value a cell, each its own index, on
/// Equirectangular, at a named `size` when given.
fn draw_indexed(geometry: &fieldglass::GridGeometry, size: Option<(u32, u32)>) -> Projected {
    let (ni, nj) = geometry.dims().expect("a stated shape");
    let source = fieldglass::Source {
        geometry: Ok(geometry),
        ni,
        nj,
        scan: fieldglass::Scan::north_down(),
        family: geometry.kind(),
        points_per_row: None,
    };
    let values: Vec<Option<f64>> = (0..ni * nj).map(|k| Some(f64::from(k))).collect();
    let mut o = RenderOptions::new(Projection::Equirectangular, Resampling::Nearest);
    if let Some((width, height)) = size {
        let auto = project(&source, &values, &o).expect("the grid draws");
        let [lat_min, lat_max, lon_min, lon_max] = auto.bounds.expect("a lat/lon box");
        (o.bounds_lat_min, o.bounds_lat_max) = (Some(lat_min), Some(lat_max));
        (o.bounds_lon_min, o.bounds_lon_max) = (Some(lon_min), Some(lon_max));
        (o.width, o.height) = (Some(width), Some(height));
    }
    project(&source, &values, &o).expect("the grid draws")
}

/// The share of the grid's cells some pixel of `map` shows.
fn cells_shown(map: &Projected, cells: u32) -> f64 {
    let mut seen = std::collections::HashSet::new();
    for (k, v) in map.values.iter().enumerate() {
        if map.mask[k] == 1 {
            seen.insert(*v as u64);
        }
    }
    seen.len() as f64 / f64::from(cells)
}

/// A grid under the display floor whose cell count is past the floor's area
/// in the window's shape is drawn with at least the pixels its `ni × nj`
/// copy had after the floor, so reshaping it costs no detail. With a budget
/// of one pixel a cell, NAM 218's 262,792 cells over its window were fewer
/// pixels than its 720 × 502 copy, and no floor was left to raise them.
#[test]
fn a_grid_under_the_floor_keeps_the_pixels_its_copy_had() {
    for (label, geometry, copy) in [
        ("NAM 218", nam_218(), (720u32, 502u32)),
        ("NSIDC north", nsidc_north(), (489, 720)),
    ] {
        let map = draw_indexed(&geometry, None);
        let window = map.bounds.expect("a lat/lon box");
        let ratio = f64::from(map.width) / f64::from(map.height) / degree_aspect(window);
        assert!(
            (ratio - 1.0).abs() < 0.01,
            "{label}: {} × {}",
            map.width,
            map.height
        );
        let (pixels, floor) = (
            f64::from(map.width) * f64::from(map.height),
            f64::from(copy.0) * f64::from(copy.1),
        );
        assert!(
            pixels >= floor * 0.998,
            "{label}: {} × {} is fewer pixels than its {copy:?} copy",
            map.width,
            map.height
        );
        let (ni, nj) = geometry.dims().expect("a stated shape");
        let shown = cells_shown(&map, ni * nj);
        let old = list_budget(ni, nj, degree_aspect(window));
        let at_cells = cells_shown(&draw_indexed(&geometry, Some(old)), ni * nj);
        let stretched = cells_shown(&draw_indexed(&geometry, Some(copy)), ni * nj);
        println!(
            "{label} over {window:?}: {} × {} shows {shown:.3}; {old:?} at one pixel a cell {at_cells:.3}; \
             the {copy:?} copy {stretched:.3}",
            map.width, map.height
        );
        assert!(shown > at_cells, "{label}: {shown} against {at_cells}");
    }
}

/// One pixel a cell in `aspect`, floored to a 720 long edge in that shape:
/// the raster a budget of `ni·nj` gave.
fn list_budget(ni: u32, nj: u32, aspect: f64) -> (u32, u32) {
    let cells = f64::from(ni) * f64::from(nj);
    let (w, h) = ((cells * aspect).sqrt(), (cells / aspect).sqrt());
    let scale = (720.0 / w.max(h)).max(1.0);
    ((w * scale).round() as u32, (h * scale).round() as u32)
}

//! Where a grid placed by its cell centers says it is, and the window a warp
//! draws it over by default (#2058).
//!
//! A grid that reaches every meridian reports the full 360°, from -180 to
//! 180, so its first view is centered on the prime meridian as a regular
//! global grid's is. Before, the box was a 360° arc seamed wherever the widest
//! of the tiny gaps between its centers' longitudes fell: 15°W for the RTOFS
//! fold below, 30°W for the MiRS swath, and 108°W for ICON's global grid.
//! A regional grid keeps its own extent, and so does a window that reaches a
//! pole from one side only.

#![cfg(feature = "render")]
// A build without one of these leaves out the tests that read it, and so
// leaves some helpers here unused (#2429).
#![cfg_attr(
    not(all(feature = "grib2", feature = "netcdf")),
    allow(dead_code, unused_imports)
)]

#[cfg(feature = "netcdf")]
use fieldglass::Selection;
use fieldglass::{DecodeOptions, Session, WarpOptions};

/// Default warp options at a small named size, so the window is the default
/// one and the raster stays cheap.
fn sized(width: u32, height: u32) -> WarpOptions {
    let mut options = WarpOptions::default();
    options.width = Some(width);
    options.height = Some(height);
    options
}

/// The `[lat_min, lat_max, lon_min, lon_max]` a NetCDF variable's first
/// slice reports, and the window its default warp is drawn over.
#[cfg(feature = "netcdf")]
fn extent_and_window(bytes: &[u8], name: &str) -> ([f64; 4], [f64; 4]) {
    let session = Session::open(bytes.to_vec()).expect("the fixture opens");
    let v = session
        .variables()
        .iter()
        .find(|v| v.name == name)
        .expect("the variable is listed")
        .clone();
    let (y, x) = (
        v.detected_y_dim.expect("a y axis"),
        v.detected_x_dim.expect("an x axis"),
    );
    let field = session
        .decode_slice(v.index, y, x, &Selection::new(), &DecodeOptions::default())
        .expect("the slice decodes");
    assert_eq!(field.georef.kind, "lookup");
    // A list of centers has no column axis to close (`is_periodic_x`), so
    // covering every meridian does not make it periodic.
    assert!(!field.georef.periodic_x);
    let extent = field.georef.bounds_lonlat.expect("an extent");
    let window = session
        .warp(&field, &sized(360, 180))
        .expect("the field warps")
        .bounds;
    (extent, window)
}

/// The RTOFS tripolar fold: the full 4,500-column width of the grid's last 28
/// rows, a ring of ocean cells from 47°N to the pole. Its longitudes differ
/// row to row, and it reported -14.8° to 343.0°.
#[cfg(feature = "netcdf")]
#[test]
fn a_ring_of_cells_round_the_pole_is_boxed_from_the_antimeridian() {
    let (extent, window) = extent_and_window(
        include_bytes!("../../fieldglass-netcdf/tests/fixtures/rtofs_tripolar_fold.nc"),
        "ice_coverage",
    );
    let [lat_min, lat_max, lon_min, lon_max] = extent;
    assert_eq!([lon_min, lon_max], [-180.0, 180.0], "{extent:?}");
    // Latitude is the centers' own: the fold's first row is at 47°N, and its
    // last reaches within 0.03° of the pole.
    assert!((47.0..47.1).contains(&lat_min), "{extent:?}");
    assert!((89.97..90.0).contains(&lat_max), "{extent:?}");
    assert_eq!(window, extent, "the default window is the extent");
}

/// The MiRS swath passes within 0.07° of the south pole, so it reaches every
/// meridian there. It reported a 353° arc from 30°W.
#[cfg(feature = "netcdf")]
#[test]
fn a_swath_over_a_pole_is_boxed_from_the_antimeridian() {
    let (extent, window) = extent_and_window(
        include_bytes!("../../fieldglass-netcdf/tests/fixtures/mirs_swath_n21.nc"),
        "RR",
    );
    let [lat_min, _, lon_min, lon_max] = extent;
    assert_eq!([lon_min, lon_max], [-180.0, 180.0], "{extent:?}");
    assert!((-90.0..-89.9).contains(&lat_min), "{extent:?}");
    assert_eq!(window, extent, "the default window is the extent");
}

/// The RTOFS Arctic window holds one side of the fold, whose last row runs
/// through the pole, so it reaches the pole from one side only. Its cells by
/// the pole are within the cutoff of every meridian, but it covers 270° of
/// longitude and keeps that arc, as it did before #2058.
#[cfg(feature = "netcdf")]
#[test]
fn a_window_reaching_the_pole_from_one_side_keeps_its_arc() {
    let (extent, window) = extent_and_window(
        include_bytes!("../../fieldglass-netcdf/tests/fixtures/rtofs_tripolar_arctic.nc"),
        "ice_coverage",
    );
    let [_, lat_max, lon_min, lon_max] = extent;
    assert!((89.97..90.0).contains(&lat_max), "{extent:?}");
    assert!((lon_min - 29.12).abs() < 0.01, "{extent:?}");
    assert!((lon_max - 299.12).abs() < 0.01, "{extent:?}");
    assert_eq!(window, extent, "the default window is the extent");
}

/// ICON-D2's cells, attached from their CLAT and CLON as one row (#2083),
/// keep the extent eccodes gives them over central Europe, and the default
/// window is that extent.
#[cfg(feature = "grib2")]
#[test]
fn a_regional_list_of_cells_keeps_its_own_extent() {
    let mut session = Session::open(
        include_bytes!("../../fieldglass-grib2/tests/fixtures/icon_d2_t_2m.grib2").to_vec(),
    )
    .expect("opens");
    session
        .attach_grid(
            include_bytes!("../../fieldglass-grib2/tests/fixtures/icon_d2_clat.grib2").to_vec(),
        )
        .expect("CLAT attaches");
    session
        .attach_grid(
            include_bytes!("../../fieldglass-grib2/tests/fixtures/icon_d2_clon.grib2").to_vec(),
        )
        .expect("CLON attaches");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("the message decodes");
    let [lat_min, lat_max, lon_min, lon_max] = field.georef.bounds_lonlat.expect("an extent");
    // eccodes 2.34.1 `grib_ls -p min,max` on CLAT and CLON.
    assert!((42.0..44.0).contains(&lat_min) && (57.0..59.0).contains(&lat_max));
    assert!((-5.0..-3.0).contains(&lon_min) && (19.0..21.0).contains(&lon_max));
    let window = session
        .warp(&field, &sized(100, 60))
        .expect("the field warps")
        .bounds;
    assert_eq!(window, [lat_min, lat_max, lon_min, lon_max]);
}

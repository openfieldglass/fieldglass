//! A lookup grid with a single row or column is a list of cells, not a raster
//! (#2083), whatever placed it: an ICON field by its CLAT and CLON
//! (`unstructured_attach.rs`), or here a NetCDF variable on one scan line
//! whose 2-D latitude and longitude place each cell.
//!
//! The default warp draws such a list at about one pixel a cell in the
//! window's proportions, so a narrow list over a wide window is not given its
//! long edge squared, and cells that enclose no area, a single cell or cells
//! on one latitude, are drawn over a window that does. Its source view is
//! refused, and the refusal's advice, a warp, draws it.
//!
//! The files are written here: a classic NetCDF file with dimensions `y` of 1
//! and `x` of N, `lat(y, x)` and `lon(y, x)` in degrees, and a variable `t`
//! whose `coordinates` names them.

#![cfg(all(feature = "netcdf", feature = "render"))]

use fieldglass::Selection;
use fieldglass::{DecodeOptions, Field, Resampling, Session, WarpOptions, Warped};

/// Big-endian `u32`, the unit a classic NetCDF header is written in.
fn u32_be(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// A name or a text value: its length, then its bytes padded to four.
fn padded(out: &mut Vec<u8>, bytes: &[u8]) {
    u32_be(out, u32::try_from(bytes.len()).expect("short"));
    out.extend_from_slice(bytes);
    out.resize(out.len().next_multiple_of(4), 0);
}

/// A variable's text attributes, as `NC_ATTRIBUTE` list entries.
fn attributes(out: &mut Vec<u8>, attrs: &[(&str, &str)]) {
    u32_be(out, 0x0C);
    u32_be(out, u32::try_from(attrs.len()).expect("few"));
    for (name, value) in attrs {
        padded(out, name.as_bytes());
        u32_be(out, 2); // NC_CHAR
        padded(out, value.as_bytes());
    }
}

/// A variable of the file: its name, its text attributes and its values.
type Var<'a> = (&'a str, Vec<(&'a str, &'a str)>, &'a [f64]);

/// A classic (CDF-1) file of one scan line of `lats.len()` cells at `lats`
/// and `lons`, with `t` running 0, 1, 2, ... along it.
fn scan_line(lats: &[f64], lons: &[f64]) -> Vec<u8> {
    assert_eq!(lats.len(), lons.len());
    let n = u32::try_from(lats.len()).expect("a scan line");
    let values: Vec<f64> = (0..lats.len()).map(|k| k as f64).collect();
    let vars: [Var<'_>; 3] = [
        (
            "lat",
            vec![("units", "degrees_north"), ("standard_name", "latitude")],
            lats,
        ),
        (
            "lon",
            vec![("units", "degrees_east"), ("standard_name", "longitude")],
            lons,
        ),
        ("t", vec![("coordinates", "lat lon")], &values),
    ];
    // Written twice: once to learn where the data starts, then with it.
    let header = |begin: u32| -> Vec<u8> {
        let mut out = b"CDF\x01".to_vec();
        u32_be(&mut out, 0); // numrecs
        u32_be(&mut out, 0x0A); // NC_DIMENSION
        u32_be(&mut out, 2);
        padded(&mut out, b"y");
        u32_be(&mut out, 1);
        padded(&mut out, b"x");
        u32_be(&mut out, n);
        u32_be(&mut out, 0); // no global attributes
        u32_be(&mut out, 0);
        u32_be(&mut out, 0x0B); // NC_VARIABLE
        u32_be(&mut out, 3);
        for (k, (name, attrs, _)) in vars.iter().enumerate() {
            padded(&mut out, name.as_bytes());
            u32_be(&mut out, 2);
            u32_be(&mut out, 0);
            u32_be(&mut out, 1);
            attributes(&mut out, attrs);
            u32_be(&mut out, 6); // NC_DOUBLE
            u32_be(&mut out, 8 * n);
            u32_be(&mut out, begin + 8 * n * u32::try_from(k).expect("three"));
        }
        out
    };
    let begin = u32::try_from(header(0).len()).expect("a short header");
    let mut out = header(begin);
    for (_, _, data) in &vars {
        for v in *data {
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
    out
}

/// The session over a scan line and its one field, `t`.
fn open(lats: &[f64], lons: &[f64]) -> (Session, Field) {
    let session = Session::open(scan_line(lats, lons)).expect("opens");
    let t = session
        .variables()
        .into_iter()
        .find(|v| v.name == "t")
        .expect("t is listed");
    let field = session
        .decode_slice(t.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("decodes");
    assert_eq!(field.georef.kind, "lookup", "{:?}", field.georef.label);
    assert_eq!(field.georef.supports.source_view, Some(false));
    (session, field)
}

fn warp(session: &Session, field: &Field, bounds: Option<[f64; 4]>) -> Warped {
    let mut options = WarpOptions::new(Resampling::Nearest);
    options.bounds = bounds;
    session.warp(field, &options).expect("warps")
}

/// A window's corners to within the roundoff of the lookup's own extent,
/// which on a 32-bit target puts 10° at 9.999999999999998°.
#[track_caller]
fn assert_near(got: [f64; 4], want: [f64; 4]) {
    assert!(
        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-9),
        "{got:?} is not {want:?}"
    );
}

fn present(warped: &Warped) -> usize {
    warped.mask.iter().filter(|&&m| m == 1).count()
}

/// A 1 × 5,000 scan line along the equator, a thousandth of a degree tall
/// and 100° long. Over a 20° square window it used to be given a raster of
/// its long edge in each direction, 5,000 × 5,000 pixels for 5,000 cells;
/// it is about one pixel a cell. Over its own extent it is the strip it is,
/// one pixel a cell along it and no wider than the list.
#[test]
fn a_narrow_list_over_a_wide_window_warps_at_about_its_cell_count() {
    let n = 5_000;
    let lats: Vec<f64> = (0..n)
        .map(|k| if k % 2 == 0 { -0.0005 } else { 0.0005 })
        .collect();
    let lons: Vec<f64> = (0..n).map(|k| 100.0 * k as f64 / (n - 1) as f64).collect();
    let (session, field) = open(&lats, &lons);
    assert_eq!((field.ni, field.nj), (n as u32, 1));

    let square = warp(&session, &field, Some([-10.0, 10.0, 40.0, 60.0]));
    assert_eq!((square.width, square.height), (71, 71));
    assert!(present(&square) > 0, "the window holds cells");

    let own = warp(&session, &field, None);
    assert_eq!((own.width, own.height), (n as u32, 1));
    assert!(
        present(&own) > n * 9 / 10,
        "the strip holds the cells: {}",
        present(&own)
    );
}

/// A single cell and three cells on one latitude enclose no area, so the
/// warp's own window was refused as enclosing none, though the render's
/// refusal pointed at a warp. Their window is a square around them, of their
/// longer side or 1° for one cell, and the default warp draws them.
#[test]
fn a_list_that_encloses_no_area_warps_over_a_window_around_it() {
    let (session, field) = open(&[50.0], &[10.0]);
    let render = session.render(
        &field,
        &fieldglass::PaletteOptions::default(),
        fieldglass::Orientation::NorthUp,
    );
    assert!(
        render
            .as_ref()
            .is_err_and(|e| e.to_string().contains("warp it onto a map")),
        "{render:?}"
    );
    let one = warp(&session, &field, None);
    assert_eq!((one.width, one.height), (1, 1));
    assert_near(one.bounds, [49.5, 50.5, 9.5, 10.5]);
    assert_eq!(present(&one), 1);

    let (session, field) = open(&[50.0, 50.0, 50.0], &[10.0, 11.0, 12.0]);
    let three = warp(&session, &field, None);
    assert_near(three.bounds, [49.0, 51.0, 10.0, 12.0]);
    assert_eq!((three.width, three.height), (2, 2));
    assert_eq!(present(&three), 4);
}

/// The Node addon's map pipeline sizes and frames a list the same way: the
/// scan line over the 20° square is the display floor's square, not 5,000 ×
/// 5,000, and a single cell is drawn over the window around it rather than
/// one with no area.
#[test]
fn the_map_pipeline_sizes_and_frames_a_list_as_the_warp_does() {
    use fieldglass::render::{RenderOptions, project};

    let equirect = || {
        RenderOptions::new(
            "equirectangular".parse().expect("a projection"),
            Resampling::Nearest,
        )
    };

    let n = 5_000;
    let lats: Vec<f64> = (0..n)
        .map(|k| if k % 2 == 0 { -0.0005 } else { 0.0005 })
        .collect();
    let lons: Vec<f64> = (0..n).map(|k| 100.0 * k as f64 / (n - 1) as f64).collect();
    let (_, line) = open(&lats, &lons);
    let mut options = equirect();
    options.bounds_lat_min = Some(-10.0);
    options.bounds_lat_max = Some(10.0);
    options.bounds_lon_min = Some(40.0);
    options.bounds_lon_max = Some(60.0);
    let square = project(&map_source(&line), &map_values(&line), &options).expect("projects");
    let floor = fieldglass::render::MIN_REPROJECTED_LONG_EDGE;
    assert_eq!((square.width, square.height), (floor, floor));

    let (_, cell) = open(&[50.0], &[10.0]);
    let framed = project(&map_source(&cell), &map_values(&cell), &equirect()).expect("projects");
    assert_near(framed.bounds.expect("a box"), [49.5, 50.5, 9.5, 10.5]);
    assert!(framed.mask.contains(&1), "the cell is drawn");
}

/// The source the map pipeline reads off a decoded list.
fn map_source(field: &Field) -> fieldglass::Source<'_> {
    fieldglass::Source {
        geometry: Ok(&field.georef.geometry),
        ni: field.ni,
        nj: field.nj,
        scan: fieldglass::Scan::north_down(),
        family: "curvilinear",
        points_per_row: None,
    }
}

/// A list's values, one a cell.
fn map_values(field: &Field) -> Vec<Option<f64>> {
    (0..field.ni * field.nj)
        .map(|k| Some(f64::from(k)))
        .collect()
}

/// The raster `render::project` draws a list at, with no size named, on
/// `projection` over `bounds` (`[lat_min, lat_max, lon_min, lon_max]`) or
/// over the list's own window.
fn map_dims(field: &Field, projection: &str, bounds: Option<[f64; 4]>) -> (u32, u32) {
    let mut options = fieldglass::render::RenderOptions::new(
        projection.parse().expect("a projection"),
        Resampling::Nearest,
    );
    if let Some([lat_min, lat_max, lon_min, lon_max]) = bounds {
        options.bounds_lat_min = Some(lat_min);
        options.bounds_lat_max = Some(lat_max);
        options.bounds_lon_min = Some(lon_min);
        options.bounds_lon_max = Some(lon_max);
    }
    let map = fieldglass::render::project(&map_source(field), &map_values(field), &options)
        .expect("projects");
    (map.width, map.height)
}

/// A list of a few cells drawn on a lat/lon map with no size named takes
/// its window's shape at the display floor (#2660). Its own one-pixel-a-cell
/// raster has an edge of about √cells, too few pixels to show the shape
/// with, and the floor then scaled that rounded shape up: 3 cells over a
/// 1.5:1 window were drawn 720 × 360, 4 over a 1:1.5 one 720 × 720, and 8
/// over a 20:1 one 720 × 90. The Web Mercator view takes the same window's
/// shape on the map, which at 50°N is taller than in degrees (#2664): the
/// three windows are 0.954:1, 0.422:1 and 12.7:1 there.
#[test]
fn a_list_of_a_few_cells_is_drawn_in_its_windows_shape() {
    let (_, three) = open(&[50.0, 50.4, 50.8], &[10.0, 10.5, 11.0]);
    let (_, four) = open(&[50.0, 50.5, 51.0, 51.5], &[10.0, 10.3, 10.6, 11.0]);
    let eight_lats = [50.0, 50.1, 50.2, 50.3, 50.4, 50.5, 50.6, 50.7];
    let eight_lons = [10.0, 12.0, 14.0, 16.0, 18.0, 20.0, 22.0, 24.0];
    let (_, eight) = open(&eight_lats, &eight_lons);
    for (projection, want) in [
        ("equirectangular", [(720, 480), (480, 720), (720, 36)]),
        ("web_mercator", [(687, 720), (304, 720), (720, 57)]),
    ] {
        assert_eq!(
            map_dims(&three, projection, Some([50.0, 51.0, 10.0, 11.5])),
            want[0],
            "{projection}: 3 cells over 1.5°:1°"
        );
        assert_eq!(
            map_dims(&four, projection, Some([50.0, 51.5, 10.0, 11.0])),
            want[1],
            "{projection}: 4 cells over 1°:1.5°"
        );
        assert_eq!(
            map_dims(&eight, projection, Some([50.0, 51.0, 0.0, 20.0])),
            want[2],
            "{projection}: 8 cells over 20°:1°"
        );
    }
    // Over its own window, the 1° by 1.5° box its cells span, the list of
    // four is drawn in that box's shape too.
    assert_eq!(map_dims(&four, "equirectangular", None), (480, 720));
}

/// A list of a few cells on a world map keeps the projection's own aspect
/// at the display floor (#2660). The list's long edge, 2 pixels for 3 cells,
/// had the projection's aspect rounded at it before the floor scaled it up,
/// so Robinson and Equal Earth were both drawn 720 × 360, a 2:1 canvas, not
/// their 1.97:1 and 2.05:1.
#[test]
fn a_list_of_a_few_cells_keeps_a_world_maps_aspect() {
    let (_, three) = open(&[50.0, 50.4, 50.8], &[10.0, 10.5, 11.0]);
    assert_eq!(map_dims(&three, "mollweide", None), (720, 360));
    assert_eq!(map_dims(&three, "robinson", None), (720, 365));
    assert_eq!(map_dims(&three, "equal_earth", None), (720, 350));
}

/// A list long enough to reach the display floor on its own keeps its
/// one-pixel-a-cell raster on a lat/lon map (#2660): only a list short of
/// the floor takes its window's shape there. 1,088 cells over a 484:1
/// window are 726 × 1, where the window's shape at that long edge would be
/// 726 × 2.
#[test]
fn a_list_that_reaches_the_floor_keeps_about_one_pixel_a_cell() {
    let n = 1_088;
    let lats: Vec<f64> = (0..n).map(|k| if k % 2 == 0 { 0.2 } else { 0.3 }).collect();
    let lons: Vec<f64> = (0..n).map(|k| 242.0 * k as f64 / (n - 1) as f64).collect();
    let (_, line) = open(&lats, &lons);
    assert_eq!(
        map_dims(&line, "equirectangular", Some([0.0, 0.5, 0.0, 242.0])),
        (726, 1)
    );
}

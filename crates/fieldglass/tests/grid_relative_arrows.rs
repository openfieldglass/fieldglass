//! Grid-relative arrows point along the grid's own `+x` and `+y`, on every
//! reader's grids and in both row orders (#2197), and every answer states the
//! frame it was asked for, arrows or none (#2200).
//!
//! CF's standard names define `x_wind` and `y_wind` as "positive with
//! increasing x" and "positive with increasing y", and GRIB's resolution flag
//! (WMO Code table 3.3, bit 5) as "in the direction of increasing x and y". So
//! the one thing a renderer has to know about the rows is which neighbor lies
//! the `+y` way. GRIB states it in the scanning mode (Flag table 3.4, bit 2:
//! "points of first row or column scan in the +j (+y) direction"). A CF
//! projected grid states it in its `y` coordinate, and WRF's `south_north`
//! index runs the way its `y` does. Neither of the last two has a scanning
//! mode, and a `y` that ascends, the usual order, drew every arrow 180° off.
//!
//! **What the oracle decides on its own, and what it shares.** For each cell
//! the test takes the `+y` neighbor from the file's own statement (the `y`
//! coordinate, WRF's convention, or the scanning-mode bit it wrote itself),
//! measures bearings from the cell's position with its own spherical formula,
//! turns `(x_wind, y_wind)` through the column's direction to east and north,
//! and draws those as an earth-relative pair. The grid-relative arrows must
//! match them on screen. It reads the column's direction the way the
//! renderer does, from the chords to the two neighboring rows, so it pins
//! which way `+y` runs and how the column is read, not the exact tangent.
//! Against the exact bearing of a polar stereographic `+y` that reading is
//! off by up to 1.1° on the edge rows of the 1,000 km `polar` and
//! `polar_south_k` cells, and within 0.1° on the CMC grid.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2429).
#![cfg_attr(
    not(all(feature = "grib1", feature = "grib2", feature = "netcdf")),
    allow(dead_code, unused_imports)
)]

use fieldglass::render::{ARROW_VERTICES, VectorArrows, VectorOptions, vector_polylines};
use fieldglass::{ComponentFrame, DecodeOptions, RenderOptions, Scan, Selection, Session, Source};
use fieldglass_core::{GridGeometry, LatLonParams};

/// Embedded rather than read, so the tests run under wasm32 too, where only
/// the crate's own directory is mapped in.
const CF_PROJECTED: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/cf_projected_mappings.nc");
const WRF_LAMBERT: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/wrf_lambert.nc");
const WRF_POLAR: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/wrf_polar.nc");
const ETA_LAMBERT: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/eta_lambert_msg0.grib2");
const SOUTHERN_LAMBERT: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/southern_lambert.grib2");
const CMC_POLAR: &[u8] =
    include_bytes!("../../fieldglass-grib1/tests/fixtures/ieee32_cmc_wind.grib1");

/// One arrow's shaft in pixel space: `((x0, y0), (x1, y1))`.
type Shaft = ((f64, f64), (f64, f64));

/// The grid-relative components each grid is drawn with: along `+x`, along
/// `+y`, and a diagonal into the third quadrant, so that a turn by any angle,
/// a mirror and a half turn all show.
const WINDS: [(f64, f64); 3] = [(10.0, 0.0), (0.0, 10.0), (-6.0, -8.0)];

/// How far, in degrees, a grid-relative arrow may point from the oracle's.
///
/// Both read the column's direction at a cell from the same chords, so on
/// these grids they agree to well under this. What it rules out: a `+y`
/// taken the wrong way (180° off), and a column read from one side only, a
/// one-sided chord drawn 1.6° from the oracle's arrow on `polar`.
const TOLERANCE_DEG: f64 = 1.0;

/// The initial bearing from `a` to `b`, both `(lat, lon)` in degrees, in
/// radians clockwise from north. The test's own, so the oracle does not reuse
/// the renderer's.
fn bearing(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (p1, p2) = (a.0.to_radians(), b.0.to_radians());
    let dl = (b.1 - a.1).to_radians();
    (dl.sin() * p2.cos()).atan2(p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos())
}

/// The grid's `+y` at each cell as a bearing from north, from the cells'
/// positions `at` and which neighbor `+y` names: the mean direction of the
/// step to the `+y` neighbor and the reversed step to the `-y` one.
fn grid_north(
    (ni, nj): (usize, usize),
    at: &dyn Fn(usize, usize) -> (f64, f64),
    y_ascends_with_row: bool,
) -> Vec<f64> {
    let mut out = Vec::with_capacity(ni * nj);
    for j in 0..nj {
        for i in 0..ni {
            let (ahead, behind) = if y_ascends_with_row {
                ((j + 1 < nj).then(|| j + 1), j.checked_sub(1))
            } else {
                (j.checked_sub(1), (j + 1 < nj).then(|| j + 1))
            };
            let here = at(i, j);
            let mut sum = (0.0, 0.0);
            if let Some(a) = ahead {
                let b = bearing(here, at(i, a));
                sum = (sum.0 + b.sin(), sum.1 + b.cos());
            }
            if let Some(b) = behind {
                let b = bearing(here, at(i, b)) + std::f64::consts::PI;
                sum = (sum.0 + b.sin(), sum.1 + b.cos());
            }
            out.push(sum.0.atan2(sum.1));
        }
    }
    out
}

/// `(x_wind, y_wind)` at every cell, turned to east and north through the
/// grid's own north there.
fn turned_to_earth(north: &[f64], (x, y): (f64, f64)) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    let speed = x.hypot(y);
    north
        .iter()
        .map(|n| {
            let b = n + x.atan2(y);
            (Some(speed * b.sin()), Some(speed * b.cos()))
        })
        .unzip()
}

fn draw(
    source: &Source<'_>,
    (u, v): (&[Option<f64>], &[Option<f64>]),
    options: &RenderOptions,
    frame: ComponentFrame,
) -> VectorArrows {
    let vectors = VectorOptions::new()
        .with_component_frame(frame)
        .with_spacing(1)
        .with_reference_speed(10.0);
    vector_polylines(source, u, source, v, options, &vectors).expect("arrows")
}

/// The shaft of every whole arrow.
fn shafts(arrows: &VectorArrows) -> Vec<Shaft> {
    let p = &arrows.runs;
    let mut out = Vec::new();
    let mut at = 0usize;
    for &len in &p.seg_lengths {
        if len == ARROW_VERTICES {
            out.push((
                (p.xy[at * 2], p.xy[at * 2 + 1]),
                (p.xy[at * 2 + 2], p.xy[at * 2 + 3]),
            ));
        }
        at += len as usize;
    }
    out
}

fn angle(((x0, y0), (x1, y1)): Shaft) -> f64 {
    (y1 - y0).atan2(x1 - x0)
}

/// The views the arrows are compared on: the grid as stored, and a map.
fn views() -> Vec<(&'static str, RenderOptions)> {
    ["source", "equirectangular"]
        .into_iter()
        .map(|name| {
            let mut o = RenderOptions::new(
                name.parse().expect("a projection"),
                fieldglass::Resampling::Nearest,
            );
            o.width = Some(800);
            o.height = Some(400);
            (name, o)
        })
        .collect()
}

/// Every grid-relative arrow on `source` points where the oracle's
/// earth-relative arrow from the same cell does, on every view and for every
/// wind in [`WINDS`]. Returns the largest gap, in degrees.
fn assert_drawn_along_the_grid(
    what: &str,
    source: &Source<'_>,
    at: &dyn Fn(usize, usize) -> (f64, f64),
    y_ascends_with_row: bool,
) -> f64 {
    let dims = (source.ni as usize, source.nj as usize);
    let north = grid_north(dims, at, y_ascends_with_row);
    let mut largest: f64 = 0.0;
    for (view, options) in views() {
        for wind in WINDS {
            let cells = dims.0 * dims.1;
            let (gx, gy) = (vec![Some(wind.0); cells], vec![Some(wind.1); cells]);
            let (ue, vn) = turned_to_earth(&north, wind);
            let grid = draw(source, (&gx, &gy), &options, ComponentFrame::GridRelative);
            assert_eq!(grid.component_frame, ComponentFrame::GridRelative);
            let (grid, earth) = (
                shafts(&grid),
                shafts(&draw(
                    source,
                    (&ue, &vn),
                    &options,
                    ComponentFrame::EarthRelative,
                )),
            );
            assert!(!grid.is_empty(), "{what} on {view}: no arrows drawn");
            assert_eq!(grid.len(), earth.len(), "{what} on {view}, {wind:?}");
            for (g, e) in grid.iter().zip(&earth) {
                assert!(
                    (g.0.0 - e.0.0).abs() < 1e-6 && (g.0.1 - e.0.1).abs() < 1e-6,
                    "{what} on {view}: the arrows start from different cells, {g:?} and {e:?}"
                );
                let gap = (angle(*g) - angle(*e)).to_degrees().rem_euclid(360.0);
                let gap = gap.min(360.0 - gap);
                largest = largest.max(gap);
                assert!(
                    gap < TOLERANCE_DEG,
                    "{what} on {view}: the grid-relative {wind:?} arrow from {:?} points \
                     {gap:.1}° from the same wind turned to east and north",
                    g.0
                );
            }
        }
    }
    largest
}

/// The `+y` a CF `y` coordinate states: the way its values increase.
#[cfg(feature = "netcdf")]
fn y_ascends(session: &Session, variable: u32, y_dim: u32) -> bool {
    let y = session
        .axis_values(variable, y_dim)
        .expect("the y axis")
        .coordinates
        .expect("a CF projected axis has values");
    assert!(y.len() >= 2 && y[0] != y[1]);
    y[1] > y[0]
}

fn variable(session: &Session, name: &str) -> u32 {
    session
        .variables()
        .iter()
        .position(|v| v.name == name)
        .map(|i| i as u32)
        .unwrap_or_else(|| panic!("{name} is listed"))
}

/// Every CF projected mapping the fixture places, in whichever order its `y`
/// runs: `lcc`, `lcc_km`, `polar`, `laea` and `merc` ascend, `lcc_1sp`, `lcc_south`,
/// `polar_south_k` and `tmerc` descend.
#[cfg(feature = "netcdf")]
#[test]
fn x_and_y_winds_on_a_cf_projected_grid_point_along_its_axes_in_both_row_orders() {
    let session = Session::open(CF_PROJECTED.to_vec()).expect("opens");
    let mut orders = (0, 0);
    for name in [
        "lcc",
        "lcc_1sp",
        "lcc_km",
        "lcc_south",
        "polar",
        "polar_south_k",
        "tmerc",
        "laea",
        "merc",
    ] {
        let var = variable(&session, name);
        let placed = session.place_slice(var, 0, 1).expect("places");
        let geometry = placed.geometry().clone();
        let at = |i: usize, j: usize| geometry.forward(i as u32, j as u32).expect("placed");
        let ascends = y_ascends(&session, var, 0);
        if ascends {
            orders.0 += 1;
        } else {
            orders.1 += 1;
        }
        let gap = assert_drawn_along_the_grid(name, &placed.source(), &at, ascends);
        println!("{name}: y ascends {ascends}, largest gap {gap:.2}°");
    }
    assert!(orders.0 >= 4 && orders.1 >= 4, "both orders: {orders:?}");
}

/// A WRF domain, placed by its `MAP_PROJ` globals: `south_north` runs the way
/// the model's `y` does, so `+y` is the next row. The positions are the file's
/// own `XLAT` and `XLONG`, not the placement's.
#[cfg(feature = "netcdf")]
#[test]
fn x_and_y_winds_on_a_wrf_grid_point_along_its_axes() {
    for (what, bytes) in [("wrf_lambert", WRF_LAMBERT), ("wrf_polar", WRF_POLAR)] {
        let session = Session::open(bytes.to_vec()).expect("opens");
        let read = |name: &str| {
            let v = variable(&session, name);
            let dims = &session.variables()[v as usize].dims;
            let first = Selection::from_indices(dims, &[1, 2], &vec![0; dims.len()])
                .expect("one index per axis");
            let field = session
                .decode_slice(v, 1, 2, &first, &DecodeOptions::default())
                .expect("decodes");
            (0..field.values.len())
                .map(|k| field.values.get(k).expect("a value"))
                .collect::<Vec<f64>>()
        };
        let (lat, lon) = (read("XLAT"), read("XLONG"));
        let placed = session
            .place_slice(variable(&session, "T2"), 1, 2)
            .expect("places");
        let ni = placed.ni() as usize;
        // The precondition: `south_north` runs north, as WRF writes it.
        assert!(lat[ni] > lat[0], "{what}: row 1 lies north of row 0");
        let at = |i: usize, j: usize| (lat[j * ni + i], lon[j * ni + i]);
        let gap = assert_drawn_along_the_grid(what, &placed.source(), &at, true);
        println!("{what}: largest gap {gap:.2}°");
    }
}

/// `bytes` with the GRIB scanning mode's `+j` bit (0x40, WMO Flag table 3.4
/// bit 2, GRIB1 octet 28 of the GDS, GRIB2 octet 65 of a §3.20 or §3.30) set
/// as `j_positive` says. Nothing else changes: the first point stays where it
/// is, and the rows run the other way from it.
fn with_j_scan(bytes: &[u8], j_positive: bool) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let at = match out[7] {
        1 => {
            // Section 0 is 8 octets; the PDS's length is its first three.
            let pds = u32::from_be_bytes([0, out[8], out[9], out[10]]) as usize;
            8 + pds + 27
        }
        2 => {
            // Section 0 is 16 octets; each section starts with its length
            // and number.
            let mut at = 16;
            loop {
                let len = u32::from_be_bytes(out[at..at + 4].try_into().expect("4")) as usize;
                if out[at + 4] == 3 {
                    break at + 64;
                }
                at += len;
            }
        }
        edition => panic!("edition {edition}"),
    };
    out[at] = if j_positive {
        out[at] | 0x40
    } else {
        out[at] & !0x40
    };
    out
}

/// GRIB Lambert and polar stereographic grids, as the readers place them, in
/// both scan orders: the `+y` the scanning mode states.
#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn grib_grid_relative_arrows_follow_the_scanning_mode_in_both_orders() {
    for (what, bytes) in [
        ("eta_lambert_msg0.grib2", ETA_LAMBERT),
        ("southern_lambert.grib2", SOUTHERN_LAMBERT),
        ("ieee32_cmc_wind.grib1 (polar stereographic)", CMC_POLAR),
    ] {
        for j_positive in [true, false] {
            let session = Session::open(with_j_scan(bytes, j_positive)).expect("opens");
            let field = session
                .decode(0, &DecodeOptions::default())
                .expect("decodes");
            let source = field.source();
            assert_eq!(source.scan.j_positive, j_positive, "{what}: the bit took");
            let geometry = source.geometry.clone().expect("placed").clone();
            let at = |i: usize, j: usize| geometry.forward(i as u32, j as u32).expect("placed");
            let what = format!("{what}, j_positive {j_positive}");
            let gap = assert_drawn_along_the_grid(&what, &source, &at, j_positive);
            println!("{what}: largest gap {gap:.2}°");
        }
    }
}

/// The 72 × 37 Lambert grid of the source-view checks, and the source over it.
fn lambert(dy_metres: f64, scan: Scan) -> (GridGeometry, Scan) {
    let geometry = GridGeometry::Lambert(fieldglass_core::LambertParams {
        earth_radius_m: fieldglass_core::DEFAULT_EARTH_RADIUS_M,
        ni: 72,
        nj: 37,
        // Row 0 at the southern edge when `dy` is positive, at the northern
        // one when it is negative.
        lat_first: if dy_metres > 0.0 { 25.0 } else { 50.0 },
        lon_first: -120.0,
        lad: 38.5,
        lov: -97.5,
        dx_metres: 40_000.0,
        dy_metres,
        latin1: 38.5,
        latin2: 38.5,
    });
    (geometry, scan)
}

/// On the source view, which paints cell `(i, j)` at pixel `(i, j)`, a
/// grid-relative `(0, 10)` runs straight along its column towards the `+y`
/// row, whichever way the rows are stored and whatever the scan says when the
/// geometry states the order itself.
///
/// The three states are the two a GRIB reader produces (rows north to south
/// with a negative `dy`, south to north with a positive one, the scan agreeing)
/// and the one a CF or WRF placement produces: a positive `dy` with no
/// scanning mode, read as north-down. The source view flips rows by the scan
/// alone, so in the third the picture is painted south-up; the arrows still
/// point at the `+y` row, which there is down the raster.
#[test]
fn a_y_wind_runs_along_its_column_towards_the_plus_y_row_on_the_source_view() {
    for (what, dy, scan, up_the_raster) in [
        (
            "GRIB, rows north to south",
            -40_000.0,
            Scan::north_down(),
            true,
        ),
        (
            "GRIB, rows south to north",
            40_000.0,
            Scan::new(false, true, false),
            true,
        ),
        ("CF, y ascending", 40_000.0, Scan::north_down(), false),
    ] {
        let (geometry, scan) = lambert(dy, scan);
        let source = Source {
            geometry: Ok(&geometry),
            ni: 72,
            nj: 37,
            scan,
            family: "lambert",
            points_per_row: None,
        };
        let cells = 72 * 37;
        let (u, v) = (vec![Some(0.0); cells], vec![Some(10.0); cells]);
        let options = RenderOptions::new(
            fieldglass::Projection::Source,
            fieldglass::Resampling::Nearest,
        );
        let mut vectors = VectorOptions::new()
            .with_component_frame(ComponentFrame::GridRelative)
            .with_spacing(6);
        vectors.reference_speed = Some(10.0);
        let arrows = shafts(
            &vector_polylines(&source, &u, &source, &v, &options, &vectors).expect("arrows"),
        );
        assert!(arrows.len() > 20, "{what}: only {} arrows", arrows.len());
        for ((x0, y0), (x1, y1)) in arrows {
            assert!(
                (x1 - x0).abs() < 0.01,
                "{what}: along the column, {x0} → {x1}"
            );
            assert_eq!(y1 < y0, up_the_raster, "{what}: {y0} → {y1}");
        }
    }
}

/// A grid-relative pair that draws nothing still answers in the grid-relative
/// frame (#2200), from each of the four ways nothing is drawn.
#[test]
fn a_grid_relative_pair_that_draws_nothing_still_states_its_frame() {
    let (geometry, scan) = lambert(40_000.0, Scan::new(false, true, false));
    let cells = 72 * 37;
    let source = Source {
        geometry: Ok(&geometry),
        ni: 72,
        nj: 37,
        scan,
        family: "lambert",
        points_per_row: None,
    };
    let source_view = RenderOptions::new(
        fieldglass::Projection::Source,
        fieldglass::Resampling::Nearest,
    );
    let frame = |source: &Source<'_>,
                 u: &[Option<f64>],
                 v: &[Option<f64>],
                 options: &RenderOptions,
                 pinned: bool| {
        let mut vectors = VectorOptions::new().with_component_frame(ComponentFrame::GridRelative);
        if pinned {
            vectors.reference_speed = Some(10.0);
        }
        let arrows =
            vector_polylines(source, u, source, v, options, &vectors).expect("not an error");
        assert!(arrows.runs.seg_lengths.is_empty(), "nothing is drawn");
        arrows.component_frame
    };

    // 1. Every cell calm, so there is no scale to draw to.
    let calm = vec![Some(0.0); cells];
    assert_eq!(
        frame(&source, &calm, &calm, &source_view, false),
        ComponentFrame::GridRelative,
        "a calm pair"
    );
    let gone = vec![None; cells];
    assert_eq!(
        frame(&source, &gone, &gone, &source_view, false),
        ComponentFrame::GridRelative,
        "an all-missing pair"
    );

    // 2. A raster of one row, as a host states it, over a grid that has more.
    let one_row = Source {
        nj: 1,
        ..source.clone()
    };
    let row = vec![Some(10.0); 72];
    assert_eq!(
        frame(&one_row, &row, &row, &source_view, false),
        ComponentFrame::GridRelative,
        "one row"
    );

    // 3. No spacing between the sampled cells: every cell of a grid whose
    // corners coincide is one point, so no row has a direction, and with the
    // scale pinned the cells are measured and found to be nowhere apart.
    let point = GridGeometry::LatLon(LatLonParams {
        ni: 3,
        nj: 3,
        lat_first: 10.0,
        lon_first: 20.0,
        lat_last: 10.0,
        lon_last: 20.0,
    });
    let one_point = Source {
        geometry: Ok(&point),
        ni: 3,
        nj: 3,
        scan: Scan::north_down(),
        family: "latlon",
        points_per_row: None,
    };
    let wind = vec![Some(10.0); 9];
    assert_eq!(
        frame(
            &one_point,
            &wind,
            &wind,
            &RenderOptions::new(
                fieldglass::Projection::Equirectangular,
                fieldglass::Resampling::Nearest,
            ),
            true
        ),
        ComponentFrame::GridRelative,
        "no spacing"
    );

    // 4. No cell lands on the map: the whole grid is on the far side of a
    // globe turned to the other hemisphere.
    let mut far_side = RenderOptions::new(
        fieldglass::Projection::Orthographic,
        fieldglass::Resampling::Nearest,
    );
    far_side.center_lat = Some(-38.5);
    far_side.center_lon = Some(82.5);
    let wind = vec![Some(10.0); cells];
    assert_eq!(
        frame(&source, &wind, &wind, &far_side, false),
        ComponentFrame::GridRelative,
        "off the globe"
    );
}

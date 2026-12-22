//! A repaint that changes only the colors, or draws another field on the same
//! grid, does not warp again (#1233).
//!
//! `render::project` runs the warp's inverse map for every output pixel, which
//! on a curvilinear grid is a spatial-index search a pixel: about five seconds
//! for the full RTOFS tripolar mesh on Equirectangular. A host that keeps state
//! between draws holds a `WarpMemo`, and these tests hold it to two rules:
//!
//! * **It warps once.** A color map, reversal, scale or color range change,
//!   and a change to another field on the same grid, make no new plan. Counted
//!   with `WarpMemo::plans_made`, not timed: a wall-clock bound on a shared
//!   runner is a machine-speed assertion, and it cannot tell a memo from a fast
//!   rebuild.
//! * **It changes nothing.** Every answer is `render::project`'s for the same
//!   field and options, to the bit, whether it came from a kept plan or a new
//!   one. And whatever the warp depends on (the grid, the target and its
//!   parameters, the window, the output size, the resampling) makes a new plan.

#![cfg(all(feature = "netcdf", feature = "grib2", feature = "render"))]

use std::sync::Arc;

use fieldglass::Selection;
use fieldglass::api::Field;
use fieldglass::render::{Projected, probe_pixel, project};
use fieldglass::{DecodeOptions, RenderOptions, Session, Source, WarpMemo};
use fieldglass_core::GridGeometry;

/// Three RTOFS ice fields on one 260 × 200 window of the tripolar mesh,
/// placed by their 2-D coordinates: a lookup grid, the case the memo is for.
const RTOFS: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/rtofs_tripolar_arctic.nc");
/// A Lambert conformal message: a grid whose inverse map is a formula, and
/// which `Session` hands over as a fresh geometry on every decode.
const LAMBERT: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/hrrr_complex_spd_lambert.grib2");

/// Every slice of the RTOFS fixture that has horizontal axes, decoded.
fn rtofs_fields() -> Vec<Field> {
    let session = Session::open(RTOFS.to_vec()).expect("the fixture opens");
    session
        .variables()
        .iter()
        .filter_map(|v| {
            let (y, x) = (v.detected_y_dim?, v.detected_x_dim?);
            Some(
                session
                    .decode_slice(v.index, y, x, &Selection::new(), &DecodeOptions::default())
                    .expect("the slice decodes"),
            )
        })
        .collect()
}

/// A field's values as the warp reads them.
fn cells(field: &Field) -> Vec<Option<f64>> {
    (0..field.mask.len())
        .map(|k| (field.mask[k] != 0).then(|| field.values.get(k)).flatten())
        .collect()
}

/// `field`'s source, placed on `geometry` rather than on its own copy.
fn on<'a>(field: &'a Field, geometry: &'a GridGeometry) -> Source<'a> {
    let mut source = field.source();
    source.geometry = Ok(geometry);
    source
}

fn options(projection: &str) -> RenderOptions {
    RenderOptions::new(
        projection.parse().expect("a projection"),
        fieldglass::Resampling::Nearest,
    )
}

/// `memo.project` answers what `render::project` answers, to the bit.
fn assert_projects_as_fresh(
    memo: &WarpMemo,
    geometry: &Arc<GridGeometry>,
    field: &Field,
    o: &RenderOptions,
) -> Projected {
    let values = cells(field);
    let memoized = memo
        .project(geometry, &on(field, geometry), &values, o)
        .expect("the memo projects");
    let fresh = project(&field.source(), &values, o).expect("a fresh warp");
    assert_eq!(
        (memoized.width, memoized.height, &memoized.bounds),
        (fresh.width, fresh.height, &fresh.bounds),
        "{} under {o:?}",
        field.georef.label
    );
    // Compared whole but not printed: a raster of either is too long to read.
    assert!(memoized.mask == fresh.mask, "the mask under {o:?}");
    let bits = |p: &Projected| p.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert!(
        bits(&memoized) == bits(&fresh),
        "the warped values under {o:?}"
    );
    assert_eq!(memoized.summary, fresh.summary);
    memoized
}

/// The color controls the panel offers, each on its own and together: none
/// of them is read before the paint.
fn color_changes(projection: &str) -> Vec<RenderOptions> {
    let mut out = Vec::new();
    let mut o = options(projection);
    o = o.with_colormap(fieldglass::ColormapChoice::Named("turbo".into()));
    out.push(o.clone());
    o.reverse_colormap = Some(true);
    out.push(o.clone());
    o.scale_mode = fieldglass::ScaleMode::Log10;
    o.range_min = Some(0.01);
    out.push(o.clone());
    o.scale_mode = fieldglass::ScaleMode::Linear;
    o.range_min = Some(0.1);
    o.range_max = Some(0.6);
    out.push(o.clone());
    o.range_min = None;
    o.range_max = None;
    o.range_center = Some(0.5);
    out.push(o);
    out
}

#[test]
fn a_color_change_on_a_curvilinear_grid_warps_once() {
    let fields = rtofs_fields();
    let field = &fields[0];
    assert_eq!(field.georef.label, "curvilinear", "a lookup grid");
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();

    let first = assert_projects_as_fresh(&memo, &geometry, field, &options("equirectangular"));
    assert!(first.mask.contains(&1), "the warp paints the field");
    assert_eq!(memo.plans_made(), 1, "the first draw plans");
    for o in color_changes("equirectangular") {
        assert_projects_as_fresh(&memo, &geometry, field, &o);
    }
    assert_eq!(memo.plans_made(), 1, "no color change warps again");
}

#[test]
fn another_field_on_the_same_grid_warps_once() {
    let fields = rtofs_fields();
    assert!(fields.len() >= 3, "three ice fields on one mesh");
    let geometry = Arc::new(fields[0].georef.geometry.clone());
    let memo = WarpMemo::new();
    for field in &fields {
        // Each field's own geometry is equal to the shared one, as every field
        // of an RTOFS file is on one mesh; the memo serves them all from it.
        assert_eq!(field.georef.geometry, *geometry);
        assert_projects_as_fresh(&memo, &geometry, field, &options("mollweide"));
    }
    assert_eq!(
        memo.plans_made(),
        1,
        "a change of field on one grid samples the same plan"
    );
}

#[test]
fn a_fresh_geometry_equal_to_the_kept_one_reuses_its_plan() {
    // `Session` hands a GRIB message's geometry over by value, so a host that
    // wraps it on each draw shares no pointer with the last: the memo compares
    // the grids themselves.
    let session = Session::open(LAMBERT.to_vec()).expect("the fixture opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("message 0 decodes");
    let memo = WarpMemo::new();
    let o = options("equirectangular");
    assert_projects_as_fresh(&memo, &Arc::new(field.georef.geometry.clone()), &field, &o);
    for c in color_changes("equirectangular") {
        assert_projects_as_fresh(&memo, &Arc::new(field.georef.geometry.clone()), &field, &c);
    }
    assert_eq!(memo.plans_made(), 1);
}

#[test]
fn what_the_warp_depends_on_makes_a_new_plan() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    let mut made = 0;
    let mut expect_new_plan = |o: &RenderOptions, why: &str| {
        assert_projects_as_fresh(&memo, &geometry, field, o);
        made += 1;
        assert_eq!(memo.plans_made(), made, "{why} plans again");
    };

    expect_new_plan(&options("equirectangular"), "the first draw");
    expect_new_plan(&options("web_mercator"), "another target");
    let mut moved = options("mollweide");
    expect_new_plan(&moved, "a world target");
    moved.center_lon = Some(120.0);
    expect_new_plan(&moved, "a new central meridian");
    let mut window = options("equirectangular");
    window.bounds_lat_min = Some(60.0);
    window.bounds_lat_max = Some(80.0);
    window.bounds_lon_min = Some(-100.0);
    window.bounds_lon_max = Some(-40.0);
    expect_new_plan(&window, "a manual window");
    window.width = Some(300);
    window.height = Some(100);
    expect_new_plan(&window, "a named output size");

    // A lookup grid samples nearest whatever is asked, so asking for bilinear
    // is the same warp, and is served from the same plan.
    let mut bilinear = window.clone();
    bilinear.resampling = fieldglass::Resampling::Bilinear;
    assert_projects_as_fresh(&memo, &geometry, field, &bilinear);
    assert_eq!(
        memo.plans_made(),
        made,
        "bilinear on a lookup grid is nearest"
    );
}

#[test]
fn a_refused_window_keeps_the_plan_it_found() {
    // A Web Mercator band entirely poleward of its renderable range is
    // refused while the target is built. The refusal must not cost the plan
    // already held: going back to the earlier window is then free (#1278).
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    let original = options("web_mercator");
    assert_projects_as_fresh(&memo, &geometry, field, &original);
    assert_eq!(memo.plans_made(), 1);

    let mut polar = options("web_mercator");
    polar.bounds_lat_min = Some(86.0);
    polar.bounds_lat_max = Some(89.0);
    polar.bounds_lon_min = Some(-100.0);
    polar.bounds_lon_max = Some(-40.0);
    let values = cells(field);
    memo.project(&geometry, &on(field, &geometry), &values, &polar)
        .expect_err("a band outside the Web Mercator range is refused");
    assert_eq!(memo.plans_made(), 1, "a refusal plans nothing");

    assert_projects_as_fresh(&memo, &geometry, field, &original);
    assert_eq!(
        memo.plans_made(),
        1,
        "the plan survived the refused request"
    );
}

#[test]
fn bilinear_on_a_grid_that_blends_makes_a_new_plan() {
    let session = Session::open(LAMBERT.to_vec()).expect("the fixture opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("message 0 decodes");
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    let mut o = options("equirectangular");
    assert_projects_as_fresh(&memo, &geometry, &field, &o);
    o.resampling = fieldglass::Resampling::Bilinear;
    assert_projects_as_fresh(&memo, &geometry, &field, &o);
    assert_eq!(
        memo.plans_made(),
        2,
        "a blend reads other cells than nearest"
    );
    o = o.with_colormap(fieldglass::ColormapChoice::Named("plasma".into()));
    assert_projects_as_fresh(&memo, &geometry, &field, &o);
    assert_eq!(
        memo.plans_made(),
        2,
        "and a color change on it warps no more"
    );
}

#[test]
fn another_grid_makes_a_new_plan() {
    let fields = rtofs_fields();
    let rtofs = &fields[0];
    let session = Session::open(LAMBERT.to_vec()).expect("the fixture opens");
    let lambert = session
        .decode(0, &DecodeOptions::default())
        .expect("message 0 decodes");
    let memo = WarpMemo::new();
    let o = options("equirectangular");
    assert_projects_as_fresh(&memo, &Arc::new(rtofs.georef.geometry.clone()), rtofs, &o);
    assert_projects_as_fresh(
        &memo,
        &Arc::new(lambert.georef.geometry.clone()),
        &lambert,
        &o,
    );
    assert_projects_as_fresh(&memo, &Arc::new(rtofs.georef.geometry.clone()), rtofs, &o);
    assert_eq!(memo.plans_made(), 3, "each change of grid plans");
}

#[test]
fn a_source_not_on_the_given_geometry_is_projected_without_the_memo() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let session = Session::open(LAMBERT.to_vec()).expect("the fixture opens");
    let other = Arc::new(
        session
            .decode(0, &DecodeOptions::default())
            .expect("message 0 decodes")
            .georef
            .geometry,
    );
    let memo = WarpMemo::new();
    let values = cells(field);
    let o = options("equirectangular");
    // The source reads its own geometry; the one handed over is another grid.
    let answered = memo
        .project(&other, &field.source(), &values, &o)
        .expect("projects");
    assert_eq!(
        answered,
        project(&field.source(), &values, &o).expect("fresh")
    );
    assert_eq!(memo.plans_made(), 0, "nothing was kept for the wrong grid");
}

#[test]
fn the_source_view_needs_no_plan() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    assert_projects_as_fresh(&memo, &geometry, field, &options("source"));
    assert_eq!(memo.plans_made(), 0);
}

#[test]
fn values_of_the_wrong_length_are_refused_as_project_refuses_them() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    let short = vec![Some(1.0); 4];
    let o = options("equirectangular");
    let memoized = memo
        .project(&geometry, &on(field, &geometry), &short, &o)
        .expect_err("too few values");
    let fresh = project(&field.source(), &short, &o).expect_err("too few values");
    assert_eq!(memoized.message(), fresh.message());
    assert_eq!(memo.plans_made(), 0);
}

#[test]
fn a_plan_past_the_budget_keeps_the_plan_before_it() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let o = options("equirectangular");
    let fresh = project(&field.source(), &cells(field), &o).expect("a fresh warp");
    let bytes = u64::from(fresh.width) * u64::from(fresh.height) * 4;

    // Room for the default raster and no more.
    let memo = WarpMemo::with_max_plan_bytes(bytes);
    assert_projects_as_fresh(&memo, &geometry, field, &o);
    assert_eq!(memo.plans_made(), 1);

    // A named size twice as wide plans past the budget: it runs unmemoized.
    let mut big = o.clone();
    big.width = Some(fresh.width * 2);
    big.height = Some(fresh.height);
    assert_projects_as_fresh(&memo, &geometry, field, &big);
    assert_eq!(memo.plans_made(), 1, "the oversize plan is not made");

    assert_projects_as_fresh(&memo, &geometry, field, &o);
    assert_eq!(
        memo.plans_made(),
        1,
        "the kept plan still serves the original options"
    );
}

#[test]
fn a_plan_past_the_budget_is_not_kept() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let o = options("equirectangular");

    // The fixture's raster is floored to 720 pixels on its long edge, and its
    // plan keeps one `u32` a pixel.
    let fresh = project(&field.source(), &cells(field), &o).expect("a fresh warp");
    let bytes = u64::from(fresh.width) * u64::from(fresh.height) * 4;

    let at_budget = WarpMemo::with_max_plan_bytes(bytes);
    assert_projects_as_fresh(&at_budget, &geometry, field, &o);
    assert_projects_as_fresh(
        &at_budget,
        &geometry,
        field,
        &color_changes("equirectangular")[0],
    );
    assert_eq!(
        at_budget.plans_made(),
        1,
        "a plan of exactly the budget is kept"
    );

    let under = WarpMemo::with_max_plan_bytes(bytes - 1);
    assert_projects_as_fresh(&under, &geometry, field, &o);
    assert_projects_as_fresh(
        &under,
        &geometry,
        field,
        &color_changes("equirectangular")[0],
    );
    assert_eq!(
        under.plans_made(),
        0,
        "a plan past the budget is never made"
    );

    assert_eq!(WarpMemo::MAX_PLAN_BYTES, 256 << 20);
}

/// `geometry` with the centers at `fill` left as fill values (NaN), the way a
/// swath granule or a masked ocean coordinate arrives.
fn with_fill_value_centers(geometry: &GridGeometry, fill: &[usize]) -> GridGeometry {
    let GridGeometry::Lookup(index) = geometry else {
        panic!("a lookup grid");
    };
    let (ni, nj) = index.dims();
    let (mut lats, mut lons) = (Vec::new(), Vec::new());
    for j in 0..nj {
        for i in 0..ni {
            let (lat, lon) = index.center(i, j).unwrap_or((f64::NAN, f64::NAN));
            lats.push(lat);
            lons.push(lon);
        }
    }
    for &k in fill {
        lats[k] = f64::NAN;
        lons[k] = f64::NAN;
    }
    GridGeometry::Lookup(
        fieldglass_core::SpatialIndex::new(ni, nj, &lats, &lons).expect("finite centers remain"),
    )
}

#[test]
fn a_curvilinear_grid_with_fill_value_centers_warps_once_from_fresh_copies() {
    // `NaN != NaN`, so such a grid does not equal a copy of itself. A host that
    // hands a fresh geometry on every draw (the Zarr handle before it kept its
    // slices) used to plan again, about five seconds on RTOFS, on every color
    // change (#1273). The grids compare by fingerprint instead.
    let fields = rtofs_fields();
    let field = &fields[0];
    let grid = with_fill_value_centers(&field.georef.geometry, &[0, 7, 1234]);
    assert_ne!(grid, grid.clone(), "the grid is not equal to its own copy");

    let memo = WarpMemo::new();
    let draw = |o: &RenderOptions| {
        let geometry = Arc::new(grid.clone());
        let values = cells(field);
        let memoized = memo
            .project(&geometry, &on(field, &geometry), &values, o)
            .expect("the memo projects");
        let fresh = project(&on(field, &geometry), &values, o).expect("a fresh warp");
        assert_eq!(memoized, fresh, "under {o:?}");
    };
    draw(&options("equirectangular"));
    assert_eq!(memo.plans_made(), 1);
    for o in color_changes("equirectangular") {
        draw(&o);
    }
    assert_eq!(
        memo.plans_made(),
        1,
        "no color change plans again on a copy of the same grid"
    );

    // A different grid is still told apart: one more center left as a fill.
    let other = Arc::new(with_fill_value_centers(&grid, &[2000]));
    memo.project(
        &other,
        &on(field, &other),
        &cells(field),
        &options("equirectangular"),
    )
    .expect("the memo projects");
    assert_eq!(memo.plans_made(), 2, "another grid plans");
}

#[test]
fn a_new_orthographic_center_latitude_or_polar_hemisphere_makes_a_new_plan() {
    // The key is the resolved target, so a change of only `lat0` or only
    // `south_pole` must not be served from the plan before it (#1233 review).
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    let mut made = 0;
    let mut expect_new_plan = |o: &RenderOptions, why: &str| {
        assert_projects_as_fresh(&memo, &geometry, field, o);
        made += 1;
        assert_eq!(memo.plans_made(), made, "{why} plans again");
    };

    let mut ortho = options("orthographic");
    ortho.center_lat = Some(40.0);
    ortho.center_lon = Some(-30.0);
    expect_new_plan(&ortho, "the first orthographic draw");
    ortho.center_lat = Some(60.0);
    expect_new_plan(&ortho, "a new center latitude alone");

    let mut polar = options("polar_stereographic");
    polar.projection_preset = Some("north".parse().expect("a preset"));
    expect_new_plan(&polar, "a polar target");
    polar.projection_preset = Some("south".parse().expect("a preset"));
    expect_new_plan(&polar, "the other pole alone");

    // And a color change on the last one is free.
    polar = polar.with_colormap(fieldglass::ColormapChoice::Named("turbo".into()));
    assert_projects_as_fresh(&memo, &geometry, field, &polar);
    assert_eq!(memo.plans_made(), made, "a color change plans nothing");
}

// ---------------------------------------------------------------------------
// Probing with no draw (#1370)
// ---------------------------------------------------------------------------

/// Pixels spread over a `w × h` raster, two corners, and two past its edges.
fn probe_pixels(w: u32, h: u32) -> Vec<(u32, u32)> {
    let mut pixels = vec![(0, 0), (w - 1, h - 1), (w, 0), (0, h)];
    for a in 1..6 {
        for b in 1..6 {
            pixels.push((w * a / 6, h * b / 6));
        }
    }
    pixels
}

/// `memo.probe_pixel` answers what `render::probe_pixel` answers for each of
/// `probe_pixels`, field for field, on the raster `o` draws.
fn assert_probes_as_fresh(
    memo: &WarpMemo,
    geometry: &Arc<GridGeometry>,
    field: &Field,
    o: &RenderOptions,
) {
    let values = cells(field);
    let raster = project(&field.source(), &values, o).expect("a fresh warp");
    for (px, py) in probe_pixels(raster.width, raster.height) {
        let memoized = memo
            .probe_pixel(geometry, &on(field, geometry), &values, o, px, py)
            .expect("the memo probes");
        let fresh = probe_pixel(&field.source(), &values, o, px, py).expect("a fresh probe");
        assert_eq!(memoized, fresh, "({px}, {py}) under {o:?}");
    }
}

#[test]
fn a_probe_with_no_draw_builds_the_target_once() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    let o = options("equirectangular");
    assert_probes_as_fresh(&memo, &geometry, field, &o);
    assert_eq!(
        memo.targets_built(),
        1,
        "every probe after the first reads the kept target"
    );
    assert_eq!(
        (memo.plans_made(), memo.probes_served()),
        (0, 0),
        "a probe makes no plan, and there is none to read"
    );

    // What is painted after the warp, the field on the grid and the flip
    // change no target.
    for c in color_changes("equirectangular") {
        assert_probes_as_fresh(&memo, &geometry, field, &c);
    }
    for other in &fields[1..] {
        assert_probes_as_fresh(&memo, &geometry, other, &o);
    }
    let mut flipped = o.clone();
    flipped.orientation = fieldglass::Orientation::Flipped;
    assert_probes_as_fresh(&memo, &geometry, field, &flipped);
    assert_eq!(memo.targets_built(), 1);

    // A draw then makes the plan, and the probe reads it, not the target.
    assert_projects_as_fresh(&memo, &geometry, field, &o);
    let served = memo.probes_served();
    assert_probes_as_fresh(&memo, &geometry, field, &o);
    assert!(memo.probes_served() > served, "the plan serves the probe");
    assert_eq!(memo.targets_built(), 1, "and no target is built");
}

#[test]
fn what_the_warp_depends_on_builds_a_new_probe_target() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    let mut built = 0;
    let mut expect_new_target = |o: &RenderOptions, why: &str| {
        assert_probes_as_fresh(&memo, &geometry, field, o);
        built += 1;
        assert_eq!(memo.targets_built(), built, "{why} builds again");
    };

    expect_new_target(&options("equirectangular"), "the first probe");
    expect_new_target(&options("web_mercator"), "another target");
    let mut moved = options("mollweide");
    expect_new_target(&moved, "a world target");
    moved.center_lon = Some(120.0);
    expect_new_target(&moved, "a new central meridian");
    let mut ortho = options("orthographic");
    ortho.center_lat = Some(40.0);
    expect_new_target(&ortho, "an orthographic target");
    ortho.center_lat = Some(60.0);
    expect_new_target(&ortho, "a new center latitude alone");
    let mut polar = options("polar_stereographic");
    polar.projection_preset = Some("north".parse().expect("a preset"));
    expect_new_target(&polar, "a polar target");
    polar.projection_preset = Some("south".parse().expect("a preset"));
    expect_new_target(&polar, "the other pole alone");
    let mut window = options("equirectangular");
    window.bounds_lat_min = Some(60.0);
    window.bounds_lat_max = Some(80.0);
    window.bounds_lon_min = Some(-100.0);
    window.bounds_lon_max = Some(-40.0);
    expect_new_target(&window, "a manual window");
    window.width = Some(300);
    window.height = Some(100);
    expect_new_target(&window, "a named output size");

    // A lookup grid samples nearest whatever is asked: the same key.
    let mut bilinear = window.clone();
    bilinear.resampling = fieldglass::Resampling::Bilinear;
    assert_probes_as_fresh(&memo, &geometry, field, &bilinear);
    assert_eq!(memo.targets_built(), built, "bilinear on a lookup grid");

    // The source view builds no target.
    assert_probes_as_fresh(&memo, &geometry, field, &options("source"));
    assert_eq!(memo.targets_built(), built);
}

#[test]
fn another_grid_or_a_blend_builds_a_new_probe_target() {
    let fields = rtofs_fields();
    let rtofs = &fields[0];
    let session = Session::open(LAMBERT.to_vec()).expect("the fixture opens");
    let lambert = session
        .decode(0, &DecodeOptions::default())
        .expect("message 0 decodes");
    let memo = WarpMemo::new();
    let mut o = options("equirectangular");
    let rtofs_grid = Arc::new(rtofs.georef.geometry.clone());
    assert_probes_as_fresh(&memo, &rtofs_grid, rtofs, &o);
    // A GRIB message's geometry arrives afresh on every call, and compares
    // equal: one target serves every copy.
    for _ in 0..2 {
        assert_probes_as_fresh(
            &memo,
            &Arc::new(lambert.georef.geometry.clone()),
            &lambert,
            &o,
        );
    }
    assert_eq!(memo.targets_built(), 2, "another grid builds again");
    o.resampling = fieldglass::Resampling::Bilinear;
    assert_probes_as_fresh(
        &memo,
        &Arc::new(lambert.georef.geometry.clone()),
        &lambert,
        &o,
    );
    assert_eq!(
        memo.targets_built(),
        3,
        "a blend on a grid that blends is another key"
    );
    assert_probes_as_fresh(&memo, &rtofs_grid, rtofs, &options("equirectangular"));
    assert_eq!(memo.targets_built(), 4, "and back to the first grid");
    assert_eq!(memo.plans_made(), 0);
}

#[test]
fn a_refused_probe_keeps_the_probe_target_it_found() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    let o = options("web_mercator");
    assert_probes_as_fresh(&memo, &geometry, field, &o);

    let mut polar = options("web_mercator");
    polar.bounds_lat_min = Some(86.0);
    polar.bounds_lat_max = Some(89.0);
    polar.bounds_lon_min = Some(-100.0);
    polar.bounds_lon_max = Some(-40.0);
    let values = cells(field);
    let memoized = memo
        .probe_pixel(&geometry, &on(field, &geometry), &values, &polar, 0, 0)
        .expect_err("a band outside the Web Mercator range is refused");
    let fresh = probe_pixel(&field.source(), &values, &polar, 0, 0).expect_err("refused");
    assert_eq!(memoized.message(), fresh.message());
    assert_eq!(memo.targets_built(), 1, "a refusal builds nothing");

    assert_probes_as_fresh(&memo, &geometry, field, &o);
    assert_eq!(memo.targets_built(), 1, "the kept target still serves");
}

#[test]
fn a_probe_of_a_source_not_on_the_given_geometry_keeps_nothing() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let session = Session::open(LAMBERT.to_vec()).expect("the fixture opens");
    let other = Arc::new(
        session
            .decode(0, &DecodeOptions::default())
            .expect("message 0 decodes")
            .georef
            .geometry,
    );
    let memo = WarpMemo::new();
    let values = cells(field);
    let o = options("equirectangular");
    for (px, py) in [(0, 0), (100, 100), (300, 200)] {
        assert_eq!(
            memo.probe_pixel(&other, &field.source(), &values, &o, px, py)
                .expect("probes"),
            probe_pixel(&field.source(), &values, &o, px, py).expect("probes"),
        );
    }
    assert_eq!(memo.targets_built(), 0, "nothing kept for the wrong grid");
}

#[test]
fn a_probe_target_on_the_drawn_grid_keeps_no_second_copy_of_it() {
    // A GRIB handle hands over a fresh geometry on every call. A probe target
    // on the grid the kept plan was drawn on holds the plan's copy, so the
    // memo never keeps the grid twice.
    let session = Session::open(LAMBERT.to_vec()).expect("the fixture opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("message 0 decodes");
    let memo = WarpMemo::new();
    assert_projects_as_fresh(
        &memo,
        &Arc::new(field.georef.geometry.clone()),
        &field,
        &options("equirectangular"),
    );
    let copy = Arc::new(field.georef.geometry.clone());
    assert_probes_as_fresh(&memo, &copy, &field, &options("mollweide"));
    assert_eq!(memo.targets_built(), 1);
    assert_eq!(Arc::strong_count(&copy), 1, "the memo kept the plan's copy");

    // On a grid no plan is drawn on, the target keeps the one it was given.
    let memo = WarpMemo::new();
    let copy = Arc::new(field.georef.geometry.clone());
    assert_probes_as_fresh(&memo, &copy, &field, &options("mollweide"));
    assert_eq!(Arc::strong_count(&copy), 2);
}

// ---------------------------------------------------------------------------
// Overlays, contours and arrows (#1382)
// ---------------------------------------------------------------------------

/// A few meridians and parallels across the RTOFS window and the seam.
fn lines() -> (Vec<f64>, Vec<u32>) {
    let (mut latlon, mut rings) = (Vec::new(), Vec::new());
    for lon in (-180..=180).step_by(45) {
        for lat in 40..=90 {
            latlon.extend_from_slice(&[f64::from(lat), f64::from(lon)]);
        }
        rings.push(51);
    }
    for lat in [50, 65, 80] {
        for lon in -180..=180 {
            latlon.extend_from_slice(&[f64::from(lat), f64::from(lon)]);
        }
        rings.push(361);
    }
    (latlon, rings)
}

/// Vertices as their bits, so a run is compared to the bit.
fn bits(xy: &[f64]) -> Vec<u64> {
    xy.iter().map(|v| v.to_bits()).collect()
}

/// `memo`'s overlay, contours and arrows of `field` under `o` are the free
/// functions' answers, to the bit.
fn assert_overlays_as_fresh(
    memo: &WarpMemo,
    geometry: &Arc<GridGeometry>,
    field: &Field,
    o: &RenderOptions,
) {
    use fieldglass::render::{VectorOptions, overlay_polylines, vector_polylines};
    let (latlon, rings) = lines();
    let source = on(field, geometry);
    let kept = memo
        .overlay_polylines(geometry, &source, o, &latlon, &rings)
        .expect("the memo projects");
    let fresh = overlay_polylines(&field.source(), o, &latlon, &rings).expect("projects");
    assert!(!fresh.xy.is_empty(), "under {o:?} the lines are drawn");
    assert_eq!(
        (bits(&kept.xy), &kept.seg_lengths),
        (bits(&fresh.xy), &fresh.seg_lengths),
        "the overlay under {o:?}"
    );

    let values = cells(field);
    #[cfg(feature = "analysis")]
    {
        let kept = memo
            .contour_polylines(geometry, &source, &values, o, None)
            .expect("the memo contours");
        let fresh = fieldglass::render::contour_polylines(&field.source(), &values, o, None)
            .expect("contours");
        assert_eq!(
            (bits(&kept.xy), &kept.seg_lengths),
            (bits(&fresh.xy), &fresh.seg_lengths),
            "the contours under {o:?}"
        );
    }

    let vectors = VectorOptions::new();
    let kept = memo
        .vector_polylines(
            geometry,
            (&source, &values),
            (&source, &values),
            o,
            &vectors,
        )
        .expect("the memo draws arrows");
    let fresh = vector_polylines(
        &field.source(),
        &values,
        &field.source(),
        &values,
        o,
        &vectors,
    )
    .expect("arrows");
    assert_eq!(
        (
            bits(&kept.runs.xy),
            &kept.runs.seg_lengths,
            kept.reference_speed.map(f64::to_bits),
            kept.reference_length.map(f64::to_bits),
        ),
        (
            bits(&fresh.runs.xy),
            &fresh.runs.seg_lengths,
            fresh.reference_speed.map(f64::to_bits),
            fresh.reference_length.map(f64::to_bits),
        ),
        "the arrows under {o:?}"
    );
}

#[test]
fn an_overlay_with_no_draw_builds_the_target_once() {
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let memo = WarpMemo::new();
    let o = options("equirectangular");
    for _ in 0..3 {
        assert_overlays_as_fresh(&memo, &geometry, field, &o);
    }
    for c in color_changes("equirectangular") {
        assert_overlays_as_fresh(&memo, &geometry, field, &c);
    }
    assert_probes_as_fresh(&memo, &geometry, field, &o);
    assert_eq!(
        (memo.targets_built(), memo.plans_made()),
        (1, 0),
        "one target serves every overlay and the probe, and no plan is made"
    );

    // Another target builds one, and a draw's plan then serves in its place.
    assert_overlays_as_fresh(&memo, &geometry, field, &options("mollweide"));
    assert_eq!(memo.targets_built(), 2);
    assert_projects_as_fresh(&memo, &geometry, field, &o);
    assert_overlays_as_fresh(&memo, &geometry, field, &o);
    assert_eq!(memo.targets_built(), 2, "the plan's target serves");
}

#[test]
fn an_overlay_of_a_source_not_on_the_given_geometry_keeps_nothing() {
    let fields = rtofs_fields();
    let session = Session::open(LAMBERT.to_vec()).expect("the fixture opens");
    let other = Arc::new(
        session
            .decode(0, &DecodeOptions::default())
            .expect("message 0 decodes")
            .georef
            .geometry,
    );
    let memo = WarpMemo::new();
    let (latlon, rings) = lines();
    let o = options("equirectangular");
    let field = &fields[0];
    let kept = memo
        .overlay_polylines(&other, &field.source(), &o, &latlon, &rings)
        .expect("projects");
    let fresh = fieldglass::render::overlay_polylines(&field.source(), &o, &latlon, &rings)
        .expect("projects");
    assert_eq!(
        (bits(&kept.xy), &kept.seg_lengths),
        (bits(&fresh.xy), &fresh.seg_lengths)
    );
    assert_eq!(memo.targets_built(), 0, "nothing kept for the wrong grid");
}

/// The pixels `mask` leaves out on the domain `everywhere`, the mask of the
/// same warp of a field with a value in every cell.
fn off_mask_on_domain(everywhere: &[u8], mask: &[u8]) -> usize {
    everywhere
        .iter()
        .zip(mask)
        .filter(|&(&d, &m)| d != 0 && m == 0)
        .count()
}

#[test]
fn no_data_pixels_are_counted_against_a_kept_domain() {
    // The pixels a draw shows no data on because the field has none there
    // (#1064): left out of its mask, but on the grid's domain, which is what
    // a field with a value in every cell paints. The pixels off the grid or
    // off a projection's disc are not counted.
    let fields = rtofs_fields();
    let field = &fields[0];
    let geometry = Arc::new(field.georef.geometry.clone());
    let o = options("mollweide");
    let source = on(field, &geometry);
    let full = vec![Some(0.0); field.mask.len()];
    let everywhere = project(&field.source(), &full, &o)
        .expect("a fresh warp")
        .mask;
    let mut holed = cells(field);
    let ni = field.source().ni as usize;
    holed.iter_mut().take(ni * 20).for_each(|v| *v = None);
    let with_hole = project(&field.source(), &holed, &o)
        .expect("a fresh warp")
        .mask;
    // Three masks to count against: nothing painted, the whole field, and the
    // field with its first rows masked.
    let none = vec![0u8; everywhere.len()];
    let expected = [
        off_mask_on_domain(&everywhere, &none),
        0,
        off_mask_on_domain(&everywhere, &with_hole),
    ];
    assert!(
        expected[0] > 0 && expected[0] < everywhere.len(),
        "the disc's edge is off the domain"
    );
    assert!(expected[2] > 0, "the masked rows show no data");
    let counts = |memo: &WarpMemo| {
        [&none, &everywhere, &with_hole].map(|mask| {
            memo.no_data_pixels(&geometry, &source, &o, mask)
                .expect("parses")
                .expect("a warp counts")
        })
    };

    let memo = WarpMemo::new();
    // Before any draw it is counted against a projection of its own, and
    // makes no plan.
    assert_eq!(counts(&memo), expected, "before a plan");
    assert_eq!(memo.plans_made(), 0);
    assert_projects_as_fresh(&memo, &geometry, field, &o);
    assert_eq!(counts(&memo), expected, "off the kept plan");
    // A repaint makes no plan and counts the same.
    assert_projects_as_fresh(&memo, &geometry, field, &color_changes("mollweide")[0]);
    assert_eq!(counts(&memo), expected, "after a repaint");
    assert_eq!(memo.plans_made(), 1);
    // A pixel past the raster's end is not counted.
    let longer = [none.as_slice(), &[0, 0, 0]].concat();
    assert_eq!(
        memo.no_data_pixels(&geometry, &source, &o, &longer)
            .expect("parses"),
        Some(expected[0])
    );
    // The source view and a source on another grid have none.
    assert_eq!(
        memo.no_data_pixels(&geometry, &source, &options("source"), &none)
            .expect("parses"),
        None
    );
    let other = Arc::new(fields[0].georef.geometry.clone());
    let elsewhere = field.source();
    let unplaced = fieldglass_core::GridGeometry::Unsupported {
        label: "test".to_string(),
        declared: None,
    };
    let mut off = elsewhere.clone();
    off.geometry = Ok(&unplaced);
    assert_eq!(
        memo.no_data_pixels(&other, &off, &o, &none)
            .expect("parses"),
        None
    );

    // Over the plan budget no plan is kept, but the domain is, which
    // `a_kept_domain_is_made_once` in the crate's unit tests holds to one
    // projection.
    let tight = WarpMemo::with_max_plan_bytes(0);
    assert_eq!(counts(&tight), expected, "over the budget");
    assert_eq!(counts(&tight), expected, "over the budget, again");
    assert_eq!(tight.plans_made(), 0, "no plan over the budget");
}

/// A reduced Gaussian grid, N32: 6114 points the file stores, widened to the
/// 128 × 64 raster the warp reads.
#[cfg(feature = "grib1")]
const REDUCED_GG: &[u8] =
    include_bytes!("../../fieldglass-grib1/tests/fixtures/reduced_gg_n32_smooth.grib1");

#[cfg(feature = "grib1")]
#[test]
fn a_reduced_grid_counts_no_data_against_its_widened_raster() {
    // The domain is what a field with a value in every one of the `ni × nj`
    // cells the warp reads paints, not one sized by the points the file
    // stores (#2167). A list of 6114 values was refused against the 8192
    // cells of an unsized target, and was read short by a box target the
    // caller sized, which lost every cell past index 6114.
    let session = Session::open(REDUCED_GG.to_vec()).expect("the fixture opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("message 0 decodes");
    let source = field.source();
    let (ni, nj) = (source.ni as usize, source.nj as usize);
    let stored: usize = source
        .points_per_row
        .expect("a reduced grid")
        .iter()
        .map(|&n| n as usize)
        .sum();
    assert_eq!((ni, nj, stored), (128, 64, 6114), "N32, widened");
    assert_eq!(field.mask.len(), ni * nj, "the values arrive widened");
    let geometry = Arc::new(field.georef.geometry.clone());
    let placed = on(&field, &geometry);
    let full = vec![Some(0.0); ni * nj];

    let mut boxed = options("equirectangular");
    boxed.width = Some(96);
    boxed.height = Some(48);
    for (name, o) in [("mollweide", options("mollweide")), ("sized box", boxed)] {
        let everywhere = project(&source, &full, &o).expect("a fresh warp").mask;
        let none = vec![0u8; everywhere.len()];
        let expected = off_mask_on_domain(&everywhere, &none);
        assert!(expected > 0, "{name}: the grid paints");
        let count = |memo: &WarpMemo| {
            memo.no_data_pixels(&geometry, &placed, &o, &none)
                .expect("counts")
                .expect("a warp counts")
        };
        // Before any draw, counted against a projection of its own.
        assert_eq!(count(&WarpMemo::new()), expected, "{name}: before a draw");
        // After a draw over the plan budget no plan is kept: the same count.
        let tight = WarpMemo::with_max_plan_bytes(0);
        assert_projects_as_fresh(&tight, &geometry, &field, &o);
        assert_eq!(count(&tight), expected, "{name}: over the budget");
        assert_eq!(tight.plans_made(), 0, "{name}: no plan over the budget");
        // Read off a kept plan, the same again.
        let memo = WarpMemo::new();
        assert_projects_as_fresh(&memo, &geometry, &field, &o);
        assert_eq!(count(&memo), expected, "{name}: off the kept plan");
    }
}

#[cfg(feature = "grib1")]
#[test]
fn a_canceled_domain_is_not_kept() {
    // A canceled warp stops partway with a short mask (#1527). The count
    // fails as canceled rather than keep that mask as the domain, which every
    // later count with the same key would read and undercount (#2167).
    use fieldglass_core::cancel::{self, CancelFlag};
    let session = Session::open(REDUCED_GG.to_vec()).expect("the fixture opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("message 0 decodes");
    let source = field.source();
    let geometry = Arc::new(field.georef.geometry.clone());
    let placed = on(&field, &geometry);
    let o = options("mollweide");
    let full = vec![Some(0.0); field.mask.len()];
    let everywhere = project(&source, &full, &o).expect("a fresh warp").mask;
    let zeros = vec![0u8; everywhere.len()];
    let domain_size = off_mask_on_domain(&everywhere, &zeros);
    assert!(domain_size > 0, "the grid paints");

    let memo = WarpMemo::new();
    let flag = CancelFlag::new();
    flag.cancel();
    let r = cancel::scope(&flag, || {
        memo.no_data_pixels(&geometry, &placed, &o, &zeros)
    });
    assert!(
        matches!(r, Err(fieldglass::Error::Canceled)),
        "a canceled count fails as canceled: {r:?}"
    );
    assert_eq!(
        memo.no_data_pixels(&geometry, &placed, &o, &zeros)
            .expect("counts")
            .expect("a warp counts"),
        domain_size,
        "the next count makes the whole domain"
    );
}

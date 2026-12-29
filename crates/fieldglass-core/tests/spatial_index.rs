//! The lookup seam, checked against brute force.
//!
//! A k-d tree is an optimization of "compare against every cell", so the
//! reference is that comparison, run over grids chosen for the cases where a
//! lat/lon-space search would go wrong: the antimeridian, the poles, and a fold
//! where index-adjacent cells are far apart on the ground.

use fieldglass_core::projection::{GridGeometry, GridIndex, GridResampling, LonLatBox};
use fieldglass_core::spatial_index::SpatialIndex;

/// Great-circle angle between two `(lat, lon)` pairs, in radians. The metric
/// the index claims to minimize.
fn central_angle(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat1, lon1) = (a.0.to_radians(), a.1.to_radians());
    let (lat2, lon2) = (b.0.to_radians(), b.1.to_radians());
    let d =
        (lat1.sin() * lat2.sin() + lat1.cos() * lat2.cos() * (lon1 - lon2).cos()).clamp(-1.0, 1.0);
    d.acos()
}

/// The reference implementation: the nearest center by great-circle distance,
/// found by looking at all of them.
fn brute_force(lats: &[f64], lons: &[f64], q: (f64, f64)) -> usize {
    (0..lats.len())
        .filter(|&k| lats[k].is_finite())
        .min_by(|&a, &b| {
            central_angle((lats[a], lons[a]), q)
                .partial_cmp(&central_angle((lats[b], lons[b]), q))
                .expect("angles are finite")
        })
        .expect("at least one finite center")
}

/// A regular lat/lon lattice, but handed over as a bare list of centers so the
/// index cannot exploit its regularity.
fn lattice(ni: u32, nj: u32, lat: (f64, f64), lon: (f64, f64)) -> (Vec<f64>, Vec<f64>) {
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    for j in 0..nj {
        for i in 0..ni {
            let fi = if ni > 1 {
                i as f64 / (ni - 1) as f64
            } else {
                0.0
            };
            let fj = if nj > 1 {
                j as f64 / (nj - 1) as f64
            } else {
                0.0
            };
            lats.push(lat.0 + fj * (lat.1 - lat.0));
            lons.push(lon.0 + fi * (lon.1 - lon.0));
        }
    }
    (lats, lons)
}

#[test]
fn the_tree_agrees_with_brute_force_everywhere() {
    let (ni, nj) = (40, 30);
    let (lats, lons) = lattice(ni, nj, (-60.0, 60.0), (-100.0, 100.0));
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");

    // Query points deliberately off the lattice, so the answer is a real
    // choice rather than an exact hit.
    let mut checked = 0;
    for qj in 0..29 {
        for qi in 0..39 {
            let q = (
                -59.0 + qj as f64 * (118.0 / 28.0),
                -99.0 + qi as f64 * (198.0 / 38.0),
            );
            let got = ix.nearest(q.0, q.1).expect("inside the grid");
            let cell = got.j as usize * ni as usize + got.i as usize;
            let want = brute_force(&lats, &lons, q);
            // Compare by distance, not by index: two centers can tie, and
            // either is a correct answer.
            let d_got = central_angle((lats[cell], lons[cell]), q);
            let d_want = central_angle((lats[want], lons[want]), q);
            assert!(
                (d_got - d_want).abs() < 1e-12,
                "at {q:?}: tree gave cell {cell} at {d_got} rad, brute force {want} at {d_want}"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 39 * 29);
}

/// The property the whole three-dimensional construction rests on: minimizing
/// the chord minimizes the great-circle angle, so a Euclidean tree gives the
/// geodesic answer. Asserted rather than taken on trust.
#[test]
fn nearest_by_chord_agrees_with_great_circle() {
    for k in 0..2000 {
        // A deterministic spread of angle pairs across the full range.
        let t1 = k as f64 * std::f64::consts::PI / 2000.0;
        let t2 = ((k * 7) % 2000) as f64 * std::f64::consts::PI / 2000.0;
        let (c1, c2) = (2.0 * (t1 / 2.0).sin(), 2.0 * (t2 / 2.0).sin());
        assert_eq!(
            t1.partial_cmp(&t2),
            c1.partial_cmp(&c2),
            "chord ordering diverged from angle ordering at {t1} vs {t2}"
        );
    }
}

#[test]
fn a_grid_straddling_the_antimeridian_needs_no_special_case() {
    // 170 degE to 170 degW. In lat/lon space these centers sit at both ends of
    // the number line; in three dimensions they are simply adjacent.
    let (ni, nj) = (21, 11);
    let (lats, lons) = lattice(ni, nj, (-5.0, 5.0), (170.0, 190.0));
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");

    for q in [(0.0, 179.9), (0.0, -179.9), (0.0, 180.0), (2.5, -175.0)] {
        let got = ix.nearest(q.0, q.1).expect("inside the grid");
        let cell = got.j as usize * ni as usize + got.i as usize;
        let want = brute_force(&lats, &lons, q);
        let d_got = central_angle((lats[cell], lons[cell]), q);
        let d_want = central_angle((lats[want], lons[want]), q);
        assert!(
            (d_got - d_want).abs() < 1e-12,
            "at {q:?}: {d_got} vs {d_want}"
        );
    }
}

#[test]
fn a_grid_over_the_pole_needs_no_special_case() {
    // Every center within 5 degrees of the north pole, where all meridians meet.
    let (ni, nj) = (36, 6);
    let (lats, lons) = lattice(ni, nj, (85.0, 90.0), (0.0, 350.0));
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    for q in [(89.9, 0.0), (89.9, 180.0), (90.0, 0.0), (87.0, 271.0)] {
        let got = ix.nearest(q.0, q.1).expect("inside the grid");
        let cell = got.j as usize * ni as usize + got.i as usize;
        let want = brute_force(&lats, &lons, q);
        let d_got = central_angle((lats[cell], lons[cell]), q);
        let d_want = central_angle((lats[want], lons[want]), q);
        assert!(
            (d_got - d_want).abs() < 1e-12,
            "at {q:?}: {d_got} vs {d_want}"
        );
    }
}

/// The case that makes `NearestOnly` necessary rather than tidy: a fold where
/// `(i, j)` and `(i + 1, j)` are index-adjacent but on opposite sides of the
/// globe, as a tripolar ocean grid is along its seam.
#[test]
fn index_adjacent_cells_can_be_far_apart_on_the_ground() {
    // Two columns of a folded grid: column 0 near 0 degE, column 1 near 180 degE.
    let (ni, nj) = (2, 5);
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    for j in 0..nj {
        lats.push(60.0 + j as f64);
        lons.push(0.0);
        lats.push(60.0 + j as f64);
        lons.push(180.0);
    }
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");

    // A point by column 0 must get column 0 — never something blended with the
    // cell on the far side of the fold.
    let got = ix.nearest(62.0, 0.5).expect("near column 0");
    assert_eq!((got.i, got.j), (0.0, 2.0));
    assert_eq!(
        ix.resampling(),
        GridResampling::NearestOnly,
        "a folded grid must never report Any"
    );
    // And the index is integral: there is no position-within-cell to report.
    assert_eq!(got.i.fract(), 0.0);
    assert_eq!(got.j.fract(), 0.0);
}

#[test]
fn a_point_well_outside_the_grid_is_refused() {
    // Without a cutoff every query returns some cell, and a regional grid
    // warped onto a world map paints the whole map with its edge cells.
    let (ni, nj) = (20, 20);
    let (lats, lons) = lattice(ni, nj, (40.0, 50.0), (-10.0, 10.0));
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    assert!(ix.nearest(45.0, 0.0).is_some(), "the middle is inside");
    assert!(ix.nearest(40.0, -10.0).is_some(), "a corner is inside");
    assert!(
        ix.nearest(-45.0, 0.0).is_none(),
        "the far hemisphere is not"
    );
    assert!(
        ix.nearest(45.0, 120.0).is_none(),
        "nor is another continent"
    );
}

#[test]
fn a_cell_center_the_file_left_missing_is_never_returned() {
    // NetCDF coordinate variables carry fill values. Such a cell has no
    // position, so it must not be the answer to any query — and the indices of
    // the cells around it must not shift.
    let (ni, nj) = (5, 5);
    let (mut lats, lons) = lattice(ni, nj, (0.0, 4.0), (0.0, 4.0));
    lats[12] = f64::NAN; // the center cell, (2, 2)
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    assert_eq!(ix.len(), 24, "one cell is unsearchable");
    let got = ix.nearest(2.0, 2.0).expect("something is still nearby");
    assert_ne!(
        (got.i, got.j),
        (2.0, 2.0),
        "the missing cell was returned anyway"
    );
    // A cell past the hole still reports its own index.
    let far = ix.nearest(4.0, 4.0).expect("corner");
    assert_eq!((far.i, far.j), (4.0, 4.0));
}

#[test]
fn a_malformed_grid_is_refused_rather_than_half_built() {
    let (lats, lons) = lattice(4, 4, (0.0, 3.0), (0.0, 3.0));
    assert!(
        SpatialIndex::new(4, 4, &lats[..15], &lons).is_none(),
        "short lats"
    );
    assert!(
        SpatialIndex::new(0, 4, &[], &[]).is_none(),
        "zero dimension"
    );
    assert!(
        SpatialIndex::new(2, 2, &[f64::NAN; 4], &[f64::NAN; 4]).is_none(),
        "no finite center at all"
    );
}

// The one case here that touches the wire (#641); the geometry cases
// beside it are the same with the derives off.
#[cfg(feature = "serde")]
#[test]
fn the_index_survives_a_json_round_trip() {
    // ADR-0006 wants every API type serde-derivable. Only the centers cross the
    // wire; the tree is rebuilt, so a payload cannot claim one that disagrees
    // with its own points.
    let (ni, nj) = (12, 9);
    let (lats, lons) = lattice(ni, nj, (10.0, 30.0), (-20.0, 20.0));
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    let json = serde_json::to_string(&ix).expect("serializes");
    assert!(
        !json.contains("tree"),
        "the derived tree must not be on the wire"
    );
    let back: SpatialIndex = serde_json::from_str(&json).expect("deserializes");
    assert_eq!(back.dims(), (ni, nj));
    for q in [(15.0, -5.0), (28.0, 19.0), (11.0, -19.5)] {
        assert_eq!(back.nearest(q.0, q.1), ix.nearest(q.0, q.1), "at {q:?}");
    }
}

#[test]
fn a_lookup_geometry_reports_itself_correctly() {
    let (ni, nj) = (8, 8);
    let (lats, lons) = lattice(ni, nj, (0.0, 7.0), (0.0, 7.0));
    let g = GridGeometry::Lookup(SpatialIndex::new(ni, nj, &lats, &lons).expect("builds"));
    assert_eq!(g.kind(), "lookup");
    assert_eq!(g.dims(), Some((ni, nj)));
    assert_eq!(g.resampling(), GridResampling::NearestOnly);
    // The closure a warp actually uses reaches the index.
    let at = g.inverse_at();
    assert_eq!(at(3.0, 3.0), g.inverse(3.0, 3.0));
    assert!(at(3.0, 3.0).is_some());
    // Every formula family stays `Any`, so nothing was downgraded by accident.
    assert_eq!(
        GridGeometry::Unsupported {
            label: "x".into(),
            declared: None,
        }
        .resampling(),
        GridResampling::Any
    );
}

#[test]
fn the_fingerprint_distinguishes_grids_without_reading_them_all() {
    // The render cache asks "same geometry?" on every repaint, and `==` on a
    // million-cell index compares three million floats. `fingerprint` is what a
    // cache should key on, so it has to actually separate grids that differ.
    let (ni, nj) = (16, 12);
    let (lats, lons) = lattice(ni, nj, (0.0, 11.0), (0.0, 15.0));
    let a = SpatialIndex::new(ni, nj, &lats, &lons).expect("builds");
    let b = SpatialIndex::new(ni, nj, &lats, &lons).expect("builds");
    assert_eq!(
        a.fingerprint(),
        b.fingerprint(),
        "same centers, same fingerprint"
    );
    assert_eq!(a, b, "and `==` agrees");

    // One center moved by a hair.
    let mut moved = lats.clone();
    moved[100] += 1e-9;
    let c = SpatialIndex::new(ni, nj, &moved, &lons).expect("builds");
    assert_ne!(
        a.fingerprint(),
        c.fingerprint(),
        "a moved center must not match"
    );

    // Same centers, different grid shape: the dims are part of the hash, so a
    // reshaped grid is a different grid.
    let d = SpatialIndex::new(nj, ni, &lats, &lons).expect("builds");
    assert_ne!(a.fingerprint(), d.fingerprint(), "a reshape must not match");
}

#[test]
fn the_fingerprint_includes_the_query_cutoff() {
    let (ni, nj) = (16, 12);
    let (lats, lons) = lattice(ni, nj, (0.0, 11.0), (0.0, 15.0));
    let a = SpatialIndex::new(ni, nj, &lats, &lons).expect("builds");
    let b = SpatialIndex::new(ni, nj, &lats, &lons)
        .expect("builds")
        .with_max_distance(1_000.0, 6_371_000.0);
    assert_ne!(a, b);
    assert_ne!(a.fingerprint(), b.fingerprint());
}

#[test]
fn an_explicit_cutoff_overrides_the_measured_one() {
    // `with_max_distance` is for a caller that knows the grid's real cell size
    // better than its centers do — a swath whose along-track and across-track
    // spacing differ, where the measured 95th percentile is not the right
    // radius in every direction.
    let (ni, nj) = (10, 10);
    let (lats, lons) = lattice(ni, nj, (0.0, 9.0), (0.0, 9.0));
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("builds");
    // Roughly 111 km per degree on this sphere.
    const R: f64 = 6_371_229.0;

    // A point 2 degrees off the corner: inside a 400 km radius, outside a 50 km one.
    let q = (-2.0, 0.0);
    let generous = ix.clone().with_max_distance(400_000.0, R);
    let tight = ix.clone().with_max_distance(50_000.0, R);
    assert!(
        generous.nearest(q.0, q.1).is_some(),
        "400 km should reach it"
    );
    assert!(tight.nearest(q.0, q.1).is_none(), "50 km should not");

    // The override does not change which cell is nearest, only whether it is
    // close enough to count.
    assert_eq!(generous.nearest(4.4, 4.4), ix.nearest(4.4, 4.4));

    // A cutoff wider than the sphere accepts everything; one of zero accepts
    // only an exact hit.
    let all = ix.clone().with_max_distance(f64::MAX, R);
    assert!(
        all.nearest(-80.0, 170.0).is_some(),
        "clamped to the whole sphere"
    );
    let none = ix.with_max_distance(0.0, R);
    assert!(
        none.nearest(4.0, 4.0).is_some(),
        "an exact center is at distance 0"
    );
    assert!(none.nearest(4.4, 4.4).is_none(), "anything else is too far");
}

/// A center reads back as the position it was built from.
///
/// #445 settled the storage question by keeping only the unit vectors and
/// deriving degrees from them, so this is the round trip that claim rests on:
/// build from degrees, read back through `center`, and land within 1e-9° —
/// several orders tighter than any consumer needs and far tighter than the
/// float32 the source files store.
#[test]
fn a_center_reads_back_the_position_it_was_built_from() {
    let (lats, lons) = lattice(17, 13, (-80.0, 80.0), (-170.0, 170.0));
    let ix = SpatialIndex::new(17, 13, &lats, &lons).expect("index builds");
    for j in 0..13u32 {
        for i in 0..17u32 {
            let k = (j as usize) * 17 + i as usize;
            let (lat, lon) = ix.center(i, j).expect("every center is finite");
            assert!(
                (lat - lats[k]).abs() < 1e-9 && (lon - lons[k]).abs() < 1e-9,
                "({i},{j}): read ({lat}, {lon}), built from ({}, {})",
                lats[k],
                lons[k]
            );
        }
    }
    assert_eq!(ix.center(17, 0), None, "off the east edge");
    assert_eq!(ix.center(0, 13), None, "off the north edge");
}

/// The longitude comes back normalized, because a unit vector has no turn.
///
/// RTOFS writes its tripolar longitudes unwrapped, past 360°. Those are the
/// same positions on the globe, and `center` says so — which is the documented
/// consequence of not storing the original degrees, and the thing a test
/// comparing against the file's raw numbers has to know.
#[test]
fn a_center_normalizes_a_longitude_the_file_wrote_unwrapped() {
    let lats = vec![10.0, 10.0];
    let lons = vec![370.0, 1019.0];
    let ix = SpatialIndex::new(2, 1, &lats, &lons).expect("index builds");
    let (_, first) = ix.center(0, 0).expect("finite");
    let (_, second) = ix.center(1, 0).expect("finite");
    assert!((first - 10.0).abs() < 1e-9, "370° is 10°, got {first}");
    // 1019 = 2·360 + 299; 299° normalizes to -61°.
    assert!(
        (second - (-61.0)).abs() < 1e-9,
        "1019° is -61°, got {second}"
    );
}

/// A missing center has no position, and never becomes one.
#[test]
fn a_center_the_file_left_missing_reports_no_position() {
    let (mut lats, lons) = lattice(4, 3, (-10.0, 10.0), (-10.0, 10.0));
    lats[5] = f64::NAN;
    let ix = SpatialIndex::new(4, 3, &lats, &lons).expect("index builds");
    assert_eq!(ix.center(1, 1), None, "cell 5 is (i=1, j=1)");
    assert!(ix.center(0, 1).is_some(), "its neighbor is fine");
}

/// A regional grid's box is the box its cells occupy.
#[test]
fn the_bounding_box_is_the_extent_of_the_centers() {
    let (lats, lons) = lattice(20, 10, (-40.0, 40.0), (100.0, 140.0));
    let ix = SpatialIndex::new(20, 10, &lats, &lons).expect("index builds");
    let LonLatBox {
        lat_min,
        lat_max,
        lon_min,
        lon_max,
    } = ix.lonlat_bbox().expect("a box");
    assert!((lat_min + 40.0).abs() < 1e-9, "{lat_min}");
    assert!((lat_max - 40.0).abs() < 1e-9, "{lat_max}");
    assert!((lon_min - 100.0).abs() < 1e-9, "{lon_min}");
    assert!((lon_max - 140.0).abs() < 1e-9, "{lon_max}");
}

/// A grid spanning the antimeridian reports the span, not the globe.
///
/// The naive box over normalized longitudes runs -180 to 180 and paints the
/// whole world for a grid occupying 40° of it. The enclosing arc reports a
/// `lon_min` below -180 instead, which is the convention the warp already reads
/// through periodic trig.
#[test]
fn a_box_across_the_antimeridian_keeps_its_span() {
    let (lats, lons) = lattice(20, 10, (-10.0, 10.0), (160.0, 200.0));
    let ix = SpatialIndex::new(20, 10, &lats, &lons).expect("index builds");
    let LonLatBox {
        lon_min, lon_max, ..
    } = ix.lonlat_bbox().expect("a box");
    assert!(
        (lon_max - lon_min - 40.0).abs() < 1e-6,
        "the span should stay 40°, got {lon_min}..{lon_max}"
    );
    // `enclosing_lon_arc` recenters so the arc's midpoint lands in range, so
    // this grid comes back as -200..-160 rather than 160..200. Same arc, and
    // either way it crosses ±180, which is what the warp needs to see.
    assert!(
        lon_min < -180.0 || lon_max > 180.0,
        "the box should cross the antimeridian, got {lon_min}..{lon_max}"
    );
}

/// A grid surrounding a pole covers every meridian, so its box says so.
///
/// Near a pole the cells reach all longitudes, and the widest gap between
/// neighboring centers is ordinary cell spacing rather than a real absence of
/// data. The arc that gap implies is arbitrary — it would leave a sliver of the
/// map unpainted at whichever meridian happened to have the largest gap — so
/// the box widens to the full circle. The same degeneracy the polar
/// stereographic bbox handles with `pole_inside_grid`.
#[test]
fn a_box_around_a_pole_widens_to_every_meridian() {
    // A polar cap: 36 meridians × 5 rings from 80°N to the pole.
    let (ni, nj) = (36u32, 5u32);
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    for j in 0..nj {
        for i in 0..ni {
            lats.push(80.0 + 10.0 * (j as f64) / (nj as f64 - 1.0));
            lons.push(-180.0 + 360.0 * (i as f64) / (ni as f64));
        }
    }
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    let LonLatBox {
        lat_min,
        lat_max,
        lon_min,
        lon_max,
    } = ix.lonlat_bbox().expect("a box");
    assert!((lat_min - 80.0).abs() < 1e-6, "{lat_min}");
    assert!((lat_max - 90.0).abs() < 1e-6, "{lat_max}");
    assert_eq!((lon_min, lon_max), (-180.0, 180.0), "every meridian");
}

/// A global grid whose rows each shift their longitudes a little, as a
/// curvilinear ocean grid's do, so no two rows share a meridian.
fn wavy_global(ni: u32, nj: u32) -> (Vec<f64>, Vec<f64>) {
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    for j in 0..nj {
        for i in 0..ni {
            lats.push(-89.5 + 179.0 * f64::from(j) / f64::from(nj - 1));
            lons.push(
                -180.0 + 360.0 * f64::from(i) / f64::from(ni) + 0.3 * (0.7 * f64::from(j)).sin(),
            );
        }
    }
    (lats, lons)
}

/// The centers of an icosahedral grid as ICON builds one: each face of an
/// icosahedron with a vertex on each pole cut into `n × n` triangles, and the
/// centroid of each pushed out to the sphere. Its longitudes nearly all
/// differ, and nearly repeat along the lines the faces are cut on.
fn icosahedral(n: u32) -> (Vec<f64>, Vec<f64>) {
    let ring = 0.5f64.atan();
    let vertex = |lat: f64, lon: f64| -> [f64; 3] {
        [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()]
    };
    let step = std::f64::consts::TAU / 5.0;
    let north = [0.0, 0.0, 1.0];
    let south = [0.0, 0.0, -1.0];
    let upper = |k: u32| vertex(ring, step * f64::from(k % 5));
    let lower = |k: u32| vertex(-ring, step * (f64::from(k % 5) + 0.5));
    let mut faces = Vec::new();
    for k in 0..5 {
        faces.push([north, upper(k), upper(k + 1)]);
        faces.push([upper(k), lower(k), upper(k + 1)]);
        faces.push([upper(k + 1), lower(k), lower(k + 1)]);
        faces.push([south, lower(k + 1), lower(k)]);
    }
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    let mut push = |p: [f64; 3]| {
        let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        lats.push((p[2] / r).asin().to_degrees());
        lons.push(p[1].atan2(p[0]).to_degrees());
    };
    let n_f = f64::from(n);
    for [a, b, c] in faces {
        let at = |u: f64, v: f64| -> [f64; 3] {
            let w = 1.0 - u - v;
            [0, 1, 2].map(|d| w * a[d] + u * b[d] + v * c[d])
        };
        for u in 0..n {
            for v in 0..n - u {
                let (u, v) = (f64::from(u), f64::from(v));
                // The triangle pointing one way, and where it has room the
                // one pointing the other, each by its centroid.
                push(at((u + 1.0 / 3.0) / n_f, (v + 1.0 / 3.0) / n_f));
                if u + v + 1.0 < n_f {
                    push(at((u + 2.0 / 3.0) / n_f, (v + 2.0 / 3.0) / n_f));
                }
            }
        }
    }
    (lats, lons)
}

/// A grid whose centers cover every meridian reports the full 360°, from
/// -180 to 180, however its longitudes fall (#2058).
///
/// Both grids here have longitudes that nearly all differ. The gaps between
/// them on a sorted list are tiny and uneven, so the widest is many times the
/// median without being a hole in the data, and the box used to be a 360° arc
/// with its seam wherever that widest gap happened to fall: 108° west of the
/// antimeridian for ICON's global grid, so the first view of it was centered
/// there.
#[test]
fn a_global_grid_whatever_its_longitudes_starts_its_box_at_the_antimeridian() {
    let (lats, lons) = icosahedral(64);
    assert_eq!(lats.len(), 20 * 64 * 64);
    let ix = SpatialIndex::new(lats.len() as u32, 1, &lats, &lons).expect("index builds");
    let LonLatBox {
        lon_min, lon_max, ..
    } = ix.lonlat_bbox().expect("a box");
    assert_eq!((lon_min, lon_max), (-180.0, 180.0), "icosahedral");

    let (ni, nj) = (360, 180);
    let (lats, lons) = wavy_global(ni, nj);
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    let LonLatBox {
        lat_min,
        lat_max,
        lon_min,
        lon_max,
    } = ix.lonlat_bbox().expect("a box");
    assert_eq!((lon_min, lon_max), (-180.0, 180.0), "curvilinear");
    // Latitude stays the centers' own extent.
    assert!((lat_min + 89.5).abs() < 1e-9 && (lat_max - 89.5).abs() < 1e-9);
}

/// A wedge from 70°N to within 0.01° of the pole, over `span` degrees of
/// longitude from 0°E, one column a degree.
fn wedge(span: u32) -> SpatialIndex {
    let (ni, nj) = (span + 1, 200);
    let (lats, lons) = lattice(ni, nj, (70.0, 89.99), (0.0, f64::from(span)));
    SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds")
}

/// A wedge that reaches the pole keeps its arc when its gap is 30° or wider
/// (#2058 review). Its cells by the pole are within the cutoff of the gap's
/// middle meridian, but only where that meridian is within four cutoffs of
/// the pole, which does not count.
#[test]
fn a_wedge_reaching_the_pole_keeps_its_arc_down_to_a_30_degree_gap() {
    for span in [240u32, 270, 300, 330] {
        let LonLatBox {
            lon_min, lon_max, ..
        } = wedge(span).lonlat_bbox().expect("a box");
        assert!(
            (lon_max - lon_min - f64::from(span)).abs() < 1e-6,
            "{span}°: {lon_min}..{lon_max}"
        );
    }
}

/// A cap that holds the pole covers every meridian, with its longitudes all
/// different, as a curvilinear grid's are, and however close to the pole its
/// last ring is.
#[test]
fn a_cap_holding_the_pole_covers_every_meridian() {
    for top in [89.0, 89.9, 89.999] {
        let (ni, nj) = (360u32, 40u32);
        let mut lats = Vec::new();
        let mut lons = Vec::new();
        for j in 0..nj {
            for i in 0..ni {
                lats.push(70.0 + (top - 70.0) * f64::from(j) / f64::from(nj - 1));
                lons.push(f64::from(i) + 0.3 * (0.7 * f64::from(j)).sin());
            }
        }
        let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
        let LonLatBox {
            lon_min, lon_max, ..
        } = ix.lonlat_bbox().expect("a box");
        assert_eq!((lon_min, lon_max), (-180.0, 180.0), "top {top}");
    }
}

/// A global grid whose widest gap opens only close to a pole still covers
/// every meridian. Its rows away from the pole all skip the column at 11°E,
/// and two cells by the pole stand inside that hole, so the gap's ends are
/// both by the pole, where every meridian is within reach. The rows further
/// out stand beside the gap a degree away and reach across it.
#[test]
fn a_global_grid_whose_widest_gap_opens_by_a_pole_covers_every_meridian() {
    let (mut lats, mut lons) = (Vec::new(), Vec::new());
    for j in 0..180u32 {
        let lat = -89.5 + f64::from(j);
        for i in (0..360u32).filter(|&i| i != 11) {
            lats.push(lat);
            lons.push(f64::from(i) + 0.3 * (0.7 * f64::from(j)).sin());
        }
    }
    lats.extend([89.5, 89.5]);
    lons.extend([10.6, 11.4]);
    let ix = SpatialIndex::new(lats.len() as u32, 1, &lats, &lons).expect("index builds");
    let LonLatBox {
        lon_min, lon_max, ..
    } = ix.lonlat_bbox().expect("a box");
    assert_eq!((lon_min, lon_max), (-180.0, 180.0));
}

/// A wedge that reaches the pole with a gap under about 28° is boxed over
/// every meridian, as documented on `lonlat_bbox`. Close to the pole its
/// cells reach the gap's middle meridian more than four cutoffs from the
/// pole, which a grid round the pole would do too. The warp draws across the
/// gap there and leaves the rest of it empty.
#[test]
fn a_wedge_reaching_the_pole_with_a_narrow_gap_covers_every_meridian() {
    for span in [340u32, 350] {
        let LonLatBox {
            lon_min, lon_max, ..
        } = wedge(span).lonlat_bbox().expect("a box");
        assert_eq!((lon_min, lon_max), (-180.0, 180.0), "{span}°");
    }
}

/// The box is kept once worked out, and a clone reads the same answer, but
/// setting the cutoff, which the box reads, works it out again (#1807). The
/// narrow-gap wedge is boxed over every meridian at its measured cutoff; at a
/// metre no center reaches the gap's middle meridian, so it keeps its arc.
#[test]
fn a_kept_box_follows_the_cutoff() {
    let ix = wedge(350);
    let wide = ix.lonlat_bbox().expect("a box");
    assert_eq!((wide.lon_min, wide.lon_max), (-180.0, 180.0));
    assert_eq!(ix.clone().lonlat_bbox(), Some(wide), "a clone reads it");
    let LonLatBox {
        lon_min, lon_max, ..
    } = ix
        .with_max_distance(1.0, 6_371_000.0)
        .lonlat_bbox()
        .expect("a box");
    assert!(
        (lon_max - lon_min - 350.0).abs() < 1e-6,
        "{lon_min}..{lon_max}"
    );
}

/// The centers of a band `half_width` degrees either side of a great
/// circle inclined `inclination` degrees to the equator, from `start` to
/// `end` degrees along it, measured from where it crosses the equator at
/// `node` degrees east going north, `step` degrees apart both ways.
fn great_circle_band(
    inclination: f64,
    node: f64,
    (start, end): (f64, f64),
    half_width: f64,
    step: f64,
) -> (Vec<f64>, Vec<f64>) {
    let (sin_i, cos_i) = inclination.to_radians().sin_cos();
    let (mut lats, mut lons) = (Vec::new(), Vec::new());
    let along = ((end - start) / step).round() as u32;
    let across = (2.0 * half_width / step).round() as u32;
    for a in 0..along {
        let t = (start + step * f64::from(a)).to_radians();
        for c in 0..=across {
            let s = (-half_width + step * f64::from(c)).to_radians();
            // In the band's own frame, its circle is the equator.
            let (x, y, z) = (s.cos() * t.cos(), s.cos() * t.sin(), s.sin());
            // Tilted about the line of nodes, the x axis.
            let (y, z) = (y * cos_i - z * sin_i, y * sin_i + z * cos_i);
            lats.push(z.clamp(-1.0, 1.0).asin().to_degrees());
            lons.push(node + y.atan2(x).to_degrees());
        }
    }
    (lats, lons)
}

/// A belt round a circle tilted to the equator, as a satellite's ground
/// track over one orbit draws, covers every meridian. Each meridian crosses
/// it at a different latitude, so no one latitude is covered on every
/// meridian.
#[test]
fn a_tilted_belt_round_the_globe_covers_every_meridian() {
    for inclination in [30.0, 50.0, 70.0] {
        let (lats, lons) = great_circle_band(inclination, 17.0, (0.0, 360.0), 5.0, 0.5);
        let ix = SpatialIndex::new(lats.len() as u32, 1, &lats, &lons).expect("index builds");
        let LonLatBox {
            lon_min, lon_max, ..
        } = ix.lonlat_bbox().expect("a box");
        assert_eq!((lon_min, lon_max), (-180.0, 180.0), "{inclination}°");
    }
}

/// A swath 20° wide from the equator over the pole and back down to the
/// equator on the far side covers every meridian: near the pole it spans
/// them all. Its pixels are a tenth of a degree apart, so its reach past the
/// pole, 10°, is many times the four cutoffs that do not count. A swath
/// whose reach past the pole is within four cutoffs keeps its arc, as it
/// did before #2058.
#[test]
fn a_swath_from_the_equator_over_the_pole_covers_every_meridian() {
    for track in [0.0, 37.0, 101.0] {
        let (lats, lons) = great_circle_band(90.0, track, (0.0, 180.0), 10.0, 0.1);
        let ix = SpatialIndex::new(lats.len() as u32, 1, &lats, &lons).expect("index builds");
        let LonLatBox {
            lon_min, lon_max, ..
        } = ix.lonlat_bbox().expect("a box");
        assert_eq!((lon_min, lon_max), (-180.0, 180.0), "track {track}°E");
    }
}

/// A global curvilinear grid with a block of land masked out, as an ocean
/// model writes one, covers every meridian. The land block is a hole in the
/// data but not a gap round the globe: the ocean north and south of it
/// still crosses every meridian.
#[test]
fn a_global_grid_with_land_masked_out_covers_every_meridian() {
    // A small linear congruential generator, so the blocks are the same on
    // every run.
    let mut state: u64 = 2058;
    let mut next = |below: u32| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) % u64::from(below)) as u32
    };
    let (ni, nj) = (360u32, 170u32);
    for _ in 0..12 {
        let width = 20 + next(41);
        let west = next(360);
        let (south, north) = (-40.0 + f64::from(next(30)), 20.0 + f64::from(next(31)));
        let (mut lats, mut lons) = (Vec::new(), Vec::new());
        for j in 0..nj {
            let lat = -84.5 + f64::from(j);
            for i in 0..ni {
                let land = (i + 360 - west) % 360 < width && (south..=north).contains(&lat);
                let lon = f64::from(i) + 0.3 * (0.7 * f64::from(j)).sin();
                lats.push(if land { f64::NAN } else { lat });
                lons.push(if land { f64::NAN } else { lon });
            }
        }
        let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
        let LonLatBox {
            lon_min, lon_max, ..
        } = ix.lonlat_bbox().expect("a box");
        assert_eq!(
            (lon_min, lon_max),
            (-180.0, 180.0),
            "land {width}° from {west}°E, {south}..{north}"
        );
    }
}

/// A grid that reaches a pole from one side only keeps its arc, though its
/// cells by the pole are within the cutoff of every meridian. This is an
/// ocean grid's window whose edge runs through the pole. A whole ring round
/// the pole, with longitudes that all differ, covers every meridian.
#[test]
fn a_grid_reaching_a_pole_from_one_side_keeps_its_arc() {
    // Half a polar cap: 0°E to 180°E, from 70°N up to 89.99°N, its cells by
    // the pole well within the cutoff of it.
    let (lats, lons) = lattice(91, 40, (70.0, 89.99), (0.0, 180.0));
    let ix = SpatialIndex::new(91, 40, &lats, &lons).expect("index builds");
    let LonLatBox {
        lon_min, lon_max, ..
    } = ix.lonlat_bbox().expect("a box");
    assert!(
        lon_min.abs() < 1e-9 && (lon_max - 180.0).abs() < 1e-9,
        "{lon_min}..{lon_max}"
    );

    // The whole ring, each row's longitudes shifted as `wavy_global`'s are.
    let (ni, nj) = (180u32, 40u32);
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    for j in 0..nj {
        for i in 0..ni {
            lats.push(70.0 + 19.99 * f64::from(j) / f64::from(nj - 1));
            lons.push(2.0 * f64::from(i) + 0.3 * (0.7 * f64::from(j)).sin());
        }
    }
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    let LonLatBox {
        lon_min, lon_max, ..
    } = ix.lonlat_bbox().expect("a box");
    assert_eq!((lon_min, lon_max), (-180.0, 180.0));
}

/// A regional curvilinear grid across the antimeridian keeps its span when
/// its longitudes all differ, as `wavy_global`'s do: the widest gap is the
/// rest of the globe, and no center comes near the meridian in its middle.
#[test]
fn a_curvilinear_box_across_the_antimeridian_keeps_its_span() {
    let (ni, nj) = (40u32, 30u32);
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    for j in 0..nj {
        for i in 0..ni {
            lats.push(-20.0 + f64::from(j));
            lons.push(160.0 + f64::from(i) + 0.3 * (0.7 * f64::from(j)).sin());
        }
    }
    let ix = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    let LonLatBox {
        lon_min, lon_max, ..
    } = ix.lonlat_bbox().expect("a box");
    let span = lon_max - lon_min;
    assert!((span - 39.6).abs() < 0.1, "{lon_min}..{lon_max}");
    assert!(lon_min < -180.0 || lon_max > 180.0, "{lon_min}..{lon_max}");
}

/// One cell's box is the cell. Its cutoff is set, not measured, since it has
/// no spacing to measure, and it is no reach over every meridian.
#[test]
fn one_cell_is_boxed_at_its_own_center() {
    let ix = SpatialIndex::new(1, 1, &[10.0], &[20.0]).expect("index builds");
    let LonLatBox {
        lat_min,
        lat_max,
        lon_min,
        lon_max,
    } = ix.lonlat_bbox().expect("a box");
    assert!((lat_min - 10.0).abs() < 1e-9 && (lat_max - 10.0).abs() < 1e-9);
    assert!((lon_min - 20.0).abs() < 1e-9 && (lon_max - 20.0).abs() < 1e-9);
}

/// A sparse grid keeps the arc it spans: four cells ten degrees apart and
/// one far from them, 190° from 200°E round to 30°E. Their cutoff is more
/// than a quarter turn, so four of them take in every meridian whole, and
/// no cell counts as reaching the one across the gap.
#[test]
fn a_sparse_grid_keeps_its_arc() {
    let lons = [0.0, 10.0, 20.0, 30.0, 200.0];
    let ix = SpatialIndex::new(5, 1, &[0.0; 5], &lons).expect("index builds");
    let LonLatBox {
        lon_min, lon_max, ..
    } = ix.lonlat_bbox().expect("a box");
    assert!(
        (lon_max - lon_min - 190.0).abs() < 1e-9,
        "{lon_min}..{lon_max}"
    );
}

/// `GridGeometry::Lookup` answers both questions #445 left open on it.
#[test]
fn the_lookup_geometry_forwards_and_bounds_like_its_index() {
    let (lats, lons) = lattice(8, 6, (-20.0, 20.0), (30.0, 70.0));
    let ix = SpatialIndex::new(8, 6, &lats, &lons).expect("index builds");
    let geometry = GridGeometry::Lookup(ix.clone());
    assert_eq!(geometry.forward(3, 2), ix.center(3, 2));
    assert!(geometry.forward(3, 2).is_some(), "an interior cell");
    assert_eq!(geometry.lonlat_bbox(), ix.lonlat_bbox());
    assert!(geometry.lonlat_bbox().is_some(), "a placeable grid");
    assert_eq!(geometry.resampling(), GridResampling::NearestOnly);
}

/// A lattice with every third center missing, as `new` takes it (`NaN` in
/// the gaps) and as `from_cells` takes it (the present cells only).
fn holed(ni: u32, nj: u32) -> (Vec<f64>, Vec<f64>, Vec<u32>) {
    let (mut lats, mut lons) = lattice(ni, nj, (40.0, 55.0), (0.0, 20.0));
    let mut cells = Vec::new();
    for k in 0..lats.len() {
        if k % 3 == 1 {
            lats[k] = f64::NAN;
            lons[k] = f64::NAN;
        } else {
            cells.push(k as u32);
        }
    }
    (lats, lons, cells)
}

/// `from_cells` answers as `new` does over the same centers, holding a slot
/// only for the cells that have one (#420).
#[test]
fn an_index_over_some_cells_answers_as_one_over_all() {
    let (ni, nj) = (30, 20);
    let (lats, lons, cells) = holed(ni, nj);
    let dense = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    let present = |v: &[f64]| cells.iter().map(|&c| v[c as usize]).collect::<Vec<_>>();
    let sparse = SpatialIndex::from_cells(ni, nj, &cells, &present(&lats), &present(&lons))
        .expect("index builds");
    assert_eq!(sparse.len(), dense.len());
    assert_eq!(sparse.dims(), dense.dims());
    assert_eq!(sparse.lonlat_bbox(), dense.lonlat_bbox());
    assert_eq!(sparse.max_chord(), dense.max_chord());
    for j in 0..nj {
        for i in 0..ni {
            assert_eq!(sparse.center(i, j), dense.center(i, j), "center ({i}, {j})");
        }
    }
    for q in 0..2000 {
        let lat = 38.0 + (q % 47) as f64 * 0.4;
        let lon = -2.0 + (q / 47) as f64 * 0.55;
        assert_eq!(
            sparse.nearest(lat, lon),
            dense.nearest(lat, lon),
            "({lat}, {lon})"
        );
    }
    assert_ne!(sparse.fingerprint(), dense.fingerprint());
    assert_eq!(sparse, sparse.clone());

    // Refused: unsorted, repeated or out-of-range cells, and lengths that differ.
    let (la, lo) = (present(&lats), present(&lons));
    let mut unsorted = cells.clone();
    unsorted.swap(0, 1);
    assert!(SpatialIndex::from_cells(ni, nj, &unsorted, &la, &lo).is_none());
    let mut past = cells.clone();
    *past.last_mut().expect("cells") = ni * nj;
    assert!(SpatialIndex::from_cells(ni, nj, &past, &la, &lo).is_none());
    assert!(SpatialIndex::from_cells(ni, nj, &cells, &la[1..], &lo).is_none());
    assert!(SpatialIndex::from_cells(ni, nj, &[], &[], &[]).is_none());
}

#[cfg(feature = "serde")]
#[test]
fn an_index_over_some_cells_round_trips_with_its_cells() {
    let (ni, nj) = (30, 20);
    let (lats, lons, cells) = holed(ni, nj);
    let present = |v: &[f64]| cells.iter().map(|&c| v[c as usize]).collect::<Vec<_>>();
    let ix = SpatialIndex::from_cells(ni, nj, &cells, &present(&lats), &present(&lons))
        .expect("index builds");
    let json = serde_json::to_value(&ix).expect("serializes");
    assert_eq!(json["cells"].as_array().map(Vec::len), Some(cells.len()));
    assert_eq!(json["lats"].as_array().map(Vec::len), Some(cells.len()));
    let back: SpatialIndex = serde_json::from_value(json).expect("deserializes");
    // The centers come back through degrees, to about 1e-13, so the cells
    // and the answers match rather than every bit.
    assert_eq!(back.len(), ix.len());
    for (lat, lon) in [(47.0, 10.0), (41.3, 2.2), (54.9, 19.1)] {
        assert_eq!(
            back.nearest(lat, lon),
            ix.nearest(lat, lon),
            "({lat}, {lon})"
        );
    }
    assert_eq!(
        back.center(1, 0),
        None,
        "a cell with no center has none back"
    );
    // An index over every cell writes no `cells`.
    let dense = SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
    let json = serde_json::to_value(&dense).expect("serializes");
    assert!(json.get("cells").is_none(), "{json}");
}

/// `max_chord` reports the cutoff `nearest` applies: twice the spacing for a
/// lattice, half the diagonal of a 1° square for one cell, the override when one is set, and zero
/// when every center shares its place, which a caller refuses (#420).
#[test]
fn max_chord_reports_the_cutoff() {
    let (lats, lons) = lattice(8, 6, (-20.0, 20.0), (30.0, 70.0));
    let ix = SpatialIndex::new(8, 6, &lats, &lons).expect("index builds");
    let chord = ix.max_chord();
    assert!(chord.is_finite() && chord > 0.0, "{chord}");
    let one = SpatialIndex::new(1, 1, &[10.0], &[20.0]).expect("index builds");
    let half_diagonal = (0.5f64 * std::f64::consts::SQRT_2).to_radians();
    assert!((one.max_chord() - 2.0 * (half_diagonal / 2.0).sin()).abs() < 1e-15);
    let set = ix.with_max_distance(1000.0, 6_371_000.0);
    let want = 2.0 * (1000.0 / 6_371_000.0_f64 / 2.0).sin();
    assert!((set.max_chord() - want).abs() < 1e-15);
    let same = SpatialIndex::new(4, 1, &[50.0; 4], &[10.0; 4]).expect("index builds");
    assert_eq!(same.max_chord(), 0.0);
}

/// A grid on two meridians keeps the arc between them (#2614). Its centers
/// leave two gaps, the degree between the meridians and the rest of the
/// turn, so the median of the gaps was the wider one, no gap could be four
/// times it, and a 2 × 2 grid at 20°E and 21°E reported every meridian, as
/// did the three centers a masked latitude left of a slanted one.
#[test]
fn a_grid_on_two_meridians_keeps_its_arc() {
    let lons = [20.0, 21.0, 20.0, 21.0];
    for lats in [[36.0, 36.0, 37.0, 37.0], [f64::NAN, 37.0, 36.5, 36.0]] {
        let ix = SpatialIndex::new(2, 2, &lats, &lons).expect("index builds");
        let LonLatBox {
            lon_min, lon_max, ..
        } = ix.lonlat_bbox().expect("a box");
        assert!(
            (lon_min - 20.0).abs() < 1e-9 && (lon_max - 21.0).abs() < 1e-9,
            "{lats:?}: {lon_min}..{lon_max}"
        );
    }
}

/// Two meridians half a turn apart leave two equal gaps, neither of them a
/// hole in the data, so a grid on them still covers every meridian.
#[test]
fn a_grid_on_two_opposite_meridians_covers_every_meridian() {
    let ix = SpatialIndex::new(2, 2, &[80.0, 80.0, 85.0, 85.0], &[0.0, 180.0, 0.0, 180.0])
        .expect("index builds");
    let LonLatBox {
        lon_min, lon_max, ..
    } = ix.lonlat_bbox().expect("a box");
    assert_eq!((lon_min, lon_max), (-180.0, 180.0));
}

/// One cell is found over the 1° square a lat/lon map draws it over, the
/// corners included, and not past it (#2614). Its cutoff was infinite, so a
/// world map drew it over the whole globe.
#[test]
fn one_cell_is_found_only_over_its_own_square() {
    let ix = SpatialIndex::new(
        2,
        2,
        &[f64::NAN, f64::NAN, 36.0, f64::NAN],
        &[0.0, 0.0, 20.0, 0.0],
    )
    .expect("index builds");
    let cell = Some(GridIndex { i: 0.0, j: 1.0 });
    for (lat, lon) in [
        (36.0, 20.0),
        (36.5, 20.5),
        (35.5, 19.5),
        (36.5, 19.5),
        (35.5, 20.5),
    ] {
        assert_eq!(ix.nearest(lat, lon), cell, "({lat}, {lon})");
    }
    for (lat, lon) in [(37.0, 20.0), (36.0, 21.0), (-36.0, -160.0)] {
        assert_eq!(ix.nearest(lat, lon), None, "({lat}, {lon})");
    }
}

/// The extent of a 2 × 2 grid with its rows at `lats` on the meridians
/// `lon` and `lon + apart`.
fn two_meridian_box(lats: [f64; 2], lon: f64, apart: f64) -> LonLatBox {
    let lons = [lon, lon + apart, lon, lon + apart];
    let lats = [lats[0], lats[0], lats[1], lats[1]];
    SpatialIndex::new(2, 2, &lats, &lons)
        .expect("index builds")
        .lonlat_bbox()
        .expect("a box")
}

/// Offsets round the turn, most of which `atan2` reads back an ulp or two
/// off, so one column's centers land on two longitudes a hair apart.
fn offsets() -> impl Iterator<Item = f64> {
    (0..973).map(|k| -180.0 + f64::from(k) * 0.37)
}

/// A grid on two meridians a degree apart keeps its 1° arc at every
/// offset, and one on opposite meridians covers every meridian at every
/// offset (#2614). Counting an ulp-wide split of one meridian as a gap made
/// the opposite pair's answer depend on the offset: the lower median of its
/// gaps was then one of the hair-wide ones.
#[test]
fn a_grid_on_two_meridians_answers_alike_at_every_offset() {
    for lon in offsets() {
        let near = two_meridian_box([10.0, 60.0], lon, 1.0);
        assert!(
            (near.lon_max - near.lon_min - 1.0).abs() < 1e-9,
            "1° apart at {lon}: {near:?}"
        );
        let opposite = two_meridian_box([10.0, 60.0], lon, 180.0);
        assert_eq!(
            (opposite.lon_min, opposite.lon_max),
            (-180.0, 180.0),
            "opposite at {lon}"
        );
    }
}

/// `x` as a float32 holds it, one float32 step up.
fn f32_step_up(x: f64) -> f64 {
    f64::from(f32::from_bits((x as f32).to_bits() + 1))
}

/// Two meridians whose columns are stored as float32, so a column's centers
/// lie a float step or two apart, answer as exact ones do (#2630). The test
/// for one meridian was 1e-9° in absolute terms, so the float steps counted
/// as gaps: the lower median picked one, and two meridians half a turn apart
/// reported half the turn instead of every meridian.
#[test]
fn a_grid_on_two_meridians_stored_as_float32_answers_as_an_exact_one() {
    for lon in offsets().step_by(7) {
        let lon = f64::from(lon as f32);
        for (apart, rows) in [
            (1.0, [10.0, 60.0]),
            (180.0, [10.0, 60.0]),
            (180.0, [80.0, 85.0]),
        ] {
            let east = f64::from((lon + apart) as f32);
            let lons = [lon, east, f32_step_up(lon), f32_step_up(east)];
            let lats = [rows[0], rows[0], rows[1], rows[1]];
            let jittered = SpatialIndex::new(2, 2, &lats, &lons)
                .expect("index builds")
                .lonlat_bbox()
                .expect("a box");
            if apart == 180.0 {
                assert_eq!(
                    (jittered.lon_min, jittered.lon_max),
                    (-180.0, 180.0),
                    "opposite at {lon}, rows {rows:?}"
                );
            } else {
                assert!(
                    (jittered.lon_max - jittered.lon_min - 1.0).abs() < 1e-4,
                    "1° apart at {lon}: {jittered:?}"
                );
            }
        }
    }
}

/// The window a render frames a lookup grid with (#2614, #2630). Cells that
/// enclose no area, on one meridian, one parallel or one point, are framed
/// over a square around them; a span well under the cells' own spacing, a
/// float32 step or 1e-4° across a degree, counts as none. A grid whose cells
/// really are close keeps its own extent. `lonlat_bbox` stays where the data
/// is.
#[test]
fn a_lookup_grid_is_framed_over_an_area() {
    let window = |lats: [f64; 4], lons: [f64; 4]| {
        let geometry =
            GridGeometry::Lookup(SpatialIndex::new(2, 2, &lats, &lons).expect("index builds"));
        (
            geometry.render_window().expect("a window").to_array(),
            geometry.lonlat_bbox().expect("an extent").to_array(),
        )
    };
    let close =
        |got: [f64; 4], want: [f64; 4]| got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-4);
    let nan = f64::NAN;
    for (label, east) in [
        ("exact", 21.0),
        ("a float32 step", f32_step_up(21.0)),
        ("1e-4°", 21.0001),
    ] {
        let (framed, extent) = window([nan, 37.0, nan, 36.0], [0.0, 21.0, 0.0, east]);
        let center = (21.0 + east) / 2.0;
        assert!(
            close(framed, [36.0, 37.0, center - 0.5, center + 0.5]),
            "{label}: {framed:?}"
        );
        assert!(
            close(extent, [36.0, 37.0, 21.0, east]),
            "{label}: {extent:?}"
        );
    }
    let (framed, _) = window([nan, 37.0, nan, nan], [0.0, 21.0, 0.0, 0.0]);
    assert_eq!(framed, [36.5, 37.5, 20.5, 21.5], "one cell");
    let (framed, _) = window([89.9, nan, nan, nan], [21.0, 0.0, 0.0, 0.0]);
    assert!(
        close(framed, [89.4, 90.0, 20.5, 21.5]),
        "by the pole: {framed:?}"
    );
    let (framed, _) = window([37.0, 37.0, 37.001, 37.001], [20.0, 21.0, 20.0, 21.0]);
    assert!(
        close(framed, [37.0, 37.001, 20.0, 21.0]),
        "narrow: {framed:?}"
    );
    let (framed, _) = window([36.0, 36.0, 37.0, 37.0], [20.0, 21.0, 20.0, 21.0]);
    assert!(close(framed, [36.0, 37.0, 20.0, 21.0]), "whole: {framed:?}");
}

/// A column on the 0° meridian stored as float32 can hold 0 and the float
/// just under 360, so the gap that wraps round the seam is that float step,
/// and it is one meridian too (#2630). Counted as a gap, it took the lower
/// median of three meridians at 0°, 10°E and 100°E from 90° to 10°.
#[test]
fn a_column_split_across_the_seam_is_one_meridian() {
    let under_360 = f64::from(f32::from_bits(360f32.to_bits() - 1));
    let lats = [10.0, 10.0, 10.0, 60.0, 60.0, 60.0];
    let extent = |west: f64| {
        SpatialIndex::new(3, 2, &lats, &[0.0, 10.0, 100.0, west, 10.0, 100.0])
            .expect("index builds")
            .lonlat_bbox()
            .expect("a box")
    };
    let (exact, split) = (extent(0.0), extent(under_360));
    assert!(
        (exact.lon_min - split.lon_min).abs() < 1e-3
            && (exact.lon_max - split.lon_max).abs() < 1e-3,
        "exact {exact:?}, split {split:?}"
    );
}

/// A cutoff set past 100° by `with_max_distance` makes a span of a few
/// degrees count as none, and the square it is widened to is never narrower
/// than the cells' own span, so no cell falls outside the window. It was the
/// 1° square of a single cell, [10.25, 11.25] for cells from 10°E to 11.5°E.
#[test]
fn a_huge_cutoff_never_frames_cells_out_of_their_window() {
    let index = SpatialIndex::new(3, 1, &[40.0, 40.0, 40.0], &[10.0, 11.0, 11.5])
        .expect("index builds")
        .with_max_distance(20_000_000.0, 6_371_000.0);
    let extent = index.lonlat_bbox().expect("an extent");
    let window = GridGeometry::Lookup(index)
        .render_window()
        .expect("a window");
    assert!(
        window.lon_min <= extent.lon_min + 1e-9 && window.lon_max >= extent.lon_max - 1e-9,
        "window {window:?} drops cells of {extent:?}"
    );
    assert!(
        (window.lon_max - window.lon_min - 1.5).abs() < 1e-9,
        "{window:?}"
    );
    assert!(
        (window.lat_max - window.lat_min - 1.5).abs() < 1e-9,
        "{window:?}"
    );
}

/// The share of the points strictly inside a lattice, sampled on a mesh
/// finer than its cells, that `nearest` answers, and whether each answer is
/// the nearest center.
fn answered_inside(ix: &SpatialIndex, lats: &[f64], lons: &[f64]) -> f64 {
    let (lat_min, lat_max) = lats
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &l| {
            (a.min(l), b.max(l))
        });
    let (lon_min, lon_max) = lons
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &l| {
            (a.min(l), b.max(l))
        });
    let steps = 97;
    let (mut asked, mut answered) = (0u32, 0u32);
    for a in 1..steps {
        for b in 1..steps {
            let lat = lat_min + (lat_max - lat_min) * f64::from(a) / f64::from(steps);
            let lon = lon_min + (lon_max - lon_min) * f64::from(b) / f64::from(steps);
            asked += 1;
            if let Some(GridIndex { i, j }) = ix.nearest(lat, lon) {
                answered += 1;
                let (ni, _) = ix.dims();
                let got = j as usize * ni as usize + i as usize;
                let want = brute_force(lats, lons, (lat, lon));
                let (d_got, d_want) = (
                    central_angle((lats[got], lons[got]), (lat, lon)),
                    central_angle((lats[want], lons[want]), (lat, lon)),
                );
                assert!(d_got <= d_want + 1e-12, "({lat}, {lon}): {got} for {want}");
            }
        }
    }
    f64::from(answered) / f64::from(asked)
}

/// A regular grid of any aspect is answered everywhere inside it (#2650).
/// The cutoff was twice the nearest spacing, which on a grid whose rows are
/// much closer than its columns is the finer of the two, so a point halfway
/// between two columns found no cell: on 20 × 20 at 30°N with columns 1°
/// apart, 93% inside answered with rows 0.2° apart, 46% with 0.1°.
#[test]
fn a_regular_grid_of_any_aspect_is_answered_everywhere_inside() {
    for rows in [1.0, 0.25, 0.2, 0.1, 0.01, 0.001] {
        for (label, lat, lon) in [
            ("rows close", (30.0, 30.0 + 19.0 * rows), (0.0, 19.0)),
            ("columns close", (30.0, 49.0), (0.0, 19.0 * rows)),
        ] {
            let (lats, lons) = lattice(20, 20, lat, lon);
            let dense = SpatialIndex::new(20, 20, &lats, &lons).expect("index builds");
            let share = answered_inside(&dense, &lats, &lons);
            assert_eq!(share, 1.0, "{label}, {rows}°: {share}");
            // One center missing, given as a fill value and cell by cell:
            // the two measure their neighbors alike.
            let mut holed = lats.clone();
            holed[210] = f64::NAN;
            let filled = SpatialIndex::new(20, 20, &holed, &lons).expect("index builds");
            let cells: Vec<u32> = (0..400).filter(|&k| k != 210).collect();
            let pick = |v: &[f64]| cells.iter().map(|&k| v[k as usize]).collect::<Vec<_>>();
            let sparse = SpatialIndex::from_cells(20, 20, &cells, &pick(&lats), &pick(&lons))
                .expect("index builds");
            assert_eq!(sparse.max_chord(), filled.max_chord(), "{label}, {rows}°");
            let share = answered_inside(&filled, &holed, &lons);
            assert_eq!(share, 1.0, "{label}, {rows}°, one missing: {share}");
        }
    }
}

/// A grid whose columns are unevenly spaced, 0.2° and 1° apart in turn,
/// under rows 0.01° apart, is answered across its wider gaps as well
/// (#2650): each center's cell is measured to its farther neighbor on each
/// axis, not its nearer one.
#[test]
fn a_grid_with_uneven_columns_is_answered_across_its_wider_gaps() {
    let columns: Vec<f64> = (0..20)
        .map(|i| f64::from(i / 2) * 1.2 + f64::from(i % 2) * 0.2)
        .collect();
    let (mut lats, mut lons) = (Vec::new(), Vec::new());
    for j in 0..20 {
        for &lon in &columns {
            lats.push(30.0 + f64::from(j) * 0.01);
            lons.push(lon);
        }
    }
    let ix = SpatialIndex::new(20, 20, &lats, &lons).expect("index builds");
    let share = answered_inside(&ix, &lats, &lons);
    assert_eq!(share, 1.0, "{share}");
}

/// A 2-D grid whose rows each sit at one point measures no spacing, as one
/// whose cells all share a place does: the cells' array neighbors are a
/// degree apart down the column, but nearly every center shares its place
/// with another, so the cutoff stays zero and a caller refuses it (#420).
#[test]
fn a_grid_whose_rows_each_sit_at_one_point_measures_no_spacing() {
    let lats: Vec<f64> = (0..9).map(|k| 10.0 + f64::from(k / 3)).collect();
    let ix = SpatialIndex::new(3, 3, &lats, &[20.0; 9]).expect("index builds");
    assert_eq!(ix.max_chord(), 0.0);
}

/// The cutoff of a grid whose spacing is about the same both ways is still
/// twice its nearest spacing: an anisotropic grid's cutoff covers its
/// coarser direction only where that direction is more than about 3.04
/// times the finer one, where 1.25 times the half diagonal passes twice the
/// finer spacing (#2650).
#[test]
fn a_square_grid_keeps_twice_its_nearest_spacing() {
    let (lats, lons) = lattice(20, 20, (-1.0, 1.0), (-1.0, 1.0));
    let ix = SpatialIndex::new(20, 20, &lats, &lons).expect("index builds");
    let spacing = (2.0f64 / 19.0).to_radians();
    let want = 2.0 * 2.0 * (spacing / 2.0).sin();
    assert!(
        (ix.max_chord() - want).abs() < 1e-6 * want,
        "{} for {want}",
        ix.max_chord()
    );
}

/// An anisotropic grid's cutoff still refuses a point a few of its coarser
/// cells off its edge, the way an isotropic grid's does (#2650).
#[test]
fn an_anisotropic_grid_still_refuses_a_point_well_off_its_edge() {
    let (lats, lons) = lattice(20, 20, (30.0, 31.9), (0.0, 19.0));
    let ix = SpatialIndex::new(20, 20, &lats, &lons).expect("index builds");
    assert!(ix.nearest(31.0, 9.5).is_some(), "inside");
    assert!(ix.nearest(31.0, 23.0).is_none(), "four columns east");
    assert!(ix.nearest(36.0, 9.5).is_none(), "four degrees north");
}

/// A 2-D grid whose array neighbors are not neighbors on the ground, a mesh
/// stored in a 2-D array in no spatial order, keeps the cutoff of its
/// nearest spacing: the far array neighbors say nothing about its cells, so
/// they never widen the cutoff to paint off its edge (#2650).
#[test]
fn a_grid_in_no_spatial_order_keeps_its_nearest_cutoff() {
    let (lats, lons) = lattice(20, 20, (30.0, 31.9), (0.0, 19.0));
    let ordered = SpatialIndex::new(20, 20, &lats, &lons).expect("index builds");
    // A fixed permutation: 400 and 137 are coprime.
    let order: Vec<usize> = (0..400).map(|k| (k * 137) % 400).collect();
    let pick = |v: &[f64]| order.iter().map(|&k| v[k]).collect::<Vec<_>>();
    let shuffled = SpatialIndex::new(20, 20, &pick(&lats), &pick(&lons)).expect("index builds");
    // Twice the 0.1° row spacing, as a chord.
    let nearest = 2.0 * 2.0 * (0.1f64.to_radians() / 2.0).sin();
    assert!(
        (shuffled.max_chord() - nearest).abs() < 1e-6 * nearest,
        "{} for {nearest}",
        shuffled.max_chord()
    );
    assert!(
        ordered.max_chord() > 2.0 * nearest,
        "{}",
        ordered.max_chord()
    );
    assert!(shuffled.nearest(31.0, 23.0).is_none(), "four columns east");
}

/// A grid whose rows are much closer than its columns has the cutoff of
/// 1.25 times its cells' half diagonal (#2650, orchestrator decision on PR
/// #2652). The middle of a quad is half its diagonal from each corner, so
/// that covers it with a quarter to spare; twice it drew a satellite swath's
/// rim 65 km out where 1.25 times it draws 41 km.
#[test]
fn an_anisotropic_grid_reaches_a_quarter_past_its_half_diagonal() {
    let (lats, lons) = lattice(20, 20, (0.0, 0.019), (0.0, 19.0));
    let ix = SpatialIndex::new(20, 20, &lats, &lons).expect("index builds");
    let chord = |deg: f64| 2.0 * (deg.to_radians() / 2.0).sin();
    let want = 1.25 * chord(1.0).hypot(chord(0.001)) / 2.0;
    assert!(
        (ix.max_chord() - want).abs() < 1e-6 * want,
        "{} for {want}",
        ix.max_chord()
    );
}

/// A grid whose rows are shuffled along one axis only keeps the cutoff of
/// its nearest spacing (#2650 review). Each center's nearest is still the
/// next one along its row, an array neighbor, but its neighbors down the
/// array are rows 7° away, and the middle of a quad spanning them lies
/// nearer the rows between. Measured as a cell, the cutoff was about 13°,
/// twice the half diagonal to a row 13° away.
#[test]
fn a_grid_with_its_rows_shuffled_keeps_its_nearest_cutoff() {
    let (lats, lons) = lattice(20, 20, (30.0, 49.0), (0.0, 1.9));
    let pick = |v: &[f64]| {
        (0..20)
            .flat_map(|j| {
                let row = (j * 7) % 20;
                v[row * 20..row * 20 + 20].to_vec()
            })
            .collect::<Vec<_>>()
    };
    let shuffled = SpatialIndex::new(20, 20, &pick(&lats), &pick(&lons)).expect("index builds");
    let ordered = SpatialIndex::new(20, 20, &lats, &lons).expect("index builds");
    // Twice the 0.1° column spacing at 30°N, the widest of its rows.
    let nearest = 2.0 * 2.0 * ((0.1f64 * 30f64.to_radians().cos()).to_radians() / 2.0).sin();
    assert!(
        (shuffled.max_chord() - nearest).abs() < 1e-3 * nearest,
        "{} for {nearest}",
        shuffled.max_chord()
    );
    assert!(
        ordered.max_chord() > 3.0 * nearest,
        "{}",
        ordered.max_chord()
    );
    assert!(shuffled.nearest(39.5, 0.95).is_none(), "between two rows");
}

/// A narrow strip far from the equator is measured as cells (#2650 review).
/// The middle of a quad on two parallels, read from the unit vectors, sits
/// poleward of the parallel halfway between them, by about 0.004° for
/// columns 2° apart at 60°N, here past the strip's top row. The nearest
/// center to it is then a top-row point a hair nearer than the quad's
/// corners, so the check that the middle is nearer one of the corners than
/// any other center allows a hundredth more distance. Without it, only the
/// top row, under 5% of the cells, was measured.
#[test]
fn a_narrow_strip_far_from_the_equator_is_measured_as_cells() {
    let (lats, lons) = lattice(20, 40, (60.0, 60.00039), (0.0, 38.0));
    let ix = SpatialIndex::new(20, 40, &lats, &lons).expect("index builds");
    let rows = 2.0 * 2.0 * (0.00001f64.to_radians() / 2.0).sin();
    assert!(
        ix.max_chord() > 1000.0 * rows,
        "{} for {rows}",
        ix.max_chord()
    );
    assert_eq!(answered_inside(&ix, &lats, &lons), 1.0);
}

/// A global grid keeps every meridian whatever cutoff is set (#2651). The
/// tolerance under which two longitudes are one meridian was a hundredth of
/// the cutoff, so a cutoff set past about fifty spacings took in the grid's
/// own 0.5° gaps, found a real gap, and reported 359.5° (-177..182.5).
#[test]
fn a_global_grid_covers_every_meridian_whatever_its_cutoff() {
    let (lats, lons) = lattice(720, 60, (-60.0, 60.0), (0.0, 359.5));
    let ix = SpatialIndex::new(720, 60, &lats, &lons).expect("index builds");
    for km in [0.0, 500.0, 2_000.0, 3_000.0, 6_000.0, 10_000.0] {
        let set = if km == 0.0 {
            ix.clone()
        } else {
            ix.clone().with_max_distance(km * 1_000.0, 6_371_000.0)
        };
        let LonLatBox {
            lon_min, lon_max, ..
        } = set.lonlat_bbox().expect("a box");
        assert_eq!((lon_min, lon_max), (-180.0, 180.0), "{km} km");
        let window = GridGeometry::Lookup(set).render_window().expect("a window");
        assert_eq!(
            (window.lon_min, window.lon_max),
            (-180.0, 180.0),
            "{km} km window"
        );
    }
}

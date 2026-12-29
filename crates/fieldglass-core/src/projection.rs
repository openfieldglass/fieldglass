//! The map projections GRIB and NetCDF grids use, each with a type for its
//! parameters and a projector that converts between latitude and longitude
//! and a position on the grid. It also has [`GridGeometry`], one type for
//! where any grid sits on the Earth, and the [`PlanarGridProjector`] trait the
//! projected grids share.
//!
//! A file's grid is a rectangle of values, but the Earth is round, so the file
//! also says how the rectangle lies over it: evenly in latitude and longitude,
//! or flattened onto a plane by a map projection. Each way is a grid family,
//! with a submodule of its own:
//!
//! - [`latlon`], evenly spaced latitude and longitude;
//! - [`rotated_latlon`], the same on a globe turned so its pole sits
//!   somewhere else;
//! - [`gaussian`], rows at the latitudes global spectral models use;
//! - [`mercator`], Mercator;
//! - [`lambert`], Lambert conformal conic;
//! - [`polar_stereo`], polar stereographic;
//! - [`lambert_azimuthal`], Lambert azimuthal equal-area;
//! - [`transverse_mercator`], transverse Mercator;
//! - [`geostationary`], the view from a geostationary satellite.
//!
//! [`crs`] is not a family: it turns a coordinate reference system stated by
//! its parameters, as GeoTIFF and CF state one, and an affine transform into
//! the family that places it.
//!
//! Every public item of the submodules is also available from this module.
//!
//! Each family converts in both directions. Going from a grid position to a
//! latitude and longitude places a point, for export, contours and reading the
//! value under a cursor. Going from a latitude and longitude to a grid
//! position is what drawing a field onto a map needs: for each pixel, which
//! cell lies under it. That answer is a [`GridIndex`], a fractional column and
//! row, or `None` when the point is off the grid. The tests that check the two
//! directions agree live in this module.
//!
//! # Shared pieces
//!
//! - [`GridGeometry`] is where a grid sits on the Earth, with one variant per
//!   family. Its methods place points, give the grid's bounds as a
//!   [`LonLatBox`], and describe the projection in PROJ's terms.
//!   [`GridFingerprint`] tells grids apart by the parameters the file stated,
//!   even when they couldn't be built.
//! - [`PlanarGridProjector`] is the trait shared by the families whose plane
//!   is measured in meters: Lambert, polar stereographic, transverse Mercator
//!   and Lambert azimuthal. A family supplies its projection math and grid
//!   layout, and the trait provides grid positions, corners and bounds from
//!   them. [`SnapEps`] sets how far past a grid's edge a computed position may
//!   fall and still count as on the edge.
//! - [`Scan`] records the direction a file walked its grid, and
//!   [`CornerPair`] the first and last points it states.
//! - [`PlaneAffine`] and [`PlaneUnits`] say where a grid sits in its own
//!   projection plane, and in what units.
//! - [`GridResampling`] says which kinds of resampling a grid allows.
//! - [`normalize_lon`] wraps a longitude into the range −180 to 180, and
//!   [`is_oblate_spheroid`] checks that two axis lengths describe an Earth a
//!   projection can be built on.

use crate::error::quoted;
use std::f64::consts::PI;

pub mod crs;
pub mod gaussian;
pub mod geostationary;
pub mod lambert;
pub mod lambert_azimuthal;
pub mod latlon;
pub mod mercator;
pub mod polar_stereo;
pub mod rotated_latlon;
pub mod transverse_mercator;

use mercator::mercator_ordinate;

// Re-exported so the split is invisible from outside: every one of these has
// been reachable at `fieldglass_core::projection::<name>` since before the
// families had modules of their own.
pub use crs::{
    CrsParams, CrsRefusal, CrsRefusalKind, Earth, RasterTransform, RasterType, raster_geometry,
};
pub use gaussian::{
    GaussianParams, GaussianProjector, expand_reduced_to_regular, gaussian_latitudes,
    is_octahedral_pl, reduced_gaussian_sub_area_points, reduced_grid_is_global,
    reduced_raster_lon_last, reduced_raster_width,
};
pub use geostationary::{GeostationaryParams, GeostationaryProjector};
pub use lambert::{LambertParams, LambertProjector};
pub use lambert_azimuthal::{LambertAzimuthalParams, LambertAzimuthalProjector};
pub use latlon::{
    LatLonParams, eastward_lon_span, latlon_inverse, latlon_point, lon_grid_is_global,
};
pub use mercator::{MercatorParams, mercator_inverse, mercator_point};
pub use polar_stereo::{PolarStereoParams, PolarStereoProjector};
pub use rotated_latlon::{RotatedLatLonParams, RotatedLatLonProjector, rotated_latlon_point};
pub use transverse_mercator::{TransverseMercatorParams, TransverseMercatorProjector};

// Crate-internal: `GridGeometry` dispatches Gaussian queries through the
// recompute-per-call form rather than holding a projector. Not part of the
// crate's public contract — a caller reaches the same maths through
// [`GaussianProjector`]. The rotation pair (`rotate_latlon` / `unrotate_latlon`)
// is `pub(crate)` in its own module and named from there, as is each family's
// `*Constants`: a projector derives its own and no signature names one.
pub(crate) use gaussian::gaussian_inverse;

/// Earth radius used by Lambert projection math. WMO `shapeOfTheEarth = 6`
/// (spherical, R = 6 371 229 m) is the GRIB default; other shapes resolve
/// to nearby radii and the projection error is negligible at the scales
/// Fieldglass renders.
///
/// TODO: §3 GDS carries the actual `shape_of_earth` (and for oblate
/// spheroids: custom radius / axis lengths). Plumb that through
/// `LambertParams` / `GaussianParams` once we get a fixture whose
/// projection error against eccodes is visible at pixel scale.
/// Default spherical Earth radius: WMO GRIB2 code table 3.2 shape 6, the value
/// most operational GRIB2 producers declare. A message that declares its own
/// earth shape should pass that instead — the projections are sensitive to it.
/// Being off by one part in 1700 (GRIB1's 6 367 470 m) misplaces the far corner
/// of a continental grid by several kilometres.
pub const DEFAULT_EARTH_RADIUS_M: f64 = 6_371_229.0;

const DEG2RAD: f64 = PI / 180.0;
const RAD2DEG: f64 = 180.0 / PI;

/// Output of any inverse map: a fractional source-grid index, or `None`
/// when the requested `(lat, lon)` lies outside the grid coverage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridIndex {
    /// Fractional column. `0.0` is the first column's center.
    pub i: f64,
    /// Fractional row. `0.0` is the first row's center.
    pub j: f64,
}

/// Clamp `v` onto `[min(a,b), max(a,b)]` only when it sits within `eps` just
/// outside the range; otherwise return it unchanged. Used to absorb rotation
/// round-off at a grid edge without masking a genuinely out-of-range value.
///
/// Shared: the planar projectors snap a fractional grid index onto the raster,
/// geostationary snaps its scan-angle index, and the rotated lat/lon family
/// snaps a rotated coordinate back onto its declared corners.
fn snap_to_range(v: f64, a: f64, b: f64, eps: f64) -> f64 {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    if v < lo && v >= lo - eps {
        lo
    } else if v > hi && v <= hi + eps {
        hi
    } else {
        v
    }
}

/// Whether a fractional `index` along an axis of `n` points lies in the band
/// `margin` cells wide past either outer point. Always `false` for a zero
/// margin, so an inverse that asks it only where its own extent test failed
/// answers exactly as it did without one.
fn within_margin(index: f64, n: u32, margin: f64) -> bool {
    margin > 0.0 && (-margin..=f64::from(n) - 1.0 + margin).contains(&index)
}

// ---------------------------------------------------------------------------
// Planar grids (Lambert, polar stereographic): shared corner geometry
// ---------------------------------------------------------------------------

/// Apply the GRIB scanning-mode sign to a planar projection's grid spacings.
///
/// Both GRIB1 and GRIB2 store Dx/Dy as unsigned magnitudes and carry the scan
/// direction in separate flags. The planar projectors map a point to a grid
/// index by `i = (x - origin_x) / dx`, `j = (y - origin_y) / dy` in the
/// LoV-oriented projection plane, so the increment sign *is* the scan
/// direction: `i` runs −x when it scans negatively, and `j` runs −y
/// (north→south) unless it scans positively. Default-scan grids keep positive
/// values.
///
/// Every caller that walks from the first scanned point to another grid point
/// needs this, which is why it lives beside the projectors rather than in one
/// of the format crates: the grid's declared corner is the *first scanned*
/// point, so stepping the wrong way puts the far corner on the wrong side of
/// it entirely.
pub fn signed_grid_increments(
    dx: f64,
    dy: f64,
    i_scans_negatively: bool,
    j_scans_positively: bool,
) -> (f64, f64) {
    let sdx = if i_scans_negatively {
        -dx.abs()
    } else {
        dx.abs()
    };
    let sdy = if j_scans_positively {
        dy.abs()
    } else {
        -dy.abs()
    };
    (sdx, sdy)
}

/// What resampling a grid's geometry can support.
///
/// Lives here rather than beside `warp::Resampling` because [`GridGeometry`]
/// reports it and must stay outside the `render` feature — the format crates
/// take `core` with `default-features = false`. The rule it stands for is
/// applied on the render side, by `warp::Resampling::from_grid`. Both are
/// named in prose rather than linked for that reason: an intra-doc link from
/// here into `warp` does not resolve in the build this type exists to serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum GridResampling {
    /// A raster grid: the fractional part of a [`GridIndex`] is a position
    /// inside the cell and `(i + 1, j)` is the neighbor to its east, so
    /// blending between them is meaningful.
    Any,
    /// A lookup grid: the answer is a cell, not a position within one.
    /// Index-adjacent cells need not be spatially adjacent — a tripolar ocean
    /// grid folds — so blending `(i, j)` with `(i + 1, j)` would average two
    /// places that are nowhere near each other.
    NearestOnly,
}

/// The edge tolerance a projection whose round trip closes to float noise
/// needs: a nanometre of a grid cell — far above the round-off a well-behaved
/// round trip leaves, far below any real offset.
///
/// One value rather than two, because it is one rule. It is the default for
/// [`PlanarGridProjector::snap_eps`] and what [`GeostationaryProjector::
/// inverse`] uses; geostationary cannot implement that trait, since its grid
/// coordinates are scan angles in radians rather than projected metres.
///
/// # Which families snap, and which do not
///
/// #490 survived because nothing wrote this down. Keep it current when a
/// family is added:
///
/// | Family | Snap | Unit |
/// | --- | --- | --- |
/// | Lambert, polar stereo, transverse Mercator | [`PlanarGridProjector::snap_eps`] default | cell fractions |
/// | Lambert azimuthal | same hook, overridden | metres (its authalic series carries real error) |
/// | Rotated lat/lon | its own `EDGE_EPS` | **degrees**, applied in rotated space before [`latlon_inverse`] |
/// | Geostationary | this constant | cell fractions |
/// | lat/lon, Mercator, Gaussian | **none** | — |
///
/// The last row is deliberate, not an oversight of the #490 kind. Those three
/// invert by undoing their own forward arithmetic (`(lat - lat_first) / dlat`),
/// so the round trip closes to ~1e-13 cells and cannot cross a bound. A family
/// whose inverse is a *different computation* from its forward — geostationary
/// intersects a ray with an ellipsoid — has no such guarantee and needs the
/// snap. That is the question to ask of anything new, and
/// `tests/grid_round_trip.rs` is where the answer is checked.
pub const DEFAULT_SNAP_EPS: SnapEps = SnapEps::Cells(1e-9);

/// How far past a grid edge a computed index may sit and still be snapped
/// back onto it. See [`PlanarGridProjector::snap_eps`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SnapEps {
    /// A fraction of a grid cell, applied identically on both axes. What a
    /// projection whose round trip closes to float noise needs.
    Cells(f64),
    /// A distance in projected metres, divided by each axis' spacing. What a
    /// projection whose round trip carries a real, ground-scale error needs:
    /// the tolerance is then a property of the Earth, not of the cell, and a
    /// fixed cell fraction would be far too tight on a coarse grid.
    Metres(f64),
}

impl SnapEps {
    /// The `(i, j)` tolerances, in cell fractions, for a grid of this spacing.
    fn per_axis(self, dx: f64, dy: f64) -> (f64, f64) {
        match self {
            SnapEps::Cells(e) => (e, e),
            SnapEps::Metres(m) => (m / dx.abs(), m / dy.abs()),
        }
    }
}

/// The shared body of every family whose plane is projected metres — Lambert,
/// polar stereographic, transverse Mercator, Lambert azimuthal.
///
/// An implementor supplies the four primitives below; the grid-index, corner
/// and bounding-box machinery is provided here, so a new planar family gets
/// them without restating the walk. The geographic families and the space view
/// do not implement it: their axes are degrees and scan angles respectively.
pub trait PlanarGridProjector {
    /// Grid origin (first scanned point) in projected metres.
    fn grid_origin(&self) -> (f64, f64);
    /// `(ni, nj)` grid dimensions in points.
    fn grid_dims(&self) -> (u32, u32);
    /// `(dx, dy)` spacing in metres at the latitude of true scale.
    fn grid_spacing(&self) -> (f64, f64);
    /// Inverse-project projected metres back to `(lat, lon)` in degrees.
    fn inverse_lonlat(&self, x: f64, y: f64) -> (f64, f64);
    /// Forward-project `(lat, lon)` in degrees to projected metres — the
    /// direction [`Self::inverse_lonlat`] undoes. [`Self::inverse`] walks it:
    /// a grid index is `(forward_xy(lat, lon) - origin) / spacing`.
    fn forward_xy(&self, lat: f64, lon: f64) -> (f64, f64);

    /// Whether this projector can place `(lat, lon)` at all, asked before the
    /// forward map runs. Two kinds of answer live here. A projection whose own
    /// constants are degenerate rejects every point; one with a singularity
    /// within reach could reject the region that would hit it.
    ///
    /// Every implementor is currently the first kind, and each answers with its
    /// own `is_well_defined` rather than restating the rule — polar
    /// stereographic joined them in #603. No planar family needs the second: a
    /// point the forward map cannot reach either goes non-finite, which
    /// [`Self::inverse`] rejects on its own, or lands so far out that the
    /// extent check drops it (polar stereographic's opposite hemisphere is the
    /// case, where the forward `tan` grows to ~1e23 metres without ever
    /// reaching `inf`).
    ///
    /// The default accepts everything. [`Self::inverse`] already rejects a
    /// non-finite argument and a non-finite forward result, so a projector
    /// needs this only for a case those two miss.
    fn accepts(&self, _lat: f64, _lon: f64) -> bool {
        true
    }

    /// How far outside the grid an index may land and still be snapped back
    /// onto the edge.
    ///
    /// The projection arithmetic carries round-off — enough to push a point
    /// sitting exactly *on* a grid edge a hair outside it and have the extent
    /// check reject it, dropping the outermost row or column to background.
    /// The default is a nanometre of a grid cell: far above the round-off a
    /// well-behaved round trip leaves, far below any real offset. It is the
    /// same rule, for the same reason, that the rotated lat/lon inverse
    /// applies. Override it where the round trip is not exact to float noise.
    ///
    /// A new implementor inherits this without being asked, and getting it
    /// wrong is silent: the symptom is a missing outer row in a render, not an
    /// error. Check a new projector against its own
    /// [`grid_corners_lonlat`](Self::grid_corners_lonlat) — all four must come
    /// back through [`inverse`](Self::inverse) inside the grid.
    /// `tests/planar_inverse_golden.rs` does that for the projectors in its
    /// table; add yours to it.
    fn snap_eps(&self) -> SnapEps {
        DEFAULT_SNAP_EPS
    }

    /// `(lat, lon)` → fractional source-grid index, or `None` when the point
    /// falls outside the `ni × nj` extent or the projection cannot place it.
    ///
    /// The body every planar grid shares: reject what cannot be placed, walk
    /// the forward map, divide out the origin and the spacing, and let
    /// [`Self::snap_eps`] rescue a point that round-off pushed just past an
    /// edge. What differs between projections is in the three hooks, not here.
    fn inverse(&self, lat: f64, lon: f64) -> Option<GridIndex> {
        if !lat.is_finite() || !lon.is_finite() || !self.accepts(lat, lon) {
            return None;
        }
        let (ni, nj) = self.grid_dims();
        let (dx, dy) = self.grid_spacing();
        // A one-point axis has no cell to interpolate across, and a zero
        // spacing would divide the whole plane onto one index.
        if ni < 2 || nj < 2 || dx == 0.0 || dy == 0.0 {
            return None;
        }
        let (x, y) = self.forward_xy(lat, lon);
        if !x.is_finite() || !y.is_finite() {
            // The forward map hit a singularity — a pole for the conics, the
            // antipode of the tangent point for the azimuthals.
            return None;
        }
        let (ox, oy) = self.grid_origin();
        let (i_max, j_max) = (ni as f64 - 1.0, nj as f64 - 1.0);
        let (eps_i, eps_j) = self.snap_eps().per_axis(dx, dy);
        let i = snap_to_range((x - ox) / dx, 0.0, i_max, eps_i);
        let j = snap_to_range((y - oy) / dy, 0.0, j_max, eps_j);
        if i < 0.0 || i > i_max || j < 0.0 || j > j_max {
            return None;
        }
        Some(GridIndex { i, j })
    }

    /// [`Self::inverse`], also answering points up to `margin` cells beyond the
    /// outer rows and columns (see [`GridGeometry::cell_inverse_at`]). The
    /// plane is the projection's own past the grid's edge too, so the index
    /// only stops being clipped there.
    fn inverse_within(&self, lat: f64, lon: f64, margin: f64) -> Option<GridIndex> {
        if margin <= 0.0 {
            return self.inverse(lat, lon);
        }
        if !lat.is_finite() || !lon.is_finite() || !self.accepts(lat, lon) {
            return None;
        }
        let (ni, nj) = self.grid_dims();
        let (dx, dy) = self.grid_spacing();
        // A one-point axis has no cell to interpolate across, and a zero
        // spacing would divide the whole plane onto one index.
        if ni < 2 || nj < 2 || dx == 0.0 || dy == 0.0 {
            return None;
        }
        let (x, y) = self.forward_xy(lat, lon);
        if !x.is_finite() || !y.is_finite() {
            // The forward map hit a singularity — a pole for the conics, the
            // antipode of the tangent point for the azimuthals.
            return None;
        }
        let (ox, oy) = self.grid_origin();
        let (i_max, j_max) = (ni as f64 - 1.0, nj as f64 - 1.0);
        let (eps_i, eps_j) = self.snap_eps().per_axis(dx, dy);
        let i = snap_to_range((x - ox) / dx, 0.0, i_max, eps_i);
        let j = snap_to_range((y - oy) / dy, 0.0, j_max, eps_j);
        if i < -margin || i > i_max + margin || j < -margin || j > j_max + margin {
            return None;
        }
        Some(GridIndex { i, j })
    }

    /// `(lat, lon)` of grid point `(i, j)`: step out from the origin in
    /// projected metres and invert. The forward geolocation every planar grid
    /// (Lambert, polar stereographic) shares — the same `origin + i·d` walk
    /// [`Self::lonlat_bbox`] already does along the perimeter, opened up to the
    /// grid interior.
    fn grid_point_lonlat(&self, i: u32, j: u32) -> (f64, f64) {
        let (ox, oy) = self.grid_origin();
        let (dx, dy) = self.grid_spacing();
        self.inverse_lonlat(ox + i as f64 * dx, oy + j as f64 * dy)
    }

    /// The four grid corners in projected metres, ordered: origin, far-x
    /// edge, far-y edge, opposite corner.
    fn grid_corners_xy(&self) -> [(f64, f64); 4] {
        let (ox, oy) = self.grid_origin();
        let (ni, nj) = self.grid_dims();
        let (dx, dy) = self.grid_spacing();
        let ex = (ni as f64 - 1.0) * dx;
        let ey = (nj as f64 - 1.0) * dy;
        [(ox, oy), (ox + ex, oy), (ox, oy + ey), (ox + ex, oy + ey)]
    }

    /// The four grid corners as `(lat, lon)` in degrees. Longitudes are
    /// returned as the inverse produces them (may fall outside [-180, 180]);
    /// callers that need a normalized value should wrap it themselves.
    fn grid_corners_lonlat(&self) -> [(f64, f64); 4] {
        self.grid_corners_xy()
            .map(|(x, y)| self.inverse_lonlat(x, y))
    }

    /// `(lat, lon)` of the last scanned grid point — the corner diagonally
    /// opposite the origin. Same longitude caveat as [`Self::grid_corners_lonlat`].
    fn last_grid_point_lonlat(&self) -> (f64, f64) {
        self.grid_corners_lonlat()[3]
    }

    /// Axis-aligned lat/lon bounding box of the grid.
    ///
    /// The box is taken over a dense sample of the grid **perimeter**, not
    /// just the four corners. A planar grid edge is a straight line in
    /// projected metres but a *curve* in lat/lon, and its lat/lon extrema
    /// generally fall in the interior of an edge — the classic case is the
    /// point of an edge closest to the projection pole, which maximizes
    /// latitude and sits nowhere near a corner. Sampling only the corners
    /// badly underestimates the extent (e.g. the CMC polar grid: corners cap
    /// at 60°N while the top edge reaches ~80.6°N). Interior grid points can't
    /// exceed the perimeter's lat/lon range for a pole-exterior grid, so the
    /// boundary walk is sufficient.
    ///
    /// The longitude extent is the **minimum enclosing arc** of the perimeter
    /// samples, found as the complement of the largest empty gap between
    /// adjacent (sorted, wrapped) sample longitudes. This yields a tight,
    /// continuous span for a grid straddling the ±180° antimeridian and, unlike
    /// a single-reference unwrap, stays correct for grids whose azimuthal
    /// extent exceeds 180° (e.g. a wide Lambert tile). The result is recentered
    /// so its midpoint lies in [-180, 180]; `lon_min` may still be `< -180` (or
    /// `lon_max > 180`) to describe a dateline-spanning window — intentional,
    /// since the warp consumes it through periodic trig.
    ///
    /// A grid that fully *surrounds* the projection pole has no empty gap, so
    /// this arc degenerates; detect that with
    /// [`PolarStereoProjector::pole_inside_grid`] and override to the full 360°.
    ///
    /// A grid with no projectable perimeter point at all reports the **empty
    /// box** at null island. Callers that must tell that apart from a real box
    /// there — [`GridGeometry::lonlat_bbox`] does, because the empty box frames
    /// a render on nothing — ask [`Self::placed_lonlat_bbox`] instead.
    fn lonlat_bbox(&self) -> LonLatBox {
        self.placed_lonlat_bbox()
            .unwrap_or(LonLatBox::new(0.0, 0.0, 0.0, 0.0))
    }

    /// [`Self::lonlat_bbox`], but `None` rather than the empty box when the
    /// projection can place no part of the grid.
    ///
    /// The perimeter walk skips samples that are not points on Earth, so a grid
    /// lying wholly outside the projection's reach leaves it with nothing to
    /// bound. `lonlat_bbox` reports `(0, 0, 0, 0)` there, which is
    /// indistinguishable from a real degenerate box at null island and which
    /// [`GridGeometry`] used to hand to a warp as its default window — a
    /// zero-extent render at 0°N 0°E instead of "this grid cannot be placed".
    fn placed_lonlat_bbox(&self) -> Option<LonLatBox> {
        // Subdivisions per edge. 512 puts samples ~16 km apart on an 8000 km
        // edge — fine enough to pin the closest-to-pole latitude to ~0.03°
        // while staying a trivial ~2k inverse projections regardless of grid
        // size.
        const PER_EDGE: u32 = 512;

        let (ox, oy) = self.grid_origin();
        let (ni, nj) = self.grid_dims();
        let (dx, dy) = self.grid_spacing();
        let ex = (ni as f64 - 1.0) * dx;
        let ey = (nj as f64 - 1.0) * dy;

        let mut lat_min = f64::INFINITY;
        let mut lat_max = f64::NEG_INFINITY;
        let mut lons: Vec<f64> = Vec::with_capacity(4 * (PER_EDGE as usize + 1));
        let mut visit = |x: f64, y: f64| {
            let (lat, lon) = self.inverse_lonlat(x, y);
            // Skip perimeter samples that are not points on Earth. Every planar
            // inverse here has somewhere it cannot answer: Lambert's blows up at
            // the projection pole, and Lambert azimuthal equal-area maps the
            // globe onto a disc whose outside is nowhere at all. One `NaN`
            // sample poisons `lon.rem_euclid(360.0)` and the whole longitude
            // bound with it, and a `NaN` bbox reaches the warp as target extent,
            // where it renders as an empty raster rather than as an error.
            //
            // A grid can legitimately be part-way off the disc — an oversized or
            // malformed §3.140 puts 1 369 of 1 600 points off it — and the right
            // answer for those is a box around the part that exists.
            if lat.is_finite() && lon.is_finite() {
                lat_min = lat_min.min(lat);
                lat_max = lat_max.max(lat);
                lons.push(lon.rem_euclid(360.0));
            }
        };
        for k in 0..=PER_EDGE {
            let t = k as f64 / PER_EDGE as f64;
            visit(ox + t * ex, oy); // bottom edge (j = 0)
            visit(ox + t * ex, oy + ey); // top edge (j = nj-1)
            visit(ox, oy + t * ey); // left edge (i = 0)
            visit(ox + ex, oy + t * ey); // right edge (i = ni-1)
        }

        // A perimeter with no projectable point at all — the whole grid is off
        // the map. Decline rather than report `±INFINITY`, which would
        // propagate into the target raster's size.
        if lons.is_empty() {
            return None;
        }

        // The longitude extent is the minimum enclosing arc of the perimeter
        // samples; see [`enclosing_lon_arc_of_samples`].
        let (lon_min, lon_max) = enclosing_lon_arc_of_samples(&mut lons);
        Some(LonLatBox::new(lat_min, lat_max, lon_min, lon_max))
    }
}

/// Whether a plane of radius `plane_radius_m` is wider than one cell of a grid
/// spaced `dx_metres` × `dy_metres`. The floor every planar family's
/// `is_well_defined` puts under the size of its own plane (#610).
///
/// All four of them place a raster measured in **metres** on a plane whose
/// entire content is a small multiple of that radius, and GRIB2 §3 lets a
/// message state the radius itself: shape-of-earth code 1 is "spherical, radius
/// specified by the data producer" as a scale factor and a scaled value, so
/// `scale = 6, value = 1` is a legal encoding of 1e-6 m. Every point on Earth
/// then projects to within a micrometre of the grid origin while the message
/// still declares a 12 km step, `(x − ox) / dx` is zero for all of them, and a
/// render samples cell (0, 0) for every pixel — a flat wash of one color with
/// nothing to say it is wrong. The `> 0.0` radius checks the constants already
/// make (#603) all pass: 1e-6 is a perfectly good positive number.
///
/// **Pass the plane's radius, not the declared Earth's.** They differ, and a
/// message states both halves. `2·R·k₀` is the polar stereographic plane, and
/// `LaD = 260°` puts `k₀` at 0.0076 with `R` perfectly ordinary; `k · rectifying
/// radius` is the transverse Mercator plane, and `k` reaches the projector as an
/// unguarded IEEE `f32`. Either collapses the plane on a healthy Earth, so a
/// caller that hands over `R` alone has fixed half the defect. The two conics
/// have no such second factor: Lambert is conformal with unit scale at its
/// standard parallels, and the Lambert azimuthal authalic constants stay within
/// a factor of √2 of `a`, so the declared axis *is* their plane radius.
///
/// **The floor is the grid's own step, not a number about planets.** The plane
/// holds roughly `R / |dx|` distinguishable columns, so `R / |dx| < 1` is
/// "the whole plane is inside one cell" — the failure above. It is a loose
/// floor, deliberately: the true column count is a few times that (a conic's
/// image is ~2πR wide, and polar stereographic and transverse Mercator are
/// unbounded at their singularities), and a grid admitted at `R / |dx| = 1.2`
/// still renders an almost-flat wash. Tightening it would mean choosing a
/// multiple, and the multiple differs per family; erring loose costs a bad
/// picture in a case no producer publishes, where erring tight costs a refused
/// real grid. It scales with the message, so a regional model on Mars, on the
/// Moon, or on a 500 km body keeps working, where an absolute metre threshold
/// would have to guess which planets are allowed. It is also the same kind of
/// statement as the `ox + dx != ox` guard these families already apply to a
/// grid origin: a relation between the raster and its plane rather than a
/// constant.
///
/// Two alternatives were tried against the real arithmetic first. A fixed metre
/// threshold is arbitrary and has to admit every radius a producer might state.
/// Comparing the grid's projected *span* against its origin does not fire at
/// all: on a 1e-6 m sphere the origin is ~1e-7 m and the span still ~1e6 m, so
/// the span is the one number that still looks healthy.
///
/// A grid with **no** spacing passes vacuously, and deliberately: a zero step
/// is a different defect with its own refusals — that same `ox + dx != ox`
/// origin guard, and the explicit `dx == 0.0` in
/// [`PlanarGridProjector::inverse`] — and folding it in here would put one rule
/// in two places. The committed `polar_stereographic_surface.grib2` fixture is
/// such a grid, so this is a case that occurs, not a hypothetical.
///
/// A non-positive or `NaN` radius fails both comparisons on its own, so this
/// needs no separate positivity clause. The per-family constants keep the
/// `is_finite` and `> 0.0` tests they already have, which catch a plane radius
/// of exactly zero or one that has gone non-finite — the two cases this floor
/// does not distinguish from any other refusal, and the ones an infinite
/// declared radius reaches.
pub fn plane_spans_a_grid_cell(plane_radius_m: f64, dx_metres: f64, dy_metres: f64) -> bool {
    dx_metres.abs() < plane_radius_m && dy_metres.abs() < plane_radius_m
}

/// Whether a semi-major and a semi-minor axis, in metres, describe an Earth a
/// projection can be built on: both finite and positive, and the body oblate
/// or a sphere (`semi_minor_m <= semi_major_m`).
///
/// A file can state either axis. GRIB2 Code Table 3.2's shapes 1, 3 and 7 take
/// a radius or two axes from the data producer, and a CF grid mapping states
/// `semi_major_axis` and `semi_minor_axis` as attributes, so zero, a negative
/// number, `NaN` and a prolate body all reach a reader. The table describes
/// only spheres and oblate spheroids, so a prolate pair is a corrupt message
/// rather than an exotic planet. PROJ (checked at 9.4.0) refuses every one of
/// these cases with "Must specify ellipsoid or sphere", so a CRS string built
/// from them names nothing a map library can use (#844).
///
/// The one rule for every family that takes axes: the transverse Mercator and
/// Lambert azimuthal constants and the geostationary projector all ask it, and
/// so do the readers that decide whether to build a grid at all.
pub fn is_oblate_spheroid(semi_major_m: f64, semi_minor_m: f64) -> bool {
    semi_major_m.is_finite()
        && semi_minor_m.is_finite()
        && semi_minor_m > 0.0
        && semi_minor_m <= semi_major_m
}

/// The floor every answer [`GridGeometry`] gives for a metre-plane family puts
/// under it, measured on the radius the **message declared** rather than on the
/// plane the projection derives from it.
///
/// Three conditions the projectors' own `is_well_defined` does not all cover:
/// the declared radius has to describe a sphere at all, the grid has to have a
/// step to walk, and that step has to fit inside the declared radius. The last
/// is the one that differs — [`plane_spans_a_grid_cell`] is applied inside
/// `is_well_defined` too, but against `2·R·k₀` for polar stereographic and
/// `k·rectifying_radius` for transverse Mercator, either of which can be the
/// larger or the smaller number. Both are asked, so a grid stating a cell
/// between them is refused rather than offered and then refused again.
///
/// The render measures the declared radius too (`fieldglass`'s
/// `require_declared_radius`, which names the number in its refusal), so this
/// is what keeps a grid's placement and the operations that need its points
/// in agreement. Asked only by [`reprojectable`](GridGeometry::reprojectable)
/// before #1002, it let a polar stereographic grid on an Earth smaller than one
/// cell but not than its own plane be placed, and then refused every contour,
/// arrow and long CSV.
///
/// The zero-step clause is here rather than left to [`plane_spans_a_grid_cell`],
/// which passes a spacing-free grid vacuously by design: a zero step is a
/// different defect, and the committed `polar_stereographic_surface.grib2`
/// fixture is one.
fn declared_plane_carries_the_grid(radius_m: f64, dx_metres: f64, dy_metres: f64) -> bool {
    radius_m.is_finite()
        && radius_m > 0.0
        && dx_metres != 0.0
        && dy_metres != 0.0
        && plane_spans_a_grid_cell(radius_m, dx_metres, dy_metres)
}

// The four metre-plane families' projectors, each with whether its plane
// resolves: the projector's own constants (`is_well_defined`) and the floor on
// the Earth the message declared (`declared_plane_carries_the_grid`). Every
// `GridGeometry` answer for these families starts here, so the two halves are
// asked together everywhere and the radius each family declares is named once.
// The `bool` is what `planar_grid_is_placeable` takes as `projection_resolves`.

fn lambert_resolving(p: &LambertParams) -> (LambertProjector, bool) {
    let proj = LambertProjector::new(*p);
    let resolves = declared_plane_carries_the_grid(p.earth_radius_m, p.dx_metres, p.dy_metres)
        && proj.is_well_defined();
    (proj, resolves)
}

fn polar_stereo_resolving(p: &PolarStereoParams) -> (PolarStereoProjector, bool) {
    let proj = PolarStereoProjector::new(*p);
    let resolves = declared_plane_carries_the_grid(p.earth_radius_m, p.dx_metres, p.dy_metres)
        && proj.is_well_defined();
    (proj, resolves)
}

fn transverse_mercator_resolving(
    p: &TransverseMercatorParams,
) -> (TransverseMercatorProjector, bool) {
    let proj = TransverseMercatorProjector::new(*p);
    let resolves = declared_plane_carries_the_grid(p.semi_major_m, p.dx_metres, p.dy_metres)
        && proj.is_well_defined();
    (proj, resolves)
}

fn lambert_azimuthal_resolving(p: &LambertAzimuthalParams) -> (LambertAzimuthalProjector, bool) {
    let proj = LambertAzimuthalProjector::new(*p);
    let resolves = declared_plane_carries_the_grid(p.semi_major_m, p.dx_metres, p.dy_metres)
        && proj.is_well_defined();
    (proj, resolves)
}

/// Whether a planar grid can be placed on the Earth at all — the one predicate
/// [`GridGeometry::forward`], [`GridGeometry::lonlat_bbox`],
/// [`GridGeometry::plane_affine`] and [`GridGeometry::inverse`] gate on, so that
/// none of them can answer for a grid the others decline.
///
/// Two conditions, and a message can fail either one on its own.
///
/// `projection_resolves` is whether the plane is real. `GridGeometry` passes the
/// projector's own constants check *and* the floor on the Earth the message
/// declared, together: it is an argument rather than read off the trait because
/// `is_well_defined` is inherent on each of the four planar projectors rather
/// than a trait method — the same shape the GRIB readers' `finite_lonlat`
/// helpers use — and because the declared radius is the message's, not the
/// projector's. A `false` from the first half means
/// [`PlanarGridProjector::accepts`] rejects every point. The arithmetic does not
/// necessarily go non-finite there: a Lambert cone on a declared radius of zero
/// reports every grid point at the south pole, which reads downstream as a
/// coordinate rather than as a broken grid. [`plane_spans_a_grid_cell`] rides in
/// through this argument twice, against the family's own plane and against the
/// declared Earth, which is why an Earth small enough to fit inside one grid
/// cell is refused here without a second condition of its own (#610, #1002).
///
/// The second is that the *raster* has a resolvable position in the plane the
/// projection defines. A grid may state a first point the forward map sends to
/// infinity — a §3.30 corner at the pole opposite its cone — or merely so far
/// out that one grid step no longer changes it: a §3.20 corner at the far pole
/// puts the origin at ~1.9e23 m, where adding a 60 km step is a no-op in `f64`
/// and every grid point collapses onto one position. `inverse` divides by that
/// step and refuses both, so these answers must too. What this deliberately does
/// **not** check is `ni`/`nj` — see [`GridGeometry::forward`], which still names
/// the point of a raster too thin for `inverse` to interpolate across.
///
/// Public because the display path asks it directly: `fieldglass`'s render
/// module gates a warp on it before building the inverse map, so the grid it
/// offers to reproject is the same grid [`GridGeometry::forward`],
/// [`GridGeometry::lonlat_bbox`] and [`GridGeometry::reprojectable`] answer for
/// (#572). It takes `is_well_defined` as an argument rather than calling it
/// because that method is each projector's own, not a trait method.
pub fn planar_grid_is_placeable(projection_resolves: bool, proj: &dyn PlanarGridProjector) -> bool {
    let (ox, oy) = proj.grid_origin();
    let (dx, dy) = proj.grid_spacing();
    projection_resolves
        && ox.is_finite()
        && oy.is_finite()
        && dx.is_finite()
        && dy.is_finite()
        && ox + dx != ox
        && oy + dy != oy
}

/// A planar family's grid point `(i, j)`, or `None` where the projection has no
/// answer for it.
///
/// Beyond [`planar_grid_is_placeable`], which is about the grid, this rejects the
/// individual point the projection cannot reach: a well-defined projection still
/// has places it cannot invert — beyond a Lambert azimuthal equal-area disc,
/// `grid_point_lonlat` comes back `NaN` — and a `NaN` leaving here serializes to
/// JSON `null` or silently poisons an exporter's coordinates. Geostationary is
/// the model: a pixel whose line of sight misses the Earth is `None`.
fn placed_point(
    projection_resolves: bool,
    proj: &dyn PlanarGridProjector,
    i: u32,
    j: u32,
) -> Option<(f64, f64)> {
    if !planar_grid_is_placeable(projection_resolves, proj) {
        return None;
    }
    let (lat, lon) = proj.grid_point_lonlat(i, j);
    (lat.is_finite() && lon.is_finite()).then_some((lat, lon))
}

/// A planar family's lat/lon box, or `None` when the grid cannot be placed or no
/// part of its perimeter projects. The [`placed_point`] gate, for the box.
fn placed_bbox(projection_resolves: bool, proj: &dyn PlanarGridProjector) -> Option<LonLatBox> {
    planar_grid_is_placeable(projection_resolves, proj)
        .then(|| proj.placed_lonlat_bbox())
        .flatten()
}

/// A planar family's inverse map, or one that answers `None` everywhere when the
/// grid cannot be placed. The [`placed_point`] gate, for the inverse.
///
/// The projector's own `inverse` already declines every point of most such
/// grids: [`PlanarGridProjector::accepts`] asks `is_well_defined`, and a raster
/// with no position in its plane divides by a step that changes nothing. It
/// does not know the Earth the message declared, though, so a grid whose own
/// plane carries a cell and whose declared Earth does not still inverted —
/// a probe answered for a grid `forward` and `lonlat_bbox` call unplaceable
/// (#1002).
fn placed_inverse<'a, P>(
    projection_resolves: bool,
    proj: P,
) -> Box<dyn Fn(f64, f64) -> Option<GridIndex> + 'a>
where
    P: PlanarGridProjector + 'a,
{
    if planar_grid_is_placeable(projection_resolves, &proj) {
        Box::new(move |lat, lon| proj.inverse(lat, lon))
    } else {
        Box::new(|_, _| None)
    }
}

/// [`placed_inverse`] over the cells: `margin` cells past the outer points too
/// ([`GridGeometry::cell_inverse_at`]).
fn placed_inverse_within<'a, P>(
    projection_resolves: bool,
    proj: P,
    margin: f64,
) -> Box<dyn Fn(f64, f64) -> Option<GridIndex> + 'a>
where
    P: PlanarGridProjector + 'a,
{
    if planar_grid_is_placeable(projection_resolves, &proj) {
        Box::new(move |lat, lon| proj.inverse_within(lat, lon, margin))
    } else {
        Box::new(|_, _| None)
    }
}

/// How far past the outer grid points, in cells, the source view's picture
/// runs: half a cell, since each point is drawn as a cell centered on it.
const CELL_MARGIN: f64 = 0.5;

/// A planar family's position in the plane its CRS names, or `None` when the
/// grid cannot be placed. The [`placed_point`] gate, for the affine.
///
/// The origin and spacing are the projector's own, and the gate has already
/// established that all four are finite — so unlike the Mercator arm, which
/// computes its ordinate here, this cannot emit an infinite origin or a `NaN`
/// step.
fn placed_affine(projection_resolves: bool, proj: &dyn PlanarGridProjector) -> Option<PlaneAffine> {
    if !planar_grid_is_placeable(projection_resolves, proj) {
        return None;
    }
    let (x0, y0) = proj.grid_origin();
    let (dx, dy) = proj.grid_spacing();
    Some(PlaneAffine {
        x0,
        y0,
        dx: Some(dx),
        dy: Some(dy),
        units: PlaneUnits::Metres,
    })
}

/// The narrowest arc of longitude that holds every longitude in `lons`, in
/// degrees, as `(west, east)` with `west <= east`, or `None` when `lons` has
/// no finite longitude.
///
/// Longitudes may be given in any range; each is taken modulo 360, so -170
/// and 190 are the same longitude. A value that isn't finite (NaN or an
/// infinity) is skipped. `lons` is not changed.
///
/// The arc is the whole circle less the widest gap between neighboring
/// longitudes, so for points either side of the antimeridian it is the short
/// arc across it, not the long one through Greenwich. Its middle,
/// `(west + east) / 2`, is in `[-180, 180]`, so an arc across the
/// antimeridian has `west < -180` or `east > 180`: `[170, 190]` comes back
/// as `(-190.0, -170.0)`. `east - west` is the arc's width, 0 for a single
/// longitude, and less than 360: points all round the globe give the circle
/// less its widest gap.
///
/// ```
/// use fieldglass_core::projection::enclosing_lon_arc;
///
/// assert_eq!(enclosing_lon_arc(&[10.0, 30.0, 20.0]), Some((10.0, 30.0)));
/// // Either side of the antimeridian: the 20° arc across it.
/// let (west, east) = enclosing_lon_arc(&[175.0, -175.0]).unwrap();
/// assert_eq!((west, east), (-185.0, -175.0));
/// assert_eq!(enclosing_lon_arc(&[]), None);
/// ```
#[must_use]
pub fn enclosing_lon_arc(lons: &[f64]) -> Option<(f64, f64)> {
    let mut wrapped: Vec<f64> = lons
        .iter()
        .filter(|l| l.is_finite())
        .map(|l| l.rem_euclid(360.0))
        .collect();
    if wrapped.is_empty() {
        return None;
    }
    Some(enclosing_lon_arc_of_samples(&mut wrapped))
}

/// Tightest longitude span (degrees) enclosing a set of perimeter-sample
/// longitudes, each already wrapped into `[0, 360)`. Returns
/// `(lon_min, lon_max)` recentered so the midpoint lies in `[-180, 180]`.
///
/// The span is the complement of the largest empty gap between adjacent
/// (sorted, wrapped) samples, so it stays tight and continuous for a grid
/// straddling the ±180° antimeridian and — unlike a single-reference unwrap —
/// for azimuthal extents wider than 180°. `lon_min < -180` (or `lon_max > 180`)
/// intentionally describes a dateline-spanning window; the warp consumes it
/// through periodic trig.
///
/// A sample set that *surrounds* a projection pole has no empty gap, so this
/// arc degenerates toward 360°; callers that can enclose a pole must detect
/// that case separately (e.g. [`PolarStereoProjector::pole_inside_grid`]).
///
/// `total_cmp`: callers feed finite longitudes, but a total order degrades
/// gracefully instead of panicking if a stray NaN ever slips through.
///
/// # Panics
///
/// On an empty slice — there is no arc to enclose, and both bounds index the
/// samples directly. Every caller filters its perimeter walk down to the
/// projectable samples and returns early when none survive, which is the check
/// that keeps this unreachable.
pub(crate) fn enclosing_lon_arc_of_samples(lons: &mut [f64]) -> (f64, f64) {
    debug_assert!(!lons.is_empty(), "an arc needs at least one sample");
    lons.sort_by(|a, b| a.total_cmp(b));
    let n = lons.len();
    let mut gap_start = 0usize; // index just after the largest gap
    let mut max_gap = lons[0] + 360.0 - lons[n - 1]; // wrap-around gap
    for i in 1..n {
        let gap = lons[i] - lons[i - 1];
        if gap > max_gap {
            max_gap = gap;
            gap_start = i;
        }
    }
    // The arc runs from the sample after the gap to the one before it, adding a
    // turn when the arc crosses 360° (interior gap).
    let lon_min = lons[gap_start];
    let lon_max = if gap_start == 0 {
        lons[n - 1]
    } else {
        lons[gap_start - 1] + 360.0
    };
    // Recenter on [-180, 180] by shifting a whole number of turns so the
    // midpoint is in range — preserves the (possibly antimeridian-spanning)
    // span while keeping the reported bounds human-sensible.
    let mid = (lon_min + lon_max) / 2.0;
    let shift = ((mid + 180.0).rem_euclid(360.0) - 180.0) - mid;
    (lon_min + shift, lon_max + shift)
}

// ---------------------------------------------------------------------------
// Forward geolocation: grid index → (lat, lon)
// ---------------------------------------------------------------------------
//
// The `*_inverse` maps answer "which grid point holds this lat/lon?" — the
// direction a warp needs, because it walks *output* pixels and samples the
// source. Exporting a field asks the opposite question: "where on Earth is grid
// point (i, j)?". Each family answers that in its own module, next to the
// inverse it is the algebraic mirror of, and is pinned against it by a
// round-trip test — so the two directions cannot drift apart. The two helpers
// every family's forward map shares live here.
//
// Longitudes come back as the underlying geometry produces them (they may sit
// outside [-180, 180]); [`normalize_lon`] is there for callers that want the
// conventional range.

/// Wrap a longitude into `[-180, 180)`. The forward maps return longitudes in
/// whatever range the grid's own corners imply (a 0..360 grid keeps 0..360);
/// an exporter that wants the conventional range applies this.
pub fn normalize_lon(lon: f64) -> f64 {
    // `rem_euclid` lands in [0, 360), so the shift lands in [-180, 180): the
    // half-open convention, with +180° folding onto -180°.
    (lon + 180.0).rem_euclid(360.0) - 180.0
}

/// The longitude step of a row of `ni` columns running `lon_first` to
/// `lon_last` eastward. A one-column grid has no step to take and places its
/// one column at `lon_first`, so the step is `0` there (#1986).
fn lon_step(lon_first: f64, lon_last: f64, ni: u32) -> f64 {
    if ni < 2 {
        0.0
    } else {
        latlon::eastward_lon_span(lon_first, lon_last) / (ni as f64 - 1.0)
    }
}

/// Position along an axis of `n` evenly spaced points running `first` → `last`.
///
/// The endpoints are returned *exactly*, not as `first + (n-1)·step`: the
/// declared corner is the grid's own definition of where its edge is, and
/// walking there in floating point lands an ulp away. That ulp is enough for
/// the `*_inverse` maps' inclusive range checks to reject the point as
/// off-grid, so an exporter would lose the last row of every field.
fn axis_position(first: f64, last: f64, n: u32, k: u32) -> f64 {
    if k == 0 {
        first
    } else if k == n - 1 {
        last
    } else {
        first + (last - first) * (k as f64 / (n as f64 - 1.0))
    }
}

// ---------------------------------------------------------------------------
// GridGeometry — one typed value for "where does this grid sit on the Earth"
// ---------------------------------------------------------------------------

/// Where a grid sits on the Earth, as one value per grid family.
///
/// This is the lid on [`LatLonParams`] and friends. Before it, a consumer
/// carried every family's parameters side by side behind a `grid_type` string
/// and re-derived the dispatch itself, as `fieldglass-napi` did from its
/// 51-field `MessageMeta` view until #574; nothing stopped a caller reading
/// `latin1` off a Gaussian grid. A variant carries only the
/// parameters its own family defines, so that read does not compile.
///
/// Every method answers `None` rather than guessing when the family cannot be
/// placed, and [`GridGeometry::Unsupported`] carries the label it could not
/// handle instead of erroring — a host can then say *which* grid it declined.
///
/// Every family `core` can project has a variant, so a grid that reaches
/// [`GridGeometry::Unsupported`] is one no projector exists for at all — a
/// spectral or bi-Fourier message, or a template the reader parsed only far
/// enough to name — or one of a modeled family whose own numbers built no
/// grid, which [`GridGeometry::declined_family`] tells apart. The variants are
/// ordered as the families are listed throughout the docs: the two geographic
/// ones, the two that are geographic with a twist, then the four planar
/// projections and the view from orbit.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
#[cfg_attr(feature = "serde", serde(tag = "kind"))]
pub enum GridGeometry {
    /// Evenly spaced in degrees on both axes.
    #[cfg_attr(feature = "serde", serde(rename = "latlon"))]
    LatLon(LatLonParams),
    /// Evenly spaced in longitude, with rows on the Gauss–Legendre nodes.
    #[cfg_attr(feature = "serde", serde(rename = "gaussian"))]
    Gaussian(GaussianParams),
    /// Evenly spaced in longitude and in the Mercator ordinate, so its rows
    /// crowd toward the equator; the corners still state it geographically.
    #[cfg_attr(feature = "serde", serde(rename = "mercator"))]
    Mercator(MercatorParams),
    /// A lat/lon grid on a sphere whose pole has been moved. Its corners are
    /// **rotated-frame** degrees, which is why it is a family of its own rather
    /// than a [`LatLon`](Self::LatLon) with extra fields.
    #[cfg_attr(feature = "serde", serde(rename = "rotated_latlon"))]
    RotatedLatLon(RotatedLatLonParams),
    /// Lambert conformal conic, on a sphere the message declares.
    #[cfg_attr(feature = "serde", serde(rename = "lambert"))]
    Lambert(LambertParams),
    /// Polar stereographic, on a sphere the message declares.
    #[cfg_attr(feature = "serde", serde(rename = "polar_stereo"))]
    PolarStereo(PolarStereoParams),
    /// Transverse Mercator (GRIB2 §3.12), on the spheroid the message declares
    /// rather than a mean sphere — see [`TransverseMercatorParams`].
    #[cfg_attr(feature = "serde", serde(rename = "transverse_mercator"))]
    TransverseMercator(TransverseMercatorParams),
    /// Lambert azimuthal equal-area (GRIB2 §3.140), likewise on the spheroid.
    #[cfg_attr(feature = "serde", serde(rename = "lambert_azimuthal"))]
    LambertAzimuthal(LambertAzimuthalParams),
    /// The view from geostationary orbit (GRIB2 §3.90). Tagged `space_view`
    /// rather than `geostationary` because that is the template name both
    /// readers and the hosts already print; the variant is named for the
    /// projection, the tag for the grid the message declares.
    #[cfg_attr(feature = "serde", serde(rename = "space_view"))]
    Geostationary(GeostationaryParams),
    /// A grid that is a list of cell centers rather than a formula — NetCDF
    /// 2-D coordinates, GRIB2 §3.204, ICON §3.101. Answers with a cell, never
    /// a position inside one; see [`GridResampling::NearestOnly`].
    #[cfg_attr(feature = "serde", serde(rename = "lookup"))]
    Lookup(crate::spatial_index::SpatialIndex),
    /// A grid whose points are placed by coordinates from outside its
    /// message, before any have been found: a GRIB2 §3.101 general
    /// unstructured grid, such as DWD's ICON (ADR-0019 D9).
    ///
    /// It places no point, like [`Unsupported`](Self::Unsupported), and
    /// differs from it in two ways. Its [`kind`](Self::kind) is
    /// `"unstructured"` and its [`label`](Self::label) `"unstructured_grid"`,
    /// so a host reads a grid that coordinates would place, not one this build
    /// cannot read. And it carries the grid's identity, which `==` compares,
    /// so two fields on different meshes with the same point count are never
    /// taken for one grid (#962). Once its coordinates are found the field is
    /// on a [`Lookup`](Self::Lookup) instead.
    #[cfg_attr(feature = "serde", serde(rename = "unstructured"))]
    Unstructured(UnstructuredGrid),
    /// A family this type does not model yet, or a grid of a modeled family
    /// that could not be built from its numbers
    /// ([`declined_family`](Self::declined_family)). `label` is the grid type
    /// as the decoder named it, so the message can say what was declined.
    #[cfg_attr(feature = "serde", serde(rename = "unsupported"))]
    Unsupported {
        /// The grid type as the decoder named it.
        label: String,
        /// For a declined grid, a fingerprint of the parameters its file
        /// declares; `None` for a grid nothing declared, such as a raster no
        /// coordinates place.
        ///
        /// What keeps two declined grids apart. A label names only the family,
        /// so two §3.30 grids on a zero-radius Earth whose first points differ
        /// would otherwise compare equal and combine cell for cell (#962). Left
        /// off the wire when `None`.
        #[cfg_attr(
            feature = "serde",
            serde(default, skip_serializing_if = "Option::is_none")
        )]
        declared: Option<GridFingerprint>,
    },
}

/// A fingerprint of the parameters a file declares for a grid, so two grids
/// nothing could build can still be told apart (#962).
///
/// FNV-1a over what the reader fed it, in order: the bytes of a GRIB2 §3, or a
/// CF grid mapping's attributes and its coordinate axes. Not cryptographic:
/// the question is whether two messages in one session declared the same
/// grid, not whether an adversary can make two collide. It crosses the wire
/// as 16 hex digits, since a JavaScript number holds only 53 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(into = "String", try_from = "String"))]
pub struct GridFingerprint(u64);

impl GridFingerprint {
    /// The fingerprint of nothing, to fold inputs into.
    pub const EMPTY: Self = Self(0xcbf2_9ce4_8422_2325);

    /// The FNV prime the fold multiplies by.
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    /// This fingerprint with `bytes` folded in, a byte at a time.
    #[must_use]
    pub fn with_bytes(self, bytes: &[u8]) -> Self {
        bytes.iter().fold(self, |f, &b| f.with_u64(u64::from(b)))
    }

    /// This fingerprint with one 64-bit word folded in whole: FNV-1a's step
    /// over a word rather than a byte, eight times fewer multiplies for a
    /// long run of floats, which is what [`SpatialIndex::fingerprint`]
    /// folds.
    ///
    /// [`SpatialIndex::fingerprint`]: crate::SpatialIndex::fingerprint
    #[must_use]
    pub fn with_u64(self, word: u64) -> Self {
        Self((self.0 ^ word).wrapping_mul(Self::PRIME))
    }

    /// The fingerprint as a number, for a key compared within one session.
    #[must_use]
    pub fn value(self) -> u64 {
        self.0
    }

    /// The fingerprint of `bytes` alone.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self::EMPTY.with_bytes(bytes)
    }
}

impl From<GridFingerprint> for String {
    fn from(f: GridFingerprint) -> Self {
        format!("{:016x}", f.0)
    }
}

impl TryFrom<String> for GridFingerprint {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        // Checked digit by digit: `from_str_radix` also takes a leading `+`.
        if s.len() != 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "a grid fingerprint is 16 hex digits, not {s}",
                s = quoted(&s)
            ));
        }
        u64::from_str_radix(&s, 16).map(Self).map_err(|_| {
            format!(
                "a grid fingerprint is 16 hex digits, not {s}",
                s = quoted(&s)
            )
        })
    }
}

/// The identity of an unstructured grid whose coordinates are elsewhere: what
/// [`GridGeometry::Unstructured`] carries (ADR-0019 D3, D9).
///
/// GRIB2 template 3.101 names its grid by four numbers and states no
/// position: the horizontal grid's UUID (`uuidOfHGrid`), the number the
/// originating center gives the grid (`numberOfGridUsed`), which of the
/// grid's point sets the values are on (`numberOfGridInReference`: cell
/// centers, vertices and edge midpoints are each their own set), and the
/// number of points. Coordinates place a field only when all four agree,
/// which is also when two such fields are on one grid: `==` compares the
/// four.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(into = "UnstructuredWire", try_from = "UnstructuredWire")
)]
#[non_exhaustive]
pub struct UnstructuredGrid {
    uuid: [u8; 16],
    number_of_grid_used: u32,
    number_of_grid_in_reference: u8,
    points: u32,
}

impl UnstructuredGrid {
    /// The identity a §3.101 message states: its `uuidOfHGrid` as the 16
    /// bytes it stores, its `numberOfGridUsed`, its
    /// `numberOfGridInReference`, and its number of points (§3's
    /// `numberOfDataPoints`).
    pub fn new(
        uuid: [u8; 16],
        number_of_grid_used: u32,
        number_of_grid_in_reference: u8,
        points: u32,
    ) -> Self {
        Self {
            uuid,
            number_of_grid_used,
            number_of_grid_in_reference,
            points,
        }
    }

    /// The horizontal grid's UUID, as the 16 bytes the message stores.
    pub fn uuid(&self) -> [u8; 16] {
        self.uuid
    }

    /// The UUID as text: lowercase hex, hyphenated 8-4-4-4-12, as
    /// `c6b12daa-91ad-6404-5b26-c1b6452a2a20`.
    pub fn uuid_text(&self) -> String {
        let mut out = String::with_capacity(36);
        for (k, b) in self.uuid.iter().enumerate() {
            if matches!(k, 4 | 6 | 8 | 10) {
                out.push('-');
            }
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    /// The number the originating center gives the grid
    /// (`numberOfGridUsed`).
    pub fn number_of_grid_used(&self) -> u32 {
        self.number_of_grid_used
    }

    /// Which of the grid's point sets the values are on
    /// (`numberOfGridInReference`).
    pub fn number_of_grid_in_reference(&self) -> u8 {
        self.number_of_grid_in_reference
    }

    /// How many points the values are on.
    pub fn points(&self) -> u32 {
        self.points
    }
}

/// [`UnstructuredGrid`]'s wire form: the UUID as its text, so it reads as
/// the identity a host shows rather than as sixteen numbers.
#[cfg(feature = "serde")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnstructuredWire {
    uuid: String,
    number_of_grid_used: u32,
    number_of_grid_in_reference: u8,
    points: u32,
}

#[cfg(feature = "serde")]
impl From<UnstructuredGrid> for UnstructuredWire {
    fn from(g: UnstructuredGrid) -> Self {
        Self {
            uuid: g.uuid_text(),
            number_of_grid_used: g.number_of_grid_used,
            number_of_grid_in_reference: g.number_of_grid_in_reference,
            points: g.points,
        }
    }
}

#[cfg(feature = "serde")]
impl TryFrom<UnstructuredWire> for UnstructuredGrid {
    type Error = String;

    fn try_from(w: UnstructuredWire) -> Result<Self, Self::Error> {
        let refused = || {
            format!(
                "a grid UUID is 32 hex digits hyphenated 8-4-4-4-12, not {}",
                quoted(&w.uuid)
            )
        };
        let text = w.uuid.as_bytes();
        let well_placed = text.len() == 36 && [8, 13, 18, 23].iter().all(|&k| text[k] == b'-');
        if !well_placed {
            return Err(refused());
        }
        let nibbles: Vec<u8> = text
            .iter()
            .filter(|&&b| b != b'-')
            .map(|&b| {
                char::from(b)
                    .to_digit(16)
                    .and_then(|d| u8::try_from(d).ok())
            })
            .collect::<Option<_>>()
            .ok_or_else(refused)?;
        // A hyphen anywhere else leaves fewer than 32 digits.
        if nibbles.len() != 32 {
            return Err(refused());
        }
        let mut uuid = [0; 16];
        for (k, byte) in uuid.iter_mut().enumerate() {
            *byte = (nibbles[2 * k] << 4) | nibbles[2 * k + 1];
        }
        Ok(Self::new(
            uuid,
            w.number_of_grid_used,
            w.number_of_grid_in_reference,
            w.points,
        ))
    }
}

/// Every name a decoder gives a family [`GridGeometry`] has a variant for:
/// each variant's [`kind`](GridGeometry::kind) and [`label`](GridGeometry::label),
/// and the reduced grids, which arrive widened to their regular sibling.
///
/// What [`GridGeometry::declined_family`] reads an
/// [`Unsupported`](GridGeometry::Unsupported) label against. A family added to
/// the enum fails `every_modeled_family_is_named` until its name is here.
const MODELED_FAMILIES: &[&str] = &[
    "latlon",
    "reduced_latlon",
    "gaussian",
    "reduced_gaussian",
    "mercator",
    "rotated_latlon",
    "lambert",
    "polar_stereo",
    "transverse_mercator",
    "lambert_azimuthal",
    "space_view",
    "lookup",
    "curvilinear",
    "unstructured",
    "unstructured_grid",
];

/// A grid's forward geolocation with the projection's constants built once:
/// grid index `(i, j)` → `(lat, lon)` in degrees, or `None` for a point the
/// family cannot place.
///
/// What [`GridGeometry::forward_at`] hands back. Named rather than written out
/// because the boxed closure is the whole of the type and a bare
/// `Box<dyn Fn(u32, u32) -> Option<(f64, f64)>>` says none of it.
pub type ForwardAt<'a> = Box<dyn Fn(u32, u32) -> Option<(f64, f64)> + 'a>;

impl GridGeometry {
    /// The family tag, matching the `grid_type` strings the hosts already use
    /// (`"latlon"`, `"gaussian"`, `"lambert"`, `"polar_stereo"`), so #464 can
    /// swap the string dispatch for this type without renaming anything a
    /// consumer sees.
    ///
    /// This is exactly the serde tag — an unmodeled family reports
    /// `"unsupported"` here, not the grid it was, because a host deriving a DTO
    /// would otherwise read one string in JSON and another from this method.
    /// [`label`](Self::label) is the one to display.
    pub fn kind(&self) -> &str {
        match self {
            Self::LatLon(_) => "latlon",
            Self::Gaussian(_) => "gaussian",
            Self::Mercator(_) => "mercator",
            Self::RotatedLatLon(_) => "rotated_latlon",
            Self::Lambert(_) => "lambert",
            Self::PolarStereo(_) => "polar_stereo",
            Self::TransverseMercator(_) => "transverse_mercator",
            Self::LambertAzimuthal(_) => "lambert_azimuthal",
            Self::Geostationary(_) => "space_view",
            Self::Lookup(_) => "lookup",
            Self::Unstructured(_) => "unstructured",
            Self::Unsupported { .. } => "unsupported",
        }
    }

    /// The most specific name available: [`kind`](Self::kind) for a modeled
    /// family, and the decoder's own grid-type string for an unmodeled one.
    /// What a message saying which grid was declined should read.
    ///
    /// The one family whose display name is not its kind is a lookup grid,
    /// which reads `"curvilinear"`: the name a NetCDF or Zarr user knows it by
    /// (CF's 2-D coordinate grid), and the one every refusal's list of
    /// geolocatable families spells. `kind` stays `"lookup"`, the mechanism, so
    /// code that dispatches on the family is unaffected. Both hosts caption a
    /// slice from this, so they cannot name the same grid two ways (#808).
    pub fn label(&self) -> &str {
        match self {
            Self::Unsupported { label, .. } => label,
            Self::Lookup(_) => "curvilinear",
            // eccodes' `gridType` for the template, which the GRIB2 reader
            // reports as the grid's name too.
            Self::Unstructured(_) => "unstructured_grid",
            other => other.kind(),
        }
    }

    /// The family's name when this is a grid of a family this type models that
    /// could not be built from its own numbers, and `None` otherwise.
    ///
    /// A reader declines such a grid as [`Unsupported`](Self::Unsupported)
    /// under the family's own name: a §3.90 or a CF `geostationary` mapping
    /// whose camera sees no Earth reads `space_view` (#961), and a §3.1 or §3.12 stating a non-finite angle or scale
    /// factor reads `rotated_latlon` or `transverse_mercator` (#823). Its label
    /// then names a family the build *does* support, so a refusal worded "not
    /// yet supported for grid type …" would contradict itself (#843). This is
    /// the question a refusal asks to tell the two apart. A template the reader
    /// does not model (`unsupported(3.4)`), a family with no raster
    /// (`spherical_harmonic`, `healpix`) and a raster nothing placed (`source`)
    /// all answer `None`.
    pub fn declined_family(&self) -> Option<&str> {
        match self {
            Self::Unsupported { label, .. } if MODELED_FAMILIES.contains(&label.as_str()) => {
                Some(label)
            }
            _ => None,
        }
    }

    /// `(ni, nj)` in grid points, or `None` for a family with no geometry.
    pub fn dims(&self) -> Option<(u32, u32)> {
        match self {
            Self::LatLon(p) => Some((p.ni, p.nj)),
            Self::Gaussian(p) => Some((p.ni, p.nj)),
            Self::Mercator(p) => Some((p.ni, p.nj)),
            Self::RotatedLatLon(p) => Some((p.ni, p.nj)),
            Self::Lambert(p) => Some((p.ni, p.nj)),
            Self::PolarStereo(p) => Some((p.ni, p.nj)),
            Self::TransverseMercator(p) => Some((p.ni, p.nj)),
            Self::LambertAzimuthal(p) => Some((p.ni, p.nj)),
            Self::Geostationary(p) => Some((p.ni, p.nj)),
            Self::Lookup(ix) => Some(ix.dims()),
            Self::Unstructured(_) | Self::Unsupported { .. } => None,
        }
    }

    /// The geometry of the grid formed by keeping every `2^reduction`-th point
    /// on both axes, starting at the first — or `None` when the family cannot
    /// state one.
    ///
    /// The grid this describes is `ni.div_ceil(2^r) × nj.div_ceil(2^r)` points,
    /// its first point is the original's first point, and its point `(i, j)` is
    /// the original's `(i·2^r, j·2^r)` — which is what
    /// `subsampled_places_the_points_it_keeps` asserts across the families,
    /// against [`forward`](Self::forward) itself rather than against a formula
    /// restated in the test.
    ///
    /// This exists for the JPEG 2000 wavelet pyramid (#463). Level `r` of the
    /// pyramid is not a resample: the 5/3 and 9/7 low-pass filters both put
    /// output sample `k` at input index `2k`, so the coarse field's first
    /// sample *is* the first grid point and the spacing *is* `2^r` cells. A
    /// caller pairing those samples with the message's own GDS would place the
    /// whole field at `1/2^r` of its true size, so the derived geometry is not
    /// optional bookkeeping — it is what makes the coarse decode usable at all.
    ///
    /// `None` for three reasons, all of them "no honest answer exists":
    ///
    /// - **Gaussian.** Its rows are Gauss–Legendre nodes, and every other node
    ///   of an order-`N` quadrature is not the order-`N/2` quadrature. There is
    ///   no `GaussianParams` describing the kept rows.
    /// - **[`Lookup`](Self::Lookup) and [`Unsupported`](Self::Unsupported).** A
    ///   list of cell centers would have to be rebuilt, not derived, and an
    ///   unmodeled family has nothing to derive from.
    /// - **A degenerate grid**, or a reduction that shifts past `u32`. The
    ///   three corner-stated families need two points on an axis to have a
    ///   spacing at all, which is the same guard [`latlon_point`] applies.
    /// - **A Mercator grid with a corner at a pole**, where the ordinate
    ///   diverges. That refusal is [`mercator_point`]'s and is inherited rather
    ///   than restated: a grid whose rows this build cannot place has no coarse
    ///   rows either.
    ///
    /// The derived eastern corner is `lon_first` plus the kept span, carried
    /// back one turn if that passes 360° — the same convention
    /// [`reduced_raster_lon_last`] states a widened grid's corner in, and read
    /// the same way, through [`eastward_lon_span`]. It is *not* normalized into
    /// `[-180, 180]`: a grid whose own corners are signed can therefore report a
    /// derived corner above 180, exactly as the declared corner of a reduced
    /// grid can. Every consumer reads the span, not the corner.
    #[must_use]
    pub fn subsampled(&self, reduction: u8) -> Option<Self> {
        if reduction == 0 {
            return Some(self.clone());
        }
        // `checked_shl` declines a shift of 32 or more, which is every
        // reduction that could not leave a point standing on any real grid.
        let step = 1u32.checked_shl(u32::from(reduction))?;
        let (ni, nj) = self.dims()?;
        let (kept_ni, kept_nj) = (ni.div_ceil(step), nj.div_ceil(step));
        // The original indices the kept corners came from. `div_ceil` bounds
        // both below `ni`/`nj`, so neither multiply can overflow.
        let (last_i, last_j) = (
            kept_ni.saturating_sub(1) * step,
            kept_nj.saturating_sub(1) * step,
        );

        // The three corner-stated families restate their far corner as the
        // point the *original* grid puts at that index — computed by the same
        // expression that family's `forward` uses, so the two cannot drift.
        // `subsampled_places_the_points_it_keeps` is what would catch it if
        // they did.
        let kept_lon_last = |first: f64, last: f64| -> Option<f64> {
            if ni < 2 || nj < 2 || kept_ni < 2 || kept_nj < 2 {
                // No spacing to halve on a one-point axis, in either grid.
                return None;
            }
            // Longitude runs eastward from `lon_first`, so the kept span is a
            // fraction of the original's — never `min`/`max` of two corners,
            // which is the antimeridian bug `eastward_lon_span` documents.
            let east_span = eastward_lon_span(first, last);
            let kept_span = east_span * (f64::from(last_i) / (f64::from(ni) - 1.0));
            let mut lon_last = first + kept_span;
            // A span below a full turn keeps its corner in the conventional
            // range; a grid that spans exactly 360° must not be wrapped, or its
            // span collapses to zero.
            if lon_last >= 360.0 && kept_span < 360.0 {
                lon_last -= 360.0;
            }
            Some(lon_last)
        };

        match self {
            Self::LatLon(p) => {
                let lon_last = kept_lon_last(p.lon_first, p.lon_last)?;
                Some(Self::LatLon(LatLonParams {
                    ni: kept_ni,
                    nj: kept_nj,
                    lat_last: axis_position(p.lat_first, p.lat_last, nj, last_j),
                    lon_last,
                    ..*p
                }))
            }
            // §3.1's corners are rotated-frame degrees, so they scale in that
            // frame; `rotated_latlon_point` unrotates afterwards and would give
            // the wrong corner back if asked for it here.
            Self::RotatedLatLon(p) => {
                let lon_last = kept_lon_last(p.lon_first, p.lon_last)?;
                Some(Self::RotatedLatLon(RotatedLatLonParams {
                    ni: kept_ni,
                    nj: kept_nj,
                    lat_last: axis_position(p.lat_first, p.lat_last, nj, last_j),
                    lon_last,
                    ..*p
                }))
            }
            // Rows are evenly spaced in the Mercator ordinate, not in latitude,
            // so the kept corner comes back through `mercator_point` rather
            // than through `axis_position`.
            Self::Mercator(p) => {
                let lon_last = kept_lon_last(p.lon_first, p.lon_last)?;
                let (lat_last, _) = mercator_point(p, 0, last_j)?;
                Some(Self::Mercator(MercatorParams {
                    ni: kept_ni,
                    nj: kept_nj,
                    lat_last,
                    lon_last,
                    ..*p
                }))
            }
            // The planar families place a point from the first point and a
            // signed spacing, so keeping every `step`-th point is exactly a
            // `step`-times longer step from the same origin. The sign rides
            // along, which is what keeps a south-up or east-west grid coarse in
            // the direction it actually scans.
            Self::Lambert(p) => Some(Self::Lambert(LambertParams {
                ni: kept_ni,
                nj: kept_nj,
                dx_metres: p.dx_metres * f64::from(step),
                dy_metres: p.dy_metres * f64::from(step),
                ..*p
            })),
            Self::PolarStereo(p) => Some(Self::PolarStereo(PolarStereoParams {
                ni: kept_ni,
                nj: kept_nj,
                dx_metres: p.dx_metres * f64::from(step),
                dy_metres: p.dy_metres * f64::from(step),
                ..*p
            })),
            Self::TransverseMercator(p) => {
                Some(Self::TransverseMercator(TransverseMercatorParams {
                    ni: kept_ni,
                    nj: kept_nj,
                    dx_metres: p.dx_metres * f64::from(step),
                    dy_metres: p.dy_metres * f64::from(step),
                    ..*p
                }))
            }
            Self::LambertAzimuthal(p) => Some(Self::LambertAzimuthal(LambertAzimuthalParams {
                ni: kept_ni,
                nj: kept_nj,
                dx_metres: p.dx_metres * f64::from(step),
                dy_metres: p.dy_metres * f64::from(step),
                ..*p
            })),
            // §3.90 is planar too, in scan angle rather than in metres.
            Self::Geostationary(p) => Some(Self::Geostationary(GeostationaryParams {
                ni: kept_ni,
                nj: kept_nj,
                dx_rad: p.dx_rad * f64::from(step),
                dy_rad: p.dy_rad * f64::from(step),
                ..*p
            })),
            Self::Gaussian(_)
            | Self::Lookup(_)
            | Self::Unstructured(_)
            | Self::Unsupported { .. } => None,
        }
    }

    /// The first and last scanned grid points, as the corner pair a message
    /// list shows (#726).
    ///
    /// Computed by placing grid points `(0, 0)` and `(ni-1, nj-1)`, which is
    /// what makes it answer for **every** family rather than only the ones
    /// whose parameters happen to carry a far corner. A `PolarStereo` is defined
    /// by its first corner plus spacing and states no `lat_last`; projecting the
    /// last point gives one, and gives the same one the format crates' own
    /// `bounds()` computes, because both project through this module.
    ///
    /// `None` when the family has no raster (spectral coefficients before
    /// synthesis, a cell list) or when the projection cannot place a point —
    /// a disc-based projection whose far corner falls off the disc reports
    /// nothing rather than a clamped fiction.
    ///
    /// **Not a bounding box**: these are two diagonally opposite grid points in
    /// scan order, so `lat_last` may be less *or* greater than `lat_first`.
    /// [`lonlat_bbox`](Self::lonlat_bbox) is the extent.
    pub fn corner_pair(&self) -> Option<CornerPair> {
        let (ni, nj) = self.dims()?;
        let (lat_first, lon_first) = self.first_point()?;
        let (lat_last, lon_last) = self.forward(ni.checked_sub(1)?, nj.checked_sub(1)?)?;
        Some(CornerPair::new(lat_first, lon_first, lat_last, lon_last))
    }

    /// The first scanned grid point, `(lat, lon)` in degrees.
    ///
    /// **Read where the family declares it, projected only where it does not.**
    /// Every family with a raster but two states its own first corner, and that
    /// value is the file's: projecting grid point `(0, 0)` instead round-trips
    /// it through the projection and back, which for a polar-stereographic grid
    /// turns a declared 27.203° into 27.202999999999992°. Eight parts in 10^15
    /// is nothing to a renderer and everything to a message table, which shows
    /// the number the file states.
    ///
    /// The two exceptions are the families that pin their grid by something
    /// other than a corner — a transverse Mercator by a reference point and a
    /// false easting, a geostationary grid by scan angles from the sub-satellite
    /// point — where the first corner really is derived, and
    /// [`forward`](Self::forward) is how it is derived.
    pub fn first_point(&self) -> Option<(f64, f64)> {
        match self {
            Self::LatLon(p) => Some((p.lat_first, p.lon_first)),
            Self::Gaussian(p) => Some((p.lat_first, p.lon_first)),
            Self::Mercator(p) => Some((p.lat_first, p.lon_first)),
            Self::RotatedLatLon(p) => Some((p.lat_first, p.lon_first)),
            Self::Lambert(p) => Some((p.lat_first, p.lon_first)),
            Self::PolarStereo(p) => Some((p.lat_first, p.lon_first)),
            Self::LambertAzimuthal(p) => Some((p.lat_first, p.lon_first)),
            // Derived, so projected — see the note above.
            Self::TransverseMercator(_) | Self::Geostationary(_) => self.forward(0, 0),
            // No raster, so no first point: spectral coefficients before
            // synthesis, a cell list, a family this build cannot place.
            Self::Lookup(_) | Self::Unstructured(_) | Self::Unsupported { .. } => None,
        }
    }

    /// Grid point `(i, j)` → `(lat, lon)` in degrees, or `None` when the index
    /// is off the grid or the family cannot be placed.
    pub fn forward(&self, i: u32, j: u32) -> Option<(f64, f64)> {
        let (ni, nj) = self.dims()?;
        if i >= ni || j >= nj {
            return None;
        }
        match self {
            Self::LatLon(p) => latlon_point(p, i, j),
            Self::Gaussian(p) => GaussianProjector::new(*p).grid_point_lonlat(i, j),
            Self::Mercator(p) => mercator_point(p, i, j),
            Self::RotatedLatLon(p) => rotated_latlon_point(p, i, j),
            // The planar families answer through one guard, so that a grid
            // whose `inverse` declines every point is declined here too and a
            // point beyond the projection's reach is space rather than `NaN`;
            // see [`placed_point`]. All four pass their own constants check
            // and the floor on the declared Earth (`*_resolving`, #1002):
            // polar stereographic used to pass `true` on the grounds that its
            // scale factor `(1 + sin|LaD|)/2` is one no declarable `LaD` drives
            // to zero. That is silent about the radius that multiplies it, and
            // wrong about `LaD` besides — §3.20 can state ±270°, where the
            // factor is exactly zero (#603).
            Self::Lambert(p) => {
                let (proj, resolves) = lambert_resolving(p);
                placed_point(resolves, &proj, i, j)
            }
            Self::PolarStereo(p) => {
                let (proj, resolves) = polar_stereo_resolving(p);
                placed_point(resolves, &proj, i, j)
            }
            Self::TransverseMercator(p) => {
                let (proj, resolves) = transverse_mercator_resolving(p);
                placed_point(resolves, &proj, i, j)
            }
            Self::LambertAzimuthal(p) => {
                let (proj, resolves) = lambert_azimuthal_resolving(p);
                placed_point(resolves, &proj, i, j)
            }
            // A pixel whose line of sight misses the Earth is space, and the
            // projector already says so.
            Self::Geostationary(p) => GeostationaryProjector::new(*p).grid_point_lonlat(i, j),
            // Answered from the index's own centers (#445). The longitude
            // comes back normalized to [-180, 180]; see `SpatialIndex::center`.
            Self::Lookup(ix) => ix.center(i, j),
            Self::Unstructured(_) | Self::Unsupported { .. } => None,
        }
    }

    /// [`forward`](Self::forward) with the projection's constants built once,
    /// for a caller walking many grid points.
    ///
    /// The counterpart of [`inverse_at`](Self::inverse_at), and needed for the
    /// same reason: `forward` constructs a projector per call, and a Gaussian
    /// grid's constructor solves for its own latitudes. A CSV export or a
    /// contour pass walks every cell, so it asks for the closure once.
    ///
    /// The two answer identically by construction — every arm below is
    /// `forward`'s, with the projector hoisted out of the closure — which
    /// `forward_at_agrees_with_forward` asserts across the families.
    pub fn forward_at(&self) -> ForwardAt<'_> {
        let Some((ni, nj)) = self.dims() else {
            return Box::new(|_, _| None);
        };
        // The bounds check `forward` makes, hoisted with the projector so each
        // closure below is only the placement.
        macro_rules! bounded {
            ($place:expr) => {{
                let place = $place;
                Box::new(move |i: u32, j: u32| {
                    if i >= ni || j >= nj {
                        return None;
                    }
                    place(i, j)
                })
            }};
        }
        match self {
            Self::LatLon(p) => bounded!(move |i, j| latlon_point(p, i, j)),
            Self::Mercator(p) => bounded!(move |i, j| mercator_point(p, i, j)),
            Self::RotatedLatLon(p) => bounded!(move |i, j| rotated_latlon_point(p, i, j)),
            Self::Gaussian(p) => {
                let proj = GaussianProjector::new(*p);
                bounded!(move |i, j| proj.grid_point_lonlat(i, j))
            }
            Self::Lambert(p) => {
                let (proj, resolves) = lambert_resolving(p);
                bounded!(move |i, j| placed_point(resolves, &proj, i, j))
            }
            Self::PolarStereo(p) => {
                let (proj, resolves) = polar_stereo_resolving(p);
                bounded!(move |i, j| placed_point(resolves, &proj, i, j))
            }
            Self::TransverseMercator(p) => {
                let (proj, resolves) = transverse_mercator_resolving(p);
                bounded!(move |i, j| placed_point(resolves, &proj, i, j))
            }
            Self::LambertAzimuthal(p) => {
                let (proj, resolves) = lambert_azimuthal_resolving(p);
                bounded!(move |i, j| placed_point(resolves, &proj, i, j))
            }
            Self::Geostationary(p) => {
                let proj = GeostationaryProjector::new(*p);
                bounded!(move |i, j| proj.grid_point_lonlat(i, j))
            }
            Self::Lookup(ix) => bounded!(move |i, j| ix.center(i, j)),
            Self::Unstructured(_) | Self::Unsupported { .. } => Box::new(|_, _| None),
        }
    }

    /// `(lat, lon)` in degrees → fractional grid index, or `None` when the
    /// point is outside the grid or the family cannot be placed. The direction
    /// a warp asks in.
    /// One-shot inverse. Builds the projection's constants and throws them
    /// away, so use [`inverse_at`](Self::inverse_at) for more than a handful of
    /// points; this routes through it so the two cannot answer differently.
    pub fn inverse(&self, lat: f64, lon: f64) -> Option<GridIndex> {
        (self.inverse_at())(lat, lon)
    }

    /// The inverse map as a closure, with the projection's constants computed
    /// once instead of once per call.
    ///
    /// This is the seam a warp wants: it asks for an index per output pixel, and
    /// [`inverse`](Self::inverse) builds a projector — and with it the cone
    /// constant, its logarithms and the origin — on every one of them. A
    /// million-pixel raster pays that a million times. `SourceGrid::inverse_at`
    /// is already a closure for this reason; #464 wires this into it.
    ///
    /// An [`Unsupported`](Self::Unsupported) grid returns a closure that
    /// answers `None`, so a caller needs no second code path for it, and so
    /// does a planar grid that [`forward`](Self::forward) and
    /// [`lonlat_bbox`](Self::lonlat_bbox) cannot place.
    pub fn inverse_at(&self) -> Box<dyn Fn(f64, f64) -> Option<GridIndex> + '_> {
        match self {
            Self::LatLon(p) => Box::new(move |lat, lon| latlon_inverse(p, lat, lon)),
            Self::Gaussian(p) => {
                // The Gaussian latitudes are an O(N²) Gauss-Legendre solve.
                // `gaussian_inverse` reaches them through a thread-local cache,
                // so the closure captures the params rather than a projector.
                Box::new(move |lat, lon| gaussian_inverse(p, lat, lon))
            }
            Self::Mercator(p) => Box::new(move |lat, lon| mercator_inverse(p, lat, lon)),
            Self::RotatedLatLon(p) => {
                // The projector caches the rotated-frame corner grid once; the
                // closure reuses it for every output pixel.
                let proj = RotatedLatLonProjector::new(*p);
                Box::new(move |lat, lon| proj.inverse(lat, lon))
            }
            Self::Lambert(p) => {
                let (proj, resolves) = lambert_resolving(p);
                placed_inverse(resolves, proj)
            }
            Self::PolarStereo(p) => {
                let (proj, resolves) = polar_stereo_resolving(p);
                placed_inverse(resolves, proj)
            }
            Self::TransverseMercator(p) => {
                let (proj, resolves) = transverse_mercator_resolving(p);
                placed_inverse(resolves, proj)
            }
            Self::LambertAzimuthal(p) => {
                let (proj, resolves) = lambert_azimuthal_resolving(p);
                placed_inverse(resolves, proj)
            }
            Self::Geostationary(p) => {
                let proj = GeostationaryProjector::new(*p);
                Box::new(move |lat, lon| proj.inverse(lat, lon))
            }
            Self::Lookup(ix) => Box::new(move |lat, lon| ix.nearest(lat, lon)),
            Self::Unstructured(_) | Self::Unsupported { .. } => Box::new(|_, _| None),
        }
    }

    /// [`inverse_at`](Self::inverse_at) for a question that names one grid
    /// point, a nearest-neighbor sample or a probe, on a grid that may be a
    /// reduced one widened by [`expand_reduced_to_regular`] (#1759).
    ///
    /// `points_per_row` is the reduced grid's `PL` list, as `Georef` carries
    /// it, or `None` for a regular grid. The geometry of a reduced grid is its
    /// regular sibling's, so `inverse_at` alone rounds a point to the nearest
    /// column of the widened raster, and that column shows the row's point
    /// nearest the column's center, which on a coarse grid is not always the
    /// point nearest the point asked about. This answers the index moved into
    /// the cell that shows the grid point nearest by great-circle distance, on
    /// whichever row it lies, to just inside that cell's edge. Rounding the
    /// answer, as a nearest-neighbor sample does, names that cell. Where the
    /// two agree the answer is `inverse_at`'s, unchanged.
    ///
    /// The search looks a bounded number of rows either side of the point's
    /// nearest row by latitude (today at most 32, which a release may
    /// change), so its cost per point is bounded (#1781). Every standard
    /// reduced grid finds its nearest point within one row, so there the
    /// answer is exact. A grid whose rows are crafted far shorter than their
    /// circles gets the nearest point within that reach.
    ///
    /// A point whose nearest row by latitude holds no points stays on that
    /// row, whose cells are masked, rather than taking a value from the next
    /// row that has some. Off the grid is off the grid, as for `inverse_at`.
    ///
    /// The answer is `inverse_at`'s, exactly, for `None`, for a family other
    /// than [`LatLon`](Self::LatLon) and [`Gaussian`](Self::Gaussian), and
    /// for rows that do not describe this raster: a list whose length is not
    /// the raster's row count, a widest row that is not its width, or a raster
    /// that is not one west-to-east turn (a reduced row is a full circle). A
    /// field decoded at a coarser reduction is such a raster, and is read as
    /// the regular grid it is.
    ///
    /// Not for a blend: a bilinear sample reads the fractional index, which
    /// this moves.
    pub fn reduced_inverse_at(
        &self,
        points_per_row: Option<&[u32]>,
    ) -> Box<dyn Fn(f64, f64) -> Option<GridIndex> + '_> {
        let Some(nearest) = points_per_row.and_then(|pl| self.reduced_nearest(pl)) else {
            return self.inverse_at();
        };
        let inverse = self.inverse_at();
        Box::new(move |lat, lon| inverse(lat, lon).map(|idx| nearest.refine(lat, lon, idx)))
    }

    /// The nearest-point search [`reduced_inverse_at`](Self::reduced_inverse_at)
    /// refines through, or `None` where it answers `inverse_at`'s index.
    ///
    /// Building it costs a pass over the rows, which `reduced_inverse_at` pays
    /// on every call. A caller that asks about many points of one grid at
    /// different times, as a hover does, can build this once and keep it
    /// (#1796). It depends only on `self` and `points_per_row`.
    #[must_use]
    pub fn reduced_nearest(&self, points_per_row: &[u32]) -> Option<gaussian::ReducedNearest> {
        if !matches!(self, Self::LatLon(_) | Self::Gaussian(_)) || !self.is_periodic_x() {
            return None;
        }
        let (ni, nj) = self.dims()?;
        if points_per_row.len() != nj as usize || ni < 2 {
            return None;
        }
        let forward = self.forward_at();
        let (_, lon_first) = forward(0, 0)?;
        // Column 1 one step east of column 0, as widening lays the columns:
        // a raster scanned west would have its points the other way round.
        let (_, lon_next) = forward(1, 0)?;
        let step = (lon_next - lon_first).rem_euclid(360.0);
        if (step - 360.0 / f64::from(ni)).abs() > 1e-6 {
            return None;
        }
        gaussian::ReducedNearest::new(points_per_row, ni, lon_first, |j| {
            let j = u32::try_from(j).ok()?;
            forward(0, j).map(|(lat, _)| lat)
        })
    }

    /// The inverse over the cells the source view draws, rather than over the
    /// grid points: [`inverse_at`](Self::inverse_at), also answering points up
    /// to half a cell beyond the outer rows and columns.
    ///
    /// The source view draws each point as a cell centered on it, so the
    /// picture runs half a cell past the first and last point on each axis.
    /// An overlay that stopped where `inverse_at` does would end short of the
    /// picture's edge by that half cell, which on a coarse grid is plain to
    /// see (#1464). The warp keeps `inverse_at`, which is why this is a
    /// second closure and not a change to it: a reprojected field still has
    /// no value past its outer points.
    ///
    /// A formula grid answers the fractional index its formula gives there. On
    /// a global grid the longitude is in `[-0.5, ni - 0.5)` columns, one
    /// column per meridian. A lookup grid has only its nearest cell to answer
    /// with, as `inverse_at` does; a caller that wants a position within the
    /// cell refines it from the grid's local shape.
    pub fn cell_inverse_at(&self) -> Box<dyn Fn(f64, f64) -> Option<GridIndex> + '_> {
        let m = CELL_MARGIN;
        match self {
            Self::LatLon(p) => {
                Box::new(move |lat, lon| latlon::latlon_inverse_within(p, lat, lon, m))
            }
            Self::Gaussian(p) => {
                let proj = GaussianProjector::new(*p);
                Box::new(move |lat, lon| proj.inverse_within(lat, lon, m))
            }
            Self::Mercator(p) => {
                Box::new(move |lat, lon| mercator::mercator_inverse_within(p, lat, lon, m))
            }
            Self::RotatedLatLon(p) => {
                let proj = RotatedLatLonProjector::new(*p);
                Box::new(move |lat, lon| proj.inverse_within(lat, lon, m))
            }
            Self::Lambert(p) => {
                let (proj, resolves) = lambert_resolving(p);
                placed_inverse_within(resolves, proj, m)
            }
            Self::PolarStereo(p) => {
                let (proj, resolves) = polar_stereo_resolving(p);
                placed_inverse_within(resolves, proj, m)
            }
            Self::TransverseMercator(p) => {
                let (proj, resolves) = transverse_mercator_resolving(p);
                placed_inverse_within(resolves, proj, m)
            }
            Self::LambertAzimuthal(p) => {
                let (proj, resolves) = lambert_azimuthal_resolving(p);
                placed_inverse_within(resolves, proj, m)
            }
            Self::Geostationary(p) => {
                let proj = GeostationaryProjector::new(*p);
                Box::new(move |lat, lon| proj.inverse_within(lat, lon, m))
            }
            Self::Lookup(ix) => Box::new(move |lat, lon| ix.nearest(lat, lon)),
            Self::Unstructured(_) | Self::Unsupported { .. } => Box::new(|_, _| None),
        }
    }

    /// What resampling this geometry supports. A lookup grid is
    /// [`GridResampling::NearestOnly`]; every formula grid is `Any`.
    pub fn resampling(&self) -> GridResampling {
        match self {
            Self::Lookup(ix) => ix.resampling(),
            _ => GridResampling::Any,
        }
    }

    /// The grid's geographic extent in degrees, or `None` for a family that
    /// cannot be placed.
    ///
    /// The projected families delegate to
    /// [`PlanarGridProjector::placed_lonlat_bbox`] — the `Option`-returning
    /// form, because the empty box its total sibling reports for a grid that
    /// projects nowhere would frame a render on null island. It subdivides each
    /// edge 512 times rather than walking grid points: a conic's edges are
    /// curves and the extreme latitude sits between two points, not on one. It
    /// also skips perimeter samples that are not on the Earth at all, which an
    /// oversized §3.140 grid produces, and widens to the full 360° when the
    /// domain surrounds the projection pole and the enclosing longitude arc
    /// therefore degenerates.
    ///
    /// The families whose box is walked from the grid's edge (rotated
    /// lat/lon, Lambert conformal, Lambert azimuthal, transverse Mercator and
    /// geostationary) cannot see a pole inside the grid from there, nor tell
    /// an edge that circles the globe from one that does not. So each is asked
    /// two more questions through [`inverse_at`](Self::inverse_at): whether
    /// either pole lies inside its raster, which takes that side of the box
    /// to ±90°, and whether any point of the meridian halfway across the
    /// widest gap its edge leaves lies on the raster, which means it covers
    /// every meridian and takes the box to the full 360°, from -180 to 180
    /// (#2058). A pole on the raster's edge does not count: the grid reaches
    /// it from one side only. Before, a rotated grid over a pole reported a
    /// box that stopped short of it, and a rotated global grid one 180° wide.
    ///
    /// The antimeridian convention on [`LonLatBox`] applies: `lon_min` may
    /// fall below -180 (or `lon_max` above 180) to describe a window spanning
    /// it, and normalizing either into range collapses the span.
    pub fn lonlat_bbox(&self) -> Option<LonLatBox> {
        let extent = self.edge_lonlat_bbox()?;
        Some(match self {
            Self::RotatedLatLon(_)
            | Self::Lambert(_)
            | Self::LambertAzimuthal(_)
            | Self::TransverseMercator(_)
            | Self::Geostationary(_) => self.widened_over_what_the_edge_hides(extent),
            // The corner-pinned families state their extent, a lookup grid
            // measures its own (`SpatialIndex::lonlat_bbox`), and a polar
            // stereographic grid checks its pole exactly, in the plane.
            _ => extent,
        })
    }

    /// `extent`, a box walked from the grid's edge, taken to a pole inside
    /// the raster, and to the full 360° when a point of the meridian halfway
    /// across the gap the box leaves lies on the raster. See
    /// [`lonlat_bbox`](Self::lonlat_bbox).
    ///
    /// A grid with no point on that meridian has a real gap there. One with a
    /// point on it either holds a pole, or circles the globe as a belt whose
    /// edge, walked, leaves no gap wider than the walk's own spacing.
    ///
    /// So the poles are asked first, two calls, and the meridian is sampled
    /// only when the gap is under half a turn. A grid holding neither pole
    /// reaches the meridian in its gap only where its edge crosses that
    /// meridian, which the walk sees unless the crossing falls between two
    /// of its points; a gap the walk leaves that way is as wide as one of its
    /// steps, not half the globe. A regional grid's gap is the rest of the
    /// globe, so it pays for two inverses here, not two thousand.
    fn widened_over_what_the_edge_hides(&self, extent: LonLatBox) -> LonLatBox {
        /// Points tried along the meridian between the poles, after a first
        /// pass of [`COARSE_SAMPLES`] that finds a wide belt sooner. A belt
        /// the meridian crosses for less than 180° / 2048, about 0.09° of
        /// latitude, can fall between two of them.
        const MERIDIAN_SAMPLES: u32 = 2048;
        /// The first, coarse pass along the meridian.
        const COARSE_SAMPLES: u32 = 64;
        /// How far inside the raster, in cells, a pole must be to count as
        /// held: a grid whose edge runs through the pole reaches it from one
        /// side only and covers no more than half the meridians.
        const POLE_INSET: f64 = 1e-6;
        let Some((ni, nj)) = self.dims() else {
            return extent;
        };
        let (last_i, last_j) = (f64::from(ni) - 1.0, f64::from(nj) - 1.0);
        // A grid whose columns close on themselves has no edge across its
        // columns: the step from the last column back to the first is as much
        // the grid as any other.
        let periodic = self.is_periodic_x();
        let inverse = self.inverse_at();
        // On the raster itself, not in the half cell past its edge that the
        // inverse also answers for, so a point beside the edge is not taken
        // for one on the grid.
        let on_grid = |lat: f64, lon: f64, inset: f64| {
            inverse(lat, lon).is_some_and(|g| {
                (periodic || (g.i >= inset && g.i <= last_i - inset))
                    && g.j >= inset
                    && g.j <= last_j - inset
            })
        };
        let gap = 360.0 - (extent.lon_max - extent.lon_min);
        let middle = extent.lon_max + gap / 2.0;
        let north = on_grid(90.0, middle, POLE_INSET);
        let south = on_grid(-90.0, middle, POLE_INSET);
        let crosses = |samples: u32| {
            (1..samples).any(|k| {
                let lat = -90.0 + 180.0 * f64::from(k) / f64::from(samples);
                on_grid(lat, middle, 0.0)
            })
        };
        let every_meridian = north
            || south
            || (gap < 180.0 && (crosses(COARSE_SAMPLES) || crosses(MERIDIAN_SAMPLES)));
        if !every_meridian {
            return extent;
        }
        LonLatBox::new(
            if south { -90.0 } else { extent.lat_min },
            if north { 90.0 } else { extent.lat_max },
            -180.0,
            180.0,
        )
    }

    /// [`lonlat_bbox`](Self::lonlat_bbox) as each family measures it, before
    /// a family walked from its edge is asked what the edge hides.
    fn edge_lonlat_bbox(&self) -> Option<LonLatBox> {
        match self {
            // The geographic families state their own corners, so the box is
            // the corners — unwrapped through `eastward_lon_span` so a grid
            // published from 180°E keeps its span instead of collapsing to one
            // cell.
            Self::LatLon(p) => Some(LonLatBox::from_corners(CornerPair::new(
                p.lat_first,
                p.lon_first,
                p.lat_last,
                p.lon_last,
            ))),
            Self::Gaussian(p) => Some(LonLatBox::from_corners(CornerPair::new(
                p.lat_first,
                p.lon_first,
                p.lat_last,
                p.lon_last,
            ))),
            // Rows crowd toward the equator, but the extreme latitudes are
            // still the two stated corners, so the box is the corners here too.
            Self::Mercator(p) => Some(LonLatBox::from_corners(CornerPair::new(
                p.lat_first,
                p.lon_first,
                p.lat_last,
                p.lon_last,
            ))),
            // The corners are rotated-frame degrees, so — unlike every other
            // geographic family — they are not the geographic extent. The
            // projector walks the rotated perimeter and unrotates it.
            Self::RotatedLatLon(p) => Some(RotatedLatLonProjector::new(*p).lonlat_bbox()),
            // The extent of its own centers (#445), widened to the full circle
            // when they surround a pole and the enclosing arc stops meaning
            // anything — the same degeneracy `PolarStereo` handles below.
            Self::Lookup(ix) => ix.lonlat_bbox(),
            // Gated on the cone the same way `forward` is, and asked for the
            // box only of what could be placed: a cone with no usable standard
            // parallels, or on a declared radius of zero, otherwise reports a
            // box on the south pole for a grid whose `inverse` declines every
            // point of it.
            Self::Lambert(p) => {
                let (proj, resolves) = lambert_resolving(p);
                placed_bbox(resolves, &proj)
            }
            Self::PolarStereo(p) => {
                let (proj, resolves) = polar_stereo_resolving(p);
                let box_ = placed_bbox(resolves, &proj)?;
                if proj.pole_inside_grid() {
                    // Every meridian is present and the enclosing arc has no
                    // empty gap to be the complement of, so the walk's
                    // longitudes mean nothing here.
                    let (lat_min, lat_max) = if p.south_pole {
                        (-90.0, box_.lat_max)
                    } else {
                        (box_.lat_min, 90.0)
                    };
                    Some(LonLatBox::new(lat_min, lat_max, -180.0, 180.0))
                } else {
                    Some(box_)
                }
            }
            // Gated on the spheroid the same way `forward` is: a box walked
            // with degenerate constants is finite and meaningless, which frames
            // a render on nothing.
            Self::TransverseMercator(p) => {
                let (proj, resolves) = transverse_mercator_resolving(p);
                placed_bbox(resolves, &proj)
            }
            Self::LambertAzimuthal(p) => {
                let (proj, resolves) = lambert_azimuthal_resolving(p);
                placed_bbox(resolves, &proj)
            }
            // The on-disk extent, so a cropped sector (GOES CONUS or
            // mesoscale, a Meteosat sector) frames its sector rather than a
            // hemisphere. A full disc whose whole perimeter is limb has no
            // on-disk sample to walk; fall back there to the full latitude span
            // and a quarter-turn of longitude either side of the sub-satellite
            // point, which is what the napi warp has framed such a grid with
            // since §3.90 landed. Off-disk pixels invert to `None` regardless,
            // so the fallback affects framing and never correctness.
            //
            // The projector's `None` has a second cause the fallback must not
            // cover: a raster it cannot walk at all — a single column or row,
            // or a zero scan-angle step — which `inverse` also declines for
            // every point. Framing a hemisphere for one of those describes a
            // grid the message does not contain.
            Self::Geostationary(p) => {
                let proj = GeostationaryProjector::new(*p);
                // The fallback describes the disc a satellite over `sub_lon_deg`
                // would see, so it is only available when there is a body to
                // see: a shapeless or unseeable ellipsoid has no hemisphere to
                // frame either, and `inverse` declines every pixel of it (#610).
                (proj.raster_is_walkable() && proj.is_well_defined()).then(|| {
                    proj.lonlat_bbox().unwrap_or(LonLatBox::new(
                        -90.0,
                        90.0,
                        p.sub_lon_deg - 90.0,
                        p.sub_lon_deg + 90.0,
                    ))
                })
            }
            Self::Unstructured(_) | Self::Unsupported { .. } => None,
        }
    }

    /// Whether the grid's column axis closes on itself: one column step past
    /// the last column lands back on the first.
    ///
    /// Only a geographic family can. A projected grid's columns are
    /// projection-plane metres and no finite number of them wraps the Earth; a
    /// lookup grid is a list of centers with no column axis to close. Judged
    /// from the stated corners and the column count, by [`lon_grid_is_global`],
    /// which admits a grid whose last column stops one step short of the seam —
    /// the ordinary case, since repeating the seam column would store it twice.
    ///
    /// [`RotatedLatLon`](Self::RotatedLatLon) is judged in its **rotated**
    /// frame, because that is the frame its corners and its inverse map are both
    /// stated in and therefore the frame a column index actually wraps in. A
    /// rotated grid that closes on itself there closes on itself on the sphere
    /// too.
    ///
    /// This is the one predicate for the question. Both hosts asked it
    /// separately before #571 and disagreed about rotated lat/lon: the umbrella
    /// widened such a grid's render window and the napi warp did not.
    pub fn is_periodic_x(&self) -> bool {
        // A reduced grid never reaches here as itself: both GRIB crates widen
        // its rows to a regular `ni` raster in the conversion, so it arrives as
        // `LatLon` or `Gaussian` with the raster's own east edge (#503, #543).
        let corners = match self {
            Self::LatLon(p) => (p.lon_first, p.lon_last, p.ni),
            Self::Gaussian(p) => (p.lon_first, p.lon_last, p.ni),
            // Evenly spaced in longitude like the two above, so the same corner
            // test decides it; only the row spacing differs.
            Self::Mercator(p) => (p.lon_first, p.lon_last, p.ni),
            Self::RotatedLatLon(p) => (p.lon_first, p.lon_last, p.ni),
            _ => return false,
        };
        lon_grid_is_global(eastward_lon_span(corners.0, corners.1), corners.2)
    }

    /// The window a render should frame, as opposed to
    /// [`lonlat_bbox`](Self::lonlat_bbox), which is where the data is.
    ///
    /// A grid whose columns close on themselves owns the gap between its last
    /// column and its first: the periodic sampler fills it, and a window that
    /// stops at the last declared column leaves the seam meridian as a stripe of
    /// background one cell wide. So such a grid's window is its extent carried a
    /// full turn east ([`LonLatBox::widened_to_full_turn`]).
    ///
    /// A [`Lookup`](Self::Lookup) grid whose cells with a position enclose no
    /// area, a single cell or cells on one parallel or meridian, is framed
    /// over a square around them, of the line's length or 1° for a single
    /// cell, clipped at the poles (#2083, #2614). A spread across the line
    /// under a fiftieth of the grid's own nearest spacing counts as none,
    /// whatever cutoff [`SpatialIndex::with_max_distance`] sets, so a column
    /// stored as float32 is framed as an exact one (#2630, #2651). Its
    /// `lonlat_bbox` stays the cells' own extent. Before 0.7.0 such a grid's
    /// window was that extent, which encloses no area.
    ///
    /// Every other grid's window is its extent unchanged.
    ///
    /// Stating it here is the point: #553 gave the widening one home, and this
    /// gives *when to apply it* one home too. Before #571 the umbrella and the
    /// napi warp each decided it, under predicates that disagreed.
    ///
    /// **[`is_periodic_x`](Self::is_periodic_x) alone is not the condition**,
    /// and rotated lat/lon is why. Its periodicity is judged in the rotated
    /// frame — the frame a column index actually wraps in — while its extent is
    /// the unrotated perimeter walk, so composing the two would add 360° of
    /// *geographic* longitude on the strength of a turn measured somewhere
    /// else. Measured on a rotated grid covering rotated latitudes 80–90° over a
    /// full rotated turn: a polar cap 23° of geographic longitude wide, which
    /// the widening frames as the whole globe. Its seam gap is real, but closing
    /// it means walking the perimeter of the *closed* rotated turn and
    /// unrotating that, which is a larger change than the gap warrants — the
    /// same conclusion [`contour_seam_wraps`](Self::contour_seam_wraps) reaches
    /// about the same family, for the same reason, through the same predicate.
    ///
    /// [`SpatialIndex::with_max_distance`]: crate::SpatialIndex::with_max_distance
    pub fn render_window(&self) -> Option<LonLatBox> {
        if let Self::Lookup(index) = self {
            return index.render_window();
        }
        let extent = self.lonlat_bbox()?;
        Some(if self.columns_advance_eastward() && self.is_periodic_x() {
            extent.widened_to_full_turn()
        } else {
            extent
        })
    }

    /// Whether one step in `i` is one step east in *geographic* longitude, so a
    /// column index and the box [`lonlat_bbox`](Self::lonlat_bbox) reports are
    /// measured in the same frame.
    ///
    /// True for the corner-pinned geographic families, whose stated corners are
    /// geographic and whose longitude is `lon_first + i · step`. False for
    /// [`RotatedLatLon`](Self::RotatedLatLon), whose corners are rotated-frame
    /// degrees and whose rows are small circles — geographic longitude along one
    /// is neither uniform nor monotonic. False for the projected families, whose
    /// columns are plane metres, and for a lookup grid, which has no column
    /// formula at all.
    ///
    /// Two questions turn on this, and either would otherwise compose an answer
    /// from one frame with an answer from another: whether the contour tracer
    /// may unwrap the seam eastward, and whether the render window may be
    /// carried a full turn east.
    ///
    /// The reduced families arrive widened to their regular sibling, so they
    /// reach this as `LatLon` or `Gaussian`; leaving them out gave the same grid
    /// a seam gap in GRIB1 and none in GRIB2 (#503).
    fn columns_advance_eastward(&self) -> bool {
        matches!(
            self,
            Self::LatLon(_) | Self::Gaussian(_) | Self::Mercator(_)
        )
    }

    /// Whether the contour pass may march the seam cell that wraps column
    /// `ni - 1` round to column `0`.
    ///
    /// Two conditions, and both matter:
    ///
    /// 1. The grid is periodic — [`is_periodic_x`](Self::is_periodic_x), the
    ///    same answer the warp and the probe use (#332), read off the stated
    ///    corners, which for a rotated grid are *rotated* coordinates: the space
    ///    the index actually wraps in.
    /// 2. The family's geographic longitude advances uniformly eastward with
    ///    `i`. The seam interpolation runs in geographic longitude — a contour
    ///    vertex never sees any other coordinate — so it is valid only where one
    ///    step in `i` is one step east.
    ///
    /// A rotated grid that is global in rotated longitude therefore keeps its
    /// seam gap, which is why it fails the second condition and not the first.
    /// Its rows are small circles whose geographic longitude is neither uniform
    /// nor monotonic, so unwrapping such a seam eastward could sweep most of the
    /// way round the globe and draw a rim-to-rim streak in place of closing a
    /// one-cell gap. Closing it properly needs the seam interpolated in rotated
    /// space and rotated back, which is a larger change than the gap warrants.
    pub fn contour_seam_wraps(&self) -> bool {
        self.columns_advance_eastward() && self.is_periodic_x()
    }

    /// Whether a render may offer to reproject this grid onto a map — that is,
    /// whether [`inverse_at`](Self::inverse_at) will actually place points of
    /// it.
    ///
    /// **One predicate, and it is the one the render consults.** It used to be
    /// two, in the host: a grid-type allow-list that saw a family name and two
    /// spacings, and a second pass that re-asked the warp setup. A message can
    /// state every number a planar family needs, all present and finite, and
    /// still describe a projection that places no point — a cone whose standard
    /// parallels are both on the equator, an Earth smaller than one cell of the
    /// grid drawn on it, a latitude of true scale past ±90°, a geostationary
    /// ellipsoid the satellite has no line of sight to. Answering `true` there
    /// promises a host a target the warp then refuses (#603, #610).
    ///
    /// The corner-pinned families answer from `scan` alone. Their inverse maps
    /// assume columns run west to east, so an `i_negative` grid stays in its
    /// source projection; the row direction does not matter, because the map is
    /// built from the two stated corners whichever way they run.
    ///
    /// The projected families ignore `scan` entirely, because they have already
    /// absorbed it: [`signed_grid_increments`] baked the direction bits into
    /// their spacings before the variant was built. What they are asked instead
    /// is whether the plane is real *and the raster has a place in it*, through
    /// the same `planar_grid_is_placeable` that [`forward`](Self::forward),
    /// [`lonlat_bbox`](Self::lonlat_bbox) and
    /// [`plane_affine`](Self::plane_affine) gate on — so this cannot offer a
    /// grid whose other three answers are all `None`. A §3.20 corner at the far
    /// pole is such a grid: the origin lands at 1.9e23 m, where adding a 60 km
    /// step is a no-op in `f64`, and `inverse` then declines every pixel.
    ///
    /// The plane itself is measured twice, on purpose, and by every one of
    /// those answers rather than by this one alone (#1002) —
    /// against the **declared** radius, which is what a message states and what
    /// the render's own parameter builders measure, and against the family's own
    /// plane inside `is_well_defined`, which is a different number for two of
    /// the four. A polar stereographic plane is `2·R·k₀` (1.87·R at a ±60°
    /// latitude of true scale) and a transverse Mercator plane is
    /// `k·rectifying_radius`, so a grid stating a cell between the two would
    /// otherwise be offered here and refused by the render, or placed and then
    /// refused every operation that needs its points.
    ///
    /// [`Lookup`](Self::Lookup) is always reprojectable: its inverse is a
    /// nearest-cell search over centers that carry their own positions, so there
    /// is no scan direction to be wrong about and no projection to collapse
    /// (#445).
    pub fn reprojectable(&self, scan: Scan) -> bool {
        match self {
            // Reduced grids arrive widened to a regular raster, so they reach
            // this through the same two arms as their regular siblings.
            Self::LatLon(_) | Self::Gaussian(_) | Self::Mercator(_) | Self::RotatedLatLon(_) => {
                !scan.i_negative
            }
            Self::Lookup(_) => true,
            Self::Lambert(p) => {
                let (proj, resolves) = lambert_resolving(p);
                planar_grid_is_placeable(resolves, &proj)
            }
            Self::PolarStereo(p) => {
                let (proj, resolves) = polar_stereo_resolving(p);
                planar_grid_is_placeable(resolves, &proj)
            }
            Self::TransverseMercator(p) => {
                let (proj, resolves) = transverse_mercator_resolving(p);
                planar_grid_is_placeable(resolves, &proj)
            }
            Self::LambertAzimuthal(p) => {
                let (proj, resolves) = lambert_azimuthal_resolving(p);
                planar_grid_is_placeable(resolves, &proj)
            }
            // No radius floor: a space view's axes are scan angles rather than
            // metres and every term of its maths is a ratio, so shrinking the
            // whole system leaves the picture where it was. Its own
            // `is_well_defined` catches a shapeless ellipsoid, and
            // `raster_is_walkable` catches the grid — the two conditions
            // `lonlat_bbox` and `inverse` gate on, asked here so all three
            // answer together. Spelling the raster half as `dx_rad != 0.0` would
            // miss a `NaN`, which *is* `!= 0.0`, and that is the silent NaN
            // index #603 was filed for.
            Self::Geostationary(p) => {
                let proj = GeostationaryProjector::new(*p);
                proj.raster_is_walkable() && proj.is_well_defined()
            }
            Self::Unstructured(_) | Self::Unsupported { .. } => false,
        }
    }

    /// A PROJ definition string for the grid's coordinate reference system, or
    /// `None` for a family this type cannot place.
    ///
    /// Also `None` when the parameters describe no CRS: a radius or axes that
    /// are no body, a transverse Mercator scale factor at or below zero, a
    /// geostationary camera at or below the surface, or a cone or plane the
    /// family's own constants refuse. PROJ refuses those strings (`Must
    /// specify ellipsoid or sphere`, `k_0 ... should be > 0`, `Invalid value
    /// for h`), so none is written, whoever built the params (#844). A CRS
    /// that resolves under a raster this type cannot place, such as one with a
    /// zero grid step, still has its string: the CRS is sound, and only the
    /// [`plane_affine`](Self::plane_affine) half is missing.
    ///
    /// What a browser map library wants: hand it this and the projected
    /// coordinates agree with [`forward`](Self::forward), which is what
    /// `tests/grid_geometry_proj.rs` checks against PROJ itself rather than by
    /// eye. The projected families emit absolute projection coordinates with no
    /// false easting or northing, because that is what `core`'s forward maps
    /// compute; the grid origin is applied on top, by
    /// [`inverse`](Self::inverse), not by the CRS.
    ///
    /// The Earth is the sphere the message declared (`+R=`), never a datum:
    /// a GRIB grid states a radius, and substituting WGS84 would move a
    /// continental grid by kilometres. The two spheroidal families state both
    /// axes (`+a=` / `+b=`) for the same reason — a UKV grid on Airy 1830 is
    /// 2.8 km out on a mean radius, an EFAS grid 13.5 km.
    ///
    /// Transverse Mercator is the one family whose CRS *does* carry a false
    /// easting and northing: §3.12 states them, and `X1`/`Y1` are already
    /// measured in the plane they define, so leaving them out of the string
    /// would move the grid by exactly them.
    ///
    /// [`RotatedLatLon`](Self::RotatedLatLon) is the one geographic family
    /// whose CRS is not `+proj=longlat`: its raster axes are degrees in the
    /// *rotated* frame, so the CRS is a PROJ `ob_tran` and the affine is
    /// measured in that frame. Three things about the string were settled
    /// against PROJ rather than guessed (#569), because each of them is a
    /// convention the two sides could differ on silently:
    ///
    /// - **The pole.** A message states the projection's *south* pole;
    ///   `ob_tran` takes the new *north* one, and with `+o_lon_p=0` it reads
    ///   that pole as `(+o_lat_p, +lon_0 + 180)`. So `o_lat_p` is
    ///   `-south_pole_lat` and `lon_0` carries `south_pole_lon`.
    /// - **The rotation angle.** eccodes' `unrotate` — the routine
    ///   [`forward`](Self::forward) matches for this family — applies
    ///   `angle_of_rotation` to the *geographic* longitude it returns, after
    ///   the rotation, which makes the whole map a function of
    ///   `lon - (south_pole_lon - angle_of_rotation)`. `ob_tran` expresses it
    ///   by folding it into `lon_0`, then, and not with a term of its own.
    ///   `+o_lon_p` stays `0`: it spins the *rotated* longitudes, which is a
    ///   different rotation from the one a message states.
    /// - **The units.** `+o_proj=longlat` emits radians, so the degrees the
    ///   affine is quoted in need `+to_meter=<π/180>` — a modifier none of the
    ///   other eight families carry.
    ///
    /// **That last term is the one place a browser host cannot take this
    /// string at face value.** proj4js (checked at 2.22.0) implements
    /// `ob_tran` and agrees with PROJ to the last digit on this family's
    /// points — but its `o_proj=longlat` plane is *already* degrees, so it
    /// reads `+to_meter` as a second scaling and lands 28.8° away on the
    /// COSMO-EU shape `grid_geometry_proj.golden.json` checks. A proj4js
    /// consumer wants this string with `+to_meter` **removed** and the affine
    /// used unchanged; a PROJ, GDAL or PROJ-in-wasm consumer wants it exactly
    /// as emitted. There is no single string that serves both, because the two
    /// libraries disagree about the unit of the plane rather than about where
    /// the grid is, and PROJ is this crate's oracle (see
    /// `tests/grid_geometry_proj.rs`). The other eight families are unaffected:
    /// their planes are metres, and proj4js reproduces them exactly.
    pub fn proj4(&self) -> Option<String> {
        match self {
            // Geographic: the values `forward` returns are already lon/lat.
            // No grid carries a radius for these, so the CRS states the one
            // core defaults to; it does not affect an angular coordinate.
            Self::LatLon(_) | Self::Gaussian(_) => Some(format!(
                "+proj=longlat +R={DEFAULT_EARTH_RADIUS_M} +no_defs"
            )),
            // The centers are already geodetic, so the CRS is the sphere they
            // are stated on — the same answer the two geographic families give.
            Self::Lookup(_) => Some(format!(
                "+proj=longlat +R={DEFAULT_EARTH_RADIUS_M} +no_defs"
            )),
            Self::Lambert(p) if !LambertProjector::new(*p).crs_resolves() => None,
            Self::Lambert(p) => Some(format!(
                "+proj=lcc +lat_1={} +lat_2={} +lat_0={} +lon_0={} +R={} +units=m +no_defs",
                p.latin1, p.latin2, p.lad, p.lov, p.earth_radius_m
            )),
            Self::PolarStereo(p) if !PolarStereoProjector::new(*p).crs_resolves() => None,
            Self::PolarStereo(p) => Some(format!(
                "+proj=stere +lat_0={} +lat_ts={} +lon_0={} +R={} +units=m +no_defs",
                if p.south_pole { -90.0 } else { 90.0 },
                if p.south_pole {
                    -p.lad.abs()
                } else {
                    p.lad.abs()
                },
                p.lov,
                p.earth_radius_m
            )),
            // The grid is evenly spaced in longitude and in the Mercator
            // ordinate, which is exactly the plane `+proj=merc` lays out. The
            // params carry no radius — they pin the grid by its corners alone —
            // so the CRS states core's default sphere and the affine is
            // measured on it. `+lat_ts=0` keeps the scale on the equator, which
            // is where the ordinate is defined from.
            Self::Mercator(_) => Some(format!(
                "+proj=merc +lat_ts=0 +lon_0=0 +R={DEFAULT_EARTH_RADIUS_M} +units=m +no_defs"
            )),
            Self::TransverseMercator(p) if !TransverseMercatorProjector::new(*p).crs_resolves() => {
                None
            }
            Self::TransverseMercator(p) => Some(format!(
                "+proj=tmerc +lat_0={} +lon_0={} +k_0={} +x_0={} +y_0={} +a={} +b={} \
                 +units=m +no_defs",
                p.lat_ref,
                p.lon_ref,
                p.scale_factor,
                p.false_easting_m,
                p.false_northing_m,
                p.semi_major_m,
                p.semi_minor_m
            )),
            Self::LambertAzimuthal(p) if !LambertAzimuthalProjector::new(*p).crs_resolves() => None,
            Self::LambertAzimuthal(p) => Some(format!(
                "+proj=laea +lat_0={} +lon_0={} +a={} +b={} +units=m +no_defs",
                p.standard_parallel, p.central_longitude, p.semi_major_m, p.semi_minor_m
            )),
            // PROJ measures a geostationary plane in metres on the satellite's
            // sight line: one radian of scan angle is `+h` metres, and `+h` is
            // the height above the ellipsoid, not the distance from its center
            // that `h_metres` carries.
            Self::Geostationary(p) if !GeostationaryProjector::new(*p).crs_resolves() => None,
            Self::Geostationary(p) => Some(format!(
                "+proj=geos +h={} +lon_0={} +sweep={} +a={} +b={} +units=m +no_defs",
                p.h_metres - p.r_eq,
                p.sub_lon_deg,
                if p.sweep_x { "x" } else { "y" },
                p.r_eq,
                p.r_pol
            )),
            // The rotated frame itself, as an oblique transformation of the
            // sphere the geographic families state. See the method's doc for
            // why the angle of rotation lands in `lon_0` and why the plane
            // needs `+to_meter` to be degrees.
            Self::RotatedLatLon(p) => Some(format!(
                "+proj=ob_tran +o_proj=longlat +o_lat_p={} +o_lon_p=0 +lon_0={} \
                 +R={DEFAULT_EARTH_RADIUS_M} +to_meter={DEG2RAD} +no_defs",
                // Subtracted from zero rather than negated: a message stating a
                // south pole on the equator is `-0.0` under unary minus, which
                // `{}` writes as `-0`. PROJ reads that fine, but the string is
                // also mirrored by `tools/gen_grid_geometry_proj_golden.py`,
                // where Python prints the same value as `0`.
                0.0 - p.south_pole_lat,
                p.south_pole_lon - rotated_latlon::reduced_rotation(p.angle_of_rotation),
            )),
            Self::Unstructured(_) | Self::Unsupported { .. } => None,
        }
    }

    /// Where the raster sits in the plane [`proj4`](Self::proj4) names: the
    /// first grid point and the step to the next one along each axis.
    ///
    /// This is the other half of what a map library needs. `proj4` says which
    /// plane; this says where in it the corner pixel goes and how big a pixel
    /// is. The two are computed from the same params in the same place so they
    /// cannot describe different planes — a host that derived the affine itself
    /// would be re-deriving the Mercator ordinate, the false easting, and the
    /// scan-angle-to-metre factor that the CRS strings already encode.
    ///
    /// `None` where there is no such plane: a lookup grid is a list of centers
    /// and an unmodeled family has no projection at all. An axis with no
    /// constant step reports `dx`/`dy` of `None` while the origin still
    /// stands — a Gaussian grid's rows are Gauss–Legendre nodes, and a mean
    /// spacing would misplace every row but the middle one.
    ///
    /// `None` also for a grid whose own projection does not resolve — a
    /// spheroid that is not one, a §3.12 scale factor of zero, a Lambert cone
    /// with no usable standard parallels or on a declared radius of zero, a
    /// Mercator corner at a pole. It is the same predicate
    /// [`forward`](Self::forward) and [`lonlat_bbox`](Self::lonlat_bbox) use,
    /// so the three cannot disagree with [`inverse`](Self::inverse) about
    /// whether a grid can be placed. The implication
    /// runs one way only: an affine means there is a CRS to measure it in,
    /// while [`proj4`](Self::proj4) can still name the plane of a grid that
    /// cannot be placed in it, because the plane is a property of the
    /// projection and the affine is a property of the grid.
    pub fn plane_affine(&self) -> Option<PlaneAffine> {
        /// Spacing of `n` points spanning `span`, or `None` for a single-point
        /// axis, where no spacing is defined.
        fn step(span: f64, n: u32) -> Option<f64> {
            (n > 1).then(|| span / f64::from(n - 1))
        }
        match self {
            Self::LatLon(p) => Some(PlaneAffine {
                x0: p.lon_first,
                y0: p.lat_first,
                dx: step(eastward_lon_span(p.lon_first, p.lon_last), p.ni),
                dy: step(p.lat_last - p.lat_first, p.nj),
                units: PlaneUnits::Degrees,
            }),
            Self::Gaussian(p) => Some(PlaneAffine {
                x0: p.lon_first,
                y0: p.lat_first,
                dx: step(eastward_lon_span(p.lon_first, p.lon_last), p.ni),
                dy: None,
                units: PlaneUnits::Degrees,
            }),
            // Measured on the `+proj=merc` plane of core's default sphere, the
            // one `proj4` names: metres east are `R·λ` and metres north are
            // `R·ln(tan(π/4 + φ/2))`, which is what makes the rows uniform.
            Self::Mercator(p) => {
                let r = DEFAULT_EARTH_RADIUS_M;
                let y_first = mercator_ordinate(p.lat_first);
                let y_last = mercator_ordinate(p.lat_last);
                if !y_first.is_finite() || !y_last.is_finite() {
                    // A corner sits at a pole, where the ordinate diverges —
                    // the same malformed-grid guard `mercator_point` and
                    // `mercator_inverse` apply. Without it the affine leaves
                    // here as an infinite origin and a NaN step, which JSON
                    // renders as `null` and which place the raster nowhere.
                    return None;
                }
                Some(PlaneAffine {
                    x0: r * p.lon_first * DEG2RAD,
                    y0: r * y_first,
                    dx: step(
                        r * eastward_lon_span(p.lon_first, p.lon_last) * DEG2RAD,
                        p.ni,
                    ),
                    dy: step(r * (y_last - y_first), p.nj),
                    units: PlaneUnits::Metres,
                })
            }
            // Gated on the same predicate as `forward` and `lonlat_bbox`: an
            // affine for a cone that resolves nowhere places the raster in a
            // plane no point of it can be read back out of, and an origin the
            // forward map sent to infinity reaches a host as JSON `null`.
            Self::Lambert(p) => {
                let (proj, resolves) = lambert_resolving(p);
                placed_affine(resolves, &proj)
            }
            Self::PolarStereo(p) => {
                let (proj, resolves) = polar_stereo_resolving(p);
                placed_affine(resolves, &proj)
            }
            Self::TransverseMercator(p) => {
                let (proj, resolves) = transverse_mercator_resolving(p);
                placed_affine(resolves, &proj)
            }
            Self::LambertAzimuthal(p) => {
                let (proj, resolves) = lambert_azimuthal_resolving(p);
                placed_affine(resolves, &proj)
            }
            // Scan angles become metres on the same sight line `+h` measures
            // along, so the affine and the CRS agree by construction.
            //
            // A zero or non-finite scan-angle step is the space-view form of
            // the degeneracy `planar_grid_is_placeable` refuses: it puts every
            // pixel of the raster on one plane coordinate, and `inverse`
            // declines such a grid for exactly that reason.
            Self::Geostationary(p) => {
                let h = p.h_metres - p.r_eq;
                let (dx, dy) = (h * p.dx_rad, h * p.dy_rad);
                let (x0, y0) = (h * p.x0, h * p.y0);
                // And the ellipsoid itself has to describe a body the satellite
                // can see, the same gate the four planar arms above put on
                // `is_well_defined`. A prolate pair or a satellite inside the
                // Earth leaves `h` finite and non-zero, so the step test below
                // passes on a view whose every pixel `inverse` declines (#610).
                (GeostationaryProjector::new(*p).is_well_defined()
                    && x0.is_finite()
                    && y0.is_finite()
                    && dx.is_finite()
                    && dy.is_finite()
                    && x0 + dx != x0
                    && y0 + dy != y0)
                    .then_some(PlaneAffine {
                        x0,
                        y0,
                        dx: Some(dx),
                        dy: Some(dy),
                        units: PlaneUnits::Metres,
                    })
            }
            // The lat/lon arm again, read in the rotated frame: the corners a
            // §3.1 message states are rotated-frame degrees, and that frame is
            // exactly the plane `proj4` names for this family. So the two are
            // the same arithmetic on the same numbers, and a host that placed
            // the raster with them lands where `forward` puts it.
            Self::RotatedLatLon(p) => Some(PlaneAffine {
                x0: p.lon_first,
                y0: p.lat_first,
                dx: step(eastward_lon_span(p.lon_first, p.lon_last), p.ni),
                dy: step(p.lat_last - p.lat_first, p.nj),
                units: PlaneUnits::Degrees,
            }),
            Self::Lookup(_) | Self::Unstructured(_) | Self::Unsupported { .. } => None,
        }
    }
}

/// The units a [`PlaneAffine`] is measured in — the axes of the CRS
/// [`GridGeometry::proj4`] names for the same grid.
///
/// `#[non_exhaustive]`, so a later release can add a unit, such as the US
/// survey foot of many state-plane CRSs, without a breaking change. The
/// `fieldglass` umbrella reports these units to hosts as its `AxisUnits`, so a
/// change that adds a variant here adds its `AxisUnits` value in the same
/// change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum PlaneUnits {
    /// `x` is a longitude and `y` a latitude, both in degrees.
    Degrees,
    /// Projection-plane metres.
    Metres,
}

/// Where a grid's raster sits in its own projection plane: the first scanned
/// point, and the step from it to the next one along each axis.
///
/// The step carries the scan sign, as the projected families' `dx`/`dy` do:
/// a north-to-south grid steps by a negative `dy`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaneAffine {
    /// Plane coordinate of the first scanned point along the column axis.
    pub x0: f64,
    /// Plane coordinate of the first scanned point along the row axis.
    pub y0: f64,
    /// `None` for an axis with no constant step — a single-point axis, or a
    /// Gaussian grid's rows.
    pub dx: Option<f64>,
    /// Signed step between rows — see `dx`.
    pub dy: Option<f64>,
    /// What `x0` / `y0` / `dx` / `dy` are measured in.
    pub units: PlaneUnits,
}

/// The two corner grid points a message states: the first scanned point and
/// the last, in the file's own scan order.
///
/// This is *what the message says*, not an axis-aligned box: `lat_first` may be
/// north or south of `lat_last`, and `lon_last` may be numerically below
/// `lon_first` on a grid published from 180°E. For the extent the data covers,
/// convert with [`LonLatBox::from_corners`].
///
/// The named fields exist because the corner pair and [`LonLatBox`] were both
/// bare `(f64, f64, f64, f64)` in *different orders*, so passing one where the
/// other was wanted compiled silently and drew a plausible-looking wrong map
/// (#553). Substituting them is now a type error:
///
/// ```compile_fail
/// use fieldglass_core::{CornerPair, LonLatBox};
/// fn frame(_: LonLatBox) {}
/// frame(CornerPair::new(60.0, 0.0, -60.0, 350.0));
/// ```
///
/// The conversion is the only way across, and it is not the identity — the
/// grid above runs north-down, so the box reorders its latitudes:
///
/// ```
/// use fieldglass_core::{CornerPair, LonLatBox};
/// fn frame(_: LonLatBox) {}
/// let corners = CornerPair::new(60.0, 0.0, -60.0, 350.0);
/// assert_eq!(LonLatBox::from_corners(corners).lat_min, -60.0);
/// frame(LonLatBox::from_corners(corners));
/// ```
///
/// The second example is what keeps the first honest. `compile_fail` is
/// satisfied by *any* compilation failure — rustdoc does not enforce an
/// `E0308` annotation on stable — so on its own it would still pass if
/// `CornerPair::new` changed arity or either type were renamed. The passing
/// example names the same items, so that drift fails a test rather than
/// quietly weakening one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CornerPair {
    /// Latitude of the first scanned grid point.
    pub lat_first: f64,
    /// Longitude of the first scanned grid point.
    pub lon_first: f64,
    /// Latitude of the last scanned grid point — the corner diagonally
    /// opposite `lat_first`.
    pub lat_last: f64,
    /// Longitude of the last scanned grid point.
    pub lon_last: f64,
}

impl CornerPair {
    /// The pair, in the order a GRIB grid section states it: `La1`, `Lo1`,
    /// `La2`, `Lo2`.
    #[must_use]
    pub const fn new(lat_first: f64, lon_first: f64, lat_last: f64, lon_last: f64) -> Self {
        Self {
            lat_first,
            lon_first,
            lat_last,
            lon_last,
        }
    }
}

/// An axis-aligned lat/lon box in degrees: *where a grid's data is*.
///
/// `lon_min` may fall below -180 (or `lon_max` above 180) to describe a window
/// spanning the antimeridian — the workspace-wide convention, which the warp
/// consumes through periodic trig. Do not normalize either bound into range
/// without collapsing the span.
///
/// This is the min/max form. The corner form a message states is
/// [`CornerPair`], which orders its four numbers differently; see that type for
/// why both are named rather than bare tuples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LonLatBox {
    /// Southern edge.
    pub lat_min: f64,
    /// Northern edge.
    pub lat_max: f64,
    /// Western edge.
    pub lon_min: f64,
    /// Eastern edge. `>= lon_min` for a box from [`Self::from_corners`] or a
    /// projector's perimeter walk; [`Self::new`] validates nothing, so a box
    /// built from a caller's own numbers is only as ordered as they were.
    pub lon_max: f64,
}

impl LonLatBox {
    /// The box from its four edges.
    #[must_use]
    pub const fn new(lat_min: f64, lat_max: f64, lon_min: f64, lon_max: f64) -> Self {
        Self {
            lat_min,
            lat_max,
            lon_min,
            lon_max,
        }
    }

    /// Box of a geographic grid from its two stated corners.
    ///
    /// The longitude runs `lon_first` eastward by [`eastward_lon_span`] rather
    /// than `min`/`max` of the two corners: a grid published from 180°E reports
    /// `lon_last` numerically below `lon_first`, and taking the extremes
    /// collapses the span to a single grid step. `lon_max` may therefore exceed
    /// 180, which is the convention [`GridGeometry::lonlat_bbox`] documents.
    #[must_use]
    pub fn from_corners(corners: CornerPair) -> Self {
        let CornerPair {
            lat_first,
            lon_first,
            lat_last,
            lon_last,
        } = corners;
        let span = eastward_lon_span(lon_first, lon_last);
        Self {
            lat_min: lat_first.min(lat_last),
            lat_max: lat_first.max(lat_last),
            lon_min: lon_first,
            lon_max: lon_first + span,
        }
    }

    /// The same western edge, carried a full turn east — *what window should a
    /// render frame*, as opposed to where the data is.
    ///
    /// A grid whose columns close on themselves owns the gap between its last
    /// column and its first: the periodic sampler fills it, and a window that
    /// stops at the last declared column leaves the seam meridian as a stripe
    /// of background one cell wide. Callers decide *whether* the grid is
    /// periodic — [`lon_grid_is_global`] for a corner-pinned family, the
    /// geometry's own answer elsewhere — and this states the widening once.
    #[must_use]
    pub fn widened_to_full_turn(self) -> Self {
        Self {
            lon_max: self.lon_min + 360.0,
            ..self
        }
    }

    /// The four edges as an array, for a plain-data boundary that carries them
    /// positionally (`[lat_min, lat_max, lon_min, lon_max]`).
    #[must_use]
    pub const fn to_array(self) -> [f64; 4] {
        [self.lat_min, self.lat_max, self.lon_min, self.lon_max]
    }

    /// Inverse of [`Self::to_array`].
    #[must_use]
    pub const fn from_array(edges: [f64; 4]) -> Self {
        Self::new(edges[0], edges[1], edges[2], edges[3])
    }
}

/// The direction a message walked its grid, traveling **beside** the geometry
/// rather than inside it (#571).
///
/// Beside, and not a field on each [`GridGeometry`] variant, for three reasons:
///
/// * The projected families already absorb the direction bits.
///   [`signed_grid_increments`] bakes the `i` and `j` signs into `dx_metres` /
///   `dy_metres` in both GRIB crates before a variant is built, so a flag on
///   [`LambertParams`] would state the same fact a second time and let the two
///   copies disagree.
/// * [`j_consecutive`](Self::j_consecutive) is not a property of the grid at
///   all. It says how the *message* stored its points, and both decoders
///   transpose such a field before anyone indexes it (`crate::storage_order`), so a
///   geometry carrying it would describe a layout that no longer exists.
/// * Only two questions need it, one flag each — reprojection eligibility reads
///   [`i_negative`](Self::i_negative), and which way up to draw the source view
///   reads [`j_positive`](Self::j_positive) — so a parameter is the honest
///   shape. [`GridGeometry::reprojectable`] and [`Self::source_rows`] are
///   those two questions.
///
/// The flags describe the raster a decoder **returns**, not the raw GDS byte
/// (#541, #792). A `j`-consecutive message is transposed on the way out, so the
/// raster it becomes is row-major and its `j_consecutive` is `false`: a scan
/// carrying the message's own bit would tell a consumer to transpose a second
/// time, and would make two messages on one grid, stored in different orders,
/// look as if their cells did not line up.
///
/// `#[non_exhaustive]`, because it surfaces on the `fieldglass` API as
/// `Georef::scan` and ADR-0006 requires it of every type there. Build one with
/// [`Self::new`] or [`Self::north_down`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Scan {
    /// Points run east→west rather than west→east (GRIB1 GDS octet 28 bit 1,
    /// GRIB2 §3 Flag Table 3.4 bit 1).
    pub i_negative: bool,
    /// Rows run in the `+y` direction (bit 2): south to north on a lat/lon
    /// grid.
    pub j_positive: bool,
    /// The raster holds adjacent points consecutive in `j` (column-major,
    /// bit 3), so point `(i, j)` is at `i * nj + j`.
    ///
    /// `false` for every raster a Fieldglass reader returns: both GRIB decoders
    /// transpose a column-major regular grid to row-major, and a quasi-regular
    /// grid ignores the bit, as eccodes does. A consumer that does meet `true`
    /// must transpose before indexing. See the type docs.
    pub j_consecutive: bool,
}

impl Scan {
    /// The three flags, in the order the flag tables list them.
    #[must_use]
    pub const fn new(i_negative: bool, j_positive: bool, j_consecutive: bool) -> Self {
        Self {
            i_negative,
            j_positive,
            j_consecutive,
        }
    }

    /// West-to-east rows walked north to south, row-major: the orientation a
    /// grid with no scan flag at all is read as.
    ///
    /// A predefined GRIB1 grid carries no GDS to state one, and is treated as
    /// this rather than as unknown. A NetCDF, Zarr or GeoTIFF grid has no
    /// scanning mode either: the `fieldglass` session reads its row order from
    /// its geometry, and only a geometry that states none defaults to this.
    #[must_use]
    pub const fn north_down() -> Self {
        Self::new(false, false, false)
    }

    /// The order to paint the source grid's rows in, at one pixel per grid
    /// point, given the order the caller asked of a north-up picture.
    ///
    /// The source view paints grid point `(i, j)` at pixel `(i, j)`, so a
    /// [`j_positive`](Self::j_positive) grid — row 0 southernmost — arrives
    /// upside down on a canvas whose first row is the top. Reversing it is
    /// what makes north up (#286), and the caller's own request composes with
    /// it: asking for a reversed view of an already-reversed grid is the grid
    /// as stored. It took the request as a `bool` before #1075.
    ///
    /// `requested` is relative to north, unlike a [`RowOrder`]'s own meaning:
    /// [`AsGiven`](RowOrder::AsGiven) asks for north up and
    /// [`Reversed`](RowOrder::Reversed) for north down. The return is the raw
    /// order to paint the grid's rows in.
    #[must_use]
    pub const fn source_rows(self, requested: RowOrder) -> RowOrder {
        match (requested, self.j_positive) {
            (RowOrder::AsGiven, false) | (RowOrder::Reversed, true) => RowOrder::AsGiven,
            (RowOrder::AsGiven, true) | (RowOrder::Reversed, false) => RowOrder::Reversed,
        }
    }
}

/// The order a raster's rows are painted in: as the values give them, first
/// row at the top, or reversed, last row at the top (#1075).
///
/// What `colormap::Palette::paint` and `overlay::project_polylines` take
/// where they took a `flip_y: bool`, `true` being [`Reversed`](Self::Reversed)
/// (named, not linked: both are behind the `render` feature and this type is
/// not). It says nothing about north: [`Scan::source_rows`] turns a request
/// about the picture into this, from the grid's own scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum RowOrder {
    /// The first row of values is the top row of the raster. The default.
    #[default]
    AsGiven,
    /// The last row of values is the top row of the raster.
    Reversed,
}

impl RowOrder {
    /// Whether this is [`Reversed`](Self::Reversed).
    #[must_use]
    pub const fn is_reversed(self) -> bool {
        matches!(self, Self::Reversed)
    }
}

/// Which pole a polar picture is centered on (#1075).
///
/// What the polar stereographic warp target takes where it took a
/// `south_pole: bool`, `true` being [`South`](Self::South). A grid's own
/// projection-center flag stays the `bool` its format stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Hemisphere {
    /// Centered on the North Pole. The default.
    #[default]
    North,
    /// Centered on the South Pole.
    South,
}

impl Hemisphere {
    /// Whether this is [`South`](Self::South).
    #[must_use]
    pub const fn is_south(self) -> bool {
        matches!(self, Self::South)
    }
}

/// Absolute-tolerance float compare, shared by every family's test module.
#[cfg(test)]
fn near(actual: f64, expected: f64, tol: f64) -> bool {
    (actual - expected).abs() < tol
}

/// Metres of great-circle error between two `(lat, lon)` pairs, close enough
/// for a comparison at this scale.
#[cfg(test)]
fn metres_apart(lat_a: f64, lon_a: f64, lat_b: f64, lon_b: f64) -> f64 {
    const M_PER_DEG: f64 = 111_320.0;
    let d_lat = (lat_a - lat_b) * M_PER_DEG;
    let d_lon = (lon_a - lon_b) * M_PER_DEG * (lat_a * DEG2RAD).cos();
    d_lat.hypot(d_lon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rotated_latlon::{rotate_latlon, unrotate_latlon};

    /// The sign of each increment is the scan direction. Moved here from
    /// `fieldglass-napi`, which tested this function for as long as it rebuilt
    /// grids out of its own DTO (#574); it is this crate's.
    #[test]
    fn signed_grid_increments_encode_scan_direction() {
        // Default scan (i: W→E, j: S→N) keeps positive magnitudes.
        assert_eq!(
            signed_grid_increments(5000.0, 5000.0, false, true),
            (5000.0, 5000.0)
        );
        // j scans north→south ⇒ dy negative.
        assert_eq!(
            signed_grid_increments(5000.0, 5000.0, false, false),
            (5000.0, -5000.0)
        );
        // i scans east→west ⇒ dx negative.
        assert_eq!(
            signed_grid_increments(5000.0, 5000.0, true, true),
            (-5000.0, 5000.0)
        );
        // Operates on magnitude, so it is idempotent on already-signed input.
        assert_eq!(
            signed_grid_increments(-5000.0, -5000.0, false, true),
            (5000.0, 5000.0)
        );
    }

    /// The conversion the corner form and the box form differ by, on the two
    /// cases that motivated naming them (#553): the ordinary north-down grid,
    /// where the box swaps the latitudes the message states in scan order, and
    /// the grid published from 180°E, where taking `min`/`max` of the two
    /// longitudes would collapse a full turn to one cell.
    #[test]
    fn a_box_from_corners_orders_latitudes_and_runs_longitude_eastward() {
        // North-down, west-to-east: only the latitudes are reordered.
        assert_eq!(
            LonLatBox::from_corners(CornerPair::new(60.0, -10.0, 20.0, 30.0)),
            LonLatBox::new(20.0, 60.0, -10.0, 30.0)
        );
        // Published from 180°E and running east through the antimeridian.
        // `lon_min`/`lon_max` of the corners would report 170..180, a 10°
        // sliver, in place of the 350° the grid actually covers.
        let crossing = LonLatBox::from_corners(CornerPair::new(90.0, 180.0, -90.0, 170.0));
        assert_eq!(crossing.lon_min, 180.0);
        assert!(
            (crossing.lon_max - 530.0).abs() < 1e-9,
            "east edge {} should be 180 + 350",
            crossing.lon_max
        );
    }

    /// Widening answers "what window should a render frame", so it moves only
    /// the eastern edge and leaves where the data is alone. A grid already a
    /// full turn wide is unchanged by it, which is what makes it safe to apply
    /// on a periodic grid without asking whether the seam column is duplicated.
    #[test]
    fn widening_moves_only_the_eastern_edge() {
        let data = LonLatBox::new(-90.0, 90.0, 0.0, 357.5);
        let window = data.widened_to_full_turn();
        assert_eq!(window, LonLatBox::new(-90.0, 90.0, 0.0, 360.0));
        assert_eq!(window.widened_to_full_turn(), window, "idempotent");
        // A window that already spans the turn from a shifted origin keeps its
        // origin rather than being normalized into [-180, 180].
        let shifted = LonLatBox::new(0.0, 10.0, 180.0, 400.0).widened_to_full_turn();
        assert_eq!(shifted, LonLatBox::new(0.0, 10.0, 180.0, 540.0));
    }

    /// The array form is the plain-data boundary the API DTOs carry, so the
    /// order it writes and the order it reads must be the same one.
    #[test]
    fn the_array_form_round_trips() {
        let b = LonLatBox::new(-12.0, 34.0, 100.0, 220.0);
        assert_eq!(b.to_array(), [-12.0, 34.0, 100.0, 220.0]);
        assert_eq!(LonLatBox::from_array(b.to_array()), b);
    }

    /// The rule itself, at its boundary and on the radii that are not numbers
    /// describing a sphere. The doc claims the two comparisons subsume a
    /// positivity clause; this is where that claim is checked, because a later
    /// rewrite into `radius > dx.abs()` would quietly admit a `NaN` radius.
    #[test]
    fn a_plane_spans_a_cell_only_when_it_is_wider_than_one() {
        assert!(plane_spans_a_grid_cell(6_371_229.0, 12_000.0, -12_000.0));
        // The sign of the step is the grid's scan direction, not its size.
        assert!(plane_spans_a_grid_cell(20.0, -19.0, 19.0));
        // Exactly one cell across is still one cell: nothing is resolvable.
        assert!(!plane_spans_a_grid_cell(12_000.0, 12_000.0, 12_000.0));
        assert!(!plane_spans_a_grid_cell(11_999.0, 12_000.0, 12_000.0));
        // One axis is enough to collapse the raster.
        assert!(!plane_spans_a_grid_cell(20_000.0, 1_000.0, 30_000.0));
        // #610 itself: shape-of-earth 1, scale = 6, value = 1.
        assert!(!plane_spans_a_grid_cell(1e-6, 12_000.0, 12_000.0));
        // A grid with no spacing passes vacuously; the doc says why, and
        // `PlanarGridProjector::inverse` refuses it on its own account.
        assert!(plane_spans_a_grid_cell(1e-6, 0.0, 0.0));
        // No separate well-definedness clause needed — these fail the
        // comparisons on their own.
        for radius in [0.0, -6_371_229.0, f64::NAN] {
            assert!(
                !plane_spans_a_grid_cell(radius, 12_000.0, 12_000.0),
                "radius {radius} passed"
            );
        }
    }

    /// Spheres and oblate spheroids are bodies; anything PROJ would refuse
    /// with "Must specify ellipsoid or sphere" is not (#844).
    #[test]
    fn an_oblate_spheroid_is_a_body_and_nothing_else_is() {
        assert!(is_oblate_spheroid(6_371_229.0, 6_371_229.0), "a sphere");
        assert!(is_oblate_spheroid(6_378_137.0, 6_356_752.314), "WGS84");
        // A tiny body is still a body; its size against the grid is
        // `plane_spans_a_grid_cell`'s question.
        assert!(is_oblate_spheroid(1e-6, 1e-6));
        for (a, b) in [
            (0.0, 0.0),
            (6_378_137.0, 0.0),
            (0.0, 6_356_752.314),
            (-6_378_137.0, -6_378_137.0),
            (6_356_752.314, 6_378_137.0),
            (f64::NAN, 6_356_752.314),
            (6_378_137.0, f64::NAN),
            (f64::INFINITY, 6_356_752.314),
            (f64::INFINITY, f64::INFINITY),
        ] {
            assert!(!is_oblate_spheroid(a, b), "({a}, {b}) is a body");
        }
    }

    /// Hand-built params whose CRS the family's own constants refuse get no
    /// PROJ string, whichever reader (or none) built them (#844). Each healthy
    /// set is perturbed in one field: the radius, an axis, the camera height or
    /// the scale factor. PROJ 9.4.0 refuses every string the old code wrote for
    /// these.
    #[test]
    fn a_crs_the_constants_refuse_has_no_proj_string() {
        let lambert = LambertParams {
            earth_radius_m: 6_371_229.0,
            ni: 10,
            nj: 10,
            lat_first: 20.0,
            lon_first: 250.0,
            lad: 25.0,
            lov: 265.0,
            dx_metres: 12_000.0,
            dy_metres: 12_000.0,
            latin1: 25.0,
            latin2: 25.0,
        };
        let polar = PolarStereoParams {
            earth_radius_m: 6_371_229.0,
            ni: 10,
            nj: 10,
            lat_first: 60.0,
            lon_first: 0.0,
            lov: 0.0,
            lad: 60.0,
            dx_metres: 12_000.0,
            dy_metres: 12_000.0,
            south_pole: false,
        };
        let tmerc = TransverseMercatorParams {
            semi_major_m: 6_377_563.396,
            semi_minor_m: 6_356_256.909,
            ni: 10,
            nj: 10,
            lat_ref: 49.0,
            lon_ref: -2.0,
            scale_factor: 0.999_601_27,
            false_easting_m: 400_000.0,
            false_northing_m: -100_000.0,
            x1_metres: 0.0,
            y1_metres: 0.0,
            dx_metres: 2_000.0,
            dy_metres: 2_000.0,
        };
        let laea = LambertAzimuthalParams {
            semi_major_m: 6_378_137.0,
            semi_minor_m: 6_356_752.314,
            ni: 10,
            nj: 10,
            lat_first: 50.0,
            lon_first: 10.0,
            standard_parallel: 52.0,
            central_longitude: 10.0,
            dx_metres: 5_000.0,
            dy_metres: 5_000.0,
        };
        let geos = GeostationaryParams {
            ni: 10,
            nj: 10,
            h_metres: 42_164_160.0,
            r_eq: 6_378_137.0,
            r_pol: 6_356_752.314,
            sub_lon_deg: -75.0,
            sweep_x: true,
            x0: -0.01,
            dx_rad: 0.002,
            y0: 0.01,
            dy_rad: -0.002,
        };
        let healthy = [
            GridGeometry::Lambert(lambert),
            GridGeometry::PolarStereo(polar),
            GridGeometry::TransverseMercator(tmerc),
            GridGeometry::LambertAzimuthal(laea),
            GridGeometry::Geostationary(geos),
        ];
        for g in &healthy {
            assert!(g.proj4().is_some(), "{}: healthy params", g.kind());
        }
        let mut refused = Vec::new();
        for r in [0.0, -6_371_229.0, f64::NAN, f64::INFINITY] {
            refused.push(GridGeometry::Lambert(LambertParams {
                earth_radius_m: r,
                ..lambert
            }));
            refused.push(GridGeometry::PolarStereo(PolarStereoParams {
                earth_radius_m: r,
                ..polar
            }));
        }
        for (a, b) in [
            (0.0, 0.0),
            (6_378_137.0, 0.0),
            (6_356_752.314, 6_378_137.0),
            (f64::NAN, 6_356_752.314),
        ] {
            refused.push(GridGeometry::TransverseMercator(TransverseMercatorParams {
                semi_major_m: a,
                semi_minor_m: b,
                ..tmerc
            }));
            refused.push(GridGeometry::LambertAzimuthal(LambertAzimuthalParams {
                semi_major_m: a,
                semi_minor_m: b,
                ..laea
            }));
            refused.push(GridGeometry::Geostationary(GeostationaryParams {
                r_eq: a,
                r_pol: b,
                ..geos
            }));
        }
        for k in [0.0, -0.0, -1.0, -0.999_601_27, f64::NAN, f64::NEG_INFINITY] {
            refused.push(GridGeometry::TransverseMercator(TransverseMercatorParams {
                scale_factor: k,
                ..tmerc
            }));
        }
        // A camera at the center, on the surface, or with no stated height.
        for h in [0.0, geos.r_eq, f64::NAN] {
            refused.push(GridGeometry::Geostationary(GeostationaryParams {
                h_metres: h,
                ..geos
            }));
        }
        for g in &refused {
            assert_eq!(g.proj4(), None, "{g:?}");
            assert_eq!(g.plane_affine(), None, "{g:?}");
        }
    }

    /// The committed `rotated_latlon_surface.grib2` fixture: 16×31 grid, rotated
    /// corners (60,0)→(0,30), southern pole at geographic (0,0), no rotation
    /// angle. eccodes 2.34.1 `grib_get_data` reports the corner geographic
    /// coordinates used below as the oracle.
    fn rotated_fixture_params() -> RotatedLatLonParams {
        RotatedLatLonParams {
            ni: 16,
            nj: 31,
            lat_first: 60.0,
            lon_first: 0.0,
            lat_last: 0.0,
            lon_last: 30.0,
            south_pole_lat: 0.0,
            south_pole_lon: 0.0,
            angle_of_rotation: 0.0,
        }
    }

    // -----------------------------------------------------------------------
    // Forward geolocation (grid index → lat/lon)
    // -----------------------------------------------------------------------
    //
    // The load-bearing property for every grid type: the forward map must be
    // the exact inverse of the `*_inverse` map the warp already uses. Those
    // inverses are the ones validated against eccodes, so round-tripping every
    // grid point through forward → inverse pins the new direction against
    // known-good code rather than against a hand-copied constant.

    /// Assert `forward(i, j) → (lat, lon) → inverse → (i, j)` over every point
    /// of a grid, to within a fraction of a grid cell.
    fn assert_round_trips(
        ni: u32,
        nj: u32,
        forward: impl Fn(u32, u32) -> Option<(f64, f64)>,
        inverse: impl Fn(f64, f64) -> Option<GridIndex>,
        tol: f64,
        what: &str,
    ) {
        for j in 0..nj {
            for i in 0..ni {
                let (lat, lon) = forward(i, j).unwrap_or_else(|| panic!("{what}: no ({i},{j})"));
                let idx = inverse(lat, lon)
                    .unwrap_or_else(|| panic!("{what}: ({i},{j}) → ({lat},{lon}) → off-grid"));
                assert!(
                    near(idx.i, i as f64, tol) && near(idx.j, j as f64, tol),
                    "{what}: ({i},{j}) → ({lat},{lon}) → ({}, {})",
                    idx.i,
                    idx.j
                );
            }
        }
    }

    #[test]
    fn latlon_forward_inverts_the_inverse_map() {
        // A 0.25° global grid scanning north-to-south, the common GFS layout.
        let p = LatLonParams {
            ni: 41,
            nj: 21,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 359.0,
        };
        assert_round_trips(
            p.ni,
            p.nj,
            |i, j| latlon_point(&p, i, j),
            |lat, lon| latlon_inverse(&p, lat, lon),
            1e-9,
            "latlon",
        );
        // Anchor: the first point is the grid's own first corner, by definition.
        assert_eq!(latlon_point(&p, 0, 0), Some((90.0, 0.0)));
        // A one-column grid has no step to walk: it sits at `lon_first`, and
        // its rows run between the corners as ever. A one-row grid sits at
        // `lat_first` (#1986). Neither divides by zero.
        let column = LatLonParams { ni: 1, ..p };
        assert_eq!(latlon_point(&column, 0, 0), Some((90.0, 0.0)));
        assert_eq!(latlon_point(&column, 0, p.nj - 1), Some((-90.0, 0.0)));
        let row = LatLonParams { nj: 1, ..p };
        assert_eq!(latlon_point(&row, 0, 0), Some((90.0, 0.0)));
        let (lat, lon) = latlon_point(&row, p.ni - 1, 0).expect("last column");
        assert!(
            near(lat, 90.0, 1e-12) && near(lon, 359.0, 1e-9),
            "{lat} {lon}"
        );
        // A grid with no points places none.
        assert!(latlon_point(&LatLonParams { ni: 0, ..p }, 0, 0).is_none());
    }

    #[test]
    fn latlon_forward_handles_an_antimeridian_crossing_grid() {
        // ECMWF open data runs 180° → 359.75° → 0° → 179.75°, so `lon_last` is
        // numerically below `lon_first`. The forward map must walk the *eastward*
        // span (as the inverse does), not the negative difference of the corners
        // — otherwise it would march west and mirror the field.
        let p = LatLonParams {
            ni: 5,
            nj: 3,
            lat_first: 20.0,
            lon_first: 180.0,
            lat_last: -20.0,
            lon_last: 100.0, // 280° of eastward span, wrapping the seam.
        };
        let (_, lon0) = latlon_point(&p, 0, 0).expect("first point");
        let (_, lon_last) = latlon_point(&p, 4, 0).expect("last column");
        assert!(near(lon0, 180.0, 1e-9));
        // Eastward span = 100 - 180 + 360 = 280°, so the last column is at
        // 180 + 280 = 460° ≡ 100°. The raw value keeps the grid's own frame.
        assert!(near(lon_last, 460.0, 1e-9), "lon_last {lon_last}");
        assert!(near(normalize_lon(lon_last), 100.0, 1e-9));
        assert_round_trips(
            p.ni,
            p.nj,
            |i, j| latlon_point(&p, i, j),
            |lat, lon| latlon_inverse(&p, lat, lon),
            1e-9,
            "latlon seam",
        );
    }

    #[test]
    fn mercator_forward_inverts_the_inverse_map() {
        // Rows are even in the Mercator ordinate, not in latitude: a linear
        // latitude walk would misplace every interior row, and the round-trip
        // through `mercator_inverse` is what catches that.
        let p = MercatorParams {
            ni: 12,
            nj: 9,
            lat_first: -40.0,
            lon_first: -100.0,
            lat_last: 40.0,
            lon_last: -20.0,
        };
        assert_round_trips(
            p.ni,
            p.nj,
            |i, j| mercator_point(&p, i, j),
            |lat, lon| mercator_inverse(&p, lat, lon),
            1e-9,
            "mercator",
        );
        // The interior rows must NOT be evenly spaced in latitude — proof the
        // ordinate is what's being stepped.
        let lat = |j| mercator_point(&p, 0, j).expect("on grid").0;
        let (a, b, c) = (lat(0), lat(1), lat(2));
        assert!(
            ((b - a) - (c - b)).abs() > 1e-3,
            "latitude spacing must not be uniform: {a}, {b}, {c}"
        );
        // The end rows are the declared corners exactly — not an ulp away. The
        // ordinate round-trip is not bit-exact, and that drift is enough for
        // `mercator_inverse`'s inclusive latitude bounds to read the last row as
        // off-grid, which would silently drop it from an export.
        assert_eq!(mercator_point(&p, 0, 0).map(|c| c.0), Some(p.lat_first));
        assert_eq!(
            mercator_point(&p, 0, p.nj - 1).map(|c| c.0),
            Some(p.lat_last)
        );
        // A one-row grid sits at the declared first latitude, and a one-column
        // grid at the first longitude (#1986).
        let row = MercatorParams { nj: 1, ..p };
        assert_eq!(mercator_point(&row, 0, 0), Some((p.lat_first, p.lon_first)));
        assert_eq!(
            mercator_point(&row, p.ni - 1, 0).map(|c| c.1),
            Some(p.lon_last)
        );
        let column = MercatorParams { ni: 1, ..p };
        assert_eq!(
            mercator_point(&column, 0, p.nj - 1),
            Some((p.lat_last, p.lon_first))
        );
        assert!(mercator_point(&MercatorParams { nj: 0, ..p }, 0, 0).is_none());
    }

    #[test]
    fn gaussian_forward_reads_the_true_row_latitudes() {
        // Gaussian rows sit at the Gauss–Legendre roots, unevenly spaced. The
        // forward map must read them from the cached table, not interpolate.
        let p = GaussianParams {
            ni: 16,
            nj: 8,
            lat_first: 78.0,
            lon_first: 0.0,
            lat_last: -78.0,
            lon_last: 337.5,
            n_parallels: 4,
        };
        let proj = GaussianProjector::new(p);
        assert_round_trips(
            p.ni,
            p.nj,
            |i, j| proj.grid_point_lonlat(i, j),
            |lat, lon| proj.inverse(lat, lon),
            1e-9,
            "gaussian",
        );
        // Row latitudes are the Gauss–Legendre roots, north-to-south here.
        let roots = gaussian_latitudes(4);
        for j in 0..p.nj {
            let (lat, _) = proj.grid_point_lonlat(0, j).expect("on grid");
            assert!(
                near(lat, roots[j as usize], 1e-12),
                "row {j}: {lat} vs root {}",
                roots[j as usize]
            );
        }
        // And they are *not* evenly spaced — the whole reason for the table.
        let d0 = roots[1] - roots[0];
        let d3 = roots[4] - roots[3];
        assert!((d0 - d3).abs() > 1e-3, "roots should not be uniform");
    }

    /// A regular Gaussian grid cut to a band of latitude, or to one row, is
    /// placed on the nodes `lat_first` names, not from the pole (#1986). The
    /// forward and the inverse map agree, in either scan direction.
    #[test]
    fn a_band_cut_gaussian_grid_is_placed_on_its_own_nodes() {
        let roots = gaussian_latitudes(4);
        // Rows 2..5 of the eight nodes, north to south and south to north.
        for (first, last, want) in [
            (roots[2], roots[4], [roots[2], roots[3], roots[4]]),
            (roots[4], roots[2], [roots[4], roots[3], roots[2]]),
        ] {
            let p = GaussianParams {
                ni: 8,
                nj: 3,
                lat_first: first,
                lon_first: 0.0,
                lat_last: last,
                lon_last: 315.0,
                n_parallels: 4,
            };
            let proj = GaussianProjector::new(p);
            for (j, lat) in want.iter().enumerate() {
                let (got, _) = proj.grid_point_lonlat(0, j as u32).expect("on grid");
                assert!(near(got, *lat, 1e-12), "row {j}: {got} vs {lat}");
            }
            assert_round_trips(
                p.ni,
                p.nj,
                |i, j| proj.grid_point_lonlat(i, j),
                |lat, lon| proj.inverse(lat, lon),
                1e-9,
                "band-cut gaussian",
            );
        }
        // A single row sits on the node `lat_first` names.
        let one = GaussianProjector::new(GaussianParams {
            ni: 12,
            nj: 1,
            lat_first: roots[5],
            lon_first: 0.0,
            lat_last: roots[5],
            lon_last: 330.0,
            n_parallels: 4,
        });
        let (lat, lon) = one.grid_point_lonlat(11, 0).expect("on grid");
        assert!(
            near(lat, roots[5], 1e-12) && near(lon, 330.0, 1e-9),
            "{lat} {lon}"
        );
    }

    /// A band of a regular Gaussian grid that has no rows to sit on is
    /// refused rather than drawn from the pole (#1986), as eccodes refuses it.
    #[test]
    fn a_gaussian_band_with_no_rows_to_sit_on_is_refused() {
        let roots = gaussian_latitudes(4);
        let band = |lat_first: f64, nj: u32, lat_last: f64| GaussianParams {
            ni: 8,
            nj,
            lat_first,
            lon_first: 0.0,
            lat_last,
            lon_last: 315.0,
            n_parallels: 4,
        };
        // Placeable: a band on the nodes, and any global grid (`nj == 2N`).
        assert_eq!(band(roots[2], 3, roots[4]).row_placement_refusal(), None);
        assert_eq!(band(roots[5], 1, roots[5]).row_placement_refusal(), None);
        assert_eq!(band(78.0, 8, -78.0).row_placement_refusal(), None);
        // A first latitude that is no node names no row, and the reason names
        // the latitude and N.
        let why = band(30.0, 3, 10.0)
            .row_placement_refusal()
            .expect("off node");
        assert!(
            why.contains("30°") && why.contains("N4") && why.contains("is not one of"),
            "{why}"
        );
        // A hostile `N` or row count costs nothing and cannot overflow.
        let mut hostile = band(roots[2], 3, roots[4]);
        hostile.n_parallels = u32::MAX;
        assert!(hostile.row_placement_refusal().is_some());
        hostile.nj = u32::MAX;
        assert!(hostile.row_placement_refusal().is_some());
        // A global grid of an `N` over the cap is refused too, and no table of
        // latitudes is built for it (the table at N = 1e6 would take hours, so
        // finishing at all is the check).
        let global = GaussianParams {
            ni: 1,
            nj: 2_000_000,
            n_parallels: 1_000_000,
            ..band(90.0, 0, -90.0)
        };
        let why = global.row_placement_refusal().expect("over the cap");
        assert!(
            why.contains("N1000000") && why.contains("finer than any this build places"),
            "{why}"
        );
        // A global grid under the cap is placed even when `lat_first` is no node.
        assert_eq!(band(80.0, 8, -80.0).row_placement_refusal(), None);
        // A run that passes the last node.
        let why = band(roots[6], 3, roots[7])
            .row_placement_refusal()
            .expect("past");
        assert!(why.contains("run past") && why.contains("N4"), "{why}");
        // A run whose last row is not the stated last latitude.
        let why = band(roots[2], 3, roots[5])
            .row_placement_refusal()
            .expect("last");
        assert!(why.contains("not at its last latitude"), "{why}");
    }

    /// A projector built on an `N` over the cap builds no table and places
    /// nothing, however many rows the file states (a table at N = 1e6 would
    /// take hours, so returning at all is the check).
    #[test]
    fn a_gaussian_projector_over_the_cap_builds_no_table() {
        let projector = GaussianProjector::new(GaussianParams {
            ni: 1,
            nj: 2_000_000,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 0.0,
            n_parallels: 1_000_000,
        });
        assert_eq!(projector.grid_point_lonlat(0, 0), None);
        assert_eq!(projector.inverse(10.0, 0.0), None);
    }

    /// A projector built directly on a band that has no rows to sit on places
    /// nothing, rather than drawing the band from the pole (#1986).
    #[test]
    fn a_gaussian_band_with_no_rows_places_nothing() {
        let params = GaussianParams {
            ni: 8,
            nj: 3,
            lat_first: 30.0,
            lon_first: 0.0,
            lat_last: 10.0,
            lon_last: 315.0,
            n_parallels: 8,
        };
        let projector = GaussianProjector::new(params);
        for j in 0..3 {
            assert_eq!(projector.grid_point_lonlat(0, j), None);
        }
        assert_eq!(projector.inverse(20.0, 10.0), None);
        assert_eq!(projector.inverse(81.0, 10.0), None);
    }

    #[test]
    fn gaussian_forward_follows_a_south_to_north_scan() {
        // A south-first grid reverses the row order; the forward map must follow
        // the scan direction rather than always running north-to-south.
        let p = GaussianParams {
            ni: 8,
            nj: 8,
            lat_first: -78.0,
            lon_first: 0.0,
            lat_last: 78.0,
            lon_last: 315.0,
            n_parallels: 4,
        };
        let proj = GaussianProjector::new(p);
        let (first, _) = proj.grid_point_lonlat(0, 0).expect("on grid");
        assert!(first < 0.0, "a south-first scan must start south: {first}");
        assert_round_trips(
            p.ni,
            p.nj,
            |i, j| proj.grid_point_lonlat(i, j),
            |lat, lon| proj.inverse(lat, lon),
            1e-9,
            "gaussian s→n",
        );
    }

    /// A huge finite angle of rotation places exactly as its remainder after
    /// whole turns (#842). Before the reduction, `f32::MAX` put every column
    /// on one longitude and `1e30` stated `lon_0` as a 31-digit number.
    #[test]
    fn a_huge_angle_of_rotation_places_as_its_remainder() {
        let base = rotated_fixture_params();
        let at = |angle: f64| {
            GridGeometry::RotatedLatLon(RotatedLatLonParams {
                angle_of_rotation: angle,
                south_pole_lat: -40.0,
                south_pole_lon: 10.0,
                ..base
            })
        };
        for angle in [
            1e30,
            f64::from(f32::MAX),
            -1e30,
            7.2e75,
            725.0,
            -400.0,
            25.0,
        ] {
            let (huge, reduced) = (at(angle), at(angle % 360.0));
            assert_eq!(huge.lonlat_bbox(), reduced.lonlat_bbox(), "{angle}");
            assert_eq!(huge.proj4(), reduced.proj4(), "{angle}");
            for (i, j) in [(0, 0), (15, 0), (0, 30), (15, 30), (7, 12)] {
                let point = huge.forward(i, j);
                assert_eq!(point, reduced.forward(i, j), "{angle} at ({i}, {j})");
                let (lat, lon) = point.expect("on the grid");
                assert_eq!(
                    huge.inverse(lat, lon),
                    reduced.inverse(lat, lon),
                    "{angle} at ({i}, {j})"
                );
            }
        }
        // And the columns stay apart: the first row spans the 15 degrees of
        // rotated longitude it does at a small angle, not zero.
        let row = at(f64::from(f32::MAX));
        let (_, west) = row.forward(0, 0).unwrap();
        let (_, east) = row.forward(15, 0).unwrap();
        assert!((east - west).abs() > 1.0, "west {west}, east {east}");
    }

    #[test]
    fn rotated_latlon_forward_returns_geographic_coordinates() {
        let p = rotated_fixture_params();
        let proj = RotatedLatLonProjector::new(p);
        assert_round_trips(
            p.ni,
            p.nj,
            |i, j| rotated_latlon_point(&p, i, j),
            |lat, lon| proj.inverse(lat, lon),
            1e-6,
            "rotated latlon",
        );
        // The eccodes oracle already pinned in `unrotate_matches_eccodes_oracle`:
        // the first grid point, rotated (60, 0), is geographic (30, 180). The
        // forward map must report the *geographic* pair, not the rotated one.
        let (lat, lon) = rotated_latlon_point(&p, 0, 0).expect("first point");
        assert!(
            near(lat, 30.0, 1e-9) && near(lon.abs(), 180.0, 1e-9),
            "({lat},{lon})"
        );
    }

    #[test]
    fn planar_forward_walks_the_grid_from_its_origin() {
        // Lambert (CONUS) and polar stereographic (CMC) share the trait default:
        // origin + (i·dx, j·dy) in projected metres, then invert.
        let lambert = LambertProjector::new(LambertParams {
            earth_radius_m: DEFAULT_EARTH_RADIUS_M,
            ni: 21,
            nj: 15,
            lat_first: 38.5,
            lon_first: -126.0,
            lad: 38.5,
            lov: -95.0,
            dx_metres: 13_545.0,
            dy_metres: 13_545.0,
            latin1: 38.5,
            latin2: 38.5,
        });
        assert_round_trips(
            21,
            15,
            |i, j| Some(lambert.grid_point_lonlat(i, j)),
            |lat, lon| lambert.inverse(lat, lon),
            1e-6,
            "lambert",
        );
        // Grid point (0, 0) is the declared first corner, by construction.
        let (lat, lon) = lambert.grid_point_lonlat(0, 0);
        assert!(
            near(lat, 38.5, 1e-6) && near(lon, -126.0, 1e-6),
            "({lat},{lon})"
        );

        let polar = PolarStereoProjector::new(PolarStereoParams {
            earth_radius_m: DEFAULT_EARTH_RADIUS_M,
            ni: 21,
            nj: 17,
            lat_first: 27.203,
            lon_first: -135.213,
            lov: 249.0,
            lad: 60.0,
            dx_metres: 60_000.0,
            dy_metres: 60_000.0,
            south_pole: false,
        });
        assert_round_trips(
            21,
            17,
            |i, j| Some(polar.grid_point_lonlat(i, j)),
            |lat, lon| polar.inverse(lat, lon),
            1e-6,
            "polar stereo",
        );
        let (lat, lon) = polar.grid_point_lonlat(0, 0);
        assert!(
            near(lat, 27.203, 1e-6) && near(normalize_lon(lon), -135.213, 1e-6),
            "({lat},{lon})"
        );
    }

    #[test]
    fn planar_inverse_accepts_a_point_sitting_exactly_on_the_grid_edge() {
        // Regression guard. The projection arithmetic carries ~1e-13 of a cell
        // in round-off, so a coordinate lying exactly *on* the first row came
        // back with j = -6.9e-14 and was rejected as off-grid by the strict
        // `j < 0.0` bound — silently dropping the outermost row/column of every
        // Lambert and polar-stereo field to background. (The rotated lat/lon
        // inverse already snapped for this reason; these two never did.)
        let lambert = LambertProjector::new(LambertParams {
            earth_radius_m: DEFAULT_EARTH_RADIUS_M,
            ni: 21,
            nj: 15,
            lat_first: 38.5,
            lon_first: -126.0,
            lad: 38.5,
            lov: -95.0,
            dx_metres: 13_545.0,
            dy_metres: 13_545.0,
            latin1: 38.5,
            latin2: 38.5,
        });
        // Every point of the first row is on the edge; all must be accepted.
        for i in 0..21 {
            let (lat, lon) = lambert.grid_point_lonlat(i, 0);
            let idx = lambert
                .inverse(lat, lon)
                .unwrap_or_else(|| panic!("edge point ({i},0) → ({lat},{lon}) rejected"));
            assert!(near(idx.j, 0.0, 1e-6), "edge row j = {}", idx.j);
        }
        // A point genuinely outside the grid is still rejected — the snap must
        // not widen the grid, only absorb round-off.
        assert!(
            lambert.inverse(38.5, -126.0 - 5.0).is_none(),
            "a point well west of the grid must stay off-grid"
        );
    }

    #[test]
    fn geostationary_forward_locates_the_disk_and_rejects_space() {
        // A GOES-East-like full disk: the corners of the raster are space, so
        // the forward map must decline to invent a coordinate there, while the
        // center sits under the satellite.
        let p = GeostationaryParams {
            ni: 21,
            nj: 21,
            h_metres: 42_164_160.0,
            r_eq: 6_378_137.0,
            r_pol: 6_356_752.314_14,
            sub_lon_deg: -75.0,
            sweep_x: true,
            x0: -0.151844,
            dx_rad: 0.0151844,
            y0: 0.151844,
            dy_rad: -0.0151844,
        };
        let proj = GeostationaryProjector::new(p);
        // Center pixel looks straight down: the sub-satellite point.
        let (lat, lon) = proj
            .grid_point_lonlat(10, 10)
            .expect("center is on the disk");
        assert!(
            near(lat, 0.0, 1e-6) && near(lon, -75.0, 1e-6),
            "({lat},{lon})"
        );
        // The raster corners are off the limb.
        for (i, j) in [(0u32, 0u32), (20, 0), (0, 20), (20, 20)] {
            assert!(
                proj.grid_point_lonlat(i, j).is_none(),
                "corner ({i},{j}) should miss the Earth"
            );
        }
        // On-disk points round-trip through the inverse.
        for (i, j) in [(10u32, 10u32), (8, 12), (12, 8), (10, 6)] {
            let (lat, lon) = proj.grid_point_lonlat(i, j).expect("on disk");
            let idx = proj
                .inverse(lat, lon)
                .unwrap_or_else(|| panic!("({i},{j}) → ({lat},{lon}) → off-grid"));
            assert!(
                near(idx.i, i as f64, 1e-6) && near(idx.j, j as f64, 1e-6),
                "({i},{j}) → ({}, {})",
                idx.i,
                idx.j
            );
        }

        // #610: the geometry enum's three answers go with the projector's. A
        // satellite inside the body it is looking at leaves `h - r_eq` finite
        // and non-zero, so the affine's own step test would have handed back a
        // plane for a view that places nothing.
        let blind = GridGeometry::Geostationary(GeostationaryParams {
            h_metres: p.r_eq / 2.0,
            ..p
        });
        assert_eq!(blind.plane_affine(), None, "an unseeable Earth got a plane");
        assert_eq!(blind.forward(10, 10), None, "and placed a pixel");
        assert_eq!(blind.lonlat_bbox(), None, "and framed a box");
        // The healthy grid still answers all three.
        let seen = GridGeometry::Geostationary(p);
        assert!(seen.plane_affine().is_some());
        assert!(seen.forward(10, 10).is_some());
        assert!(seen.lonlat_bbox().is_some());
    }

    #[test]
    fn latlon_forward_matches_the_eccodes_point_iterator() {
        // The round-trip tests above pin the forward map against our own
        // inverse; this pins it against an *outside* oracle. Geometry and
        // coordinates are eccodes' `grib_get_data` output for the committed
        // fixture `crates/fieldglass-grib2/tests/fixtures/ccsds_regular_latlon.grib2`
        // (16 × 31, 60°N 0°E → 0°N 30°E), which is what a field export must
        // reproduce point for point. The lat/lon family carries no Earth-radius
        // dependence, so this is an exact check rather than a tolerance.
        let p = LatLonParams {
            ni: 16,
            nj: 31,
            lat_first: 60.0,
            lon_first: 0.0,
            lat_last: 0.0,
            lon_last: 30.0,
        };
        for (i, j, lat, lon) in [
            (0, 0, 60.0, 0.0),   // first point
            (1, 0, 60.0, 2.0),   // one column east: Δλ = 30/15 = 2°
            (7, 10, 40.0, 14.0), // interior: lat 60 - 10·2, lon 7·2
            (15, 30, 0.0, 30.0), // last point
        ] {
            let got = latlon_point(&p, i, j).expect("on grid");
            assert!(
                near(got.0, lat, 1e-9) && near(got.1, lon, 1e-9),
                "({i},{j}) → {got:?}, eccodes says ({lat}, {lon})"
            );
        }
    }

    #[test]
    fn normalize_lon_wraps_into_the_conventional_range() {
        assert!(near(normalize_lon(460.0), 100.0, 1e-12));
        assert!(near(normalize_lon(-190.0), 170.0, 1e-12));
        assert!(near(normalize_lon(0.0), 0.0, 1e-12));
        // The half-open convention: +180 folds onto -180, and stays there.
        assert!(near(normalize_lon(180.0), -180.0, 1e-12));
        assert!(near(normalize_lon(-180.0), -180.0, 1e-12));
    }

    #[test]
    fn unrotate_matches_eccodes_oracle() {
        let p = rotated_fixture_params();
        // First grid point: rotated (60, 0) → geographic (30, 180).
        let (lat, lon) = unrotate_latlon(
            p.lat_first,
            p.lon_first,
            p.angle_of_rotation,
            p.south_pole_lat,
            p.south_pole_lon,
        );
        assert!(near(lat, 30.0, 1e-6), "first-point lat = {lat}");
        assert!(near(lon, 180.0, 1e-6), "first-point lon = {lon}");
        // Last grid point: rotated (0, 30) → geographic (60, 90).
        let (lat, lon) = unrotate_latlon(
            p.lat_last,
            p.lon_last,
            p.angle_of_rotation,
            p.south_pole_lat,
            p.south_pole_lon,
        );
        assert!(near(lat, 60.0, 1e-6), "last-point lat = {lat}");
        assert!(near(lon, 90.0, 1e-6), "last-point lon = {lon}");
        // An interior first-row point: rotated (60, 2) → geographic
        // (29.980, 178.846) per the oracle (printed to 3 decimals).
        let (lat, lon) = unrotate_latlon(60.0, 2.0, 0.0, 0.0, 0.0);
        assert!(near(lat, 29.980, 2e-3), "interior lat = {lat}");
        assert!(near(lon, 178.846, 2e-3), "interior lon = {lon}");
    }

    #[test]
    fn rotate_is_inverse_of_unrotate() {
        // A non-trivial pole so every matrix term is exercised, plus a rotation
        // angle to cover the longitude shift.
        let (sp_lat, sp_lon, angle) = (-36.0, 18.0, 12.0);
        for &(rlat, rlon) in &[(45.0, 10.0), (-20.0, -75.0), (5.0, 140.0)] {
            let (lat, lon) = unrotate_latlon(rlat, rlon, angle, sp_lat, sp_lon);
            let (back_lat, back_lon) = rotate_latlon(lat, lon, angle, sp_lat, sp_lon);
            assert!(near(back_lat, rlat, 1e-9), "rlat {rlat} -> {back_lat}");
            // Compare longitudes modulo 360 to ignore wrap.
            let dlon = ((back_lon - rlon + 180.0).rem_euclid(360.0)) - 180.0;
            assert!(near(dlon, 0.0, 1e-9), "rlon {rlon} -> {back_lon}");
        }
    }

    #[test]
    fn rotated_inverse_maps_corners_to_grid_extent() {
        let p = rotated_fixture_params();
        let proj = RotatedLatLonProjector::new(p);
        // Geographic first corner (30, 180) → index (0, 0).
        let first = proj.inverse(30.0, 180.0).expect("first corner");
        assert!(near(first.i, 0.0, 1e-6) && near(first.j, 0.0, 1e-6));
        // Geographic last corner (60, 90) → index (ni-1, nj-1).
        let last = proj.inverse(60.0, 90.0).expect("last corner");
        assert!(near(last.i, p.ni as f64 - 1.0, 1e-6), "i = {}", last.i);
        assert!(near(last.j, p.nj as f64 - 1.0, 1e-6), "j = {}", last.j);
    }

    #[test]
    fn rotated_inverse_rejects_off_grid_and_nonfinite() {
        let proj = RotatedLatLonProjector::new(rotated_fixture_params());
        // Geographic (0, 0) rotates to the antipodal side of the grid.
        assert!(proj.inverse(0.0, 0.0).is_none(), "off-grid point");
        assert!(proj.inverse(f64::NAN, 180.0).is_none(), "NaN lat");
        assert!(proj.inverse(30.0, f64::INFINITY).is_none(), "inf lon");
    }

    #[test]
    fn rotated_bbox_covers_corner_latitudes() {
        // The geographic corner latitudes (30 and 60) must lie within the
        // reported box, and the box must not collapse.
        let LonLatBox {
            lat_min,
            lat_max,
            lon_min,
            lon_max,
        } = RotatedLatLonProjector::new(rotated_fixture_params()).lonlat_bbox();
        assert!(
            lat_min <= 30.0 + 1e-6 && lat_max >= 60.0 - 1e-6,
            "lat box too tight"
        );
        assert!(lon_max > lon_min, "degenerate lon span");
    }

    #[test]
    fn rotated_bbox_handles_antimeridian_crossing_rotated_columns() {
        // Real ECCC HRDPS continental grid: its rotated columns run
        // 345.18° → 42.31°, across the rotated antimeridian. Interpolating the
        // row edges over the raw corner difference swept the ~303° complement
        // arc — rotated longitudes that aren't in the grid — inflating the box
        // to nearly the whole globe, so the equirectangular render split the
        // field across the window's left and right edges.
        let p = RotatedLatLonParams {
            ni: 2540,
            nj: 1290,
            lat_first: -12.302501,
            lon_first: 345.17878,
            lat_last: 16.700001,
            lon_last: 42.306283,
            south_pole_lat: -36.08852,
            south_pole_lon: 245.305142,
            angle_of_rotation: 0.0,
        };
        let LonLatBox {
            lat_min,
            lat_max,
            lon_min,
            lon_max,
        } = RotatedLatLonProjector::new(p).lonlat_bbox();
        // The HRDPS continental domain covers North America — roughly
        // 27°N..71°N, 153°W..41°W, a ~112° longitude window.
        assert!(near(lat_min, 27.28, 0.05), "lat_min = {lat_min}");
        assert!(near(lat_max, 70.61, 0.05), "lat_max = {lat_max}");
        assert!(near(lon_min, -152.73, 0.05), "lon_min = {lon_min}");
        assert!(near(lon_max, -40.71, 0.05), "lon_max = {lon_max}");
    }

    #[test]
    fn lonlat_bbox_unwraps_antimeridian_crossing_grid() {
        // The real CMC fixture (lov=249) has its `+y` corner at +177.2° while
        // the other three are negative — the grid straddles the dateline.
        // Naive min/max would give a ~312°-wide box; unwrapping must yield a
        // tight, continuous span instead.
        let proj = PolarStereoProjector::new(PolarStereoParams {
            earth_radius_m: DEFAULT_EARTH_RADIUS_M,
            ni: 135,
            nj: 95,
            lat_first: 27.203,
            lon_first: -135.213,
            lov: 249.0,
            lad: 60.0,
            dx_metres: 60_000.0,
            dy_metres: 60_000.0,
            south_pole: false,
        });
        let LonLatBox {
            lat_min,
            lat_max,
            lon_min,
            lon_max,
        } = proj.lonlat_bbox();
        assert!(near(lat_min, 19.945, 1e-2), "lat_min {lat_min}");
        // The top edge bows toward the pole and reaches ~80.6°N — far above
        // the highest corner (60.5°N). Perimeter sampling must catch this.
        assert!(near(lat_max, 80.593, 5e-2), "lat_max {lat_max}");
        // +177.2° unwraps to ≈ -182.8°, giving a continuous ~151° span rather
        // than the spurious 312° box.
        assert!(near(lon_min, -182.805, 1e-2), "lon_min {lon_min}");
        assert!(near(lon_max, -31.933, 1e-2), "lon_max {lon_max}");
        assert!(lon_max - lon_min < 180.0, "span should be tight");
    }

    #[test]
    fn lonlat_bbox_lat_max_comes_from_edge_not_corner() {
        // Regression guard for the four-corner underestimate: the CMC grid's
        // corners top out at 60.5°N, but the boundary reaches ~80.6°N. A
        // corner-only box would report the former.
        let proj = PolarStereoProjector::new(PolarStereoParams {
            earth_radius_m: DEFAULT_EARTH_RADIUS_M,
            ni: 135,
            nj: 95,
            lat_first: 27.203,
            lon_first: -135.213,
            lov: 249.0,
            lad: 60.0,
            dx_metres: 60_000.0,
            dy_metres: 60_000.0,
            south_pole: false,
        });
        let corner_lat_max = proj
            .grid_corners_lonlat()
            .iter()
            .map(|c| c.0)
            .fold(f64::NEG_INFINITY, f64::max);
        let LonLatBox { lat_max, .. } = proj.lonlat_bbox();
        assert!(
            near(corner_lat_max, 60.476, 1e-2),
            "corner cap {corner_lat_max}"
        );
        assert!(
            lat_max > corner_lat_max + 15.0,
            "perimeter lat_max ({lat_max}) must clear the corner cap ({corner_lat_max})"
        );
    }

    #[test]
    fn lonlat_bbox_non_crossing_grid_encloses_corners() {
        // CONUS Lambert grid: all corners well clear of the dateline, so the
        // longitude unwrap is a no-op. The box must enclose every corner — and,
        // because edges bow, may extend beyond them in latitude (this grid's
        // boundary reaches ~83°N, above any corner).
        let proj = LambertProjector::new(LambertParams {
            earth_radius_m: DEFAULT_EARTH_RADIUS_M,
            ni: 601,
            nj: 401,
            lat_first: 38.5,
            lon_first: -126.0,
            lad: 38.5,
            lov: -95.0,
            dx_metres: 13_545.0,
            dy_metres: 13_545.0,
            latin1: 38.5,
            latin2: 38.5,
        });
        let corners = proj.grid_corners_lonlat();
        let LonLatBox {
            lat_min,
            lat_max,
            lon_min,
            lon_max,
        } = proj.lonlat_bbox();
        for (lat, lon) in corners {
            assert!(
                lat_min - 1e-6 <= lat && lat <= lat_max + 1e-6,
                "lat {lat} outside box"
            );
            assert!(
                lon_min - 1e-6 <= lon && lon <= lon_max + 1e-6,
                "lon {lon} outside box"
            );
        }
        // Edge bow lifts lat_max above the top corners.
        let corner_lat_max = corners
            .iter()
            .map(|c| c.0)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(lat_max > corner_lat_max, "edge should bow above corner lat");
    }

    #[test]
    fn lonlat_bbox_resolves_spans_wider_than_180_degrees() {
        // A synthetic projector whose perimeter sweeps 270° of longitude at a
        // constant latitude — wider than a single-reference unwrap can resolve.
        // The old code mis-bounded this (reporting a near-360° span); the
        // minimum-enclosing-arc must return the true ~270° window.
        struct WideMock;
        impl PlanarGridProjector for WideMock {
            fn grid_origin(&self) -> (f64, f64) {
                (0.0, 0.0)
            }
            fn grid_dims(&self) -> (u32, u32) {
                (271, 1)
            }
            fn grid_spacing(&self) -> (f64, f64) {
                (1.0, 1.0)
            }
            // Treat the plane x-coordinate directly as longitude (0..=270).
            fn inverse_lonlat(&self, x: f64, _y: f64) -> (f64, f64) {
                (12.0, x)
            }
            fn forward_xy(&self, _lat: f64, lon: f64) -> (f64, f64) {
                (lon, 0.0)
            }
        }

        let LonLatBox {
            lat_min,
            lat_max,
            lon_min,
            lon_max,
        } = WideMock.lonlat_bbox();
        assert!((lat_min - 12.0).abs() < 1e-9 && (lat_max - 12.0).abs() < 1e-9);
        let span = lon_max - lon_min;
        assert!(
            (span - 270.0).abs() < 1.0,
            "expected a tight ~270° span, got {span} ([{lon_min}, {lon_max}])"
        );
    }
}

/// The questions a host used to answer for itself, now `GridGeometry`'s (#571).
///
/// Their old homes were `fieldglass-napi`'s `grid_is_reprojectable` /
/// `gate_planar_reprojection` / `source_grid_is_periodic` / `contour_seam_wraps`
/// and `fieldglass`'s `geometry_is_periodic_x`; the coverage came with them,
/// widened to every family rather than to the grid-type strings one host
/// happened to spell.
#[cfg(test)]
mod grid_questions_tests {
    use super::*;

    fn latlon(ni: u32, lon_first: f64, lon_last: f64) -> GridGeometry {
        GridGeometry::LatLon(LatLonParams {
            ni,
            nj: 4,
            lat_first: 40.0,
            lon_first,
            lat_last: -40.0,
            lon_last,
        })
    }

    /// A healthy WRF-shaped Lambert domain: the family every planar assertion
    /// below perturbs one number of.
    fn lambert(earth_radius_m: f64, dx: f64, dy: f64) -> LambertParams {
        LambertParams {
            earth_radius_m,
            ni: 100,
            nj: 80,
            lat_first: 21.14,
            lon_first: -122.72,
            lad: 38.5,
            lov: -97.5,
            dx_metres: dx,
            dy_metres: dy,
            latin1: 38.5,
            latin2: 38.5,
        }
    }

    fn polar_stereo(earth_radius_m: f64, dx: f64, dy: f64) -> PolarStereoParams {
        PolarStereoParams {
            earth_radius_m,
            ni: 100,
            nj: 80,
            lat_first: 55.0,
            lon_first: -120.0,
            lov: -100.0,
            lad: 60.0,
            dx_metres: dx,
            dy_metres: dy,
            south_pole: false,
        }
    }

    /// Two flags decide two questions and nothing else reads them, which is the
    /// whole argument for scan traveling beside the geometry.
    #[test]
    fn a_south_to_north_scan_is_what_flips_the_source_view() {
        // North-down: the canvas order is already the grid order, so only the
        // caller's own request moves it.
        assert!(
            !Scan::north_down()
                .source_rows(crate::RowOrder::AsGiven)
                .is_reversed()
        );
        assert!(
            Scan::north_down()
                .source_rows(crate::RowOrder::Reversed)
                .is_reversed()
        );
        // South-to-north: row 0 is the southernmost, so it arrives upside down
        // and the flip is what makes north up. Asking for a flipped view of it
        // is the grid as stored.
        let up = Scan::new(false, true, false);
        assert!(up.source_rows(crate::RowOrder::AsGiven).is_reversed());
        assert!(!up.source_rows(crate::RowOrder::Reversed).is_reversed());
        // The other two flags never reach this answer.
        assert_eq!(
            Scan::new(true, false, true)
                .source_rows(crate::RowOrder::AsGiven)
                .is_reversed(),
            Scan::north_down()
                .source_rows(crate::RowOrder::AsGiven)
                .is_reversed()
        );
    }

    /// The corner-pinned families reproject west-to-east and stay in their
    /// source projection otherwise: a −i scan would be read by their inverse
    /// maps as an antimeridian wrap.
    #[test]
    fn corner_pinned_families_answer_from_the_scan_alone() {
        let west_to_east = Scan::north_down();
        let east_to_west = Scan::new(true, false, false);
        let gaussian = GridGeometry::Gaussian(GaussianParams {
            ni: 8,
            nj: 4,
            lat_first: 80.0,
            lon_first: 0.0,
            lat_last: -80.0,
            lon_last: 315.0,
            n_parallels: 2,
        });
        let mercator = GridGeometry::Mercator(MercatorParams {
            ni: 8,
            nj: 4,
            lat_first: 40.0,
            lon_first: 0.0,
            lat_last: -40.0,
            lon_last: 315.0,
        });
        let rotated = GridGeometry::RotatedLatLon(RotatedLatLonParams {
            ni: 8,
            nj: 4,
            lat_first: 40.0,
            lon_first: 0.0,
            lat_last: -40.0,
            lon_last: 315.0,
            south_pole_lat: -30.0,
            south_pole_lon: 10.0,
            angle_of_rotation: 0.0,
        });
        for grid in [latlon(8, 0.0, 315.0), gaussian, mercator, rotated] {
            let named = grid.kind().to_string();
            assert!(grid.reprojectable(west_to_east), "{named} west-to-east");
            assert!(!grid.reprojectable(east_to_west), "{named} east-to-west");
        }
    }

    /// A lookup grid has no scan direction to be wrong about — its centers carry
    /// their own positions (#445) — and an unmodeled family has no map at all.
    #[test]
    fn a_lookup_grid_always_reprojects_and_an_unmodeled_one_never_does() {
        let index = crate::spatial_index::SpatialIndex::new(
            2,
            2,
            &[10.0, 10.0, 20.0, 20.0],
            &[0.0, 1.0, 0.0, 1.0],
        )
        .expect("four finite centers make an index");
        let lookup = GridGeometry::Lookup(index);
        assert!(lookup.reprojectable(Scan::north_down()));
        assert!(lookup.reprojectable(Scan::new(true, true, true)));
        assert!(
            !GridGeometry::Unsupported {
                label: "healpix".to_string(),
                declared: None,
            }
            .reprojectable(Scan::north_down())
        );
    }

    /// The planar families ignore the scan — their direction bits are already in
    /// the signed spacings — and are asked instead whether the plane is real.
    #[test]
    fn planar_families_ignore_the_scan_and_need_a_plane_that_carries_a_cell() {
        let healthy = GridGeometry::Lambert(lambert(6_370_000.0, 3_000.0, 3_000.0));
        assert!(healthy.reprojectable(Scan::north_down()));
        assert!(
            healthy.reprojectable(Scan::new(true, true, false)),
            "a −i scan is already baked into Dx, so it must not gate a planar grid"
        );
        // A cone with both standard parallels on the equator resolves to
        // nothing, whatever its spacings say.
        assert!(
            !GridGeometry::Lambert(LambertParams {
                latin1: 0.0,
                latin2: 0.0,
                ..lambert(6_370_000.0, 3_000.0, 3_000.0)
            })
            .reprojectable(Scan::north_down())
        );
        // A grid with no step to walk, and one whose cell is wider than the
        // Earth it is drawn on.
        assert!(
            !GridGeometry::Lambert(lambert(6_370_000.0, 0.0, 3_000.0))
                .reprojectable(Scan::north_down())
        );
        assert!(
            !GridGeometry::Lambert(lambert(6_370_000.0, 12_000_000.0, 12_000_000.0))
                .reprojectable(Scan::north_down())
        );
        // Not a sphere at all.
        for radius in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(
                !GridGeometry::Lambert(lambert(radius, 3_000.0, 3_000.0))
                    .reprojectable(Scan::north_down()),
                "radius {radius} is not a sphere"
            );
        }
    }

    /// The band between the declared radius and the family's own plane, which is
    /// why both are measured. A polar stereographic plane is `2·R·k₀` — 11 886
    /// km at a ±60° latitude of true scale on a 6 370 km Earth — so a cell
    /// between the two passes `is_well_defined` and would have been offered by a
    /// predicate that asked only the projector, then refused by the render.
    #[test]
    fn the_declared_radius_is_measured_as_well_as_the_familys_own_plane() {
        let between = polar_stereo(6_370_000.0, 8_000_000.0, 8_000_000.0);
        assert!(
            PolarStereoProjector::new(between).is_well_defined(),
            "the projector's own plane carries this cell"
        );
        assert!(
            !GridGeometry::PolarStereo(between).reprojectable(Scan::north_down()),
            "but the declared Earth does not, and the render measures that one"
        );
        // The same grid at a real 5 km cell reprojects.
        assert!(
            GridGeometry::PolarStereo(polar_stereo(6_370_000.0, 5_000.0, 5_000.0))
                .reprojectable(Scan::north_down())
        );
    }

    /// A space view needs no radius floor — its axes are scan angles and its
    /// maths is all ratios — but it does need a step, and a body to look at.
    #[test]
    fn a_space_view_needs_a_scan_step_and_a_visible_body() {
        let goes = GeostationaryParams {
            ni: 100,
            nj: 100,
            h_metres: 42_164_160.0,
            r_eq: 6_378_137.0,
            r_pol: 6_356_752.314_14,
            sub_lon_deg: -75.0,
            sweep_x: true,
            x0: -0.101332,
            dx_rad: 5.6e-5,
            y0: 0.128212,
            dy_rad: -5.6e-5,
        };
        assert!(GridGeometry::Geostationary(goes).reprojectable(Scan::north_down()));
        // An orthographic view states no camera altitude, so it has no step.
        assert!(
            !GridGeometry::Geostationary(GeostationaryParams {
                dx_rad: 0.0,
                ..goes
            })
            .reprojectable(Scan::north_down())
        );
        // A shapeless ellipsoid: `(r_pol/r_eq)²` is a NaN and the ray meets
        // nothing (#610).
        assert!(
            !GridGeometry::Geostationary(GeostationaryParams { r_eq: 0.0, ..goes })
                .reprojectable(Scan::north_down())
        );
    }

    /// Periodicity is a property of the column axis, so only the geographic
    /// families can have it, and a rotated grid is judged in the frame its
    /// corners are stated in.
    #[test]
    fn only_a_geographic_grid_closes_on_itself() {
        // 8 columns 45° apart, stopping one step short of the seam.
        assert!(latlon(8, 0.0, 315.0).is_periodic_x());
        assert!(!latlon(8, 0.0, 40.0).is_periodic_x());
        assert!(
            !GridGeometry::Lambert(lambert(6_370_000.0, 3_000.0, 3_000.0)).is_periodic_x(),
            "no finite number of projection-plane metres wraps the Earth"
        );
        assert!(
            !GridGeometry::Unsupported {
                label: "healpix".to_string(),
                declared: None,
            }
            .is_periodic_x()
        );
    }

    /// The seam wrap is periodicity *and* a uniformly eastward longitude, which
    /// is what excludes the rotated family: its rows are small circles.
    #[test]
    fn the_contour_seam_wraps_only_where_longitude_advances_uniformly() {
        assert!(latlon(8, 0.0, 315.0).contour_seam_wraps());
        assert!(!latlon(8, 0.0, 40.0).contour_seam_wraps());
        let rotated_global = GridGeometry::RotatedLatLon(RotatedLatLonParams {
            ni: 16,
            nj: 8,
            lat_first: 40.0,
            lon_first: 0.0,
            lat_last: -40.0,
            lon_last: 337.5,
            south_pole_lat: -30.0,
            south_pole_lon: 10.0,
            angle_of_rotation: 0.0,
        });
        assert!(
            rotated_global.is_periodic_x(),
            "it really is periodic in its own frame"
        );
        assert!(
            !rotated_global.contour_seam_wraps(),
            "but its geographic longitude is neither uniform nor monotonic"
        );
    }

    /// Every family whose geographic longitude is `lon_first + i·step` wraps the
    /// seam exactly when it is periodic, so the contour tracer and the probe
    /// cannot disagree about one grid. Guards the rotated exclusion above from
    /// being widened into a blanket disable. Moved from `fieldglass-napi`, which
    /// asked it of the grids it rebuilt out of its own DTO until #574.
    #[test]
    fn the_uniform_longitude_families_wrap_the_seam_exactly_when_periodic() {
        for (lon_last, want) in [(315.0, true), (40.0, false)] {
            let mercator = GridGeometry::Mercator(MercatorParams {
                ni: 8,
                nj: 4,
                lat_first: 40.0,
                lon_first: 0.0,
                lat_last: 10.0,
                lon_last,
            });
            let gaussian = GridGeometry::Gaussian(GaussianParams {
                ni: 8,
                nj: 4,
                lat_first: 40.0,
                lon_first: 0.0,
                lat_last: 10.0,
                lon_last,
                n_parallels: 2,
            });
            for g in [latlon(8, 0.0, lon_last), mercator, gaussian] {
                assert_eq!(g.contour_seam_wraps(), want, "{} to {lon_last}", g.kind());
                assert_eq!(
                    g.contour_seam_wraps(),
                    g.is_periodic_x(),
                    "{} to {lon_last}: the tracer and the probe must agree",
                    g.kind()
                );
            }
        }
    }

    /// Where the data is and what window to frame it with are two answers, and
    /// they differ by exactly one thing: the seam gap a periodic grid owns.
    #[test]
    fn the_render_window_is_the_extent_plus_the_seam_gap() {
        let global = latlon(8, 0.0, 315.0);
        let extent = global
            .lonlat_bbox()
            .expect("a lat/lon grid states an extent");
        let window = global.render_window().expect("and a window");
        assert_eq!(extent.lon_max, 315.0, "the data stops at the last column");
        assert_eq!(window.lon_max, 360.0, "the window runs the turn");
        assert_eq!(
            (window.lat_min, window.lat_max, window.lon_min),
            (extent.lat_min, extent.lat_max, extent.lon_min),
            "widening moves the east edge and nothing else"
        );
        // A regional grid's two answers are the same box.
        let regional = latlon(8, 0.0, 40.0);
        assert_eq!(regional.render_window(), regional.lonlat_bbox());
        // A family with no extent has no window either, rather than a plausible
        // box on null island.
        assert_eq!(
            GridGeometry::Unsupported {
                label: "healpix".to_string(),
                declared: None,
            }
            .render_window(),
            None
        );
    }

    /// A rotated grid periodic in its own frame is **not** widened, and this is
    /// the measurement that says why rather than an argument that it is safe.
    ///
    /// The two frames come apart hardest on a rotated polar cap: rotated
    /// latitudes 80–90° over a full rotated turn is periodic in `i` and covers
    /// 23° of geographic longitude. Widening it on the strength of that
    /// periodicity frames the whole globe for a blob — a regression 15 times
    /// worse than the seam gap it would be closing. The band case, where the
    /// widening *is* nearly right, is here beside it so the two are not
    /// confused: a periodic rotated grid's window is its walked extent either
    /// way.
    #[test]
    fn a_periodic_rotated_grid_keeps_its_walked_extent() {
        let band = RotatedLatLonParams {
            ni: 16,
            nj: 8,
            lat_first: 40.0,
            lon_first: 0.0,
            lat_last: -40.0,
            lon_last: 337.5,
            south_pole_lat: -30.0,
            south_pole_lon: 10.0,
            angle_of_rotation: 0.0,
        };
        let cap = RotatedLatLonParams {
            lat_first: 90.0,
            lat_last: 80.0,
            ..band
        };
        for (label, params) in [("band", band), ("cap", cap)] {
            let grid = GridGeometry::RotatedLatLon(params);
            assert!(
                grid.is_periodic_x(),
                "{label}: the columns really do close on themselves"
            );
            assert!(
                !grid.columns_advance_eastward(),
                "{label}: but not in geographic longitude"
            );
            assert_eq!(
                grid.render_window(),
                grid.lonlat_bbox(),
                "{label}: so the window is the walked extent"
            );
        }
        // The number the rule is worth: widening the cap would frame 360° in
        // place of the 23° the data actually covers.
        let capped = GridGeometry::RotatedLatLon(cap)
            .lonlat_bbox()
            .expect("the walk places it");
        assert!(
            (capped.lon_max - capped.lon_min) < 30.0,
            "a rotated polar cap is a narrow blob, got {}°",
            capped.lon_max - capped.lon_min
        );
    }

    /// A space view answers `reprojectable` with the same two conditions
    /// `lonlat_bbox` and `inverse` gate on, so the three cannot disagree.
    ///
    /// The invariant, rather than a list of cases: a grid this offers must be a
    /// grid that can be framed. `dx_rad != 0.0` was the first spelling of the
    /// raster half and is `true` for a `NaN`, which is the silent NaN index
    /// #603 was filed for; a one-column raster is the other way it comes apart.
    #[test]
    fn a_space_view_offers_exactly_what_it_can_frame() {
        let goes = GeostationaryParams {
            ni: 100,
            nj: 100,
            h_metres: 42_164_160.0,
            r_eq: 6_378_137.0,
            r_pol: 6_356_752.314_14,
            sub_lon_deg: -75.0,
            sweep_x: true,
            x0: -0.101332,
            dx_rad: 5.6e-5,
            y0: 0.128212,
            dy_rad: -5.6e-5,
        };
        let perturbations = [
            ("healthy", goes),
            (
                "nan dx",
                GeostationaryParams {
                    dx_rad: f64::NAN,
                    ..goes
                },
            ),
            (
                "nan dy",
                GeostationaryParams {
                    dy_rad: f64::NAN,
                    ..goes
                },
            ),
            (
                "zero dx",
                GeostationaryParams {
                    dx_rad: 0.0,
                    ..goes
                },
            ),
            (
                "nan x0",
                GeostationaryParams {
                    x0: f64::NAN,
                    ..goes
                },
            ),
            ("one column", GeostationaryParams { ni: 1, ..goes }),
            ("one row", GeostationaryParams { nj: 1, ..goes }),
            ("shapeless", GeostationaryParams { r_eq: 0.0, ..goes }),
            (
                "prolate",
                GeostationaryParams {
                    r_pol: 7.0e6,
                    ..goes
                },
            ),
            (
                "no line of sight",
                GeostationaryParams {
                    h_metres: 1.0e5,
                    ..goes
                },
            ),
        ];
        for (label, params) in perturbations {
            let grid = GridGeometry::Geostationary(params);
            assert_eq!(
                grid.reprojectable(Scan::north_down()),
                grid.lonlat_bbox().is_some(),
                "{label}: an offer that cannot be framed is a promise the warp \
                 then refuses"
            );
        }
        assert!(GridGeometry::Geostationary(goes).reprojectable(Scan::north_down()));
    }

    /// The metre-plane families answer the same way, through the same
    /// `planar_grid_is_placeable` the other three answers gate on.
    ///
    /// The far-pole §3.20 corner is the case: the plane is sound and the origin
    /// is finite, so `is_well_defined` alone says yes, but the origin lands so
    /// far out that adding a grid step is a no-op in `f64` and `inverse`
    /// declines every pixel.
    #[test]
    fn a_metre_plane_offers_exactly_what_it_can_frame() {
        let base = polar_stereo(6_370_000.0, 60_000.0, 60_000.0);
        for (label, params) in [
            ("healthy", base),
            (
                "corner at the far pole",
                PolarStereoParams {
                    lat_first: -90.0,
                    ..base
                },
            ),
            (
                "cell wider than the declared Earth",
                polar_stereo(6_370_000.0, 12_000_000.0, 12_000_000.0),
            ),
            ("no step", polar_stereo(6_370_000.0, 0.0, 60_000.0)),
        ] {
            let grid = GridGeometry::PolarStereo(params);
            assert_eq!(
                grid.reprojectable(Scan::north_down()),
                grid.lonlat_bbox().is_some(),
                "{label}: an offer that cannot be framed is a promise the warp \
                 then refuses"
            );
        }
        for (label, params) in [
            ("healthy", lambert(6_370_000.0, 3_000.0, 3_000.0)),
            (
                "cone open away from the first corner",
                LambertParams {
                    lat_first: -89.999_999,
                    latin1: 60.0,
                    latin2: 60.0,
                    ..lambert(6_370_000.0, 3_000.0, 3_000.0)
                },
            ),
        ] {
            let grid = GridGeometry::Lambert(params);
            assert_eq!(
                grid.reprojectable(Scan::north_down()),
                grid.lonlat_bbox().is_some(),
                "{label}: an offer that cannot be framed is a promise the warp \
                 then refuses"
            );
        }
    }
}

#[cfg(test)]
mod subsample_tests {
    use super::*;

    /// Every family this method answers for, plus the three it declines, as
    /// `(label, geometry)`. Built once so a family added to [`GridGeometry`]
    /// shows up here as a missing arm rather than as an untested one.
    pub(super) fn families() -> Vec<(&'static str, GridGeometry)> {
        vec![
            (
                "latlon",
                GridGeometry::LatLon(LatLonParams {
                    ni: 36,
                    nj: 22,
                    lat_first: 90.0,
                    lon_first: 0.0,
                    lat_last: -90.0,
                    lon_last: 350.0,
                }),
            ),
            (
                "latlon crossing the antimeridian",
                GridGeometry::LatLon(LatLonParams {
                    ni: 1440,
                    nj: 721,
                    lat_first: 90.0,
                    lon_first: 180.0,
                    lat_last: -90.0,
                    lon_last: 179.75,
                }),
            ),
            (
                "mercator",
                GridGeometry::Mercator(MercatorParams {
                    ni: 60,
                    nj: 44,
                    lat_first: -60.0,
                    lon_first: 100.0,
                    lat_last: 60.0,
                    lon_last: 160.0,
                }),
            ),
            (
                "rotated_latlon",
                GridGeometry::RotatedLatLon(RotatedLatLonParams {
                    ni: 16,
                    nj: 30,
                    lat_first: 60.0,
                    lon_first: 0.0,
                    lat_last: 0.0,
                    lon_last: 30.0,
                    south_pole_lat: -30.0,
                    south_pole_lon: 10.0,
                    angle_of_rotation: 0.0,
                }),
            ),
            (
                "lambert",
                GridGeometry::Lambert(LambertParams {
                    earth_radius_m: 6_371_229.0,
                    ni: 451,
                    nj: 337,
                    lat_first: 16.281,
                    lon_first: -126.138,
                    lad: 25.0,
                    lov: -95.0,
                    dx_metres: 13_545.087,
                    dy_metres: -13_545.087,
                    latin1: 25.0,
                    latin2: 25.0,
                }),
            ),
            (
                "polar_stereo",
                GridGeometry::PolarStereo(PolarStereoParams {
                    earth_radius_m: 6_371_229.0,
                    ni: 100,
                    nj: 80,
                    lat_first: 55.0,
                    lon_first: -120.0,
                    lov: -100.0,
                    lad: 60.0,
                    dx_metres: 15_000.0,
                    dy_metres: -15_000.0,
                    south_pole: false,
                }),
            ),
            (
                "transverse_mercator",
                GridGeometry::TransverseMercator(TransverseMercatorParams {
                    semi_major_m: 6_377_563.396,
                    semi_minor_m: 6_356_256.909,
                    ni: 70,
                    nj: 90,
                    lat_ref: 49.0,
                    lon_ref: -2.0,
                    scale_factor: 0.999_601_272,
                    false_easting_m: 400_000.0,
                    false_northing_m: -100_000.0,
                    x1_metres: 0.0,
                    y1_metres: 0.0,
                    dx_metres: 10_000.0,
                    dy_metres: 10_000.0,
                }),
            ),
            (
                "lambert_azimuthal",
                GridGeometry::LambertAzimuthal(LambertAzimuthalParams {
                    semi_major_m: 6_378_137.0,
                    semi_minor_m: 6_356_752.314_14,
                    ni: 64,
                    nj: 48,
                    lat_first: 30.0,
                    lon_first: -20.0,
                    standard_parallel: 52.0,
                    central_longitude: 10.0,
                    dx_metres: 25_000.0,
                    dy_metres: -25_000.0,
                }),
            ),
            (
                // Wide enough that the corners look past the limb and the
                // center does not, so the property below compares both the
                // "placed" and the "space" answer.
                "space_view",
                GridGeometry::Geostationary(GeostationaryParams {
                    ni: 100,
                    nj: 100,
                    h_metres: 42_164_160.0,
                    r_eq: 6_378_137.0,
                    r_pol: 6_356_752.314_14,
                    sub_lon_deg: -75.0,
                    sweep_x: true,
                    x0: -0.158_4,
                    dx_rad: 0.003_2,
                    y0: 0.158_4,
                    dy_rad: -0.003_2,
                }),
            ),
        ]
    }

    /// The whole contract: point `(i, j)` of the coarse grid is point
    /// `(i·2^r, j·2^r)` of the original. Asserted against
    /// [`GridGeometry::forward`] itself, so a wrong corner or a wrong spacing
    /// shows up as a displaced point rather than as a number a test restated.
    ///
    /// The tolerance is a hundredth of a micro-degree: these are the *same*
    /// arithmetic reassociated, not an approximation, and a real mistake — a
    /// forgotten `2^r`, a corner taken from the wrong index — is a whole grid
    /// cell out.
    #[test]
    fn subsampled_places_the_points_it_keeps() {
        for (label, grid) in families() {
            let (ni, nj) = grid.dims().expect("every family here has dimensions");
            for reduction in 1u8..=3 {
                let step = 1u32 << reduction;
                let coarse = grid
                    .subsampled(reduction)
                    .unwrap_or_else(|| panic!("{label}: reduction {reduction} is derivable"));
                assert_eq!(
                    coarse.dims(),
                    Some((ni.div_ceil(step), nj.div_ceil(step))),
                    "{label} at reduction {reduction}: kept-point count"
                );
                assert_eq!(coarse.kind(), grid.kind(), "{label}: family is unchanged");
                let (ci, cj) = coarse.dims().expect("just asserted");
                let mut placed = 0usize;
                for j in 0..cj {
                    for i in 0..ci {
                        // A geostationary corner looks past the limb, so
                        // "places nowhere" is a real answer both grids must
                        // give together — comparing the `Option`s catches a
                        // coarse grid that invents a point as well as one that
                        // moves it.
                        match (grid.forward(i * step, j * step), coarse.forward(i, j)) {
                            (None, None) => {}
                            (Some(want), Some(got)) => {
                                placed += 1;
                                assert!(
                                    near(got.0, want.0, 1e-8) && near(got.1, want.1, 1e-8),
                                    "{label} at reduction {reduction}: coarse ({i}, {j}) placed \
                                     at {got:?}, source ({}, {}) at {want:?}",
                                    i * step,
                                    j * step
                                );
                            }
                            (want, got) => panic!(
                                "{label} at reduction {reduction}: source ({}, {}) placed at \
                                 {want:?} but coarse ({i}, {j}) at {got:?}",
                                i * step,
                                j * step
                            ),
                        }
                    }
                }
                assert!(
                    placed > 0,
                    "{label} at reduction {reduction}: nothing placed, so nothing was compared"
                );
            }
        }
    }

    /// The dimensions in [`families`] are chosen so the far corner is really
    /// *recomputed* rather than copied, at every reduction the property test
    /// uses.
    ///
    /// This is a test of the test. The three corner-stated families restate
    /// their far corner as the source grid's point at index
    /// `(ceil(n / 2^r) - 1) · 2^r`, and that index equals `n - 1` — where
    /// [`axis_position`] returns the declared corner verbatim — exactly when
    /// `n ≡ 1 (mod 2^r)`. A table of such dimensions makes the recompute
    /// indistinguishable from doing nothing: the original Mercator entry was
    /// `nj = 41`, which is `1 (mod 2)`, `1 (mod 4)` and `1 (mod 8)`, and a
    /// mutation replacing the Mercator ordinate with a linear interpolation in
    /// latitude passed every test.
    #[test]
    fn the_family_table_exercises_a_recomputed_far_corner() {
        for (label, grid) in families() {
            if !matches!(
                grid,
                GridGeometry::LatLon(_)
                    | GridGeometry::Mercator(_)
                    | GridGeometry::RotatedLatLon(_)
            ) {
                continue;
            }
            let (ni, nj) = grid.dims().expect("has dimensions");
            // The one exemption, and it is deliberate: the antimeridian entry
            // is ECMWF's real 0.25° grid, and 721 rows is `1 (mod 8)`. It is in
            // the table for the *longitude* wrap, where its 1440 columns do
            // recompute; the latitude recompute is covered by the other lat/lon
            // entry. Rounding 721 to make this pass would make the row a grid
            // no producer ships.
            let axes: &[(&str, u32)] = if label == "latlon crossing the antimeridian" {
                &[("ni", ni)]
            } else {
                &[("ni", ni), ("nj", nj)]
            };
            for reduction in 1u8..=3 {
                let step = 1u32 << reduction;
                for &(axis, n) in axes {
                    let last = (n.div_ceil(step) - 1) * step;
                    assert_ne!(
                        last,
                        n - 1,
                        "{label}: {axis} = {n} at reduction {reduction} keeps the declared \
                         corner, so the recompute is untested there"
                    );
                }
            }
        }
    }

    /// Reduction zero is the identity, which is what lets one code path serve
    /// both the coarse and the full-resolution decode.
    #[test]
    fn no_reduction_is_the_same_grid() {
        for (label, grid) in families() {
            assert_eq!(
                grid.subsampled(0).as_ref(),
                Some(&grid),
                "{label}: reduction 0 is the identity"
            );
        }
        // Including for the families that decline every other reduction.
        let unmodeled = GridGeometry::Unsupported {
            label: "unsupported(3.99)".to_string(),
            declared: None,
        };
        assert_eq!(unmodeled.subsampled(0).as_ref(), Some(&unmodeled));
    }

    /// The three refusals, each for its own reason — see the method's docs.
    #[test]
    fn the_families_with_no_derivable_coarse_grid_decline() {
        let gaussian = GridGeometry::Gaussian(GaussianParams {
            ni: 320,
            nj: 160,
            lat_first: 89.142,
            lon_first: 0.0,
            lat_last: -89.142,
            lon_last: 358.875,
            n_parallels: 80,
        });
        assert_eq!(
            gaussian.subsampled(1),
            None,
            "every other Gauss-Legendre node is not a Gaussian grid"
        );
        assert_eq!(
            GridGeometry::Unsupported {
                label: "spherical_harmonic".to_string(),
                declared: None,
            }
            .subsampled(1),
            None
        );
        let lookup = GridGeometry::Lookup(
            crate::spatial_index::SpatialIndex::new(
                2,
                2,
                &[0.0, 0.0, 1.0, 1.0],
                &[0.0, 1.0, 0.0, 1.0],
            )
            .expect("four centers index"),
        );
        assert_eq!(
            lookup.subsampled(1),
            None,
            "a list of cell centers would be rebuilt, not derived"
        );
    }

    /// A shift that would leave nothing standing is declined rather than
    /// wrapped: `1u32 << 32` is undefined, and a `u8` reduction can ask for it.
    #[test]
    fn a_reduction_past_the_shift_width_declines() {
        // A planar family, because the corner-stated ones decline a reduction
        // this deep for the separate degenerate-axis reason below.
        let grid = families()
            .into_iter()
            .find(|(label, _)| *label == "lambert")
            .expect("lambert is in the table")
            .1;
        assert_eq!(
            grid.subsampled(31).and_then(|g| g.dims()),
            Some((1, 1)),
            "31 is still a shift a u32 has"
        );
        assert_eq!(grid.subsampled(32), None, "32 is not a shift a u32 has");
        assert_eq!(grid.subsampled(u8::MAX), None);
    }

    /// A one-point axis has no spacing to lengthen, in the source or in the
    /// derived grid, and the corner-stated families say so rather than
    /// dividing by zero.
    #[test]
    fn a_degenerate_axis_declines() {
        let single_column = GridGeometry::LatLon(LatLonParams {
            ni: 1,
            nj: 19,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 0.0,
        });
        assert_eq!(single_column.subsampled(1), None);
        // Wide enough to have a spacing, but reduced hard enough that the
        // coarse grid would not.
        let three_wide = GridGeometry::LatLon(LatLonParams {
            ni: 3,
            nj: 3,
            lat_first: 10.0,
            lon_first: 0.0,
            lat_last: -10.0,
            lon_last: 10.0,
        });
        assert_eq!(
            three_wide.subsampled(1).and_then(|g| g.dims()),
            Some((2, 2))
        );
        assert_eq!(
            three_wide.subsampled(2),
            None,
            "would keep one point per axis"
        );
    }

    /// A grid spanning exactly a full turn must not have its eastern corner
    /// wrapped: `lon_first + 360` is a 360° span and `lon_first` is a zero one.
    /// The kept span is a full turn exactly when the last kept column is the
    /// last source column, which `ni = 5` at reduction 1 arranges.
    #[test]
    fn a_full_turn_survives_the_corner_wrap() {
        let global = GridGeometry::LatLon(LatLonParams {
            ni: 5,
            nj: 3,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 360.0,
        });
        let coarse = global.subsampled(1).expect("derivable");
        let GridGeometry::LatLon(p) = &coarse else {
            panic!("family is unchanged")
        };
        assert_eq!((p.ni, p.nj), (3, 2));
        assert!(
            near(eastward_lon_span(p.lon_first, p.lon_last), 360.0, 1e-9),
            "kept span is still a full turn, not zero: lon_last = {}",
            p.lon_last
        );
    }

    /// An antimeridian-crossing grid stated in `[0, 360)` keeps its eastern
    /// corner in that range rather than reporting a longitude past 360°.
    ///
    /// Only that range: a grid whose corners are *signed* can report a derived
    /// corner above 180, which is the convention `reduced_raster_lon_last`
    /// already states a widened grid's corner in — see [`GridGeometry::subsampled`].
    /// What holds either way, and is what a consumer reads, is the span.
    #[test]
    fn a_wrapped_corner_stated_in_a_full_turn_stays_in_it() {
        let grid = GridGeometry::LatLon(LatLonParams {
            ni: 1440,
            nj: 721,
            lat_first: 90.0,
            lon_first: 180.0,
            lat_last: -90.0,
            lon_last: 179.75,
        });
        let coarse = grid.subsampled(1).expect("derivable");
        let GridGeometry::LatLon(p) = &coarse else {
            panic!("family is unchanged")
        };
        assert!(
            (-180.0..360.0).contains(&p.lon_last),
            "lon_last {} is outside the conventional range",
            p.lon_last
        );
        assert!(near(
            eastward_lon_span(p.lon_first, p.lon_last),
            359.5,
            1e-9
        ));
    }

    /// A Mercator grid whose corner sits at a pole has no ordinate to step, so
    /// it has no coarse rows either. Inherited from `mercator_point` rather
    /// than restated, which is why it is asserted: an arm that computed the
    /// corner itself would answer where the family cannot.
    #[test]
    fn a_mercator_grid_that_reaches_a_pole_declines() {
        let at_the_pole = GridGeometry::Mercator(MercatorParams {
            ni: 60,
            nj: 44,
            lat_first: -90.0,
            lon_first: 100.0,
            lat_last: 60.0,
            lon_last: 160.0,
        });
        assert_eq!(
            at_the_pole.forward(0, 0),
            None,
            "the family declines it too"
        );
        assert_eq!(at_the_pole.subsampled(1), None);
    }

    /// The signed spacing a planar grid carries is what makes a south-up or
    /// east-west scan coarsen in the direction it scans, so the sign has to
    /// survive the multiply.
    #[test]
    fn a_planar_grid_keeps_the_sign_of_its_spacing() {
        let GridGeometry::Lambert(source) = families()
            .into_iter()
            .find(|(label, _)| *label == "lambert")
            .expect("lambert is in the table")
            .1
        else {
            panic!("lambert arm")
        };
        let GridGeometry::Lambert(coarse) = GridGeometry::Lambert(source)
            .subsampled(2)
            .expect("derivable")
        else {
            panic!("family is unchanged")
        };
        assert!(near(coarse.dx_metres, source.dx_metres * 4.0, 1e-6));
        assert!(near(coarse.dy_metres, source.dy_metres * 4.0, 1e-6));
        assert!(coarse.dy_metres < 0.0, "a north-down grid stays north-down");
    }
}

#[cfg(test)]
mod declined_family_tests {
    use super::*;

    /// One of each variant: the subsampling families, which hold every
    /// projected one, and the two that subsampling declines, a Gaussian and a
    /// lookup grid.
    fn one_of_each() -> Vec<GridGeometry> {
        let mut all: Vec<GridGeometry> = super::subsample_tests::families()
            .into_iter()
            .map(|(_, g)| g)
            .collect();
        all.push(GridGeometry::Gaussian(GaussianParams {
            ni: 320,
            nj: 160,
            lat_first: 89.142,
            lon_first: 0.0,
            lat_last: -89.142,
            lon_last: 358.875,
            n_parallels: 80,
        }));
        all.push(GridGeometry::Lookup(
            crate::spatial_index::SpatialIndex::new(
                2,
                2,
                &[0.0, 0.0, 1.0, 1.0],
                &[0.0, 1.0, 0.0, 1.0],
            )
            .expect("four centers index"),
        ));
        all.push(GridGeometry::Unstructured(UnstructuredGrid::new(
            [7; 16], 47, 1, 542_040,
        )));
        all
    }

    /// A modeled family declined under its own name is recognized by both of
    /// the names a host could have read off it, `kind` and `label`.
    ///
    /// The match is exhaustive on purpose (`non_exhaustive` does not apply
    /// inside this crate): a variant added to the enum stops this compiling
    /// until it is counted here, and the count then fails until a value of it
    /// is in `one_of_each` and its name is in [`MODELED_FAMILIES`].
    #[test]
    fn every_modeled_family_is_named() {
        let mut seen = std::collections::BTreeSet::new();
        for g in one_of_each() {
            seen.insert(match &g {
                GridGeometry::LatLon(_) => 0,
                GridGeometry::Gaussian(_) => 1,
                GridGeometry::Mercator(_) => 2,
                GridGeometry::RotatedLatLon(_) => 3,
                GridGeometry::Lambert(_) => 4,
                GridGeometry::PolarStereo(_) => 5,
                GridGeometry::TransverseMercator(_) => 6,
                GridGeometry::LambertAzimuthal(_) => 7,
                GridGeometry::Geostationary(_) => 8,
                GridGeometry::Lookup(_) => 9,
                GridGeometry::Unstructured(_) => 10,
                GridGeometry::Unsupported { .. } => continue,
            });
            assert_eq!(
                g.declined_family(),
                None,
                "{}: built, not declined",
                g.kind()
            );
            for name in [g.kind(), g.label()] {
                let declined = GridGeometry::Unsupported {
                    label: name.to_string(),
                    declared: None,
                };
                assert_eq!(declined.declined_family(), Some(name), "{name}");
            }
        }
        assert_eq!(seen.len(), 11, "one value of every modeled variant");
        // The decoders' names for the reduced grids, which arrive widened.
        for name in ["reduced_latlon", "reduced_gaussian"] {
            let declined = GridGeometry::Unsupported {
                label: name.to_string(),
                declared: None,
            };
            assert_eq!(declined.declined_family(), Some(name));
        }
    }

    /// Everything else an `Unsupported` carries is not a declined family: a
    /// template the reader does not model, the families with no raster, the
    /// raster nothing placed, the variant's own tag and an empty label.
    #[test]
    fn an_unmodeled_label_is_not_a_declined_family() {
        for label in [
            "unsupported(3.4)",
            "unsupported(90)",
            "spherical_harmonic",
            "healpix",
            "bifourier",
            crate::cf::placement::SOURCE_ONLY,
            "unsupported",
            "",
            "Rotated_LatLon",
        ] {
            let g = GridGeometry::Unsupported {
                label: label.to_string(),
                declared: None,
            };
            assert_eq!(g.declined_family(), None, "{label:?}");
        }
    }

    /// A declined grid's fingerprint is part of its identity and of its wire
    /// form, as 16 hex digits a JavaScript number cannot round (#962). A grid
    /// with none keeps the wire form it always had.
    #[cfg(feature = "serde")]
    #[test]
    fn a_declined_grid_is_told_apart_by_what_it_declares() {
        let declined = |bytes: &[u8]| GridGeometry::Unsupported {
            label: "lambert".to_string(),
            declared: Some(GridFingerprint::of(bytes)),
        };
        assert_eq!(declined(b"one grid"), declined(b"one grid"));
        assert_ne!(declined(b"one grid"), declined(b"another grid"));
        assert_ne!(
            declined(b""),
            GridGeometry::Unsupported {
                label: "lambert".to_string(),
                declared: None,
            }
        );
        assert_eq!(declined(b"").declined_family(), Some("lambert"));

        // FNV-1a's published test vector for "a".
        let a = declined(b"a");
        let json = serde_json::to_value(&a).expect("serializes");
        assert_eq!(
            json,
            serde_json::json!({
                "kind": "unsupported",
                "label": "lambert",
                "declared": "af63dc4c8601ec8c",
            })
        );
        let back: GridGeometry = serde_json::from_value(json).expect("reads back");
        assert_eq!(back, a);

        let unplaced = GridGeometry::Unsupported {
            label: "source".to_string(),
            declared: None,
        };
        let json = serde_json::to_value(&unplaced).expect("serializes");
        assert_eq!(
            json,
            serde_json::json!({ "kind": "unsupported", "label": "source" })
        );
        assert_eq!(
            serde_json::from_value::<GridGeometry>(json).expect("reads back"),
            unplaced
        );

        for bad in [
            "af63dc4c8601ec8",
            "+f63dc4c8601ec8c",
            "xf63dc4c8601ec8c",
            "",
        ] {
            assert!(
                serde_json::from_value::<GridGeometry>(serde_json::json!({
                    "kind": "unsupported",
                    "label": "lambert",
                    "declared": bad,
                }))
                .is_err(),
                "{bad:?}"
            );
        }
    }
}

#[cfg(test)]
mod reduced_inverse_tests {
    use super::*;

    const PARAMS: LatLonParams = LatLonParams {
        ni: 8,
        nj: 5,
        lat_first: 80.0,
        lon_first: 0.0,
        lat_last: -80.0,
        lon_last: 315.0,
    };

    /// Five rows 40° apart, 8 columns 45° apart: a reduced lat/lon grid
    /// widened to its widest row, whose rows hold `PL` points.
    const PL: [u32; 5] = [2, 4, 8, 4, 0];

    fn grid() -> GridGeometry {
        GridGeometry::LatLon(PARAMS)
    }

    fn cell(idx: GridIndex) -> (i64, i64) {
        ((idx.i.round() as i64).rem_euclid(8), idx.j.round() as i64)
    }

    /// The point a widened column shows, as `expand_reduced_to_regular` lays
    /// them out.
    fn shown(k: i64, len: i64) -> i64 {
        (k * len + 4) / 8 % len
    }

    #[test]
    fn rows_that_do_not_describe_the_raster_leave_the_regular_answer() {
        let g = grid();
        let not_periodic = GridGeometry::LatLon(LatLonParams {
            lon_last: 100.0,
            ..PARAMS
        });
        let narrower: [u32; 5] = [2, 4, 6, 4, 0];
        let cases: [(&GridGeometry, Option<&[u32]>); 4] = [
            (&g, None),
            (&g, Some(&PL[..4])),
            (&g, Some(&narrower)),
            (&not_periodic, Some(&PL)),
        ];
        for (geometry, pl) in cases {
            let refined = geometry.reduced_inverse_at(pl);
            let plain = geometry.inverse_at();
            for (lat, lon) in [(80.0, 85.0), (79.0, 350.0), (-79.0, 10.0), (1.0, 30.0)] {
                assert_eq!(
                    refined(lat, lon),
                    plain(lat, lon),
                    "{pl:?} at ({lat}, {lon})"
                );
            }
        }
        // The grid with its own rows does move that point, so the cases above
        // are declines rather than agreements.
        assert_ne!(
            g.reduced_inverse_at(Some(&PL))(80.0, 85.0),
            g.inverse_at()(80.0, 85.0)
        );
    }

    #[test]
    fn a_point_reads_the_cell_of_its_nearest_point_not_its_nearest_column() {
        let g = grid();
        let refined = g.reduced_inverse_at(Some(&PL));
        let regular = g.inverse_at();
        // Row 0 holds points at 0° and 180°. 85°E rounds to column 2 (90°E),
        // which shows the point at 180°E; the point at 0°E is nearer.
        let plain = regular(80.0, 85.0).unwrap();
        let (i, j) = cell(plain);
        assert_eq!((shown(i, 2), j), (1, 0), "the regular map's cell");
        let idx = refined(80.0, 85.0).unwrap();
        let (i, j) = cell(idx);
        assert_eq!((shown(i, 2), j), (0, 0));
        assert_eq!(i, 1, "the column of point 0's run nearest 85°E");
        assert!(
            (idx.i - (1.0 + 0.5)).abs() < 1e-6,
            "just inside column 1's edge facing 85°E: {}",
            idx.i
        );
        // Across the seam: point 0's run is columns 6, 7, 0 and 1.
        for lon in [275.0, 300.0, 350.0, 359.0, -10.0] {
            let (i, j) = cell(refined(80.0, lon).unwrap());
            assert_eq!((shown(i, 2), j), (0, 0), "{lon}°E");
        }
        for lon in [95.0, 200.0, 265.0] {
            let (i, _) = cell(refined(80.0, lon).unwrap());
            assert_eq!(shown(i, 2), 1, "{lon}°E is point 1's");
        }
    }

    #[test]
    fn the_widest_row_reads_as_the_regular_grid() {
        let g = grid();
        let refined = g.reduced_inverse_at(Some(&PL));
        let regular = g.inverse_at();
        for k in 0..720 {
            let lon = f64::from(k) * 0.5;
            for lat in [-15.0, 0.0, 15.0] {
                assert_eq!(refined(lat, lon), regular(lat, lon), "({lat}, {lon})");
            }
        }
        // Halfway between rows 0 and 1 rounds to row 1, and row 1's point at
        // 90°E is the nearest: the index is already in its cell and is kept.
        assert_eq!(refined(60.0, 90.0), regular(60.0, 90.0));
        assert_eq!(regular(60.0, 90.0).map(|idx| idx.j), Some(0.5));
    }

    #[test]
    fn an_empty_row_stays_empty() {
        let g = grid();
        let refined = g.reduced_inverse_at(Some(&PL));
        let regular = g.inverse_at();
        // Row 4 holds no points; row 3, 40° north of it, does. A point nearest
        // row 4 by latitude stays there, where the cells are masked.
        for lon in [0.0, 100.0, 200.0] {
            let at = refined(-70.0, lon);
            assert_eq!(at, regular(-70.0, lon));
            assert_eq!(at.map(|idx| idx.j.round()), Some(4.0));
        }
        // Nearer row 3 by latitude, it reads row 3.
        assert_eq!(refined(-50.0, 0.0).map(|idx| idx.j.round()), Some(3.0));
    }
    /// `refine` is public, so it can be handed any finite index, not only the
    /// regular inverse's. One far off the raster, or a raster wider than
    /// `i64` arithmetic on `q·W` can hold, answers something rather than
    /// overflowing (#1796 review).
    #[test]
    fn refining_any_finite_index_does_not_overflow() {
        let g = GridGeometry::LatLon(LatLonParams {
            ni: 4,
            nj: 2,
            lat_first: 45.0,
            lon_first: 0.0,
            lat_last: -45.0,
            lon_last: 270.0,
        });
        let nearest = g
            .reduced_nearest(&[4, 2])
            .expect("the rows describe the raster");
        let shown = format!("{nearest:?}");
        assert!(
            shown.contains("rows: 2") && !shown.contains("half_lat"),
            "{shown}"
        );
        let far = [
            1e300,
            -1e300,
            f64::MAX,
            f64::MIN,
            9.3e18,
            -9.3e18,
            4.0e18,
            -4.0e18,
            1.5,
            -2.7,
        ];
        for i in far {
            for j in far {
                for (lat, lon) in [(-10.0, 0.0), (40.0, 100.0), (-50.0, 359.0)] {
                    let got = nearest.refine(lat, lon, GridIndex { i, j });
                    assert!(got.i.is_finite() && got.j.is_finite(), "{i}, {j}: {got:?}");
                }
            }
        }
        // A raster `u32::MAX` columns wide: `q·W` for a point near the end of
        // the row passes `i64::MAX`.
        let ni = u32::MAX;
        let wide = GridGeometry::LatLon(LatLonParams {
            ni,
            nj: 2,
            lat_first: 10.0,
            lon_first: 0.0,
            lat_last: -10.0,
            lon_last: 360.0 - 360.0 / f64::from(ni),
        });
        let nearest = wide.reduced_nearest(&[ni, ni]).expect("two full rows");
        for lon in [359.999_999, 180.0, 0.0] {
            let idx = wide.inverse(10.0, lon).expect("on the grid");
            assert_eq!(nearest.refine(10.0, lon, idx), idx, "{lon}: the widest row");
            let off = GridIndex { i: 3.0, j: 0.0 };
            assert!(nearest.refine(10.0, lon, off).i.is_finite(), "{lon}");
        }
    }
}

#[cfg(test)]
mod enclosing_lon_arc_tests {
    use super::enclosing_lon_arc;

    /// No longitude, or only values that aren't finite, is no arc; a value
    /// that isn't finite beside finite ones is skipped.
    #[test]
    fn no_longitude_is_no_arc() {
        assert_eq!(enclosing_lon_arc(&[]), None);
        assert_eq!(enclosing_lon_arc(&[f64::NAN]), None);
        assert_eq!(enclosing_lon_arc(&[f64::NAN, 20.0]), Some((20.0, 20.0)));
        assert_eq!(enclosing_lon_arc(&[f64::INFINITY]), None);
        assert_eq!(enclosing_lon_arc(&[f64::NEG_INFINITY]), None);
        assert_eq!(enclosing_lon_arc(&[f64::INFINITY, f64::NEG_INFINITY]), None);
        assert_eq!(
            enclosing_lon_arc(&[f64::INFINITY, 10.0, 20.0]),
            Some((10.0, 20.0))
        );
        assert_eq!(
            enclosing_lon_arc(&[10.0, f64::NEG_INFINITY]),
            Some((10.0, 10.0))
        );
    }

    /// A longitude is taken modulo 360, and the caller's slice is left as it
    /// was given.
    #[test]
    fn longitudes_wrap_and_the_slice_is_untouched() {
        let given = [-170.0, 190.0, 200.0, -160.0];
        let before = given;
        assert_eq!(
            enclosing_lon_arc(&given),
            enclosing_lon_arc(&[190.0, 190.0, 200.0, 200.0])
        );
        assert_eq!(given, before);
        // 720 is 0 again: the arc is 350 to 360, not one that runs backwards.
        assert_eq!(enclosing_lon_arc(&[0.0, 350.0, 720.0]), Some((-10.0, 0.0)));
    }

    /// Points either side of the antimeridian enclose the short arc across
    /// it, not the long one through Greenwich.
    #[test]
    fn the_arc_crosses_the_antimeridian_when_that_is_shorter() {
        // 170 to 190 east, a 20° arc, its midpoint recentered onto -180.
        let (min, max) = enclosing_lon_arc(&[170.0, 190.0, 175.0]).unwrap();
        assert!(
            (min + 190.0).abs() < 1e-12 && (max + 170.0).abs() < 1e-12,
            "{min} {max}"
        );
        let (min, max) = enclosing_lon_arc(&[350.0, 10.0]).unwrap();
        assert!(
            (min + 10.0).abs() < 1e-12 && (max - 10.0).abs() < 1e-12,
            "{min} {max}"
        );
    }

    /// One sample is an arc of no width; samples on one side keep their order.
    #[test]
    fn a_single_point_and_a_plain_arc() {
        assert_eq!(enclosing_lon_arc(&[42.0]), Some((42.0, 42.0)));
        assert_eq!(enclosing_lon_arc(&[30.0, 10.0, 20.0]), Some((10.0, 30.0)));
    }
}

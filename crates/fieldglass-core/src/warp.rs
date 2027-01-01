//! Functions that draw a field onto a map in a chosen projection.
//!
//! This is the inverse warp. For each pixel of the output picture, it works
//! out the latitude and longitude that pixel shows, asks the source grid
//! which cell lies there, and samples that cell. The source is a
//! [`SourceGrid`]: the field's values and the grid's own conversion from
//! latitude and longitude to a grid position, from [`crate::projection`]. The
//! output is described by a [`TargetRaster`], its bounds and pixel size, and
//! comes back as a [`WarpedRaster`] of values with a mask of which pixels
//! landed on the grid. [`Resampling`] chooses nearest-cell or bilinear
//! sampling.
//!
//! [`warp`] works for any [`TargetProjection`], the trait for how an output
//! pixel maps back to a latitude and longitude. The targets are:
//!
//! - a latitude and longitude box, equirectangular, which
//!   [`warp_to_equirectangular`] draws directly;
//! - [`WebMercator`], the projection of web maps;
//! - [`Orthographic`], a globe seen from space, centered on a chosen point;
//! - [`PolarStereographic`], centered on a pole, true to shape at high
//!   latitudes;
//! - [`Mollweide`], [`Robinson`] and [`EqualEarth`], whole-world maps
//!   centered on a chosen meridian.
//!
//! Each target has a prepared form, such as [`WebMercatorPrepared`], with
//! everything that doesn't change from pixel to pixel worked out once. A
//! [`PreparedTarget`] holds whichever one is in use.
//!
//! [`WarpPlan`] works out once where every output pixel reads the source, so
//! any number of fields on the same grid can be drawn through it without
//! repeating that work.
//!
//! The other direction, from a latitude and longitude to a pixel, is
//! [`ForwardMap`]. The [`overlay`](crate::overlay) module uses it to place
//! coastlines and other lines on the same picture, and [`SeamSplit`] says
//! where each target's longitude seam lies. [`PIXEL_CENTER_OFFSET`] puts a
//! point in the middle of its pixel.

use crate::projection::{GridIndex, GridResampling, Hemisphere, LonLatBox};
use std::f64::consts::PI;

const DEG2RAD: f64 = PI / 180.0;
const RAD2DEG: f64 = 180.0 / PI;

/// Shift a center-relative angle by whole turns of `2 * half_turn` until it lies
/// in `[-half_turn, half_turn]` — the span a map draws about its center
/// meridian, with `±half_turn` the seam on its left and right edge. Pass `PI`
/// for radians (the world targets) or `180.0` for degrees ([`lon_to_px`]).
///
/// A value landing *exactly* on the seam keeps its sign, so it stays on the edge
/// it names. That tie-break is the whole point. The seam is double-valued — both
/// edges are the same meridian — and the value's own sign is the only
/// information available to place it. It is also what the data means: Natural
/// Earth clips a ring at the antimeridian and signs each piece on the side it
/// lies (the piece running to −180° is signed −180°, the piece running to +180°
/// is signed +180°), so preserving the sign lands each piece on its own edge.
///
/// Rounding to the *nearest* whole turn does not: `f64::round` breaks a tie away
/// from zero, so a value exactly on the seam was shifted a full turn onto the
/// opposite edge, and a ring touching it was drawn as a streak clear across the
/// map (or lost to the overlay's seam split). Ties here break *toward* zero
/// instead, at every half-integer multiple — `±half_turn` and `±3·half_turn`
/// alike, since a center meridian of ±360° is as legal an input as 0°.
///
/// This relies on a seam value being *bit-exactly* `±half_turn` after the
/// caller's own arithmetic — `180.0 * DEG2RAD == PI` exactly in `f64`, which
/// `wrap_seam_tie_is_bit_exact` pins. A value one ULP off the seam is not on the
/// seam and correctly takes the shift.
///
/// A non-finite input passes through as non-finite, which callers already handle.
///
/// The range is the **closed** `[-half_turn, half_turn]`: both `±half_turn` are
/// attainable and keep their sign (a seam value is not folded to one side). The
/// overlay's seam-crossing test ([`crate::overlay::project_polylines`]) relies on
/// that — canonicalizing to a half-open interval would flip a `+180°` vertex to
/// `-180°` and re-introduce the streak #277 removed.
pub(crate) fn wrap_to_seam_span(value: f64, half_turn: f64) -> f64 {
    let turn = 2.0 * half_turn;
    let k = value / turn;
    // |k| ≤ 0.5 → n = 0 (already in span, seam included). Otherwise the nearest
    // whole turn, with a half-integer |k| resolving to the smaller |n|.
    let n = (k.abs() - 0.5).ceil().copysign(k);
    value - turn * n
}

/// The latitude beyond which Web Mercator's `ln(tan(...))` diverges. The
/// de-facto web-map clamp (Snyder; OSM/Google tile convention) yields a
/// square world at `±85.0511…°` — `2·atan(eⁿ) - 90°` for one full turn
/// of `x`. Targets clamp their `lat` extent to this band.
const WEB_MERCATOR_MAX_LAT: f64 = 85.051_128_779_806_59;

/// Stereographic radius of the equator on the unit sphere: `ρ =
/// 2·tan(π/4 - φ/2)` gives `ρ = 2` at `φ = 0`. The polar-stereographic
/// target maps its disc rim to this radius so the equator lands on the
/// rim, and inverts the same constant to recover latitude — the two uses
/// are the same number and must move together.
const POLAR_STEREO_EQUATOR_RHO: f64 = 2.0;

/// Resampling method when warping into the output raster.
///
/// `#[non_exhaustive]`, so a later release can add a method without a breaking
/// change. A `match` outside this crate needs a wildcard arm;
/// [`Resampling::as_str`] names every method, and
/// [`FromStr`](std::str::FromStr) reads one back, refusing any other name with
/// an [`UnknownName`](crate::UnknownName) that suggests the nearest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Resampling {
    /// Take the nearest source cell's value unchanged.
    Nearest,
    /// Blend the four surrounding cells. Downgraded to nearest for a grid that
    /// is a list of cell centers — see [`GridResampling`].
    Bilinear,
}

impl Resampling {
    /// Every method, in the order a picker lists them.
    pub const ALL: &'static [Resampling] = &[Resampling::Nearest, Resampling::Bilinear];

    /// Stable lowercase name, for a caption that says how a map was drawn.
    pub fn as_str(&self) -> &'static str {
        match self {
            Resampling::Nearest => "nearest",
            Resampling::Bilinear => "bilinear",
        }
    }

    /// What a `method` request actually becomes on a grid that reports `grid`.
    ///
    /// [`warp`] applies this before resampling, so a caller that wants to
    /// *report* what happened — a render summary naming the method — must ask
    /// the same question rather than echo the request back. Reporting
    /// "bilinear" for a lookup grid names a blend that was never performed.
    ///
    /// The rule reads from `render` towards the parsing surface and not the
    /// other way about: [`GridResampling`] is what a decoded grid reports and
    /// stays available with `default-features = false`, so it cannot name a
    /// `Resampling` that only exists when `render` is on.
    pub fn from_grid(grid: GridResampling, method: Self) -> Self {
        match grid {
            GridResampling::NearestOnly => Self::Nearest,
            GridResampling::Any => method,
        }
    }
}

impl std::str::FromStr for Resampling {
    type Err = crate::UnknownName;

    /// The method an [`as_str`](Self::as_str) name names, exactly.
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|r| r.as_str() == name)
            .ok_or_else(|| {
                crate::UnknownName::new(
                    "resampling",
                    name,
                    &Self::ALL.iter().map(|r| r.as_str()).collect::<Vec<_>>(),
                )
            })
    }
}

/// A source-grid sample at integer cell `(i, j)`. `None` means the cell
/// is bitmap-masked at the source and should not contribute to the warp.
type Sample<'a> = &'a (dyn Fn(usize, usize) -> Option<f64> + 'a);

/// Inverse-map callback supplied by the per-grid-type projection helper.
/// Returns the fractional source-grid coordinate corresponding to the
/// requested `(lat, lon)`, or `None` when off-grid.
type Inverse<'a> = &'a (dyn Fn(f64, f64) -> Option<GridIndex> + 'a);

/// Source grid descriptor for a warp call. `sample` reads from whatever
/// underlying storage the caller has (Float64 slice, `Vec<Option<f64>>`,
/// bitmap-masked typed array — anything); `inverse_at` is the projection
/// helper from [`crate::projection`].
pub struct SourceGrid<'a> {
    /// Source grid columns.
    pub ni: u32,
    /// Source grid rows.
    pub nj: u32,
    /// Reads one source cell's value; `None` for a masked or absent cell.
    pub sample: Sample<'a>,
    /// Maps a geographic point to a fractional source cell index.
    pub inverse_at: Inverse<'a>,
    /// `true` when the grid is periodic in `i` — a global west-to-east grid
    /// whose next column past `ni - 1` is column 0 again (see
    /// [`crate::projection::lon_grid_is_global`]). The resampler then wraps
    /// column indices instead of clamping, so the seam gap between the last
    /// and first columns interpolates across the wrap rather than rendering
    /// as a one-pixel hole at the seam meridian.
    pub periodic_i: bool,
    /// What resampling this grid's geometry can support.
    ///
    /// [`GridResampling::NearestOnly`] for a grid that is a list of cell
    /// centers ([`crate::spatial_index::SpatialIndex`]): its `inverse_at`
    /// returns a cell, not a position inside one, and its index-adjacent cells
    /// need not be spatially adjacent. [`warp`] downgrades a bilinear request
    /// against such a grid rather than blending two cells that may sit on
    /// opposite sides of a tripolar fold, so a caller cannot get it wrong by
    /// forgetting to ask.
    pub resampling: GridResampling,
}

/// Written out rather than derived: `sample` and `inverse_at` are `dyn Fn`s,
/// which have no `Debug`. The geometry fields are the ones worth seeing in a
/// failing assertion, so they print and the two closures are elided.
impl std::fmt::Debug for SourceGrid<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceGrid")
            .field("ni", &self.ni)
            .field("nj", &self.nj)
            .field("sample", &"<closure>")
            .field("inverse_at", &"<closure>")
            .field("periodic_i", &self.periodic_i)
            .field("resampling", &self.resampling)
            .finish()
    }
}

/// Target raster definition for the warp. `lat_max` sits at output pixel
/// row 0 (north-up convention).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetRaster {
    /// Output columns.
    pub width: u32,
    /// Output rows.
    pub height: u32,
    /// North edge of the output window, at pixel row 0.
    pub lat_max: f64,
    /// South edge of the output window.
    pub lat_min: f64,
    /// West edge of the output window.
    pub lon_min: f64,
    /// East edge of the output window. May exceed 180 for a window spanning
    /// the antimeridian; do not normalize it without collapsing the span.
    pub lon_max: f64,
    /// Whether the longitude window closes on itself — widened to a full turn
    /// because the *source* is periodic in longitude, so its two ends are the
    /// same meridian and no column should sit on both.
    ///
    /// Not inferable from `lon_min`/`lon_max`: a grid declaring a duplicated
    /// seam column spans exactly 360° too, and is a bounded window
    /// (`lon_grid_is_global` deliberately does not flag it). Set this from the
    /// source, never from the span.
    pub lon_periodic: bool,
}

/// Output of a warp call. `values` holds the resampled source values
/// row-major (length `width * height`); `mask` carries the per-pixel
/// presence flag (1 = present, 0 = absent / off-grid / masked).
#[derive(Debug, Clone, PartialEq)]
pub struct WarpedRaster {
    /// Resampled values, row-major from the north-west corner.
    pub values: Vec<f64>,
    /// One byte per output pixel: `1` present, `0` off-grid or masked.
    pub mask: Vec<u8>,
    /// Output columns.
    pub width: u32,
    /// Output rows.
    pub height: u32,
}

/// A render target: the geographic `(lat, lon)` that each output pixel
/// represents. This is the *inverse* of the target projection's forward
/// map — the warp walks pixels and asks where each one lives so it can
/// sample the source there.
///
/// `pixel_to_lonlat` returns `None` for pixels outside the projection's
/// valid domain (e.g. the back hemisphere of an orthographic globe, or
/// the corners of a polar-stereographic disc), which the warp leaves
/// masked. Row `0` is the north / top edge by convention.
///
/// **Inverse-only, by design.** The warp is the only consumer today and it
/// only ever needs pixel → `(lat, lon)`, so the forward map `(lat, lon)` →
/// pixel is intentionally absent rather than carried unused. The coastline /
/// graticule overlay (#72) is the first consumer that *will* need the
/// forward direction — to project polyline vertices onto the warped raster —
/// and should extend this trait with a `lonlat_to_pixel` (returning `None`
/// off the visible disc) at that point, shaped to that consumer's batching
/// needs rather than guessed at here.
pub trait TargetProjection {
    /// The loop-invariant precomputed form, built once per warp.
    type Prepared: PreparedTarget;

    /// Output raster dimensions in pixels.
    fn dims(&self) -> (u32, u32);

    /// Hoist every per-raster-constant quantity (Mercator Y of the extent,
    /// projection-center trig, etc.) out of the per-pixel map. [`warp`]
    /// calls this once before the loop, mirroring the source-side
    /// `Projector` pattern in [`crate::projection`] (build once, call per
    /// pixel).
    fn prepare(&self) -> Self::Prepared;

    /// Convenience one-off lookup that re-runs [`Self::prepare`] each call.
    /// Handy for tests and single-point queries; on a hot path call
    /// `prepare` once and reuse the [`PreparedTarget`].
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)> {
        self.prepare().pixel_to_lonlat(px, py)
    }
}

/// How [`crate::overlay::project_polylines`] breaks a polyline run at a target's
/// longitude seam — the one break that is not a plain exit from the visible
/// domain. A target reports its own rule through [`ForwardMap::seam_split`],
/// because the seam is a property of the target's geometry, not of the caller.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum SeamSplit {
    /// No meridional seam. A run breaks only when a vertex leaves the visible
    /// domain (`lonlat_to_pixel` returns `None`); a large pixel gap between two
    /// visible vertices is never treated as a seam. Used by the azimuthal
    /// targets, where a chord between two on-disc points stays on the near
    /// hemisphere.
    None,
    /// Break where a segment crosses the seam meridian at `center_deg ± 180°`,
    /// tested on the two vertices' center-relative longitudes (split when they
    /// differ by more than 180°). Exact for any map — it never looks at pixels,
    /// so a tapered map (Mollweide narrows below half-width near the poles) is
    /// handled the same as a rectangular one. Used by the world targets and by
    /// lat/lon-box windows short of a full turn.
    Meridian {
        /// The map's central meridian; the seam is at `center_deg ± 180°`.
        center_deg: f64,
    },
    /// Break on a greater-than-half-raster-width jump in pixel x. The source
    /// projection only: its raster is the rectangular grid laid straight in, so
    /// a column wrap really is a half-width x jump, and its wrap meridian (which
    /// a projected or regional grid may not even have) is not carried here.
    PixelHalfWidth,
    /// [`PixelHalfWidth`](Self::PixelHalfWidth), on a raster that is one whole
    /// turn of a periodic grid's columns, so that its two side edges are one
    /// meridian. A run that crosses the wrap is cut where it meets one side
    /// edge and goes on from the other at the same height, so a line reaches
    /// both (#1464). The source projection over a global grid, through the
    /// inverse over its cells, which gives each meridian one column; and a
    /// lat/lon box that tiles the whole circle (#1470).
    PixelWrap,
    /// [`PixelHalfWidth`](Self::PixelHalfWidth), and also test each segment
    /// through its geographic midpoint: where the midpoint does not land near
    /// the middle of the pixel segment, insert it and test the halves, and
    /// break a segment that never settles. The source projection over a lookup
    /// grid ([`GridResampling::NearestOnly`]), where cells next to each other
    /// in the array need not be next to each other on the ground. A tripolar
    /// ocean grid's last row is the row below it in reverse, so column `i` of
    /// one meets column `ni - 1 - i` of the other, and a coastline crossing that
    /// fold would otherwise be stroked as a straight chord along the edge of
    /// the picture (#1430).
    Folded,
}

/// Where in its pixel a target draws a point it places: the middle.
///
/// A host strokes a coordinate `x` at `x` pixels from the raster's left edge,
/// so pixel `k` spans `k..k + 1`. Every target paints the value it found at a
/// whole coordinate over the pixel from there to one further on: the source
/// view paints grid point `i` from `i` to `i + 1` (#1464), and a warp samples
/// output pixel `px` at the point [`PreparedTarget::pixel_to_lonlat`] gives
/// for `px` and paints it from `px` to `px + 1` (#1470). A point is drawn
/// half a pixel on from its coordinate, over the value that represents it.
///
/// The one place this offset is stated: [`crate::overlay::project_polylines`]
/// applies it through [`ForwardMap::pixel_offset`], and a caller that places
/// pixels itself (a lookup grid's contours and arrows on the source view, an
/// arrow's tail) adds the same constant.
pub const PIXEL_CENTER_OFFSET: f64 = 0.5;

/// Forward geographic→pixel map: fractional output pixel `(x, y)` for a
/// geographic `(lat, lon)` in degrees. Implemented by every prepared target
/// (as the inverse of [`PreparedTarget::pixel_to_lonlat`]) and by the
/// source-projection overlay map ([`crate::overlay::SourceOverlayTarget`]);
/// consumed by [`crate::overlay::project_polylines`] to place coastline /
/// graticule vertices onto a raster (#72). Split out from [`PreparedTarget`]
/// so a forward-only map need not invent a `pixel_to_lonlat` it cannot serve.
///
/// Returns `None` only for points outside the projection's *visible* domain —
/// the back hemisphere of an orthographic globe, or the far hemisphere past a
/// polar-stereographic disc's equator rim. The lat/lon-box targets
/// (equirectangular, Web Mercator) have no such geometric cutoff, so they
/// always return `Some`, even for pixels outside the raster; the caller clips
/// those rectangularly (the canvas does, in practice) and splits runs at the
/// antimeridian seam. Each box target maps `lon` to the ±360 representative
/// nearest its window center, so a vertex just outside an edge projects to a
/// pixel just past that edge (continuous) rather than wrapping to the far side.
pub trait ForwardMap {
    /// Fractional output pixel for a geographic point, or `None` outside the
    /// projection's visible domain — see the trait docs.
    fn lonlat_to_pixel(&self, lat: f64, lon: f64) -> Option<(f64, f64)>;

    /// This target's seam-split rule (see [`SeamSplit`]). Defaults to
    /// [`SeamSplit::None`] — a target with a seam overrides it.
    fn seam_split(&self) -> SeamSplit {
        SeamSplit::None
    }

    /// How far, in pixels, a point is drawn from the whole coordinate
    /// [`lonlat_to_pixel`](Self::lonlat_to_pixel) gives it, on both axes and
    /// after any row flip. A host strokes a coordinate `x` at `x` pixels from
    /// the raster's left edge, so pixel `k` spans `k..k + 1`.
    ///
    /// `0` by default. Every target this crate paints answers
    /// [`PIXEL_CENTER_OFFSET`], because each paints the value it found at a
    /// whole coordinate over the pixel from there to one further on. The
    /// source projection's coordinates are grid indices, and it draws grid
    /// point `(i, j)` as the cell from `(i, j)` to `(i + 1, j + 1)`
    /// ([`crate::overlay::SourceOverlayTarget`], #1464). A warped target
    /// samples output pixel `(px, py)` at the point its
    /// [`PreparedTarget::pixel_to_lonlat`] gives for those whole numbers and
    /// paints that value from `(px, py)` to `(px + 1, py + 1)` (#1470).
    fn pixel_offset(&self) -> f64 {
        0.0
    }

    /// Whether a run that leaves the visible domain is drawn up to the
    /// domain's edge, rather than stopping at its last vertex inside.
    ///
    /// `false` by default: the run breaks at the last vertex the map places.
    /// The source projection's domain is the picture, so its runs are carried
    /// to the picture's edge, where a coastline meets it
    /// ([`crate::overlay::project_polylines`], #1464). The disc targets
    /// ([`Orthographic`], [`PolarStereographic`]) carry theirs to the rim, the
    /// horizon or the equator, since nothing clips a line there (#2671).
    fn runs_reach_domain_edge(&self) -> bool {
        false
    }
}

/// The precomputed per-pixel map of a [`TargetProjection`], with all
/// raster-invariant work already hoisted out. `Copy` so [`warp`] can hold
/// it cheaply across the loop; also a [`ForwardMap`] (the inverse direction)
/// for the overlay layer.
pub trait PreparedTarget: ForwardMap + Copy {
    /// Geographic `(lat, lon)` in degrees for output pixel `(px, py)`, or
    /// `None` when the pixel lies outside the projection domain.
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)>;
}

/// Walk the target pixel grid, map each pixel to `(lat, lon)`, inverse-map
/// that into the source, and sample. Returns a row-major Vec of the warped
/// values plus a presence mask (`1` present, `0` off-grid / masked / outside
/// the target's projection domain).
///
/// Under a [`cancel`](crate::cancel) flag that is set, it stops at the next
/// row and the rows after it are left unset; check the flag before using the
/// raster (#1527).
pub fn warp<T: TargetProjection>(
    source: &SourceGrid<'_>,
    target: &T,
    method: Resampling,
) -> WarpedRaster {
    // Decided here rather than at the call sites: a lookup grid's fractional
    // index and "next column" are meaningless, so blending against one averages
    // two cells that may be nowhere near each other. Downgrading rather than
    // erroring keeps a caller that asks for bilinear everywhere working, and
    // nearest is the honest best this geometry can do.
    let method = Resampling::from_grid(source.resampling, method);
    let (w, h) = target.dims();
    let width = w as usize;
    let height = h as usize;
    let mut values = vec![0.0f64; width * height];
    let mut mask = vec![0u8; width * height];
    if width == 0 || height == 0 {
        return WarpedRaster {
            values,
            mask,
            width: w,
            height: h,
        };
    }

    // Hoist the raster-invariant projection setup once; the inner loop then
    // only does the genuinely per-pixel arithmetic.
    let prepared = target.prepare();
    for py in 0..h {
        // Once a row. What a canceled warp returns is part-filled; the
        // caller refuses it with `cancel::check` (#1527).
        if crate::cancel::is_canceled() {
            break;
        }
        for px in 0..w {
            let out = py as usize * width + px as usize;
            let Some((lat, lon)) = prepared.pixel_to_lonlat(px, py) else {
                continue;
            };
            let Some(idx) = (source.inverse_at)(lat, lon) else {
                continue;
            };
            if let Some(v) = sample_source(source, idx, method) {
                values[out] = v;
                mask[out] = 1;
            }
        }
    }

    WarpedRaster {
        values,
        mask,
        width: w,
        height: h,
    }
}

/// Where each output pixel of a [`warp`] reads the source, worked out once so
/// that any number of fields on the same grid can be sampled through it
/// (#1233).
///
/// A warp does three things per output pixel: map it to a `(lat, lon)`, ask the
/// source's inverse map which cell that is, and sample the values there. Only
/// the last step reads a value. On a curvilinear grid the second is a
/// spatial-index search per pixel and takes nearly all the time (about five
/// seconds for the 4500 × 3298 RTOFS tripolar grid), so a repaint that changes
/// only the colors, or draws another field on the same grid, should not pay
/// it again. A plan keeps the outcome of the first two steps, and
/// [`sample`](Self::sample) runs the third.
///
/// `WarpPlan::new(&source, &target, method).sample(source.sample)` is
/// `warp(&source, &target, method)`, bit for bit: both resolve a pixel and
/// sample a cell through the same functions.
///
/// A nearest-neighbor plan keeps one `u32` cell per pixel. A bilinear plan,
/// and a nearest one over a grid with more cells than a `u32` counts, keeps
/// the fractional index instead (24 bytes a pixel), since the blend needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct WarpPlan {
    width: u32,
    height: u32,
    lattice: Lattice,
    method: Resampling,
    taps: Taps,
}

/// What each pixel of a [`WarpPlan`] samples.
#[derive(Debug, Clone, PartialEq)]
enum Taps {
    /// Row-major cell `j * ni + i` the pixel copies, or [`NO_CELL`].
    Cells(Vec<u32>),
    /// The fractional source index the pixel samples at, or `None` where the
    /// pixel is off the target's domain or the source grid.
    Points(Vec<Option<GridIndex>>),
}

/// A [`Taps::Cells`] entry for a pixel that reads nothing. Never a real cell:
/// a plan keeps cells only for a grid with fewer than `u32::MAX` of them.
const NO_CELL: u32 = u32::MAX;

/// Whether a plan for `source` sampled by `method` (already downgraded for the
/// grid) keeps one cell a pixel rather than a fractional index: a nearest
/// sample on a grid whose cells a `u32` counts.
fn keeps_cells(source: &SourceGrid<'_>, method: Resampling) -> bool {
    method == Resampling::Nearest
        && u64::from(source.ni) * u64::from(source.nj) < u64::from(NO_CELL)
}

/// The shape of the source a sample is taken from: what the resampler reads of
/// a [`SourceGrid`] besides its values.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Lattice {
    ni: u32,
    nj: u32,
    periodic_i: bool,
}

impl Lattice {
    fn of(source: &SourceGrid<'_>) -> Self {
        Self {
            ni: source.ni,
            nj: source.nj,
            periodic_i: source.periodic_i,
        }
    }
}

impl WarpPlan {
    /// Resolve every output pixel of `target` against `source`'s inverse map.
    /// `source.sample` is not read: the values come to [`sample`](Self::sample).
    ///
    /// Under a [`cancel`](crate::cancel) flag that is set, it stops at the
    /// next row and the plan covers only the rows before it; check the flag
    /// before keeping or using it (#1527).
    pub fn new<T: TargetProjection>(
        source: &SourceGrid<'_>,
        target: &T,
        method: Resampling,
    ) -> Self {
        // The downgrade `warp` makes, made here, so the plan samples as it would.
        let method = Resampling::from_grid(source.resampling, method);
        let (width, height) = target.dims();
        let lattice = Lattice::of(source);
        let pixels = width as usize * height as usize;
        let prepared = target.prepare();
        let index_at = |px: u32, py: u32| {
            prepared
                .pixel_to_lonlat(px, py)
                .and_then(|(lat, lon)| (source.inverse_at)(lat, lon))
        };
        let taps = if keeps_cells(source, method) {
            let mut cells = Vec::with_capacity(pixels);
            for py in 0..height {
                // Once a row, as in `warp`. A canceled plan is short, and the
                // caller neither keeps nor returns what it samples (#1527).
                if crate::cancel::is_canceled() {
                    break;
                }
                for px in 0..width {
                    cells.push(index_at(px, py).map_or(NO_CELL, |idx| {
                        let (i, j) = nearest_cell(lattice, idx);
                        // Below `ni * nj`, which the check above put under `u32::MAX`.
                        (j as u32) * source.ni + i as u32
                    }));
                }
            }
            Taps::Cells(cells)
        } else {
            let mut points = Vec::with_capacity(pixels);
            for py in 0..height {
                if crate::cancel::is_canceled() {
                    break;
                }
                for px in 0..width {
                    points.push(index_at(px, py));
                }
            }
            Taps::Points(points)
        };
        Self {
            width,
            height,
            lattice,
            method,
            taps,
        }
    }

    /// Output raster dimensions, `(width, height)`.
    pub fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The resampling the plan samples with: the one asked for, or nearest
    /// where the grid allows nothing else.
    pub fn resampling(&self) -> Resampling {
        self.method
    }

    /// The bytes the plan holds, for a caller that bounds what it keeps.
    pub fn heap_bytes(&self) -> usize {
        match &self.taps {
            Taps::Cells(c) => c.len() * std::mem::size_of::<u32>(),
            Taps::Points(p) => p.len() * std::mem::size_of::<Option<GridIndex>>(),
        }
    }

    /// The bytes [`new`](Self::new) would hold for these arguments, worked out
    /// without making the plan: what a caller asks before deciding a plan is
    /// worth keeping. Equal to that plan's [`heap_bytes`](Self::heap_bytes).
    pub fn heap_bytes_for<T: TargetProjection>(
        source: &SourceGrid<'_>,
        target: &T,
        method: Resampling,
    ) -> u64 {
        let method = Resampling::from_grid(source.resampling, method);
        let (width, height) = target.dims();
        let per_pixel = if keeps_cells(source, method) {
            std::mem::size_of::<u32>()
        } else {
            std::mem::size_of::<Option<GridIndex>>()
        };
        u64::from(width) * u64::from(height) * per_pixel as u64
    }

    /// The source cell output pixel `(px, py)` reads, or `None` where it reads
    /// none: off the raster, off the target's domain, or off the source grid.
    ///
    /// The cell [`sample`](Self::sample) copies for a nearest plan. For a
    /// bilinear plan it is the nearest cell to the fractional index, which is
    /// how a pixel probe names the cell under the cursor, so a probe can read
    /// the plan instead of running the inverse map again.
    pub fn cell_at(&self, px: u32, py: u32) -> Option<(u32, u32)> {
        if px >= self.width || py >= self.height {
            return None;
        }
        let at = py as usize * self.width as usize + px as usize;
        match &self.taps {
            Taps::Cells(cells) => {
                let cell = *cells.get(at)?;
                (cell != NO_CELL).then(|| (cell % self.lattice.ni, cell / self.lattice.ni))
            }
            Taps::Points(points) => {
                let (i, j) = nearest_cell(self.lattice, (*points.get(at)?)?);
                Some((i as u32, j as u32))
            }
        }
    }

    /// The warp of the field `sample` reads, which must be on the grid the plan
    /// was made for: the [`WarpedRaster`] [`warp`] returns for it.
    pub fn sample(&self, sample: Sample<'_>) -> WarpedRaster {
        let pixels = self.width as usize * self.height as usize;
        let mut values = vec![0.0f64; pixels];
        let mut mask = vec![0u8; pixels];
        match &self.taps {
            Taps::Cells(cells) => {
                let ni = self.lattice.ni;
                for (out, &cell) in cells.iter().enumerate() {
                    if cell == NO_CELL {
                        continue;
                    }
                    let (i, j) = ((cell % ni) as usize, (cell / ni) as usize);
                    if let Some(v) = sample(i, j) {
                        values[out] = v;
                        mask[out] = 1;
                    }
                }
            }
            Taps::Points(points) => {
                for (out, idx) in points.iter().enumerate() {
                    let Some(idx) = *idx else { continue };
                    if let Some(v) = sample_at(self.lattice, sample, idx, self.method) {
                        values[out] = v;
                        mask[out] = 1;
                    }
                }
            }
        }
        WarpedRaster {
            values,
            mask,
            width: self.width,
            height: self.height,
        }
    }
}

/// Hoisted equirectangular map: row 0 at `lat_max`, stepping by `d_lat`
/// (negative, north-up) and `d_lon` per pixel, with the last row on `lat_min`
/// and, short of a full turn, the last column on `lon_max` (`pinned_step`).
#[derive(Debug, Clone, Copy)]
pub struct EquirectPrepared {
    lat_max: f64,
    lat_min: f64,
    d_lat: f64,
    height: u32,
    lon_min: f64,
    lon_max: f64,
    lon_mid: f64,
    d_lon: f64,
    width: u32,
    /// Whether the columns tile the whole circle ([`tiles_full_turn`]), so
    /// the two side edges are one meridian.
    full_turn: bool,
}

impl TargetProjection for TargetRaster {
    type Prepared = EquirectPrepared;

    fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn prepare(&self) -> EquirectPrepared {
        EquirectPrepared {
            lat_max: self.lat_max,
            lat_min: self.lat_min,
            d_lat: span_step(self.lat_min - self.lat_max, self.height),
            height: self.height,
            lon_min: self.lon_min,
            lon_max: self.lon_max,
            width: self.width,
            lon_mid: lon_wrap_center(self.lon_min, self.lon_max, self.width, self.lon_periodic),
            d_lon: lon_step(self.lon_max - self.lon_min, self.width, self.lon_periodic),
            full_turn: tiles_full_turn(self.lon_max - self.lon_min, self.lon_periodic),
        }
    }
}

impl ForwardMap for EquirectPrepared {
    fn pixel_offset(&self) -> f64 {
        PIXEL_CENTER_OFFSET
    }

    fn lonlat_to_pixel(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        let py = if self.d_lat == 0.0 {
            0.0
        } else {
            (lat - self.lat_max) / self.d_lat
        };
        Some((lon_to_px(lon, self.lon_min, self.lon_mid, self.d_lon), py))
    }

    fn seam_split(&self) -> SeamSplit {
        box_seam(self.full_turn, self.lon_mid)
    }
}

impl PreparedTarget for EquirectPrepared {
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)> {
        let lat = pinned_step(self.lat_max, self.lat_min, self.d_lat, py, self.height);
        Some((
            lat,
            box_column_lon(
                self.lon_min,
                self.lon_max,
                self.d_lon,
                self.full_turn,
                px,
                self.width,
            ),
        ))
    }
}

/// Walk the target pixel grid, inverse-map each output `(lat, lon)`
/// into the source, and sample. Thin wrapper over [`warp`] for the
/// equirectangular (lat/lon-box) target.
pub fn warp_to_equirectangular(
    source: &SourceGrid<'_>,
    target: &TargetRaster,
    method: Resampling,
) -> WarpedRaster {
    warp(source, target, method)
}

/// Spherical Web Mercator (EPSG:3857) Y coordinate for a latitude, in
/// the dimensionless `R = 1` system: `y = ln(tan(π/4 + φ/2))`. Only the
/// *ratio* of Y values matters for pixel interpolation, so the radius
/// cancels and we never carry one.
fn mercator_y(lat_deg: f64) -> f64 {
    let lat = lat_deg * DEG2RAD;
    (PI / 4.0 + lat / 2.0).tan().ln()
}

/// Inverse of [`mercator_y`]: `φ = 2·atan(eʸ) - π/2`.
fn mercator_lat(y: f64) -> f64 {
    (2.0 * y.exp().atan() - PI / 2.0) * RAD2DEG
}

/// Web Mercator target. Longitude is linear across the output width (as in
/// equirectangular); latitude is linear in the Mercator Y coordinate, so
/// rows bunch toward the poles the way every web-map tile does. The `lat`
/// extent is clamped to the `±85.0511°` valid band — the projection
/// diverges at the poles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WebMercator {
    width: u32,
    height: u32,
    lat_min: f64,
    lat_max: f64,
    lon_min: f64,
    lon_max: f64,
    lon_periodic: bool,
}

impl WebMercator {
    /// Build a Web Mercator target, clamping the latitude extent into the
    /// projection's valid band so the Y transform stays finite. Fields are
    /// private so the clamp can't be bypassed with a struct literal.
    pub fn new(
        width: u32,
        height: u32,
        lat_min: f64,
        lat_max: f64,
        lon_min: f64,
        lon_max: f64,
        lon_periodic: bool,
    ) -> Self {
        Self {
            width,
            height,
            lat_min: lat_min.clamp(-WEB_MERCATOR_MAX_LAT, WEB_MERCATOR_MAX_LAT),
            lat_max: lat_max.clamp(-WEB_MERCATOR_MAX_LAT, WEB_MERCATOR_MAX_LAT),
            lon_min,
            lon_max,
            lon_periodic,
        }
    }

    /// The clamped lat/lon-box extent actually rendered — echoed back so a UI
    /// can pre-fill the manual-bounds inputs with the post-clamp band.
    pub fn extent(&self) -> LonLatBox {
        LonLatBox::new(self.lat_min, self.lat_max, self.lon_min, self.lon_max)
    }

    /// Width : height of the clamped [`extent`](Self::extent) on the map,
    /// whatever raster this target was built with: the longitude span in
    /// radians over the span of Mercator `y = ln(tan(π/4 + φ/2))` between the
    /// two latitudes, the `y` the rows are spaced evenly in. A raster in
    /// this ratio has square pixels, as a web map's tiles do. 1° by 1.5° of
    /// latitude and longitude at 50°N is about 0.954:1, and the whole
    /// ±85.0511° band over 360° is 1:1.
    ///
    /// The ratio is of the extent after [`new`](Self::new) clamps its
    /// latitudes, so an infinite latitude counts as the ±85.0511° cutoff:
    /// −∞ to +∞ over 360° is 1:1. `None` when the clamped extent has no
    /// span on either axis (which is what a latitude band wholly outside the
    /// cutoff clamps to), has its edges the wrong way round, has a longitude
    /// that is not finite, or has a latitude that is NaN.
    pub fn aspect_ratio(&self) -> Option<f64> {
        let across = (self.lon_max - self.lon_min) * DEG2RAD;
        let down = mercator_y(self.lat_max) - mercator_y(self.lat_min);
        (across > 0.0 && down > 0.0)
            .then_some(across / down)
            .filter(|a| a.is_finite())
    }
}

/// Hoisted Web Mercator map: row 0 at Mercator `y_max`, stepping by `d_y`
/// in Mercator Y (so latitude bunches poleward) and `d_lon` per pixel. The
/// first and last rows are the window's `lat_max` and `lat_min` themselves,
/// and, short of a full turn, the last column is `lon_max`: the round trip
/// through `y` can land a hair past them (#2793).
#[derive(Debug, Clone, Copy)]
pub struct WebMercatorPrepared {
    y_max: f64,
    d_y: f64,
    lat_max: f64,
    lat_min: f64,
    height: u32,
    lon_min: f64,
    lon_max: f64,
    lon_mid: f64,
    d_lon: f64,
    width: u32,
    /// Whether the columns tile the whole circle ([`tiles_full_turn`]), so
    /// the two side edges are one meridian.
    full_turn: bool,
}

impl TargetProjection for WebMercator {
    type Prepared = WebMercatorPrepared;

    fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn prepare(&self) -> WebMercatorPrepared {
        // Row 0 is the north edge → `y_max`; rows step linearly down to
        // `y_min` at the bottom.
        let y_max = mercator_y(self.lat_max);
        let y_min = mercator_y(self.lat_min);
        WebMercatorPrepared {
            y_max,
            d_y: span_step(y_min - y_max, self.height),
            lat_max: self.lat_max,
            lat_min: self.lat_min,
            height: self.height,
            lon_min: self.lon_min,
            lon_max: self.lon_max,
            width: self.width,
            lon_mid: lon_wrap_center(self.lon_min, self.lon_max, self.width, self.lon_periodic),
            d_lon: lon_step(self.lon_max - self.lon_min, self.width, self.lon_periodic),
            full_turn: tiles_full_turn(self.lon_max - self.lon_min, self.lon_periodic),
        }
    }
}

impl ForwardMap for WebMercatorPrepared {
    fn pixel_offset(&self) -> f64 {
        PIXEL_CENTER_OFFSET
    }

    fn lonlat_to_pixel(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        let y = mercator_y(lat);
        if !y.is_finite() {
            return None; // A pole — outside Web Mercator's finite Y range.
        }
        let py = if self.d_y == 0.0 {
            0.0
        } else {
            (y - self.y_max) / self.d_y
        };
        Some((lon_to_px(lon, self.lon_min, self.lon_mid, self.d_lon), py))
    }

    fn seam_split(&self) -> SeamSplit {
        box_seam(self.full_turn, self.lon_mid)
    }
}

impl PreparedTarget for WebMercatorPrepared {
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)> {
        let lat = if py == 0 {
            self.lat_max
        } else if self.height.checked_sub(1) == Some(py) {
            self.lat_min
        } else {
            mercator_lat(self.y_max + py as f64 * self.d_y)
        };
        Some((
            lat,
            box_column_lon(
                self.lon_min,
                self.lon_max,
                self.d_lon,
                self.full_turn,
                px,
                self.width,
            ),
        ))
    }
}

/// Orthographic ("globe view") target centered on `(lat0, lon0)`. The
/// visible hemisphere is fitted to the output raster as the unit disc:
/// the center pixel is `(lat0, lon0)`, the disc rim is the great circle
/// 90° away, and pixels in the square's corners (outside the disc) are
/// `None`. Inverse map per Snyder, PP-1395 §20 (sphere), eqs 20-14/20-18.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Orthographic {
    width: u32,
    height: u32,
    lat0: f64,
    lon0: f64,
}

impl Orthographic {
    /// Build an orthographic target centered on `(lat0, lon0)`. `lat0` is
    /// clamped to `[-90, 90]` so the center trig stays well-defined; any
    /// `lon0` is fine (the inverse normalizes longitude downstream). Fields
    /// are private so the clamp can't be bypassed with a struct literal.
    pub fn new(width: u32, height: u32, lat0: f64, lon0: f64) -> Self {
        Self {
            width,
            height,
            lat0: lat0.clamp(-90.0, 90.0),
            lon0,
        }
    }
}

/// Hoisted orthographic map: the projection-center trig (`sin φ₀`,
/// `cos φ₀`, `λ₀`) and the raster dims needed to place each pixel on the
/// unit disc.
#[derive(Debug, Clone, Copy)]
pub struct OrthographicPrepared {
    width: u32,
    height: u32,
    lat0: f64,
    lon0: f64,
    sin_lat0: f64,
    cos_lat0: f64,
    lon0_rad: f64,
}

impl TargetProjection for Orthographic {
    type Prepared = OrthographicPrepared;

    fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn prepare(&self) -> OrthographicPrepared {
        let lat0_rad = self.lat0 * DEG2RAD;
        OrthographicPrepared {
            width: self.width,
            height: self.height,
            lat0: self.lat0,
            lon0: self.lon0,
            sin_lat0: lat0_rad.sin(),
            cos_lat0: lat0_rad.cos(),
            lon0_rad: self.lon0 * DEG2RAD,
        }
    }
}

impl ForwardMap for OrthographicPrepared {
    fn pixel_offset(&self) -> f64 {
        PIXEL_CENTER_OFFSET
    }

    fn runs_reach_domain_edge(&self) -> bool {
        // The disc's rim is the edge of what is drawn, and no canvas clip
        // falls on it: a line that leaves stops there, not at its last
        // vertex before it (#2671).
        true
    }

    fn lonlat_to_pixel(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        // Snyder PP-1395 §20 forward (sphere, R = 1), eqs 20-3/20-4. `cos_c`
        // is the cosine of the angular distance from the center; the visible
        // hemisphere is `cos_c >= 0` (the rim sits at `cos_c = 0`).
        let phi = lat * DEG2RAD;
        let dlon = lon * DEG2RAD - self.lon0_rad;
        let (sin_phi, cos_phi) = (phi.sin(), phi.cos());
        let cos_c = self.sin_lat0 * sin_phi + self.cos_lat0 * cos_phi * dlon.cos();
        // The rim (great circle 90° from center) has `cos_c == 0` in exact
        // arithmetic; a small negative tolerance keeps rim points — which
        // `pixel_to_lonlat` maps as visible — on the disc despite float error.
        if cos_c < -1e-9 {
            return None; // Back of the globe.
        }
        let x = cos_phi * dlon.sin();
        let y = self.cos_lat0 * sin_phi - self.sin_lat0 * cos_phi * dlon.cos();
        // Invert `pixel_unit_coord`, north-up (y points up → row 0 at top).
        Some((
            unit_coord_to_pixel(x, self.width),
            unit_coord_to_pixel(-y, self.height),
        ))
    }
}

impl PreparedTarget for OrthographicPrepared {
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)> {
        // Map the pixel into the unit disc, north-up: x ∈ [-1, 1] L→R,
        // y ∈ [1, -1] T→B. A 1-px axis degenerates to its center (0).
        let x = pixel_unit_coord(px, self.width);
        let y = -pixel_unit_coord(py, self.height);
        let rho = (x * x + y * y).sqrt();
        if rho > 1.0 {
            return None; // Outside the globe disc — the back of the sphere.
        }
        if rho == 0.0 {
            return Some((self.lat0, self.lon0));
        }
        // ρ = sin c for the unit sphere, so c = asin(ρ).
        let c = rho.asin();
        let (sin_c, cos_c) = (c.sin(), c.cos());
        // The bracket is sin(latitude) and is analytically in [-1, 1]; clamp
        // before asin so a rim pixel whose rounding lands one ULP past 1.0
        // can never produce a NaN latitude.
        let lat = (cos_c * self.sin_lat0 + y * sin_c * self.cos_lat0 / rho)
            .clamp(-1.0, 1.0)
            .asin();
        let lon = self.lon0_rad
            + (x * sin_c).atan2(rho * cos_c * self.cos_lat0 - y * sin_c * self.sin_lat0);
        Some((lat * RAD2DEG, lon * RAD2DEG))
    }
}

/// Polar stereographic target centered on a pole — the conformal,
/// true-shape view for high-latitude fields. The pole sits at the disc
/// center and the opposite-side cutoff (the equator) maps to the disc
/// rim; pixels beyond the rim (the far hemisphere) are `None`. `lon0`
/// orients the meridian pointing toward the bottom of the raster.
///
/// Forward `ρ = 2·tan(π/4 - φ_signed/2)` on the unit sphere puts the
/// equator at `ρ = 2`, so the raster's unit disc is scaled by 2 (Snyder,
/// PP-1395 §21, sphere, polar aspect).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PolarStereographic {
    width: u32,
    height: u32,
    /// The pole the picture is centered on.
    hemisphere: Hemisphere,
    /// Orientation longitude pointing toward the bottom edge, degrees.
    lon0: f64,
}

impl PolarStereographic {
    /// Build a polar stereographic target centered on the chosen pole.
    /// `lon0` orients the meridian toward the bottom edge; any value is
    /// fine. Fields are private to keep construction symmetric with the
    /// other targets (validated, single entry point).
    pub fn new(width: u32, height: u32, hemisphere: Hemisphere, lon0: f64) -> Self {
        Self {
            width,
            height,
            hemisphere,
            lon0,
        }
    }
}

/// Hoisted polar stereographic map: the hemisphere `sign`, orientation
/// `lon0`, and the raster dims needed to place each pixel on the disc.
#[derive(Debug, Clone, Copy)]
pub struct PolarStereographicPrepared {
    width: u32,
    height: u32,
    sign: f64,
    lon0: f64,
}

impl TargetProjection for PolarStereographic {
    type Prepared = PolarStereographicPrepared;

    fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn prepare(&self) -> PolarStereographicPrepared {
        PolarStereographicPrepared {
            width: self.width,
            height: self.height,
            sign: if self.hemisphere.is_south() {
                -1.0
            } else {
                1.0
            },
            lon0: self.lon0,
        }
    }
}

impl ForwardMap for PolarStereographicPrepared {
    fn pixel_offset(&self) -> f64 {
        PIXEL_CENTER_OFFSET
    }

    fn runs_reach_domain_edge(&self) -> bool {
        // The disc's rim is the edge of what is drawn, and no canvas clip
        // falls on it: a line that leaves stops there, not at its last
        // vertex before it (#2671).
        true
    }

    fn lonlat_to_pixel(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        let sign = self.sign;
        let lat_signed = sign * lat; // Latitude measured from the disc's pole.
        if lat_signed < 0.0 {
            return None; // Past the equator rim — the far hemisphere.
        }
        // Colatitude from the pole; forward ρ = ρ_eq·tan(c/2) (Snyder §21).
        let c = (PI / 2.0 - lat_signed * DEG2RAD) / 2.0;
        let rho = POLAR_STEREO_EQUATOR_RHO * c.tan();
        // Invert the disc bearing: lon - lon0 = atan2(x, -sign·y).
        let theta = (lon - self.lon0) * DEG2RAD;
        let x = rho * theta.sin();
        let y = -sign * rho * theta.cos();
        // Disc coords are scaled by ρ_eq; undo it, then invert the pixel map.
        Some((
            unit_coord_to_pixel(x / POLAR_STEREO_EQUATOR_RHO, self.width),
            unit_coord_to_pixel(-y / POLAR_STEREO_EQUATOR_RHO, self.height),
        ))
    }
}

impl PreparedTarget for PolarStereographicPrepared {
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)> {
        // Disc scaled so the equator sits at the rim (ρ = the equator radius).
        let x = pixel_unit_coord(px, self.width) * POLAR_STEREO_EQUATOR_RHO;
        let y = -pixel_unit_coord(py, self.height) * POLAR_STEREO_EQUATOR_RHO;
        let rho = (x * x + y * y).sqrt();
        let sign = self.sign;
        if rho == 0.0 {
            return Some((sign * 90.0, self.lon0));
        }
        // ρ = ρ_eq·tan(c/2) ⇒ c = 2·atan(ρ/ρ_eq); latitude = pole − c.
        let c = 2.0 * (rho / POLAR_STEREO_EQUATOR_RHO).atan();
        let lat = sign * (PI / 2.0 - c) * RAD2DEG;
        if sign > 0.0 && lat < 0.0 || sign < 0.0 && lat > 0.0 {
            return None; // Past the equator — the far hemisphere.
        }
        // North: λ = lon0 + atan2(x, -y); the south aspect flips y.
        let lon = self.lon0 + x.atan2(-sign * y) * RAD2DEG;
        Some((lat, lon))
    }
}

/// Mollweide ("Babinet" / homalographic) equal-area world target centered on
/// the meridian `lon0`. The whole globe maps into an ellipse whose width is
/// twice its height; the raster is sized 2:1 so that ellipse fills it, and
/// pixels in the corners outside the ellipse are `None` (rendered as
/// background, as the azimuthal targets already do). Latitude is spaced so
/// every equal area on the sphere occupies an equal area on the map — the
/// property that makes it a publication favorite for global fields.
///
/// Working in the *normalized* frame where the bounding ellipse is the unit
/// disc (`X = x/(2√2)`, `Y = y/√2` of Snyder's `R = 1` coordinates), the map
/// reduces to `X = Δλ·cosθ/π`, `Y = sinθ`, with the auxiliary angle `θ`
/// solving `2θ + sin 2θ = π·sinφ` (Snyder, PP-1395 §31, sphere).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mollweide {
    width: u32,
    height: u32,
    lon0: f64,
}

impl Mollweide {
    /// Width : height of the map body — the bounding ellipse is exactly 2:1.
    /// A raster in this ratio holds the map at its true proportions.
    pub const ASPECT_RATIO: f64 = 2.0;

    /// Build a Mollweide target centered on meridian `lon0` (any value; the
    /// inverse normalizes longitude downstream). Fields are private to keep
    /// construction symmetric with the other targets (single entry point).
    pub fn new(width: u32, height: u32, lon0: f64) -> Self {
        Self {
            width,
            height,
            lon0,
        }
    }
}

/// Hoisted Mollweide map: the center meridian in radians plus the raster dims
/// needed to place each pixel in the normalized unit-disc frame.
#[derive(Debug, Clone, Copy)]
pub struct MollweidePrepared {
    width: u32,
    height: u32,
    lon0_rad: f64,
}

/// Solve `2θ + sin 2θ = π·sinφ` for the Mollweide auxiliary angle `θ` by
/// Newton's method (Snyder eq. 31-4). Converges in a handful of steps for the
/// interior; the poles (`|sinφ| = 1`) are handled in closed form to keep the
/// `cos 2θ` derivative from vanishing.
fn mollweide_theta(phi: f64) -> f64 {
    let s = phi.sin();
    if (1.0 - s.abs()) < 1e-12 {
        return (PI / 2.0).copysign(s);
    }
    let target = PI * s;
    let mut theta = phi; // Snyder's suggested initial estimate.
    for _ in 0..12 {
        let delta =
            (2.0 * theta + (2.0 * theta).sin() - target) / (2.0 + 2.0 * (2.0 * theta).cos());
        theta -= delta;
        if delta.abs() < 1e-12 {
            break;
        }
    }
    theta
}

impl TargetProjection for Mollweide {
    type Prepared = MollweidePrepared;

    fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn prepare(&self) -> MollweidePrepared {
        MollweidePrepared {
            width: self.width,
            height: self.height,
            // ±360° names the same meridian as 0°, and the seam tie-break
            // reads the sign of `lon - lon0`, so a center outside [-180, 180]
            // would flip which rim a seam vertex takes. Canonicalize it first.
            lon0_rad: wrap_to_seam_span(self.lon0, 180.0) * DEG2RAD,
        }
    }
}

impl ForwardMap for MollweidePrepared {
    fn pixel_offset(&self) -> f64 {
        PIXEL_CENTER_OFFSET
    }

    fn lonlat_to_pixel(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        let phi = lat * DEG2RAD;
        // Bring longitude into the ±π the map spans; a point on the seam keeps
        // its sign, so it lands on its own rim (see `wrap_to_seam_span`).
        let dlon = wrap_to_seam_span(lon * DEG2RAD - self.lon0_rad, PI);
        let theta = mollweide_theta(phi);
        // Normalized frame: the bounding ellipse is the unit disc.
        let x = dlon * theta.cos() / PI;
        let y = theta.sin();
        // Invert `pixel_unit_coord`, north-up (y points up → row 0 at top).
        Some((
            unit_coord_to_pixel(x, self.width),
            unit_coord_to_pixel(-y, self.height),
        ))
    }

    fn seam_split(&self) -> SeamSplit {
        // `lon0_rad` is already canonicalized into ±180 (#277); the seam is at
        // its ±180. The deg→rad→deg round-trip is not bit-exact, but the
        // > 180° test has whole-degree margins.
        SeamSplit::Meridian {
            center_deg: self.lon0_rad * RAD2DEG,
        }
    }
}

impl PreparedTarget for MollweidePrepared {
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)> {
        // Pixel → normalized unit-disc frame, north-up: X ∈ [-1, 1] L→R,
        // Y ∈ [1, -1] T→B. The bounding ellipse is the unit circle here.
        let x = pixel_unit_coord(px, self.width);
        let y = -pixel_unit_coord(py, self.height);
        if x * x + y * y > 1.0 {
            return None; // Corner outside the map ellipse — background.
        }
        // Y = sinθ, so θ = asin(Y); clamp guards a rim pixel rounded past 1.
        let theta = y.clamp(-1.0, 1.0).asin();
        // φ = asin((2θ + sin2θ) / π); the bracket is in [-1, 1] analytically.
        let lat = ((2.0 * theta + (2.0 * theta).sin()) / PI)
            .clamp(-1.0, 1.0)
            .asin();
        // λ = λ0 + π·X / cosθ. At a pole cosθ → 0 and X → 0 (forced by the disc
        // bound), so the meridian is indeterminate; report the center meridian.
        let cos_theta = theta.cos();
        let lon = if cos_theta.abs() < 1e-12 {
            self.lon0_rad
        } else {
            self.lon0_rad + PI * x / cos_theta
        };
        Some((lat * RAD2DEG, lon * RAD2DEG))
    }
}

/// Robinson's tabulated parallels (Robinson 1974; reprinted as Snyder,
/// PP-1395 Table 27), every 5° of latitude from the equator to the pole.
/// `ROBINSON_X[i]` is the length of that parallel relative to the equator's
/// and `ROBINSON_Y[i]` its distance from the equator relative to the pole's.
const ROBINSON_NODES: usize = 19;

/// Latitude step between successive table nodes, in degrees.
const ROBINSON_STEP: f64 = 5.0;

const ROBINSON_X: [f64; ROBINSON_NODES] = [
    1.0000, 0.9986, 0.9954, 0.9900, 0.9822, 0.9730, 0.9600, 0.9427, 0.9216, 0.8962, 0.8679, 0.8350,
    0.7986, 0.7597, 0.7186, 0.6732, 0.6213, 0.5722, 0.5322,
];

const ROBINSON_Y: [f64; ROBINSON_NODES] = [
    0.0000, 0.0620, 0.1240, 0.1860, 0.2480, 0.3100, 0.3720, 0.4340, 0.4958, 0.5571, 0.6176, 0.6769,
    0.7346, 0.7903, 0.8435, 0.8936, 0.9394, 0.9761, 1.0000,
];

/// Snyder's scaling constants for the table: `x = 0.8487·R·X·Δλ`,
/// `y = 1.3523·R·Y` (PP-1395 §Robinson, sphere).
const ROBINSON_FX: f64 = 0.8487;
const ROBINSON_FY: f64 = 1.3523;

/// A natural cubic spline through the 19 table nodes, held as the value at
/// each knot plus the spline's second derivative there.
///
/// Robinson published the table but never the interpolant, so every
/// implementation picks one and they differ slightly between them (Aitken
/// interpolation and cubic splines are both reported in the literature). We
/// take the natural cubic spline: it reproduces the published table exactly at
/// the nodes, is C² in between, and — verified over the whole domain by test —
/// stays monotone in `Y` and inside each node bracket, so it never overshoots
/// the table and the inverse below is single-valued.
#[derive(Debug, Clone, Copy)]
struct RobinsonSpline {
    /// Tabulated value at each knot.
    v: [f64; ROBINSON_NODES],
    /// Second derivative of the spline at each knot (w.r.t. latitude in
    /// degrees), from the natural end conditions `m[0] = m[n-1] = 0`.
    m: [f64; ROBINSON_NODES],
}

impl RobinsonSpline {
    /// Fit the natural cubic spline through `v` on the uniform 5° knot grid,
    /// solving the tridiagonal system for the knot second derivatives with the
    /// Thomas algorithm.
    fn new(v: [f64; ROBINSON_NODES]) -> Self {
        let n = ROBINSON_NODES;
        let h = ROBINSON_STEP;
        let mut m = [0.0f64; ROBINSON_NODES];
        // Interior rows: m[i-1] + 4·m[i] + m[i+1] = 6·(v[i-1] - 2v[i] + v[i+1]) / h².
        // The natural end conditions fix m[0] = m[n-1] = 0, so only the n-2
        // interior unknowns are solved. `cp`/`dp` are the Thomas sweep's
        // modified super-diagonal and right-hand side.
        let mut cp = [0.0f64; ROBINSON_NODES];
        let mut dp = [0.0f64; ROBINSON_NODES];
        for i in 1..n - 1 {
            let d = 6.0 * (v[i - 1] - 2.0 * v[i] + v[i + 1]) / (h * h);
            // Sub-diagonal is 1 and the diagonal 4 on every interior row.
            let denom = 4.0 - cp[i - 1];
            cp[i] = 1.0 / denom;
            dp[i] = (d - dp[i - 1]) / denom;
        }
        for i in (1..n - 1).rev() {
            m[i] = dp[i] - cp[i] * m[i + 1];
        }
        Self { v, m }
    }

    /// Index of the node cell containing `phi` (degrees, `0..=90`), clamped to
    /// the last cell so the pole itself evaluates on `[85°, 90°]`.
    fn cell(phi: f64) -> usize {
        ((phi / ROBINSON_STEP) as usize).min(ROBINSON_NODES - 2)
    }

    /// Evaluate the spline at latitude `phi` (degrees, `0..=90`).
    fn eval(&self, phi: f64) -> f64 {
        let i = Self::cell(phi);
        let h = ROBINSON_STEP;
        let t = (phi - i as f64 * h) / h;
        let (m0, m1) = (self.m[i], self.m[i + 1]);
        let hh6 = h * h / 6.0;
        (m0 * (1.0 - t).powi(3) + m1 * t.powi(3)) * hh6
            + (self.v[i] - m0 * hh6) * (1.0 - t)
            + (self.v[i + 1] - m1 * hh6) * t
    }

    /// Derivative of the spline at latitude `phi` (per degree).
    fn deriv(&self, phi: f64) -> f64 {
        let i = Self::cell(phi);
        let h = ROBINSON_STEP;
        let t = (phi - i as f64 * h) / h;
        let (m0, m1) = (self.m[i], self.m[i + 1]);
        -m0 * h * (1.0 - t).powi(2) / 2.0
            + m1 * h * t * t / 2.0
            + (self.v[i + 1] - self.v[i]) / h
            + (m0 - m1) * h / 6.0
    }

    /// Invert a *strictly increasing* spline: the latitude in `0..=90` whose
    /// spline value is `target`. Used for the `Y` table only (`X` decreases
    /// but is never inverted — a pixel's latitude comes from `Y` alone).
    ///
    /// The knot values bracket the root, so a binary search picks the cell and
    /// Newton — safeguarded by bisection, since a bad step would otherwise
    /// leave the cell — converges to it.
    fn invert_increasing(&self, target: f64) -> f64 {
        let t = target.clamp(self.v[0], self.v[ROBINSON_NODES - 1]);
        // Cell whose knot values bracket `t` (`v` is increasing).
        let mut i = ROBINSON_NODES - 2;
        for k in 0..ROBINSON_NODES - 1 {
            if t <= self.v[k + 1] {
                i = k;
                break;
            }
        }
        let (mut lo, mut hi) = (i as f64 * ROBINSON_STEP, (i + 1) as f64 * ROBINSON_STEP);
        // Seed with the linear estimate inside the cell — already within a
        // fraction of a degree of the root for this table.
        let span = self.v[i + 1] - self.v[i];
        let mut phi = if span > 0.0 {
            lo + (t - self.v[i]) / span * ROBINSON_STEP
        } else {
            lo
        };
        for _ in 0..24 {
            let f = self.eval(phi) - t;
            if f.abs() < 1e-13 {
                break;
            }
            if f > 0.0 {
                hi = phi
            } else {
                lo = phi
            }
            let d = self.deriv(phi);
            let next = phi - f / d;
            // Keep the iterate inside the bracket; fall back to bisection when
            // Newton would jump out of it.
            phi = if d > 0.0 && next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
        }
        phi
    }
}

/// Robinson pseudocylindrical *compromise* world target centered on the
/// meridian `lon0` — neither equal-area nor conformal, shaped by eye to look
/// right, and the projection most world atlases used through the 1990s.
/// Parallels are straight lines, spaced by the table's `Y` and so drawn closer
/// together toward the poles; meridians are smooth curves; the poles are lines
/// about half the equator's length. The map body's corners are rounded, so a
/// pixel outside the body is `None` and reads as background, as the elliptical
/// and azimuthal targets already do.
///
/// Working in the *normalized* frame where the map body's bounding box is
/// `[-1, 1]²` (`X = x/(0.8487·π)`, `Y = y/1.3523` of Snyder's `R = 1`
/// coordinates), the map reduces to `X = X(φ)·Δλ/π`, `Y = Y(φ)`, with `X(φ)`
/// and `Y(φ)` interpolated from Robinson's published table (see
/// `RobinsonSpline` for the choice of interpolant).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Robinson {
    width: u32,
    height: u32,
    lon0: f64,
}

impl Robinson {
    /// Width : height of the map body, `0.8487·π : 1.3523` ≈ `1.9717 : 1`.
    /// A raster in this ratio holds the map at its true proportions.
    pub const ASPECT_RATIO: f64 = ROBINSON_FX * PI / ROBINSON_FY;

    /// Build a Robinson target centered on meridian `lon0` (any value; the
    /// inverse normalizes longitude downstream).
    pub fn new(width: u32, height: u32, lon0: f64) -> Self {
        Self {
            width,
            height,
            lon0,
        }
    }
}

/// Hoisted Robinson map: the fitted table splines, the center meridian in
/// radians, and the raster dims needed to place each pixel in the normalized
/// frame.
#[derive(Debug, Clone, Copy)]
pub struct RobinsonPrepared {
    width: u32,
    height: u32,
    lon0_rad: f64,
    x_spline: RobinsonSpline,
    y_spline: RobinsonSpline,
}

impl TargetProjection for Robinson {
    type Prepared = RobinsonPrepared;

    fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn prepare(&self) -> RobinsonPrepared {
        RobinsonPrepared {
            width: self.width,
            height: self.height,
            // ±360° names the same meridian as 0°, and the seam tie-break
            // reads the sign of `lon - lon0`, so a center outside [-180, 180]
            // would flip which rim a seam vertex takes. Canonicalize it first.
            lon0_rad: wrap_to_seam_span(self.lon0, 180.0) * DEG2RAD,
            x_spline: RobinsonSpline::new(ROBINSON_X),
            y_spline: RobinsonSpline::new(ROBINSON_Y),
        }
    }
}

impl ForwardMap for RobinsonPrepared {
    fn pixel_offset(&self) -> f64 {
        PIXEL_CENTER_OFFSET
    }

    fn lonlat_to_pixel(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        // The table is tabulated on |φ| and the map is symmetric about the
        // equator, so evaluate on the absolute latitude and re-sign `Y`.
        let abs_lat = lat.abs().min(90.0);
        // Bring longitude into the ±π the map spans; a point on the seam keeps
        // its sign, so it lands on its own rim (see `wrap_to_seam_span`).
        let dlon = wrap_to_seam_span(lon * DEG2RAD - self.lon0_rad, PI);
        // Normalized frame: the map body's bounding box is [-1, 1]².
        let x = self.x_spline.eval(abs_lat) * dlon / PI;
        let y = self.y_spline.eval(abs_lat).copysign(lat);
        Some((
            unit_coord_to_pixel(x, self.width),
            unit_coord_to_pixel(-y, self.height),
        ))
    }

    fn seam_split(&self) -> SeamSplit {
        SeamSplit::Meridian {
            center_deg: self.lon0_rad * RAD2DEG,
        }
    }
}

impl PreparedTarget for RobinsonPrepared {
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)> {
        // Pixel → normalized frame, north-up: X ∈ [-1, 1] L→R, Y ∈ [1, -1] T→B.
        let x = pixel_unit_coord(px, self.width);
        let y = -pixel_unit_coord(py, self.height);
        // Y = Y(|φ|) is strictly increasing, so the row alone fixes the
        // latitude; the sign of Y picks the hemisphere.
        let abs_lat = self.y_spline.invert_increasing(y.abs());
        let lat = abs_lat.copysign(y);
        // Δλ = π·X / X(φ). Past |Δλ| = π the pixel is beyond that parallel's
        // end — one of the rounded corners outside the map body.
        let half_width = self.x_spline.eval(abs_lat);
        if x.abs() > half_width {
            return None;
        }
        let lon = self.lon0_rad + PI * x / half_width;
        Some((lat, lon * RAD2DEG))
    }
}

/// Equal Earth polynomial coefficients (Šavrič, Patterson & Jenny 2018/2019).
const EQUAL_EARTH_A1: f64 = 1.340264;
const EQUAL_EARTH_A2: f64 = -0.081106;
const EQUAL_EARTH_A3: f64 = 0.000893;
const EQUAL_EARTH_A4: f64 = 0.003796;

/// `√3/2 = sin 60°`, the factor relating the parametric latitude `θ` to the
/// latitude: `sin θ = (√3/2)·sin φ`. Written as a literal because `sqrt` is not
/// available in a `const`; pinned against `(3.0).sqrt() / 2.0` by test.
const EQUAL_EARTH_M: f64 = 0.866_025_403_784_438_6;

/// The parametric latitude at the pole: `θ = asin(√3/2) = π/3`, exactly.
const EQUAL_EARTH_THETA_MAX: f64 = PI / 3.0;

/// `fy(θ) = θ·(A1 + A2·θ² + θ⁶·(A3 + A4·θ²))` — the projected `y` on the unit
/// sphere.
const fn equal_earth_fy(theta: f64) -> f64 {
    let t2 = theta * theta;
    let t6 = t2 * t2 * t2;
    theta * (EQUAL_EARTH_A1 + EQUAL_EARTH_A2 * t2 + t6 * (EQUAL_EARTH_A3 + EQUAL_EARTH_A4 * t2))
}

/// `fy'(θ) = A1 + 3·A2·θ² + θ⁶·(7·A3 + 9·A4·θ²)` — the derivative of `fy`,
/// which also scales `x` in the forward map.
const fn equal_earth_dfy(theta: f64) -> f64 {
    let t2 = theta * theta;
    let t6 = t2 * t2 * t2;
    EQUAL_EARTH_A1
        + 3.0 * EQUAL_EARTH_A2 * t2
        + t6 * (7.0 * EQUAL_EARTH_A3 + 9.0 * EQUAL_EARTH_A4 * t2)
}

/// Half-width of the map body: `x` at the equator (`θ = 0`) on the ±180°
/// meridian, where `fy'(0) = A1`.
const EQUAL_EARTH_X_MAX: f64 = PI / (EQUAL_EARTH_M * EQUAL_EARTH_A1);

/// Half-height of the map body: `y` at the pole.
const EQUAL_EARTH_Y_MAX: f64 = equal_earth_fy(EQUAL_EARTH_THETA_MAX);

/// Equal Earth equal-area world target centered on the meridian `lon0` — the
/// 2018 projection designed to keep areas true while looking close to Robinson
/// (which is not equal-area), now the usual choice for a global thematic map.
/// Like Robinson the map body has rounded corners, so a pixel outside it is
/// `None` and reads as background.
///
/// Working in the *normalized* frame where the map body's bounding box is
/// `[-1, 1]²`, the forward map on the unit sphere (Šavrič, Patterson & Jenny,
/// sphere case `β = φ`, `R_A = R = 1`) is
/// `sin θ = (√3/2)·sin φ`, `x = Δλ·cos θ / ((√3/2)·fy'(θ))`, `y = fy(θ)`,
/// with `fy` the published quartic-in-`θ²` polynomial, then divided through by
/// the half-extents `EQUAL_EARTH_X_MAX` / `EQUAL_EARTH_Y_MAX`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqualEarth {
    width: u32,
    height: u32,
    lon0: f64,
}

impl EqualEarth {
    /// Width : height of the map body ≈ `2.0546 : 1` (a touch wider than
    /// Mollweide's exact 2:1). A raster in this ratio holds the map at its true
    /// proportions.
    pub const ASPECT_RATIO: f64 = EQUAL_EARTH_X_MAX / EQUAL_EARTH_Y_MAX;

    /// Build an Equal Earth target centered on meridian `lon0` (any value; the
    /// inverse normalizes longitude downstream).
    pub fn new(width: u32, height: u32, lon0: f64) -> Self {
        Self {
            width,
            height,
            lon0,
        }
    }
}

/// Hoisted Equal Earth map: the center meridian in radians plus the raster
/// dims needed to place each pixel in the normalized frame.
#[derive(Debug, Clone, Copy)]
pub struct EqualEarthPrepared {
    width: u32,
    height: u32,
    lon0_rad: f64,
}

/// Solve `fy(θ) = y` for the Equal Earth parametric latitude `θ` by Newton's
/// method, seeded at `θ₀ = y` as the authors suggest. `fy` is strictly
/// increasing on the domain (`fy' ≥ fy'(θ_max) > 0`), so the iteration is
/// well-conditioned everywhere including the poles.
fn equal_earth_theta(y: f64) -> f64 {
    let mut theta = y;
    for _ in 0..12 {
        let delta = (equal_earth_fy(theta) - y) / equal_earth_dfy(theta);
        theta -= delta;
        if delta.abs() < 1e-12 {
            break;
        }
    }
    theta
}

impl TargetProjection for EqualEarth {
    type Prepared = EqualEarthPrepared;

    fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn prepare(&self) -> EqualEarthPrepared {
        EqualEarthPrepared {
            width: self.width,
            height: self.height,
            // ±360° names the same meridian as 0°, and the seam tie-break
            // reads the sign of `lon - lon0`, so a center outside [-180, 180]
            // would flip which rim a seam vertex takes. Canonicalize it first.
            lon0_rad: wrap_to_seam_span(self.lon0, 180.0) * DEG2RAD,
        }
    }
}

impl ForwardMap for EqualEarthPrepared {
    fn pixel_offset(&self) -> f64 {
        PIXEL_CENTER_OFFSET
    }

    fn lonlat_to_pixel(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        let phi = lat * DEG2RAD;
        // Bring longitude into the ±π the map spans; a point on the seam keeps
        // its sign, so it lands on its own rim (see `wrap_to_seam_span`).
        let dlon = wrap_to_seam_span(lon * DEG2RAD - self.lon0_rad, PI);
        // sin θ = (√3/2)·sin φ; the clamp guards |sin φ| rounded past 1.
        let theta = (EQUAL_EARTH_M * phi.sin()).clamp(-1.0, 1.0).asin();
        let x = dlon * theta.cos() / (EQUAL_EARTH_M * equal_earth_dfy(theta));
        let y = equal_earth_fy(theta);
        // Normalized frame: divide through by the half-extents.
        Some((
            unit_coord_to_pixel(x / EQUAL_EARTH_X_MAX, self.width),
            unit_coord_to_pixel(-y / EQUAL_EARTH_Y_MAX, self.height),
        ))
    }

    fn seam_split(&self) -> SeamSplit {
        SeamSplit::Meridian {
            center_deg: self.lon0_rad * RAD2DEG,
        }
    }
}

impl PreparedTarget for EqualEarthPrepared {
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)> {
        // Pixel → normalized frame, north-up: X ∈ [-1, 1] L→R, Y ∈ [1, -1] T→B.
        let x = pixel_unit_coord(px, self.width) * EQUAL_EARTH_X_MAX;
        let y = -pixel_unit_coord(py, self.height) * EQUAL_EARTH_Y_MAX;
        let theta = equal_earth_theta(y);
        // φ = asin(sin θ / (√3/2)); the clamp guards the pole rounding past 1.
        let lat = (theta.sin() / EQUAL_EARTH_M).clamp(-1.0, 1.0).asin();
        // Δλ = (√3/2)·x·fy'(θ) / cos θ. cos θ ≥ cos 60° = ½, so no singularity
        // at the poles — unlike Mollweide, Equal Earth's pole is a line.
        let dlon = EQUAL_EARTH_M * x * equal_earth_dfy(theta) / theta.cos();
        if dlon.abs() > PI {
            return None; // Beyond the parallel's end — outside the map body.
        }
        Some((lat * RAD2DEG, (self.lon0_rad + dlon) * RAD2DEG))
    }
}

/// Per-pixel step that spreads `span` evenly across `n` pixels (`span /
/// (n - 1)`). A single-pixel axis collapses to a zero step rather than
/// dividing by zero.
///
/// This is the **node** convention: the first and last pixels sit on the two
/// ends of the span. That is what a latitude axis wants — row 0 at `lat_max`
/// and the last row at `lat_min`, so both poles are sampled. A longitude axis
/// spanning the whole circle wants [`lon_span_step`] instead.
fn span_step(span: f64, n: u32) -> f64 {
    if n <= 1 { 0.0 } else { span / (n as f64 - 1.0) }
}

/// The `k`th of `n` positions stepping `step` from `first`, with the last one
/// `last` itself.
///
/// The box targets put their first and last pixel on the window's edges, and
/// a grid whose outer points are those edges is located with an exact test
/// against them (the lat/lon, Gaussian and Mercator inverses). `first +
/// (n - 1) · step` can miss `last` by an ulp, and on the wrong side that
/// pixel lands off the grid: the edge row or column of the raster drew
/// blank, and a strip drawn one pixel row to each of its rows lost a whole
/// row (#2793). The positions between keep `first + k · step`, so no
/// interior pixel moves.
fn pinned_step(first: f64, last: f64, step: f64, k: u32, n: u32) -> f64 {
    if k > 0 && n.checked_sub(1) == Some(k) {
        last
    } else {
        first + k as f64 * step
    }
}

/// Longitude of pixel column `px` of `n` on a lat/lon-box target. A window
/// short of a full turn has its last column on `lon_max` ([`pinned_step`]);
/// a full turn steps `360 / n` and never reaches `lon_max`, which is
/// `lon_min` again.
fn box_column_lon(lon_min: f64, lon_max: f64, d_lon: f64, full_turn: bool, px: u32, n: u32) -> f64 {
    if full_turn {
        lon_min + px as f64 * d_lon
    } else {
        pinned_step(lon_min, lon_max, d_lon, px, n)
    }
}

/// How close a longitude span must be to a full turn to be treated as one.
/// The global windows this fires on are built from the literal `360.0` in
/// [`LonLatBox::widened_to_full_turn`], so no slack beyond float noise is
/// wanted: a window deliberately one cell short of the circle must keep the
/// node convention.
const FULL_TURN_EPS_DEG: f64 = 1e-9;

/// Per-pixel step along a longitude axis.
///
/// A full-circle window is **periodic**, not an interval: its two ends are the
/// same meridian. Spreading `n` pixels across it with [`span_step`] puts the
/// last pixel back on the first (`0°` and `360°` both sampled), which spends a
/// column re-drawing the prime meridian and places every other column
/// `n / (n - 1)` too far east. At 1440 columns that is a quarter of a degree
/// at the eastern edge and invisible; on a HEALPix `Nside 4` field resampled
/// to 26 columns it is nearly 14°, and the coastline overlay — which maps
/// `360°` onto the raster's own width — visibly stops a whole column short of
/// the image.
///
/// So a full turn tiles as `span / n`: `n` pixels covering the circle exactly
/// once, the last at `lon_min + 360 - 360/n`, no duplicate. The seam gap
/// between the source's last column and its first is still painted, which is
/// why the window is widened to a full turn in the first place — the periodic
/// sampler fills it.
///
/// Anything short of a full turn is an ordinary interval and keeps the node
/// convention, so a manual lat/lon box still reaches both of its edges.
fn lon_step(span: f64, n: u32, periodic: bool) -> f64 {
    if n == 0 {
        return 0.0;
    }
    if tiles_full_turn(span, periodic) {
        span / n as f64
    } else {
        span_step(span, n)
    }
}

/// Whether a longitude axis tiles the circle (`span / n`) rather than spanning
/// an interval. Both conditions: a periodic source viewed through a manual
/// sub-window (say lon 10..30) is an ordinary interval and must reach both its
/// edges.
fn tiles_full_turn(span: f64, periodic: bool) -> bool {
    periodic && (span.abs() - 360.0).abs() < FULL_TURN_EPS_DEG
}

/// A lat/lon box's seam rule. The seam is at `lon_mid ± 180`, exactly what
/// `lon_to_px` wraps about ([`lon_wrap_center`]).
///
/// A full turn is one period of the circle: its raw x runs over
/// `[-0.5, n - 0.5)`, linear in longitude at `n` pixels a turn, so a jump of
/// more than half the width is a jump of more than 180° (the geographic test,
/// in pixels), and the two side edges, drawn at `0` and `n`, are one meridian.
/// It answers [`SeamSplit::PixelWrap`], so a line that crosses the seam is
/// carried to both edges (#1470). A window short of a full turn has two
/// different meridians for edges and keeps the geographic test, which never
/// looks at pixels; `lon_mid` is used verbatim (it may exceed 360 for a
/// shifted window; the test only cares about differences).
fn box_seam(full_turn: bool, lon_mid: f64) -> SeamSplit {
    if full_turn {
        SeamSplit::PixelWrap
    } else {
        SeamSplit::Meridian {
            center_deg: lon_mid,
        }
    }
}

/// The longitude a box target's forward map wraps about, and its seam test
/// splits at 180° from: the middle of what the picture shows.
///
/// An interval window ([`span_step`]) is drawn from half a pixel west of its
/// west edge to half a pixel east of its east edge, so its middle is the
/// window's. A full turn ([`lon_step`]'s periodic `span / n`) paints column 0
/// from `lon_min` half a step west to half a step east, so the picture runs
/// from `lon_min - d_lon / 2` round to the same meridian, and its middle is
/// half a step west of the window's. Wrapping about the window's middle put a
/// point just west of `lon_min`, which column 0 shows, a raster's width away
/// on the far right (#1470). Only the forward map reads this; the warp
/// samples `lon_min + px * d_lon` whatever it is.
fn lon_wrap_center(lon_min: f64, lon_max: f64, n: u32, periodic: bool) -> f64 {
    let span = lon_max - lon_min;
    let middle = (lon_min + lon_max) / 2.0;
    if tiles_full_turn(span, periodic) {
        middle - lon_step(span, n, periodic) / 2.0
    } else {
        middle
    }
}

/// Map a pixel index to a `[-1, 1]` coordinate across `n` pixels, north/
/// west-up. A single-pixel axis collapses to its center (`0.0`) rather
/// than dividing by zero.
fn pixel_unit_coord(px: u32, n: u32) -> f64 {
    if n <= 1 {
        0.0
    } else {
        (px as f64 / (n as f64 - 1.0)) * 2.0 - 1.0
    }
}

/// Inverse of [`pixel_unit_coord`]: a `[-1, 1]` unit coordinate back to a
/// fractional pixel index across `n` pixels. A single-pixel axis collapses
/// to pixel `0`.
fn unit_coord_to_pixel(u: f64, n: u32) -> f64 {
    if n <= 1 {
        0.0
    } else {
        (u + 1.0) / 2.0 * (n as f64 - 1.0)
    }
}

/// Fractional pixel-x for a longitude in a `lon_min`-anchored linear window
/// whose center longitude is `lon_mid`. The longitude is shifted by whichever
/// multiple of 360° puts it nearest `lon_mid`, so a vertex just *outside* an
/// edge of a sub-global window projects to a pixel just past that edge
/// (continuous, possibly negative or `> width`) instead of wrapping to the far
/// side of the window and tripping the overlay's antimeridian-seam split.
///
/// A point ~180° from `lon_mid` still lands ~half the window-width away, so a
/// genuine seam crossing (a polyline jumping the antimeridian opposite the
/// window) keeps its large pixel jump and is split as before. A full-globe
/// window (`lon_max - lon_min == 360`) reduces to the obvious linear map. A
/// zero-width window collapses to pixel `0`.
fn lon_to_px(lon: f64, lon_min: f64, lon_mid: f64, d_lon: f64) -> f64 {
    if d_lon == 0.0 {
        return 0.0;
    }
    let centered = lon - lon_mid;
    let nearest = wrap_to_seam_span(centered, 180.0);
    (lon_mid + nearest - lon_min) / d_lon
}

/// Pull a value from the source grid at fractional `(i, j)` using the
/// selected resampling method. Returns `None` when the requested sample
/// (or any of its bilinear neighbors) is bitmap-masked.
fn sample_source(source: &SourceGrid<'_>, idx: GridIndex, method: Resampling) -> Option<f64> {
    sample_at(Lattice::of(source), source.sample, idx, method)
}

/// The cell a nearest-neighbor sample at `idx` reads: [`sample_source`]'s
/// rounding, which a [`WarpPlan`] resolves once and keeps.
fn nearest_cell(lattice: Lattice, idx: GridIndex) -> (usize, usize) {
    let ni = lattice.ni as i64;
    let nj = lattice.nj as i64;
    // A periodic grid wraps the column index (a seam-gap sample past
    // `ni - 1` rounds to `ni`, which is column 0 again); a bounded
    // grid clamps to the edge column.
    let i = if lattice.periodic_i {
        idx.i.round().rem_euclid(ni as f64) as usize
    } else {
        idx.i.round().clamp(0.0, (ni - 1) as f64) as usize
    };
    let j = idx.j.round().clamp(0.0, (nj - 1) as f64) as usize;
    (i, j)
}

/// [`sample_source`] over a grid's shape and its values, apart: what a
/// [`WarpPlan`] samples with, holding no inverse map.
fn sample_at(
    lattice: Lattice,
    sample: Sample<'_>,
    idx: GridIndex,
    method: Resampling,
) -> Option<f64> {
    let ni = lattice.ni as i64;
    let nj = lattice.nj as i64;
    match method {
        Resampling::Nearest => {
            let (i, j) = nearest_cell(lattice, idx);
            sample(i, j)
        }
        Resampling::Bilinear => {
            // Floor + clamp the lower corner. The upper corner saturates
            // at the source-grid edge — letting `i1` exceed `ni - 1` would
            // mask the right column, and the same for `j1` and the bottom
            // row, producing a 1-pixel transparent border. At the edge
            // `fi` (or `fj`) is 0 anyway so the saturated column
            // contributes nothing to the weighted sum.
            //
            // On a periodic grid the columns wrap instead: `i0` reduces
            // modulo `ni` (a seam-gap index sits in `(ni - 1, ni)`) and the
            // eastern neighbor of the last column is column 0, so the seam
            // interpolates between the last and first columns.
            //
            // Off-grid points (negative or far past the edge) should
            // already be `None` from the inverse map; the clamp here is
            // defensive against accumulated float error pushing `idx.i`
            // a hair past `ni - 1`.
            let i0_f = idx.i.floor();
            let j0_f = idx.j.floor();
            let i0 = if lattice.periodic_i {
                i0_f.rem_euclid(ni as f64) as i64
            } else {
                i0_f as i64
            };
            let j0 = j0_f as i64;
            if i0 < 0 || j0 < 0 || i0 >= ni || j0 >= nj {
                return None;
            }
            // `ni` and `nj` come from `u32` fields, and the guard above pinned
            // `i0`/`j0` to `0..ni` / `0..nj`, so these fit `usize` on a 32-bit
            // target as much as on a 64-bit one.
            let i0u = i0 as usize;
            let j0u = j0 as usize;
            let i1 = if lattice.periodic_i {
                (i0u + 1) % ni as usize
            } else {
                i0u.saturating_add(1).min((ni as usize).saturating_sub(1))
            };
            let j1 = j0u.saturating_add(1).min((nj as usize).saturating_sub(1));
            let v00 = sample(i0u, j0u)?;
            let v01 = sample(i1, j0u)?;
            let v10 = sample(i0u, j1)?;
            let v11 = sample(i1, j1)?;
            let fi = idx.i - i0_f;
            let fj = idx.j - j0_f;
            let w00 = (1.0 - fi) * (1.0 - fj);
            let w01 = fi * (1.0 - fj);
            let w10 = (1.0 - fi) * fj;
            let w11 = fi * fj;
            Some(v00 * w00 + v01 * w01 + v10 * w10 + v11 * w11)
        }
    }
}

#[cfg(test)]
mod tests {
    // `ALL` is a slice: a count in its type would make a new variant a
    // breaking change (#2082). The bound is on the exact type, so an
    // array, which `&[T]` would accept by coercion, fails to compile.
    const _: () = {
        trait Slice {}
        impl<E> Slice for &'static [E] {}
        const fn pin<S: Slice + Copy>(_: S) {}
        pin(Resampling::ALL);
    };

    use super::*;
    use crate::projection::{LatLonParams, latlon_inverse};

    /// The names a render caption has always shown.
    #[test]
    fn each_method_has_its_caption_name() {
        assert_eq!(Resampling::Nearest.as_str(), "nearest");
        assert_eq!(Resampling::Bilinear.as_str(), "bilinear");
    }

    /// Each name parses back, and a near miss is refused with it (#1075).
    #[test]
    fn each_method_parses_from_its_name() {
        for r in Resampling::ALL.iter().copied() {
            assert_eq!(r.as_str().parse::<Resampling>(), Ok(r));
        }
        let e = "Bilinear"
            .parse::<Resampling>()
            .expect_err("exact names only");
        assert_eq!(e.suggestion(), Some("bilinear"));
        assert_eq!(e.what(), "resampling");
    }

    /// Build a source grid whose value at `(i, j)` is `j * 100 + i` — the
    /// pattern makes warp behavior transparent to inspect.
    fn indexed_latlon_source(
        p: LatLonParams,
    ) -> (LatLonParams, impl Fn(usize, usize) -> Option<f64>) {
        let cell = move |i: usize, j: usize| Some((j * 100 + i) as f64);
        (p, cell)
    }

    /// Build a `SourceGrid` whose lifetime can outlive the call. The
    /// inverse closure captures `p` by move, then `Box::leak` extends
    /// its lifetime to `'static` — leaks one closure per call (a few
    /// dozen bytes) which the process reclaims on exit. Acceptable for
    /// test helpers; production callers (`fieldglass`'s `render.rs` and
    /// `session.rs`) build the closure on the stack and never leak.
    fn make_source<'a, F: Fn(usize, usize) -> Option<f64> + Sync + 'a>(
        p: &'a LatLonParams,
        sample: &'a F,
    ) -> SourceGrid<'a> {
        let ni = p.ni;
        let nj = p.nj;
        // The same answer the render path asks for, asked the same way (#571).
        let periodic_i = crate::GridGeometry::LatLon(*p).is_periodic_x();
        let inverse = move |lat: f64, lon: f64| latlon_inverse(p, lat, lon);
        let inverse_ref: &'a dyn Fn(f64, f64) -> Option<GridIndex> = Box::leak(Box::new(inverse));
        SourceGrid {
            ni,
            nj,
            sample,
            inverse_at: inverse_ref,
            periodic_i,
            resampling: GridResampling::Any,
        }
    }

    fn near(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() < tol
    }

    /// A 4-column global grid: 90° step, columns at 0/90/180/270, so one more
    /// step past the last column wraps to the first (span 270° + 90° = 360°).
    fn global_latlon_params() -> LatLonParams {
        LatLonParams {
            ni: 4,
            nj: 5,
            lat_first: 50.0,
            lon_first: 0.0,
            lat_last: 10.0,
            lon_last: 270.0,
        }
    }

    #[test]
    fn periodic_nearest_wraps_the_seam_column() {
        let (p, cell) = indexed_latlon_source(global_latlon_params());
        let source = make_source(&p, &cell);
        assert!(source.periodic_i, "4×90° grid is global");
        // A seam-gap index past the midpoint rounds to `ni`, which is column
        // 0 again on a periodic grid (a bounded grid would clamp to `ni - 1`).
        let v = sample_source(&source, GridIndex { i: 3.8, j: 0.0 }, Resampling::Nearest);
        assert_eq!(v, Some(0.0));
        // The western half of the gap stays nearest to the last column.
        let v = sample_source(&source, GridIndex { i: 3.4, j: 0.0 }, Resampling::Nearest);
        assert_eq!(v, Some(3.0));
    }

    #[test]
    fn periodic_bilinear_interpolates_across_the_seam() {
        let (p, cell) = indexed_latlon_source(global_latlon_params());
        let source = make_source(&p, &cell);
        // Halfway through the seam gap blends the last column (value 3) and
        // the wrapped first column (value 0) equally.
        let v = sample_source(&source, GridIndex { i: 3.5, j: 0.0 }, Resampling::Bilinear)
            .expect("seam sample");
        assert!(near(v, 1.5, 1e-12), "got {v}");
    }

    #[test]
    fn global_grid_warps_with_no_seam_hole() {
        // The bug this guards: a global grid's seam gap (here the 90° between
        // column 3 at 270° and the wrap of column 0 at 360°) rendered masked,
        // a transparent line at the wrap meridian in every full-globe target.
        // With periodic sampling the full 0..360° window paints wall to wall.
        let (p, cell) = indexed_latlon_source(global_latlon_params());
        let source = make_source(&p, &cell);
        let target = TargetRaster {
            width: 16,
            height: 5,
            lat_max: 50.0,
            lat_min: 10.0,
            lon_min: 0.0,
            lon_max: 360.0,
            lon_periodic: false,
        };
        for method in [Resampling::Nearest, Resampling::Bilinear] {
            let out = warp_to_equirectangular(&source, &target, method);
            let holes = out.mask.iter().filter(|&&m| m == 0).count();
            assert_eq!(holes, 0, "{method:?}: {holes} masked pixels in seam");
        }
    }

    #[test]
    fn bounded_grid_still_clamps_at_the_east_edge() {
        // Regional grid (40° span + 10° step ≠ 360°): not periodic, so both
        // resamplers saturate at the last column instead of wrapping.
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 5,
            nj: 5,
            lat_first: 50.0,
            lon_first: 100.0,
            lat_last: 10.0,
            lon_last: 140.0,
        });
        let source = make_source(&p, &cell);
        assert!(!source.periodic_i);
        let v = sample_source(&source, GridIndex { i: 4.4, j: 0.0 }, Resampling::Nearest);
        assert_eq!(v, Some(4.0));
        let v = sample_source(&source, GridIndex { i: 4.0, j: 0.0 }, Resampling::Bilinear);
        assert_eq!(v, Some(4.0));
    }

    #[test]
    fn identity_warp_passes_through_indexed_values() {
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 5,
            nj: 5,
            lat_first: 50.0,
            lon_first: 100.0,
            lat_last: 10.0,
            lon_last: 140.0,
        });
        let source = make_source(&p, &cell);
        let target = TargetRaster {
            width: 5,
            height: 5,
            lat_max: 50.0,
            lat_min: 10.0,
            lon_min: 100.0,
            lon_max: 140.0,
            lon_periodic: false,
        };
        let out = warp_to_equirectangular(&source, &target, Resampling::Nearest);
        assert_eq!(out.width, 5);
        assert_eq!(out.height, 5);
        for j in 0..5 {
            for i in 0..5 {
                let k = j * 5 + i;
                assert_eq!(out.mask[k], 1, "pixel ({i},{j}) should be present");
                assert!(
                    near(out.values[k], (j * 100 + i) as f64, 1e-9),
                    "pixel ({i},{j}) value mismatch"
                );
            }
        }
    }

    #[test]
    fn out_of_coverage_pixels_mask_cleanly() {
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 5,
            nj: 5,
            lat_first: 50.0,
            lon_first: 100.0,
            lat_last: 10.0,
            lon_last: 140.0,
        });
        let source = make_source(&p, &cell);
        let target = TargetRaster {
            width: 9,
            height: 9,
            lat_max: 80.0,
            lat_min: -20.0,
            lon_min: 60.0,
            lon_max: 180.0,
            lon_periodic: false,
        };
        let out = warp_to_equirectangular(&source, &target, Resampling::Nearest);
        assert_eq!(out.mask[0], 0, "top-left should be off-grid");
        let present = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(present > 0 && present < out.mask.len());
    }

    #[test]
    fn bilinear_interpolates_midpoints() {
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 5,
            nj: 5,
            lat_first: 50.0,
            lon_first: 100.0,
            lat_last: 10.0,
            lon_last: 140.0,
        });
        let source = make_source(&p, &cell);
        let target = TargetRaster {
            width: 9,
            height: 9,
            lat_max: 50.0,
            lat_min: 10.0,
            lon_min: 100.0,
            lon_max: 140.0,
            lon_periodic: false,
        };
        let out = warp_to_equirectangular(&source, &target, Resampling::Bilinear);
        // Pixel (1, 0) at lat=50, lon=105 sits halfway between source
        // cells (0,0)=0 and (1,0)=1 → expected 0.5.
        assert!(near(out.values[1], 0.5, 1e-6));
        // Pixel (0, 1) at lat=45, lon=100 sits halfway between (0,0)=0
        // and (0,1)=100 → expected 50.
        assert!(near(out.values[9], 50.0, 1e-6));
    }

    #[test]
    fn bilinear_renders_source_right_and_bottom_edges() {
        // Regression: an earlier bilinear path rejected pixels whose
        // floor-corner sat on the last source column/row because the
        // 4-neighbor stencil would have walked off the grid. The fix
        // saturates the upper neighbor at `ni-1`/`nj-1` — fi/fj are 0
        // at the edge so the saturated column contributes nothing.
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 4,
            nj: 4,
            lat_first: 30.0,
            lon_first: 0.0,
            lat_last: 0.0,
            lon_last: 30.0,
        });
        let source = make_source(&p, &cell);
        // Target identical to source extents: the rightmost column at
        // x = 3 and bottom row at y = 3 must both render present.
        let out = warp_to_equirectangular(
            &source,
            &TargetRaster {
                width: 4,
                height: 4,
                lat_max: 30.0,
                lat_min: 0.0,
                lon_min: 0.0,
                lon_max: 30.0,
                lon_periodic: false,
            },
            Resampling::Bilinear,
        );
        for j in 0..4 {
            let right = (j * 4 + 3) as usize;
            assert_eq!(out.mask[right], 1, "right-edge pixel j={j} masked");
        }
        for i in 0..4 {
            let bottom = (3 * 4 + i) as usize;
            assert_eq!(out.mask[bottom], 1, "bottom-edge pixel i={i} masked");
        }
        // Corner value should equal the source corner exactly.
        assert!(
            near(out.values[15], 303.0, 1e-9),
            "BR corner = src[3][3]=303"
        );
    }

    #[test]
    fn bilinear_masks_when_neighbor_is_masked() {
        let p = LatLonParams {
            ni: 4,
            nj: 4,
            lat_first: 3.0,
            lon_first: 0.0,
            lat_last: 0.0,
            lon_last: 3.0,
        };
        let mask_at_1_1 = |i: usize, j: usize| if i == 1 && j == 1 { None } else { Some(1.0) };
        let source = make_source(&p, &mask_at_1_1);
        let target = TargetRaster {
            width: 7,
            height: 7,
            lat_max: 3.0,
            lat_min: 0.0,
            lon_min: 0.0,
            lon_max: 3.0,
            lon_periodic: false,
        };
        let out = warp_to_equirectangular(&source, &target, Resampling::Bilinear);
        // The stencil at (px=3, py=3) — lat=1.5, lon=1.5 — touches the
        // masked source cell (1,1) and should mask the output.
        assert_eq!(out.mask[3 * 7 + 3], 0);
    }

    #[test]
    fn single_row_or_column_targets_render_without_panic() {
        // width == 1 / height == 1 exercise the dLat / dLon zero-spacing
        // branches that the multi-pixel cases skip.
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 5,
            nj: 5,
            lat_first: 50.0,
            lon_first: 100.0,
            lat_last: 10.0,
            lon_last: 140.0,
        });
        let source = make_source(&p, &cell);
        let single_row = warp_to_equirectangular(
            &source,
            &TargetRaster {
                width: 4,
                height: 1,
                lat_max: 30.0,
                lat_min: 30.0,
                lon_min: 100.0,
                lon_max: 140.0,
                lon_periodic: false,
            },
            Resampling::Nearest,
        );
        assert_eq!(single_row.height, 1);
        assert!(single_row.mask.contains(&1));
        let single_col = warp_to_equirectangular(
            &source,
            &TargetRaster {
                width: 1,
                height: 4,
                lat_max: 50.0,
                lat_min: 10.0,
                lon_min: 120.0,
                lon_max: 120.0,
                lon_periodic: false,
            },
            Resampling::Nearest,
        );
        assert_eq!(single_col.width, 1);
        assert!(single_col.mask.contains(&1));
    }

    #[test]
    fn mercator_y_round_trips_latitude() {
        for lat in [-80.0, -45.0, 0.0, 30.0, 60.0, 85.0] {
            let back = mercator_lat(mercator_y(lat));
            assert!(near(back, lat, 1e-9), "lat {lat} → {back}");
        }
        // Equator maps to Y = 0.
        assert!(near(mercator_y(0.0), 0.0, 1e-12));
    }

    /// The ratio a Web Mercator raster keeps square ground pixels at (#2664),
    /// against values worked from EPSG:3857's `y = ln(tan(π/4 + φ/2))`
    /// outside this crate.
    #[test]
    fn web_mercator_aspect_ratio_is_its_extent_on_the_map() {
        let ratio = |lat_min, lat_max, lon_min, lon_max| {
            WebMercator::new(0, 0, lat_min, lat_max, lon_min, lon_max, false).aspect_ratio()
        };
        let at_50n = ratio(50.0, 51.0, 10.0, 11.5).expect("proportions");
        assert!(near(at_50n, 0.954_069_575_897, 1e-9), "{at_50n}");
        let band = ratio(50.0, 70.0, 0.0, 20.0).expect("proportions");
        assert!(near(band, 0.481_648_199_512, 1e-9), "{band}");
        // Clamped to the cutoff, the whole world is the square web map.
        let world = ratio(-90.0, 90.0, -180.0, 180.0).expect("proportions");
        assert!(near(world, 1.0, 1e-12), "{world}");
        // No proportions: a band that clamps to one edge, no longitude
        // span, a corner that is not finite.
        assert_eq!(ratio(86.0, 89.0, 0.0, 10.0), None);
        assert_eq!(ratio(10.0, 20.0, 5.0, 5.0), None);
        assert_eq!(ratio(10.0, f64::NAN, 0.0, 10.0), None);
        assert_eq!(ratio(10.0, 20.0, 0.0, f64::INFINITY), None);
        // Both edges the wrong way round make a positive quotient, not a
        // window.
        assert_eq!(ratio(20.0, 10.0, 5.0, 0.0), None);
        assert_eq!(ratio(10.0, 20.0, f64::NAN, 10.0), None);
        // An infinite latitude is clamped to the cutoff first, so it is a
        // window: 10°N to the cutoff over 10°, and the whole band.
        let to_cutoff = ratio(10.0, f64::INFINITY, 0.0, 10.0).expect("clamped");
        let at_cutoff = ratio(10.0, WEB_MERCATOR_MAX_LAT, 0.0, 10.0).expect("proportions");
        assert!(near(to_cutoff, at_cutoff, 1e-12), "{to_cutoff}");
        assert!(near(to_cutoff, 0.058_8, 1e-3), "{to_cutoff}");
        let band = ratio(f64::NEG_INFINITY, f64::INFINITY, -180.0, 180.0).expect("clamped");
        assert!(near(band, 1.0, 1e-12), "{band}");
    }

    #[test]
    fn web_mercator_clamps_latitude_band() {
        // Poles are outside Web Mercator's domain — `new` must pull the
        // extent into the valid band rather than producing infinite Y.
        let t = WebMercator::new(4, 4, -90.0, 90.0, -180.0, 180.0, false);
        let LonLatBox {
            lat_min, lat_max, ..
        } = t.extent();
        assert!(lat_max < 85.06 && lat_max > 85.05, "clamped max {lat_max}");
        assert!(
            lat_min > -85.06 && lat_min < -85.05,
            "clamped min {lat_min}"
        );
        // Every pixel must produce a finite (lat, lon).
        for py in 0..4 {
            for px in 0..4 {
                let (lat, lon) = t.pixel_to_lonlat(px, py).expect("in domain");
                assert!(lat.is_finite() && lon.is_finite());
            }
        }
    }

    #[test]
    fn web_mercator_rows_bunch_toward_poles() {
        // For a symmetric band the center row sits at the equator and the
        // latitude step grows away from it — the defining property of
        // Mercator vs equirectangular's constant step.
        let t = WebMercator::new(1, 5, -80.0, 80.0, 0.0, 0.0, false);
        let lats: Vec<f64> = (0..5)
            .map(|py| t.pixel_to_lonlat(0, py).unwrap().0)
            .collect();
        assert!(
            near(lats[2], 0.0, 1e-9),
            "center row at equator, got {}",
            lats[2]
        );
        // Top edge is north (row 0 = lat_max).
        assert!(lats[0] > lats[4], "row 0 should be the northern edge");
        // A fixed pixel step covers *less* latitude near the poles — that
        // pole-ward stretch is exactly why Mercator inflates polar areas.
        let outer = lats[0] - lats[1];
        let inner = lats[1] - lats[2];
        assert!(
            outer < inner,
            "pole-ward step {outer} should be smaller than equator step {inner}"
        );
    }

    #[test]
    fn web_mercator_warps_indexed_source() {
        // A Mercator target spanning the source's lat/lon box should sample
        // the source everywhere it overlaps and produce a non-empty mask.
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 5,
            nj: 5,
            lat_first: 60.0,
            lon_first: -20.0,
            lat_last: -60.0,
            lon_last: 20.0,
        });
        let source = make_source(&p, &cell);
        let target = WebMercator::new(16, 16, -60.0, 60.0, -20.0, 20.0, false);
        let out = warp(&source, &target, Resampling::Bilinear);
        assert_eq!(out.width, 16);
        assert_eq!(out.height, 16);
        let present = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(present > 0, "mercator warp produced an empty mask");
        // Corners of the box are at the source corners → present.
        assert_eq!(out.mask[0], 1, "top-left present");
    }

    #[test]
    fn orthographic_center_pixel_is_projection_center() {
        // Odd dims so a pixel lands exactly on the disc center.
        let t = Orthographic::new(5, 5, 30.0, -45.0);
        let (lat, lon) = t.pixel_to_lonlat(2, 2).expect("center on disc");
        assert!(near(lat, 30.0, 1e-9), "center lat {lat}");
        assert!(near(lon, -45.0, 1e-9), "center lon {lon}");
    }

    #[test]
    fn orthographic_new_clamps_center_latitude() {
        // An out-of-range center latitude is pulled to the pole rather than
        // feeding a nonsensical value into the center trig. Center pixel of an
        // odd raster sits exactly at the (clamped) center.
        let t = Orthographic::new(3, 3, 120.0, 10.0);
        let (lat, _) = t.pixel_to_lonlat(1, 1).expect("center");
        assert!(near(lat, 90.0, 1e-9), "clamped center lat {lat}");
    }

    #[test]
    fn orthographic_corners_are_off_disc() {
        // The square's corners sit at radius √2 > 1 — the back of the globe.
        let t = Orthographic::new(8, 8, 0.0, 0.0);
        assert!(t.pixel_to_lonlat(0, 0).is_none(), "TL corner off-disc");
        assert!(t.pixel_to_lonlat(7, 7).is_none(), "BR corner off-disc");
        // An interior pixel near the disc center is on the globe.
        assert!(
            t.pixel_to_lonlat(3, 3).is_some(),
            "near-center pixel on disc"
        );
    }

    #[test]
    fn orthographic_inverse_never_yields_nan_at_the_rim() {
        // The inverse latitude is asin() of a bracket that is analytically
        // sin(latitude) ∈ [-1, 1]; a rim pixel whose rounding pushes it one
        // ULP past 1.0 would otherwise NaN. Sweep every pixel across a range
        // of center latitudes and assert all on-disc results stay finite.
        for &lat0 in &[0.0, 12.5, 23.5, 45.0, 60.0, 84.0, 89.0, 90.0, -67.0, -89.0] {
            for &n in &[15, 16, 31, 64, 257] {
                let t = Orthographic::new(n, n, lat0, 0.0);
                for py in 0..n {
                    for px in 0..n {
                        if let Some((lat, lon)) = t.pixel_to_lonlat(px, py) {
                            assert!(
                                lat.is_finite() && lon.is_finite(),
                                "NaN at ({px},{py}) n={n} lat0={lat0}: ({lat}, {lon})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn orthographic_round_trips_visible_hemisphere() {
        // Forward-project a few points on the visible hemisphere into the
        // unit disc, convert to the nearest pixel of a fine raster, and
        // confirm the inverse lands back near the original (lat, lon).
        let t = Orthographic::new(1001, 1001, 40.0, 10.0);
        let (w, h) = t.dims();
        let (lat0, lon0) = (40.0_f64.to_radians(), 10.0_f64.to_radians());
        for (lat_d, lon_d) in [(40.0_f64, 10.0_f64), (55.0, 25.0), (20.0, -10.0)] {
            let (lat, lon) = (lat_d.to_radians(), lon_d.to_radians());
            // Snyder 20-3/20-4 forward (R = 1).
            let x = lat.cos() * (lon - lon0).sin();
            let y = lat0.cos() * lat.sin() - lat0.sin() * lat.cos() * (lon - lon0).cos();
            // Disc → pixel (north-up): invert `pixel_unit_coord`.
            let px = ((x + 1.0) / 2.0 * (w as f64 - 1.0)).round() as u32;
            let py = ((1.0 - y) / 2.0 * (h as f64 - 1.0)).round() as u32;
            let (rlat, rlon) = t.pixel_to_lonlat(px, py).expect("on disc");
            assert!(near(rlat, lat_d, 0.1), "lat {lat_d} → {rlat}");
            assert!(near(rlon, lon_d, 0.1), "lon {lon_d} → {rlon}");
        }
    }

    #[test]
    fn polar_stereographic_center_is_the_pole() {
        let north = PolarStereographic::new(5, 5, Hemisphere::North, 0.0);
        let (lat, _) = north.pixel_to_lonlat(2, 2).expect("pole");
        assert!(near(lat, 90.0, 1e-9), "north center lat {lat}");
        let south = PolarStereographic::new(5, 5, Hemisphere::South, 0.0);
        let (lat, _) = south.pixel_to_lonlat(2, 2).expect("pole");
        assert!(near(lat, -90.0, 1e-9), "south center lat {lat}");
    }

    #[test]
    fn polar_stereographic_rim_is_the_equator_and_beyond_is_none() {
        let t = PolarStereographic::new(101, 101, Hemisphere::North, 0.0);
        // Rightmost-center pixel sits on the disc rim → equator (lat ≈ 0).
        let (lat, _) = t.pixel_to_lonlat(100, 50).expect("rim on disc");
        assert!(near(lat, 0.0, 1e-6), "rim lat {lat}");
        // The square's corner is past the rim (far hemisphere) → None.
        assert!(t.pixel_to_lonlat(0, 0).is_none(), "corner past equator");
    }

    #[test]
    fn polar_stereographic_lon0_is_a_pure_rotation() {
        // `lon0` orients the disc by rotating every output longitude by a
        // constant offset, leaving latitude untouched. Guards the otherwise
        // preset-pinned orientation parameter (presets only ever pass 0).
        const L: f64 = 30.0;
        for hemisphere in [Hemisphere::North, Hemisphere::South] {
            let base = PolarStereographic::new(101, 101, hemisphere, 0.0);
            let rotated = PolarStereographic::new(101, 101, hemisphere, L);
            for (px, py) in [(50u32, 30u32), (70, 60), (40, 80)] {
                let (lat0, lon0) = base.pixel_to_lonlat(px, py).expect("on disc");
                let (lat1, lon1) = rotated.pixel_to_lonlat(px, py).expect("on disc");
                assert!(near(lat0, lat1, 1e-9), "lat must be unaffected by lon0");
                let delta = ((lon1 - lon0 + 180.0).rem_euclid(360.0)) - 180.0;
                assert!(near(delta, L, 1e-6), "{hemisphere:?} Δlon {delta}");
            }
        }
    }

    #[test]
    fn polar_stereographic_warps_indexed_source() {
        // A north-pole disc over a source covering 0..80°N should sample a
        // non-empty region.
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 9,
            nj: 9,
            lat_first: 80.0,
            lon_first: -180.0,
            lat_last: 0.0,
            lon_last: 180.0,
        });
        let source = make_source(&p, &cell);
        let target = PolarStereographic::new(32, 32, Hemisphere::North, 0.0);
        let out = warp(&source, &target, Resampling::Nearest);
        let present = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(
            present > 0,
            "polar-stereo target warp produced an empty mask"
        );
    }

    /// pixel → (lat, lon) → pixel must land back on the original pixel for
    /// every prepared target: `lonlat_to_pixel` is the inverse of
    /// `pixel_to_lonlat`. Only visited pixels that `pixel_to_lonlat` maps
    /// (on-disc for the azimuthal targets).
    fn assert_pixel_round_trip<P: PreparedTarget>(prep: &P, w: u32, h: u32) {
        for py in 0..h {
            for px in 0..w {
                if let Some((lat, lon)) = prep.pixel_to_lonlat(px, py) {
                    let (rx, ry) = prep
                        .lonlat_to_pixel(lat, lon)
                        .unwrap_or_else(|| panic!("({px},{py}) → ({lat},{lon}) → None"));
                    assert!(
                        near(rx, px as f64, 1e-6) && near(ry, py as f64, 1e-6),
                        "({px},{py}) round-tripped to ({rx},{ry})"
                    );
                }
            }
        }
    }

    #[test]
    fn equirectangular_forward_inverts_pixel_map() {
        let prep = TargetRaster {
            width: 13,
            height: 11,
            lat_max: 60.0,
            lat_min: -30.0,
            lon_min: -45.0,
            lon_max: 75.0,
            lon_periodic: false,
        }
        .prepare();
        assert_pixel_round_trip(&prep, 13, 11);
    }

    #[test]
    fn web_mercator_forward_inverts_pixel_map() {
        let prep = WebMercator::new(13, 11, -70.0, 70.0, -20.0, 40.0, false).prepare();
        assert_pixel_round_trip(&prep, 13, 11);
    }

    #[test]
    fn orthographic_forward_inverts_and_rejects_back_hemisphere() {
        let t = Orthographic::new(21, 21, 35.0, -10.0);
        let prep = t.prepare();
        assert_pixel_round_trip(&prep, 21, 21);
        // The antipode of the center is on the far side → None.
        assert!(
            prep.lonlat_to_pixel(-35.0, 170.0).is_none(),
            "antipode must be off the visible hemisphere"
        );
    }

    #[test]
    fn polar_stereographic_forward_inverts_and_rejects_far_hemisphere() {
        for hemisphere in [Hemisphere::North, Hemisphere::South] {
            let prep = PolarStereographic::new(21, 21, hemisphere, 25.0).prepare();
            assert_pixel_round_trip(&prep, 21, 21);
            // A point in the opposite hemisphere is past the equator rim.
            let far_lat = if hemisphere.is_south() { 45.0 } else { -45.0 };
            assert!(
                prep.lonlat_to_pixel(far_lat, 0.0).is_none(),
                "{hemisphere:?}: opposite hemisphere must be None"
            );
        }
    }

    #[test]
    fn mollweide_forward_inverts_interior_and_rejects_ellipse_corners() {
        // 2:1 raster so the unit-disc frame fills it as the correct ellipse.
        // Round-trip only *interior* pixels: the ellipse boundary is the whole
        // ±180° meridian, represented on both the left and right rim, so a bare
        // (φ, ±180) is genuinely double-valued and its exact pixel can't be
        // recovered. Exclude a thin boundary margin; the seam is tested below.
        let (w, h) = (43u32, 21u32);
        let prep = Mollweide::new(w, h, 10.0).prepare();
        for py in 0..h {
            for px in 0..w {
                let x = pixel_unit_coord(px, w);
                let y = pixel_unit_coord(py, h);
                if x * x + y * y > 0.98 {
                    continue; // Near/at the rim — the seam, tested separately.
                }
                let (lat, lon) = prep.pixel_to_lonlat(px, py).expect("interior on map");
                let (rx, ry) = prep.lonlat_to_pixel(lat, lon).expect("forward on map");
                assert!(
                    near(rx, px as f64, 1e-6) && near(ry, py as f64, 1e-6),
                    "({px},{py}) → ({lat},{lon}) → ({rx},{ry})"
                );
            }
        }
        // The four raster corners lie outside the bounding ellipse → background.
        for (px, py) in [(0u32, 0u32), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert!(
                prep.pixel_to_lonlat(px, py).is_none(),
                "corner ({px},{py}) must be off the map ellipse"
            );
        }
    }

    #[test]
    fn mollweide_seam_meridian_maps_to_a_rim() {
        // The ±180°-from-center meridian is the ellipse boundary. A point on it
        // forward-projects onto the rim (|X| = 1) at the correct latitude row,
        // and its inverse recovers the seam meridian. Center on lon0 = 20°, so
        // the seam is at lon = 200° ≡ -160°.
        let (w, h) = (401u32, 201u32);
        let prep = Mollweide::new(w, h, 20.0).prepare();
        let (px, py) = prep.lonlat_to_pixel(0.0, -160.0).expect("seam on map");
        // Equator row is the vertical center; the seam sits on a rim column.
        assert!(
            near(py, (h as f64 - 1.0) / 2.0, 1e-6),
            "seam equator row {py}"
        );
        assert!(
            near(px, 0.0, 1e-6) || near(px, w as f64 - 1.0, 1e-6),
            "seam must land on a rim column, got {px}"
        );
    }

    #[test]
    fn wrap_to_seam_span_breaks_every_seam_tie_toward_zero() {
        // Exactly on the seam: the sign is the tie-break, so it survives. A
        // nearest-turn round would send ±π to the opposite rim (`f64::round`
        // breaks the ±0.5 tie away from zero).
        assert_eq!(wrap_to_seam_span(PI, PI), PI, "+π stays on the +π rim");
        assert_eq!(wrap_to_seam_span(-PI, PI), -PI, "-π stays on the -π rim");
        // …and so does the tie a whole turn out: a center meridian of ±360° is
        // a legal input, which puts a seam vertex at ±3π rather than ±π.
        assert!(
            near(wrap_to_seam_span(3.0 * PI, PI), PI, 1e-9),
            "+3π ≡ +π must reach the +π rim, got {}",
            wrap_to_seam_span(3.0 * PI, PI)
        );
        assert!(
            near(wrap_to_seam_span(-3.0 * PI, PI), -PI, 1e-9),
            "-3π ≡ -π must reach the -π rim, got {}",
            wrap_to_seam_span(-3.0 * PI, PI)
        );
        // Inside the span: untouched.
        for d in [0.0, 1.0, -1.0, PI - 1e-9, -PI + 1e-9] {
            assert_eq!(wrap_to_seam_span(d, PI), d, "{d} is already in span");
        }
        // Outside: still shifted to the nearest equivalent, as before.
        for (input, want) in [
            (PI + 0.5, -PI + 0.5),
            (-PI - 0.5, PI - 0.5),
            (2.0 * PI, 0.0),
            (-2.0 * PI, 0.0),
            (4.0 * PI, 0.0),
        ] {
            assert!(
                near(wrap_to_seam_span(input, PI), want, 1e-9),
                "{input} wrapped to {}, want {want}",
                wrap_to_seam_span(input, PI)
            );
        }
        // Degrees behave the same — this is the form `lon_to_px` uses.
        assert_eq!(wrap_to_seam_span(180.0, 180.0), 180.0);
        assert_eq!(wrap_to_seam_span(-180.0, 180.0), -180.0);
        assert!(near(wrap_to_seam_span(190.0, 180.0), -170.0, 1e-9));
        assert!(near(wrap_to_seam_span(-190.0, 180.0), 170.0, 1e-9));
        // Non-finite passes through rather than becoming a bogus finite angle.
        assert!(wrap_to_seam_span(f64::NAN, PI).is_nan());
    }

    #[test]
    fn wrap_seam_tie_is_bit_exact() {
        // The seam tie-break only fires on a value landing *exactly* on the
        // seam, so a caller converting 180° to radians must hit `PI` on the
        // nose. It does — but one ULP either way and a seam vertex would take
        // the shift branch and flip rims again, silently. Pin it.
        assert_eq!(180.0 * DEG2RAD, PI, "180° must convert to PI bit-exactly");
        assert_eq!(-180.0 * DEG2RAD, -PI);
    }

    /// A vertex *on* the map's seam meridian must land on the edge its sign
    /// names, next to its own neighbors — not teleport to the opposite edge.
    /// Natural Earth clips a ring at the antimeridian and signs each piece
    /// accordingly (Wrangel Island, ~71°N, is split into a −180° piece and a
    /// +180° piece; Antarctica likewise), so a flip drew a streak clear across
    /// the map, or lost the vertex to the overlay's seam split.
    ///
    /// `lon0` is the map's center meridian, so the seam sits at `lon0 ± 180`.
    /// The center is canonicalized into [-180, 180] first — `lon0 ± 180` off a
    /// raw ±360 center would name the *same* meridian twice rather than the two
    /// sides of the seam.
    fn assert_seam_vertex_keeps_its_edge<P: ForwardMap>(prep: &P, w: u32, lon0: f64, label: &str) {
        let center = wrap_to_seam_span(lon0, 180.0);
        for lat in [0.0, 60.0, 71.0, -71.0, -84.7] {
            let probe = |lon: f64| {
                prep.lonlat_to_pixel(lat, lon)
                    .unwrap_or_else(|| panic!("{label} @ {lon0}: ({lat}, {lon}) left the map"))
                    .0
            };
            // The seam approached from each side. `-0.5` is a hair *inside* the
            // west half, `+0.5` a hair inside the east half.
            let (west, west_neighbor) = (probe(center - 180.0), probe(center - 179.5));
            let (east, east_neighbor) = (probe(center + 180.0), probe(center + 179.5));
            let mid = (w as f64 - 1.0) / 2.0;
            assert!(
                west < mid && east > mid,
                "{label} @ lon0={lon0} at {lat}°: seam −180 → {west} and +180 → {east} \
                 must straddle center {mid}"
            );
            // Each seam vertex sits beside its own neighbor, not an edge away.
            let span = w as f64;
            assert!(
                (west - west_neighbor).abs() < 0.05 * span,
                "{label} @ lon0={lon0} at {lat}°: seam −180 ({west}) is {} px from its \
                 neighbor ({west_neighbor})",
                (west - west_neighbor).abs()
            );
            assert!(
                (east - east_neighbor).abs() < 0.05 * span,
                "{label} @ lon0={lon0} at {lat}°: seam +180 ({east}) is {} px from its \
                 neighbor ({east_neighbor})",
                (east - east_neighbor).abs()
            );
        }
    }

    #[test]
    fn world_targets_keep_a_seam_vertex_on_its_own_rim() {
        let (w, h) = (2880u32, 1440u32);
        // ±360 is the same map as 0, and the picker accepts it (min=-360,
        // max=360) — the center is canonicalized so the seam behaves the same.
        for lon0 in [0.0, 20.0, -150.0, 180.0, 360.0, -360.0] {
            assert_seam_vertex_keeps_its_edge(
                &Mollweide::new(w, h, lon0).prepare(),
                w,
                lon0,
                "mollweide",
            );
            assert_seam_vertex_keeps_its_edge(
                &Robinson::new(w, h, lon0).prepare(),
                w,
                lon0,
                "robinson",
            );
            assert_seam_vertex_keeps_its_edge(
                &EqualEarth::new(w, h, lon0).prepare(),
                w,
                lon0,
                "equal earth",
            );
        }
    }

    #[test]
    fn box_targets_keep_a_seam_vertex_on_its_own_edge() {
        // `lon_to_px` shares the tie: on a global window the seam is the window
        // edge, and a ±180 vertex flipped to the far edge — where the width-based
        // split then discarded it, nicking the coastline rather than streaking.
        let (w, h) = (1440u32, 721u32);
        let equirect = TargetRaster {
            width: w,
            height: h,
            lat_min: -90.0,
            lat_max: 90.0,
            lon_min: -180.0,
            lon_max: 180.0,
            lon_periodic: false,
        };
        assert_seam_vertex_keeps_its_edge(&equirect.prepare(), w, 0.0, "equirectangular");
        assert_seam_vertex_keeps_its_edge(
            &WebMercator::new(w, h, -85.0, 85.0, -180.0, 180.0, false).prepare(),
            w,
            0.0,
            "web mercator",
        );
    }

    #[test]
    fn mollweide_known_points_match_published_geometry() {
        // Snyder PP-1395 §31 anchor points on the unit sphere, expressed in the
        // normalized frame (X = x/(2√2), Y = y/√2): the map center is (0,0), the
        // poles sit at Y = ±1 on the center meridian, the ±90° meridians at the
        // equator reach X = ±0.5, and the ±180° meridians reach the ellipse rim
        // X = ±1. Verify `pixel_to_lonlat` recovers these by sampling the exact
        // pixels they map to on a fine raster centered on lon0 = 0.
        let w = 2001u32;
        let h = 1001u32;
        let prep = Mollweide::new(w, h, 0.0).prepare();
        let at = |x: f64, y: f64| {
            // Normalized (x, y) north-up → pixel (invert pixel_unit_coord).
            let px = ((x + 1.0) / 2.0 * (w as f64 - 1.0)).round() as u32;
            let py = ((1.0 - y) / 2.0 * (h as f64 - 1.0)).round() as u32;
            prep.pixel_to_lonlat(px, py).expect("on map")
        };
        // Center → (0, 0).
        let (lat, lon) = at(0.0, 0.0);
        assert!(
            near(lat, 0.0, 0.05) && near(lon, 0.0, 0.05),
            "center ({lat},{lon})"
        );
        // North pole → (90, ·); the meridian is indeterminate there.
        let (lat, _) = at(0.0, 1.0);
        assert!(near(lat, 90.0, 0.2), "north pole lat {lat}");
        // South pole → (-90, ·).
        let (lat, _) = at(0.0, -1.0);
        assert!(near(lat, -90.0, 0.2), "south pole lat {lat}");
        // Equator at X = 0.5 → 90°E; at X = -0.5 → 90°W.
        let (lat, lon) = at(0.5, 0.0);
        assert!(
            near(lat, 0.0, 0.05) && near(lon, 90.0, 0.1),
            "90E ({lat},{lon})"
        );
        let (_, lon) = at(-0.5, 0.0);
        assert!(near(lon, -90.0, 0.1), "90W lon {lon}");
        // Equator rim X = ±1 → ±180° meridian.
        let (_, lon) = at(1.0, 0.0);
        assert!(near(lon.abs(), 180.0, 0.2), "east rim lon {lon}");
    }

    #[test]
    fn mollweide_forward_matches_closed_form_interior_points() {
        // Independently computed forward values (normalized frame, lon0 = 0):
        // X = Δλ·cosθ/π, Y = sinθ with θ solving 2θ+sin2θ = π·sinφ. Values from
        // an out-of-band solver (documented in the PR); assert `lonlat_to_pixel`
        // places each at the matching fractional pixel of a unit-square-mapped
        // raster (so pixel/(n-1) recovers the normalized coordinate directly).
        let (w, h) = (1001u32, 1001u32);
        let prep = Mollweide::new(w, h, 0.0).prepare();
        // (lat, lon, X, Y)
        let cases = [
            (30.0, 45.0, 0.228_692_754_4, 0.403_972_753_3),
            (-45.0, -100.0, -0.447_726_274_4, -0.592_041_749_8),
            (60.0, 150.0, 0.539_268_700_2, 0.762_386_088_1),
        ];
        for (lat, lon, x, y) in cases {
            let (px, py) = prep.lonlat_to_pixel(lat, lon).expect("on map");
            let want_px = (x + 1.0) / 2.0 * (w as f64 - 1.0);
            let want_py = (1.0 - y) / 2.0 * (h as f64 - 1.0);
            assert!(
                near(px, want_px, 1e-3) && near(py, want_py, 1e-3),
                "({lat},{lon}) → ({px},{py}), want ({want_px},{want_py})"
            );
        }
    }

    #[test]
    fn mollweide_warps_indexed_source() {
        // A global source warped into the Mollweide ellipse samples a non-empty
        // interior and leaves the corners (outside the ellipse) masked.
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 13,
            nj: 13,
            lat_first: 90.0,
            lon_first: -180.0,
            lat_last: -90.0,
            lon_last: 180.0,
        });
        let source = make_source(&p, &cell);
        let target = Mollweide::new(64, 32, 0.0);
        let out = warp(&source, &target, Resampling::Nearest);
        let present = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(present > 0, "Mollweide warp produced an empty mask");
        // Top-left corner pixel is outside the ellipse → masked.
        assert_eq!(out.mask[0], 0, "ellipse corner should be masked");
    }

    #[test]
    fn robinson_spline_reproduces_the_published_table_at_its_nodes() {
        // The acceptance bar for a table projection: at every tabulated
        // latitude the interpolant must return the published value exactly, so
        // the map is Robinson's and not merely Robinson-shaped.
        let x = RobinsonSpline::new(ROBINSON_X);
        let y = RobinsonSpline::new(ROBINSON_Y);
        for i in 0..ROBINSON_NODES {
            let phi = i as f64 * ROBINSON_STEP;
            assert!(
                near(x.eval(phi), ROBINSON_X[i], 1e-12),
                "X({phi}) = {} want {}",
                x.eval(phi),
                ROBINSON_X[i]
            );
            assert!(
                near(y.eval(phi), ROBINSON_Y[i], 1e-12),
                "Y({phi}) = {} want {}",
                y.eval(phi),
                ROBINSON_Y[i]
            );
        }
    }

    #[test]
    fn robinson_spline_is_monotone_and_never_overshoots_the_table() {
        // Two properties the inverse leans on. Y must be strictly increasing in
        // latitude, or a map row would not fix a single latitude. And neither
        // curve may overshoot the bracket of the two nodes it sits between —
        // the failure mode of a badly chosen interpolant, which would bulge the
        // parallels between the tabulated ones.
        let xs = RobinsonSpline::new(ROBINSON_X);
        let ys = RobinsonSpline::new(ROBINSON_Y);
        let mut prev = f64::NEG_INFINITY;
        for k in 0..=9000 {
            let phi = k as f64 * 0.01;
            let (xv, yv) = (xs.eval(phi), ys.eval(phi));
            assert!(yv > prev, "Y must strictly increase, stalled at {phi}");
            prev = yv;
            assert!(ys.deriv(phi) > 0.0, "dY/dφ must stay positive at {phi}");

            let i = RobinsonSpline::cell(phi);
            assert!(
                yv >= ROBINSON_Y[i] - 1e-12 && yv <= ROBINSON_Y[i + 1] + 1e-12,
                "Y({phi}) = {yv} escaped its node bracket"
            );
            // X decreases with latitude, so its bracket runs the other way.
            assert!(
                xv <= ROBINSON_X[i] + 1e-12 && xv >= ROBINSON_X[i + 1] - 1e-12,
                "X({phi}) = {xv} escaped its node bracket"
            );
        }
    }

    #[test]
    fn robinson_forward_matches_the_table_and_interpolates_between_it() {
        // On the ±180° meridian the normalized |X| is exactly the parallel's
        // tabulated length and Y its tabulated distance from the equator, so
        // the forward map can be read straight against the published table.
        // (|X|, not X: ±180° is the seam, drawn on both rims, and the longitude
        // wrap puts it on whichever one it rounds to — see the round-trip test.)
        let (w, h) = (1001u32, 1001u32);
        let prep = Robinson::new(w, h, 0.0).prepare();
        // Pixel → the normalized frame (the inverse of `unit_coord_to_pixel`).
        let norm = |px: f64, py: f64| {
            (
                (px / (w as f64 - 1.0) * 2.0 - 1.0).abs(),
                -(py / (h as f64 - 1.0) * 2.0 - 1.0),
            )
        };
        for i in 0..ROBINSON_NODES {
            let lat = i as f64 * ROBINSON_STEP;
            let (px, py) = prep.lonlat_to_pixel(lat, 180.0).expect("on map");
            let (x, y) = norm(px, py);
            assert!(
                near(x, ROBINSON_X[i], 1e-9) && near(y, ROBINSON_Y[i], 1e-9),
                "{lat}°N on the rim → ({x}, {y}), want ({}, {})",
                ROBINSON_X[i],
                ROBINSON_Y[i]
            );
        }
        // Off-node latitudes exercise the interpolant itself. Values from an
        // out-of-band solve of the same natural spline (documented in the PR).
        for (lat, want_x, want_y) in [
            (22.5, 0.977_895_570_5, 0.279_000_606_3),
            (67.8, 0.737_018_376_4, 0.820_439_608_0),
        ] {
            let (px, py) = prep.lonlat_to_pixel(lat, 180.0).expect("on map");
            let (x, y) = norm(px, py);
            assert!(
                near(x, want_x, 1e-9) && near(y, want_y, 1e-9),
                "{lat}°N → ({x}, {y}), want ({want_x}, {want_y})"
            );
        }
    }

    #[test]
    fn robinson_forward_inverts_interior_and_rejects_the_rounded_corners() {
        let (w, h) = (79u32, 41u32);
        let prep = Robinson::new(w, h, 25.0).prepare();
        for py in 0..h {
            for px in 0..w {
                let Some((lat, lon)) = prep.pixel_to_lonlat(px, py) else {
                    continue; // Outside the map body — checked below.
                };
                let (rx, ry) = prep.lonlat_to_pixel(lat, lon).expect("forward on map");
                // Skip the rim: the ±180° meridian is drawn on both edges, so a
                // bare (φ, ±180) is double-valued and its column can't be
                // recovered. Everything inside must round-trip.
                if (rx - px as f64).abs() > 0.5 && (rx - (w as f64 - 1.0 - px as f64)).abs() < 0.5 {
                    continue;
                }
                assert!(
                    near(rx, px as f64, 1e-6) && near(ry, py as f64, 1e-6),
                    "({px},{py}) → ({lat},{lon}) → ({rx},{ry})"
                );
            }
        }
        // The pole line is barely half the equator's length, so the raster's
        // top corners fall well outside the map body → background.
        for (px, py) in [(0u32, 0u32), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert!(
                prep.pixel_to_lonlat(px, py).is_none(),
                "corner ({px},{py}) must be off the map body"
            );
        }
        // The center of the map is the center meridian on the equator.
        let (lat, lon) = prep.pixel_to_lonlat(w / 2, h / 2).expect("center on map");
        assert!(
            near(lat, 0.0, 1e-9) && near(lon, 25.0, 1e-9),
            "({lat},{lon})"
        );
    }

    #[test]
    fn equal_earth_constants_match_the_published_derivation() {
        // √3/2 is spelled as a literal (no `sqrt` in a `const`) — pin it.
        assert!(near(EQUAL_EARTH_M, 3.0f64.sqrt() / 2.0, 1e-15));
        // θ at the pole solves sin θ = √3/2, i.e. exactly 60°.
        assert!(near(EQUAL_EARTH_THETA_MAX, EQUAL_EARTH_M.asin(), 1e-12));
        // Half-extents on the unit sphere, from the published polynomial.
        assert!(near(EQUAL_EARTH_X_MAX, 2.706_629_983_7, 1e-9));
        assert!(near(EQUAL_EARTH_Y_MAX, 1.317_362_759_2, 1e-9));
        // The map is a touch wider than Mollweide's 2:1 and than Robinson's.
        assert!(near(EqualEarth::ASPECT_RATIO, 2.054_582_130_0, 1e-9));
        assert!(near(Robinson::ASPECT_RATIO, 1.971_655_464_8, 1e-9));
    }

    #[test]
    fn equal_earth_forward_matches_closed_form_interior_points() {
        // Independently computed forward values in the normalized frame
        // (lon0 = 0) from the published sphere equations: sinθ = (√3/2)·sinφ,
        // x = Δλ·cosθ/((√3/2)·fy'(θ)), y = fy(θ), each over its half-extent.
        let (w, h) = (1001u32, 1001u32);
        let prep = EqualEarth::new(w, h, 0.0).prepare();
        let cases = [
            (30.0, 45.0, 0.233_842_609_7, 0.450_092_516_8),
            (-45.0, -100.0, -0.476_137_199_8, -0.652_994_841_1),
            (60.0, 150.0, 0.627_797_944_3, 0.826_120_844_8),
        ];
        for (lat, lon, x, y) in cases {
            let (px, py) = prep.lonlat_to_pixel(lat, lon).expect("on map");
            let want_px = (x + 1.0) / 2.0 * (w as f64 - 1.0);
            let want_py = (1.0 - y) / 2.0 * (h as f64 - 1.0);
            assert!(
                near(px, want_px, 1e-6) && near(py, want_py, 1e-6),
                "({lat},{lon}) → ({px},{py}), want ({want_px},{want_py})"
            );
        }
    }

    #[test]
    fn equal_earth_anchor_points_sit_where_the_geometry_says() {
        let (w, h) = (2001u32, 1001u32);
        let prep = EqualEarth::new(w, h, 0.0).prepare();
        let (cx, cy) = ((w as f64 - 1.0) / 2.0, (h as f64 - 1.0) / 2.0);
        // Map center → (0°, 0°).
        let (px, py) = prep.lonlat_to_pixel(0.0, 0.0).expect("on map");
        assert!(near(px, cx, 1e-9) && near(py, cy, 1e-9), "center");
        // The poles are *lines*, not points: the north pole at any longitude
        // sits on the top row, and its ±180° end stops short of the equator's
        // full half-width. (The seam lands on whichever rim the longitude wrap
        // rounds to, so measure the distance from the center meridian.)
        let (px_pole, py_pole) = prep.lonlat_to_pixel(90.0, 0.0).expect("on map");
        assert!(near(py_pole, 0.0, 1e-9), "north pole row {py_pole}");
        assert!(near(px_pole, cx, 1e-9), "pole on the center meridian");
        let (px_end, py_end) = prep.lonlat_to_pixel(90.0, 180.0).expect("on map");
        assert!(near(py_end, 0.0, 1e-9), "pole line stays on the top row");
        let pole_half = (px_end - cx).abs();
        assert!(pole_half > 0.0, "the pole is a line, not a point");
        assert!(
            pole_half < cx,
            "the pole line is shorter than the equator: {pole_half} vs {cx}"
        );
        // The equator's ±180° ends reach the frame edge.
        let (px_e, _) = prep.lonlat_to_pixel(0.0, 180.0).expect("on map");
        assert!(near((px_e - cx).abs(), cx, 1e-9), "equator reaches the rim");
    }

    #[test]
    fn equal_earth_forward_inverts_interior_and_rejects_the_rounded_corners() {
        let (w, h) = (83u32, 41u32);
        let prep = EqualEarth::new(w, h, -60.0).prepare();
        for py in 0..h {
            for px in 0..w {
                let Some((lat, lon)) = prep.pixel_to_lonlat(px, py) else {
                    continue;
                };
                let (rx, ry) = prep.lonlat_to_pixel(lat, lon).expect("forward on map");
                // Skip the doubled ±180° rim, as in the Robinson round-trip.
                if (rx - px as f64).abs() > 0.5 && (rx - (w as f64 - 1.0 - px as f64)).abs() < 0.5 {
                    continue;
                }
                assert!(
                    near(rx, px as f64, 1e-6) && near(ry, py as f64, 1e-6),
                    "({px},{py}) → ({lat},{lon}) → ({rx},{ry})"
                );
            }
        }
        for (px, py) in [(0u32, 0u32), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert!(
                prep.pixel_to_lonlat(px, py).is_none(),
                "corner ({px},{py}) must be off the map body"
            );
        }
    }

    #[test]
    fn equal_earth_preserves_relative_area() {
        // The whole point of the projection. Two equal-area caps of the sphere
        // must cover the same map area, which Robinson (a compromise) does not.
        // A latitude band's map area is ∫ 2·x(φ, 180°) dy over the band, since
        // the parallel at φ runs from -x to +x. Integrate by trapezoid on the
        // forward map. `lonlat_to_pixel` returns a continuous coordinate, so the
        // raster size only sets a constant scale, which cancels in the ratio.
        let prep = EqualEarth::new(1001, 1001, 0.0).prepare();
        let center_x = prep.lonlat_to_pixel(0.0, 0.0).expect("on map").0;
        let band_area = |lat0: f64, lat1: f64| {
            let n = 2000;
            let edge = |lat: f64| {
                let (px, py) = prep.lonlat_to_pixel(lat, 180.0).expect("on map");
                ((px - center_x).abs(), py)
            };
            (0..n)
                .map(|i| {
                    let a = lat0 + (lat1 - lat0) * i as f64 / n as f64;
                    let b = lat0 + (lat1 - lat0) * (i + 1) as f64 / n as f64;
                    let (half_a, ya) = edge(a);
                    let (half_b, yb) = edge(b);
                    (half_a + half_b) / 2.0 * (ya - yb).abs()
                })
                .sum::<f64>()
        };
        // Sphere area of a band ∝ sin φ1 − sin φ0. Pick two bands with equal
        // sphere area: 0°–30° (sin = 0.5) and 30°–90° (1 − 0.5 = 0.5).
        let low = band_area(0.0, 30.0);
        let high = band_area(30.0, 90.0);
        assert!(
            (low - high).abs() / low < 2e-3,
            "equal sphere areas must map to equal map areas: {low} vs {high}"
        );
    }

    #[test]
    fn world_targets_warp_indexed_source() {
        // A global source warped into each world target samples a non-empty
        // interior and leaves the corners (outside the map body) masked.
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 13,
            nj: 13,
            lat_first: 90.0,
            lon_first: -180.0,
            lat_last: -90.0,
            lon_last: 180.0,
        });
        let source = make_source(&p, &cell);
        let robin = warp(&source, &Robinson::new(64, 32, 0.0), Resampling::Nearest);
        assert!(
            robin.mask.contains(&1),
            "Robinson warp produced an empty mask"
        );
        assert_eq!(robin.mask[0], 0, "Robinson corner should be masked");
        let ee = warp(&source, &EqualEarth::new(64, 32, 0.0), Resampling::Nearest);
        assert!(
            ee.mask.contains(&1),
            "Equal Earth warp produced an empty mask"
        );
        assert_eq!(ee.mask[0], 0, "Equal Earth corner should be masked");
    }

    #[test]
    fn equirectangular_forward_normalizes_longitude_across_seam() {
        // A 0..360 window: a coastline vertex at lon = -170 (≡ 190) must land
        // near the right edge, not at a negative pixel.
        //
        // 360 wide, not 361: a full circle is periodic, so its natural width is
        // one pixel per degree with no repeat of the seam (see
        // `lon_span_step`). That keeps 1° = 1px here.
        let prep = TargetRaster {
            width: 360,
            height: 2,
            lat_max: 1.0,
            lat_min: -1.0,
            lon_min: 0.0,
            lon_max: 360.0,
            lon_periodic: true,
        }
        .prepare();
        let (px, _) = prep.lonlat_to_pixel(0.0, -170.0).unwrap();
        assert!(
            near(px, 190.0, 1e-6),
            "lon -170 in [0,360] window → px {px}"
        );
    }

    /// A full-circle window tiles the circle once: no column repeats the seam.
    ///
    /// The node convention (`span / (n - 1)`) put the last column back on the
    /// first, which both wasted a column and pushed every other column
    /// `n / (n - 1)` east of where it belonged. Invisible at 1440 columns,
    /// nearly 14° on a 26-column HEALPix resample.
    #[test]
    fn a_full_circle_window_tiles_without_duplicating_the_seam() {
        let target = TargetRaster {
            width: 26,
            height: 14,
            lat_max: 90.0,
            lat_min: -90.0,
            lon_min: 0.0,
            lon_max: 360.0,
            lon_periodic: true,
        };
        let prep = target.prepare();

        let (_, first) = prep.pixel_to_lonlat(0, 7).unwrap();
        let (_, second) = prep.pixel_to_lonlat(1, 7).unwrap();
        let (_, last) = prep.pixel_to_lonlat(25, 7).unwrap();

        assert!(near(first, 0.0, 1e-9), "first column at {first}");
        assert!(
            near(second - first, 360.0 / 26.0, 1e-9),
            "step {} should be 360/26",
            second - first
        );
        assert!(
            near(last, 360.0 - 360.0 / 26.0, 1e-9),
            "last column at {last}, expected 360 - 360/26"
        );
        assert!(
            !near(last, 360.0, 1e-6) && !near(last, first, 1e-6),
            "the last column must not land back on the first"
        );

        // Latitude is an interval, not a circle: both poles stay sampled.
        let (north, _) = prep.pixel_to_lonlat(0, 0).unwrap();
        let (south, _) = prep.pixel_to_lonlat(0, 13).unwrap();
        assert!(near(north, 90.0, 1e-9), "row 0 at {north}");
        assert!(near(south, -90.0, 1e-9), "last row at {south}");
    }

    /// A window short of a full turn is an ordinary interval and still reaches
    /// both of its edges — a manual lat/lon box must not lose its east side.
    #[test]
    fn a_partial_window_still_reaches_both_edges() {
        let prep = TargetRaster {
            width: 11,
            height: 2,
            lat_max: 10.0,
            lat_min: 0.0,
            lon_min: 10.0,
            lon_max: 20.0,
            lon_periodic: false,
        }
        .prepare();

        let (_, first) = prep.pixel_to_lonlat(0, 0).unwrap();
        let (_, last) = prep.pixel_to_lonlat(10, 0).unwrap();
        assert!(near(first, 10.0, 1e-9), "west edge at {first}");
        assert!(near(last, 20.0, 1e-9), "east edge at {last}");
    }

    /// Both box targets put their first and last pixel rows, and short of a
    /// full turn their first and last columns, on the window's edges exactly,
    /// not an ulp past them, where an exact locator masks them (#2793).
    /// Equirectangular's last row over 15.9..34.9°N at 720 rows was
    /// 15.899999999999999°, and Web Mercator's rows missed both edges of most
    /// windows.
    #[test]
    fn a_box_targets_edge_pixels_are_its_window_edges() {
        for k in -80..=60 {
            let lat_min = f64::from(k) + 0.9;
            let lat_max = lat_min + 19.0;
            let lon_min = f64::from(k) * 2.3;
            let lon_max = lon_min + 13.0;
            let (w, h) = (720, 720);
            let equirect = TargetRaster {
                width: w,
                height: h,
                lat_max,
                lat_min,
                lon_min,
                lon_max,
                lon_periodic: false,
            }
            .prepare();
            let mercator =
                WebMercator::new(w, h, lat_min, lat_max, lon_min, lon_max, false).prepare();
            let edges = |p: &dyn Fn(u32, u32) -> (f64, f64)| {
                (p(0, 0).0, p(0, h - 1).0, p(0, 0).1, p(w - 1, 0).1)
            };
            let want = (lat_max, lat_min, lon_min, lon_max);
            assert_eq!(
                edges(&|x, y| equirect.pixel_to_lonlat(x, y).expect("a box pixel")),
                want,
                "Equirectangular"
            );
            assert_eq!(
                edges(&|x, y| mercator.pixel_to_lonlat(x, y).expect("a box pixel")),
                want,
                "Web Mercator"
            );
        }
        // A one-row raster's row is the window's north edge, as row 0 always is.
        let one_row = TargetRaster {
            width: 2,
            height: 1,
            lat_max: 10.0,
            lat_min: 0.0,
            lon_min: 0.0,
            lon_max: 10.0,
            lon_periodic: false,
        }
        .prepare();
        assert_eq!(one_row.pixel_to_lonlat(0, 0), Some((10.0, 0.0)));
        let one_row = WebMercator::new(2, 1, 0.0, 10.0, 0.0, 10.0, false).prepare();
        assert_eq!(one_row.pixel_to_lonlat(0, 0), Some((10.0, 0.0)));
    }

    /// `pixel_to_lonlat` is public and takes any pixel, so the edge pins
    /// must not overflow at `u32::MAX`, on a raster of any size, including
    /// one that wide and tall or one with no pixels (#2793).
    #[test]
    fn a_box_target_answers_the_largest_pixel_without_panicking() {
        for (w, h) in [(4, 4), (u32::MAX, u32::MAX), (0, 0), (1, 1)] {
            for periodic in [false, true] {
                let (lon_min, lon_max) = if periodic { (0.0, 360.0) } else { (0.0, 10.0) };
                let equirect = TargetRaster {
                    width: w,
                    height: h,
                    lat_max: 10.0,
                    lat_min: 0.0,
                    lon_min,
                    lon_max,
                    lon_periodic: periodic,
                }
                .prepare();
                let mercator =
                    WebMercator::new(w, h, 0.0, 10.0, lon_min, lon_max, periodic).prepare();
                for (px, py) in [(u32::MAX, u32::MAX), (0, u32::MAX), (u32::MAX, 0)] {
                    assert!(equirect.pixel_to_lonlat(px, py).is_some());
                    assert!(mercator.pixel_to_lonlat(px, py).is_some());
                }
            }
        }
        // On a raster `u32::MAX` tall the last row is the window's south edge.
        let tall = WebMercator::new(1, u32::MAX, 0.0, 10.0, 0.0, 10.0, false).prepare();
        assert_eq!(
            tall.pixel_to_lonlat(0, u32::MAX - 1).map(|p| p.0),
            Some(0.0)
        );
    }

    #[test]
    fn generic_warp_matches_equirectangular_wrapper() {
        // `warp_to_equirectangular` is now a thin wrapper over `warp` with a
        // `TargetRaster` target — they must produce byte-identical output.
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 5,
            nj: 5,
            lat_first: 50.0,
            lon_first: 100.0,
            lat_last: 10.0,
            lon_last: 140.0,
        });
        let source = make_source(&p, &cell);
        let target = TargetRaster {
            width: 7,
            height: 7,
            lat_max: 50.0,
            lat_min: 10.0,
            lon_min: 100.0,
            lon_max: 140.0,
            lon_periodic: false,
        };
        let via_wrapper = warp_to_equirectangular(&source, &target, Resampling::Bilinear);
        let via_generic = warp(&source, &target, Resampling::Bilinear);
        assert_eq!(via_wrapper.mask, via_generic.mask);
        assert_eq!(via_wrapper.values, via_generic.values);
    }

    #[test]
    fn degenerate_target_returns_empty_mask() {
        let (p, cell) = indexed_latlon_source(LatLonParams {
            ni: 5,
            nj: 5,
            lat_first: 50.0,
            lon_first: 100.0,
            lat_last: 10.0,
            lon_last: 140.0,
        });
        let source = make_source(&p, &cell);
        let out = warp_to_equirectangular(
            &source,
            &TargetRaster {
                width: 0,
                height: 5,
                lat_max: 50.0,
                lat_min: 10.0,
                lon_min: 100.0,
                lon_max: 140.0,
                lon_periodic: false,
            },
            Resampling::Nearest,
        );
        assert_eq!(out.width, 0);
        assert!(out.values.is_empty());
    }

    /// `a` and `b` hold the same pixels to the bit, `NaN`s included.
    fn assert_same_raster(a: &WarpedRaster, b: &WarpedRaster, what: &str) {
        assert_eq!((a.width, a.height), (b.width, b.height), "{what}: dims");
        assert_eq!(a.mask, b.mask, "{what}: mask");
        let bits = |r: &WarpedRaster| r.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(a), bits(b), "{what}: values");
    }

    /// A warp of a fixed source and target both ways: straight, and as a plan.
    type WarpBoth<'a> = dyn Fn(Resampling) -> (WarpedRaster, WarpPlan) + 'a;

    /// Plan, then sample: the same raster [`warp`] paints, for every target
    /// and both resampling methods, over a periodic grid and a bounded one,
    /// with some cells masked so a sample that reads none is exercised too
    /// (#1233).
    #[test]
    fn a_plan_samples_what_the_warp_paints() {
        // Every seventh cell masked, so bilinear blends that touch one drop out.
        let masked = |i: usize, j: usize| ((j * 100 + i) % 7 != 3).then_some((j * 100 + i) as f64);
        let grids = [
            global_latlon_params(),
            LatLonParams {
                ni: 13,
                nj: 9,
                lat_first: 70.0,
                lon_first: -30.0,
                lat_last: -10.0,
                lon_last: 90.0,
            },
        ];
        for p in &grids {
            let source = make_source(p, &masked);
            let targets: [(&str, &WarpBoth<'_>); 7] = [
                ("equirect", &|m| {
                    let t = TargetRaster {
                        width: 40,
                        height: 23,
                        lat_max: 80.0,
                        lat_min: -20.0,
                        lon_min: -40.0,
                        lon_max: 300.0,
                        lon_periodic: source.periodic_i,
                    };
                    (warp(&source, &t, m), WarpPlan::new(&source, &t, m))
                }),
                ("mercator", &|m| {
                    let t = WebMercator::new(31, 29, -20.0, 80.0, -40.0, 300.0, source.periodic_i);
                    (warp(&source, &t, m), WarpPlan::new(&source, &t, m))
                }),
                ("ortho", &|m| {
                    let t = Orthographic::new(33, 33, 30.0, 20.0);
                    (warp(&source, &t, m), WarpPlan::new(&source, &t, m))
                }),
                ("polar", &|m| {
                    let t = PolarStereographic::new(33, 33, Hemisphere::North, 10.0);
                    (warp(&source, &t, m), WarpPlan::new(&source, &t, m))
                }),
                ("mollweide", &|m| {
                    let t = Mollweide::new(48, 24, 15.0);
                    (warp(&source, &t, m), WarpPlan::new(&source, &t, m))
                }),
                ("robinson", &|m| {
                    let t = Robinson::new(48, 24, 0.0);
                    (warp(&source, &t, m), WarpPlan::new(&source, &t, m))
                }),
                ("equal earth", &|m| {
                    let t = EqualEarth::new(48, 24, -60.0);
                    (warp(&source, &t, m), WarpPlan::new(&source, &t, m))
                }),
            ];
            for (name, run) in targets {
                for method in [Resampling::Nearest, Resampling::Bilinear] {
                    let (warped, plan) = run(method);
                    assert!(
                        warped.mask.contains(&1),
                        "{name}: the warp paints something"
                    );
                    assert_eq!(plan.dims(), (warped.width, warped.height));
                    let per_pixel = match method {
                        Resampling::Nearest => std::mem::size_of::<u32>(),
                        Resampling::Bilinear => std::mem::size_of::<Option<GridIndex>>(),
                    };
                    assert_eq!(
                        plan.heap_bytes(),
                        warped.mask.len() * per_pixel,
                        "{name} {method:?}: the plan's size"
                    );
                    assert_same_raster(
                        &plan.sample(&masked),
                        &warped,
                        &format!("{name} {method:?} over {}×{}", p.ni, p.nj),
                    );
                }
            }
        }
    }

    /// A second field on the same grid, through the first field's plan: the
    /// raster a fresh warp of it paints. What a variable change on one grid
    /// rests on (#1233).
    #[test]
    fn a_plan_serves_another_field_on_its_grid() {
        let p = global_latlon_params();
        let first = |i: usize, j: usize| Some((j * 100 + i) as f64);
        let second = |i: usize, j: usize| (i != 2).then_some(-((i * 7 + j) as f64) / 3.0);
        let t = Mollweide::new(40, 20, 0.0);
        for method in [Resampling::Nearest, Resampling::Bilinear] {
            let plan = WarpPlan::new(&make_source(&p, &first), &t, method);
            assert_same_raster(
                &plan.sample(&second),
                &warp(&make_source(&p, &second), &t, method),
                &format!("{method:?}"),
            );
        }
    }

    /// Over a grid that is a list of cell centers, a bilinear request becomes
    /// nearest in the plan as it does in the warp, and the plan keeps one cell
    /// a pixel rather than a fractional index.
    #[test]
    fn a_plan_over_a_lookup_grid_downgrades_as_the_warp_does() {
        let (ni, nj) = (6u32, 4u32);
        let (mut lats, mut lons) = (Vec::new(), Vec::new());
        for j in 0..nj {
            for i in 0..ni {
                // A sheared grid, so neither axis is a coordinate.
                lats.push(10.0 + 5.0 * j as f64 + 0.7 * i as f64);
                lons.push(20.0 + 6.0 * i as f64 - 1.3 * j as f64);
            }
        }
        let index = crate::SpatialIndex::new(ni, nj, &lats, &lons).expect("an index");
        let inverse = |lat: f64, lon: f64| index.nearest(lat, lon);
        let values = |i: usize, j: usize| (j != 1 || i != 4).then_some((j * 10 + i) as f64);
        let source = SourceGrid {
            ni,
            nj,
            sample: &values,
            inverse_at: &inverse,
            periodic_i: false,
            resampling: index.resampling(),
        };
        let t = TargetRaster {
            width: 30,
            height: 24,
            lat_max: 35.0,
            lat_min: 8.0,
            lon_min: 12.0,
            lon_max: 55.0,
            lon_periodic: false,
        };
        let plan = WarpPlan::new(&source, &t, Resampling::Bilinear);
        assert_eq!(plan.resampling(), Resampling::Nearest);
        assert_eq!(plan.heap_bytes(), 30 * 24 * std::mem::size_of::<u32>());
        assert_eq!(
            WarpPlan::heap_bytes_for(&source, &t, Resampling::Bilinear),
            plan.heap_bytes() as u64
        );
        let warped = warp(&source, &t, Resampling::Bilinear);
        assert!(warped.mask.contains(&1));
        assert_same_raster(&plan.sample(&values), &warped, "lookup grid");
    }
}

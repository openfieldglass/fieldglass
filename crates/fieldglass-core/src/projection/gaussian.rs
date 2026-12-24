//! Gaussian grids: GRIB1 grid type 4 and GRIB2 template 3.40.
//!
//! Longitude is evenly spaced, but the rows sit at the Gaussian latitudes, the
//! points of Gauss–Legendre quadrature, which crowd slightly toward the
//! equator. Global spectral models such as ECMWF's IFS and NCEP's GFS use
//! them. [`GaussianParams`] holds the grid, and [`gaussian_latitudes`]
//! computes the row latitudes, north to south. Because the rows aren't evenly
//! spaced, [`GaussianProjector`] finds the row under a point by searching
//! those latitudes, which it computes once.
//!
//! # Reduced grids
//!
//! A reduced grid has fewer points on the rows near the poles, where the
//! meridians close together. Its `PL` list gives the number of points on each
//! row. Before it is drawn, it is widened onto a regular grid as wide as its
//! longest row: [`reduced_raster_width`] gives that width,
//! [`reduced_raster_lon_last`] the longitude of its last column, and
//! [`expand_reduced_to_regular`] does the widening. [`is_octahedral_pl`] tells
//! whether a `PL` list is ECMWF's octahedral layout, whose rows grow by four
//! points each step away from the pole, rather than the classic one.

use crate::error::counted;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::f64::consts::PI;

use super::latlon::{eastward_lon_span, eastward_rel_lon, eastward_rel_lon_within};
use super::{GridIndex, RAD2DEG, lon_step, within_margin};

/// A Gaussian latitude/longitude grid: longitude is evenly spaced, but the
/// rows sit on the `2 · n_parallels` Gauss–Legendre quadrature nodes, which
/// crowd toward the equator. GRIB1 `grid_type` 4, GRIB2 template 3.40.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct GaussianParams {
    /// Points along a row (`Ni`).
    pub ni: u32,
    /// Rows (`Nj`).
    pub nj: u32,
    /// Latitude of the first scanned point, degrees.
    pub lat_first: f64,
    /// Longitude of the first scanned point, degrees.
    pub lon_first: f64,
    /// Latitude of the last scanned point, degrees.
    pub lat_last: f64,
    /// Longitude of the last scanned point, degrees.
    pub lon_last: f64,
    /// "N" — number of parallels between a pole and the equator. The
    /// full grid has `2N` Gaussian latitudes.
    pub n_parallels: u32,
}

thread_local! {
    /// Cached Gauss–Legendre nodes per `N` value — computing is O(N²) and
    /// the same fixture re-renders many times during a session.
    /// `BTreeMap` to keep the cache deterministic across iterations.
    static GAUSS_CACHE: RefCell<BTreeMap<u32, Vec<f64>>> = const { RefCell::new(BTreeMap::new()) };
}

/// Whether a reduced Gaussian grid's `PL` list describes an **octahedral**
/// grid rather than a classic one.
///
/// The two are named differently by every tool that prints them — ECMWF's
/// `O1280` against the older `N320` — and the difference is visible only in the
/// row widths. A classic grid's widths come from a tabulated algorithm; an
/// octahedral grid's rise by exactly four per row from the pole to the equator
/// and fall by four again, which is what this recognizes.
///
/// This is eccodes' own rule, transcribed from `OctahedralGaussian.cc`
/// (`is_pl_octahedral`), rather than the arithmetic shortcut of comparing the
/// equatorial row against `4N + 16`: the shortcut reads one row, and would
/// accept a grid that is octahedral only at its equator. Each step must be
/// `0`, `+4` or `-4`, and the steps must be ordered — rising, then at most one
/// plateau, then falling.
///
/// Deliberately matches eccodes on the degenerate input too: a list of fewer
/// than two rows has no step to disagree about and answers `true`. That is not
/// a claim that a one-row grid is octahedral — it is so this never disagrees
/// with the oracle it is checked against. What counts as a grid is the
/// caller's question; this function is not told how many rows were declared.
pub fn is_octahedral_pl(points_per_row: &[u32]) -> bool {
    let mut previous: Option<i64> = None;
    for index in 1..points_per_row.len() {
        let step = i64::from(points_per_row[index]) - i64::from(points_per_row[index - 1]);
        let first = index == 1;
        let ordered = match step {
            // A plateau is allowed at the equator, and only after a rise.
            0 => first || previous == Some(4),
            4 => first || previous == Some(4),
            -4 => first || previous == Some(-4) || previous == Some(0),
            _ => false,
        };
        if !ordered {
            return false;
        }
        previous = Some(step);
    }
    true
}

/// Width of the regular raster a reduced grid's rows expand into: its widest
/// row (`0` for an empty list).
///
/// A reduced grid's rows differ in width, so the only rectangle that holds all
/// of them without dropping a point is `max(PL) × PL.len()`. This is the `ni`
/// GRIB1 and GRIB2 both report from `dimensions()`, and the width
/// [`expand_reduced_to_regular`] widens each row to.
pub fn reduced_raster_width(points_per_row: &[u32]) -> u32 {
    points_per_row.iter().copied().max().unwrap_or(0)
}

/// Longitude of the last column of the raster [`expand_reduced_to_regular`]
/// builds, given the grid's declared first longitude and the raster width.
///
/// **The message's own last-point longitude cannot be used here.** Under §3's
/// interpretation code 1 — "numbers define number of points corresponding to
/// full coordinate circles", which is what every reduced grid in the wild
/// carries — each row spans the whole circle in `PL[j]` steps, and the code
/// itself warns that "extreme coordinate values given in grid definition may
/// not be reached in all rows". ECMWF writes `lo2` from the *reference regular*
/// grid, `4N` columns wide. For a classic `N32` that is also the widest row
/// (128) and the two agree; for an octahedral `O32` the widest row is 144, and
/// trusting the declared 357.1875° would place the raster's 144 columns on a
/// 128-column grid — every column east of Greenwich drawn up to an eighth of a
/// cell west of where its data actually is.
///
/// The expanded raster puts column `k` at `lon_first + k·360/width` by
/// construction, so its last column is `lon_first + (width - 1)·360/width`.
/// Returns `lon_first` for a degenerate zero width.
pub fn reduced_raster_lon_last(lon_first: f64, width: u32) -> f64 {
    if width == 0 {
        return lon_first;
    }
    lon_first + f64::from(width - 1) * 360.0 / f64::from(width)
}

/// Whether a reduced grid's declared longitudes go all the way around, so its
/// rows are full circles and [`expand_reduced_to_regular`] lays them out
/// correctly.
///
/// A grid is global when the gap its corners leave, `360° - span`, is under
/// two steps of its widest row, `2 · 360° / max(PL)`; a gap of two steps or
/// more is part of a circle, and placing it as full circles would spread its
/// points over the whole globe. One test serves both reduced families.
///
/// For a reduced lat/lon grid this is eccodes' own test (`LatlonReduced.cc`),
/// with one difference: the span is read eastward through
/// [`eastward_lon_span`], so a grid whose last longitude is numerically below
/// its first (180° around to 170°) reads as the near-full circle it is, where
/// eccodes compares `|lon_last - lon_first|` and calls it local.
///
/// For a reduced Gaussian grid eccodes uses another test,
/// `is_gaussian_global` (`grib_geography.cc`): the first longitude must be 0
/// after normalizing, the last must be within one step `δ = 360° / max(PL)`
/// (plus the message's angular precision) of `360° - δ`, and the rows must
/// reach the outermost Gaussian latitudes. The two disagree at the edges. An N32 with
/// `Lo2 = 354.375`, a gap of exactly two steps, is global to eccodes 2.34.1
/// and declined here; a grid whose first longitude is not 0 is a sub-area to
/// eccodes and global here when its span closes the circle; and a band of
/// rows is a sub-area to eccodes, but its rows are full circles and place
/// correctly.
///
/// The span is read eastward whatever the grid's `i` scan direction, as
/// eccodes' iterators read it, so a westward-scanned grid with `Lo1 = 350`
/// and `Lo2 = 0` spans 10° and is declined.
///
/// `false` for an empty list or a non-finite corner.
pub fn reduced_grid_is_global(lon_first: f64, lon_last: f64, points_per_row: &[u32]) -> bool {
    let width = reduced_raster_width(points_per_row);
    if width == 0 || !lon_first.is_finite() || !lon_last.is_finite() {
        return false;
    }
    let gap = 360.0 - eastward_lon_span(lon_first, lon_last);
    gap < 2.0 * 360.0 / f64::from(width)
}

/// How many points a reduced Gaussian grid stores when it is cut to the
/// longitudes `lon_first..=lon_last` and its list still counts each full
/// circle: an ECMWF area cut (#1967).
///
/// Row `j` keeps the full-circle mesh, `360° / PL[j]` apart from 0°, and
/// stores the points of it inside the corners. This is eccodes'
/// `numberOfDataPointsExpected` (`number_of_points_gaussian` without its
/// legacy mode, in `grid_definition_gaussian.def` and
/// `template.3.gaussian.def`): corners below 0° are carried a turn east, a
/// last longitude below the first a turn further, and corners that come
/// within `angular_precision` of closing the circle from 0° count every point
/// (`correctWestEast`). The row count is eccodes' `gaussian_reduced_row`,
/// done here in whole micro-degrees, which every GRIB corner is a multiple of,
/// where eccodes uses fractions.
///
/// `angular_precision` is the message's: `1e-3`° for GRIB1, `1e-6`° for
/// GRIB2. `None` for an empty list, a row of no points (eccodes refuses
/// both), or a non-finite corner.
pub fn reduced_gaussian_sub_area_points(
    lon_first: f64,
    lon_last: f64,
    points_per_row: &[u32],
    angular_precision: f64,
) -> Option<u64> {
    if points_per_row.is_empty()
        || points_per_row.contains(&0)
        || !lon_first.is_finite()
        || !lon_last.is_finite()
    {
        return None;
    }
    let total = || points_per_row.iter().map(|&n| u64::from(n)).sum::<u64>();
    let (mut west, mut east) = (lon_first, lon_last);
    if west < 0.0 {
        west += 360.0;
    }
    if east < 0.0 {
        east += 360.0;
    }
    if west > east {
        east += 360.0;
    }
    // `correctWestEast`: from 0°, a span within a step of the full circle is
    // the full circle, and so is a last longitude a whole turn on.
    let step = 360.0 / f64::from(reduced_raster_width(points_per_row));
    if west.abs() <= angular_precision {
        let span = east - west;
        let closes = ((360.0 - step) - span).abs() <= angular_precision
            || 360.0 - step < span
            || (east != west && (span / 360.0).fract() == 0.0);
        if closes {
            return Some(total());
        }
    }
    // Whole micro-degrees, so the mesh test is exact integer arithmetic.
    let micro = |deg: f64| (deg * 1e6).round() as i128;
    let (west, east) = (micro(west), micro(east));
    let turn: i128 = 360_000_000;
    let count = points_per_row
        .iter()
        .map(|&n| {
            let n = i128::from(n);
            // The first mesh index at or east of `west`, and the last at or
            // west of `east`.
            let first = -(-(west * n)).div_euclid(turn);
            let last = (east * n).div_euclid(turn);
            if first > last {
                0
            } else {
                (last - first + 1).min(n) as u64
            }
        })
        .sum();
    Some(count)
}

/// Widen a reduced (quasi-regular) grid's row-packed `values` into a regular
/// `max(PL) × PL.len()` raster, so the regular-grid render and reproject paths
/// apply unchanged. `values` is the field in storage order — `PL[j]` points for
/// row `j`, concatenated — and the result is row-major, with the raster width
/// taken from `points_per_row` by [`reduced_raster_width`]. The width is not a
/// parameter: it is `max(PL)` or the raster is misregistered, so there is
/// nothing for a caller to pass but the same derivation.
///
/// Each reduced row holds `PL[j]` points equispaced around the **full longitude
/// circle** (`Δλ = 360°/PL[j]`), which is how every standard reduced grid
/// (ECMWF `reduced_gg` / `reduced_ll`) is laid out. So output column `k` maps to
/// the nearest source column *by longitude*, wrapping at the antimeridian —
/// `round(k·PL[j] / width) mod PL[j]` — not by proportional index, which would
/// stretch a narrow polar row across the whole width and misregister it east to
/// west. Masked (`None`) points are carried through. The widest row(s) map
/// one-to-one.
///
/// The caller is responsible for refusing a `width · PL.len()` beyond whatever
/// point cap it enforces; both readers do so before reaching here.
pub fn expand_reduced_to_regular(
    values: &[Option<f64>],
    points_per_row: &[u32],
) -> Vec<Option<f64>> {
    let width = reduced_raster_width(points_per_row) as usize;
    let mut out = Vec::with_capacity(width.saturating_mul(points_per_row.len()));
    let mut offset = 0usize;
    for &count in points_per_row {
        let count = count as usize;
        let row = &values[offset.min(values.len())..(offset + count).min(values.len())];
        if row.is_empty() {
            out.resize(out.len() + width, None);
        } else {
            let len = row.len();
            for k in 0..width {
                // Nearest source column by longitude, with antimeridian wrap:
                // (k·len + width/2) / width rounds k·len/width to nearest.
                let src = (k * len + width / 2) / width % len;
                out.push(row[src]);
            }
        }
        offset += count;
    }
    out
}

/// Under half a cell, so that an index this far from a cell's center still
/// rounds to that cell: where [`ReducedNearest::refine`] puts an index it
/// moves, just inside the edge of the nearest point's cell that faces it.
const INSIDE_HALF_CELL: f64 = 0.5 - 1e-9;

/// How many rows either side of a point's nearest row by latitude
/// [`ReducedNearest`] searches, at most (#1781).
///
/// On a standard reduced grid a row holds about as many points as its circle
/// is long in row spacings, so the nearest point is on the starting row or
/// the next one: every classic `N32`..`N2000` `PL` list in eccodes' samples,
/// the octahedral `O32`..`O2000`, and reduced lat/lon grids from 0.1° to 5°
/// measure at most two rows. Only a row far shorter than its circle, a crafted
/// list such as 65,535 rows of one point each, sends the nearest point many
/// rows away, and without this bound every pixel measured every row.
const ROW_REACH: usize = 32;

/// One row of a reduced grid, as [`ReducedNearest`] measures it.
#[derive(Debug, Clone, Copy)]
struct ReducedRow {
    /// Points on the row (`PL[j]`), equispaced around the full circle.
    len: usize,
    /// Sine and cosine of half the row's latitude, so the latitude term of a
    /// haversine costs no trigonometry per pixel.
    half_lat: (f64, f64),
    /// Cosine of the row's latitude.
    cos_lat: f64,
}

/// A point the search measures from: sine and cosine of half its latitude,
/// the cosine of its latitude, and its longitude east of column 0 in degrees,
/// in `[0, 360)`.
#[derive(Debug, Clone, Copy)]
struct Origin {
    half_lat: (f64, f64),
    cos_lat: f64,
    rel: f64,
}

impl ReducedRow {
    /// `sin²(Δφ/2)` between the row and `from`: the haversine of the nearest
    /// any point of the row can be, and the first term of every one's.
    fn lat_term(&self, from: &Origin) -> f64 {
        let (s, c) = from.half_lat;
        let (sr, cr) = self.half_lat;
        // sin(a − b) = sin a cos b − cos a sin b
        (s * cr - c * sr).powi(2)
    }
}

/// Which grid point of a reduced grid is nearest a geographic point by
/// great-circle distance, and which column of the raster
/// [`expand_reduced_to_regular`] widened it into shows that point (#1759).
///
/// The widened raster is a regular grid, so its own inverse map sends a point
/// to the nearest *column*, and widening sent that column to the point nearest
/// the column's center. Two roundings: on a coarse grid drawn finer than its
/// widest row, a pixel up to half a column from that center can be nearer the
/// next point along the row. N32's row 6 has 60 points 6° apart; a pixel at
/// 51.5°E falls in the column at 50.625°E, which shows the point at 48°E
/// (138 km away) though the one at 54°E is 108 km away. And the row was chosen
/// by latitude before any point was measured, so a pixel whose nearest point
/// is on the next row, where the points are staggered, read one from its own.
///
/// This measures the points themselves. Point `q` of row `j` sits at
/// `λ₀ + q·360°/PL[j]` on the row's latitude, so the nearest point *on a row*
/// is the one nearest by longitude, and the search only has to choose the
/// row. It starts from the row nearest by latitude and walks outward each way
/// until a row's latitude alone is already farther than the best point found.
/// That bound is exact, since no point of a row is nearer than its latitude,
/// so the answer is the nearest point on the sphere, not an approximation.
/// A row is one haversine; a pixel usually measures one or two.
///
/// The walk also stops a fixed number of rows out each way (today 32, so a
/// pixel measures at most 65 rows, and a release may change it; #1781). No
/// standard grid comes near that, so on them the answer is still the nearest
/// point on the sphere. On a crafted list whose rows are far shorter than
/// their circles, it is the nearest point on the rows within reach: still a
/// grid point at least as near as the one the widened column shows.
///
/// A row with no points (the ice caps of a reduced lat/lon wave grid) holds
/// nothing to be nearest, and its cells are masked. A point whose nearest row
/// by latitude is such a row stays on it, so the empty band stays empty
/// rather than drawing the next row's values over the pole.
///
/// [`GridGeometry::reduced_nearest`](crate::projection::GridGeometry::reduced_nearest)
/// builds one, which costs a pass over the rows. A caller that asks about
/// many points of one grid, as a hover does (#1796), keeps it and calls
/// [`refine`](Self::refine) for each.
#[derive(Clone)]
#[non_exhaustive]
pub struct ReducedNearest {
    rows: Vec<ReducedRow>,
    /// Longitude of column 0, which is point 0 of every row, degrees.
    lon_first: f64,
    /// The raster's width, `max(PL)`.
    width: usize,
}

impl std::fmt::Debug for ReducedNearest {
    // Not the rows themselves: a crafted grid has 65,535 of them.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReducedNearest")
            .field("rows", &self.rows.len())
            .field("width", &self.width)
            .field("lon_first", &self.lon_first)
            .field("step_deg", &(360.0 / self.width as f64))
            .finish_non_exhaustive()
    }
}

impl ReducedNearest {
    /// The search for a reduced grid of `points_per_row`, whose widened raster
    /// is `width` columns starting at `lon_first`, with row `j` at latitude
    /// `row_lat(j)` degrees. `None` when the rows do not describe that raster:
    /// a `PL` list of another length than the raster has rows, a widest row
    /// that is not the raster's width, or a row with no latitude.
    pub(crate) fn new(
        points_per_row: &[u32],
        width: u32,
        lon_first: f64,
        row_lat: impl Fn(usize) -> Option<f64>,
    ) -> Option<Self> {
        if points_per_row.is_empty() || reduced_raster_width(points_per_row) != width {
            return None;
        }
        if !lon_first.is_finite() {
            return None;
        }
        let rows = points_per_row
            .iter()
            .enumerate()
            .map(|(j, &len)| {
                let lat = row_lat(j).filter(|l| l.is_finite())?.to_radians();
                Some(ReducedRow {
                    len: len as usize,
                    half_lat: (lat / 2.0).sin_cos(),
                    cos_lat: lat.cos(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            rows,
            lon_first,
            width: width as usize,
        })
    }

    /// The point of row `r` nearest `from`, as its index on the row and its
    /// haversine from `from`. `None` for an empty row.
    fn nearest_on_row(&self, r: usize, from: &Origin) -> Option<(usize, f64)> {
        let row = &self.rows[r];
        if row.len == 0 {
            return None;
        }
        let len = row.len as f64;
        let at = from.rel * len / 360.0;
        let q = at.round();
        let dlon = ((at - q) * 360.0 / len).to_radians();
        let hav = row.lat_term(from) + from.cos_lat * row.cos_lat * (dlon / 2.0).sin().powi(2);
        // `rel < 360`, so `q <= len`, and `q == len` is point 0 across the seam.
        Some((q as usize % row.len, hav))
    }

    /// `idx`, the regular inverse map's index for `(lat, lon)` on the widened
    /// raster, moved into the cell that shows the grid point nearest
    /// `(lat, lon)`, just inside its edge facing `idx`. Rounding the answer
    /// names that cell. An index already in it comes back unchanged, which is
    /// every pixel the two roundings agreed on; on each axis an index is moved
    /// only when it rounds to another column or row than the cell's.
    ///
    /// This is the answer
    /// [`reduced_inverse_at`](crate::projection::GridGeometry::reduced_inverse_at)
    /// gives, for the `idx` that
    /// [`inverse_at`](crate::projection::GridGeometry::inverse_at) of the same
    /// grid gives at `(lat, lon)`.
    ///
    /// Any other `idx` is answered without panicking, but the answer means
    /// nothing in particular: the search starts from the row `idx` rounds to,
    /// clamped to the grid, and a column already showing the point found is
    /// kept as given, however many turns off the raster it is. A coordinate or
    /// index that is not finite comes back as `idx`.
    #[must_use]
    pub fn refine(&self, lat: f64, lon: f64, idx: GridIndex) -> GridIndex {
        let Some((r, q, _)) = self.search(lat, lon, idx) else {
            return idx;
        };
        let column = self.column_showing(q, self.rows[r].len, idx.i);
        let row = if idx.j.round() == r as f64 {
            idx.j
        } else {
            r as f64 + (idx.j - r as f64).clamp(-INSIDE_HALF_CELL, INSIDE_HALF_CELL)
        };
        GridIndex { i: column, j: row }
    }

    /// The grid point nearest `(lat, lon)`, as its row, its index on the row,
    /// and how many rows were measured to find it. `None` where `refine`
    /// keeps `idx`: a coordinate or index that is not finite, or a nearest
    /// row by latitude that holds no points.
    fn search(&self, lat: f64, lon: f64, idx: GridIndex) -> Option<(usize, usize, usize)> {
        let nj = self.rows.len();
        if !(lat.is_finite() && lon.is_finite() && idx.i.is_finite() && idx.j.is_finite()) {
            return None;
        }
        // The nearest row by latitude: the regular map's own rounding.
        let start = idx.j.round().clamp(0.0, (nj - 1) as f64) as usize;
        let half_lat = (lat.to_radians() / 2.0).sin_cos();
        let from = Origin {
            half_lat,
            // cos φ = 1 − 2 sin²(φ/2)
            cos_lat: 1.0 - 2.0 * half_lat.0 * half_lat.0,
            rel: (lon - self.lon_first).rem_euclid(360.0),
        };
        // An empty row: nothing there is nearer, and its cells are masked.
        let (q0, hav0) = self.nearest_on_row(start, &from)?;
        let mut best = (start, q0, hav0);
        let mut measured = 1;
        // Outward each way. Past the first step the rows only get farther in
        // latitude, so once a row's latitude alone is no nearer than the best
        // point, no row beyond it can be. And no farther than `ROW_REACH`
        // rows, so a pixel's cost is bounded whatever the rows hold (#1781).
        for down in [false, true] {
            let mut r = start;
            for _ in 0..ROW_REACH {
                r = match (down, r) {
                    (false, 0) => break,
                    (false, _) => r - 1,
                    (true, _) if r + 1 >= nj => break,
                    (true, _) => r + 1,
                };
                if self.rows[r].lat_term(&from) >= best.2 {
                    break;
                }
                measured += 1;
                if let Some((q, hav)) = self.nearest_on_row(r, &from)
                    && hav < best.2
                {
                    best = (r, q, hav);
                }
            }
        }
        Some((best.0, best.1, measured))
    }

    /// A fractional column near `i` that rounds to a column showing point `q`
    /// of a row of `len` points.
    ///
    /// [`expand_reduced_to_regular`] gives column `k` the point
    /// `⌊(k·len + ⌊W/2⌋) / W⌋ mod len`, so the columns showing `q` are the run
    /// `⌈(q·W − ⌊W/2⌋)/len⌉ ..= ⌈((q+1)·W − ⌊W/2⌋)/len⌉ − 1`. It is never empty
    /// (`len ≤ W`), and for point 0 it starts below column 0: those are the
    /// last columns, across the seam. An `i` whose column, taken round the
    /// circle, is in the run comes back as it was. Otherwise the answer is
    /// inside the end of the run nearer `i` the way round that is shorter, at
    /// the edge of that column facing `i`.
    fn column_showing(&self, q: usize, len: usize, i: f64) -> f64 {
        // `W` and `len` are up to `u32::MAX`, so `q·W` passes `i64`. It
        // fits `u64`: `q < len ≤ W`, so `(q+1)·W ≤ W² < 2⁶⁴`. The numerators
        // are formed there, and every bound that comes out is within a turn
        // of the raster, which `i64` holds. Not `i128`, whose division is a
        // software routine on x86_64 and wasm32 and cost `refine` a third
        // of its time per pixel.
        let w = self.width as u64;
        let n = len as u64;
        let half = w / 2;
        // ⌈(a − half)/n⌉ for `a ≥ 0`, negative only for point 0, where
        // `a = 0` and it is `−⌊half/n⌋`.
        let ceil_div = |a: u64| -> i64 {
            if a >= half {
                (a - half).div_ceil(n) as i64
            } else {
                -(((half - a) / n) as i64)
            }
        };
        let first = ceil_div(q as u64 * w);
        let last = ceil_div((q as u64 + 1) * w) - 1;
        let w = w as i64;
        // How many columns east of the run's first the one `i` rounds to is,
        // round the circle: the same rounding a nearest sample makes, on any
        // turn `i` is given on. Reduced to one turn in `f64` first, which is
        // exact, so an `i` far off the raster casts without saturating
        // (`refine` is public, so `i` can be any finite value).
        let turn = i.round().rem_euclid(w as f64) as i64;
        let east = (turn - first).rem_euclid(w);
        let span = last - first;
        if east <= span {
            return i;
        }
        // Past the run's last column going east, or short of its first.
        if east - span <= w - east {
            last.rem_euclid(w) as f64 + INSIDE_HALF_CELL
        } else {
            first.rem_euclid(w) as f64 - INSIDE_HALF_CELL
        }
    }
}

/// Return the `2N` Gauss–Legendre quadrature nodes in degrees of
/// latitude, ordered north-to-south (matching the GRIB convention).
/// Roots are computed iteratively per Numerical Recipes §4.6.
pub fn gaussian_latitudes(n_parallels: u32) -> Vec<f64> {
    if let Some(cached) = GAUSS_CACHE.with(|c| c.borrow().get(&n_parallels).cloned()) {
        return cached;
    }

    let n = 2 * n_parallels as usize;
    let mut xs: Vec<f64> = vec![0.0; n];

    // Newton-Raphson on the Legendre polynomial. The roots are symmetric;
    // compute the southern half and mirror.
    let half = n.div_ceil(2);
    for i in 0..half {
        let mut x = (PI * (i as f64 + 0.75) / (n as f64 + 0.5)).cos();
        for _iter in 0..30 {
            let mut p1 = 1.0f64;
            let mut p2 = 0.0f64;
            for k in 1..=n {
                let p3 = p2;
                p2 = p1;
                let kf = k as f64;
                p1 = ((2.0 * kf - 1.0) * x * p2 - (kf - 1.0) * p3) / kf;
            }
            let pp = n as f64 * (x * p1 - p2) / (x * x - 1.0);
            let dx = p1 / pp;
            x -= dx;
            if dx.abs() < 1e-14 {
                break;
            }
        }
        xs[i] = x;
        xs[n - 1 - i] = -x;
    }

    let mut lats_deg: Vec<f64> = xs.iter().map(|s| s.asin() * RAD2DEG).collect();
    // `total_cmp` rather than `partial_cmp().expect(...)`: the Newton-Raphson
    // roots are finite by construction, but a non-panicking total order means a
    // stray NaN sorts to one end instead of crashing the whole render.
    lats_deg.sort_by(|a, b| b.total_cmp(a));
    GAUSS_CACHE.with(|c| {
        c.borrow_mut().insert(n_parallels, lats_deg.clone());
    });
    lats_deg
}

/// Inverse map for a Gaussian source grid. **Builds a transient
/// [`GaussianProjector`] per call** — for warp loops use
/// [`GaussianProjector::new`] once outside the loop and call
/// [`GaussianProjector::inverse`] inside it.
pub(crate) fn gaussian_inverse(p: &GaussianParams, lat: f64, lon: f64) -> Option<GridIndex> {
    GaussianProjector::new(*p).inverse(lat, lon)
}

/// The `nj` consecutive nodes of `nodes` (the grid's Gauss-Legendre latitudes
/// in its scan order) that a grid's rows sit on: the run starting at the node
/// `lat_first` names, which must end on `lat_last`, both within
/// [`NODE_MATCH_EPS`]. The reason it is not one is the error (#1986).
fn node_run(p: &GaussianParams, nodes: &[f64]) -> Result<Vec<f64>, String> {
    let n = p.n_parallels;
    let nearest = nodes
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            (*a - p.lat_first)
                .abs()
                .total_cmp(&(*b - p.lat_first).abs())
        })
        .filter(|(_, lat)| (**lat - p.lat_first).abs() <= NODE_MATCH_EPS);
    let Some((k, _)) = nearest else {
        return Err(format!(
            "its first latitude {}° is not one of the {} Gaussian latitudes of an N{n} grid, \
             so its {} {} no latitude to sit on",
            p.lat_first,
            nodes.len(),
            counted(p.nj, "row"),
            if p.nj == 1 { "has" } else { "have" }
        ));
    };
    let end = k.saturating_add(p.nj as usize);
    if p.nj < 1 || end > nodes.len() {
        return Err(format!(
            "its {} rows from the first latitude {}° run past the last of the {} Gaussian \
             latitudes of an N{n} grid",
            p.nj,
            p.lat_first,
            nodes.len()
        ));
    }
    let run = nodes[k..end].to_vec();
    let last = run[run.len() - 1];
    if (last - p.lat_last).abs() > NODE_MATCH_EPS {
        return Err(format!(
            "its {} from the first latitude {}° {} at {last}°, not at its last latitude \
             {}° (an N{n} grid)",
            counted(p.nj, "row"),
            p.lat_first,
            if p.nj == 1 { "ends" } else { "end" },
            p.lat_last
        ));
    }
    Ok(run)
}

impl GaussianParams {
    /// Why this regular Gaussian grid's rows cannot be placed, or `None` when
    /// they can (#1986).
    ///
    /// A grid with all `2N` rows is global and always placeable. A grid cut to
    /// a band, or to one row, needs its first latitude to be one of the `2N`
    /// Gauss-Legendre latitudes, the band to stay inside them, and its last row
    /// to land on the stated last latitude, each within a millidegree. eccodes
    /// refuses the same grids (`Failed to find index for latitude`), and a
    /// reader declines them rather than draw the band from the pole.
    ///
    /// An `N` above this reader's limit (today 10,000, which a release may
    /// change) is refused whatever the rows: no real grid is that fine (O8000
    /// is the finest in use), and the table of latitudes costs time
    /// quadratic in `N`, which a hostile file would spend when it is opened.
    ///
    /// The returned text is worded for a person and may change; it is an
    /// explanation, not something to parse.
    ///
    /// A global grid (`nj == 2N`) is placed even when `lat_first` is no node:
    /// all `2N` rows mean exactly one thing, so the file's rows are repaired to
    /// the nodes rather than refused.
    pub fn row_placement_refusal(&self) -> Option<String> {
        // In `u64`: `N` is a 32-bit count a file states, and `2N` of a hostile
        // one overflows `u32`.
        let rows = 2 * u64::from(self.n_parallels);
        // The cap comes first, so a global grid of a hostile `N` builds no
        // table either. A band cannot have more rows than the grid.
        if self.n_parallels > MAX_PARALLELS {
            return Some(format!(
                "the Gaussian grid cannot be placed: an N{} Gaussian grid is finer than any \
                 this build places (up to N{MAX_PARALLELS})",
                self.n_parallels
            ));
        }
        if u64::from(self.nj) > rows {
            return Some(format!(
                "the Gaussian grid cannot be placed: its {} rows do not fit in the {rows} \
                 Gaussian latitudes of an N{} grid",
                self.nj, self.n_parallels
            ));
        }
        if u64::from(self.nj) == rows {
            return None;
        }
        let mut nodes = gaussian_latitudes(self.n_parallels);
        if self.lat_first <= self.lat_last {
            nodes.reverse();
        }
        node_run(self, &nodes)
            .err()
            .map(|why| format!("the Gaussian grid cannot be placed: {why}"))
    }
}

/// The largest `N` a Gaussian grid is placed for. Real grids stop at O8000; the
/// table of latitudes costs about 2 s at this `N` and grows quadratically.
const MAX_PARALLELS: u32 = 10_000;

/// How far `lat_first` may sit from a Gauss–Legendre node, in degrees, and
/// still name it. A GRIB1 corner is in whole millidegrees, so it can be off its
/// node by half of one.
const NODE_MATCH_EPS: f64 = 1e-3;

/// Precomputed inverse map for a Gaussian source grid. Holds the cached
/// row latitudes ordered to match the grid's `lat_first` → `lat_last`
/// scan direction, so `inverse` does one bracket search per call without
/// touching the global Gauss–Legendre cache or re-reversing the vec.
///
/// Build once outside the warp loop; call `inverse` per output pixel.
#[derive(Debug, Clone, PartialEq)]
pub struct GaussianProjector {
    /// The grid this projector was built for.
    pub params: GaussianParams,
    row_lats: Vec<f64>,
    north_to_south: bool,
}

impl GaussianProjector {
    /// Precompute the node list for `params`. Build once outside a warp loop.
    ///
    /// The rows are the `nj` consecutive Gauss–Legendre nodes that start at the
    /// node `lat_first` names and run toward `lat_last`, so a grid cut to a
    /// band of latitude, or to a single row, is placed on its own nodes rather
    /// than from the pole (#1986). A global grid starts at the outermost node
    /// and is unchanged. When `lat_first` is within a millidegree of no
    /// node, or the run would pass the last node, no row can be named, so
    /// nothing is placed.
    pub fn new(params: GaussianParams) -> Self {
        let north_to_south = params.lat_first > params.lat_last;
        // A grid with no rows to sit on, or of an `N` too large to tabulate,
        // places nothing, as the forward map does for any unplaceable point.
        // A global grid is always placed (see `row_placement_refusal`).
        let mut row_lats = if params.n_parallels > MAX_PARALLELS {
            Vec::new()
        } else {
            gaussian_latitudes(params.n_parallels)
        };
        if !north_to_south {
            row_lats.reverse();
        }
        if u64::from(params.nj) != 2 * u64::from(params.n_parallels) {
            row_lats = node_run(&params, &row_lats).unwrap_or_default();
        }
        Self {
            params,
            row_lats,
            north_to_south,
        }
    }

    /// Fractional grid index for a geographic point, or `None` outside the
    /// grid's extent.
    pub fn inverse(&self, lat: f64, lon: f64) -> Option<GridIndex> {
        if !lat.is_finite() || !lon.is_finite() {
            return None;
        }
        let p = &self.params;
        if p.ni < 2 || p.nj < 2 {
            // Degenerate dimensions — the longitude interpolation step
            // would divide by zero, and the latitude bracket has no
            // useful row span. Real Gaussian grids always have N ≥ 1
            // parallels (and thus nj ≥ 2 rows); guard anyway.
            return None;
        }
        let min_lat = p.lat_first.min(p.lat_last);
        let max_lat = p.lat_first.max(p.lat_last);
        if !(min_lat..=max_lat).contains(&lat) {
            return None;
        }
        let (rel_lon, east_span) = eastward_rel_lon(p.lon_first, p.lon_last, p.ni, lon)?;
        let ew = east_span / (p.ni as f64 - 1.0);
        let i = rel_lon / ew;

        const BOUND_EPS: f64 = 1e-3;
        let last_row = self.row_lats.len().checked_sub(1)?;
        if self.north_to_south {
            if lat >= self.row_lats[0] - BOUND_EPS {
                return Some(GridIndex { i, j: 0.0 });
            }
            if lat <= self.row_lats[last_row] + BOUND_EPS {
                return Some(GridIndex {
                    i,
                    j: last_row as f64,
                });
            }
        } else {
            if lat <= self.row_lats[0] + BOUND_EPS {
                return Some(GridIndex { i, j: 0.0 });
            }
            if lat >= self.row_lats[last_row] - BOUND_EPS {
                return Some(GridIndex {
                    i,
                    j: last_row as f64,
                });
            }
        }
        self.row_between(lat).map(|j| GridIndex { i, j })
    }

    /// [`Self::inverse`], also answering points up to `margin` cells beyond the
    /// outer rows and columns (see
    /// [`GridGeometry::cell_inverse_at`](super::GridGeometry::cell_inverse_at)).
    /// Past the first or last row the rows have no root to bracket, so the
    /// row index runs on at that end row's own spacing.
    pub(crate) fn inverse_within(&self, lat: f64, lon: f64, margin: f64) -> Option<GridIndex> {
        if margin <= 0.0 {
            return self.inverse(lat, lon);
        }
        if !lat.is_finite() || !lon.is_finite() {
            return None;
        }
        let p = &self.params;
        if p.ni < 2 || p.nj < 2 {
            // Degenerate dimensions — the longitude interpolation step
            // would divide by zero, and the latitude bracket has no
            // useful row span. Real Gaussian grids always have N ≥ 1
            // parallels (and thus nj ≥ 2 rows); guard anyway.
            return None;
        }
        let min_lat = p.lat_first.min(p.lat_last);
        let max_lat = p.lat_first.max(p.lat_last);
        if !(min_lat..=max_lat).contains(&lat) {
            if margin <= 0.0 {
                return None;
            }
            let (rel_lon, east_span) =
                eastward_rel_lon_within(p.lon_first, p.lon_last, p.ni, lon, margin)?;
            let i = rel_lon / (east_span / (p.ni as f64 - 1.0));
            return self
                .row_past_the_ends(lat, margin)
                .map(|j| GridIndex { i, j });
        }
        let (rel_lon, east_span) =
            eastward_rel_lon_within(p.lon_first, p.lon_last, p.ni, lon, margin)?;
        let ew = east_span / (p.ni as f64 - 1.0);
        let i = rel_lon / ew;

        const BOUND_EPS: f64 = 1e-3;
        let last_row = self.row_lats.len().checked_sub(1)?;
        if self.north_to_south {
            if lat >= self.row_lats[0] - BOUND_EPS {
                return Some(GridIndex { i, j: 0.0 });
            }
            if lat <= self.row_lats[last_row] + BOUND_EPS {
                return Some(GridIndex {
                    i,
                    j: last_row as f64,
                });
            }
        } else {
            if lat <= self.row_lats[0] + BOUND_EPS {
                return Some(GridIndex { i, j: 0.0 });
            }
            if lat >= self.row_lats[last_row] - BOUND_EPS {
                return Some(GridIndex {
                    i,
                    j: last_row as f64,
                });
            }
        }
        self.row_between(lat).map(|j| GridIndex { i, j })
    }

    /// The fractional row of a latitude between the first and last rows: the
    /// first pair of adjacent rows that brackets it, and its place between
    /// them. `None` when no pair does.
    ///
    /// A binary search, since the rows are sorted the way they run; a linear
    /// walk cost O1280's 2,560 rows a comparison each on every pixel of a
    /// warp (#1759). The first bracketing pair is the one the walk found, so
    /// a latitude exactly on a row reads `row + 1.0` from the pair above it,
    /// as it always has.
    fn row_between(&self, lat: f64) -> Option<f64> {
        let rows = &self.row_lats;
        let last_row = rows.len().checked_sub(1)?;
        // Pairs whose far row is still past `lat` cannot bracket it; the first
        // pair that can is the next one.
        let row = if self.north_to_south {
            rows[1..].partition_point(|&lo| lo > lat)
        } else {
            rows[1..].partition_point(|&lo| lo < lat)
        };
        if row >= last_row {
            return None;
        }
        let (hi, lo) = (rows[row], rows[row + 1]);
        let inside = if self.north_to_south {
            lat <= hi && lat >= lo
        } else {
            lat >= hi && lat <= lo
        };
        if !inside {
            return None;
        }
        let span = hi - lo;
        if span == 0.0 {
            return Some(row as f64);
        }
        Some(row as f64 + (hi - lat) / span)
    }

    /// The row index of a latitude beyond the first or last row, run on at
    /// that end row's spacing to its neighbor, or `None` past `margin` rows.
    fn row_past_the_ends(&self, lat: f64, margin: f64) -> Option<f64> {
        let rows = &self.row_lats;
        let last = rows.len().checked_sub(1).filter(|&l| l > 0)?;
        // Each end's step, signed the way the rows run.
        let (first_step, last_step) = (rows[1] - rows[0], rows[last] - rows[last - 1]);
        let j = if (lat - rows[0]).abs() <= (lat - rows[last]).abs() {
            (lat - rows[0]) / first_step
        } else {
            last as f64 + (lat - rows[last]) / last_step
        };
        let n = u32::try_from(rows.len()).ok()?;
        within_margin(j, n, margin).then_some(j)
    }
}

// Forward geolocation: grid index → (lat, lon).

impl GaussianProjector {
    /// `(lat, lon)` of grid point `(i, j)` — the inverse of [`Self::inverse`].
    ///
    /// The row latitude is read straight from the cached Gauss–Legendre roots
    /// (already ordered to match the grid's scan direction), *not* interpolated:
    /// a Gaussian grid's rows are unevenly spaced by construction, so a linear
    /// formula would misplace every row but the first and last. Columns are
    /// evenly spaced in longitude, as on a regular lat/lon grid.
    pub fn grid_point_lonlat(&self, i: u32, j: u32) -> Option<(f64, f64)> {
        let p = &self.params;
        if p.ni < 1 || p.nj < 1 {
            return None;
        }
        let lat = *self.row_lats.get(j as usize)?;
        let ew = lon_step(p.lon_first, p.lon_last, p.ni);
        Some((lat, p.lon_first + i as f64 * ew))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::near;

    #[test]
    fn gaussian_n32_node_count_and_symmetry() {
        let lats = gaussian_latitudes(32);
        assert_eq!(lats.len(), 64);
        assert!(near(lats[0], 87.8638, 1e-3));
        assert!(near(lats[63], -87.8638, 1e-3));
        for k in 0..32 {
            assert!(near(lats[k] + lats[63 - k], 0.0, 1e-9), "row {k} symmetry");
        }
    }

    #[test]
    fn gaussian_n48_first_node_pins() {
        let lats = gaussian_latitudes(48);
        assert_eq!(lats.len(), 96);
        assert!(near(lats[0], 88.5722, 1e-3));
    }

    #[test]
    fn gaussian_inverse_equator_lands_mid_grid() {
        let p = GaussianParams {
            ni: 128,
            nj: 64,
            lat_first: 87.8638,
            lon_first: 0.0,
            lat_last: -87.8638,
            lon_last: 357.188,
            n_parallels: 32,
        };
        let idx = gaussian_inverse(&p, 0.0, 180.0).expect("equator");
        assert!(idx.j >= 31.0 && idx.j <= 32.0, "j = {}", idx.j);
    }

    #[test]
    fn gaussian_inverse_handles_antimeridian_origin_grid() {
        // Column longitudes run 180 → 270 → 0 → 90 (`lon_last` numerically
        // below `lon_first`); the eastward span must unwrap like the lat/lon
        // inverse instead of collapsing to a reversed sliver.
        let p = GaussianParams {
            ni: 4,
            nj: 64,
            lat_first: 87.8638,
            lon_first: 180.0,
            lat_last: -87.8638,
            lon_last: 90.0,
            n_parallels: 32,
        };
        let projector = GaussianProjector::new(p);
        assert!(near(
            projector.inverse(0.0, 270.0).expect("col 1").i,
            1.0,
            1e-9
        ));
        assert!(near(
            projector.inverse(0.0, 0.0).expect("col 2 at 360°").i,
            2.0,
            1e-9
        ));
        // This grid is global (270° span + 90° step = 360°): the seam gap
        // maps past `ni - 1` for the periodic sampler to wrap.
        assert!(near(
            projector.inverse(0.0, 135.0).expect("seam gap").i,
            3.5,
            1e-9
        ));
    }

    #[test]
    fn gaussian_inverse_returns_none_outside_lat_range() {
        let p = GaussianParams {
            ni: 128,
            nj: 64,
            lat_first: 87.8638,
            lon_first: 0.0,
            lat_last: -87.8638,
            lon_last: 357.188,
            n_parallels: 32,
        };
        // Lat outside the [-87.86, 87.86] band.
        assert!(gaussian_inverse(&p, 95.0, 0.0).is_none());
        // Lon outside the [0, 357.188] band even after wrap normalization —
        // pass a far-away value and force a tiny longitude range.
        let narrow = GaussianParams {
            lon_first: 100.0,
            lon_last: 110.0,
            ..p
        };
        assert!(gaussian_inverse(&narrow, 0.0, 200.0).is_none());
    }

    #[test]
    fn gaussian_inverse_handles_south_to_north_ordering() {
        // Some producers list rows south-to-north (`lat_first < lat_last`).
        // Verify the inverse map still locates rows correctly.
        let p = GaussianParams {
            ni: 128,
            nj: 64,
            lat_first: -87.8638,
            lon_first: 0.0,
            lat_last: 87.8638,
            lon_last: 357.188,
            n_parallels: 32,
        };
        let idx = gaussian_inverse(&p, -87.8638, 0.0).expect("southernmost");
        assert!(near(idx.j, 0.0, 1e-3), "south-to-north start at j=0");
        let idx = gaussian_inverse(&p, 87.8638, 0.0).expect("northernmost");
        assert!(near(idx.j, 63.0, 1e-3), "north end at j=last");
        // An equator-ish lat lands mid-grid.
        let mid = gaussian_inverse(&p, 0.0, 180.0).expect("mid");
        assert!(mid.j >= 31.0 && mid.j <= 32.0);
    }

    #[test]
    fn gaussian_latitudes_cache_hits_on_second_call() {
        // Force a fresh N value so we hit the build path then the cache.
        let _ = gaussian_latitudes(96);
        let cached = gaussian_latitudes(96);
        assert_eq!(cached.len(), 192);
    }

    #[test]
    fn gaussian_inverse_boundary_clamps() {
        let p = GaussianParams {
            ni: 128,
            nj: 64,
            lat_first: 87.8638,
            lon_first: 0.0,
            lat_last: -87.8638,
            lon_last: 357.188,
            n_parallels: 32,
        };
        let idx = gaussian_inverse(&p, 87.8638, 0.0).expect("northern boundary");
        assert!(near(idx.j, 0.0, 1e-3));
    }

    #[test]
    fn gaussian_inverse_rejects_nonfinite() {
        let p = GaussianParams {
            ni: 128,
            nj: 64,
            lat_first: 87.8638,
            lon_first: 0.0,
            lat_last: -87.8638,
            lon_last: 357.188,
            n_parallels: 32,
        };
        assert!(gaussian_inverse(&p, f64::NAN, 0.0).is_none());
        assert!(gaussian_inverse(&p, 0.0, f64::INFINITY).is_none());
    }

    // Reduced (thinned) grids: the octahedral rule and the expansion onto a
    // regular raster.

    /// The octahedral rule, against the shapes it must accept and reject.
    ///
    /// Transcribed from eccodes' `is_pl_octahedral`, so the cases that matter
    /// are the ordering ones: a rise after a fall, or a second plateau, is a
    /// grid whose widths happen to move in fours without being octahedral, and
    /// the arithmetic shortcut of checking one row against `4N + 16` would take
    /// all of them.
    #[test]
    fn octahedral_pl_recognizes_the_shape_not_the_arithmetic() {
        // The real thing: rise by four to the equator, one plateau, fall by
        // four. This is `O32`, the shape of the committed fixture.
        let northern: Vec<u32> = (0..32).map(|row| 20 + 4 * row).collect();
        let octahedral: Vec<u32> = northern
            .iter()
            .copied()
            .chain(northern.iter().rev().copied())
            .collect();
        assert_eq!(octahedral.len(), 64);
        assert!(is_octahedral_pl(&octahedral));

        // A classic reduced grid's widths do not move in fours.
        assert!(!is_octahedral_pl(&[18, 25, 36, 40, 45, 54]));
        // Steps of the right size in the wrong order: falls, then rises again.
        assert!(!is_octahedral_pl(&[20, 24, 20, 24]));
        // A plateau before any rise.
        assert!(!is_octahedral_pl(&[20, 20, 24, 28]));
        // Two plateaux — only the equator may repeat.
        assert!(!is_octahedral_pl(&[20, 24, 24, 24, 20]));
        // A step of the wrong size, everything else right.
        assert!(!is_octahedral_pl(&[20, 24, 30, 34]));
        // Monotone rise with no fall is still octahedral by this rule: eccodes
        // asks about the steps, not about symmetry, and a caller that needs a
        // whole globe checks the row count against `Nj` itself.
        assert!(is_octahedral_pl(&[20, 24, 28, 32]));

        // Degenerate inputs answer as eccodes does — no step, no disagreement.
        assert!(is_octahedral_pl(&[]));
        assert!(is_octahedral_pl(&[20]));
    }

    /// A width near `u32::MAX` cannot make the step arithmetic wrap.
    ///
    /// The list is read from an untrusted file, so the differences are taken in
    /// `i64`: in `u32` the subtraction below would underflow and, in release,
    /// wrap to a number that is not `4` and not `-4` — the right answer by
    /// accident, from arithmetic that is wrong.
    #[test]
    fn octahedral_pl_does_not_wrap_on_hostile_widths() {
        assert!(!is_octahedral_pl(&[u32::MAX, 0]));
        assert!(!is_octahedral_pl(&[0, u32::MAX]));
        assert!(is_octahedral_pl(&[u32::MAX - 4, u32::MAX]));
    }

    fn vals(xs: &[f64]) -> Vec<Option<f64>> {
        xs.iter().map(|&x| Some(x)).collect()
    }

    #[test]
    fn widest_rows_map_one_to_one() {
        // A full-width row is copied through unchanged.
        let out = expand_reduced_to_regular(&vals(&[10.0, 20.0, 30.0, 40.0]), &[4]);
        assert_eq!(out, vals(&[10.0, 20.0, 30.0, 40.0]));
    }

    #[test]
    fn narrow_row_maps_by_longitude_and_wraps_at_antimeridian() {
        // Row of 4 points (a,b,c,d at 0°, 90°, 180°, 270°) widened to the
        // raster's 8 columns (0°, 45°, …, 315°) — 8 because a second row is
        // that wide, which is the only way a raster gets wider than a row.
        // Each output column takes its nearest-longitude source point, and the
        // last column (315°) wraps to a (at 360°≡0°) — not to d, which a
        // proportional-index stretch would wrongly pick.
        let mut raw = vals(&[1.0, 2.0, 3.0, 4.0]);
        raw.extend(vals(&[0.0; 8]));
        let out = expand_reduced_to_regular(&raw, &[4, 8]);
        assert_eq!(out.len(), 16, "two rows of the raster's 8 columns");
        assert_eq!(
            &out[0..8],
            &vals(&[1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0, 1.0])[..]
        );
    }

    #[test]
    fn two_point_row_wraps() {
        // [a,b] at 0°/180° → 4 columns at 0°/90°/180°/270°: a, b, b, a (the 90°
        // and 270° ties round up / wrap).
        let mut raw = vals(&[1.0, 2.0]);
        raw.extend(vals(&[0.0; 4]));
        let out = expand_reduced_to_regular(&raw, &[2, 4]);
        assert_eq!(out.len(), 8, "two rows of the raster's 4 columns");
        assert_eq!(&out[0..4], &vals(&[1.0, 2.0, 2.0, 1.0])[..]);
    }

    #[test]
    fn single_point_row_fills_width() {
        // A one-point polar row spreads across the whole width.
        let mut raw = vals(&[7.0]);
        raw.extend(vals(&[0.0; 3]));
        let out = expand_reduced_to_regular(&raw, &[1, 3]);
        assert_eq!(out.len(), 6, "two rows of the raster's 3 columns");
        assert_eq!(&out[0..3], &vals(&[7.0, 7.0, 7.0])[..]);
    }

    #[test]
    fn masked_points_are_preserved() {
        let row = vec![Some(1.0), None, Some(3.0)];
        let out = expand_reduced_to_regular(&row, &[3]);
        assert_eq!(out, vec![Some(1.0), None, Some(3.0)]);
    }

    /// Every count here is eccodes 2.48's `numberOfDataPointsExpected` for the
    /// committed N32 fixtures (`reduced_gg_n32.grib1`,
    /// `reduced_gaussian_pressure_level.grib2`) with these corners set. The
    /// 0..90 cut is the umbrella's `reduced_gg_n32_sub_area*` fixtures, which
    /// store 1586 of 6114 points.
    #[test]
    fn an_area_cut_stores_the_points_of_each_full_circle_inside_its_corners() {
        const N32: [u32; 64] = [
            20, 27, 36, 40, 45, 50, 60, 64, 72, 75, 80, 90, 90, 96, 100, 108, 108, 120, 120, 120,
            128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128,
            128, 128, 128, 128, 128, 128, 128, 120, 120, 120, 108, 108, 100, 96, 90, 90, 80, 75,
            72, 64, 60, 50, 45, 40, 36, 27, 20,
        ];
        for precision in [1e-3, 1e-6] {
            let count = |lo1, lo2| reduced_gaussian_sub_area_points(lo1, lo2, &N32, precision);
            assert_eq!(count(0.0, 90.0), Some(1586));
            assert_eq!(count(10.0, 100.0), Some(1536));
            assert_eq!(count(350.0, 20.0), Some(530));
            assert_eq!(count(-30.0, 30.0), Some(1032));
            assert_eq!(count(90.0, 90.0), Some(52));
            assert_eq!(count(5.5, 5.6), Some(0));
            // Two steps short of the circle is still a cut; one step short is
            // the whole grid.
            assert_eq!(count(0.0, 354.375), Some(6066));
            assert_eq!(count(0.0, 357.1875), Some(6114));
            assert_eq!(count(0.0, 360.0), Some(6114));
        }
        // A last longitude a little short of the circle's last point is the
        // whole circle within GRIB1's millidegree, and a cut within GRIB2's
        // micro-degree (eccodes' `correctWestEast`).
        assert_eq!(
            reduced_gaussian_sub_area_points(0.0, 357.187, &N32, 1e-3),
            Some(6114)
        );
        assert_eq!(
            reduced_gaussian_sub_area_points(0.0, 357.187, &N32, 1e-6),
            Some(6090)
        );
        assert_eq!(reduced_gaussian_sub_area_points(0.0, 90.0, &[], 1e-6), None);
        assert_eq!(
            reduced_gaussian_sub_area_points(0.0, 90.0, &[0, 0], 1e-6),
            None
        );
        assert_eq!(
            reduced_gaussian_sub_area_points(0.0, f64::NAN, &N32, 1e-6),
            None
        );
    }

    /// eccodes' global test (`LatlonReduced.cc`): the gap the corners leave
    /// must be under two steps of the widest row.
    #[test]
    fn a_reduced_grid_is_global_only_when_its_corners_close_the_circle() {
        // The committed 10° reduced lat/lon fixture: 0..350 with 36 points on
        // the equator leaves one step, so it is global.
        let pl_10deg = [
            1, 6, 12, 18, 23, 28, 31, 34, 35, 36, 35, 34, 31, 28, 23, 18, 12, 6, 1,
        ];
        assert!(reduced_grid_is_global(0.0, 350.0, &pl_10deg));
        // A classic N32 states the reference grid's east edge, 357.1875, on a
        // 128-point equator; an octahedral O32 states the same corner on a
        // 144-point one. Both are global.
        assert!(reduced_grid_is_global(0.0, 357.1875, &[20, 128, 20]));
        assert!(reduced_grid_is_global(0.0, 357.1875, &[20, 144, 20]));
        // Written from -180, and with the seam duplicated.
        assert!(reduced_grid_is_global(-180.0, 170.0, &pl_10deg));
        assert!(reduced_grid_is_global(0.0, 360.0, &pl_10deg));
        // Running east across the antimeridian, last below first.
        assert!(reduced_grid_is_global(180.0, 170.0, &pl_10deg));

        // A gap of exactly two steps is local (eccodes' `<`).
        assert!(!reduced_grid_is_global(0.0, 340.0, &pl_10deg));
        // So is an N32 ending at 354.375, which eccodes' Gaussian test
        // (`is_gaussian_global`) calls global: a known difference.
        assert!(!reduced_grid_is_global(0.0, 354.375, &[20, 128, 20]));
        // A westward-scanned 350..0 reads eastward, as eccodes reads it: 10°.
        assert!(!reduced_grid_is_global(350.0, 0.0, &pl_10deg));
        // The review's case: rows over 0..100.
        assert!(!reduced_grid_is_global(0.0, 100.0, &pl_10deg));
        assert!(!reduced_grid_is_global(170.0, -170.0, &pl_10deg));
        assert!(!reduced_grid_is_global(0.0, 0.0, &pl_10deg));
        // Nothing to test against.
        assert!(!reduced_grid_is_global(0.0, 350.0, &[]));
        assert!(!reduced_grid_is_global(f64::NAN, 350.0, &pl_10deg));
        assert!(!reduced_grid_is_global(0.0, f64::INFINITY, &pl_10deg));
    }

    #[test]
    fn multiple_rows_are_widened_independently() {
        // Row 0: 2 points widened to 4; row 1: already 4 wide.
        let raw = vals(&[1.0, 2.0, 10.0, 20.0, 30.0, 40.0]);
        let out = expand_reduced_to_regular(&raw, &[2, 4]);
        assert_eq!(out.len(), 8);
        assert_eq!(&out[0..4], &vals(&[1.0, 2.0, 2.0, 1.0])[..]);
        assert_eq!(&out[4..8], &vals(&[10.0, 20.0, 30.0, 40.0])[..]);
    }

    #[test]
    fn a_short_values_slice_pads_the_missing_rows() {
        // A truncated field must not index out of bounds: the rows it does not
        // reach come back masked rather than panicking.
        let out = expand_reduced_to_regular(&vals(&[1.0, 2.0]), &[2, 4]);
        assert_eq!(out.len(), 8);
        assert_eq!(&out[4..8], &[None, None, None, None]);
    }

    #[test]
    fn raster_width_is_the_widest_row() {
        assert_eq!(reduced_raster_width(&[20, 27, 128, 27, 20]), 128);
        assert_eq!(reduced_raster_width(&[]), 0, "no rows, no raster");
    }

    #[test]
    fn raster_lon_last_is_derived_from_the_width_not_the_file() {
        // Classic N32: the widest row is 128, and 127·360/128 = 357.1875 is
        // exactly the `lo2` ECMWF writes into the section, so nothing moves.
        assert!((reduced_raster_lon_last(0.0, 128) - 357.1875).abs() < 1e-9);
        // Octahedral O32: the widest row is 144, but the same file still
        // declares 357.1875 (the 4N reference grid). The raster's last column
        // is at 357.5, and using the declared value would shift it west.
        assert!((reduced_raster_lon_last(0.0, 144) - 357.5).abs() < 1e-9);
        // A one-column raster's only column is its first.
        assert_eq!(reduced_raster_lon_last(0.0, 1), 0.0);
        // Degenerate: no columns, no offset to apply.
        assert_eq!(reduced_raster_lon_last(-180.0, 0), -180.0);
    }

    /// The linear walk `row_between` replaced, kept as its reference.
    fn row_between_by_walking(p: &GaussianProjector, lat: f64) -> Option<f64> {
        let rows = &p.row_lats;
        for row in 0..rows.len().saturating_sub(1) {
            let (hi, lo) = (rows[row], rows[row + 1]);
            let inside = if p.north_to_south {
                lat <= hi && lat >= lo
            } else {
                lat >= hi && lat <= lo
            };
            if inside {
                let span = hi - lo;
                if span == 0.0 {
                    return Some(row as f64);
                }
                return Some(row as f64 + (hi - lat) / span);
            }
        }
        None
    }

    #[test]
    fn the_row_search_answers_as_the_walk_did() {
        for (lat_first, lat_last) in [(87.8638, -87.8638), (-87.8638, 87.8638)] {
            let p = GaussianProjector::new(GaussianParams {
                ni: 128,
                nj: 64,
                lat_first,
                lon_first: 0.0,
                lat_last,
                lon_last: 357.1875,
                n_parallels: 32,
            });
            let mut lats: Vec<f64> = (-9000..=9000).map(|k| f64::from(k) * 0.01).collect();
            // Every row exactly, and either side of it.
            for &row in &p.row_lats {
                lats.extend([row, row.next_up(), row.next_down()]);
            }
            lats.extend([f64::NAN, f64::INFINITY, f64::NEG_INFINITY]);
            for lat in lats {
                let got = p.row_between(lat);
                let want = row_between_by_walking(&p, lat);
                assert!(
                    got == want || (got.is_none() && want.is_none()),
                    "{lat_first}: lat {lat}: {got:?} != {want:?}"
                );
            }
        }
    }

    /// Point 0 of a short row is shown by the columns either side of the
    /// seam, and a column already showing the nearest point is kept.
    #[test]
    fn the_column_showing_a_point_wraps_at_the_seam() {
        let nearest = ReducedNearest::new(&[2, 8], 8, 0.0, |j| Some([10.0, 0.0][j])).unwrap();
        // Row 0's point 0 is shown by columns 6, 7, 0 and 1; point 1 by 2..=5.
        for (i, want) in [
            (7.9, 7.9),
            (-0.3, -0.3),
            (1.2, 1.2),
            (2.2, 1.0 + INSIDE_HALF_CELL),
            (5.6, 5.6),
            (5.4, 6.0 - INSIDE_HALF_CELL),
        ] {
            let got = nearest.column_showing(0, 2, i);
            assert!((got - want).abs() < 1e-12, "{i}: {got} != {want}");
        }
        let got = nearest.column_showing(1, 2, 6.4);
        assert!((got - (5.0 + INSIDE_HALF_CELL)).abs() < 1e-12, "{got}");
        // 8 columns of 8 points: every column is its own run.
        for k in 0..8 {
            let i = f64::from(k) + 0.3;
            assert_eq!(nearest.column_showing(k as usize, 8, i), i);
        }
    }

    /// A reduced lat/lon grid from pole to pole with `pl` points per row,
    /// placed as the readers place one: a global lat/lon raster as wide as
    /// its widest row.
    fn reduced_latlon(pl: &[u32]) -> crate::projection::GridGeometry {
        let ni = reduced_raster_width(pl);
        crate::projection::GridGeometry::LatLon(crate::projection::LatLonParams {
            ni,
            nj: pl.len() as u32,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 360.0 - 360.0 / f64::from(ni),
        })
    }

    /// The most rows the search measures for any point of a lattice over the
    /// globe, polar caps sampled finely, and the farthest the row it answers
    /// is from the row it started on.
    fn widest_search(
        geometry: &crate::projection::GridGeometry,
        pl: &[u32],
        lons: u32,
    ) -> (usize, usize) {
        let nearest = geometry
            .reduced_nearest(pl)
            .expect("the rows fit the raster");
        let inverse = geometry.inverse_at();
        let lats = (0..=360)
            .map(|k| -90.0 + f64::from(k) * 0.5)
            .chain((0..=200).flat_map(|k| {
                let t = f64::from(k) * 0.025;
                [90.0 - t, -90.0 + t]
            }));
        let (mut measured, mut moved) = (0, 0);
        for lat in lats {
            for k in 0..lons {
                let lon = 360.0 * f64::from(k) / f64::from(lons);
                let Some(idx) = inverse(lat, lon) else {
                    continue;
                };
                let Some((r, _, m)) = nearest.search(lat, lon, idx) else {
                    continue;
                };
                measured = measured.max(m);
                moved = moved.max(r.abs_diff(idx.j.round() as usize));
            }
        }
        (measured, moved)
    }

    /// The review's list (#1781): 65,535 rows (GRIB1's 16-bit `Nj`), two
    /// points on the first and one on every other. Every point but one is on
    /// the meridian of column 0, so a point east of 90°E is nearest the pole
    /// and the walk measured every row between (65,535 for one point). The
    /// search now stops 32 rows out each way, so it measures at most 65.
    #[test]
    fn rows_of_one_point_cost_a_bounded_search() {
        let mut pl = vec![1u32; 65_535];
        pl[0] = 2;
        let geometry = reduced_latlon(&pl);
        let (measured, moved) = widest_search(&geometry, &pl, 13);
        assert!(measured <= 65, "{measured} rows measured for one point");
        // The points the walk ran long for still move off their own row
        // toward a nearer point, as far as the reach allows: the search is
        // bounded rather than declined.
        assert_eq!(moved, 32, "the farthest row answered");
    }

    /// The bound is far from what standard grids search, so on them the
    /// answer is still the nearest point on the sphere: N32 as eccodes lays
    /// it out, octahedral O32 and O320, and reduced lat/lon at 1° and 0.1°
    /// with `round(360/Δ·cos φ)` points a row, empty at the poles or not.
    #[test]
    fn standard_grids_search_far_inside_the_bound() {
        const N32: [u32; 64] = [
            20, 27, 36, 40, 45, 50, 60, 64, 72, 75, 80, 90, 90, 96, 100, 108, 108, 120, 120, 120,
            128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128,
            128, 128, 128, 128, 128, 128, 128, 120, 120, 120, 108, 108, 100, 96, 90, 90, 80, 75,
            72, 64, 60, 50, 45, 40, 36, 27, 20,
        ];
        let gaussian = |n: u32, pl: &[u32]| {
            let ni = reduced_raster_width(pl);
            let lat = gaussian_latitudes(n)[0];
            crate::projection::GridGeometry::Gaussian(GaussianParams {
                ni,
                nj: 2 * n,
                lat_first: lat,
                lon_first: 0.0,
                lat_last: -lat,
                lon_last: 360.0 - 360.0 / f64::from(ni),
                n_parallels: n,
            })
        };
        let octahedral = |n: u32| {
            let half: Vec<u32> = (0..n).map(|j| 20 + 4 * j).collect();
            half.iter()
                .chain(half.iter().rev())
                .copied()
                .collect::<Vec<_>>()
        };
        let latlon = |step: f64, least: u32| {
            let nj = (180.0 / step).round() as usize + 1;
            (0..nj)
                .map(|j| {
                    let lat = (90.0 - j as f64 * step).to_radians();
                    ((360.0 / step * lat.cos()).round() as u32).max(least)
                })
                .collect::<Vec<_>>()
        };
        let mut grids = vec![("N32", gaussian(32, &N32), N32.to_vec())];
        for n in [32, 320] {
            let pl = octahedral(n);
            grids.push(("octahedral", gaussian(n, &pl), pl));
        }
        for (step, least) in [(1.0, 0), (1.0, 1), (0.1, 0)] {
            let pl = latlon(step, least);
            grids.push(("reduced lat/lon", reduced_latlon(&pl), pl));
        }
        for (name, geometry, pl) in &grids {
            let (measured, moved) = widest_search(geometry, pl, 97);
            assert!(
                measured <= 2 && moved <= 1,
                "{name} of {} rows: {measured} rows measured, moved {moved}",
                pl.len()
            );
        }
    }
}

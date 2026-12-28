//! A type that finds the nearest cell in a grid stored as a list of cell
//! centers. [`cf`](crate::cf) uses it to place those grids.
//!
//! Most grids follow a formula, so the cell under a point can be computed.
//! Some don't: a NetCDF file with 2-D latitude and longitude arrays, GRIB2
//! template 3.204, and ICON's template 3.101 list the center of every cell
//! instead. Drawing a field onto a map asks, for each pixel, which cell lies
//! under it. [`SpatialIndex`] answers that question for these grids, so they
//! draw the same way as every other grid. [`IndexCoords`] is the plain list of
//! centers an index is built from, the form it is saved and sent in.
//!
//! # Why the index works in three dimensions
//!
//! Searching in latitude and longitude needs special cases at the 180°
//! meridian, where +179.9° and −179.9° are neighbors, and at the poles, where
//! every longitude meets. Turning each center into a point on a unit sphere in
//! three dimensions removes both: a pair across the meridian is just two
//! nearby points, and the poles are ordinary points.
//!
//! The answer is still the right one. The straight-line distance between two
//! points on a unit sphere is `2·sin(θ/2)` for the angle `θ` between them,
//! which only grows as `θ` grows from 0 to π. So the center nearest in a
//! straight line is also nearest along the Earth's surface, and an ordinary
//! k-d tree gives the right answer. A test checks this rather than taking it
//! on trust.
//!
//! # Nearest only
//!
//! The index answers with a cell, not a position inside one. Cells next to
//! each other in the list need not be next to each other on the Earth: a
//! tripolar ocean grid folds over, so `(i, j)` and `(i + 1, j)` can be far
//! apart. Blending between neighboring cells would then be meaningless, so the
//! index reports [`GridResampling::NearestOnly`], and drawing uses the nearest
//! cell only.

use crate::projection::{GridFingerprint, GridIndex, GridResampling, LonLatBox};

/// Nearest-cell lookup over an explicit list of cell centers.
///
/// Build is `O(n log n)` and the query is `O(log n)` on well-distributed
/// centers. The tree is a permutation of cell indices with the median at the
/// middle of each range, so it costs one `u32` per cell beyond the coordinates
/// themselves.
///
/// `Clone` is cheap: the centers and the tree are shared, so a clone costs two
/// reference counts, not the 28 bytes a cell the index holds (#420; an ICON
/// global grid is 2,949,120 cells, about 83 MB). `PartialEq` is `O(n)` and,
/// at a million cells, reads about 28 MB. It does not belong on a per-repaint
/// path: key a cache on [`fingerprint`](Self::fingerprint), which is computed
/// once, when the index is built.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(try_from = "IndexCoords", into = "IndexCoords")
)]
pub struct SpatialIndex {
    ni: u32,
    nj: u32,
    /// Cell centers as unit vectors, one a slot. Without [`cells`](Self::cells)
    /// a slot is a cell, in row-major `j * ni + i` order, and a center the
    /// source left non-finite (a NetCDF fill value in a coordinate variable)
    /// is stored so indices stay aligned, but never entered into the tree, so
    /// it can never be returned.
    xyz: std::sync::Arc<[[f64; 3]]>,
    /// For an index built with [`SpatialIndex::from_cells`], the cell each
    /// slot is the center of, strictly ascending: the grid's other cells have
    /// no center and take no memory. `None` when every cell has a slot.
    cells: Option<std::sync::Arc<[u32]>>,
    /// Slots, permuted into k-d tree order. Excludes non-finite centers.
    tree: std::sync::Arc<[u32]>,
    /// Chord beyond which a query is off the grid rather than near its edge.
    max_chord: f64,
    /// The cutoff the grid's own nearest spacing gives, [`EDGE_SLACK`] times
    /// it, whatever [`with_max_distance`](Self::with_max_distance) set or
    /// the grid's coarser direction widened [`max_chord`](Self::max_chord)
    /// to. What [`same_place_deg`](Self::same_place_deg) is a fraction of
    /// (#2651). It follows from the centers, so it is not compared, hashed
    /// or written out.
    own_chord: f64,
    /// [`fingerprint`](Self::fingerprint)'s answer, computed when the centers
    /// or the cutoff are set, so asking it is free.
    fingerprint: u64,
    /// [`lonlat_bbox`](Self::lonlat_bbox)'s answer, worked out the first time
    /// it is asked and shared by every clone, like the centers it is read
    /// from. A fresh cell whenever the cutoff is set, which the answer reads.
    /// The walk visits every center: about 1.3 s for 15 million cells, once
    /// per decode of a slice before it was kept (#1807).
    bbox: std::sync::Arc<std::sync::OnceLock<Option<LonLatBox>>>,
}

impl PartialEq for SpatialIndex {
    /// Every center, every tree entry and the cutoff, as the derived
    /// comparison read them before they were shared, so a grid with a `NaN`
    /// center still does not equal its own copy (#1273). The cached
    /// fingerprint is left out: it follows from the rest.
    fn eq(&self, other: &Self) -> bool {
        self.ni == other.ni
            && self.nj == other.nj
            && self.xyz == other.xyz
            && self.cells == other.cells
            && self.tree == other.tree
            && self.max_chord == other.max_chord
    }
}

/// How far past the grid's own spacing a query may sit and still be counted as
/// inside it, as a multiple of the 95th-percentile center spacing.
///
/// A lookup grid has no formula to say "outside", so without a cutoff every
/// query returns *some* cell and a regional grid warped onto a world map paints
/// the entire map with its edge cells. Two is loose enough not to punch holes
/// where a curvilinear grid's spacing varies, and tight enough that a point a
/// couple of cells off the edge is refused.
///
/// The spacing it multiplies is each sampled center's distance to its
/// nearest other center. A grid whose rows are much closer than its columns
/// has a second term, [`CELL_SLACK`] times its cells' half diagonal
/// ([`SpatialIndex::max_chord`], #2650).
const EDGE_SLACK: f64 = 2.0;

/// How far past half a cell's diagonal a query may sit, as a multiple of the
/// 95th-percentile half diagonal, on a 2-D grid whose cells are measured
/// ([`SpatialIndex::max_chord`], #2650).
///
/// The farthest point inside a quad of four centers is its middle, half its
/// diagonal from each corner, so any factor of one or more leaves no hole in
/// a regular grid of any aspect. A grid whose rows are much closer than its
/// columns has that half diagonal at about half the column spacing, which
/// the nearest spacing, the row spacing, says nothing about. The factor is
/// smaller than [`EDGE_SLACK`] because the half diagonal is already the
/// farthest reach inside a cell, not a spacing: twice it drew a satellite
/// swath whose edge fields of view are 66 km apart across track 65 km past
/// its rim, where 1.25 times it draws 41 km past, with no hole (orchestrator
/// decision, PR #2652). A cell whose half diagonal is more than 1.25 times
/// the 95th percentile can have a hole at its middle.
const CELL_SLACK: f64 = 1.25;

/// How much farther than the nearest center to a quad's middle the nearest
/// of the quad's own corners may be, as a fraction, for the quad to count as
/// a cell (#2650). Not zero: the middle of a quad on two parallels, read
/// from the unit vectors, sits slightly poleward of the parallel halfway
/// between them.
const QUAD_MIDDLE_TOLERANCE: f64 = 0.01;

/// The side, in degrees of latitude and of longitude, of the square a single
/// cell with a position is framed over (#2614), and of the square a line of
/// cells with no extent across it is widened to when the line is a point
/// ([`SpatialIndex::render_window`]).
///
/// A grid of one searchable cell has no spacing to measure a cutoff from, so
/// its cutoff is the half diagonal of this square, about 0.707°: a world map
/// draws the cell over the disc that covers the square a lat/lon map draws it
/// over, rather than over the whole globe.
pub(crate) const SINGLE_CELL_SPAN_DEG: f64 = 1.0;

/// The fraction of the cutoff the grid's own nearest spacing gives
/// ([`EDGE_SLACK`] times it, as an angle) under which two centers'
/// latitudes, or longitudes, are taken as one (#2630): a hundredth of it, a
/// fiftieth of that spacing.
///
/// It is that cutoff, not [`SpatialIndex::max_chord`], because the
/// tolerance must stay under the gaps between the grid's own cells (#2651).
/// A cutoff set by [`SpatialIndex::with_max_distance`] can be any size, and
/// a hundredth of 6,000 km is more than a 0.5° grid's spacing: every gap
/// between its meridians counted as none, and a global grid reported 359.5°.
/// And the cutoff of a grid whose rows are much closer than its columns
/// follows the columns (#2650), while a span across its rows is still one
/// of its own.
///
/// It is relative because the noise it absorbs is. A center's longitude is
/// read back from its unit vector through `atan2`, which can put one
/// column's centers an ulp apart, and coordinates stored as float32 put them
/// a float step apart, 1.9e-6° at 21°E and 3e-5° past 256°. A column or
/// row whose spread across it is that small is a line, not a grid one
/// float step wide. Against the spacing, a 2 × 2 grid on rows a degree
/// apart takes any spread under about 0.02° as none, while a grid whose cells
/// really are 1e-3° apart has a cutoff of 2e-3° and keeps that spread.
const SAME_PLACE_FRACTION: f64 = 0.01;

/// The floor under that tolerance, in degrees, for an index whose cutoff is
/// zero or was set that small ([`SpatialIndex::with_max_distance`]): the
/// rounding of `atan2` and `asin`, which no spacing can be finer than.
const SAME_PLACE_FLOOR_DEG: f64 = 1e-9;

/// Cells sampled when measuring the grid's own spacing. Deterministic (a
/// stride, not a random draw) so the same grid always yields the same cutoff.
const SPACING_SAMPLES: usize = 1024;

impl SpatialIndex {
    /// Build an index over `ni × nj` cell centers given in degrees, row-major.
    ///
    /// Returns `None` if the lengths disagree with `ni × nj`, if either
    /// dimension is zero, or if no center is finite — a grid with nothing to
    /// find is not an index, and answering every query with `None` would look
    /// like a rendering bug rather than a malformed file.
    pub fn new(ni: u32, nj: u32, lats: &[f64], lons: &[f64]) -> Option<Self> {
        let n = (ni as usize).checked_mul(nj as usize)?;
        if n == 0 || lats.len() != n || lons.len() != n {
            return None;
        }
        // Collected straight into the shared slice: the iterator knows its
        // length, so this is one allocation, not a `Vec` copied into an `Arc`.
        // The tree addresses cells with `u32`, so a grid with more cells than
        // that has no index — narrowing the count would build the tree over a
        // silent prefix of the grid and answer every query from it. Unreachable
        // with today's readers (`lats` would have to be 32 GiB), which is why it
        // is a guard rather than an error.
        u32::try_from(n).ok()?;
        let xyz: std::sync::Arc<[[f64; 3]]> = lats
            .iter()
            .zip(lons)
            .map(|(&lat, &lon)| unit_vector(lat, lon))
            .collect();
        Self::over(ni, nj, xyz, None)
    }

    /// Build an index over the centers of only some of an `ni × nj` grid's
    /// cells: cell `cells[k]` (row-major, `j * ni + i`) is at `(lats[k],
    /// lons[k])` in degrees, and every other cell has no center.
    ///
    /// For a grid whose centers are mostly missing, which [`new`](Self::new)
    /// would hold a slot for each of: this costs memory and time in the
    /// centers given, not in `ni × nj` (#420). A cell is found only where it
    /// has a finite center, as with `new`, and the two answer every query
    /// alike over the same centers.
    ///
    /// Returns `None` if the three lengths differ, if `cells` is not strictly
    /// ascending or names a cell past `ni × nj`, if either dimension is zero,
    /// or if no center is finite.
    pub fn from_cells(ni: u32, nj: u32, cells: &[u32], lats: &[f64], lons: &[f64]) -> Option<Self> {
        let n = u32::try_from((ni as usize).checked_mul(nj as usize)?).ok()?;
        if n == 0 || lats.len() != cells.len() || lons.len() != cells.len() {
            return None;
        }
        if cells.windows(2).any(|w| w[0] >= w[1]) || cells.last().is_some_and(|&c| c >= n) {
            return None;
        }
        let xyz: std::sync::Arc<[[f64; 3]]> = lats
            .iter()
            .zip(lons)
            .map(|(&lat, &lon)| unit_vector(lat, lon))
            .collect();
        Self::over(ni, nj, xyz, Some(cells.into()))
    }

    /// The index over these slots: the tree, the cutoff and the fingerprint.
    fn over(
        ni: u32,
        nj: u32,
        xyz: std::sync::Arc<[[f64; 3]]>,
        cells: Option<std::sync::Arc<[u32]>>,
    ) -> Option<Self> {
        // At most `ni × nj`, which both callers hold to a `u32`.
        let n_u32 = u32::try_from(xyz.len()).ok()?;
        let finite = |k: &u32| xyz[*k as usize][0].is_finite();
        let count = (0..n_u32).filter(finite).count();
        if count == 0 {
            return None;
        }
        // Sized first and filled in place, for the reason `xyz` is collected
        // as it is: the tree is built where it will be kept.
        let mut tree: std::sync::Arc<[u32]> = std::iter::repeat_n(0, count).collect();
        let slots = std::sync::Arc::get_mut(&mut tree)?;
        for (slot, k) in slots.iter_mut().zip((0..n_u32).filter(finite)) {
            *slot = k;
        }
        build(slots, &xyz, 0);

        let mut index = Self {
            ni,
            nj,
            xyz,
            cells,
            tree,
            max_chord: f64::INFINITY,
            own_chord: f64::INFINITY,
            fingerprint: 0,
            bbox: std::sync::Arc::default(),
        };
        let spacing = index.measure_spacing();
        index.own_chord = spacing.map_or_else(single_cell_chord, |s| s.nearest * EDGE_SLACK);
        index.max_chord = spacing.map_or_else(single_cell_chord, |s| {
            (s.nearest * EDGE_SLACK).max(s.half_diagonal * CELL_SLACK)
        });
        index.fingerprint = index.measure_fingerprint();
        Some(index)
    }

    /// Override the cutoff with a great-circle distance in metres, against a
    /// sphere of `earth_radius_m`. For a caller that knows the grid's real cell
    /// size better than the centers do.
    pub fn with_max_distance(mut self, metres: f64, earth_radius_m: f64) -> Self {
        let theta = (metres / earth_radius_m).clamp(0.0, std::f64::consts::PI);
        self.max_chord = 2.0 * (theta / 2.0).sin();
        self.fingerprint = self.measure_fingerprint();
        self.bbox = std::sync::Arc::default();
        self
    }

    /// The cutoff: the chord on the unit sphere past which a query is off the
    /// grid, as [`nearest`](Self::nearest) applies it.
    ///
    /// Twice the grid's own spacing, unless
    /// [`with_max_distance`](Self::with_max_distance) set it, or on a 2-D
    /// grid whose cells are measured, 1.25 times their half diagonal where
    /// that is longer (#2650). The spacing is the 95th percentile, over
    /// sampled centers, of the distance from each to its nearest other
    /// center. The half diagonal is the 95th percentile of half the length
    /// of the pair of distances from a center to its farther array neighbor
    /// along each axis. So a grid whose rows are much closer than its
    /// columns is answered halfway between two columns.
    ///
    /// A center's cell is measured only when its nearest center is one of
    /// its array neighbors, and the middle of every quad of four centers
    /// around it has one of the quad's corners as its nearest center. Where
    /// the array's neighbors are not neighbors on the ground, as in a CF
    /// trajectory file whose rows are separate tracks, a mesh stored in no
    /// spatial order, or rows shuffled along one axis, the middle of a quad
    /// lies nearer other centers, and the grid has the cutoff of its nearest
    /// spacing alone. So do a list of cells (one row or one column), and a
    /// grid whose spacing is about the same both ways.
    ///
    /// A cell whose half diagonal is more than 1.25 times the 95th
    /// percentile can have a hole at its middle. The cutoff is one distance
    /// in every direction, so on a very anisotropic grid it reaches as far
    /// past the grid along its fine direction as along its coarse one: a
    /// grid whose rows are 0.001° apart under columns 1° apart is answered
    /// about 0.5° past its top and bottom rows.
    ///
    /// For a grid of one searchable cell, which has no spacing, the chord of
    /// half the diagonal of a 1° square, about 0.707° (it was infinite before
    /// 0.7.0, #2614). Zero when nearly all centers, about 95% or more of
    /// those sampled, share their place with another, so the centers measure
    /// no spacing: such an index finds a cell only at its exact center, and a
    /// caller placing a field on it should refuse it (#420).
    pub fn max_chord(&self) -> f64 {
        self.max_chord
    }

    /// The span, in degrees, under which two centers' latitudes or
    /// longitudes are one: [`SAME_PLACE_FRACTION`] of the cutoff the grid's
    /// own nearest spacing gives, whatever cutoff is set, and never under
    /// [`SAME_PLACE_FLOOR_DEG`].
    fn same_place_deg(&self) -> f64 {
        // That cutoff as an angle. A chord past the sphere's diameter is
        // taken as half a turn.
        let cutoff = 2.0 * (self.own_chord.min(2.0) / 2.0).asin();
        (SAME_PLACE_FRACTION * cutoff.to_degrees()).max(SAME_PLACE_FLOOR_DEG)
    }

    /// The window a render frames this grid with: its
    /// [`lonlat_bbox`](Self::lonlat_bbox), or, where its centers enclose no
    /// area, a square around them (#2083, #2614, #2630). `None` for an index
    /// with no extent.
    ///
    /// Centers that all share a latitude, or a longitude, have no extent on
    /// that axis, and a single center has none on either: a list of cells
    /// such as an ICON scan line, or a 2-D grid whose coordinates leave
    /// positions on one parallel or meridian, or on one cell. A span under
    /// [`same_place_deg`](Self::same_place_deg), a fiftieth of the grid's
    /// own nearest spacing, counts as none, so a column stored as float32, whose longitudes are a
    /// float step apart, is framed as an exact column is. A window with no
    /// area has nothing to draw on: a box target has no proportions to size
    /// its raster from, and draws every pixel from the one line of cells.
    ///
    /// Such a window is widened to a square of its longer side, centered on
    /// the centers, or of 1° for a point (a span under the tolerance that is
    /// wider than 1° keeps its own length, so no center falls outside), and
    /// then clipped at the poles, so
    /// near a pole it is no longer square. The widening is the window's, not
    /// the data's, so `lonlat_bbox` keeps the centers' own extent.
    pub(crate) fn render_window(&self) -> Option<LonLatBox> {
        let window = self.lonlat_bbox()?;
        let LonLatBox {
            lat_min,
            lat_max,
            lon_min,
            lon_max,
        } = window;
        let (lat_span, lon_span) = (lat_max - lat_min, lon_max - lon_min);
        let none = self.same_place_deg();
        if !lat_span.is_finite() || !lon_span.is_finite() || (lat_span >= none && lon_span >= none)
        {
            return Some(window);
        }
        let side = lat_span.max(lon_span);
        // A point is given the single cell's square, and never one narrower
        // than the centers' own span, which a tolerance over 1° (cells about
        // 50° apart) could leave "none".
        let half = if side >= none {
            side
        } else {
            side.max(SINGLE_CELL_SPAN_DEG)
        } / 2.0;
        let lat_center = (lat_min + lat_max) / 2.0;
        let lon_center = (lon_min + lon_max) / 2.0;
        Some(LonLatBox::new(
            (lat_center - half).max(-90.0),
            (lat_center + half).min(90.0),
            lon_center - half,
            lon_center + half,
        ))
    }

    /// The source grid's `(ni, nj)`, which the returned cell indices address.
    pub fn dims(&self) -> (u32, u32) {
        (self.ni, self.nj)
    }

    /// A cheap stand-in for identity, for use as a cache key.
    ///
    /// `PartialEq` on this type compares every center, which is correct and
    /// `O(n)` — three million floats for a million-cell grid. The render cache
    /// keys on grid geometry and asks that question on every repaint
    /// (`docs/planning/grid-render-cost-model.md`), so a cache must compare
    /// `(dims(), fingerprint())` rather than `==`.
    ///
    /// It is a hash, so it can collide in principle. Treat it as identity only
    /// where a false match costs a stale render rather than a wrong number, and
    /// where the alternative — an `O(n)` comparison per repaint — is the real
    /// hazard. `==` remains available and exact for anywhere else.
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    /// What [`fingerprint`](Self::fingerprint) answers, read from the cells.
    fn measure_fingerprint(&self) -> u64 {
        // Over the raw bit patterns, a word at a time, through the one fold
        // the crate has (`GridFingerprint`). Not cryptographic: the threat
        // here is two grids in one session colliding, not an adversary.
        let f = GridFingerprint::EMPTY
            .with_u64(self.ni as u64)
            .with_u64(self.nj as u64)
            .with_u64(self.xyz.len() as u64)
            // The cutoff too: two grids with the same centers and a different
            // `with_max_distance` answer queries differently.
            .with_u64(self.max_chord.to_bits());
        // Which cells the slots are, for an index built over some of them;
        // nothing for one over all, whose fingerprint is as it always was.
        let f = self
            .cells
            .iter()
            .flat_map(|c| c.iter())
            .fold(f, |f, &c| f.with_u64(u64::from(c)));
        self.xyz
            .iter()
            .flatten()
            // Normalize NaN so an excluded cell hashes consistently whichever
            // payload the file used.
            .fold(f, |f, c| {
                f.with_u64(if c.is_nan() { 0 } else { c.to_bits() })
            })
            .value()
    }

    /// Cells actually searchable — fewer than `ni × nj` when the source left
    /// some centers non-finite.
    pub fn len(&self) -> usize {
        self.tree.len()
    }

    /// Whether no cell is searchable — every center the source gave was
    /// non-finite, so nothing can be looked up.
    pub fn is_empty(&self) -> bool {
        self.tree.is_empty()
    }

    /// A lookup grid is always [`GridResampling::NearestOnly`]; see the module
    /// docs.
    pub fn resampling(&self) -> GridResampling {
        GridResampling::NearestOnly
    }

    /// The cell containing `(lat, lon)`, or `None` when the point is further
    /// from every center than the grid's own spacing allows.
    ///
    /// The returned index is always integral. Nothing here interpolates, so a
    /// caller must not read the fractional part as a position within the cell.
    pub fn nearest(&self, lat: f64, lon: f64) -> Option<GridIndex> {
        if !lat.is_finite() || !lon.is_finite() {
            return None;
        }
        let target = unit_vector(lat, lon);
        // Seed the best distance with the cutoff rather than infinity. A point
        // further from the grid than `max_chord` is going to be refused either
        // way, so starting there lets the tree's own pruning test reject it
        // instead of walking to find an answer that is then thrown away.
        //
        // This is what makes a *thin* grid usable. A swath is a ribbon 96 cells
        // wide and 768 long, which in three dimensions is nearly a curve: the
        // splitting planes barely separate it, so `delta² < best` almost always
        // holds and both branches get searched. With `best` starting at
        // infinity that is a full walk of the tree for every query, and on a
        // world projection most pixels are nowhere near the ribbon — 73k cells
        // took 6.5 seconds to warp before this line changed.
        //
        // Seeded one ULP above the cutoff, not at it: the search keeps a
        // candidate on `d < best`, so seeding exactly at the cutoff would make
        // the bound exclusive and refuse a query sitting precisely on it — a
        // grid asked for one of its own centers under a zero cutoff.
        let mut best = ((self.max_chord * self.max_chord).next_up(), u32::MAX);
        search(&self.tree, &self.xyz, target, 0, &mut best);
        let (_, slot) = best;
        if slot == u32::MAX {
            return None;
        }
        let cell = match &self.cells {
            Some(cells) => cells[slot as usize],
            None => slot,
        };
        Some(GridIndex {
            i: (cell % self.ni) as f64,
            j: (cell / self.ni) as f64,
        })
    }

    /// The center of cell `(i, j)` as `(lat, lon)` in degrees, or `None` when
    /// the index is off the grid or the source left that center non-finite.
    ///
    /// **The unit vectors are the storage; degrees are derived.** This is the
    /// question #445 left open, and it is settled the cheap way: keeping the
    /// original degrees alongside would cost another 16 bytes per cell — 16 MB
    /// on a million-cell grid, on top of the 24 the vectors already take — to
    /// re-serve numbers that `asin`/`atan2` recover to about 1e-13 degrees.
    /// Nothing downstream needs more than that; the warp asks for cells, and a
    /// display rounds to a few decimals.
    ///
    /// One consequence worth knowing: the longitude comes back normalized to
    /// [-180, 180], because a unit vector does not remember which turn it was
    /// built from. A file that writes its longitudes as 74°..1019° (RTOFS does)
    /// reads back as the same positions on the globe, not the same numbers.
    pub fn center(&self, i: u32, j: u32) -> Option<(f64, f64)> {
        if i >= self.ni || j >= self.nj {
            return None;
        }
        let cell = (j as usize) * (self.ni as usize) + i as usize;
        let slot = match &self.cells {
            // Under `ni × nj`, which is a `u32`.
            Some(cells) => cells.binary_search(&(cell as u32)).ok()?,
            None => cell,
        };
        let v = *self.xyz.get(slot)?;
        if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
            return None;
        }
        Some((
            v[2].clamp(-1.0, 1.0).asin().to_degrees(),
            v[1].atan2(v[0]).to_degrees(),
        ))
    }

    /// The extent of the grid's own centers as `(lat_min, lat_max, lon_min,
    /// lon_max)` in degrees.
    ///
    /// A lookup grid has no corners to read, so the box is measured from every
    /// finite center. Latitude is the plain min and max: the data reaches
    /// exactly as far as its cells do, and unlike a projected grid there is no
    /// curved edge whose extreme sits *between* two points.
    ///
    /// Longitude is the smallest arc enclosing the centers, so a grid that
    /// spans the antimeridian reports a span that crosses it rather than the
    /// whole globe — `lon_min` may fall below -180, which is the convention the
    /// warp already consumes through periodic trig.
    ///
    /// That arc is the complement of the widest gap between neighboring
    /// centers, which only means something when there *is* a gap. A grid whose
    /// cells surround a pole reaches every meridian, so its widest gap is just
    /// the local spacing and the arc it yields is arbitrary — it would leave a
    /// sliver of the map unpainted at whichever meridian happened to have the
    /// largest one. Two checks decide which case this is, and a grid covering
    /// every meridian reports the full 360°, from -180 to 180, instead.
    ///
    /// The first, `meridians_have_a_real_gap`, compares the widest gap with
    /// the median one, which is enough for a grid whose columns repeat their
    /// longitudes. It is not enough for a grid whose longitudes all differ:
    /// the gaps between neighbors on a sorted list of millions are tiny and
    /// uneven, so the widest is many times the median without being any hole
    /// in the data. ICON's global grid, a curvilinear ocean grid and a swath
    /// over a pole all fail it, and reported a 360° arc whose seam fell
    /// wherever the largest of those tiny gaps did, 108° west of the
    /// antimeridian for ICON (#2058). So the second asks the question the
    /// warp will: whether any center lies within the cutoff of the meridian
    /// halfway across the widest gap, so that [`nearest`](Self::nearest)
    /// answers somewhere on it. If one does, the grid is drawn on that
    /// meridian and covers every meridian. A belt round the globe answers
    /// this whatever its tilt to the equator, and so does a global ocean grid
    /// with land masked out. A grid that holds a pole answers it when it
    /// reaches more than four cutoffs past the pole, as below.
    ///
    /// Within the cutoff of a pole, every center is within the cutoff of
    /// every meridian, and that says nothing about whether the grid goes round
    /// the pole or reaches it from one side, as a window whose edge runs
    /// through the pole does. So a center counts only if its nearest point on
    /// the meridian is more than four cutoffs from either pole. A grid that
    /// reaches the pole from one side keeps its arc when its gap is wider than
    /// about 28°. With a narrower gap, a center by the pole has its nearest
    /// point on the meridian more than four cutoffs out, and the box is the
    /// full 360°: the warp draws across the gap where it is narrower than the
    /// cutoff, and leaves the rest of it empty.
    ///
    /// A grid that holds a pole but reaches less than four cutoffs past it,
    /// on the side away from the rest of the grid, keeps the arc it reported
    /// before, with its seam where the widest gap falls. That is a cap whose
    /// rows all lie within four cutoffs of the pole, or a swath that passes
    /// over the pole, or close beside it, and extends less than four cutoffs
    /// beyond it.
    ///
    /// Worked out once per index and kept: a later call, on this index or a
    /// clone of it, reads the kept answer.
    pub fn lonlat_bbox(&self) -> Option<LonLatBox> {
        *self.bbox.get_or_init(|| self.measure_lonlat_bbox())
    }

    /// What [`lonlat_bbox`](Self::lonlat_bbox) answers, read from the centers.
    fn measure_lonlat_bbox(&self) -> Option<LonLatBox> {
        let mut lat_min = f64::INFINITY;
        let mut lat_max = f64::NEG_INFINITY;
        let mut lons: Vec<f64> = Vec::with_capacity(self.tree.len());
        for &cell in self.tree.iter() {
            let v = self.xyz[cell as usize];
            lat_min = lat_min.min(v[2].clamp(-1.0, 1.0).asin().to_degrees());
            lat_max = lat_max.max(v[2].clamp(-1.0, 1.0).asin().to_degrees());
            lons.push(v[1].atan2(v[0]).to_degrees().rem_euclid(360.0));
        }
        if lons.is_empty() {
            return None;
        }
        if !meridians_have_a_real_gap(&mut lons, self.same_place_deg()) {
            return Some(LonLatBox::new(lat_min, lat_max, -180.0, 180.0));
        }
        let (lon_min, lon_max) = crate::projection::enclosing_lon_arc_of_samples(&mut lons);
        // The gap is the arc's complement, so its middle is half of it past
        // the arc's eastern end.
        let gap = 360.0 - (lon_max - lon_min);
        if self.reaches_meridian(lon_max + gap / 2.0) {
            return Some(LonLatBox::new(lat_min, lat_max, -180.0, 180.0));
        }
        Some(LonLatBox::new(lat_min, lat_max, lon_min, lon_max))
    }

    /// Whether some center lies within the cutoff of the meridian `lon`, the
    /// half great circle from pole to pole, with its nearest point on that
    /// meridian more than `POLE_CUTOFFS` cutoffs from either pole.
    ///
    /// `false` when the zone this leaves out round the poles takes in the
    /// whole meridian, under a cutoff of 22.5° or more.
    fn reaches_meridian(&self, lon: f64) -> bool {
        /// Cutoffs from a pole inside which a point of the meridian does not
        /// count. A grid reaching the pole from one side keeps its arc when
        /// its gap is wider than 2·acot(`POLE_CUTOFFS`), about 28°.
        const POLE_CUTOFFS: f64 = 4.0;
        // The cutoff as an angle. A chord past the sphere's diameter is
        // taken as half a turn.
        let cutoff = 2.0 * (self.max_chord.min(2.0) / 2.0).asin();
        let pole_zone = POLE_CUTOFFS * cutoff;
        if pole_zone >= std::f64::consts::FRAC_PI_2 {
            return false;
        }
        let (sin_lon, cos_lon) = lon.to_radians().sin_cos();
        let (reach, outside_pole_zone) = (cutoff.cos(), pole_zone.cos());
        self.tree.iter().any(|&slot| {
            let [x, y, z] = self.xyz[slot as usize];
            // The center's component toward the meridian's side of the axis.
            // A center on the other side is nearest the meridian at a pole.
            let toward = x * cos_lon + y * sin_lon;
            // Its nearest point on the meridian is (toward, z) scaled to unit
            // length. `norm` is the cosine of the angle to that point, and
            // `|z| / norm` the sine of that point's latitude.
            let norm = (toward * toward + z * z).sqrt();
            toward > 0.0 && norm >= reach && z.abs() < outside_pole_zone * norm
        })
    }

    /// The grid's own spacing, as two 95th percentiles over sampled
    /// centers: of the distance from each to its nearest other center, and
    /// of half its cell's diagonal ([`cell_reach`](Self::cell_reach)), zero
    /// for a center whose cell is not measured. Robust to a few outliers but
    /// not so tight that a sparse region is refused. `None` for a grid of
    /// one searchable cell, which has no other center to measure against.
    ///
    /// Where the nearest spacing is zero, nearly all the sampled centers
    /// sharing their place with another, the half diagonal is zero too, so
    /// the index measures no spacing and [`max_chord`](Self::max_chord) says
    /// so.
    fn measure_spacing(&self) -> Option<Spacing> {
        let stride = (self.tree.len() / SPACING_SAMPLES).max(1);
        let (mut nearest, mut half_diagonal): (Vec<f64>, Vec<f64>) = self
            .tree
            .iter()
            .step_by(stride)
            .filter_map(|&slot| {
                let target = self.xyz[slot as usize];
                let mut best = (f64::INFINITY, u32::MAX);
                // Exclude the sample itself, which is at distance zero.
                search_excluding(&self.tree, &self.xyz, target, slot, 0, &mut best);
                (best.1 != u32::MAX).then(|| {
                    let near = best.0.sqrt();
                    (near, self.cell_reach(slot, best.1).unwrap_or(0.0))
                })
            })
            .unzip();
        if nearest.is_empty() {
            // One searchable cell: nothing to measure a spacing against.
            return None;
        }
        let p95 = |v: &mut Vec<f64>| {
            v.sort_by(|a, b| a.partial_cmp(b).expect("chords are finite"));
            v[(v.len() * 95 / 100).min(v.len() - 1)]
        };
        let nearest = p95(&mut nearest);
        let half_diagonal = if nearest > 0.0 {
            p95(&mut half_diagonal)
        } else {
            0.0
        };
        Some(Spacing {
            nearest,
            half_diagonal,
        })
    }

    /// Half the diagonal of the cell of the center in `slot`, as a chord:
    /// half the length of the pair of distances to its farther array
    /// neighbor along `i` and along `j` (#2650). The farther neighbor, so a
    /// grid whose columns are unevenly spaced is answered across its wider
    /// gaps too.
    ///
    /// `None` unless the array around the center is a grid on the ground:
    /// `nearest`, the slot of the center nearest it, is one of its array
    /// neighbors, sides or corners, and the middle of every quad of four
    /// centers with a position that has it as a corner is nearer one of the
    /// quad's corners than any other center, to [`QUAD_MIDDLE_TOLERANCE`].
    /// A CF trajectory file's rows are separate tracks, whose next point
    /// along the track is the nearest center, so the first test alone
    /// passes it; the middle of a quad spanning two tracks lies nearer other
    /// points of them. `None` too for a grid with one row or column, where a
    /// center has no neighbor with a position along one of the axes, and
    /// where no quad around it has four.
    fn cell_reach(&self, slot: u32, nearest: u32) -> Option<f64> {
        let (ni, nj) = (i64::from(self.ni), i64::from(self.nj));
        if ni < 2 || nj < 2 {
            return None;
        }
        let cell = |slot: u32| -> i64 {
            i64::from(match &self.cells {
                Some(cells) => cells[slot as usize],
                None => slot,
            })
        };
        let (here, there) = (cell(slot), cell(nearest));
        let (i, j) = (here % ni, here / ni);
        if (there % ni - i).abs() > 1 || (there / ni - j).abs() > 1 {
            return None;
        }
        // The center of cell `(i, j)`, if it has one.
        let at = |i: i64, j: i64| -> Option<[f64; 3]> {
            if !(0..ni).contains(&i) || !(0..nj).contains(&j) {
                return None;
            }
            // Under `ni × nj`, which is a `u32`.
            let cell = (j * ni + i) as u32;
            let slot = match &self.cells {
                Some(cells) => cells.binary_search(&cell).ok()?,
                None => cell as usize,
            };
            let v = self.xyz[slot];
            v[0].is_finite().then_some(v)
        };
        let center = self.xyz[slot as usize];
        let to = |i: i64, j: i64| at(i, j).map(|v| dist2(v, center).sqrt());
        let farther = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let along_i = farther(to(i - 1, j), to(i + 1, j))?;
        let along_j = farther(to(i, j - 1), to(i, j + 1))?;
        let mut quads = 0;
        for (di, dj) in [(-1, -1), (1, -1), (-1, 1), (1, 1)] {
            let (Some(a), Some(b), Some(c)) = (at(i + di, j), at(i, j + dj), at(i + di, j + dj))
            else {
                continue;
            };
            if !self.quad_is_a_cell([center, a, b, c]) {
                return None;
            }
            quads += 1;
        }
        (quads > 0).then(|| along_i.hypot(along_j) / 2.0)
    }

    /// Whether the middle of the quad with these four corners is nearer one
    /// of them than any other center, to [`QUAD_MIDDLE_TOLERANCE`].
    fn quad_is_a_cell(&self, corners: [[f64; 3]; 4]) -> bool {
        let sum = corners
            .iter()
            .fold([0.0; 3], |s, v| [s[0] + v[0], s[1] + v[1], s[2] + v[2]]);
        let norm = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
        if norm.is_nan() || norm <= 0.0 {
            return false;
        }
        let middle = [sum[0] / norm, sum[1] / norm, sum[2] / norm];
        let corner = corners
            .iter()
            .map(|&v| dist2(v, middle))
            .fold(f64::INFINITY, f64::min)
            .sqrt();
        // Any center nearer the middle than this fails the quad. Seeding the
        // search with it lets the tree prune everything farther, so the
        // answer costs a short descent, not a walk to the true nearest.
        let bound = corner / (1.0 + QUAD_MIDDLE_TOLERANCE);
        let mut best = (bound * bound, u32::MAX);
        search(&self.tree, &self.xyz, middle, 0, &mut best);
        best.1 == u32::MAX
    }
}

/// The grid's own spacing, as chords on the unit sphere
/// ([`SpatialIndex::measure_spacing`]).
#[derive(Clone, Copy)]
struct Spacing {
    /// The 95th percentile of the distance to the nearest other center.
    nearest: f64,
    /// The 95th percentile of half the cell's diagonal, zero where a cell
    /// is not measured.
    half_diagonal: f64,
}

/// The cutoff of a grid of one searchable cell: the chord of half the
/// diagonal of a [`SINGLE_CELL_SPAN_DEG`] square, so the cell is found over
/// the square a lat/lon map draws it over and no further (#2614).
fn single_cell_chord() -> f64 {
    let reach = (SINGLE_CELL_SPAN_DEG * std::f64::consts::FRAC_1_SQRT_2).to_radians();
    2.0 * (reach / 2.0).sin()
}

/// `(lat, lon)` in degrees to a unit vector. A non-finite input yields a
/// non-finite vector, which `SpatialIndex::new` uses to exclude the cell.
pub(crate) fn unit_vector(lat: f64, lon: f64) -> [f64; 3] {
    let (lat_r, lon_r) = (lat.to_radians(), lon.to_radians());
    let (sin_lat, cos_lat) = lat_r.sin_cos();
    let (sin_lon, cos_lon) = lon_r.sin_cos();
    [cos_lat * cos_lon, cos_lat * sin_lon, sin_lat]
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (dx, dy, dz) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    dx * dx + dy * dy + dz * dz
}

/// Permute `idx` into k-d tree order: the median on the current axis sits at
/// the middle of each range, with the two halves recursively arranged the same
/// way. Axes cycle x, y, z with depth.
fn build(idx: &mut [u32], pts: &[[f64; 3]], depth: usize) {
    if idx.len() <= 1 {
        return;
    }
    let axis = depth % 3;
    let mid = idx.len() / 2;
    idx.select_nth_unstable_by(mid, |&a, &b| {
        pts[a as usize][axis]
            .partial_cmp(&pts[b as usize][axis])
            .expect("tree holds only finite points")
    });
    let (left, rest) = idx.split_at_mut(mid);
    build(left, pts, depth + 1);
    build(&mut rest[1..], pts, depth + 1);
}

/// Branch-and-bound nearest search. `best` is `(squared chord, cell)`.
fn search(idx: &[u32], pts: &[[f64; 3]], target: [f64; 3], depth: usize, best: &mut (f64, u32)) {
    search_inner(idx, pts, target, depth, best, u32::MAX);
}

fn search_excluding(
    idx: &[u32],
    pts: &[[f64; 3]],
    target: [f64; 3],
    exclude: u32,
    depth: usize,
    best: &mut (f64, u32),
) {
    search_inner(idx, pts, target, depth, best, exclude);
}

fn search_inner(
    idx: &[u32],
    pts: &[[f64; 3]],
    target: [f64; 3],
    depth: usize,
    best: &mut (f64, u32),
    exclude: u32,
) {
    if idx.is_empty() {
        return;
    }
    let axis = depth % 3;
    let mid = idx.len() / 2;
    let node = idx[mid];
    if node != exclude {
        let d = dist2(pts[node as usize], target);
        if d < best.0 {
            *best = (d, node);
        }
    }

    let delta = target[axis] - pts[node as usize][axis];
    let (near, far) = if delta < 0.0 {
        (&idx[..mid], &idx[mid + 1..])
    } else {
        (&idx[mid + 1..], &idx[..mid])
    };
    search_inner(near, pts, target, depth + 1, best, exclude);
    // The far side can only hold something closer if the splitting plane
    // itself is closer than the best found so far.
    if delta * delta < best.0 {
        search_inner(far, pts, target, depth + 1, best, exclude);
    }
}

// ---------------------------------------------------------------------------
// Serialization
// ---------------------------------------------------------------------------

/// The wire form: the centers, and nothing derived from them.
///
/// ADR-0006 wants every API type serde-derivable, but the tree and the cutoff
/// are a cache of the coordinates — writing them out would make the wire format
/// depend on the build algorithm, and reading them back would let a
/// hand-written payload claim a tree that does not match its own points. Both
/// are recomputed on the way in.
///
/// An index built with [`SpatialIndex::from_cells`] writes the cells it has
/// centers for as `cells`, and `lats` and `lons` for those cells only, so the
/// form costs what the index does. Without `cells`, there is a center for
/// every cell.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IndexCoords {
    ni: u32,
    nj: u32,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    cells: Option<Vec<u32>>,
    lats: Vec<f64>,
    lons: Vec<f64>,
}

impl From<SpatialIndex> for IndexCoords {
    fn from(v: SpatialIndex) -> Self {
        // Back out the centers from the unit vectors rather than storing a
        // second copy: `atan2`/`asin` invert `unit_vector` exactly enough that
        // a round trip lands on the same cell, which is all the index promises.
        let (lats, lons) = v
            .xyz
            .iter()
            .map(|&[x, y, z]| {
                if x.is_finite() {
                    (
                        z.clamp(-1.0, 1.0).asin().to_degrees(),
                        y.atan2(x).to_degrees(),
                    )
                } else {
                    (f64::NAN, f64::NAN)
                }
            })
            .unzip();
        Self {
            ni: v.ni,
            nj: v.nj,
            cells: v.cells.map(|c| c.to_vec()),
            lats,
            lons,
        }
    }
}

impl TryFrom<IndexCoords> for SpatialIndex {
    type Error = &'static str;

    fn try_from(c: IndexCoords) -> Result<Self, Self::Error> {
        match &c.cells {
            None => SpatialIndex::new(c.ni, c.nj, &c.lats, &c.lons),
            Some(cells) => SpatialIndex::from_cells(c.ni, c.nj, cells, &c.lats, &c.lons),
        }
        .ok_or("cell centers do not describe an ni x nj grid with any finite point")
    }
}

/// Whether the sorted longitudes leave a genuine gap, or merely the spacing
/// between neighboring cells.
///
/// Sorts `lons` in place (the caller wants them sorted anyway) and compares the
/// widest gap against the *median* gap — the grid's own longitude spacing,
/// taken as a median so a single wide cell cannot move it. A regional grid's
/// widest gap is the rest of the globe, hundreds of times the spacing; a grid
/// that reaches every meridian has a widest gap of about one cell.
///
/// The threshold is a multiple rather than a fixed number of degrees because
/// the spacing is a property of the grid: a 36-meridian polar cap has 10° gaps
/// everywhere and a 3600-column one has 0.1°, and any fixed slack is wrong for
/// one of them. Fewer than three centers have no median to speak of, so they
/// are treated as having a real gap and left to the arc.
///
/// Longitudes closer than `same_meridian` degrees are one meridian, the
/// index's [`same_place_deg`](SpatialIndex::same_place_deg). Counted as two,
/// the ulp `atan2` leaves, or the float step of a column stored as float32,
/// is a gap far under the grid's spacing, and the lower median can pick it:
/// two meridians half a turn apart then reported half the turn (#2614,
/// #2630).
fn meridians_have_a_real_gap(lons: &mut [f64], same_meridian: f64) -> bool {
    /// How many times the median spacing a gap must exceed to count as real.
    /// Four is well clear of the variation in an ordinary grid's spacing and
    /// well below the hundreds-fold gap a regional grid leaves.
    const GAP_FACTOR: f64 = 4.0;

    if lons.len() < 3 {
        return true;
    }
    lons.sort_by(|a, b| a.total_cmp(b));
    // Gaps between *distinct* meridians. A curvilinear grid repeats longitudes
    // down a column — a polar cap of 5 rings visits each of its 36 meridians
    // five times — and counting those repeats as zero-width gaps drags the
    // median to zero, which is not the grid's spacing by any reading.
    let mut gaps: Vec<f64> = lons
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|g| *g >= same_meridian)
        .collect();
    let wrap = lons[0] + 360.0 - lons[lons.len() - 1];
    if wrap >= same_meridian {
        gaps.push(wrap);
    }
    if gaps.len() < 2 {
        // One distinct meridian, or none: no spacing to compare against.
        return true;
    }
    let widest = gaps.iter().copied().fold(0.0f64, f64::max);
    gaps.sort_by(|a, b| a.total_cmp(b));
    // The lower median, for an even count of gaps. With two, the upper one
    // is the widest itself, which no gap can be four times, so a grid on two
    // meridians a degree apart reported every meridian (#2614).
    let median = gaps[(gaps.len() - 1) / 2];
    widest > GAP_FACTOR * median
}

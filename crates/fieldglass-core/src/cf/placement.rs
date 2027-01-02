//! Functions that decide where one array's 2-D slice sits on the Earth.
//!
//! A file can say where its grid is in several ways. [`super::resolvers`]
//! reads each one, and [`slice_placement`] decides which applies, trying them
//! in a fixed order. The result is a [`SlicePlacement`]: where the cells are,
//! as a [`GridGeometry`], and the order they are stored in.
//!
//! # The order, and why
//!
//! Before any of these, a placement the container states itself
//! ([`ArraySource::stated_placement`]), as a GeoTIFF states its own in its
//! tags. It is returned as given, and nothing below is tried. NetCDF and Zarr
//! state none, so for them the order starts at step 1.
//!
//! 1. 2-D coordinates. A pair of 2-D latitude and longitude arrays gives the
//!    position of every cell outright, and no formula could do better, so they
//!    come first. [`curvilinear_lookup`] builds a spatial index over them, and
//!    [`coordinate_plane`] reads each array. A pair whose latitudes run past
//!    the poles places nothing, and the precedence stops there; when the
//!    latitude array says it is one, the slice is refused instead (see the
//!    rule under step 4). A latitude cell the array's own attributes call
//!    missing, a fill value or a value
//!    outside `valid_range`, `valid_min` or `valid_max`, has no position and
//!    is not checked. A pair with no cell left, although some hold a value,
//!    places nothing either (#1727).
//! 2. WRF's `MAP_PROJ`. A WRF domain's `x` and `y` are in projected meters.
//!    WRF files carry CF attributes as well, and WRF's own global attributes
//!    are the more specific, so they are checked first. A corner of `XLAT`
//!    past the poles resolves no domain, or is refused when `XLAT` says it
//!    is a latitude, as WRF writes it.
//! 3. CF's `grid_mapping`. [`classify_grid_mapping`] sorts the mapping into a
//!    [`CfMapping`]. A `geostationary` mapping is placed, or refused when its
//!    numbers describe no satellite view. It is placed only when the X axis's
//!    coordinate is the `x` scan angle and the Y axis's is `y`. Swapped, the
//!    formula would place a real but wrong grid, and when nothing says which
//!    is which, the slice isn't placed. A `latitude_longitude` mapping falls
//!    through to step 4. Any other mapping stops here; see the guard below.
//!    A `lambert_conformal_conic`, `polar_stereographic`,
//!    `transverse_mercator`, `lambert_azimuthal_equal_area` or `mercator`
//!    mapping that states its parameters and a figure of the Earth, on evenly
//!    spaced 1-D `x` and `y` axes in metres or kilometres, is placed by those
//!    parameters, through the function GeoTIFF's are placed by
//!    ([`raster_geometry`](crate::projection::raster_geometry), #1978). The
//!    rest are drawn source-only.
//! 4. 1-D latitude and longitude arrays. Reached only when no projection
//!    applied. CF requires a projected grid to name a `grid_mapping`, so
//!    without one the coordinates are geographic. The Y axis's coordinate has
//!    to be a latitude and the X axis's a longitude: a cross-section can pick
//!    any two axes, and reading a time or level axis as degrees would put a
//!    time–latitude plane on the map. Their values have to be possible
//!    degrees too, however the axes were read, or the slice is not placed: a
//!    latitude inside -90 to 90, and a longitude axis running at most twice
//!    around the globe and staying inside -720 to 720. A projected `y` and
//!    `x` in meters that lost the attributes saying so are read as latitude
//!    and longitude from their names, and usually fail one of these (#1719).
//!
//!    A latitude that says it is one, by a `units` of `degrees_north` or a
//!    `standard_name` of `latitude`, and holds a value more than 0.001° past
//!    a pole is wrong per CF, and the slice is refused with an error naming
//!    the values, rather than not placed (#1305). So is such a latitude in a
//!    2-D pair (step 1) and at a WRF corner (step 2). A coordinate whose
//!    attributes the reader did not all read is not refused, since a lost
//!    `scale_factor` could be what put it past the pole; it is not placed,
//!    as one read as a latitude by its name or its `axis` is not.
//! 5. Nothing. [`GridGeometry::Unsupported`], which shows the slice without a
//!    map, labeled [`SOURCE_ONLY`].
//!
//! # The guard that matters
//!
//! A projected `grid_mapping` this code doesn't recognize must never fall
//! through to step 4. Its `x` and `y` arrays hold meters, and step 4 would read
//! them as degrees. A Lambert grid over the United States would be drawn on
//! the equator off West Africa, silently, as a plausible-looking picture. So
//! an unrecognized mapping stops at [`CfMapping::Unsupported`].
//!
//! # Reading coordinates
//!
//! Each coordinate is read whole through [`ArraySource::read_region`], and
//! scaled by its own `scale_factor` and `add_offset`. The functions cache
//! nothing: a host placing many slices of one file keeps its own cache, or
//! places them through a [`Placer`], which keeps the 1-D axes it reads.
//!
//! A value at a fill value the coordinate states, its own `_FillValue` or
//! `missing_value`, is masked wherever it sits, whichever container read it
//! (#1305). A fill value the container only presents, as a Zarr store
//! presents a v2 `fill_value` ([`ArraySource::presents_attribute`]), masks
//! nothing. A latitude within 0.001° past a pole is read as that pole,
//! exactly, so an `f32` 90 is a row a box up to the pole holds.

use crate::error::quoted;
use std::ops::Range;

use super::geometry::{
    AxisKind, Catalog, Entry, detect_axis, pole_snapped, snap_to_poles, states_latitude,
    synthesize_geometry, values_out_of_range,
};
use super::resolvers::{
    WrfMapProj, cf_scale_offset, resolve_cf_geostationary, resolve_wrf_lambert, resolve_wrf_latlon,
    resolve_wrf_mercator, resolve_wrf_polar_stereo, wrf_map_proj,
};
use crate::FieldglassError;
use crate::array::{
    ArrayDescription, ArraySource, Attribute, AttributeValue, CfUnpacking, ElementType,
    UnsignedView, attribute,
};
use crate::projection::{GridFingerprint, GridGeometry, LatLonParams, Scan};
use crate::spatial_index::SpatialIndex;

/// How an array's CF `grid_mapping_name` routes through the precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CfMapping {
    /// `geostationary` — resolve through the geostationary projector.
    Geostationary,
    /// `latitude_longitude` — a plain geographic CRS; use the coordinate arrays.
    LatLon,
    /// Any other mapping. **Projected until proven otherwise**, so the caller
    /// must fall back to source-only rather than reading `x`/`y` as degrees.
    /// [`slice_placement`] places the ones whose parameters it reads (see
    /// [the module](self)) and falls back for the rest.
    Unsupported,
}

/// Classify a CF `grid_mapping` array's attributes.
///
/// A missing `grid_mapping_name` is [`CfMapping::LatLon`]: a data array can
/// point at a mapping array that omits the name, and for an unprojected file
/// the coordinate arrays are the right answer. That default is safe precisely
/// because CF requires a projected CRS to state its name — a file that omits it
/// is asserting it has nothing to state.
#[must_use]
pub fn classify_grid_mapping(attrs: &[Attribute]) -> CfMapping {
    match attribute(attrs, "grid_mapping_name")
        .and_then(AttributeValue::text)
        .map(str::trim)
    {
        Some("geostationary") => CfMapping::Geostationary,
        Some("latitude_longitude") | None => CfMapping::LatLon,
        Some(_) => CfMapping::Unsupported,
    }
}

/// A resolved slice: where its cells are, and the order they are stored in.
///
/// Two things rather than one because they answer different questions and only
/// one of them is a geometry. The scan is *not* derivable from the geometry it
/// travels with: a longitude axis counts as descending only when **every** step
/// runs east to west, and a grid whose corners happen to decrease across a
/// non-monotonic axis is not the same thing. Deriving the flag from the corners
/// would quietly reproject those files the wrong way round.
///
/// A container of named arrays states no scanning mode of its own — this is its
/// coordinate order read as the flags GRIB carries explicitly, which is what
/// lets `core` apply one rule to every format.
#[derive(Debug, Clone, PartialEq)]
pub struct SlicePlacement {
    /// Where the cells are.
    pub geometry: GridGeometry,
    /// The storage order the coordinates imply, or `None` when the container
    /// states none.
    ///
    /// Only the 1-D lat/lon path reads an order out of a file at all. A WRF or
    /// CF projected domain has absorbed its direction into signed spacings and
    /// corner pinning, and a cell list has no axis to read an order from — for
    /// those this is `None`, which is a different answer from "north-down" and
    /// the reason it is an `Option`. `slice_placement` reads no order from a
    /// cell list or a signed spacing; the `fieldglass` session reads a lookup
    /// grid's row order from its cell centers, and a planar grid's from the
    /// sign of its `dy`, and states it there.
    pub scan: Option<Scan>,
}

/// The label [`GridGeometry::Unsupported`] carries when nothing placed the grid.
///
/// Named rather than inlined at each of the several returns: a host prints it,
/// and three spellings of "we could not place this" would read as three
/// different outcomes.
pub const SOURCE_ONLY: &str = "source";

/// A placement for a family that reads no order out of the file.
fn unordered(geometry: GridGeometry) -> SlicePlacement {
    SlicePlacement {
        geometry,
        scan: None,
    }
}

fn source_only() -> GridGeometry {
    GridGeometry::Unsupported {
        label: SOURCE_ONLY.to_string(),
        declared: None,
    }
}

/// A CF `geostationary` mapping whose numbers describe no camera, declined
/// under the family the file states.
///
/// `space_view` rather than [`SOURCE_ONLY`], because the file did state a
/// family this build models: a GRIB2 §3.90 with the same defect is declined as
/// `space_view`, and the refusals then say its geometry could not be built
/// rather than that nothing placed it (#961). That covers a required attribute
/// that is missing as well as one that is out of range, since both are the
/// mapping's own numbers building no grid. A mapping whose slice has no `x`/`y`
/// coordinate arrays stays [`SOURCE_ONLY`]: nothing in the file says where its
/// cells are, which is the case that label exists for. So do axes whose units
/// are no angle or length: the mapping is stated, and only its coordinates
/// cannot be read as scan angles (#966).
///
/// The fingerprint folds in what the resolver reads, in a fixed order, and both
/// axes, so two slices that state the same mapping still combine and two that
/// do not are refused (#962). Only those: a container lists attributes in its
/// own order and carries others (`long_name`, a fill value) that do not move
/// a cell, so the same mapping written as classic NetCDF, NetCDF-4 or Zarr has
/// to fingerprint alike. A numeric attribute is read as its first number and a
/// missing one is recorded as absent, as the resolver reads them; the sweep
/// axis is folded as the resolver interprets it, since an absent one is `x`.
/// Each axis's units are folded beside its values, trimmed, as the resolver
/// reads them, since the same numbers in metres and in radians are different
/// grids.
fn declined_space_view(gm_attrs: &[Attribute], x: &Axis, y: &Axis) -> GridGeometry {
    let number = |f: GridFingerprint, value: Option<f64>| match value {
        // One NaN for every payload: a container may write any of them.
        Some(v) if v.is_nan() => f.with_bytes(&[2]),
        Some(v) => f.with_bytes(&[1]).with_bytes(&v.to_bits().to_le_bytes()),
        None => f.with_bytes(&[0]),
    };
    let text = |name| attribute(gm_attrs, name).and_then(AttributeValue::text);
    let mut f = GridFingerprint::EMPTY;
    let name = text("grid_mapping_name").unwrap_or_default().trim();
    f = f
        .with_bytes(&(name.len() as u64).to_le_bytes())
        .with_bytes(name.as_bytes());
    for name in [
        "perspective_point_height",
        "semi_major_axis",
        "semi_minor_axis",
        "longitude_of_projection_origin",
    ] {
        f = number(
            f,
            attribute(gm_attrs, name).and_then(AttributeValue::number),
        );
    }
    let sweep_x = text("sweep_angle_axis").is_none_or(|s| s.trim() != "y");
    f = f.with_bytes(&[u8::from(sweep_x)]);
    for axis in [x, y] {
        f = match axis.units() {
            Some(units) => f
                .with_bytes(&[1])
                .with_bytes(&(units.len() as u64).to_le_bytes())
                .with_bytes(units.as_bytes()),
            None => f.with_bytes(&[0]),
        };
        f = f.with_bytes(&(axis.values.len() as u64).to_le_bytes());
        f = axis.values.iter().fold(f, |f, v| number(f, Some(*v)));
    }
    GridGeometry::Unsupported {
        // `GridGeometry::Geostationary`'s kind, which `declined_family` reads.
        label: "space_view".to_string(),
        declared: Some(f),
    }
}

/// An array the caller named and the source does not list. One the source
/// left out is refused as [`LeftOut::refusal`](crate::array::LeftOut::refusal)
/// says, for its damage or for a build limit; any other name is the caller's
/// request, not damage (#2697).
fn no_such_array(source: &dyn ArraySource, array: &str) -> FieldglassError {
    source
        .left_out()
        .into_iter()
        .find(|l| l.name == array)
        .map_or_else(
            || FieldglassError::no_such_array(array),
            |left_out| left_out.refusal(),
        )
}

/// Why `(y_dim, x_dim)` cannot be the two drawn axes of a slice of `array`, a
/// variable of `rank` dimensions, or `None` when they can.
///
/// A slice draws two different axes of the variable, each a position in its
/// declared axes, so below `rank`. Axes that are the same, or either at or past
/// `rank`, give `Some` with the refusal, worded for a person: the text may
/// change and is not for parsing.
///
/// An axis at or past `rank` is refused for that, naming the first one past it,
/// Y before X, even when the two are also the same axis. Two different axes
/// both in range are refused for being the same.
///
/// The one wording of that refusal (#1804), for [`slice_placement`] and for
/// the slice checks of the `fieldglass` crate and its hosts, so every call that
/// asks for a slice says it the same way. The caller chooses the error it goes
/// in.
#[must_use]
pub fn slice_axes_refusal(array: &str, rank: usize, y_dim: usize, x_dim: usize) -> Option<String> {
    if let Some(past) = [y_dim, x_dim].into_iter().find(|&d| d >= rank) {
        let noun = if rank == 1 { "dimension" } else { "dimensions" };
        return Some(format!(
            "dimension {past} is out of bounds for {array}, which has {rank} {noun}",
            array = quoted(array)
        ));
    }
    (y_dim == x_dim).then(|| {
        format!(
            "Y and X are both dimension {y_dim} of {array}; a slice draws two different \
             dimensions",
            array = quoted(array)
        )
    })
}

/// Which geometry the 2-D slice of `array` on axes `(y_dim, x_dim)` has, and
/// the storage order beside it.
///
/// The precedence and its guard are described on [the module](self). `y_dim`
/// and `x_dim` are positions in the array's own axes.
///
/// Returns [`GridGeometry::Unsupported`] with the label [`SOURCE_ONLY`]
/// whenever no family could place the grid. That is a real answer, not an
/// error: the raster is still renderable in its own source projection, and it
/// is the *safe* answer for a projected CRS this build cannot resolve. The one
/// exception is a `geostationary` mapping whose own numbers describe no
/// camera, which is declined as `space_view`, the family it states (#961).
///
/// # Errors
///
/// An array the source does not hold, [`FieldglassError::NoSuchArray`] (an
/// array the source left out is refused as
/// [`LeftOut::refusal`](crate::array::LeftOut::refusal) says); two axes that
/// are the same, [`FieldglassError::InvalidRequest`]; an
/// axis out of range,
/// [`FieldglassError::OutOfRange`]; a coordinate that fails to read, and a
/// masked or non-finite value where a position has to be — a 1-D axis, or a WRF corner — since shifting past it
/// would move the grid (#1172). And a coordinate that says it is a latitude
/// and holds one more than 0.001° past a pole, in a 1-D axis, a 2-D pair or
/// a WRF corner, naming the values (#1305; see [the module](self)).
pub fn slice_placement(
    source: &dyn ArraySource,
    array: &str,
    y_dim: usize,
    x_dim: usize,
) -> Result<SlicePlacement, FieldglassError> {
    place(source, array, y_dim, x_dim, &|_| false)
}

/// [`slice_placement`], with each coordinate `absent` answers `true` for
/// placed as if the source held no such array (#1855).
///
/// `absent` is asked of a coordinate when the placement is about to read it,
/// by the name [`Group::arrays_qualified`](crate::array::Group::arrays_qualified)
/// spells, and of no other array, and a coordinate it answers `true` for is
/// not read. So the names it answers `true` for are exactly the coordinates
/// the slice was placed without: a 1-D axis, either array of a 2-D pair,
/// WRF's `XLAT` or `XLONG`, or a geostationary scan angle. Where one
/// coordinate is read only for what another holds, as a pair's longitudes
/// are only for latitudes in degrees, it is asked only once that holds. A host passes the
/// arrays the source cannot decode in this build
/// ([`ArraySource::undecodable`]), so a field on such a coordinate is drawn
/// source-only, or by what else places it, instead of failing with the
/// coordinate's refusal.
///
/// # Errors
///
/// As for [`slice_placement`], with no error from a coordinate `absent`
/// answers `true` for.
pub fn slice_placement_with_absent(
    source: &dyn ArraySource,
    array: &str,
    y_dim: usize,
    x_dim: usize,
    absent: impl Fn(&str) -> bool,
) -> Result<SlicePlacement, FieldglassError> {
    place(source, array, y_dim, x_dim, &absent)
}

/// Places the slices of many arrays of one source, as
/// [`slice_placement_with_absent`] and [`coordinate_plane`] do one at a
/// time, reading the source's tree once rather than once per call (#2504).
///
/// Each of those functions walks every array of the tree before it looks at
/// the one asked about, so a listing that asks them of every array costs the
/// square of the arrays' number. A `Placer` walks the tree when it is made,
/// and keeps each 1-D coordinate axis it reads for the next slice that
/// needs it, so the many slices on one shared axis read it once.
///
/// Its answers are those of the functions it stands for. A 1-D axis that
/// read and was kept is not read again, so a source whose reads can change,
/// such as one a host fetches more of, is answered as that axis first read;
/// a read that fails is not kept, and is tried again. It keeps the axes it
/// read for as long as it lives, the 1-D coordinates' values and no 2-D
/// array's, up to a bound on their values all together, and reads any axis
/// past the bound afresh each time. The bound is a tuning value, currently
/// 2^20 values, that may change in any release.
#[non_exhaustive]
pub struct Placer<'s> {
    source: &'s dyn ArraySource,
    catalog: Catalog<'s>,
    axes: AxisMemo,
}

/// The 1-D coordinate axes a [`Placer`] has read, by the array each is, as
/// [`coordinate_values`] reads them, and how many values they hold.
#[derive(Default)]
struct AxisMemo {
    kept: std::cell::RefCell<std::collections::HashMap<*const ArrayDescription, Vec<f64>>>,
    values: std::cell::Cell<usize>,
}

/// The most 1-D axis values a [`Placer`] keeps, all its axes together:
/// 8 MiB of them. A crafted file can give thousands of axes millions of
/// values each, which a read holds one at a time; kept, they would all be
/// held at once. The axes many slices share, such as one latitude and one
/// longitude, are far below it.
const AXIS_VALUES_KEPT: usize = 1 << 20;

impl<'s> Placer<'s> {
    /// A `Placer` over `source`, which walks its tree.
    #[must_use]
    pub fn new(source: &'s dyn ArraySource) -> Self {
        Self {
            source,
            catalog: Catalog::new(source.group()),
            axes: AxisMemo::default(),
        }
    }

    /// [`slice_placement_with_absent`]'s answer for the slice of `array` on
    /// `(y_dim, x_dim)`.
    ///
    /// # Errors
    ///
    /// As for [`slice_placement_with_absent`].
    pub fn slice_placement_with_absent(
        &self,
        array: &str,
        y_dim: usize,
        x_dim: usize,
        absent: impl Fn(&str) -> bool,
    ) -> Result<SlicePlacement, FieldglassError> {
        place_in(
            self.source,
            &self.catalog,
            Some(&self.axes),
            array,
            y_dim,
            x_dim,
            &absent,
        )
    }

    /// [`coordinate_plane`]'s answer for `array`. Read afresh on each call.
    ///
    /// # Errors
    ///
    /// As for [`coordinate_plane`].
    pub fn coordinate_plane(&self, array: &str) -> Result<Vec<f64>, FieldglassError> {
        plane_of(self.source, &self.catalog, array)
    }
}

/// Written rather than derived: the source and the tree are what a reader
/// of this already has, and the axes' values are not something to print.
impl std::fmt::Debug for Placer<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Placer")
            .field("axes_kept", &self.axes.kept.borrow().len())
            .finish_non_exhaustive()
    }
}

/// [`slice_placement`] and [`slice_placement_with_absent`].
fn place(
    source: &dyn ArraySource,
    array: &str,
    y_dim: usize,
    x_dim: usize,
    absent: &dyn Fn(&str) -> bool,
) -> Result<SlicePlacement, FieldglassError> {
    let catalog = Catalog::new(source.group());
    place_in(source, &catalog, None, array, y_dim, x_dim, absent)
}

/// [`place`] over a catalog of `source` built already, reading each 1-D
/// axis through `axes` when it is given ([`Placer`]).
fn place_in(
    source: &dyn ArraySource,
    catalog: &Catalog<'_>,
    axes: Option<&AxisMemo>,
    array: &str,
    y_dim: usize,
    x_dim: usize,
    absent: &dyn Fn(&str) -> bool,
) -> Result<SlicePlacement, FieldglassError> {
    let entry = catalog
        .find(array)
        .ok_or_else(|| no_such_array(source, array))?;
    // An axis past the rank is `OutOfRange`, and one axis twice the caller's
    // request (#2697), as `extract_plane` and `read_plane` refuse them; only
    // the second carries the shared wording, since the first states its
    // numbers in its own fields.
    let (Some(y_axis), Some(x_axis)) = (entry.dims.get(y_dim), entry.dims.get(x_dim)) else {
        return Err(FieldglassError::out_of_range(
            y_dim.max(x_dim),
            entry.dims.len(),
        ));
    };
    if let Some(refusal) = slice_axes_refusal(array, entry.dims.len(), y_dim, x_dim) {
        return Err(FieldglassError::invalid_request(refusal));
    }
    // (0) A placement the container states itself, such as a GeoTIFF's own
    // tags (#1980), ahead of every CF rule: it reads no coordinate, so
    // `absent` has nothing to answer for.
    if let Some(stated) = source.stated_placement(array, y_dim, x_dim) {
        return stated;
    }
    let ni = u32::try_from(x_axis.length).unwrap_or(u32::MAX);
    let nj = u32::try_from(y_axis.length).unwrap_or(u32::MAX);

    // (1) 2-D coordinates. A pair whose latitudes run past the poles stops
    // here rather than falling through: `Session`'s memo keyed on the pair
    // answers for every field that names it, so the answer must not depend
    // on the field.
    match lookup(source, catalog, entry, y_dim, x_dim, absent)? {
        Pair::Placed(lookup) => return Ok(unordered(lookup)),
        Pair::NoDegrees => return Ok(unordered(source_only())),
        Pair::None => {}
    }

    // (2) WRF `MAP_PROJ`.
    if let Some(geometry) = wrf_geometry(
        source,
        catalog,
        &entry.group,
        &y_axis.name,
        &x_axis.name,
        (ni, nj),
        absent,
    )? {
        return Ok(unordered(geometry));
    }

    // (3) CF `grid_mapping`.
    if let Some(gm_attrs) = grid_mapping_attrs(catalog, entry) {
        match classify_grid_mapping(gm_attrs) {
            CfMapping::Geostationary => {
                // The scan angles in their own order: `x` across the columns
                // and `y` down the rows. Picked the other way round, the
                // formula places a real but wrong grid (#1387), so a pair not
                // named in that order is drawn source-only, as the other
                // branches treat a transposed pair.
                let in_order = |dim: &str, want: AxisKind| {
                    catalog
                        .coordinate_of(dim)
                        .is_some_and(|e| projection_axis(e.array) == Some(want))
                };
                if !in_order(&x_axis.name, AxisKind::Longitude)
                    || !in_order(&y_axis.name, AxisKind::Latitude)
                {
                    return Ok(unordered(source_only()));
                }
                let x = axis_for_dim(source, catalog, axes, &x_axis.name, absent)?;
                let y = axis_for_dim(source, catalog, axes, &y_axis.name, absent)?;
                return Ok(unordered(match (x, y) {
                    (Some(x), Some(y)) => resolve_cf_geostationary(
                        gm_attrs,
                        &x.values,
                        x.units(),
                        &y.values,
                        y.units(),
                    )
                    .as_ref()
                    .map_or_else(|| declined_space_view(gm_attrs, &x, &y), GridGeometry::from),
                    _ => source_only(),
                }));
            }
            // Fall through to the coordinate arrays.
            CfMapping::LatLon => {}
            // **The guard.** Projected until proven otherwise: placed by its
            // parameters when it states them in full, and never read as
            // degrees.
            CfMapping::Unsupported => {
                return Ok(unordered(projected_geometry(
                    source,
                    catalog,
                    axes,
                    gm_attrs,
                    (&y_axis.name, &x_axis.name),
                    (ni, nj),
                    absent,
                )?));
            }
        }
    }

    // (4) 1-D lat/lon coordinate arrays: latitude down the rows and longitude
    // across the columns, and nothing else. A cross-section's axes are a time,
    // a level or a transposed pair (#171); none of those is a map, and reading
    // their coordinates as degrees would draw one anyway.
    let (Some(lat), Some(lon)) = (
        catalog
            .coordinate_of(&y_axis.name)
            .filter(|e| detect_axis(e.array) == Some(AxisKind::Latitude)),
        catalog
            .coordinate_of(&x_axis.name)
            .filter(|e| detect_axis(e.array) == Some(AxisKind::Longitude)),
    ) else {
        return Ok(unordered(source_only()));
    };
    // Both are read whatever either holds, so both are asked, and each
    // absent one is named.
    if absent(&lat.name) | absent(&lon.name) {
        return Ok(unordered(source_only()));
    }
    let lat_entry = lat;
    let mut lat = axis_values(source, axes, lat)?;
    let lon = axis_values(source, axes, lon)?;
    // A pole stored a hair past 90 is the pole (#1305); one further out is
    // judged below.
    snap_to_poles(&mut lat);
    // A coordinate that says it is a latitude and holds one past the poles
    // is wrong per CF, and refused, naming the values (#1305).
    if let Some(range) = values_out_of_range(AxisKind::Latitude, &lat)
        && refuses_past_poles(source, lat_entry)
    {
        return Err(past_the_poles(&lat_entry.name, range));
    }
    let g = synthesize_geometry(&lat, &lon)?;
    // Values no latitude or longitude can hold, such as a projected `y` and
    // `x` in meters read by their names (#1719), place nothing. The order
    // the axes give the rows and columns still stands.
    let geometry = if values_out_of_range(AxisKind::Latitude, &lat).is_some()
        || values_out_of_range(AxisKind::Longitude, &lon).is_some()
    {
        source_only()
    } else {
        GridGeometry::LatLon(LatLonParams {
            ni: g.ni,
            nj: g.nj,
            lat_first: g.lat_first,
            lon_first: g.lon_first,
            lat_last: g.lat_last,
            lon_last: g.lon_last,
        })
    };
    Ok(SlicePlacement {
        geometry,
        // The only file-derived scan there is. `lon_descending` is the whole
        // axis running east to west, not merely its corners decreasing —
        // see [`SlicePlacement`].
        scan: Some(Scan::new(g.lon_descending, g.lat_ascending, false)),
    })
}

/// The spatial index over an array's 2-D coordinate pair, as a
/// [`GridGeometry::Lookup`], or `None` when it names no usable pair for these
/// axes. A pair whose latitudes run past the poles, by
/// [`values_out_of_range`], is not usable (#1719), and is an error when the
/// latitude array says it is one (see Errors). A cell the latitude array's
/// own fill values or valid bounds call missing has no position and is not
/// counted. So when every latitude cell holding a value is outside those
/// bounds, every cell is missing, no usable pair is left, and the result is
/// `None` (#1727).
///
/// Public because building it walks and copies every cell, so a caller placing
/// the same array repeatedly — a probe runs per mouse move — wants to hold the
/// result rather than have [`slice_placement`] rebuild it.
///
/// # Errors
///
/// An array the source does not hold ([`FieldglassError::NoSuchArray`],
/// or [`LeftOut::refusal`](crate::array::LeftOut::refusal) for one it left
/// out),
/// a coordinate that fails to read, and a
/// latitude array that says it is one, by a `units` of `degrees_north` or a
/// `standard_name` of `latitude`, with a cell more than 0.001° past a pole
/// (#1305). The error names the lowest and highest latitude. Such an array
/// is wrong per CF; one the reader did not read every attribute of is not
/// usable instead, and gives `None`.
pub fn curvilinear_lookup(
    source: &dyn ArraySource,
    array: &str,
    y_dim: usize,
    x_dim: usize,
) -> Result<Option<GridGeometry>, FieldglassError> {
    pair_lookup(source, array, y_dim, x_dim, &|_| false)
}

/// [`curvilinear_lookup`], with a pair either of whose arrays `absent`
/// answers `true` for taken as no pair, and `None` (#1855).
///
/// `absent` is asked of the latitudes of the pair spanning these axes, and
/// of its longitudes once the latitudes are read and hold degrees, by the
/// name [`Group::arrays_qualified`](crate::array::Group::arrays_qualified)
/// spells, and of no other array, as [`slice_placement_with_absent`] asks
/// it. An array it answers `true` for is not read.
///
/// # Errors
///
/// As for [`curvilinear_lookup`], with no error from a pair `absent`
/// answers `true` for.
pub fn curvilinear_lookup_with_absent(
    source: &dyn ArraySource,
    array: &str,
    y_dim: usize,
    x_dim: usize,
    absent: impl Fn(&str) -> bool,
) -> Result<Option<GridGeometry>, FieldglassError> {
    pair_lookup(source, array, y_dim, x_dim, &absent)
}

/// [`curvilinear_lookup`] and [`curvilinear_lookup_with_absent`].
fn pair_lookup(
    source: &dyn ArraySource,
    array: &str,
    y_dim: usize,
    x_dim: usize,
    absent: &dyn Fn(&str) -> bool,
) -> Result<Option<GridGeometry>, FieldglassError> {
    let catalog = Catalog::new(source.group());
    let entry = catalog
        .find(array)
        .ok_or_else(|| no_such_array(source, array))?;
    Ok(
        match lookup(source, &catalog, entry, y_dim, x_dim, absent)? {
            Pair::Placed(geometry) => Some(geometry),
            Pair::NoDegrees | Pair::None => None,
        },
    )
}

/// What a slice's 2-D coordinate pair says.
enum Pair {
    /// No usable pair spans these axes.
    None,
    /// The pair spans them, and its latitudes run past the poles (#1719)
    /// although the array does not say it is a latitude, which is an error
    /// (#1305), or every cell holding a value is outside the bounds the array
    /// states (#1727).
    NoDegrees,
    /// The pair's spatial index.
    Placed(GridGeometry),
}

fn lookup(
    source: &dyn ArraySource,
    catalog: &Catalog<'_>,
    entry: &Entry<'_>,
    y_dim: usize,
    x_dim: usize,
    absent: &dyn Fn(&str) -> bool,
) -> Result<Pair, FieldglassError> {
    let (Some(y_axis), Some(x_axis)) = (entry.dims.get(y_dim), entry.dims.get(x_dim)) else {
        return Ok(Pair::None);
    };
    let Some(pair) = catalog
        .curvilinear(entry)
        .filter(|pair| pair.y_dim == y_axis.name && pair.x_dim == x_axis.name)
    else {
        return Ok(Pair::None);
    };
    let (Some(lat), Some(lon)) = (catalog.find(&pair.lat), catalog.find(&pair.lon)) else {
        return Ok(Pair::None);
    };
    // Each is asked as it is about to be read, so the longitudes of a pair
    // whose latitudes are no degrees are not asked: they would not be read.
    if absent(&lat.name) {
        return Ok(Pair::None);
    }
    let Some(lats) = pair_latitudes(source, lat)? else {
        return Ok(Pair::NoDegrees);
    };
    if absent(&lon.name) {
        return Ok(Pair::None);
    }
    let lons = pair_degrees(source, lon, AxisKind::Longitude)?.values;
    Ok(SpatialIndex::new(
        u32::try_from(x_axis.length).unwrap_or(u32::MAX),
        u32::try_from(y_axis.length).unwrap_or(u32::MAX),
        &lats,
        &lons,
    )
    .map_or(Pair::None, |index| {
        Pair::Placed(GridGeometry::Lookup(index))
    }))
}

/// The latitudes of a 2-D pair, whole and in degrees, with `NaN` for a cell
/// that has no position, or `None` when they are no latitudes and the pair
/// places nothing (#1719).
///
/// A cell the array's own attributes call missing, a stated fill value or a
/// value outside `valid_range`, `valid_min` or `valid_max`, has no position,
/// as CF says, and is not checked (#1727). Entered at its stored value, a
/// latitude of 95 outside `valid_range = -90, 90` would sit at 85 on the far
/// side of the pole. A pole stored a hair past 90 is the pole (#1305). The
/// pair is refused when a cell left runs past the poles, by
/// [`values_out_of_range`], and when no cell is left although some hold a
/// stored value: every one of them is outside the bounds the array states,
/// and an index over none would not say why. A cell left past the poles of
/// an array that says it is a latitude is an error naming the values
/// (#1305).
///
/// A fill the container only presents is read as [`pair_degrees`] says.
fn pair_latitudes(
    source: &dyn ArraySource,
    lat: &Entry<'_>,
) -> Result<Option<Vec<f64>>, FieldglassError> {
    let lats = pair_degrees(source, lat, AxisKind::Latitude)?;
    let past = lats
        .range
        .and_then(|(lo, hi)| values_out_of_range(AxisKind::Latitude, &[lo, hi]));
    if let Some(range) = past
        && refuses_past_poles(source, lat)
    {
        return Err(past_the_poles(&lat.name, range));
    }
    Ok((past.is_none() && (lats.left || !lats.stored)).then_some(lats.values))
}

/// One array of a 2-D pair in degrees, as [`pair_degrees`] reads it.
struct PairDegrees {
    /// Every cell, `NaN` where it has no position.
    values: Vec<f64>,
    /// Whether any cell holds a finite stored value the array's own
    /// attributes do not call missing by its fill.
    stored: bool,
    /// Whether any cell is left with a finite position.
    left: bool,
    /// The lowest and highest position left.
    range: Option<(f64, f64)>,
}

/// One array of a 2-D pair, whole and in degrees, with `NaN` for a cell that
/// has no position.
///
/// A cell at a fill value the array states has no position. A latitude's
/// `valid_range`, `valid_min` and `valid_max` are read as well (see
/// [`pair_latitudes`]); a longitude's are not, as a 1-D longitude axis does
/// not read them either. A latitude a hair past a pole is the pole.
///
/// A fill the container only presents, a Zarr v2 `fill_value` the
/// attributes do not state (see [`masked`]), masks a cell only when the
/// cell at it is no latitude, or no longitude, by [`values_out_of_range`].
/// xarray's v2 writer keeps a coordinate's fill there alone, so a swath's
/// -999 cells are its missing ones and were skipped in 0.6.1; read as
/// latitudes they refused the whole pair, and a -999 longitude beside a good
/// latitude sat at 81°E. A presented fill that is a latitude or longitude,
/// zarr-python's default 0 among them, is a position. Like any fill, it is a
/// stored value: it is compared with the cell before the scale and offset,
/// and is no degree when it is none either stored or unpacked, so a packed
/// latitude's -999 is missing although -999 hundredths of a degree would be
/// one (#1727).
///
/// One pass and one array of degrees, judged as it is built: a copy of the
/// cells left, made only to judge them, cost 8 bytes a cell at RTOFS size
/// (#1727). The degrees are a new array beside the stored cells rather than
/// collected in their place, since a `Vec<f64>` collected from a
/// `Vec<Option<f64>>` reuses its allocation and so holds 16 bytes a cell,
/// not 8, for as long as the index is being built.
fn pair_degrees(
    source: &dyn ArraySource,
    entry: &Entry<'_>,
    kind: AxisKind,
) -> Result<PairDegrees, FieldglassError> {
    // On an `int64` or `uint64` latitude, `masked` has masked each stated
    // sentinel as the container's physical read compares it, as integers
    // (#2772); the rule would compare it again in `f64`, where `i64::MAX`
    // and the value below it are one number, and mask the neighbor it kept.
    // Limited to the types whose integers an `f64` can't hold exactly; any
    // other type keeps the rule as it was.
    let rule = stated_rule(source, entry);
    let rule = if matches!(
        entry.array.element_type,
        ElementType::Int(64) | ElementType::Uint(64)
    ) {
        rule.without_sentinels()
    } else {
        rule
    };
    let scaled = coordinate_scale(source, entry);
    let unpacked = |v: f64| match kind {
        AxisKind::Latitude => rule.value(v),
        AxisKind::Longitude => Some(scaled(v)),
    };
    let presented = |name: &str| match attribute(&entry.array.attributes, name) {
        Some(value) if source.presents_attribute(&entry.name, name) => value.numbers(),
        _ => &[],
    };
    let (fill, missing) = (presented("_FillValue"), presented("missing_value"));
    let presented_fill = crate::array::any_of([fill, missing]);
    let no_degree = |v: f64| values_out_of_range(kind, &[v]).is_some();
    let (mut stored, mut left) = (false, false);
    let mut range: Option<(f64, f64)> = None;
    let values: Vec<f64> = masked(source, entry)?
        .iter()
        .map(|&cell| {
            let at_fill = cell.is_some_and(&presented_fill);
            // At a presented fill, and no degree as stored: missing.
            if at_fill && cell.is_some_and(no_degree) {
                return f64::NAN;
            }
            let Some(v) = cell.and_then(unpacked) else {
                stored |= cell.is_some_and(f64::is_finite);
                return f64::NAN;
            };
            // Or no degree once unpacked.
            if at_fill && no_degree(v) {
                return f64::NAN;
            }
            let v = match kind {
                AxisKind::Latitude => pole_snapped(v).unwrap_or(v),
                AxisKind::Longitude => v,
            };
            stored |= cell.is_some_and(f64::is_finite);
            if v.is_finite() {
                left = true;
                range = Some(range.map_or((v, v), |(lo, hi)| (lo.min(v), hi.max(v))));
            }
            v
        })
        .collect();
    Ok(PairDegrees {
        values,
        stored,
        left,
        range,
    })
}

/// A 2-D auxiliary coordinate array, whole and CF-scaled, with a masked cell
/// carried through as `NaN` rather than refused.
///
/// A 1-D axis is refused on a masked cell (see [`slice_placement`]); a 2-D
/// coordinate array is a field of positions and may legitimately be masked
/// outside a swath. Public so a host checking where a swath's cells landed
/// reads the same array the index was built from.
///
/// So a 2-D latitude or longitude is read as [`curvilinear_lookup`] reads it
/// (#1727): a cell the index gives no position, such as one at a Zarr v2
/// `fill_value` that is no degree or a latitude outside its `valid_range`,
/// is `NaN` here too, and a latitude a hair past a pole is the pole. Any
/// other array is read with only the fill values it states masked.
///
/// # Errors
///
/// An array the source does not hold ([`FieldglassError::NoSuchArray`],
/// or [`LeftOut::refusal`](crate::array::LeftOut::refusal) for one it left
/// out),
/// and a failure reading it.
pub fn coordinate_plane(
    source: &dyn ArraySource,
    array: &str,
) -> Result<Vec<f64>, FieldglassError> {
    plane_of(source, &Catalog::new(source.group()), array)
}

/// [`coordinate_plane`] over a catalog of `source` built already.
fn plane_of(
    source: &dyn ArraySource,
    catalog: &Catalog<'_>,
    array: &str,
) -> Result<Vec<f64>, FieldglassError> {
    let entry = catalog
        .find(array)
        .ok_or_else(|| no_such_array(source, array))?;
    // The rank first: reading the axis kind allocates, and the listing reads
    // every 1-D coordinate through here (#743).
    if entry.dims.len() == 2
        && let Some(kind) = detect_axis(entry.array)
    {
        return Ok(pair_degrees(source, entry, kind)?.values);
    }
    plane(source, entry)
}

/// The values of a coordinate array from its start, in physical units, masked
/// by the fill values it states and by no fill the container only presents
/// (#2796), as placement masks a coordinate (#1305).
///
/// For an array none of whose attributes the container presents
/// ([`ArraySource::presents_attribute`]), this is
/// [`ArraySource::read_region_physical`] of the region `shape` names,
/// unchanged. For one whose
/// `_FillValue` the container presents, as a Zarr store presents a v2
/// `fill_value` the array's attributes do not state, the values at it are
/// kept: zarr-python writes a `fill_value` for every array, and kerchunk
/// writes a plain HDF5 dataset's default fill of 0 there, so on a
/// coordinate it says nothing about which values are missing. CF §2.5.1
/// allows no missing data in a coordinate variable at all. The rest of the
/// CF rule is applied as the physical read applies it: the `_FillValue` and
/// `missing_value` the array states, its valid range, its `_Unsigned`, and
/// its `scale_factor` and `add_offset`. A chunk the store never wrote reads
/// as its `fill_value`, as the Zarr spec says and placement reads it.
///
/// `shape` is how far along each of the array's axes, in its declared
/// order, the read runs from the start: the whole array when it is each
/// axis's length, and the first value of a 1-D array when it is `[1]`.
/// Used by a host's axis labels and the coordinates a variable is held
/// at, so they agree with where placement puts the slice.
///
/// # Errors
///
/// What [`ArraySource::read_region_physical`] returns for the region, and
/// [`FieldglassError::NoSuchArray`] for an array the source does not hold.
pub fn coordinate_physical(
    source: &dyn ArraySource,
    array: &str,
    shape: &[u64],
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let region: Vec<Range<u64>> = shape.iter().map(|&n| 0..n).collect();
    let Some(description) = source.array(array) else {
        return source.read_region_physical(array, &region);
    };
    // A region of another rank than the array's is refused by the read.
    if shape.len() != description.dimensions.len()
        || !description
            .attributes
            .iter()
            .any(|a| source.presents_attribute(array, &a.name))
    {
        return source.read_region_physical(array, &region);
    }
    let group = array.rsplit_once('/').map_or("", |(group, _)| group);
    let entry = Entry {
        name: array.to_string(),
        group: group.to_string(),
        array: description,
        dims: description
            .dimensions
            .iter()
            .zip(shape)
            .map(|(name, &length)| crate::array::Dimension {
                name: name.clone(),
                length,
            })
            .collect(),
    };
    // `masked` has compared each stated sentinel of an `int64` or `uint64`
    // array as the integers stored (#2772), as `pair_degrees` reads one;
    // the rule would compare them again in `f64`.
    let rule = stated_rule(source, &entry);
    let rule = if matches!(
        description.element_type,
        ElementType::Int(64) | ElementType::Uint(64)
    ) {
        rule.without_sentinels()
    } else {
        rule
    };
    Ok(rule.apply_owned(masked(source, &entry)?))
}

/// Every stored value of an array, raw.
///
/// The whole array rather than a plane cut with the *data* array's axis
/// positions: a rank-3 data array's `(1, 2)` are not a rank-2 coordinate's
/// axes, and a coordinate that carries a leading `Time` has its first step
/// first in C order, which is the step being placed.
fn whole(source: &dyn ArraySource, entry: &Entry<'_>) -> Result<Vec<Option<f64>>, FieldglassError> {
    let region: Vec<Range<u64>> = entry.dims.iter().map(|d| 0..d.length).collect();
    source.read_region(&entry.name, &region)
}

fn plane(source: &dyn ArraySource, entry: &Entry<'_>) -> Result<Vec<f64>, FieldglassError> {
    Ok(scaled(&masked(source, entry)?, source, entry))
}

/// [`whole`], with every value at a fill value the coordinate states masked
/// (#1305).
///
/// A coordinate's own `_FillValue` and `missing_value` say which stored
/// values are no position, wherever they sit, every entry of a multi-valued
/// `missing_value` included. A NetCDF reader masks each of them (#2782),
/// and with no `_FillValue` the type's default fill, as libnetcdf's tools
/// do (#2496); a Zarr store masks none, so a latitude of -999 was placed
/// as one. A fill value the container only presents, a Zarr v2
/// `fill_value` ([`ArraySource::presents_attribute`]), masks nothing: it is
/// written for every array, often as 0, a real longitude. `valid_range`,
/// `valid_min` and `valid_max` are left to the callers that read them.
///
/// A sentinel stated as the unsigned value of a stored one, on an array
/// read as unsigned, masks that stored value when the container's own rule
/// ([`ArraySource::unpacking`]) takes it as a fill: core's does, for every
/// entry, in a netCDF reader and a Zarr store alike (#2596, #2718), as a
/// netCDF decode does (#2782).
///
/// On an `int64` or `uint64` coordinate, a stored value whose `f64` is a
/// sentinel's past 2^53 may be another integer: `i64::MAX` and the value
/// below it both read as 2^63 (#2772). Such a value is masked only when
/// the container's physical read
/// ([`ArraySource::read_region_physical`]), which a netCDF reader and a
/// Zarr store compare as the integers stored, masks it too.
fn masked(
    source: &dyn ArraySource,
    entry: &Entry<'_>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let mut values = whole(source, entry)?;
    // Read off the attributes in place: a coordinate is read for every slice
    // placed, and most state no fill, so this allocates nothing (#743).
    // A sentinel stated as text is read as its numbers, as the rule reads
    // it (#2719).
    let attributes = crate::array::text_read(&entry.array.element_type, &entry.array.attributes);
    let stated = |name: &str| match attribute(&attributes, name) {
        Some(value) if !source.presents_attribute(&entry.name, name) => value.numbers(),
        _ => &[],
    };
    let (fill, missing) = (stated("_FillValue"), stated("missing_value"));
    if fill.is_empty() && missing.is_empty() {
        return Ok(values);
    }
    // A `float` sentinel that is no `float`, such as 0.1, is the nearest one,
    // as the container's rule reads it (#2620, #2700). Empty, so allocating
    // nothing, for every other array.
    let narrowed: Vec<f64> = fill
        .iter()
        .chain(missing)
        .filter_map(|&v| crate::array::narrowed_sentinel(&entry.array.element_type, v))
        .collect();
    // A long list is sorted once, so a crafted attribute of a million
    // entries costs a search per value, not a million compares (#2789).
    let states = crate::array::any_of([fill, missing, &narrowed]);
    // A sentinel stated as the unsigned value of a stored one, such as 65535
    // on an `_Unsigned` short or 255 on a netCDF byte read as unsigned by
    // its range, is that stored value when the container's own rule reads
    // it so (#2596): core's rule does, in every container (#2718). The rule
    // is asked for once, and only when such a value is met.
    let view = UnsignedView::of_nug(
        &entry.array.element_type,
        &entry.array.attributes,
        source.attributes_are_typed(),
    );
    let mut rule: Option<Option<CfUnpacking>> = None;
    // A value an `f64` does not tell from its neighbors, when the array's
    // values are integers an `f64` does not hold exactly.
    let wide = matches!(
        entry.array.element_type,
        ElementType::Int(64) | ElementType::Uint(64)
    );
    let inexact = |v: f64| wide && v.abs() >= 9_007_199_254_740_992.0;
    let mut unsure = Vec::new();
    for (at, v) in values.iter_mut().enumerate() {
        let Some(stored) = *v else {
            continue;
        };
        if states(stored) {
            if inexact(stored) {
                unsure.push(at);
            } else {
                *v = None;
            }
            continue;
        }
        let unsigned = view.apply(stored);
        if unsigned != stored && states(unsigned) {
            let rule = rule.get_or_insert_with(|| {
                let region: Vec<Range<u64>> = entry.dims.iter().map(|d| 0..d.length).collect();
                source.unpacking(&entry.name, &region)
            });
            if rule.as_ref().is_some_and(|r| r.is_fill(stored)) {
                *v = None;
            }
        }
    }
    if !unsure.is_empty() {
        let region: Vec<Range<u64>> = entry.dims.iter().map(|d| 0..d.length).collect();
        // A container that cannot read it so masks by the `f64`, as before;
        // a failure of the source is passed on, as the raw read's is.
        let physical = match source.read_region_physical(&entry.name, &region) {
            Ok(physical) => Some(physical),
            Err(e) if e.is_source_failure() => return Err(e),
            Err(_) => None,
        };
        for at in unsure {
            if physical
                .as_ref()
                .is_none_or(|p| p.get(at).is_none_or(Option::is_none))
            {
                values[at] = None;
            }
        }
    }
    Ok(values)
}

/// The CF rule of the attributes a coordinate states, leaving out any the
/// container only presents (see [`masked`]), read as the container reads
/// its data ([`CfUnpacking::for_container`]): a netCDF reader's byte whose
/// valid range is one of unsigned bytes is unsigned (#2570).
fn stated_rule(source: &dyn ArraySource, entry: &Entry<'_>) -> CfUnpacking {
    let attributes = &entry.array.attributes;
    if !attributes
        .iter()
        .any(|a| source.presents_attribute(&entry.name, &a.name))
    {
        return CfUnpacking::for_container(source, &entry.array.element_type, attributes);
    }
    let stated: Vec<Attribute> = attributes
        .iter()
        .filter(|a| !source.presents_attribute(&entry.name, &a.name))
        .cloned()
        .collect();
    CfUnpacking::for_container(source, &entry.array.element_type, &stated)
}

/// A coordinate's stored value to its position: taken as unsigned under
/// `_Unsigned` (#2550), or as a byte whose valid range is one of unsigned
/// bytes in a container that reads it so (#2570), then scaled by its
/// `scale_factor` and `add_offset`. Reads the attributes once and allocates
/// nothing.
fn coordinate_scale(source: &dyn ArraySource, entry: &Entry<'_>) -> impl Fn(f64) -> f64 {
    let attributes = &entry.array.attributes;
    let (scale, offset) = cf_scale_offset(attributes);
    let view = UnsignedView::of_nug(
        &entry.array.element_type,
        attributes,
        source.attributes_are_typed(),
    );
    let identity = scale == 1.0 && offset == 0.0;
    move |v| {
        let v = view.apply(v);
        if identity { v } else { v * scale + offset }
    }
}

/// Stored values scaled by the array's `scale_factor` and `add_offset`, with
/// an absent cell as `NaN`.
///
/// In one pass and one allocation: a 2-D coordinate is read whole, and a
/// second copy to scale it cost 8 bytes a cell (#1727).
fn scaled(stored: &[Option<f64>], source: &dyn ArraySource, entry: &Entry<'_>) -> Vec<f64> {
    let scaled = coordinate_scale(source, entry);
    stored.iter().map(|v| v.map_or(f64::NAN, &scaled)).collect()
}

/// A 1-D coordinate axis, CF-scaled.
///
/// **A fill value here is a hard error**, and that asymmetry with a 2-D
/// coordinate is the point: an axis is a monotonic run of positions, so a hole
/// in it means the corners and the spacing derived from it are not what the
/// file says. CF says the same: a coordinate variable is strictly monotonic
/// and may hold no missing value (CF §1.3, after the NUG).
///
/// **So is a value that is not finite** (#1172). A NaN is the hole a masked
/// value is, without the mask: a Zarr coordinate whose fill value is NaN reads
/// as NaN wherever the store never wrote a chunk, and a file can write one
/// outright. Placed anyway, an all-NaN latitude gave a lat/lon grid with NaN
/// corners, and a NaN between two finite ends was placed from those ends as if
/// the axis were whole. An infinity places no cell either. Checked after the
/// scale and offset, which is where a position is read.
fn coordinate_values(
    source: &dyn ArraySource,
    entry: &Entry<'_>,
) -> Result<Vec<f64>, FieldglassError> {
    let raw: Vec<f64> = masked(source, entry)?
        .into_iter()
        .enumerate()
        .map(|(at, v)| v.ok_or_else(|| no_position(&entry.name, at, "a fill value")))
        .collect::<Result<_, _>>()?;
    let scaled = coordinate_scale(source, entry);
    let values: Vec<f64> = raw.iter().map(|&v| scaled(v)).collect();
    if let Some((at, v)) = values.iter().enumerate().find(|(_, v)| !v.is_finite()) {
        return Err(no_position(&entry.name, at, &v.to_string()));
    }
    Ok(values)
}

/// [`coordinate_values`] of `entry`, read once for every call that passes
/// the same `axes` ([`Placer`]), and afresh on each call without one.
///
/// A read that fails is not kept, so it fails again, the same way, on the
/// next call. Nor is one that would take the values kept past
/// [`AXIS_VALUES_KEPT`].
fn axis_values(
    source: &dyn ArraySource,
    axes: Option<&AxisMemo>,
    entry: &Entry<'_>,
) -> Result<Vec<f64>, FieldglassError> {
    let Some(axes) = axes else {
        return coordinate_values(source, entry);
    };
    let key = std::ptr::from_ref(entry.array);
    if let Some(values) = axes.kept.borrow().get(&key) {
        return Ok(values.clone());
    }
    let values = coordinate_values(source, entry)?;
    let kept = axes.values.get().saturating_add(values.len());
    if kept <= AXIS_VALUES_KEPT {
        axes.values.set(kept);
        axes.kept.borrow_mut().insert(key, values.clone());
    }
    Ok(values)
}

/// Why a latitude past the poles is refused, as each refusal ends.
const LATITUDES: &str = "a latitude lies within -90 to 90";

/// Whether a latitude past the poles in `entry` is refused rather than left
/// unplaced (#1305): the coordinate says it is a latitude
/// ([`states_latitude`]), so CF says its values are degrees, and the reader
/// read every attribute it has, so a lost `scale_factor` or `units` is not
/// the reason. A projected `y` in meters read as latitude by its name or its
/// `axis` is shown unplaced as before (#1719).
fn refuses_past_poles(source: &dyn ArraySource, entry: &Entry<'_>) -> bool {
    states_latitude(entry.array) && source.unread_attribute_names(&entry.name).is_none()
}

/// The refusal for a latitude coordinate whose values, from `low` to
/// `high`, run past the poles (#1305).
fn past_the_poles(name: &str, (low, high): (f64, f64)) -> FieldglassError {
    FieldglassError::Parse(format!(
        "coordinate {name} holds latitudes from {} to {}, past the poles, so the slices it \
         spans cannot be placed: {LATITUDES}",
        short_degrees(low),
        short_degrees(high),
        name = quoted(name)
    ))
}

/// `v` as a refusal prints it: as Rust prints it, the shortest form that
/// reads back as `v`, in exponent form outside 1e-4 to 1e6, so `1e308` is
/// not printed as 309 digits. A zero is `0`, never `-0`.
fn short_degrees(v: f64) -> String {
    if v == 0.0 {
        "0".to_string()
    } else if v.is_finite() && (v.abs() >= 1e6 || v.abs() < 1e-4) {
        format!("{v:e}")
    } else {
        v.to_string()
    }
}

/// The refusal for a 1-D coordinate value that is no position: `what` sits at
/// `at` in the array `name`.
fn no_position(name: &str, at: usize, what: &str) -> FieldglassError {
    FieldglassError::Parse(format!(
        "coordinate {name} holds {what} at index {at}, so the slices it spans cannot be \
         placed: a coordinate's values must all be present and finite",
        name = quoted(name)
    ))
}

/// A 1-D coordinate axis: its scaled values and the attributes beside them.
struct Axis<'g> {
    values: Vec<f64>,
    attributes: &'g [Attribute],
}

impl Axis<'_> {
    /// The axis's `units`, trimmed, when it states them as text.
    fn units(&self) -> Option<&str> {
        attribute(self.attributes, "units")
            .and_then(AttributeValue::text)
            .map(str::trim)
    }
}

/// The 1-D coordinate axis of a dimension, or `None` when it has none or
/// `absent` answers `true` for it.
fn axis_for_dim<'g>(
    source: &dyn ArraySource,
    catalog: &Catalog<'g>,
    axes: Option<&AxisMemo>,
    dim_name: &str,
    absent: &dyn Fn(&str) -> bool,
) -> Result<Option<Axis<'g>>, FieldglassError> {
    match catalog.coordinate_of(dim_name) {
        Some(entry) if absent(&entry.name) => Ok(None),
        Some(entry) => Ok(Some(Axis {
            values: axis_values(source, axes, entry)?,
            attributes: &entry.array.attributes,
        })),
        None => Ok(None),
    }
}

/// Which horizontal axis of a projected grid a coordinate is, with
/// [`AxisKind::Longitude`] standing for `x` and [`AxisKind::Latitude`] for `y`,
/// as that enum documents.
///
/// Its CF `standard_name` first: `projection_x_coordinate`, or the
/// `projection_x_angular_coordinate` CF gives a geostationary scan angle
/// (Appendix F), and the same for `y`. Otherwise whatever [`detect_axis`]
/// reads from its `axis` attribute or its name.
fn projection_axis(array: &ArrayDescription) -> Option<AxisKind> {
    match attribute(&array.attributes, "standard_name")
        .and_then(AttributeValue::text)
        .map(str::trim)
    {
        Some("projection_x_coordinate" | "projection_x_angular_coordinate") => {
            Some(AxisKind::Longitude)
        }
        Some("projection_y_coordinate" | "projection_y_angular_coordinate") => {
            Some(AxisKind::Latitude)
        }
        _ => detect_axis(array),
    }
}

/// How far a projected axis's cell may sit from the evenly spaced one its two
/// ends describe, as a fraction of a step. A grid off by more is not evenly
/// spaced.
const EVEN_SPACING_TOLERANCE: f64 = 1e-3;

/// How far, in units in the last place of an `f32` at the axis's largest
/// magnitude, a cell may sit from the even one. A coordinate stored as `f32`
/// rounds each value by half of one; a fine grid far from its origin (a
/// kilometre axis 5000 km out with a step of metres) rounds by more than
/// [`EVEN_SPACING_TOLERANCE`] of a step and is still the even grid it was
/// written from. The axis's stored type does not reach here, so a `f64` axis
/// gets the same allowance, which is below anything a display can show.
const EVEN_SPACING_F32_ULPS: f64 = 2.0;

/// The first value and the step of an evenly spaced axis, or `None` when it
/// has fewer than two values or is not evenly spaced.
fn even_axis(values: &[f64]) -> Option<(f64, f64)> {
    let (&first, &last) = (values.first()?, values.last()?);
    let n = values.len();
    if n < 2 {
        return None;
    }
    let step = (last - first) / (n - 1) as f64;
    let largest = values.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
    // An `f32`'s unit in the last place at `largest`: 2^(e - 23).
    let f32_ulp = if largest > 0.0 {
        2.0_f64.powi(largest.log2().floor() as i32 - 23)
    } else {
        0.0
    };
    let tolerance = (step.abs() * EVEN_SPACING_TOLERANCE).max(f32_ulp * EVEN_SPACING_F32_ULPS);
    let even = values
        .iter()
        .enumerate()
        .all(|(k, v)| (v - (first + k as f64 * step)).abs() <= tolerance);
    (step != 0.0 && even).then_some((first, step))
}

/// A CF projected mapping's grid, placed by its parameters through
/// [`raster_geometry`](crate::projection::raster_geometry), or
/// [`SOURCE_ONLY`] when it cannot be.
///
/// The `x` axis has to run across the columns and `y` down the rows, by
/// their `standard_name`, `axis` or name; both in one unit of length, the
/// metre or the kilometre, which the false easting and northing are in as
/// well (CF 1.11 Appendix F); and both evenly spaced. Not so, or a mapping
/// [`cf_projected_crs`](super::resolvers) does not read, or one the function
/// refuses (an ellipsoidal Lambert cone or polar stereographic until #1982),
/// and the slice is drawn source-only, as every projected mapping was before
/// #1978. A coordinate `absent` answers `true` for is not read.
///
/// # Errors
///
/// A coordinate that fails to read, or that holds a fill value or a value
/// that is not finite, as for a geostationary axis. The axes are read only
/// for a mapping the function could place, so a mapping it refuses on its
/// own terms stays source-only whatever its axes hold.
fn projected_geometry(
    source: &dyn ArraySource,
    catalog: &Catalog<'_>,
    axes: Option<&AxisMemo>,
    gm_attrs: &[Attribute],
    (y_name, x_name): (&str, &str),
    (ni, nj): (u32, u32),
    absent: &dyn Fn(&str) -> bool,
) -> Result<GridGeometry, FieldglassError> {
    // A mapping the function will refuse whatever its axes say is refused
    // before they are read, so an axis it never needed (masked, or NaN)
    // cannot turn a file that shows source-only into an error.
    let Some(crs) = super::resolvers::cf_projected_crs(gm_attrs)
        .filter(|crs| crate::projection::crs::check_crs(crs).is_ok())
    else {
        return Ok(source_only());
    };
    let in_order = |dim: &str, want: AxisKind| {
        catalog
            .coordinate_of(dim)
            .is_some_and(|e| projection_axis(e.array) == Some(want))
    };
    if !in_order(x_name, AxisKind::Longitude) || !in_order(y_name, AxisKind::Latitude) {
        return Ok(source_only());
    }
    let (Some(x), Some(y)) = (
        axis_for_dim(source, catalog, axes, x_name, absent)?,
        axis_for_dim(source, catalog, axes, y_name, absent)?,
    ) else {
        return Ok(source_only());
    };
    let unit = match (x.units(), y.units()) {
        (Some(xu), Some(yu)) => super::resolvers::length_unit_m(xu)
            .filter(|&u| super::resolvers::length_unit_m(yu) == Some(u)),
        _ => None,
    };
    let (Some(unit), Some((x0, dx)), Some((y0, dy))) =
        (unit, even_axis(&x.values), even_axis(&y.values))
    else {
        return Ok(source_only());
    };
    let transform = crate::projection::RasterTransform::from_cell_centers(x0, dx, y0, dy);
    Ok(
        crate::projection::raster_geometry(&crs.with_model_unit(unit), &transform, ni, nj)
            .unwrap_or_else(|_| source_only()),
    )
}

/// The attributes of the `grid_mapping` array a data array points at.
fn grid_mapping_attrs<'g>(catalog: &Catalog<'g>, entry: &Entry<'_>) -> Option<&'g [Attribute]> {
    let name = attribute(&entry.array.attributes, "grid_mapping")?.text()?;
    catalog
        .resolve(&entry.group, name)
        .map(|gm| gm.array.attributes.as_slice())
}

/// Whether an array's last two axes are `y` then `x`.
///
/// WRF's `XLAT` is `(Time, south_north, west_east)`, so the leading axes are
/// ignored and only the trailing pair has to match the slice being placed.
fn dims_end_with(entry: &Entry<'_>, y: &str, x: &str) -> bool {
    matches!(entry.dims.as_slice(), [.., dy, dx] if dy.name == y && dx.name == x)
}

/// One cell of a 2-D coordinate field at a flat C-order index, CF-scaled,
/// from `values` as [`masked`] read the whole coordinate.
///
/// **A masked corner is a hard error**, and so is one that is not finite.
/// Shifting to the next present cell would move the origin and
/// mis-georeference the whole domain, which is the failure this guard exists
/// to prevent rather than to survive.
fn corner_value(
    values: &[Option<f64>],
    source: &dyn ArraySource,
    entry: &Entry<'_>,
    name: &str,
    flat_index: usize,
    place: &str,
) -> Result<f64, FieldglassError> {
    let raw = values.get(flat_index).copied().flatten().ok_or_else(|| {
        FieldglassError::Parse(format!(
            "coordinate {name} has no value at {place}, so the grid \
                 cannot be placed from its corner: a coordinate's values must all be present \
                 and finite",
            name = quoted(name)
        ))
    })?;
    let value = coordinate_scale(source, entry)(raw);
    // A NaN or an infinity is no origin either, and a resolver handed one
    // builds a grid with it (#1172).
    if !value.is_finite() {
        return Err(FieldglassError::Parse(format!(
            "coordinate {name} is {value} at {place}, so the grid cannot be \
             placed from its corner: a coordinate's values must all be present and finite",
            name = quoted(name)
        )));
    }
    Ok(value)
}

/// A WRF projected grid, when the container carries the `MAP_PROJ` globals and
/// the 2-D `XLAT`/`XLONG` whose `(0, 0)` cell fixes the origin.
fn wrf_geometry(
    source: &dyn ArraySource,
    catalog: &Catalog<'_>,
    group: &str,
    y_name: &str,
    x_name: &str,
    (ni, nj): (u32, u32),
    absent: &dyn Fn(&str) -> bool,
) -> Result<Option<GridGeometry>, FieldglassError> {
    let (Some(xlat), Some(xlong)) = (
        catalog.resolve(group, "XLAT"),
        catalog.resolve(group, "XLONG"),
    ) else {
        return Ok(None);
    };
    // The corner reads below index `(0, 0)` of a plane whose last two axes
    // must be the ones being placed; a file whose `XLAT` is shaped differently
    // is not the domain this array lives on.
    if !dims_end_with(xlat, y_name, x_name) || !dims_end_with(xlong, y_name, x_name) {
        return Ok(None);
    }
    // `MAP_PROJ` is matched *before* the corner cells are read: a file whose
    // projection this build does not resolve keeps its source-only fallback
    // even when a corner is masked, and pays no coordinate decode. A masked
    // corner on a projection that *does* resolve stays a hard error rather
    // than silently mis-georeferencing.
    let Some(map_proj) = wrf_map_proj(catalog.globals) else {
        return Ok(None);
    };
    // Each is asked as it is about to be read, so `XLONG` is not asked when
    // the corner latitude places no domain. Without either there is no
    // corner, and no domain.
    if absent(&xlat.name) {
        return Ok(None);
    }
    // Each coordinate is read whole once, its first time step first in C
    // order, and every point below is taken from that one read.
    let lats = masked(source, xlat)?;
    // A corner latitude a hair past a pole is the pole. One further out is
    // refused, naming it, when `XLAT` says it is a latitude, as WRF writes
    // it; otherwise it resolves no domain, as a projection the resolvers
    // decline does, and the slice is placed by what follows (#1305).
    let corner_latitude = |flat: usize, place: &str| -> Result<Option<f64>, FieldglassError> {
        let lat = corner_value(&lats, source, xlat, "XLAT", flat, place)?;
        match pole_snapped(lat) {
            None if refuses_past_poles(source, xlat) => Err(FieldglassError::Parse(format!(
                "coordinate \"XLAT\" holds the latitude {} at {place}, past the \
                 poles, so the grid cannot be placed from its corner: {LATITUDES}",
                short_degrees(lat)
            ))),
            snapped => Ok(snapped),
        }
    };
    let Some(lat_first) = corner_latitude(0, "its first point")? else {
        return Ok(None);
    };
    if absent(&xlong.name) {
        return Ok(None);
    }
    let lons = masked(source, xlong)?;
    let lon_first = corner_value(&lons, source, xlong, "XLONG", 0, "its first point")?;
    let globals = catalog.globals;
    // The `(lat, lon)` of the far corner — `[nj - 1, ni - 1]` in C order.
    // Mercator and unrotated lat/lon are corner-pinned, so they alone need it.
    let far_corner = || -> Result<(Option<f64>, f64), FieldglassError> {
        // In `u64`: two file-stated dimensions overflow a 32-bit `usize`, and
        // a wrapped index would land inside the array and read the wrong cell
        // (#845). One `usize` cannot hold is past the end of any array.
        let flat =
            u64::from(nj.saturating_sub(1)) * u64::from(ni) + u64::from(ni.saturating_sub(1));
        let flat = usize::try_from(flat).map_err(|_| {
            FieldglassError::Parse(format!(
                "far-corner index {flat} is past what this target can index"
            ))
        })?;
        Ok((
            corner_latitude(flat, "its last point")?,
            corner_value(&lons, source, xlong, "XLONG", flat, "its last point")?,
        ))
    };
    // The `(lat, lon)` of the last row's first point, `[nj - 1, 0]`, or `None`
    // when there is no second row or that point cannot be read. Only the
    // planar arms, whose `DY` carries no sign, need it.
    let last_row_start = || -> Option<(f64, f64)> {
        let flat = usize::try_from(u64::from(nj.checked_sub(1)?) * u64::from(ni)).ok()?;
        if flat == 0 {
            return None;
        }
        let lat = corner_latitude(flat, "its last row").ok()??;
        let lon = corner_value(&lons, source, xlong, "XLONG", flat, "its last row").ok()?;
        Some((lat, lon))
    };
    Ok(match map_proj {
        WrfMapProj::Lambert => resolve_wrf_lambert(globals, lat_first, lon_first, ni, nj)
            .as_ref()
            .map(GridGeometry::from)
            .map(|g| facing_its_rows(g, last_row_start())),
        WrfMapProj::PolarStereo => resolve_wrf_polar_stereo(globals, lat_first, lon_first, ni, nj)
            .as_ref()
            .map(GridGeometry::from)
            .map(|g| facing_its_rows(g, last_row_start())),
        WrfMapProj::Mercator => {
            let (Some(lat_last), lon_last) = far_corner()? else {
                return Ok(None);
            };
            resolve_wrf_mercator(globals, lat_first, lon_first, lat_last, lon_last, ni, nj)
                .as_ref()
                .map(GridGeometry::from)
        }
        WrfMapProj::LatLon => {
            let (Some(lat_last), lon_last) = far_corner()? else {
                return Ok(None);
            };
            resolve_wrf_latlon(globals, lat_first, lon_first, lat_last, lon_last, ni, nj).map(|g| {
                GridGeometry::LatLon(LatLonParams {
                    ni: g.ni,
                    nj: g.nj,
                    lat_first: g.lat_first,
                    lon_first: g.lon_first,
                    lat_last: g.lat_last,
                    lon_last: g.lon_last,
                })
            })
        }
    })
}

/// A WRF Lambert or polar stereographic grid with its `dy` signed the way
/// its rows are stored (#2222).
///
/// WRF's `DY` is a spacing, with no sign, and the grid is anchored at
/// `XLAT`/`XLONG[0, 0]`. A file whose `south_north` runs the usual way walks
/// its rows up the projection's `y`, as the resolvers assume; one whose rows
/// were stored the other way round walks down it, and placed with a positive
/// `dy` it lands mirrored about its first row. The two are told apart by the
/// point the file states at the start of its last row: whichever sign puts
/// that row nearer it is the one the file is stored in. A grid with no last
/// row to read, or one that either sign fails to place, keeps the positive
/// `dy` the resolvers give, which is the order WRF writes.
fn facing_its_rows(geometry: GridGeometry, last_row_start: Option<(f64, f64)>) -> GridGeometry {
    let Some(stated) = last_row_start else {
        return geometry;
    };
    let mut flipped = geometry.clone();
    let nj = match &mut flipped {
        GridGeometry::Lambert(p) => {
            p.dy_metres = -p.dy_metres;
            p.nj
        }
        GridGeometry::PolarStereo(p) => {
            p.dy_metres = -p.dy_metres;
            p.nj
        }
        _ => return geometry,
    };
    let Some(last) = nj.checked_sub(1) else {
        return geometry;
    };
    let miss = |g: &GridGeometry| g.forward(0, last).map(|placed| chord(placed, stated));
    match (miss(&geometry), miss(&flipped)) {
        (Some(kept), Some(turned)) if turned < kept => flipped,
        _ => geometry,
    }
}

/// The straight-line distance between two `(lat, lon)` points on a unit
/// sphere: it grows with the arc between them, which is all
/// [`facing_its_rows`] compares.
fn chord((lat_a, lon_a): (f64, f64), (lat_b, lon_b): (f64, f64)) -> f64 {
    let unit = |lat: f64, lon: f64| {
        let (lat, lon) = (lat.to_radians(), lon.to_radians());
        (lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin())
    };
    let (a, b) = (unit(lat_a, lon_a), unit(lat_b, lon_b));
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) + (a.2 - b.2).powi(2)).sqrt()
}

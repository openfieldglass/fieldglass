//! The display half: warp, probe, contours, overlays and CSV, over a
//! [`GridGeometry`].
//!
//! Everything here used to live in `fieldglass-napi` and read that host's
//! `MessageMeta` DTO — a flat, every-family-at-once struct of `Option`s — which
//! meant each operation re-derived a grid's family from a string and re-read the
//! same slots to rebuild the same projector. #572 moved them here and gave them
//! `core`'s own model of a grid instead, so the rules live in one crate and both
//! hosts get the same answer.
//!
//! # What a host still owns
//!
//! Two things, and only two:
//!
//! * **Handing over the geometry.** A host passes the grid the readers built —
//!   a [`Georef`](crate::Georef)'s, or a slice placement's — rather than one of
//!   its own making; since #574 neither host rebuilds a geometry out of wire
//!   fields. A grid that places no point still has a geometry, and the
//!   operations below that need a position refuse it in words every host
//!   shares.
//! * **Paint and packaging.** `project` (behind the `render` feature) returns
//!   values, a mask and the raster shape; painting them into RGBA and handing
//!   that across a language boundary is the binding's job.
//!
//! # Why these are free functions
//!
//! For the reason [`crate::Session::probe`] ignores its receiver: they read the
//! field handed to them and never the reader behind it, and a host whose handle
//! is not a [`Session`](crate::Session) — `fieldglass-napi`'s three are not —
//! must still be able to call them. [`Session`](crate::Session) forwards to each
//! one so a caller that does hold a session has them as methods.

#[cfg(any(feature = "render", feature = "analysis"))]
use fieldglass_core::error::counted;
// Split by feature rather than kept as one group: a braced `use` list takes no
// `#[cfg]` on its members, so the items behind `core`'s optional surfaces have
// to be imported by their own statement (#552).
use fieldglass_core::{
    Scan,
    projection::{GridGeometry, GridResampling},
};
// `require_reprojectable` asks a projector whether a grid is placeable, and the
// projectors are in `projection`, which has no gate — only the warp targets,
// the painter and the overlay projector sit behind `render`.
#[cfg(feature = "render")]
use fieldglass_core::LonLatBox;
#[cfg(feature = "analysis")]
use fieldglass_core::csv::{field_to_csv_long, field_to_csv_matrix};
#[cfg(feature = "render")]
use fieldglass_core::{
    DEFAULT_EARTH_RADIUS_M, EqualEarth, GridIndex, Mollweide, Orthographic, PolarStereographic,
    ProjectedPolylines, Resampling, Robinson, SourceGrid, SourceOverlayTarget, TargetRaster,
    WebMercator,
    colormap::{Colormap, ColormapKind, ScaleMode, default_colormap},
    project_polylines,
    warp::{ForwardMap, PIXEL_CENTER_OFFSET, PreparedTarget, TargetProjection, WarpedRaster, warp},
};
// The forward map is built only by the operations that need one.
#[cfg(any(feature = "render", feature = "analysis"))]
use fieldglass_core::{ForwardAt, normalize_lon};
// Ungated with the gate they serve: `GridSupport::of` asks it on every build,
// because a `Georef` carries its answers whatever the features.
use fieldglass_core::{
    GeostationaryProjector, LambertAzimuthalProjector, LambertProjector, PlanarGridProjector,
    PolarStereoProjector, TransverseMercatorProjector, plane_spans_a_grid_cell,
    projection::planar_grid_is_placeable,
};
#[cfg(all(feature = "render", feature = "analysis"))]
use fieldglass_core::{
    colormap::min_max_ignoring_mask,
    contour::{contour_segments, contour_segments_global, nice_levels},
};
#[cfg(feature = "render")]
use std::borrow::Cow;

use crate::error::Error;

// A map of points rather than a field: the station map (#1998).
#[cfg(feature = "render")]
mod points;
#[cfg(feature = "render")]
pub use points::{PointsMap, points_map, points_overlay};

// ---------------------------------------------------------------------------
// The caller's request
// ---------------------------------------------------------------------------

/// Which target a render paints into (#1075).
///
/// A host sends the [`as_str`](Self::as_str) name; any other name is refused
/// with the nearest one suggested. `#[non_exhaustive]`, so a later release can
/// add a target.
#[cfg(feature = "render")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Projection {
    /// The grid as stored, one pixel per point, nothing resampled. Refused
    /// for a grid whose cells as stored are not a picture of it, a lookup
    /// grid with a single row or column (#2083): see
    /// [`GridSupport::source_view`](crate::GridSupport::source_view).
    #[default]
    Source,
    /// Rows linear in latitude, over a latitude and longitude window.
    Equirectangular,
    /// Rows linear in Mercator y, over a latitude and longitude window.
    WebMercator,
    /// The globe seen from space, centered on
    /// [`center_lat`](RenderOptions::center_lat) and
    /// [`center_lon`](RenderOptions::center_lon), or an orthographic
    /// [`ProjectionPreset`].
    Orthographic,
    /// A pole at the center, the hemisphere a polar [`ProjectionPreset`]
    /// names, with [`center_lon`](RenderOptions::center_lon) toward the
    /// bottom edge.
    PolarStereographic,
    /// The whole world, equal-area, centered on
    /// [`center_lon`](RenderOptions::center_lon).
    Mollweide,
    /// The whole world, Robinson's compromise, centered as Mollweide is.
    Robinson,
    /// The whole world, equal-area Equal Earth, centered as Mollweide is.
    EqualEarth,
}

#[cfg(feature = "render")]
crate::vocabulary::option_vocabulary!(Projection, "projection", [
    Source => "source",
    Equirectangular => "equirectangular",
    WebMercator => "web_mercator",
    Orthographic => "orthographic",
    PolarStereographic => "polar_stereographic",
    Mollweide => "mollweide",
    Robinson => "robinson",
    EqualEarth => "equal_earth",
]);

/// A named view for the two targets that take one (#1075):
/// [`Projection::Orthographic`] reads the six centers, and
/// [`Projection::PolarStereographic`] the two hemispheres.
///
/// A preset of the other target's kind is refused rather than read as that
/// target's default. `#[non_exhaustive]`, so a later release can add one.
#[cfg(feature = "render")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProjectionPreset {
    /// Orthographic, centered on 0°N 0°E: the default.
    Atlantic,
    /// Orthographic, centered on 0°N 90°E.
    Indian,
    /// Orthographic, centered on 0°N 180°E.
    Pacific,
    /// Orthographic, centered on 0°N 270°E.
    Americas,
    /// Orthographic, centered on the North Pole.
    NorthPole,
    /// Orthographic, centered on the South Pole.
    SouthPole,
    /// Polar stereographic, north aspect: the default.
    North,
    /// Polar stereographic, south aspect.
    South,
}

#[cfg(feature = "render")]
crate::vocabulary::option_vocabulary!(ProjectionPreset, "projection preset", [
    Atlantic => "atlantic",
    Indian => "indian",
    Pacific => "pacific",
    Americas => "americas",
    NorthPole => "north_pole",
    SouthPole => "south_pole",
    North => "north",
    South => "south",
]);

#[cfg(feature = "render")]
impl ProjectionPreset {
    /// The presets `projection` takes, in menu order: the four equatorial
    /// views and the two poles for [`Projection::Orthographic`], the two
    /// aspects for [`Projection::PolarStereographic`], and none for any other
    /// target, which ignores a preset.
    #[must_use]
    pub fn of(projection: Projection) -> &'static [Self] {
        match projection {
            Projection::Orthographic => &[
                Self::Atlantic,
                Self::Indian,
                Self::Pacific,
                Self::Americas,
                Self::NorthPole,
                Self::SouthPole,
            ],
            Projection::PolarStereographic => &[Self::North, Self::South],
            _ => &[],
        }
    }

    /// `name` read as a preset for `projection`.
    ///
    /// A name that is no preset is refused with the nearest of the ones
    /// `projection` takes, not of every preset, so a slip is never answered
    /// with a preset the target would refuse next. A preset of the other
    /// target is returned as it is; resolving the options refuses it.
    ///
    /// # Errors
    ///
    /// [`UnknownName`](fieldglass_core::UnknownName) when `name` is no preset.
    pub fn parse_for(
        projection: Projection,
        name: &str,
    ) -> Result<Self, fieldglass_core::UnknownName> {
        name.parse().map_err(|e| {
            let takes: Vec<&'static str> =
                Self::of(projection).iter().map(|p| p.as_str()).collect();
            if takes.is_empty() {
                e
            } else {
                fieldglass_core::UnknownName::new("projection preset", name, &takes)
            }
        })
    }
}

/// Which way up a render paints its rows (#1075).
///
/// Composes with the field's own row order rather than replacing it: a grid
/// stored south to north is turned over for [`NorthUp`](Self::NorthUp) like
/// any other. This is what the `flip_y: bool` it replaces meant, `false` being
/// north up.
#[cfg(feature = "render")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Orientation {
    /// The raster the way up its target draws it. The default.
    ///
    /// On a lat/lon box or a world target the top is north. On an
    /// orthographic or polar-stereographic target the top is that
    /// projection's own up, which is north only along its central meridian.
    /// On the source view the rows follow the field's scan: a field stored
    /// south to north is turned over, and a field whose scan is not known,
    /// such as a slice with no placement, is painted in the order it is
    /// stored, which need not be north up.
    #[default]
    NorthUp,
    /// The north-up raster turned over, top to bottom.
    Flipped,
}

#[cfg(feature = "render")]
crate::vocabulary::option_vocabulary!(Orientation, "orientation", [
    NorthUp => "north_up",
    Flipped => "flipped",
]);

#[cfg(feature = "render")]
impl Orientation {
    /// Whether the north-up raster is turned over.
    #[must_use]
    pub fn is_flipped(self) -> bool {
        match self {
            Orientation::NorthUp => false,
            Orientation::Flipped => true,
        }
    }

    /// The row order this asks of a north-up raster: the request
    /// [`Scan::source_rows`](fieldglass_core::Scan::source_rows) composes with
    /// a grid's own scan, and the order a target raster's rows are painted in
    /// (#1075).
    #[must_use]
    pub fn rows(self) -> fieldglass_core::RowOrder {
        match self {
            Orientation::NorthUp => fieldglass_core::RowOrder::AsGiven,
            Orientation::Flipped => fieldglass_core::RowOrder::Reversed,
        }
    }
}

/// The row order a painter takes, from the `flip` this module works out as a
/// `bool` (#1075).
#[cfg(feature = "render")]
pub(crate) const fn row_order(flip: bool) -> fieldglass_core::RowOrder {
    if flip {
        fieldglass_core::RowOrder::Reversed
    } else {
        fieldglass_core::RowOrder::AsGiven
    }
}

/// The ramp order a palette takes, from a `reversed` option (#1075).
#[cfg(feature = "render")]
pub(crate) const fn ramp_order(reversed: bool) -> fieldglass_core::colormap::RampOrder {
    if reversed {
        fieldglass_core::colormap::RampOrder::Reversed
    } else {
        fieldglass_core::colormap::RampOrder::Forward
    }
}

/// A colormap, by name or as a lookup table (#1075).
///
/// What [`RenderOptions::with_colormap`] and
/// [`PaletteOptions::with_colormap`](crate::PaletteOptions::with_colormap)
/// take. The setter sets the `colormap` or `colormap_table` field and clears
/// the other, so it never leaves both. A JavaScript host sends the two as the
/// `colormap` and `colormapTable` keys; naming both there, or setting both
/// fields in Rust, is refused when the options are used.
#[cfg(feature = "render")]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColormapChoice {
    /// A name `core` knows, one of `fieldglass::colormaps()`. An unknown name
    /// is refused when the options are used, with the list.
    Named(String),
    /// A lookup table: 768 bytes, 256 RGB entries from the low end of the
    /// ramp to the high end, as `fieldglass::parse_cpt` compiles an imported
    /// color table to. Any other length is refused when the options are used.
    Table(Vec<u8>),
}

#[cfg(feature = "render")]
impl ColormapChoice {
    /// The choice a host's two keys make: `None` when neither is given, and
    /// [`Error::InvalidOption`] when both are, rather than a guess at which
    /// was meant.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidOption`] for a name and a table together.
    pub fn from_parts(name: Option<String>, table: Option<Vec<u8>>) -> Result<Option<Self>, Error> {
        match (name, table) {
            (None, None) => Ok(None),
            (Some(name), None) => Ok(Some(Self::Named(name))),
            (None, Some(table)) => Ok(Some(Self::Table(table))),
            (Some(name), Some(_)) => Err(both_colormaps(&name)),
        }
    }

    /// The two keys a host sends, one of them `None`.
    pub(crate) fn into_parts(choice: Option<Self>) -> (Option<String>, Option<Vec<u8>>) {
        match choice {
            None => (None, None),
            Some(Self::Named(name)) => (Some(name), None),
            Some(Self::Table(table)) => (None, Some(table)),
        }
    }
}

/// The refusal for a colormap named and sent as a table in one request.
#[cfg(feature = "render")]
fn both_colormaps(name: &str) -> Error {
    Error::invalid_option(format!(
        "both a colormap name ({name}) and a colormap table were given; send one",
        name = fieldglass_core::quoted(name)
    ))
}

/// How a field should be projected and painted.
///
/// Every choice is typed (#1075): a [`Projection`], a [`ProjectionPreset`], a
/// [`Resampling`], an [`Orientation`], a [`ScaleMode`] and a
/// [`ColormapChoice`]. A JavaScript host sends their names as strings, and a
/// name that is not one is refused with the nearest suggested, never read as a
/// default.
///
/// `#[non_exhaustive]`, like every other option struct here: build one with
/// [`new`](Self::new) and the `with_*` setters.
///
/// A key this does not take is refused, not ignored. An unknown preset is
/// answered with the nearest of every preset, since serde reads the keys in
/// the order they come; [`ProjectionPreset::parse_for`] reads one against its
/// projection's own.
#[cfg(feature = "render")]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct RenderOptions {
    /// Which target to paint into.
    #[serde(deserialize_with = "crate::vocabulary::named")]
    #[cfg_attr(feature = "schema", schemars(with = "Projection"))]
    pub projection: Projection,
    /// A named view for the targets that take one: an orthographic center or
    /// a polar hemisphere. Ignored by the other targets, and refused for the
    /// one of those two it does not belong to. `None` is that target's
    /// default, the Atlantic view or the north aspect.
    ///
    /// Superseded by [`center_lat`](Self::center_lat) /
    /// [`center_lon`](Self::center_lon) when those are supplied: the free-form
    /// center wins, the preset is only the fallback.
    #[serde(default, deserialize_with = "crate::vocabulary::named_opt")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<ProjectionPreset>"))]
    pub projection_preset: Option<ProjectionPreset>,
    /// Free-form projection center for the azimuthal targets (degrees).
    /// `"orthographic"` reads both; `"polar_stereographic"` and the three world
    /// targets read only [`center_lon`](Self::center_lon), as their central
    /// meridian. Either field `None` falls back to the preset/default for that
    /// component. On `"orthographic"`, a `center_lat` below -90 or above 90,
    /// or one that is not a number, is refused as [`Error::InvalidOption`]
    /// (#2810); the other targets ignore it. A `center_lon` that is not a
    /// number is refused the same way on every target that reads it.
    pub center_lat: Option<f64>,
    /// Free-form projection-center longitude — see
    /// [`center_lat`](Self::center_lat).
    pub center_lon: Option<f64>,
    /// Nearest or bilinear. A grid that is a list of cell centers downgrades
    /// to nearest whatever this says, since its index-adjacent cells need not
    /// be spatially adjacent.
    #[serde(deserialize_with = "crate::vocabulary::named")]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::vocabulary::resampling")
    )]
    pub resampling: Resampling,
    /// Which way up the rows are painted. Left out or `null`, north up.
    #[serde(default, deserialize_with = "crate::vocabulary::named_or_default")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Orientation>"))]
    pub orientation: Orientation,
    /// Low end of a manual display range. `None` takes the field's own
    /// present-cell minimum, over the whole field before any warp, by the rule
    /// `fieldglass::color_range` states (#1155).
    pub range_min: Option<f64>,
    /// High end of the manual range — see [`range_min`](Self::range_min).
    pub range_max: Option<f64>,
    /// A value to center the ramp on, for a diverging map: the range is made
    /// symmetric about it. Validated like the two ends.
    pub range_center: Option<f64>,
    /// South edge of a manual render window (degrees). With all four `Some`
    /// the box is drawn; with all four `None` the window is the grid's own
    /// extent. `lon_min`/`lon_max` may lie outside [-180, 180] to describe a
    /// window that crosses the antimeridian, and a `lon_max` below `lon_min`
    /// is read the same way, as `lon_max + 360`: `179` to `-179.5` is the
    /// window `179` to `180.5` (#2695). The window is read by the
    /// [`Projection::Equirectangular`] and [`Projection::WebMercator`]
    /// targets only. On those, a box with only one to three of its edges set
    /// is refused as [`Error::InvalidOption`], naming the edges left out
    /// (#2766), and so is a box that encloses no area (a south edge not below
    /// the north one, a `lon_max` still not above `lon_min` after that turn,
    /// or an edge that is not finite). Neither is drawn as the grid's own
    /// window. A latitude edge below -90 or above 90 is refused the same way,
    /// naming the edge (#2810); one at a pole is drawn. Every other target
    /// ignores the four fields, whatever they hold. On a lat/lon, Gaussian
    /// or Mercator grid, an edge within 0.0005° of the grid's outer row or
    /// column, and no more than half a grid step from it, is drawn on that
    /// line (#2805).
    pub bounds_lat_min: Option<f64>,
    /// North edge of the manual window — see
    /// [`bounds_lat_min`](Self::bounds_lat_min).
    pub bounds_lat_max: Option<f64>,
    /// West edge of the manual window — see
    /// [`bounds_lat_min`](Self::bounds_lat_min).
    pub bounds_lon_min: Option<f64>,
    /// East edge of the manual window — see
    /// [`bounds_lat_min`](Self::bounds_lat_min).
    pub bounds_lon_max: Option<f64>,
    /// A colormap name `core` knows. `None` is the default map. An unknown name
    /// is an error rather than a silent fallback.
    pub colormap: Option<String>,
    /// A colormap given as its lookup table instead of by name: 768 bytes, 256
    /// RGB entries from the low end of the ramp to the high end. This is how an
    /// imported color table reaches the painter — a host parses the file once
    /// (`fieldglass::parse_cpt`) and sends the table it compiles to — and it
    /// takes [`reverse_colormap`](Self::reverse_colormap) like any named map.
    ///
    /// Naming a [`colormap`](Self::colormap) as well is an error rather than a
    /// guess at which one was meant, and so is a table of any other length.
    pub colormap_table: Option<Vec<u8>>,
    /// Walk the colormap high-to-low. `None` is `false`.
    pub reverse_colormap: Option<bool>,
    /// Linear or log10. Left out or `null`, linear.
    #[serde(default, deserialize_with = "crate::vocabulary::named_or_default")]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::vocabulary::scale_mode_or_null")
    )]
    pub scale_mode: ScaleMode,
    /// Output raster columns for the lat/lon-box targets (#465). `None` keeps
    /// the sizing described on [`height`](Self::height).
    pub width: Option<u32>,
    /// Output raster rows — the other half of [`width`](Self::width).
    ///
    /// The pair is what a map view asks for: *this window at W × H pixels*. It
    /// is read by the two lat/lon-box targets (`"equirectangular"` and
    /// `"web_mercator"`) and, like every option in this struct, it is read the
    /// same way by the render, the overlay projection, the contour projection
    /// and the pixel probe — so all four paint into one raster and a probe
    /// still reads the cell the render painted.
    ///
    /// Three rules, each of them deliberate:
    ///
    /// * **Both or neither.** One alone is an [`Error::InvalidOption`], not a
    ///   silent fallback. The four `bounds_*` fields do fall back silently,
    ///   because three edges cannot make a box and "the grid's own extent" is
    ///   the natural completion; a width with no height has no such completion
    ///   that is not invented.
    /// * **An explicit size is the answer.** It bypasses both
    ///   [`MIN_REPROJECTED_LONG_EDGE`] and the window-shaped sizing a
    ///   coordinate-lookup grid gets, so 512 × 512 is 512 × 512. A caller that
    ///   wants the floor is the caller that leaves these unset.
    /// * **Ignored by every other target.** The azimuthal and world ones size
    ///   themselves from the aspect their projection fixes — a square for the
    ///   discs, the projection's own ratio for Mollweide, Robinson and Equal
    ///   Earth — and `"source"` paints the array as stored, at `ni × nj`, which
    ///   is the one view whose whole point is that nothing resampled it. Naming
    ///   a size for any of them is not an error, the same way naming a
    ///   [`projection_preset`](Self::projection_preset) on a box target is not.
    ///
    /// Zero on either axis, and a raster past this target's allocation ceiling
    /// (`isize::MAX` bytes — 2 GB on wasm32, where a pixel count well inside
    /// `u32` can still be too many bytes), are refused rather than allocated. A
    /// raster that merely will not fit in the memory available is the caller's
    /// own budget.
    pub height: Option<u32>,
}

#[cfg(feature = "render")]
impl RenderOptions {
    /// The two fields that have no sensible default — which target to paint
    /// into and how to resample — with every optional knob unset.
    ///
    /// A constructor rather than `Default` plus field assignment because this
    /// type is `#[non_exhaustive]`: a host cannot write a struct literal for it,
    /// and starting from [`Default`] to overwrite two required fields is the
    /// pattern `clippy::field_reassign_with_default` exists to discourage. The
    /// rest are set with the `with_*` setters.
    #[must_use]
    pub fn new(projection: Projection, resampling: Resampling) -> Self {
        Self {
            projection,
            resampling,
            ..Self::default()
        }
    }

    /// Paint with `colormap`, by name or as a table.
    #[must_use]
    pub fn with_colormap(mut self, colormap: ColormapChoice) -> Self {
        (self.colormap, self.colormap_table) = ColormapChoice::into_parts(Some(colormap));
        self
    }
}

#[cfg(feature = "render")]
crate::vocabulary::with_setters!(RenderOptions {
    Set projection: Projection => with_projection,
    Some projection_preset: ProjectionPreset => with_projection_preset,
    Some center_lat: f64 => with_center_lat,
    Some center_lon: f64 => with_center_lon,
    Set resampling: Resampling => with_resampling,
    Set orientation: Orientation => with_orientation,
    Some range_min: f64 => with_range_min,
    Some range_max: f64 => with_range_max,
    Some range_center: f64 => with_range_center,
    Some bounds_lat_min: f64 => with_bounds_lat_min,
    Some bounds_lat_max: f64 => with_bounds_lat_max,
    Some bounds_lon_min: f64 => with_bounds_lon_min,
    Some bounds_lon_max: f64 => with_bounds_lon_max,
    Some reverse_colormap: bool => with_reverse_colormap,
    Set scale_mode: ScaleMode => with_scale_mode,
    Some width: u32 => with_width,
    Some height: u32 => with_height,
});

#[cfg(feature = "render")]
impl Default for RenderOptions {
    /// The source projection at nearest resampling: the field as stored,
    /// painted with the default colormap on a linear scale. Every knob a caller
    /// has not set is one it has not asked to change.
    fn default() -> Self {
        Self {
            projection: Projection::Source,
            projection_preset: None,
            center_lat: None,
            center_lon: None,
            resampling: Resampling::Nearest,
            orientation: Orientation::NorthUp,
            range_min: None,
            range_max: None,
            range_center: None,
            bounds_lat_min: None,
            bounds_lat_max: None,
            bounds_lon_min: None,
            bounds_lon_max: None,
            colormap: None,
            colormap_table: None,
            reverse_colormap: None,
            scale_mode: ScaleMode::Linear,
            width: None,
            height: None,
        }
    }
}

/// The grid a display operation reads, as the host resolved it.
///
/// [`geometry`](Self::geometry) is a `Result` rather than a [`GridGeometry`],
/// so a host that cannot state a grid at all can say why, and the refusal
/// travels *with* the source: each operation decides whether it needs a
/// geometry. Raising it at the call would refuse the operations that never
/// place a point — the source projection paints the array as stored, and a
/// probe on it still reports the value under the pixel with no coordinate.
///
/// Both hosts hand over `Ok` since #574, with the geometry the readers built. A
/// grid whose numbers place nothing — a §3.20 stating `Dx = 0` — is `Ok` too,
/// and the operations that need a position refuse it themselves.
#[derive(Debug, Clone)]
pub struct Source<'a> {
    /// The grid, or why the host could not state one.
    pub geometry: Result<&'a GridGeometry, Error>,
    /// Grid columns. Stated separately because the source projection needs the
    /// raster shape from a message whose *geometry* did not resolve.
    pub ni: u32,
    /// Grid rows — see [`ni`](Self::ni).
    pub nj: u32,
    /// The order the values are in: the decoded raster's scan, as
    /// `Georef::scan` reports it, not the bits a message stored. The display
    /// asks only [`Scan::source_rows`] of it. `aligned` compares all
    /// three flags, which is right only because they describe the values being
    /// paired (#792). (Named, not linked: `aligned` is compiled only with
    /// `render` or `analysis`, and this type always is.)
    pub scan: Scan,
    /// What to call the family in a picker caption.
    ///
    /// The decoder's own name, which the geometry deliberately collapses: a
    /// reduced grid arrives widened to its regular sibling, so
    /// `geometry.label()` would name a different family than the message
    /// declares. (A 2-D coordinate grid is a [`GridGeometry::Lookup`], whose
    /// label is already the decoder's `curvilinear`, #808.) It is also what a
    /// refusal quotes, so `reprojection not yet supported for grid type
    /// "healpix"` says
    /// the grid the file named — unless the geometry is one this build does not
    /// place, whose own label is quoted instead, since a host may caption such a
    /// raster with a family name the refusal would contradict.
    pub family: &'a str,
    /// Points per row for a **reduced** grid, whose raster arrived widened to
    /// its widest row; `None` for every other family (#244).
    ///
    /// The geometry of a reduced grid is its regular sibling's, so it places
    /// `ni` evenly spaced columns on every row. That is the right raster to warp
    /// and wrong for anything that reports *points*: a polar row of an N32
    /// reduced Gaussian grid holds 20 values, and widening replicates each
    /// across the 128 columns of the widest row. With this, the long CSV emits
    /// the 20 the file holds, at the longitudes the file places them.
    pub points_per_row: Option<&'a [u32]>,
}

#[cfg(any(feature = "render", feature = "analysis"))]
impl Source<'_> {
    /// The geometry, or the host's refusal, cloned into this crate's error.
    ///
    /// Not named `geometry`: an inherent method of that name shadows the field
    /// of that name for rustdoc's link resolver, which then reports every
    /// `[`Source::geometry`]` in this module as a link to a private item.
    fn placed(&self) -> Result<&GridGeometry, Error> {
        self.geometry.clone()
    }

    /// The family a refusal names: the geometry's own label for a grid this
    /// build does not place, and [`family`](Self::family) otherwise.
    ///
    /// The two differ only where a host captions a raster nothing places with
    /// a name of its own. The addon calls a NetCDF slice with no coordinate
    /// arrays `latlon`, which is what its source view has always been captioned
    /// — and a refusal quoting that would say a lat/lon grid cannot be
    /// reprojected, which is the opposite of the reason. The geometry's label
    /// is what [`GridGeometry::label`] says a refusal should read: the file's
    /// own name for an unmodeled template, `source` for a raster no
    /// coordinates place. Every other host already passes that label as the
    /// family, so for them this changes nothing (#574).
    fn refused_as(&self) -> &str {
        match self.geometry {
            Ok(GridGeometry::Unsupported { label, .. }) => label,
            Ok(g @ GridGeometry::Unstructured(_)) => g.label(),
            _ => self.family,
        }
    }
}

// ---------------------------------------------------------------------------
// The resolved request
// ---------------------------------------------------------------------------

/// Validated picker state. Lifts [`RenderOptions`]'s loose strings into a
/// closed enum so the rest of the pipeline can pattern-match without silently
/// falling to defaults on a typo.
///
/// Public because a host paints from the same decision: the colormap, the
/// reversal, the scale mode and the manual range are read by the binding's own
/// paint step, and parsing them twice would let the two disagree.
#[cfg(feature = "render")]
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ResolvedOptions {
    /// What the `projection` resolved to.
    pub target: TargetKind,
    /// Nearest or bilinear, as asked for. A lookup grid downgrades this later.
    pub resampling: Resampling,
    /// Which way up the rows are painted.
    pub orientation: Orientation,
    /// Low end of the manual display range.
    pub range_min: Option<f64>,
    /// High end of the manual display range.
    pub range_max: Option<f64>,
    /// The value the ramp is centered on, when one was asked for.
    pub range_center: Option<f64>,
    /// The manual render window, when all four edges made a box.
    pub bounds: Option<LonLatBox>,
    /// The caller's output raster, when it named one (#465). Read by the
    /// lat/lon-box targets only — see [`RenderOptions::height`].
    pub size: Option<(u32, u32)>,
    /// The colormap the name or the table resolved to. Borrowed from the
    /// registry for a name, owned for a table.
    pub colormap: Cow<'static, Colormap>,
    /// Walk the colormap high-to-low.
    pub reverse_colormap: bool,
    /// Linear or log10.
    pub scale: ScaleMode,
}

/// The colormap a request names, by table or by name, or the default when it
/// names neither.
///
/// The one parser [`RenderOptions`] and
/// [`PaletteOptions`](crate::PaletteOptions) share, so the two hosts word a
/// misspelt name the same way (#880 item 5). An unknown name is an error, not
/// a silent fallback to viridis: a typo should say so rather than paint the
/// wrong colors.
#[cfg(feature = "render")]
pub(crate) fn resolve_colormap(
    table: Option<&[u8]>,
    name: Option<&str>,
) -> Result<Cow<'static, Colormap>, Error> {
    match (table, name) {
        (Some(table), name) => Ok(Cow::Owned(colormap_from_table(table, name)?)),
        (None, None) => Ok(Cow::Borrowed(default_colormap())),
        (None, Some(name)) => Colormap::by_name(name).map(Cow::Borrowed).ok_or_else(|| {
            let known: Vec<&'static str> = fieldglass_core::colormap::colormaps()
                .iter()
                .map(|c| c.name())
                .collect();
            fieldglass_core::UnknownName::new("colormap", name, &known).into()
        }),
    }
}

/// The colormap a caller sent as a lookup table — [`RenderOptions::colormap_table`]
/// and [`PaletteOptions::colormap_table`](crate::PaletteOptions::colormap_table).
///
/// One function for both option types, so the two cannot disagree about what
/// a table is or when it is refused. `name` is the colormap the same request
/// named, which must be absent.
#[cfg(feature = "render")]
pub(crate) fn colormap_from_table(table: &[u8], name: Option<&str>) -> Result<Colormap, Error> {
    if let Some(name) = name {
        return Err(both_colormaps(name));
    }
    let lut: &[u8; 256 * 3] = table.try_into().map_err(|_| {
        Error::invalid_option(format!(
            "a colormap table holds {}; it must hold 768, three for each of 256 entries",
            counted(table.len(), "byte")
        ))
    })?;
    Ok(Colormap::from_lut(
        "table",
        "Table",
        ColormapKind::Sequential,
        lut,
    ))
}

/// What the picker's `projection` string resolved to. Named `TargetKind` rather
/// than `TargetProjection` to avoid colliding with `core`'s
/// [`TargetProjection`] *trait* — this is the dispatch enum, not the per-target
/// math.
#[cfg(feature = "render")]
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum TargetKind {
    /// Paint the source grid unchanged (no warp).
    Source,
    /// Inverse-warp into one of the geographic targets.
    Warp(WarpTarget),
}

/// The caller's manual render window, from the four optional [`RenderOptions`]
/// fields: `None` when no edge is present, which is the grid's own window,
/// and the box as [`asked_window`] reads it when all four are.
///
/// One to three edges is refused as [`Error::InvalidOption`], naming the
/// edges left out (#2766). Such a box drew the grid's own window with no
/// word, as a box with no area did before #2695. [`crate::WarpOptions::bounds`]
/// takes all four edges or none, and this now reads the same way.
#[cfg(feature = "render")]
fn manual_render_window(o: &RenderOptions) -> Result<Option<LonLatBox>, Error> {
    let edges = [
        ("south", o.bounds_lat_min),
        ("north", o.bounds_lat_max),
        ("west", o.bounds_lon_min),
        ("east", o.bounds_lon_max),
    ];
    let missing: Vec<&str> = edges
        .iter()
        .filter(|(_, edge)| edge.is_none())
        .map(|(name, _)| *name)
        .collect();
    let [
        (_, Some(lat_min)),
        (_, Some(lat_max)),
        (_, Some(lon_min)),
        (_, Some(lon_max)),
    ] = edges
    else {
        if missing.len() == edges.len() {
            return Ok(None);
        }
        let named = match missing.split_last() {
            Some((last, [])) => format!("{last} edge"),
            Some((last, rest)) => format!("{} and {last} edges", rest.join(", ")),
            None => String::new(),
        };
        return Err(Error::invalid_option(format!(
            "the window is missing its {named}: it needs all four edges, or none for \
             the grid's own window"
        )));
    };
    asked_window(LonLatBox::new(lat_min, lat_max, lon_min, lon_max)).map(Some)
}

/// A window a caller named, as both surfaces that take one read it: the four
/// [`RenderOptions`] `bounds_*` fields and [`crate::WarpOptions::bounds`].
///
/// Longitude runs east from `lon_min`, so a `lon_max` below it names a box
/// across the antimeridian and is moved one turn east, the rule
/// [`eastward_lon_span`](fieldglass_core::projection::eastward_lon_span)
/// states for a grid's corners: `179` to `-179.5` is
/// `179` to `180.5`, the [`LonLatBox`] convention (#2695). It was dropped
/// before, and the grid's own window drawn with no word. The turn is added
/// to `lon_max` itself rather than through that function's span, so the box
/// is exactly the `lon_max + 360` one and a span too wide for an `f64` cannot
/// overflow to infinity.
///
/// A box that encloses no area is refused as [`Error::InvalidOption`], naming
/// it: an edge that is not finite, a south edge not below the north one, or
/// a `lon_max` still not above `lon_min` after the turn, which is one equal
/// to it or a whole turn or more below it. A zero-width or zero-height box
/// was dropped the same way.
///
/// A finite latitude edge past a pole, below -90 or above 90, is refused as
/// [`Error::InvalidOption`] too, naming the edge, the south one first, in the
/// words `ViewSpec::check` gives it (#2810). It was drawn, and a view of it
/// could then not be saved. A pole itself is an edge the box may have.
#[cfg(feature = "render")]
pub(crate) fn asked_window(asked: LonLatBox) -> Result<LonLatBox, Error> {
    let LonLatBox {
        lat_min,
        lat_max,
        lon_min,
        lon_max,
    } = asked;
    let finite = [lat_min, lat_max, lon_min, lon_max]
        .iter()
        .all(|v| v.is_finite());
    let east = if lon_max < lon_min {
        lon_max + 360.0
    } else {
        lon_max
    };
    if finite {
        for (edge, lat) in [("south", lat_min), ("north", lat_max)] {
            if let Some(why) = crate::latitude::refused_latitude(lat) {
                return Err(Error::invalid_option(format!(
                    "the window's {edge} edge {why}"
                )));
            }
        }
    }
    let window = LonLatBox::new(lat_min, lat_max, lon_min, east);
    if !finite || window.lat_max <= window.lat_min || window.lon_max <= window.lon_min {
        return Err(Error::invalid_option(format!(
            "the window (latitude {lat_min} to {lat_max}, longitude {lon_min} to {lon_max}) \
             encloses no area: it needs finite edges, a south edge below the north one, \
             and two different longitudes"
        )));
    }
    Ok(window)
}

/// The caller's output raster, or the reason the pair they sent is not one
/// (#465).
///
/// One rule in one place because two surfaces ask it: [`RenderOptions`], which
/// carries the whole display request, and [`crate::WarpOptions`], which is the
/// values-only warp the browser host drives. A second copy would be a second
/// answer to "is a width with no height a request?", which is exactly the
/// question a host wants answered identically by both.
///
/// Refused rather than clamped, in all three cases: a caller who asked for a
/// raster this build cannot make should hear which half of the ask was wrong,
/// not receive a different raster and have to measure it.
#[cfg(feature = "render")]
pub(crate) fn resolve_output_size(
    width: Option<u32>,
    height: Option<u32>,
) -> Result<Option<(u32, u32)>, Error> {
    let (width, height) = match (width, height) {
        (None, None) => return Ok(None),
        (Some(width), Some(height)) => (width, height),
        (Some(_), None) => {
            return Err(Error::invalid_option(
                "an output raster width was given with no height; the two describe one \
                         raster, so send both or neither"
                    .to_string(),
            ));
        }
        (None, Some(_)) => {
            return Err(Error::invalid_option(
                "an output raster height was given with no width; the two describe one \
                         raster, so send both or neither"
                    .to_string(),
            ));
        }
    };
    if width == 0 || height == 0 {
        return Err(Error::invalid_option(format!(
            "an output raster of {width} × {height} has no pixels"
        )));
    }
    if !raster_is_allocatable(width, height, isize::MAX as u64) {
        return Err(Error::invalid_option(format!(
            "an output raster of {width} × {height} is larger than this target can allocate"
        )));
    }
    Ok(Some((width, height)))
}

/// Bytes the widest buffer a sized raster allocates costs per pixel: the warp's
/// `Vec<f64>` of values. Its mask is one byte and the painter's RGBA is four, so
/// a raster this bound admits fits every buffer on either path.
#[cfg(feature = "render")]
const WIDEST_RASTER_ELEMENT: u64 = size_of::<f64>() as u64;

/// Whether a `width × height` raster is one Rust can allocate on a target whose
/// allocation ceiling is `limit` bytes (`isize::MAX`, per the `Vec` contract).
///
/// **The pixel count is the wrong bound.** `usize` is 32 bits on wasm32 — the
/// host this option exists for — so a count that fits `usize` there can still be
/// eight times too many *bytes*: `16384 × 16385` is 2.7 × 10⁸ pixels, comfortably
/// inside `u32`, and 2.1 GB of `f64`, which is past `isize::MAX` and panics with
/// "capacity overflow" inside [`fieldglass_core::warp`]. Under the browser
/// build's `panic = "abort"` that ends the Worker, from a number a JavaScript
/// caller supplied.
///
/// Only the guaranteed-panic case is refused. A raster that merely will not fit
/// in the memory available is the caller's own budget and is left to the
/// allocator, which is the same deal every other buffer on this surface gets.
///
/// `limit` is a parameter rather than `isize::MAX` read inside, so a test can
/// drive the branch that a 64-bit host can never reach.
#[cfg(feature = "render")]
pub(crate) fn raster_is_allocatable(width: u32, height: u32, limit: u64) -> bool {
    // `u64` throughout: two `u32`s multiply without overflow, and the byte count
    // then saturates rather than wrapping into a value that looks small.
    u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(WIDEST_RASTER_ELEMENT)
        <= limit
}

#[cfg(feature = "render")]
impl ResolvedOptions {
    /// Resolve `options`, or say which part of them is not a request: a
    /// preset of the other target's kind, an unknown colormap, a colormap
    /// named and sent as a table, or an output size that is not one.
    pub fn parse(options: &RenderOptions) -> Result<Self, Error> {
        let preset = options.projection_preset;
        // The targets that read `center_lon` take a number. One that is not
        // was drawn, as a NaN or infinite meridian, and a view of it could
        // then not be saved, since a view refuses it in these words (#2810).
        if matches!(
            options.projection,
            Projection::Orthographic
                | Projection::PolarStereographic
                | Projection::Mollweide
                | Projection::Robinson
                | Projection::EqualEarth
        ) && let Some(lon) = options.center_lon
            && !lon.is_finite()
        {
            return Err(Error::invalid_option(format!(
                "the {} center longitude is {lon}, not a number",
                fieldglass_core::quoted(options.projection.as_str())
            )));
        }
        let target = match options.projection {
            Projection::Source => TargetKind::Source,
            Projection::Equirectangular => TargetKind::Warp(WarpTarget::Equirectangular),
            Projection::WebMercator => TargetKind::Warp(WarpTarget::WebMercator),
            Projection::Orthographic => {
                TargetKind::Warp(orthographic_from_options(options, preset)?)
            }
            Projection::PolarStereographic => {
                TargetKind::Warp(polar_stereographic_from_options(options, preset)?)
            }
            Projection::Mollweide => TargetKind::Warp(WarpTarget::Mollweide {
                lon0: world_central_meridian(options),
            }),
            Projection::Robinson => TargetKind::Warp(WarpTarget::Robinson {
                lon0: world_central_meridian(options),
            }),
            Projection::EqualEarth => TargetKind::Warp(WarpTarget::EqualEarth {
                lon0: world_central_meridian(options),
            }),
        };
        let colormap = resolve_colormap(
            options.colormap_table.as_deref(),
            options.colormap.as_deref(),
        )?;
        // Only the two lat/lon targets draw a manual window, so only they
        // refuse one that encloses no area (#2695) or has only some of its
        // edges (#2766). The others ignore the box, as they did before: a
        // host that keeps Bounds set and switches to the globe or the source
        // view is not refused for it.
        let bounds = if matches!(
            target,
            TargetKind::Warp(WarpTarget::Equirectangular | WarpTarget::WebMercator)
        ) {
            manual_render_window(options)?
        } else {
            manual_render_window(options).ok().flatten()
        };
        Ok(Self {
            target,
            resampling: options.resampling,
            orientation: options.orientation,
            range_min: options.range_min,
            range_max: options.range_max,
            range_center: options.range_center,
            bounds,
            size: resolve_output_size(options.width, options.height)?,
            colormap,
            reverse_colormap: options.reverse_colormap.unwrap_or(false),
            scale: options.scale_mode,
        })
    }

    /// Whether this paints the source grid as stored rather than reprojecting.
    pub fn paints_the_source(&self) -> bool {
        matches!(self.target, TargetKind::Source)
    }
}

/// Resolve the orthographic center. A free-form `center_lat`/`center_lon`
/// (degrees) wins per component; otherwise the named preset supplies it; with
/// neither the center is the Atlantic view (0°N 0°E). (#71 shipped presets
/// only; #113 added the free-form center, of which the presets are now named
/// shortcuts.) A polar hemisphere preset is refused, not read as the Atlantic
/// view (#1075). A center latitude past a pole, or not a number, is refused
/// rather than drawn as the pole's view (#2810).
#[cfg(feature = "render")]
fn orthographic_from_options(
    o: &RenderOptions,
    preset: Option<ProjectionPreset>,
) -> Result<WarpTarget, Error> {
    use ProjectionPreset as P;
    let (preset_lat, preset_lon) = match preset {
        None | Some(P::Atlantic) => (0.0, 0.0),
        Some(P::Indian) => (0.0, 90.0),
        Some(P::Pacific) => (0.0, 180.0),
        Some(P::Americas) => (0.0, 270.0),
        Some(P::NorthPole) => (90.0, 0.0),
        Some(P::SouthPole) => (-90.0, 0.0),
        Some(other) => {
            return Err(preset_not_for(other, Projection::Orthographic));
        }
    };
    if let Some(why) = o.center_lat.and_then(crate::latitude::refused_latitude) {
        return Err(Error::invalid_option(format!(
            "the orthographic center latitude {why}"
        )));
    }
    Ok(WarpTarget::Orthographic {
        lat0: o.center_lat.unwrap_or(preset_lat),
        lon0: o.center_lon.unwrap_or(preset_lon),
    })
}

/// Resolve the polar-stereographic target. The pole is the hemisphere preset,
/// north when none is given. `lon0` — the central meridian oriented toward the
/// bottom edge — is the free-form `center_lon` when given, else 0°. (#113
/// added the free-form central meridian; #71 fixed it at 0°.) An orthographic
/// preset is refused, not read as the north aspect (#1075).
#[cfg(feature = "render")]
fn polar_stereographic_from_options(
    o: &RenderOptions,
    preset: Option<ProjectionPreset>,
) -> Result<WarpTarget, Error> {
    use ProjectionPreset as P;
    let hemisphere = match preset {
        None | Some(P::North) => fieldglass_core::Hemisphere::North,
        Some(P::South) => fieldglass_core::Hemisphere::South,
        Some(other) => {
            return Err(preset_not_for(other, Projection::PolarStereographic));
        }
    };
    Ok(WarpTarget::PolarStereographic {
        hemisphere,
        lon0: o.center_lon.unwrap_or(0.0),
    })
}

/// The refusal for a preset of the other target's kind (#1075).
#[cfg(feature = "render")]
fn preset_not_for(preset: ProjectionPreset, target: Projection) -> Error {
    let takes: Vec<String> = ProjectionPreset::of(target)
        .iter()
        .map(|p| fieldglass_core::quoted(p.as_str()))
        .collect();
    Error::invalid_option(format!(
        "the preset {preset} is not one {target} takes (expected {})",
        takes.join(", "),
        preset = fieldglass_core::quoted(preset.as_str()),
        target = fieldglass_core::quoted(target.as_str()),
    ))
}

/// The central meridian of a whole-world target (Mollweide, Robinson, Equal
/// Earth): the free-form `center_lon` when given, else 0° (Greenwich-centered).
/// These take no preset — they always show the whole globe, and recentering is
/// the only knob.
#[cfg(feature = "render")]
fn world_central_meridian(o: &RenderOptions) -> f64 {
    o.center_lon.unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// The targets
// ---------------------------------------------------------------------------

/// Which lat/lon → pixel target projection the warp paints into. Every one
/// shares the same source inverse map; they differ in how output pixels are
/// distributed and whether they have a lat/lon-box extent at all.
#[cfg(feature = "render")]
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum WarpTarget {
    /// Rows linear in latitude. Honors a manual lat/lon window and echoes its
    /// geographic extent back.
    Equirectangular,
    /// Rows linear in Mercator Y, otherwise as
    /// [`Equirectangular`](Self::Equirectangular).
    WebMercator,
    /// Azimuthal target parameterized by a center; fits a disc to a square
    /// raster and has no lat/lon-box extent to echo.
    Orthographic {
        /// Center latitude, degrees.
        lat0: f64,
        /// Center longitude, degrees.
        lon0: f64,
    },
    /// Azimuthal target parameterized by a hemisphere and a central meridian.
    PolarStereographic {
        /// The pole the picture is centered on.
        hemisphere: fieldglass_core::Hemisphere,
        /// The meridian oriented toward the bottom edge, degrees.
        lon0: f64,
    },
    /// Pseudocylindrical equal-area world target parameterized by its central
    /// meridian; fits an ellipse to a 2:1 raster with no lat/lon-box extent.
    Mollweide {
        /// Central meridian, degrees.
        lon0: f64,
    },
    /// Pseudocylindrical *compromise* world target (Robinson's table), likewise
    /// parameterized by its central meridian only.
    Robinson {
        /// Central meridian, degrees.
        lon0: f64,
    },
    /// Pseudocylindrical equal-area world target (Equal Earth), likewise
    /// parameterized by its central meridian only.
    EqualEarth {
        /// Central meridian, degrees.
        lon0: f64,
    },
}

#[cfg(feature = "render")]
impl WarpTarget {
    /// The name a picker caption prints for this target.
    pub fn label(self) -> &'static str {
        match self {
            WarpTarget::Equirectangular => "equirectangular",
            WarpTarget::WebMercator => "web mercator",
            WarpTarget::Orthographic { .. } => "orthographic",
            WarpTarget::PolarStereographic { .. } => "polar stereographic",
            WarpTarget::Mollweide { .. } => "mollweide",
            WarpTarget::Robinson { .. } => "robinson",
            WarpTarget::EqualEarth { .. } => "equal earth",
        }
    }
}

/// A concrete, constructed render target — the same value the warp paints into
/// and the overlay projects polylines onto. Centralizing construction here
/// guarantees the render and the overlay agree on the exact raster (dims,
/// clamped Mercator band, azimuthal disc side) pixel-for-pixel.
#[cfg(feature = "render")]
#[derive(Debug, Clone)]
enum BuiltTarget {
    Equirect(TargetRaster),
    Mercator(WebMercator),
    Ortho(Orthographic),
    Polar(PolarStereographic),
    Moll(Mollweide),
    Robin(Robinson),
    EqEarth(EqualEarth),
}

#[cfg(feature = "render")]
impl BuiltTarget {
    fn dims(&self) -> (u32, u32) {
        match self {
            BuiltTarget::Equirect(t) => t.dims(),
            BuiltTarget::Mercator(t) => t.dims(),
            BuiltTarget::Ortho(t) => t.dims(),
            BuiltTarget::Polar(t) => t.dims(),
            BuiltTarget::Moll(t) => t.dims(),
            BuiltTarget::Robin(t) => t.dims(),
            BuiltTarget::EqEarth(t) => t.dims(),
        }
    }

    fn warp(&self, source: &SourceGrid<'_>, resampling: Resampling) -> WarpedRaster {
        match self {
            BuiltTarget::Equirect(t) => warp(source, t, resampling),
            BuiltTarget::Mercator(t) => warp(source, t, resampling),
            BuiltTarget::Ortho(t) => warp(source, t, resampling),
            BuiltTarget::Polar(t) => warp(source, t, resampling),
            BuiltTarget::Moll(t) => warp(source, t, resampling),
            BuiltTarget::Robin(t) => warp(source, t, resampling),
            BuiltTarget::EqEarth(t) => warp(source, t, resampling),
        }
    }

    /// [`WarpPlan::heap_bytes_for`](fieldglass_core::WarpPlan::heap_bytes_for)
    /// into this target: what [`plan`](Self::plan) would hold.
    fn plan_bytes(&self, source: &SourceGrid<'_>, resampling: Resampling) -> u64 {
        use fieldglass_core::WarpPlan;
        match self {
            BuiltTarget::Equirect(t) => WarpPlan::heap_bytes_for(source, t, resampling),
            BuiltTarget::Mercator(t) => WarpPlan::heap_bytes_for(source, t, resampling),
            BuiltTarget::Ortho(t) => WarpPlan::heap_bytes_for(source, t, resampling),
            BuiltTarget::Polar(t) => WarpPlan::heap_bytes_for(source, t, resampling),
            BuiltTarget::Moll(t) => WarpPlan::heap_bytes_for(source, t, resampling),
            BuiltTarget::Robin(t) => WarpPlan::heap_bytes_for(source, t, resampling),
            BuiltTarget::EqEarth(t) => WarpPlan::heap_bytes_for(source, t, resampling),
        }
    }

    /// [`WarpPlan::new`](fieldglass_core::WarpPlan::new) into this target:
    /// [`warp`](Self::warp) with the sampling left for later.
    fn plan(&self, source: &SourceGrid<'_>, resampling: Resampling) -> fieldglass_core::WarpPlan {
        use fieldglass_core::WarpPlan;
        match self {
            BuiltTarget::Equirect(t) => WarpPlan::new(source, t, resampling),
            BuiltTarget::Mercator(t) => WarpPlan::new(source, t, resampling),
            BuiltTarget::Ortho(t) => WarpPlan::new(source, t, resampling),
            BuiltTarget::Polar(t) => WarpPlan::new(source, t, resampling),
            BuiltTarget::Moll(t) => WarpPlan::new(source, t, resampling),
            BuiltTarget::Robin(t) => WarpPlan::new(source, t, resampling),
            BuiltTarget::EqEarth(t) => WarpPlan::new(source, t, resampling),
        }
    }

    /// Run `f` with this target's prepared forward map: the one dispatch over
    /// the targets that every overlay projection goes through. Each target
    /// reports its own seam-split rule (`ForwardMap::seam_split`), so the only
    /// per-variant work is preparing the concrete map.
    fn with_map<R>(&self, f: impl FnOnce(&dyn ForwardMap) -> R) -> R {
        match self {
            BuiltTarget::Equirect(t) => f(&t.prepare()),
            BuiltTarget::Mercator(t) => f(&t.prepare()),
            BuiltTarget::Ortho(t) => f(&t.prepare()),
            BuiltTarget::Polar(t) => f(&t.prepare()),
            BuiltTarget::Moll(t) => f(&t.prepare()),
            BuiltTarget::Robin(t) => f(&t.prepare()),
            BuiltTarget::EqEarth(t) => f(&t.prepare()),
        }
    }

    /// The `(lat, lon)` a single output pixel maps to — the inverse of the
    /// target projection, the same map [`warp`] walks per pixel. `None` when the
    /// pixel falls off the globe (e.g. outside an azimuthal disc). `py` is in
    /// the raster's own orientation (row 0 = top), so a flipped render must
    /// un-flip the click first.
    fn pixel_to_lonlat(&self, px: u32, py: u32) -> Option<(f64, f64)> {
        match self {
            BuiltTarget::Equirect(t) => t.prepare().pixel_to_lonlat(px, py),
            BuiltTarget::Mercator(t) => t.prepare().pixel_to_lonlat(px, py),
            BuiltTarget::Ortho(t) => t.prepare().pixel_to_lonlat(px, py),
            BuiltTarget::Polar(t) => t.prepare().pixel_to_lonlat(px, py),
            BuiltTarget::Moll(t) => t.prepare().pixel_to_lonlat(px, py),
            BuiltTarget::Robin(t) => t.prepare().pixel_to_lonlat(px, py),
            BuiltTarget::EqEarth(t) => t.prepare().pixel_to_lonlat(px, py),
        }
    }
}

/// `(BuiltTarget, used extent)` — the concrete warp target plus the lat/lon box
/// it actually rendered (`None` for the azimuthal targets).
#[cfg(feature = "render")]
type BuiltWarpTarget = (BuiltTarget, Option<LonLatBox>);

/// Build the concrete [`BuiltTarget`] for a warp, returning the geographic
/// extent actually used for the lat/lon-box targets (echoed back to the UI) or
/// `None` for the azimuthal targets.
///
/// The lat/lon-box targets resolve a geographic extent (the grid's own render
/// window, possibly replaced by a manual one); the azimuthal targets fit a disc
/// to the raster, so they never ask for it — skipping the perimeter-walk bbox
/// for planar sources — and report no box extent. Output dims size to the source
/// grid for the box targets. An array grid on Web Mercator, or on
/// Equirectangular over a Bounds window, takes the window's shape as that
/// target draws it at its own width ([`array_raster_dims`], #2664), and so
/// does a rotated or projected grid on Equirectangular without one, at the
/// width [`reshaped_columns`] gives it (#2683), and a lat/lon or Gaussian grid
/// whose cells are not square (#2706). On both box targets a lat/lon or
/// Gaussian grid keeps a raster row for each of its rows in view, and a grid
/// with fewer columns to draw than the floor a raster column for each,
/// within the raster's bound ([`keep_grid_lines`], #2706); the
/// azimuthal discs use a square raster
/// (`side = max(ni, nj)`) so the globe stays circular rather than elliptical.
/// Every one of them is then floored by [`raise_to_min_raster`], so a coarse
/// grid's reprojection is drawn at display scale rather than at the data's
/// (#514). This is the only place that floor is applied, which is why the
/// `"source"` target — which never reaches here — keeps its native size. A
/// derived size past [`MAX_DERIVED_RASTER_PIXELS`] is then scaled into it,
/// keeping its aspect ([`fit_derived_raster`], #918). A grid that is a list
/// of cells sizes from [`sizing_shape`] and, on the box targets, from
/// [`list_raster_dims`] over the box, in place of its `ni × nj`, which is a
/// cell count by one; one short of the floor takes the box's shape at the
/// floor (#2660). A lookup grid's own window is `core`'s
/// [`GridGeometry::render_window`] (#2083, #2614). A Bounds edge a hair
/// past a lat/lon, Gaussian or Mercator grid's edge is read as on it
/// ([`edges_typed_on_grid`], #2805).
///
/// [`ResolvedOptions::size`] is the caller's own raster when they named one
/// (#465), and it replaces both of those rules for the two box targets: the
/// derived shape *and* the floor, because a request for 512 × 512 that came back
/// 720 × 720 is not the raster the caller asked for. The azimuthal and world
/// targets ignore it and keep the aspect their projection fixes, scaled into
/// the pixel budget like any derived size.
///
/// `ni`/`nj` are the shape of the **source** array and stay separate from
/// `geometry`, because they are not always its: a spectral message is
/// synthesized onto a grid whose size the caller already holds. Everything else
/// about the source — its render window, whether it closes on itself in
/// longitude, whether its axes carry any geographic shape at all — is read off
/// `geometry` here, so the warp, the overlay projection and the pixel probe
/// cannot ask for it differently.
///
/// Whether the source closes on itself in longitude
/// ([`GridGeometry::is_periodic_x`]) is what decides whether a full-turn window
/// tiles as a circle or as an interval, and it cannot be read back off the
/// window: a grid that declares a duplicated seam column also spans exactly
/// 360°, and wants the interval treatment.
#[cfg(feature = "render")]
fn build_warp_target(
    target_kind: WarpTarget,
    ni: u32,
    nj: u32,
    geometry: &GridGeometry,
    reduced: bool,
    resolved: &ResolvedOptions,
) -> Result<BuiltWarpTarget, Error> {
    // Everything below the target kind is read off the source and the request
    // here rather than at each of the three call sites, which passed the same
    // five expressions and had to keep agreeing about them: the warp, the
    // overlay projection and the pixel probe must build *byte-identical*
    // geometry or a coastline lands off the map it is drawn over.
    // A list of cells has no shape of its own to size from (#2083), and a
    // lookup grid's window is widened where its cells enclose no area
    // (`GridGeometry::render_window`, #2614). One whose cells measure no
    // spacing has nothing to draw (#2630).
    require_lookup_spacing(geometry)?;
    let list_of = lists_cells(geometry, ni, nj).then(|| u64::from(ni) * u64::from(nj));
    let window_of_source = || geometry_render_window(geometry);
    let (ni, nj) = sizing_shape(geometry, ni, nj);
    // A Bounds edge typed a hair past the grid's edge is read as on it (#2805).
    let bounds_override = resolved
        .bounds
        .map(|window| edges_typed_on_grid(window, geometry));
    let lon_periodic = geometry.is_periodic_x();
    // Whether the source's array axes carry no geographic shape, so the box
    // targets must take theirs from the window instead ([`box_raster_dims`]).
    let shapeless_axes = matches!(geometry, GridGeometry::Lookup(_));
    // The caller's output raster, for the box targets (#465). `None` keeps the
    // derived shape and the display floor.
    let size = resolved.size;
    // A raster derived from the source's shape is held to a pixel budget
    // (#918): the world and azimuthal targets scale with `max(ni, nj)²` and
    // ignore a named size, so a long, narrow grid holding every value it
    // states would otherwise ask a 64-bit host for hundreds of gigabytes.
    // Each edge is then held to what a canvas takes on a side (#2792).
    let derived =
        |dims: (u32, u32)| hold_to_edge_limit(fit_derived_raster(raise_to_min_raster(dims)));

    // The two box arms ask the same question, so it is answered once here
    // rather than twice below. `aspect` is the window's width : height as
    // the target draws it: in degrees on Equirectangular, on the map on Web
    // Mercator. `array_dims` gives an array grid's raster, in the window's
    // shape ([`array_raster_dims`]) or at its own `ni × nj`, which is its
    // shape only in degrees, only over its own extent and only for a lat/lon
    // or Gaussian grid of square cells. It is asked only of an array grid, so a lookup grid
    // never computes its own window for it.
    let box_dims =
        |aspect: Option<f64>, array_dims: Option<&dyn Fn() -> (u32, u32)>| -> (u32, u32) {
            match size {
                Some(dims) => dims,
                // The window's shape, then floored so the seam, the map body edge
                // and the overlays that must register against them resolve at
                // display scale rather than at the data's (#514).
                // A list of cells takes about one pixel a cell in the window's
                // proportions, so a narrow list over a wide window is not drawn
                // at its long edge squared (#2083). One whose long edge falls
                // short of the floor takes the window's shape at the floor, as
                // any other lookup grid does: rounded at its own size, 3 cells
                // over a 1.5:1 window were 2 × 1 and drawn 720 × 360 (#2660).
                None => derived(if let Some(cells) = list_of {
                    let (w, h) = list_raster_dims(cells, aspect);
                    if w.max(h) < MIN_REPROJECTED_LONG_EDGE {
                        box_raster_dims(w, h, aspect)
                    } else {
                        (w, h)
                    }
                } else if shapeless_axes {
                    box_raster_dims(ni, nj, aspect)
                } else if let Some(array_dims) = array_dims {
                    array_dims()
                } else {
                    (ni, nj)
                }),
            }
        };
    match target_kind {
        WarpTarget::Equirectangular => {
            let window = bounds_override.unwrap_or_else(window_of_source);
            let LonLatBox {
                lat_min,
                lat_max,
                lon_min,
                lon_max,
            } = window;
            // An array grid's raster by the rule `Session::warp`'s default
            // shares, there without the display floor (#2688): a lat/lon or
            // Gaussian grid's `ni × nj` copy over its own extent and the
            // columns a Bounds window covers (#515, #2664) when its cells are
            // square, any other array grid in the window's shape with or
            // without one (#2683, #2706).
            let array_dims = || {
                equirect_array_dims(
                    geometry,
                    ni,
                    nj,
                    window,
                    bounds_override.is_some(),
                    DisplayFloor::On,
                    reduced,
                )
            };
            // A lookup grid's axes carry no shape to reshape: `box_dims` sizes
            // it from the window alone, so it is given no array raster here.
            let array_dims: Option<&dyn Fn() -> (u32, u32)> = if shapeless_axes {
                None
            } else {
                Some(&array_dims)
            };
            let (width, height) = box_dims(degree_aspect(window), array_dims);
            let target = TargetRaster {
                width,
                height,
                lat_max,
                lat_min,
                lon_min,
                lon_max,
                lon_periodic,
            };
            Ok((BuiltTarget::Equirect(target), Some(window)))
        }
        WarpTarget::WebMercator => {
            let window = bounds_override.unwrap_or_else(window_of_source);
            let LonLatBox {
                lat_min,
                lat_max,
                lon_min,
                lon_max,
            } = window;
            // The rows are even in Mercator `y`, so the raster takes the
            // window's shape on the map, not in degrees: 50 to 51°N by 10 to
            // 11.5°E is about 0.954:1, where its 1.5:1 in degrees drew the map
            // at about `cos(lat)` of its height (#2664). An array grid takes it too,
            // since its `ni × nj` is its shape in degrees. A band with no
            // Mercator span has no ratio, and is refused below.
            let on_map = WebMercator::new(0, 0, lat_min, lat_max, lon_min, lon_max, lon_periodic);
            let on_the_map = on_map.aspect_ratio();
            // An array grid takes that aspect at the columns the window covers,
            // all `ni` of them over its own extent.
            let mercator_dims = || {
                let own = if bounds_override.is_some() {
                    window_of_source()
                } else {
                    window
                };
                let columns = covered_columns(ni, window, own);
                // The height is held to the rows the grid's own density
                // gives the window (#2703), in Mercator `y`: its columns'
                // density, since the pixels are square, over the band the
                // map keeps, inside ±85.0511°. A grid whose cells are more
                // than twice as tall as wide is held to the height cells
                // twice as tall as wide would give it, so one whose columns
                // are far closer than its rows does not draw a column of
                // pixels for every step across.
                let own_map = WebMercator::new(
                    0,
                    0,
                    own.lat_min,
                    own.lat_max,
                    own.lon_min,
                    own.lon_max,
                    lon_periodic,
                );
                let kept = own_map.extent();
                let own_across = (kept.lon_max - kept.lon_min).to_radians();
                // A cell's height over its width in degrees: the step
                // between row centers over the step between columns, of
                // which a grid that closes on itself has `ni` round the
                // circle and any other `ni - 1` between its edge columns.
                let steps_across = if lon_periodic {
                    ni
                } else {
                    ni.saturating_sub(1)
                };
                let cell = ((own.lat_max - own.lat_min) / f64::from(nj.saturating_sub(1)))
                    / ((own.lon_max - own.lon_min) / f64::from(steps_across));
                // `min` takes the 1 over a NaN, from a grid of one row or
                // column, which has no shape to limit.
                let density = f64::from(ni) / own_across * (2.0 / cell).min(1.0);
                // Spans in `y`: a box's span in radians across over its
                // aspect on the map.
                let span_y = |across: f64, aspect: Option<f64>| aspect.map_or(0.0, |a| across / a);
                let own_y = span_y(own_across, own_map.aspect_ratio());
                let down = span_y((lon_max - lon_min).to_radians(), on_the_map);
                let max_height = rows_over(own_y * density, own_y, down, ni, nj);
                let dims =
                    array_raster_dims(ni, nj, columns, on_the_map, max_height, DisplayFloor::On);
                // A strip keeps every line it draws (#2706): its rows at
                // their closest spacing in `y` in the window, with core's
                // formula and ±85.0511° clamp, and its columns at their
                // density in longitude.
                // Where the map puts the pixels of a raster `w × h`, for
                // telling which of the grid's rows they land on (#2792), but
                // for a reduced grid, whose nearest sample is not the row
                // under the pixel.
                let pixels = |w: u32, h: u32| {
                    let map =
                        WebMercator::new(w, h, lat_min, lat_max, lon_min, lon_max, lon_periodic)
                            .prepare();
                    pixel_axes(&map, w, h)
                };
                let pixels: Option<&PixelAxes<'_>> = (!reduced).then_some(&pixels);
                keep_grid_lines(
                    dims,
                    on_the_map,
                    strip_rows(
                        geometry,
                        nj,
                        own,
                        window,
                        &|a: f64, b: f64| {
                            // The span in `y` between two latitudes, as the
                            // map itself reads it, over 1° of longitude.
                            let one_degree = WebMercator::new(0, 0, a, b, 0.0, 1.0, false);
                            span_y(1.0_f64.to_radians(), one_degree.aspect_ratio())
                        },
                        pixels,
                    ),
                    lines_over(ni, own.lon_max - own.lon_min, lon_max - lon_min),
                    strip_columns(geometry, (ni, nj), own, window, pixels),
                )
            };
            let (width, height) = box_dims(on_the_map, Some(&mercator_dims));
            let merc = WebMercator::new(
                width,
                height,
                lat_min,
                lat_max,
                lon_min,
                lon_max,
                lon_periodic,
            );
            let LonLatBox {
                lat_min: used_lat_min,
                lat_max: used_lat_max,
                ..
            } = merc.extent();
            // A lat band lying entirely outside the ±85.0511° Web Mercator
            // cutoff clamps to a single edge, collapsing the Y span to zero and
            // smearing every row to one latitude. Reject it rather than emit a
            // degenerate single-row raster.
            if used_lat_max - used_lat_min <= f64::EPSILON {
                return Err(Error::invalid_option(format!(
                    "Web Mercator latitude band [{lat_min}, {lat_max}] lies outside the \
                         renderable ±85.0511° range",
                )));
            }
            let used = merc.extent();
            Ok((BuiltTarget::Mercator(merc), Some(used)))
        }
        WarpTarget::Orthographic { lat0, lon0 } => {
            // Square so the globe stays circular, floored so its limb is a
            // curve rather than a staircase (#514).
            let (side, _) = derived((ni.max(nj), ni.max(nj)));
            Ok((
                BuiltTarget::Ortho(Orthographic::new(side, side, lat0, lon0)),
                None,
            ))
        }
        WarpTarget::PolarStereographic { hemisphere, lon0 } => {
            // Square so the globe stays circular, floored so its limb is a
            // curve rather than a staircase (#514).
            let (side, _) = derived((ni.max(nj), ni.max(nj)));
            Ok((
                BuiltTarget::Polar(PolarStereographic::new(side, side, hemisphere, lon0)),
                None,
            ))
        }
        WarpTarget::Mollweide { lon0 } => {
            let (w, h) = derived(world_raster_dims(ni, nj, Mollweide::ASPECT_RATIO));
            Ok((BuiltTarget::Moll(Mollweide::new(w, h, lon0)), None))
        }
        WarpTarget::Robinson { lon0 } => {
            let (w, h) = derived(world_raster_dims(ni, nj, Robinson::ASPECT_RATIO));
            Ok((BuiltTarget::Robin(Robinson::new(w, h, lon0)), None))
        }
        WarpTarget::EqualEarth { lon0 } => {
            let (w, h) = derived(world_raster_dims(ni, nj, EqualEarth::ASPECT_RATIO));
            Ok((BuiltTarget::EqEarth(EqualEarth::new(w, h, lon0)), None))
        }
    }
}

/// How far past a grid's outer row or column a Bounds edge may lie and
/// still be read as on it, in degrees (#2805): half the last of the three
/// decimals the panel shows a Bounds edge to, so an edge typed as shown is
/// within it.
#[cfg(feature = "render")]
const TYPED_EDGE_SLACK_DEG: f64 = 5e-4;

/// `window`, a caller's Bounds box, with each edge that lies just past the
/// grid's outer row or column moved onto it (#2805).
///
/// The box targets put their edge pixels on the window's edges (#2793), and
/// the lat/lon, Gaussian and Mercator inverses test a grid's outer rows and
/// columns exactly. A box typed at the grid's edges as the panel shows them,
/// to three decimals, can sit a hair outside the grid, or an ulp outside when
/// its coordinates were float32 or it was carried a turn, and its edge pixel
/// row or column then drew blank. An edge the grid's own inverse does not
/// place, at or past the grid's edge by no more than
/// [`TYPED_EDGE_SLACK_DEG`] and no more than half the step to the next row
/// or column in, so it is still in the edge line's own cell, is put on the
/// grid's edge: the edge itself, or where a turn carried it an ulp or so
/// off, the nearest value inside it that the inverse places. The window the
/// render reports is the one it drew, and drawn again it is not moved.
/// `Session::warp` reads a window the same way.
///
/// So a box inside the grid, or past it by more than that, keeps the window
/// it asked for, and so does an edge the grid already places: every edge
/// inside the grid, and every longitude of a grid that closes on itself,
/// which has no edge column. An edge moves only onto a line the window
/// still holds, and only where the moved edge is still past the opposite
/// one: a box a few ulps wide on a line carried a turn is left as asked,
/// not made a box of no width. Only a grid whose rows are circles of latitude and whose
/// columns are meridians ([`rows_are_latitude_circles`]) has outer lines
/// along a box's edges.
#[cfg(feature = "render")]
pub(crate) fn edges_typed_on_grid(window: LonLatBox, geometry: &GridGeometry) -> LonLatBox {
    let place = geometry.forward_at();
    let Some(((ni, nj), (mid_lat, mid_lon))) = geometry
        .dims()
        .filter(|_| rows_are_latitude_circles(geometry))
        .and_then(|(ni, nj)| Some(((ni, nj), place(ni / 2, nj / 2)?)))
    else {
        return window;
    };
    let own = geometry_render_window(geometry);
    let inverse = geometry.inverse_at();
    let on_lat = |lat: f64| inverse(lat, mid_lon).is_some();
    let on_lon = |lon: f64| inverse(mid_lat, lon).is_some();
    // The slack at an edge `step` from the next line in.
    let slack = |step: f64| {
        Some(step.abs() / 2.0)
            .filter(|half| *half > 0.0 && half.is_finite())
            .map(|half| half.min(TYPED_EDGE_SLACK_DEG))
    };
    // `line`, or the nearest value to it a few ulps toward the grid's inside
    // (`up` for a south or west edge) that `placed` takes.
    let onto = |line: f64, up: bool, placed: &dyn Fn(f64) -> bool| {
        let mut v = line;
        for _ in 0..64 {
            if placed(v) {
                return Some(v);
            }
            v = if up { v.next_up() } else { v.next_down() };
        }
        None
    };
    let mut out = window;
    let lat = |j: u32| place(0, j).map(|(lat, _)| lat);
    if nj >= 2
        && let (Some(first), Some(second), Some(penult), Some(last)) =
            (lat(0), lat(1), lat(nj - 2), lat(nj - 1))
    {
        // The steps in from the north and the south edge rows.
        let (north, south) = if first > last {
            (first - second, penult - last)
        } else {
            (last - penult, second - first)
        };
        if let Some(slack) = slack(north)
            && (0.0..=slack).contains(&(out.lat_max - own.lat_max))
            && own.lat_max > out.lat_min
            && !on_lat(out.lat_max)
            && let Some(edge) = onto(own.lat_max, false, &on_lat)
            && edge > out.lat_min
        {
            out.lat_max = edge;
        }
        if let Some(slack) = slack(south)
            && (0.0..=slack).contains(&(own.lat_min - out.lat_min))
            && own.lat_min < out.lat_max
            && !on_lat(out.lat_min)
            && let Some(edge) = onto(own.lat_min, true, &on_lat)
            && edge < out.lat_max
        {
            out.lat_min = edge;
        }
    }
    if ni >= 2
        && let Some(slack) = slack((own.lon_max - own.lon_min) / f64::from(ni - 1))
        && let Some(turns) = grid_turns_to(out, own)
    {
        let (west, east) = (own.lon_min + 360.0 * turns, own.lon_max + 360.0 * turns);
        if (0.0..=slack).contains(&(west - out.lon_min))
            && west < out.lon_max
            && !on_lon(out.lon_min)
            && let Some(edge) = onto(west, true, &on_lon)
            && edge < out.lon_max
        {
            out.lon_min = edge;
        }
        if (0.0..=slack).contains(&(out.lon_max - east))
            && east > out.lon_min
            && !on_lon(out.lon_max)
            && let Some(edge) = onto(east, false, &on_lon)
            && edge > out.lon_min
        {
            out.lon_max = edge;
        }
    }
    out
}

/// Whether a grid is a list of cells rather than a raster: a lookup grid with
/// a single row or column (#2083).
///
/// A lookup grid finds a cell by searching for the nearest center, so its
/// indices place nothing; only its second axis, where it has one, makes its
/// array a raster at all. An ICON field placed by its CLAT and CLON (#420) is
/// 542,040 cells by one row in the order the grid lists them. Its `ni × nj` is
/// a cell count, not a shape: painted as stored it is a strip, and a warp at
/// that shape is one or two output rows, which sit on the edges of the grid's
/// extent and sample nothing inside it.
pub(crate) fn lists_cells(geometry: &GridGeometry, ni: u32, nj: u32) -> bool {
    matches!(geometry, GridGeometry::Lookup(_)) && (ni < 2 || nj < 2)
}

/// The shape a raster derived from a source grid is sized from: `ni × nj`,
/// except for a grid that is a list of cells ([`lists_cells`], #2083).
///
/// That one has no shape to take, so it is given one: [`list_raster_dims`]
/// over its own window ([`geometry_render_window`]), as many pixels as it has cells in
/// the proportions of its extent in degrees. That is the shape a one-to-one
/// copy of a lat/lon grid of the same cells would have. ICON-D2's 542,040
/// cells over 24.7° of longitude by 15.1° of latitude are 941 × 576. The world
/// and azimuthal targets read their long edge from this; the lat/lon boxes and
/// the default of `Session::warp` call [`list_raster_dims`] over their own
/// window instead.
#[cfg(feature = "render")]
pub(crate) fn sizing_shape(geometry: &GridGeometry, ni: u32, nj: u32) -> (u32, u32) {
    if !lists_cells(geometry, ni, nj) {
        return (ni, nj);
    }
    list_raster_dims(
        u64::from(ni) * u64::from(nj),
        degree_aspect(geometry_render_window(geometry)),
    )
}

/// The raster a list of `cells` cells ([`lists_cells`]) is drawn at over a
/// window of width : height `aspect` when no size is named: about one pixel
/// a cell, in those proportions (#2083). The aspect is the window's in
/// degrees ([`degree_aspect`]), or on the map for Web Mercator (#2664).
///
/// The pixel count is held to about the cell count whatever the window, so a
/// narrow list drawn over a wide window is not given a square of its longest
/// edge: a 1 × 5,000 scan line over a 20° square window is 71 × 71, not
/// 5,000 × 5,000. A window with no proportions, `None` from either of those,
/// is taken as square. Each edge keeps at
/// least one pixel and at most one per cell, so a sliver window gives a strip
/// of the cells rather than a raster wider than the list. The caller still
/// holds the result to [`MAX_DERIVED_RASTER_PIXELS`].
///
/// This is the raster itself only where no display floor applies, as for
/// `Session::warp`'s default. The lat/lon-box targets of [`project`] draw a
/// list whose long edge here falls short of [`MIN_REPROJECTED_LONG_EDGE`] in
/// the window's shape at that floor ([`box_raster_dims`]), because an edge of
/// about √cells has too few pixels to show the shape with: 3 cells over a
/// 1.5:1 window are 2 × 1 here and drawn 720 × 480 on Equirectangular
/// (#2660), and 687 × 720 on Web Mercator, where that window is 0.954:1 at
/// 50°N (#2664).
#[cfg(feature = "render")]
pub(crate) fn list_raster_dims(cells: u64, aspect: Option<f64>) -> (u32, u32) {
    let aspect = aspect.unwrap_or(1.0);
    let cells_f = cells as f64;
    // `as u32` saturates; the clamp keeps each edge within one pixel a cell.
    let edge = |e: f64| (e.round().max(1.0).min(cells_f.max(1.0))) as u32;
    (
        edge((cells_f * aspect).sqrt()),
        edge((cells_f / aspect).sqrt()),
    )
}

/// Refuse to warp a lookup grid whose cells measure no spacing: nearly all
/// of those with a position share it with another (the cutoff is the 95th
/// percentile of the nearest-neighbor distance, so it is zero only when about 95%
/// or more of the sampled cells have a twin), so a nearest-cell lookup
/// finds a cell only at its exact center and the draw would come back with
/// no pixel set, saying nothing (#2630). [`SpatialIndex::max_chord`] is zero
/// for such an index, and its doc asks a caller placing a field to refuse it
/// (#420), as an unstructured grid's coordinates are refused when they are
/// attached.
///
/// [`SpatialIndex::max_chord`]: fieldglass_core::spatial_index::SpatialIndex::max_chord
#[cfg(feature = "render")]
pub(crate) fn require_lookup_spacing(geometry: &GridGeometry) -> Result<(), Error> {
    let GridGeometry::Lookup(index) = geometry else {
        return Ok(());
    };
    if index.max_chord() > 0.0 {
        return Ok(());
    }
    let (ni, nj) = index.dims();
    Err(Error::unsupported(format!(
        "nearly all cells of this {ni} × {nj} grid that have a position share their position \
         with another, so its coordinates measure no spacing between cells and a map can place \
         nothing"
    )))
}

/// Refuse to paint a grid that is a list of cells ([`lists_cells`]) as it is
/// stored: `Session::render`, the `"source"` target, and the overlays and
/// probe drawn over it (#2083). Its cells in storage order are not a picture
/// of the grid, as for a grid nothing places yet (ADR-0019 D7); a warp onto a
/// map is.
#[cfg(feature = "render")]
pub(crate) fn require_source_view(geometry: &GridGeometry, ni: u32, nj: u32) -> Result<(), Error> {
    if !lists_cells(geometry, ni, nj) {
        return Ok(());
    }
    Err(Error::unsupported(format!(
        "this {ni} × {nj} grid is a list of cells placed by their positions, with a single \
         row or column, so painting it as stored is not a picture of the grid; warp it onto \
         a map instead"
    )))
}

/// Width : height of `window` in degrees, the shape an Equirectangular
/// raster of it has: `None` for a window that encloses no area, has its
/// edges the wrong way round or has a corner that is not finite.
#[cfg(feature = "render")]
pub(crate) fn degree_aspect(window: LonLatBox) -> Option<f64> {
    let across = window.lon_max - window.lon_min;
    let down = window.lat_max - window.lat_min;
    (across > 0.0 && down > 0.0)
        .then_some(across / down)
        .filter(|a| a.is_finite())
}

/// The width : height an array grid is drawn at on Equirectangular over the
/// Bounds window `window`, its own window being `own` (#2664).
///
/// The window's shape in degrees, scaled by how the grid's `ni × nj` differs
/// from its own window's: a regular grid's window runs from its first cell
/// center to its last, so a 16 × 31 grid of 2° cells spans 30° by 60°, 0.5:1,
/// where its `ni × nj` is 0.516:1. Unscaled, a Bounds box equal to the grid's
/// own window drew 3% shorter than the same window with no Bounds, and the
/// panel's first zoom tick, which sets one, moved the map under the pointer.
/// Scaled, that box draws exactly the `ni × nj` copy, and a box of another
/// shape changes the copy's shape by as much as it changes the window's.
///
/// `None` when `window` has no proportions; the unscaled window shape when
/// the grid's own window has none or the grid has no rows or columns.
#[cfg(feature = "render")]
fn bounds_array_aspect(ni: u32, nj: u32, window: LonLatBox, own: LonLatBox) -> Option<f64> {
    let wanted = degree_aspect(window)?;
    let scaled = degree_aspect(own)
        .filter(|_| ni > 0 && nj > 0)
        .map(|own| wanted * (f64::from(ni) / f64::from(nj)) / own);
    Some(scaled.unwrap_or(wanted))
}

/// The grid columns `window` covers, of the `ni` across the grid's own
/// window `own`: `ni` times the share of `own`'s longitude span that
/// `window` spans, at least one and at most `ni` (#2664).
///
/// So a Bounds box over the grid's own window covers all `ni`, and the
/// panel's zoom keeps drawing the copy it started from. A narrower box
/// covers fewer, and a wider one, zoomed out past the grid, still draws `ni`
/// at most, as before. Against an `own` with no longitude span, a single
/// column, the share is infinite or NaN and the window covers `ni`: `min`
/// takes the number over a NaN.
///
/// For a grid drawn at [`reshaped_columns`] on Equirectangular, `ni` is those
/// columns rather than the grid's own (#2683). They are evenly spaced in
/// longitude over `own` whatever the grid's meridians do, so the share is
/// the raster's pixel density in degrees, kept as the window changes.
#[cfg(feature = "render")]
fn covered_columns(ni: u32, window: LonLatBox, own: LonLatBox) -> f64 {
    let share = (window.lon_max - window.lon_min) / (own.lon_max - own.lon_min);
    let ni = f64::from(ni);
    (ni * share).min(ni).max(1.0)
}

/// The columns an array grid whose `ni × nj` is not its shape in degrees
/// ([`array_is_its_degree_shape`]) is drawn at on Equirectangular over its own
/// window `own` (#2683): the pixel count its `ni × nj` copy was drawn at, in
/// `own`'s shape in degrees ([`list_raster_dims`]).
///
/// That count is the copy's after the display floor ([`raise_to_min_raster`]),
/// so the raster costs what it did and only its shape changes. Past the floor
/// it is about one pixel a cell. Under it the copy was raised to a 720 long
/// edge, and a budget of one pixel a cell would draw a grid in a band of about
/// 225,000 to 518,000 cells with fewer pixels than master did, and no floor
/// left to raise it: NAM 218's 614 × 428 would be 744 × 353 and show 70% of
/// its cells, where its 720 × 502 copy showed 91% and this, 873 × 414, shows
/// 87%. Its columns follow the window, not the grid's `i` axis, which on a
/// rotated or projected grid need not run east. Kept at `ni`, HRRR's
/// 1799 × 1059 over its 2.32:1 window was 1799 × 774, 27% fewer pixels, and
/// showed 55% of its cells to the 72% this does (and the 75% its stretched
/// copy did).
///
/// With [`DisplayFloor::Off`], as for `Session::warp`'s default, nothing
/// raises the copy, so the count is the grid's `ni × nj` (#2688).
#[cfg(feature = "render")]
fn reshaped_columns(ni: u32, nj: u32, own: LonLatBox, floor: DisplayFloor) -> u32 {
    let (w, h) = floor.raise((ni, nj));
    list_raster_dims(u64::from(w) * u64::from(h), degree_aspect(own)).0
}

/// Whether a raster derived from the source grid is raised to
/// [`MIN_REPROJECTED_LONG_EDGE`] (#514): on for the map targets of
/// [`project`], off for `Session::warp`'s default (#2688).
///
/// The floor is a display density. A warp returns values for a host to draw
/// itself, and values sampled finer than the grid add nothing its own
/// texture filtering cannot, at a cost in memory the browser host never gets
/// back.
#[cfg(feature = "render")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisplayFloor {
    /// Raise a short raster's long edge to the floor.
    On,
    /// Keep the raster at the size the grid and the window give it.
    Off,
}

#[cfg(feature = "render")]
impl DisplayFloor {
    /// `dims` raised by [`raise_to_min_raster`] when the floor is on, and as
    /// they are when it is off.
    fn raise(self, dims: (u32, u32)) -> (u32, u32) {
        match self {
            Self::On => raise_to_min_raster(dims),
            Self::Off => dims,
        }
    }
}

/// The raster an array grid, any but a lookup grid, is drawn at on
/// Equirectangular over `window` when no size is named, before the pixel
/// budget: [`project`]'s rule with `floor` on, and `Session::warp`'s default
/// with it off (#2688). `bounded` says whether `window` is a caller's Bounds
/// rather than the grid's own window ([`geometry_render_window`]).
///
/// A lat/lon or Gaussian grid whose cells are square
/// ([`array_is_its_degree_shape`]) is a 1:1 copy at `ni × nj` over its own
/// extent (#515). Over a Bounds window of another shape that copy is
/// stretched: a global 1440 × 721 grid over 0 to 60°N by 0 to 10°E was drawn
/// 2:1, so it takes the window's shape instead, at the columns the window
/// covers ([`covered_columns`], [`bounds_array_aspect`], #2664).
///
/// Any other array grid's `ni × nj` is not its shape in degrees even over
/// its own extent: HRRR's 1799 × 1059 is 1.70:1, its window 2.32:1, and
/// MERRA-2's 576 × 361 cells of 0.625° × 0.5° are 1.60:1 over 2:1 (#2706). So it
/// takes the window's shape with or without Bounds, at the columns its own
/// window is drawn at ([`reshaped_columns`]) and the share of them the
/// window covers, so a Bounds box over its own window draws the raster it
/// has without one (#2683).
#[cfg(feature = "render")]
pub(crate) fn equirect_array_dims(
    geometry: &GridGeometry,
    ni: u32,
    nj: u32,
    window: LonLatBox,
    bounded: bool,
    floor: DisplayFloor,
    reduced: bool,
) -> (u32, u32) {
    let lon_periodic = geometry.is_periodic_x();
    // Where the map puts the pixels of a raster `w × h`, for telling which
    // of the grid's rows they land on (#2792). Not asked of a reduced grid,
    // whose nearest sample is not the row under the pixel.
    let pixels = |w: u32, h: u32| {
        let map = TargetRaster {
            width: w,
            height: h,
            lat_max: window.lat_max,
            lat_min: window.lat_min,
            lon_min: window.lon_min,
            lon_max: window.lon_max,
            lon_periodic,
        }
        .prepare();
        pixel_axes(&map, w, h)
    };
    let pixels: Option<&PixelAxes<'_>> = (!reduced).then_some(&pixels);
    let own = if bounded {
        geometry_render_window(geometry)
    } else {
        window
    };
    // The height is held to the rows the grid's own density gives the
    // window (#2703): its `nj` rows over its own span of latitude for a
    // lat/lon or Gaussian grid of square cells, and for any other the rows of its raster
    // over its own window, no more than the pixels its copy had after the
    // floor, as [`list_raster_dims`] holds each edge of that raster. Held
    // to the cells alone, a grid under the floor drawn taller than 720 in
    // its window's shape would lose rows: GOES-16's CMI went from 687 × 754
    // to 656 × 720.
    let down = window.lat_max - window.lat_min;
    let own_down = own.lat_max - own.lat_min;
    if array_is_its_degree_shape(geometry, own) {
        if !bounded {
            return (ni, nj);
        }
        let columns = covered_columns(ni, window, own);
        let aspect = bounds_array_aspect(ni, nj, window, own);
        let dims = array_raster_dims(
            ni,
            nj,
            columns,
            aspect,
            rows_over(f64::from(nj), own_down, down, ni, nj),
            floor,
        );
        return match floor {
            DisplayFloor::On => keep_grid_lines(
                dims,
                aspect,
                strip_rows(geometry, nj, own, window, &|a, b| b - a, pixels),
                lines_over(
                    ni,
                    own.lon_max - own.lon_min,
                    window.lon_max - window.lon_min,
                ),
                strip_columns(geometry, (ni, nj), own, window, pixels),
            ),
            DisplayFloor::Off => dims,
        };
    }
    let own_columns = reshaped_columns(ni, nj, own, floor);
    let (w, h) = floor.raise((ni, nj));
    let own_cells = f64::from(w) * f64::from(h);
    let own_rows = degree_aspect(own).map_or(f64::from(nj), |aspect| {
        (f64::from(own_columns) / aspect).min(own_cells)
    });
    let columns = covered_columns(own_columns, window, own);
    let dims = array_raster_dims(
        ni,
        nj,
        columns,
        degree_aspect(window),
        rows_over(own_rows, own_down, down, ni, nj),
        floor,
    );
    match floor {
        DisplayFloor::On => keep_grid_lines(
            dims,
            degree_aspect(window),
            strip_rows(geometry, nj, own, window, &|a, b| b - a, pixels),
            lines_over(
                ni,
                own.lon_max - own.lon_min,
                window.lon_max - window.lon_min,
            ),
            strip_columns(geometry, (ni, nj), own, window, pixels),
        ),
        DisplayFloor::Off => dims,
    }
}

/// The lines a grid has at its own density, `n` over its own span
/// `own_span`, across a window `span` wide in the same units: its rows or
/// columns in view, and over a window wider than the grid the lines that
/// density gives the whole window, so each of the grid's own keeps a pixel
/// where the grid takes part of the raster (#2706). A grid with no span has
/// no density, and is taken at its `n`.
#[cfg(feature = "render")]
fn lines_over(n: u32, own_span: f64, span: f64) -> f64 {
    Some(f64::from(n) * span / own_span)
        .filter(|l| own_span > 0.0 && l.is_finite())
        .unwrap_or(f64::from(n))
}

/// [`row_lines`] for a grid on `geometry`, where its rows are rows of the
/// map: `None`, no rows to keep, unless its rows are circles of latitude
/// and `window` meets the grid's own window `own` in longitude as well as
/// latitude (#2706).
///
/// That is a lat/lon, Gaussian or Mercator grid
/// ([`rows_are_latitude_circles`]), each read at its own row latitudes, so a
/// Mercator grid's rows, even in Mercator `y`, and a Gaussian grid's, which
/// are not quite even, keep their pixels as a lat/lon grid's do (#2778). A
/// rotated or projected grid's rows cross latitudes, so its `nj` against the
/// window's latitude counts nothing the map draws: under a world window it
/// raised the raster of UKV, a Lambert grid and WRF's Lambert domain, and
/// showed no more of their rows. They keep the raster they had. A box over
/// the grid's latitudes but beside it in longitude holds none of its rows
/// either.
///
/// `pixels` is where the target puts a raster's pixels ([`PixelAxes`]), from
/// which the answer tells which of the grid's rows a raster puts on pixels
/// (#2792), read through the grid's own inverse along its first column, as
/// the nearest warp reads a regular grid. `None`, for a reduced grid, leaves
/// that unread: the warp samples one through its reduced inverse at the
/// point nearest each pixel, which can be in the next row, so the grid's
/// rows do not say which cells land (an octahedral O32 under a thin box put
/// 172 cells on pixels, and read by its rows, 144).
#[cfg(feature = "render")]
fn strip_rows<'a>(
    geometry: &'a GridGeometry,
    nj: u32,
    own: LonLatBox,
    window: LonLatBox,
    span: &dyn Fn(f64, f64) -> f64,
    pixels: Option<&'a PixelAxes<'a>>,
) -> Option<LineWish<'a>> {
    if !rows_are_latitude_circles(geometry) || !lon_ranges_meet(window, own) {
        return None;
    }
    let lines = row_lines(geometry, nj, own, window, span)?;
    let place = geometry.forward_at();
    // A row's place along it and a column's down it: every point of a row
    // shares its latitude, and every row here its longitudes.
    let (lat, lon) = place(0, nj / 2)?;
    let shown = pixels.map(|pixels| -> Box<LinesShown<'a>> {
        let inverse = geometry.inverse_at();
        Box::new(move |w, h| {
            let (lats, lons) = pixels(w, h);
            // No pixel column on the grid, no row shown.
            if !lons.iter().any(|&l| inverse(lat, l).is_some()) {
                return Vec::new();
            }
            let mut rows: Vec<i64> = lats
                .into_iter()
                .filter_map(|l| inverse(l, lon))
                .map(|g| g.j.round() as i64)
                .collect();
            rows.sort_unstable();
            rows.dedup();
            rows
        })
    });
    Some(LineWish { lines, shown })
}

/// [`column_lines`] for a grid on `geometry`, where its columns are columns
/// of the map: `None` unless its rows are circles of latitude, so its
/// columns are meridians evenly spaced in longitude, `window` meets the
/// grid's own window `own` in longitude, and `pixels` says where the target
/// puts a raster's pixels (#2814).
///
/// So a lat/lon, Gaussian or Mercator grid. A rotated or projected grid's
/// columns cross meridians, and keep the count [`lines_over`] gives them. A
/// reduced grid, for which `pixels` is `None`, does too: each of its rows
/// has its own columns, so a box edge on one row's column is between
/// another's.
///
/// `shown` lists the grid columns in view, their centers in the window, that
/// a raster puts on pixels, read through the grid's own inverse along its
/// middle row, as [`strip_rows`] reads rows down its first column.
#[cfg(feature = "render")]
fn strip_columns<'a>(
    geometry: &'a GridGeometry,
    (ni, nj): (u32, u32),
    own: LonLatBox,
    window: LonLatBox,
    pixels: Option<&'a PixelAxes<'a>>,
) -> Option<LineWish<'a>> {
    let pixels = pixels?;
    if !rows_are_latitude_circles(geometry) || !lon_ranges_meet(window, own) {
        return None;
    }
    let lines = column_lines(ni, own, window, geometry.is_periodic_x())?;
    let place = geometry.forward_at();
    let (lat, lon) = place(0, nj / 2)?;
    let inverse = geometry.inverse_at();
    let across = i64::from(ni);
    // Whether column `i`'s center is in the window, on its edges included,
    // a turn apart or not. A column only partly in it, its center outside,
    // is not one the window holds: counted, a window narrower than a column
    // would be raised to the height its shape gives two (#2703).
    let span = window.lon_max - window.lon_min;
    let in_view = move |i: i64| {
        let Some((_, center)) = u32::try_from(i).ok().and_then(|i| place(i, nj / 2)) else {
            return false;
        };
        let east_of_west = (center - window.lon_min).rem_euclid(360.0);
        span >= 360.0 || east_of_west <= span + 1e-9 || east_of_west >= 360.0 - 1e-9
    };
    let shown: Box<LinesShown<'a>> = Box::new(move |w, h| {
        let (lats, lons) = pixels(w, h);
        // No pixel row on the grid, no column shown.
        if !lats.iter().any(|&l| inverse(l, lon).is_some()) {
            return Vec::new();
        }
        // A column past the last of a grid that closes on itself is its
        // first again.
        let mut columns: Vec<i64> = lons
            .into_iter()
            .filter_map(|l| inverse(lat, l))
            .map(|g| (g.i.round() as i64).rem_euclid(across))
            .filter(|&i| in_view(i))
            .collect();
        columns.sort_unstable();
        columns.dedup();
        columns
    });
    Some(LineWish {
        lines,
        shown: Some(shown),
    })
}

/// The pixel columns a grid of `ni` columns evenly spaced in longitude over
/// its own window `own` needs over a `window` for each of its columns in the
/// window to land on one (#2814): `row_lines`' rule, read across.
///
/// A window short of a full turn has its first and last pixel columns on
/// its two edges, `span / (w - 1)` apart, so `w` is the span over the
/// smallest extent a column in view is drawn over, rounded up, plus one. A
/// window whose edges are on two columns `k` steps apart is then `k + 1`,
/// the columns it holds, edges included, where the grid's density over it,
/// [`lines_over`], is about `k` and left one of them on no pixel.
///
/// - A column is drawn over the step to each neighbor, `own`'s span over
///   the `ni` steps round the circle of a grid that closes on itself, or
///   the `ni - 1` between the edge columns of any other.
/// - An edge column of a grid that does not close on itself is drawn over
///   only the half of its cell inside the grid. Where that edge is inside
///   the window, even by an ulp, the half step is the smallest extent to
///   cover, as a row's half cell is in [`row_lines`].
///
/// A window of a full turn over a grid that closes on itself steps its
/// pixel columns `span / w`, so it asks one column more than it needs;
/// [`keep_grid_lines`] makes no raise that shows no column more, so the
/// `ni` columns it already has stay.
///
/// A count for the worst phase of the columns against the window: where
/// the edges are off the columns, fewer can do, and [`keep_grid_lines`]
/// takes the narrowest raster that shows every column this count does.
///
/// `None` for a grid of one column or of no span, and for a grid that does
/// not close on itself where the window does not meet it in longitude.
#[cfg(feature = "render")]
fn column_lines(ni: u32, own: LonLatBox, window: LonLatBox, periodic: bool) -> Option<f64> {
    if ni < 2 {
        return None;
    }
    let own_span = own.lon_max - own.lon_min;
    let steps = if periodic { ni } else { ni - 1 };
    let step = own_span / f64::from(steps);
    if !(step > 0.0 && step.is_finite()) {
        return None;
    }
    let mut smallest = step;
    if !periodic {
        let turns = 360.0 * grid_turns_to(window, own)?;
        if own.lon_min + turns > window.lon_min || own.lon_max + turns < window.lon_max {
            smallest = step / 2.0;
        }
    }
    let span = window.lon_max - window.lon_min;
    Some((span / smallest - 1e-9).ceil().max(0.0) + 1.0).filter(|l| l.is_finite())
}

/// The whole turns that move the grid's own window `own` to where it meets
/// `window`: the first copy whose west edge is at or east of `window`'s and
/// inside it, or the one before, where that one reaches into the window from
/// the west. `None` where neither meets it.
///
/// A count rather than the moved edges, so a caller adds the turns to
/// `own`'s edges themselves, and a window in the grid's own turn gets them
/// exactly: `own.lon_min + (own.lon_max - own.lon_min)` need not be
/// `own.lon_max`.
#[cfg(feature = "render")]
fn grid_turns_to(window: LonLatBox, own: LonLatBox) -> Option<f64> {
    let turns = ((window.lon_min - own.lon_min) / 360.0).ceil();
    if own.lon_min + 360.0 * turns <= window.lon_max {
        Some(turns)
    } else if own.lon_max + 360.0 * (turns - 1.0) >= window.lon_min {
        Some(turns - 1.0)
    } else {
        None
    }
}

/// Whether the longitudes of `a` and `b` meet, a turn apart or not: a box
/// that crosses the antimeridian is carried as one running past ±180°
/// (#2695), so `170..190` meets a grid over `-180..-170`. A span of a full
/// turn meets every other.
#[cfg(feature = "render")]
fn lon_ranges_meet(a: LonLatBox, b: LonLatBox) -> bool {
    let (a_span, b_span) = (a.lon_max - a.lon_min, b.lon_max - b.lon_min);
    if a_span >= 360.0 || b_span >= 360.0 {
        return true;
    }
    // `b` moved by whole turns to start within the turn east of `a`'s start.
    let b_start = a.lon_min + (b.lon_min - a.lon_min).rem_euclid(360.0);
    b_start <= a.lon_max || b_start + b_span >= a.lon_min + 360.0
}

/// The pixel rows a grid of `nj` rows on `geometry`, each a circle of
/// latitude, over its own window `own`, needs over a `window` for each of
/// its rows wholly in the window to land on one (#2706, #2778). `span(a, b)`
/// is the extent on the map between latitudes `a < b`: the latitude itself
/// on Equirectangular, Mercator `y` on Web Mercator.
///
/// Both maps place their first and last pixel rows on the window's two
/// edges, `down / (h - 1)` apart (`span_step` in `fieldglass-core`'s
/// `warp`), so `h` rows sample the window at `h - 1` steps. A row is on a
/// pixel wherever those steps are no longer than the extent it is drawn
/// over, so `h` is the window's span over the smallest such extent in it,
/// rounded up, plus one. The rows are read at the latitudes the grid places
/// them at, so no spacing is assumed: a lat/lon grid's are even in latitude,
/// a Mercator grid's in Mercator `y`, and a Gaussian grid's nearly even.
///
/// - A row inside the grid is drawn over about the step to each neighbor.
///   The smallest is the least `span` between a pair of adjacent rows with
///   a row in view, or between them, the pair across the window's edge
///   counted too: on Web Mercator a lat/lon grid's rows are closest nearest
///   the equator, and on Equirectangular a Mercator grid's nearest the pole.
/// - A row on the grid's north or south edge is drawn over only the half of
///   its cell inside the grid, from its center to the latitude where the
///   grid's own inverse reaches half a row toward its neighbor. On a
///   Mercator grid that is half a step of `y`, not of latitude. Where that
///   edge is inside the window, even by an ulp, the half cell is the
///   smallest extent to cover: the window's edge pixel row is then off the
///   grid. Where the window's edge is on or inside the grid's, its edge
///   pixel row is on the grid, in the edge row's cell or past it.
///
/// The work is a search for the rows in view and a pass over them, so a
/// small window on a tall grid reads only its own rows.
///
/// Over the grid's own window that is `nj` on Equirectangular for a lat/lon
/// grid, and on Web Mercator for a strip, more for a grid whose rows spread
/// in `y` toward the pole. A grid of one row, or of no span, is taken at
/// its `nj`.
///
/// A box thinner than a row asks for two pixel rows, which over a full turn
/// is a raster tens of thousands of pixels wide; [`keep_grid_lines`] makes
/// it only where it lands a row that is on no pixel now (#2792).
///
/// `None` where the window holds none of the grid's rows, where the
/// geometry places no latitude for its end rows, or
/// where the window has no finite span on the map. A grid of any size asks: a
/// large one is held to the bound in [`keep_grid_lines`] with the rest, so a
/// grid with more rows never shows fewer of them, where a rule for strips
/// alone dropped from 206 rows shown to 77 at 720 rows in view.
/// [`strip_rows`] asks it only of a grid whose rows are circles of latitude.
///
/// Columns take [`lines_over`] for whether they are kept at all, and
/// [`column_lines`], this rule read across, for how many pixels keep every
/// one in view (#2814). A window carried a full turn spaces its pixel
/// columns `span / w` apart, one a column, and a narrower one is held to the
/// rows it has in view by [`rows_over`] (#2703), so [`keep_grid_lines`]
/// raises to [`column_lines`] only where that puts a column in view on a
/// pixel.
#[cfg(feature = "render")]
fn row_lines(
    geometry: &GridGeometry,
    nj: u32,
    own: LonLatBox,
    window: LonLatBox,
    span: &dyn Fn(f64, f64) -> f64,
) -> Option<f64> {
    let own_down = own.lat_max - own.lat_min;
    let (lo, hi) = (
        own.lat_min.max(window.lat_min),
        own.lat_max.min(window.lat_max),
    );
    // False for a NaN as well as for no span.
    let has_span = own_down > 0.0;
    if nj < 2 || !has_span {
        return Some(f64::from(nj));
    }
    let rows_in_view = hi >= lo;
    if !rows_in_view {
        return None;
    }
    let place = geometry.forward_at();
    let (first, last) = (place(0, 0)?.0, place(0, nj - 1)?.0);
    // Row `k` counted from the south, whichever way the grid is stored.
    let row = |k: u32| if first > last { nj - 1 - k } else { k };
    let lat = |k: u32| place(0, row(k)).map(|(lat, _)| lat);
    // The first `k` in `0..n` for which `below(k)` is false, `below` being
    // true up to some `k` and false after it, as the latitudes rise with it.
    let search = |n: u32, below: &dyn Fn(u32) -> bool| {
        let (mut a, mut b) = (0, n);
        while a < b {
            let mid = a + (b - a) / 2;
            if below(mid) {
                a = mid + 1;
            } else {
                b = mid;
            }
        }
        a
    };
    // The pairs `(k, k + 1)` with a row in view or the window between them:
    // the north one past `lo`, the south one short of `hi`.
    let pairs = search(nj - 1, &|k| lat(k + 1).is_none_or(|l| l <= lo))..search(nj - 1, &|k| {
        lat(k).is_some_and(|l| l < hi)
    });
    let on_map = |a: f64, b: f64| Some(span(a, b)).filter(|s| *s > 0.0 && s.is_finite());
    let mut smallest = f64::INFINITY;
    for k in pairs {
        if let (Some(a), Some(b)) = (lat(k), lat(k + 1)) {
            smallest = on_map(a, b).map_or(smallest, |s| smallest.min(s));
        }
    }
    // An edge row's half cell, where the grid's edge is inside the window,
    // even by an ulp: past it the window's edge pixel is off the grid.
    if own.lat_min > window.lat_min
        && let Some((edge, toward)) = half_row(geometry, &place, row(0), row(1))
    {
        smallest = on_map(edge, toward).map_or(smallest, |s| smallest.min(s));
    }
    if own.lat_max < window.lat_max
        && let Some((edge, toward)) = half_row(geometry, &place, row(nj - 1), row(nj - 2))
    {
        smallest = on_map(toward, edge).map_or(smallest, |s| smallest.min(s));
    }
    let down = span(window.lat_min, window.lat_max);
    Some((down / smallest - 1e-9).ceil().max(0.0) + 1.0).filter(|l| l.is_finite())
}

/// The pixel rows [`strip_rows`] asks of a raster, or the pixel columns
/// [`strip_columns`] does, and which of the grid's rows or columns a raster
/// of a given size shows, from which [`keep_grid_lines`] tells whether a
/// raise shows any more of them (#2792, #2814).
#[cfg(feature = "render")]
struct LineWish<'a> {
    /// Pixel rows (or columns) that put each of the grid's rows (or columns)
    /// in view on one ([`row_lines`], [`column_lines`]).
    lines: f64,
    /// The distinct grid rows (or columns) a raster `w × h` puts on pixels,
    /// in order, read through the grid's own inverse, as the warp reads
    /// them, at the places the target puts its pixel rows (or columns), and
    /// none where no pixel column (or row) lands on the grid. `None` where
    /// that is not the row the sampler takes: a reduced grid, which the
    /// nearest warp samples at the point nearest each pixel, in a row that
    /// can change along it.
    shown: Option<Box<LinesShown<'a>>>,
}

/// The distinct grid rows or columns, in order, a raster `w × h` puts on
/// pixels ([`LineWish`]'s `shown`).
#[cfg(feature = "render")]
type LinesShown<'a> = dyn Fn(u32, u32) -> Vec<i64> + 'a;

/// Where a box target puts the pixels of a raster `w × h`: the latitudes of
/// its pixel rows and the longitudes of its pixel columns ([`pixel_axes`]).
#[cfg(feature = "render")]
type PixelAxes<'a> = dyn Fn(u32, u32) -> (Vec<f64>, Vec<f64>) + 'a;

/// The latitude of each of a box target's `h` pixel rows and the longitude
/// of each of its `w` columns, as `map` places them: a box target's rows
/// keep one latitude across, and its columns one longitude down.
#[cfg(feature = "render")]
fn pixel_axes(map: &impl PreparedTarget, w: u32, h: u32) -> (Vec<f64>, Vec<f64>) {
    let lats = (0..h)
        .filter_map(|k| map.pixel_to_lonlat(0, k).map(|(lat, _)| lat))
        .collect();
    let lons = (0..w)
        .filter_map(|k| map.pixel_to_lonlat(k, 0).map(|(_, lon)| lon))
        .collect();
    (lats, lons)
}

/// The latitude of edge row `j` of a grid whose rows are circles of
/// latitude, and the latitude toward its neighbor row `next` where the
/// grid's own inverse reaches half a row from it: where the nearest sampler
/// turns from one row to the other, so the edge row is drawn between the
/// two (#2778). Halfway in latitude on a lat/lon grid, and halfway in
/// Mercator `y` on a Mercator grid, which lies poleward of it. Found by
/// halving the interval, so it holds for any spacing the inverse reads.
/// `None` where either row has no place or the inverse does not answer
/// between them.
#[cfg(feature = "render")]
fn half_row(
    geometry: &GridGeometry,
    place: &ForwardAt<'_>,
    j: u32,
    next: u32,
) -> Option<(f64, f64)> {
    let (edge, lon) = place(0, j)?;
    let (toward, _) = place(0, next)?;
    let inverse = geometry.inverse_at();
    let (mut within, mut past) = (edge, toward);
    // 64 halvings take the interval to the last bit of an f64.
    for _ in 0..64 {
        let mid = within + (past - within) / 2.0;
        if (inverse(mid, lon)?.j - f64::from(j)).abs() < 0.5 {
            within = mid;
        } else {
            past = mid;
        }
    }
    Some((edge, within + (past - within) / 2.0))
}

/// The longest edge of a raster [`project`] derives for a map target, in
/// pixels: the 32,767 a Chromium canvas takes on a side, where the panel
/// draws it (#2792). [`keep_grid_lines`] raises no edge past it, and every
/// derived raster is then scaled into it ([`hold_to_edge_limit`]).
#[cfg(feature = "render")]
const MAX_DERIVED_RASTER_EDGE: u32 = 32_767;

/// `dims` scaled down, keeping its aspect, until neither edge is longer than
/// [`MAX_DERIVED_RASTER_EDGE`]; a raster already inside is returned as is
/// (#2792). Each edge keeps at least one pixel. A list of cells under a box
/// a ten-thousandth of a degree tall round the world was 283,876 × 1, and a
/// grid under a box 0.001° wide was drawn one pixel wide and up to 120,000
/// tall (#2703's height cap counts rows the grid has in view, not pixels a
/// canvas takes).
#[cfg(feature = "render")]
fn hold_to_edge_limit(dims: (u32, u32)) -> (u32, u32) {
    let (width, height) = dims;
    let long_edge = width.max(height);
    if long_edge <= MAX_DERIVED_RASTER_EDGE {
        return dims;
    }
    let scale = f64::from(MAX_DERIVED_RASTER_EDGE) / f64::from(long_edge);
    let fit =
        |edge: u32| ((f64::from(edge) * scale).floor() as u32).clamp(1, MAX_DERIVED_RASTER_EDGE);
    (fit(width), fit(height))
}

/// `dims`, a raster drawn in its window's shape `aspect` on Equirectangular
/// or Web Mercator, raised so a grid whose rows are rows of the map keeps a
/// pixel row for each of its rows in the window, and one with fewer than
/// [`MIN_REPROJECTED_LONG_EDGE`] columns to draw a raster column for each
/// (#2706), as far as the bounds below allow. `rows` are the pixel rows
/// that put each of the grid's rows in the window on one, `None` for a grid
/// whose rows are not or where no rows need keeping ([`strip_rows`]), and
/// `columns` the grid's columns at
/// its own density over the window ([`lines_over`]). `every_column` are the
/// pixel columns that put each of the grid's columns in the window on one,
/// for a grid whose columns are meridians ([`strip_columns`], #2814): the
/// density is a column short of those a window with its edges on two
/// columns holds. The other edge follows from `aspect`.
///
/// One pixel a cell in the window's shape drops rows where cells are wider
/// than tall, and columns where they are taller than wide. On a large grid
/// that is a share of them, and the raster still shows the field. On a strip
/// it is a whole line of the data: a global 720 × 2 grid of 0.5° by 0.25°
/// cells is 1440 pixels over a 1440:1 window, 1440 × 1 on Equirectangular,
/// and one of its two rows is on no pixel, so it can be neither seen nor
/// probed. It is now 2880 × 2. Web Mercator dropped a row of such a strip
/// even where its cells are square, at the columns the window covers: a
/// 1440 × 2 strip of 0.25° cells was 1440 × 1. A grid with at least 720
/// columns to draw, whose rows are not rows of the map (`rows` is `None`,
/// [`strip_rows`]), is left as it was.
///
/// Only where the display floor applies, on [`project`]'s map. With it off,
/// as for `Session::warp`'s default, the raster stays at about one value a
/// cell (#2688), so a warp of that strip over a window is still 1440 × 1.
///
/// The raise is held to the floor's own bound, 720 × 720 pixels, or the
/// raster's own count where that is more. Where the lines wanted do not fit
/// it, the raster takes as many as fit, the tallest (or widest) raster of
/// the window's shape inside it, and never fewer than `dims` had, so a grid
/// of more rows never shows fewer of them. Cells crafted far wider than
/// tall, or a hairline grid's columns (`narrow_window_height.rs`), cannot
/// make a raster of their lines times the window's shape. A rotated or
/// projected grid's rows need not run east, so it keeps no rows here, only
/// columns, which are read against the window's longitude all the same.
/// Each edge of a raise is also held to [`MAX_DERIVED_RASTER_EDGE`], since a box
/// a fraction of a degree tall round the world is thousands of times wider
/// than tall, and 720 × 720 pixels of that shape are one row 700,000
/// across (#2792). A raise of the rows is made only where it puts a row of
/// the grid on a pixel that none is on at `dims` ([`LineWish`]'s `shown`):
/// a box thinner than a row, whose one row `dims` already shows, or a grid
/// finer than the pixels a raise can reach, keeps `dims`. A grid 0.001° tall
/// under a box 0.6° tall round the world was drawn 15,727 × 32 with no cell
/// on a pixel. A reduced grid, whose rows are not read, is raised as before.
/// The columns are raised to the density first, as before, where fewer
/// than the floor are in view. Then they are raised toward `every_column`
/// only where that puts a column in view on a pixel that none is on so far,
/// so a raster that already shows every column keeps its size, and only to
/// the narrowest width found by halving that shows every column the full
/// count does (#2814). Past the floor that is done only where every column
/// in view fits the budget.
/// `None` for `aspect` leaves `dims` alone.
#[cfg(feature = "render")]
fn keep_grid_lines(
    dims: (u32, u32),
    aspect: Option<f64>,
    rows: Option<LineWish<'_>>,
    columns: f64,
    every_column: Option<LineWish<'_>>,
) -> (u32, u32) {
    let Some(aspect) = aspect.filter(|a| a.is_finite() && *a > 0.0) else {
        return dims;
    };
    let (w, h) = (f64::from(dims.0), f64::from(dims.1));
    let floor = f64::from(MIN_REPROJECTED_LONG_EDGE);
    let budget = (w * h).max(floor * floor);
    // Lines to the nearest whole one: a window's share of a grid counts
    // the grid's span from its first center to its last, so a share of
    // 10.1 columns is the 10 the window holds, and a window narrower than
    // one column holds one.
    let lines = |n: f64| n.round().max(1.0);
    // The height each wish asks for, held to the tallest raster of this
    // shape inside the budget: `height² × aspect` pixels for the rows, and
    // for the columns the widest, `width² / aspect` pixels.
    // Each edge is held to `MAX_DERIVED_RASTER_EDGE` too, so a raster of a very
    // wide window is not made tens of thousands of pixels across (#2792).
    // The rows may take the pixel row that puts the width just past it, the
    // width then cut to it: a window 1.8 rows of the limit wide is drawn two
    // rows tall, a hair off its shape, not one, which can show no row.
    let limit = f64::from(MAX_DERIVED_RASTER_EDGE);
    let wide = |height: f64| (height * aspect).round().clamp(1.0, limit);
    let mut height = h;
    if let Some(LineWish { lines: rows, shown }) = rows {
        let fit = (budget / aspect)
            .sqrt()
            .min(limit)
            .floor()
            .min((limit / aspect).ceil());
        let raised = lines(rows).min(fit);
        // Only a raise that puts a row of the grid on a pixel that no pixel
        // is on now: a box thinner than a row, or a grid finer than the
        // pixels a raise can reach, is left as it was (#2792).
        let shows_more = raised > h
            && shown.as_ref().is_none_or(|shown| {
                let now = shown(dims.0, dims.1);
                shown(wide(raised) as u32, raised as u32)
                    .iter()
                    .any(|row| now.binary_search(row).is_err())
            });
        if shows_more {
            height = raised;
        }
    }
    let fit = (budget * aspect)
        .sqrt()
        .min(limit)
        .min(limit * aspect)
        .floor();
    if columns < floor {
        let want = lines(columns).min(fit);
        // Only a raise: a raster already that wide keeps its height, so a
        // window narrower than a column is not made as tall as its shape
        // gives one column (#2703).
        if want > w {
            height = height.max(want / aspect);
        }
    }
    // The grid's density over a window whose edges are on two columns is a
    // column short of the columns it holds (#2814), at any count of them.
    // Widened toward every column in view only where that puts a column on
    // a pixel that the raster so far leaves off, so a raster that already
    // shows every column is kept, and then only as wide as it takes.
    if let Some(LineWish {
        lines: every,
        shown,
    }) = every_column
    {
        let (so_far_w, so_far_h) = if height > h {
            (wide(height), height.round().max(1.0))
        } else {
            (w, h)
        };
        // The budget as the end of this function reads it.
        let holds_budget =
            |width: f64, height: f64| width * height <= budget * (1.0 + 1e-9) + width.max(height);
        // The height of a raster `width` across: the window's shape, never
        // less than so far, or a pixel row off that shape where only that
        // fits the budget (a global 0.25° grid's 1440 columns on Web
        // Mercator), as the rows may be.
        let tall = |width: f64| {
            let shaped = (width / aspect).round().max(so_far_h);
            if shaped <= limit && holds_budget(width, shaped) {
                Some(shaped)
            } else if shaped - so_far_h <= 1.0 && holds_budget(width, so_far_h) {
                Some(so_far_h)
            } else {
                None
            }
        };
        // Every column where that fits: held to `fit`, the widest raster of
        // the window's shape inside the budget, or past it by the pixel or
        // so the budget's own slack allows where that shows them all. Where
        // they do not all fit, a window of fewer columns than the floor is
        // raised to as many as fit, as the density raise is; one of more is
        // left as it is, since a raster of the floor's size already shows
        // a share of the grid, not each column of it.
        let most = every.floor().min(limit);
        let all_fit = most <= fit || (most <= fit + 8.0 && tall(most).is_some());
        let widest = if all_fit {
            most
        } else if columns < floor {
            fit
        } else {
            so_far_w
        }
        .max(so_far_w);
        let raise = if widest <= so_far_w {
            None
        } else if let Some(shown) = shown.as_ref() {
            let at = |width: f64| shown(width as u32, tall(width).unwrap_or(so_far_h) as u32);
            let all = at(widest);
            let holds = |got: &[i64]| all.iter().all(|c| got.binary_search(c).is_ok());
            if holds(&shown(so_far_w as u32, so_far_h as u32)) {
                None
            } else {
                // The narrowest width found by halving that shows every
                // column the widest does: a window whose edges are off the
                // columns needs fewer than the count, which assumes the
                // worst phase.
                let (mut narrow, mut wide_enough) = (so_far_w, widest);
                while wide_enough - narrow > 1.0 {
                    let mid = ((narrow + wide_enough) / 2.0).floor();
                    if holds(&at(mid)) {
                        wide_enough = mid;
                    } else {
                        narrow = mid;
                    }
                }
                Some(wide_enough)
            }
        } else {
            Some(widest)
        };
        if let Some((width, height)) = raise.and_then(|width| Some((width, tall(width)?))) {
            return (width as u32, height as u32);
        }
    }
    if height <= h {
        return dims;
    }
    let (width, height) = (wide(height), height.round().max(1.0));
    if width * height > budget * (1.0 + 1e-9) + width.max(height) || !width.is_finite() {
        return dims;
    }
    // In range: about the budget at most, which is at least 720 × 720.
    (width as u32, height as u32)
}

/// The rows a grid drawn `own_rows` tall over its own span `own_down` has
/// at that density over a window `down` tall, in the same units (#2703):
/// the most an array grid's raster is drawn tall in [`array_raster_dims`].
/// So a window narrower than one of its columns is drawn at the rows the
/// grid has in view, not at the height the window's shape gives that
/// column, while a window taller than the grid keeps every column it has
/// and spends pixels on the part the grid does not reach in proportion.
///
/// A grid with no span down, a single row, has no density to take, and is
/// held to its `max(ni, nj)` instead.
#[cfg(feature = "render")]
fn rows_over(own_rows: f64, own_down: f64, down: f64, ni: u32, nj: u32) -> f64 {
    Some(own_rows * down / own_down)
        .filter(|rows| own_down > 0.0 && rows.is_finite())
        .unwrap_or_else(|| f64::from(ni.max(nj)))
}

/// The raster `Session::warp` makes of a source grid `ni × nj` over
/// `window` when no size is named, `bounded` saying whether `window` is the
/// caller's rather than the grid's own.
///
/// With no window named, every grid but a list of cells keeps its own
/// `ni × nj`. Under a window an array grid takes [`equirect_array_dims`]
/// with the display floor off (#2688), held to [`MAX_DERIVED_RASTER_PIXELS`]
/// unless it is the grid's own `ni × nj`, the raster the field already holds
/// a value for each cell of. So a rotated or projected grid's own window
/// named as a window, or a lat/lon or Gaussian grid's whose cells are not
/// square (#2706), is drawn in that window's shape, as render draws it,
/// and not at the `ni × nj` it has with no window. A list of cells
/// ([`lists_cells`]) takes [`list_raster_dims`] over the window, held to the
/// same budget (#2083), and any other lookup grid its `ni × nj`.
#[cfg(feature = "render")]
pub(crate) fn warp_default_dims(
    geometry: &GridGeometry,
    ni: u32,
    nj: u32,
    window: LonLatBox,
    bounded: bool,
) -> (u32, u32) {
    if lists_cells(geometry, ni, nj) {
        return fit_derived_raster(list_raster_dims(
            u64::from(ni) * u64::from(nj),
            degree_aspect(window),
        ));
    }
    // With no window every grid keeps its `ni × nj`, a rotated or projected
    // one included, where render reshapes it (#2683): the default changed
    // only under a window (#2688).
    if !bounded || matches!(geometry, GridGeometry::Lookup(_)) {
        return (ni, nj);
    }
    let dims = equirect_array_dims(geometry, ni, nj, window, true, DisplayFloor::Off, false);
    if dims == (ni, nj) {
        dims
    } else {
        fit_derived_raster(dims)
    }
}

/// Raster dims for an array grid drawn in a window's shape (#2664): on Web
/// Mercator always, and on Equirectangular for a lat/lon or Gaussian grid
/// of square cells over a Bounds window and for any other array grid with
/// or without one (#2683, #2706).
///
/// The width is `columns`, the grid columns the window covers
/// ([`covered_columns`]), so no column of longitude in view is dropped, short
/// of the height cap below, and none outside it is drawn: longitude is
/// linear across the raster on both targets. The height follows from `aspect`, the window's width : height as
/// the target draws it. Below [`MIN_REPROJECTED_LONG_EDGE`] both edges are
/// scaled up together before rounding, so the aspect is rounded at the size
/// the raster is drawn at, as [`box_raster_dims`] does. A 0.1° grid over 0 to
/// 85°N by 0 to 10°E keeps its 101 columns; at the longer edge, `max(ni, nj)`
/// on the height, it had 47. With the grid's whole `ni` as the width, a
/// global 0.25° grid over 0 to 50°N by 0 to 1°E was 1157 × 57966, 67 million
/// pixels; at the 4 columns it covers it is 14 × 720. The caller holds the
/// result to [`MAX_DERIVED_RASTER_PIXELS`].
///
/// The height is held to `max_height`, the rows the grid's own density
/// gives the window ([`rows_over`]), or to the floor if that is taller, with
/// both edges scaled down together so the aspect is kept (#2703). It binds
/// for a window narrower than one column, which covers one column all the
/// same, and otherwise only for a degenerate grid. On Web Mercator that is
/// one whose cells are more than twice as tall as wide, and one lying wholly
/// beyond ±85.0511°, which the map draws none of and which is held to its
/// `max(ni, nj)`. On Equirectangular it is a grid drawn in its window's
/// shape without Bounds, a rotated or projected one or one whose cells are
/// not square, whose raster over its own window is taller than the pixels
/// its floored copy had. A grid of a single row, with no span down to take a density from,
/// is held to its `max(ni, nj)` on either. For the narrow window, the height its shape gives that column grows without bound as
/// the window narrows, and on a global 0.25° grid 60° tall by 0.001° wide
/// was 1 × 60,083, and by 1e-7° the pixel budget, 1 × 67,108,864, about
/// 850 MB of buffers. It is now the 240 rows the grid has in those 60°,
/// raised to the floor: 1 × 720. Any other window's height is already the
/// rows the grid's density gives it, or fewer where the window is wider
/// than the grid.
///
/// With [`DisplayFloor::Off`], as for `Session::warp`'s default, nothing is
/// scaled up: that 0 to 50°N box is 4 × 200, the cells it covers (#2688),
/// and the 60° sliver is 1 × 240.
///
/// `None` (no proportions) or a grid with no columns keeps `ni × nj`.
#[cfg(feature = "render")]
fn array_raster_dims(
    ni: u32,
    nj: u32,
    columns: f64,
    aspect: Option<f64>,
    max_height: f64,
    floor: DisplayFloor,
) -> (u32, u32) {
    let Some(aspect) = aspect.filter(|_| ni > 0) else {
        return (ni, nj);
    };
    let (w, h) = (columns, columns / aspect);
    let (scale, max_height) = match floor {
        DisplayFloor::On => {
            let min = f64::from(MIN_REPROJECTED_LONG_EDGE);
            ((min / w.max(h)).max(1.0), max_height.max(min))
        }
        DisplayFloor::Off => (1.0, max_height),
    };
    // `as u32` saturates, and both edges keep at least one pixel.
    let edge = |e: f64| (e.round() as u32).max(1);
    // Past the cap by more than rounding, or infinite: a window so narrow
    // that `1 / aspect` overflows is infinitely tall here, and its width
    // `w × cap / ∞` is zero, kept at one pixel. A height equal to the cap,
    // as every window not narrower than a column has, is left as it was.
    if h * scale > max_height * (1.0 + 1e-9) {
        return (edge(w * max_height / h), edge(max_height));
    }
    (edge(w * scale), edge(h * scale))
}

/// Raster dims for a lat/lon-box target whose source array carries no
/// geographic shape (#515).
///
/// Every other family's array *is* its geography — a lat/lon or Gaussian grid
/// is rows of latitude by columns of longitude, so taking the raster straight
/// from `ni × nj` is not a fallback but the best answer available: the render
/// is a 1:1 copy of the field, at least until [`raise_to_min_raster`] floors a
/// coarse one. A curvilinear grid has no such correspondence.
/// A satellite swath is stored scan line by field of view, which says nothing
/// about where the pass went: a NOAA-21 half orbit is 96 × 768 for a window
/// spanning 355° of longitude by 117° of latitude, so drawing it at the array's
/// shape stretches it more than twentyfold.
///
/// So the shape comes from the window and the pixel budget from the source.
/// The longer output edge takes the source's longer edge — nothing is
/// downsampled short of the pixel budget the caller then applies, the same
/// rule [`world_raster_dims`] applies to the whole-world targets — and the
/// aspect of the resolved extent fixes the other.
///
/// A source whose longer edge is under [`MIN_REPROJECTED_LONG_EDGE`] takes
/// that floor as its longer edge here, so the aspect is rounded at the size
/// the raster is drawn at, which [`raise_to_min_raster`] then leaves alone.
/// Rounded at the source's own size, a 2 × 2 grid had two pixels to show
/// its window's shape with: a 1:1.5 window was drawn 360 × 720, not
/// 480 × 720, and a 1000:1 one 720 × 360 (#2650).
///
/// `aspect` is the window's width : height as the target draws it: in
/// degrees on Equirectangular ([`degree_aspect`]), on the map on Web Mercator
/// ([`WebMercator::aspect_ratio`], #2664). Either is finite and positive
/// when it is `Some`. A degenerate window, `None`, has no aspect to honor, so
/// the source shape stands.
#[cfg(feature = "render")]
fn box_raster_dims(ni: u32, nj: u32, aspect: Option<f64>) -> (u32, u32) {
    let Some(aspect) = aspect else {
        return (ni, nj);
    };
    let long_edge = f64::from(ni.max(nj).max(MIN_REPROJECTED_LONG_EDGE));
    let (w, h) = if aspect >= 1.0 {
        (long_edge, long_edge / aspect)
    } else {
        (long_edge * aspect, long_edge)
    };
    // `as u32` saturates, and both edges keep at least one pixel so a sliver
    // window cannot collapse the raster to nothing.
    ((w.round() as u32).max(1), (h.round() as u32).max(1))
}

/// Raster dims for a whole-world target of the given width : height ratio.
/// Height is the source's larger edge, so nothing is downsampled short of the
/// pixel budget, unless the floor below sets it, and width
/// follows from the projection's own aspect so the map body keeps its true
/// proportions — 2:1 for Mollweide, ≈1.97:1 for Robinson, ≈2.05:1 for Equal
/// Earth. These targets have no lat/lon-box extent to echo back to the UI.
///
/// The ratio is the whole of this function's job. A raster whose width falls
/// short of [`MIN_REPROJECTED_LONG_EDGE`] is given that floor as its width
/// here, so the ratio is rounded at the size the raster is drawn at. Rounded
/// at the source's own size, a source whose longer edge is 2 cells was 4 × 2
/// on Robinson and Equal Earth alike, and drawn 720 × 360, not 720 × 365 and
/// 720 × 350 (#2660). The caller floors anything this leaves under the floor
/// with [`raise_to_min_raster`], which leaves this result alone, and caps it
/// with [`fit_derived_raster`], which scales the two edges together and so
/// keeps the proportions chosen here.
#[cfg(feature = "render")]
fn world_raster_dims(ni: u32, nj: u32, aspect: f64) -> (u32, u32) {
    let height = ni.max(nj);
    // A saturating `as u32` cast: `aspect` is a positive constant just under 2,
    // so an enormous source clamps at `u32::MAX` rather than wrapping to a tiny
    // raster. A zero-size source stays zero-size, as it did before.
    let width = (height as f64 * aspect).round() as u32;
    if height == 0 || width >= MIN_REPROJECTED_LONG_EDGE {
        return (width, height);
    }
    let floor = MIN_REPROJECTED_LONG_EDGE;
    (floor, ((f64::from(floor) / aspect).round() as u32).max(1))
}

/// The shortest long edge a *reprojected* raster is drawn at (#514).
///
/// Every warp target sizes itself from the source grid, which is the right
/// instinct — nothing should be downsampled short of the pixel budget
/// ([`MAX_DERIVED_RASTER_PIXELS`]) — but it was a ceiling with no
/// floor under it. A HEALPix `Nside 4` field resamples to 26 × 14 at its own
/// pixel scale, so it reprojected to a 26 × 26 orthographic disc: the data's
/// edge is a staircase while the coastline overlay is a smooth curve on the
/// projection's true limb, which reads as missing data around the rim, and the
/// exported PNG is a postage stamp.
///
/// 720 is the same 0.5° the two synthesis paths already pin to
/// ([`fieldglass_core::global_grid::SYNTHESIS_NI`]), and the history is worth
/// restating here: the spectral render met this exact symptom first — "a
/// postage-stamp render whose PNG exported 382 pixels wide" — and settled on
/// 0.5°. The HEALPix render then borrowed that number as its *cap* without the
/// floor that motivated it. This is the floor, applied where every warped target
/// passes through rather than per grid family, so a coarse grid of any origin is
/// covered.
///
/// Written out rather than bound to that constant, because the two are free to
/// move apart: this is a display-density floor for *any* source grid, and that
/// one is the resolution a synthesized field is evaluated at. They coincide
/// today for the reason above, which is history, not a constraint.
///
/// Upsampling adds no information about the *field*. What it buys is that the
/// projection's own geometry — the limb, the seam, the map body outline — is
/// sampled at display scale instead of at the data's, so the overlays register
/// against it. The source projection is deliberately excluded: it never reaches
/// a warp target at all, and there blocky is the honest view of the
/// data.
///
/// Today's value, which a release may change.
#[cfg(feature = "render")]
pub const MIN_REPROJECTED_LONG_EDGE: u32 = 720;

/// The most pixels a warp raster derived from the source grid holds (#918):
/// the same bound as one decoded field, [`fieldglass_core::MAX_FIELD_POINTS`].
///
/// A raster *derived* from the grid is the engine's choice, not the caller's,
/// so the engine bounds it. The world and azimuthal targets size from
/// `max(ni, nj)` alone, and a valid 179-byte GRIB2 file stating a 100,000 × 2
/// grid asked Mollweide for 200,000 × 100,000 `f64`: 160 GB, an abort on a
/// 64-bit host where `isize::MAX` refuses nothing. At this budget the widest
/// buffer, the warp's `f64` values, is 512 MiB, which wasm32 can allocate too.
/// What it scales is set by the grid's longer edge, not its point count: a
/// world target past about 5,700 points along that edge (Equal Earth; 5,800
/// for Mollweide), a disc past 8,192. A 7,200 × 3,600 global grid, about as
/// large as real files get, loses about a fifth of each edge on Equal Earth; a
/// long, narrow grid of few points is scaled far harder, which is the case
/// this exists for.
///
/// A size the caller names is not held to it: that is the caller's budget,
/// checked only for being allocatable.
#[cfg(feature = "render")]
pub const MAX_DERIVED_RASTER_PIXELS: u64 = fieldglass_core::MAX_FIELD_POINTS as u64;

/// Scale `dims` down, keeping its aspect, until it holds no more than
/// [`MAX_DERIVED_RASTER_PIXELS`]; a raster already inside is returned as is.
///
/// Scaled rather than refused: the raster is a display of the field, and a
/// budget-sized one still holds more pixels than any screen shows, so a
/// refusal would only take the picture away. Each edge keeps at least one
/// pixel, and flooring keeps the product inside the budget.
#[cfg(feature = "render")]
pub(crate) fn fit_derived_raster(dims: (u32, u32)) -> (u32, u32) {
    let (width, height) = dims;
    let pixels = u64::from(width) * u64::from(height);
    if pixels <= MAX_DERIVED_RASTER_PIXELS {
        return dims;
    }
    let scale = (MAX_DERIVED_RASTER_PIXELS as f64 / pixels as f64).sqrt();
    let fit = |edge: u32| ((f64::from(edge) * scale).floor() as u32).max(1);
    let (mut w, mut h) = (fit(width), fit(height));
    // An edge floored up to one pixel can push the product back over; take
    // the excess off the other edge.
    if u64::from(w) * u64::from(h) > MAX_DERIVED_RASTER_PIXELS {
        if w == 1 {
            h = MAX_DERIVED_RASTER_PIXELS.min(u64::from(h)) as u32;
        } else {
            w = (MAX_DERIVED_RASTER_PIXELS / u64::from(h)).max(1) as u32;
        }
    }
    (w, h)
}

/// Raise `dims` until its long edge reaches [`MIN_REPROJECTED_LONG_EDGE`],
/// keeping the ratio the caller chose.
///
/// The scale is uniform because every arm of [`build_warp_target`] has already
/// decided the aspect it wants — the source's shape, the window's, the
/// projection's, or a square for the azimuthal discs — and the floor's business
/// is density, not shape. It only ever raises, so no real forecast grid moves:
/// GFS is 1440 wide, HRRR 1799.
///
/// The result is bounded. The long edge lands on exactly the floor and the
/// short edge cannot exceed it, so this can never ask for more than 720 × 720
/// pixels however extreme the aspect. A zero-size raster stays zero-size, as
/// [`world_raster_dims`] promises.
#[cfg(feature = "render")]
fn raise_to_min_raster(dims: (u32, u32)) -> (u32, u32) {
    let (width, height) = dims;
    let long_edge = width.max(height);
    if width == 0 || height == 0 || long_edge >= MIN_REPROJECTED_LONG_EDGE {
        return dims;
    }
    let scale = f64::from(MIN_REPROJECTED_LONG_EDGE) / f64::from(long_edge);
    // Both edges keep at least one pixel: the short edge of an extreme aspect
    // rounds to zero long before the long edge reaches the floor.
    (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

// ---------------------------------------------------------------------------
// The source geometry, as the warp reads it
// ---------------------------------------------------------------------------

/// The inverse map and the lazy render window a warp needs from a geometry, or
/// the reason this grid cannot be reprojected at all.
///
/// This is what the nine per-family `*_warp_setup` functions in the napi host
/// collapsed into (#572). Each of them read the host's DTO, rebuilt one
/// family's parameters and then built the same two things; `core` now models
/// the grid, so there is one dispatch and it is the enum's own.
///
/// The gate below is deliberately **`planar_grid_is_placeable`**, not the
/// weaker `is_well_defined` the warp setups asked. A §3.20 corner at the far
/// pole puts the plane origin at 1.9e23 m, where adding a 60 km step is a no-op
/// in `f64`: the constants are all well defined, and `inverse` then declines
/// every pixel of the grid. It is the same predicate
/// [`GridGeometry::forward`], [`GridGeometry::lonlat_bbox`] and
/// [`GridGeometry::reprojectable`] gate on, so a grid this accepts is one all
/// four answer for.
///
/// The radius floor is asked twice, here by `require_declared_radius` so the
/// refusal can name the number, and inside those four answers so a grid it
/// refuses is not placed either (#1002). Placement comes from
/// [`GridGeometry::lonlat_bbox`]; had it measured only the projector's own
/// plane, a polar stereographic grid on an Earth smaller than one cell but not
/// than `2·R·k₀` would be placed and then refused every point operation.
///
/// `points_per_row` is the reduced grid's list as the source carries it
/// ([`Source::points_per_row`]), which is what tells a reduced grid over part
/// of a circle from one whose numbers are bad (see `declined_detail`).
pub(crate) fn require_reprojectable(
    geometry: &GridGeometry,
    family: &str,
    points_per_row: Option<&[u32]>,
) -> Result<(), Error> {
    let placeable = |ok: bool, proj: &dyn PlanarGridProjector| {
        // Lazily: the refusal is a formatted string, and a grid that passes
        // (every warp, overlay and contour call on a planar grid, and every
        // `GridSupport::of`) has no use for it.
        planar_grid_is_placeable(ok, proj)
            .then_some(())
            .ok_or_else(|| {
                Error::unsupported(format!(
                    "grid type {:?} declares degenerate projection parameters, so its \
                     grid points have no geographic position",
                    geometry.kind()
                ))
            })
    };
    match geometry {
        GridGeometry::Lambert(p) => {
            require_declared_radius(geometry, p.earth_radius_m, p.dx_metres, p.dy_metres)?;
            let proj = LambertProjector::new(*p);
            placeable(proj.is_well_defined(), &proj)
        }
        GridGeometry::PolarStereo(p) => {
            require_declared_radius(geometry, p.earth_radius_m, p.dx_metres, p.dy_metres)?;
            let proj = PolarStereoProjector::new(*p);
            placeable(proj.is_well_defined(), &proj)
        }
        GridGeometry::TransverseMercator(p) => {
            require_declared_radius(geometry, p.semi_major_m, p.dx_metres, p.dy_metres)?;
            let proj = TransverseMercatorProjector::new(*p);
            placeable(proj.is_well_defined(), &proj)
        }
        GridGeometry::LambertAzimuthal(p) => {
            require_declared_radius(geometry, p.semi_major_m, p.dx_metres, p.dy_metres)?;
            let proj = LambertAzimuthalProjector::new(*p);
            placeable(proj.is_well_defined(), &proj)
        }
        // The space view's analog. Its grid is scan angles rather than metres,
        // so it needs no floor under the radius — the maths is all ratios and
        // shrinking the whole system changes nothing — but a shapeless
        // ellipsoid leaves it nothing to intersect. Say which numbers, rather
        // than letting the whole disc render transparent (#610).
        GridGeometry::Geostationary(p) => {
            if GeostationaryProjector::new(*p).is_well_defined() {
                Ok(())
            } else {
                Err(Error::unsupported(format!(
                    "the message declares an Earth of r_eq = {} m and r_pol = {} m viewed \
                         from {} m (geosREq / geosRPol / geosHeight), which describes no body \
                         for the satellite's line of sight to meet",
                    p.r_eq, p.r_pol, p.h_metres
                )))
            }
        }
        // Modeled, and placed by coordinates from another file once this
        // session has them; until then nothing places a point (ADR-0019 D9).
        GridGeometry::Unstructured(g) => Err(Error::unsupported(format!(
            "the unstructured grid (grid {}, reference {}) has its cell positions in a \
             separate grid file that this session does not have, so it cannot be reprojected",
            g.number_of_grid_used(),
            g.number_of_grid_in_reference()
        ))),
        GridGeometry::Unsupported { .. } => {
            Err(Error::unsupported(match geometry.declined_family() {
                Some(declined) => {
                    declined_detail(declined, points_per_row, "it cannot be reprojected")
                }
                None => format!("reprojection not yet supported for grid type {family:?}"),
            }))
        }
        _ => Ok(()),
    }
}

/// The refusal for a grid of a family this build supports whose own numbers
/// built no geometry, ending in what that costs the caller (#843).
///
/// Such a grid reaches the display as [`GridGeometry::Unsupported`] under its
/// family's name (a §3.90 whose camera sees no Earth, a §3.1 with a NaN
/// rotation), so the refusal for an unmodeled template would say a rotated
/// lat/lon grid is not supported, and the contour one would then list rotated
/// lat/lon among the families that are. One wording for every operation that
/// needs a position, so they cannot drift apart.
///
/// One decline is not about bad numbers. A reduced grid whose corners cover
/// only part of a circle of latitude is valid, and this build cannot place it
/// yet (#1773): both readers decline it, under its reduced family's name, for
/// that reason alone, and it still carries its usable `points_per_row`. A
/// reduced grid declined for an unusable list has none, so it keeps the
/// generic wording, and so does one whose rows are all empty, which has no
/// circle to cover part of. The refusal says which (#1967).
fn declined_detail(family: &str, points_per_row: Option<&[u32]>, consequence: &str) -> String {
    let part_circle = points_per_row
        .is_some_and(|pl| fieldglass_core::reduced_raster_width(pl) > 0)
        && matches!(family, "reduced_latlon" | "reduced_gaussian");
    if part_circle {
        format!(
            "the {family:?} grid covers only part of a circle of latitude, and this build \
             cannot yet place a reduced grid that does, so {consequence}"
        )
    } else {
        format!(
            "the {family:?} grid's geometry could not be built from the parameters its file \
             declares, so {consequence}"
        )
    }
}

/// Refuse a planar grid whose declared Earth radius (the sphere's radius, or a
/// spheroid's semi-major axis) is no sphere at all or is too small to hold one
/// cell of the grid, and say which radius (#610).
///
/// Both fail quietly otherwise: a zero radius keeps the projection constants
/// finite and inverts every point to the pole, and a 1e-6 m sphere puts every
/// point on Earth in one cell. The engine would refuse either as "degenerate
/// projection parameters", which does not tell the user which number is wrong;
/// the Geostationary arm names its axes for the same reason. The cell floor is
/// [`plane_spans_a_grid_cell`], which passes a grid with no spacing vacuously,
/// so a zero step still gets the generic refusal below.
fn require_declared_radius(
    geometry: &GridGeometry,
    radius_m: f64,
    dx_metres: f64,
    dy_metres: f64,
) -> Result<(), Error> {
    let detail = if !(radius_m.is_finite() && radius_m > 0.0) {
        format!(
            "grid type {:?} declares an Earth radius of {radius_m} m, which describes no \
             sphere to place its grid points on",
            geometry.kind()
        )
    } else if !plane_spans_a_grid_cell(radius_m, dx_metres, dy_metres) {
        format!(
            "grid type {:?} declares an Earth radius of {radius_m} m, smaller than one \
             {dx_metres} × {dy_metres} m cell of its own grid, so no grid point has a \
             distinguishable position",
            geometry.kind()
        )
    } else {
        return Ok(());
    };
    Err(Error::unsupported(detail))
}

/// The render window a warp target frames a grid with, from `core`.
///
/// [`GridGeometry::render_window`] is the whole rule: the grid's own extent,
/// carried a full turn east when the grid is periodic *and* its columns advance
/// eastward in geographic longitude, so the wrap column at the eastern edge is
/// painted too (the periodic sampler fills it). `lon_max` may therefore exceed
/// 360°, which the warp targets accept — query longitudes wrap to the nearest
/// 360° multiple. A lookup grid's window encloses an area even where its
/// cells do not (#2083, #2614), so the window a draw reports
/// ([`Projected::bounds`], [`Warped::bounds`](crate::Warped::bounds)) is the
/// one `render_window` gives a host that asks.
///
/// A grid with no extent falls back to the whole globe. Before #572 the four
/// planar families reached this through `PlanarGridProjector::lonlat_bbox`,
/// whose empty-box fallback is `(0, 0, 0, 0)` — a window on null island rather
/// than a refusal — while `core` went through `placed_bbox`, which declines a
/// grid whose perimeter projects nowhere. `core`'s route is the one that
/// survived: [`require_reprojectable`] has already refused the grid whose plane
/// has collapsed, so what is left here is the grid whose perimeter walk found
/// no point on Earth at all, and framing the globe for it is both harmless (its
/// pixels all invert to `None`) and more useful than framing a degenerate box
/// at 0°N 0°E. It is also what the lookup and geostationary setups already did.
#[cfg(feature = "render")]
fn geometry_render_window(geometry: &GridGeometry) -> LonLatBox {
    own_render_window(geometry).unwrap_or(LonLatBox::new(-90.0, 90.0, -180.0, 180.0))
}

/// [`GridGeometry::render_window`] with its latitudes held to -90 to 90: the
/// window a grid is framed in when the caller names none, in [`project`] and
/// in [`Session::warp`](crate::Session::warp).
///
/// A GRIB grid's corners are read as stated, so one whose first latitude is
/// coded a hair past a pole, such as `90.000001`, has a window that reaches
/// past it. Drawn, that window is echoed, and a host sending the echo back as
/// its Bounds box, as the docs say it may to reproduce the view, was refused,
/// since a box past a pole is (#2810). Held here, the echo always reads back.
/// A window already inside -90 to 90 is unchanged, and the grid's geometry is
/// left as stated.
#[cfg(feature = "render")]
pub(crate) fn own_render_window(geometry: &GridGeometry) -> Option<LonLatBox> {
    geometry.render_window().map(|w| {
        LonLatBox::new(
            w.lat_min.clamp(-90.0, 90.0),
            w.lat_max.clamp(-90.0, 90.0),
            w.lon_min,
            w.lon_max,
        )
    })
}

// ---------------------------------------------------------------------------
// Projection: the source paint and the warp
// ---------------------------------------------------------------------------

/// One projection stage's output: the resampled values, where they are, and
/// what the pipeline did to get them.
#[cfg(feature = "render")]
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Projected {
    /// Values in output-raster order, row-major from the top-left. A masked
    /// cell is `NaN` in the source view and unspecified elsewhere; read `mask`.
    pub values: Vec<f64>,
    /// One byte per output pixel: `1` present, `0` off-grid or masked.
    pub mask: Vec<u8>,
    /// Output columns.
    pub width: u32,
    /// Output rows.
    pub height: u32,
    /// `[lat_min, lat_max, lon_min, lon_max]` of the window actually rendered,
    /// for the lat/lon-box targets. `None` for the source view and the
    /// azimuthal targets, which have no box extent.
    pub bounds: Option<[f64; 4]>,
    /// The source → target chain, for a picker caption.
    pub summary: String,
}

/// `source: {family} {ni}×{nj}`, the left-hand side of every summary.
#[cfg(feature = "render")]
fn source_projection_summary(source: &Source<'_>) -> String {
    format!("source: {} {}×{}", source.family, source.ni, source.nj)
}

/// Project a decoded field into the target `options` names.
///
/// The dispatch the napi host used to make inline before #572: the
/// `"source"` target paints the array as stored, everything else inverse-warps
/// through the geometry. Painting the result is the caller's — the values and
/// the mask come back so a GPU host never pays for a CPU paint it discards.
///
/// The `"source"` target is a buffer of the grid's `ni × nj` shape, and a
/// warp raster the caller did not size is derived from it, so either refuses
/// `values` that do not hold one entry per cell (#913). Only a box target
/// with a named width and height samples a slice of another length.
///
/// The `"source"` target refuses a lookup grid with a single row or column as
/// [`Error::Unsupported`], since its cells as stored are a list and not a
/// picture (#2083); the other targets draw it, at a size derived from its
/// cell count and extent rather than its `ni × nj`.
#[cfg(feature = "render")]
pub fn project(
    source: &Source<'_>,
    values: &[Option<f64>],
    options: &RenderOptions,
) -> Result<Projected, Error> {
    let resolved = ResolvedOptions::parse(options)?;
    // The source paint is a buffer of the stated shape, and so is any warp
    // raster the caller did not size: a box target with no width and height,
    // or an azimuthal or world target, which always derives its own (#913).
    // A box target the caller sized samples by index and needs no such check
    // (#902).
    let sized_by_caller = resolved.size.is_some()
        && matches!(
            resolved.target,
            TargetKind::Warp(WarpTarget::Equirectangular | WarpTarget::WebMercator)
        );
    if !sized_by_caller {
        require_values_for_shape(source, values)?;
    }
    match resolved.target {
        TargetKind::Source => {
            refuse_source_view(source)?;
            Ok(paint_source(source, values))
        }
        TargetKind::Warp(target) => warp_field(source, values, target, &resolved),
    }
}

/// Refuse `values` that do not hold one entry per point of `source`'s stated
/// `ni × nj` grid, or a grid whose cell count overflows (#913). An operation
/// whose output is the shape of the grid, a source paint or a CSV export,
/// would otherwise size it from the caller's numbers alone: four values on a
/// stated 70,000 × 70,000 grid asked for gigabytes.
#[cfg(any(feature = "render", feature = "analysis"))]
fn require_values_for_shape(source: &Source<'_>, values: &[Option<f64>]) -> Result<(), Error> {
    let (ni, nj) = (source.ni as usize, source.nj as usize);
    match ni.checked_mul(nj) {
        Some(cells) if cells == values.len() => Ok(()),
        cells => Err(Error::invalid_option(format!(
            "a {ni}×{nj} grid has {}, and {} {} given",
            cells.map_or_else(|| "too many cells".to_string(), |n| counted(n, "cell")),
            counted(values.len(), "value"),
            if values.len() == 1 { "was" } else { "were" }
        ))),
    }
}

/// [`require_source_view`] for a `source` whose geometry this build places.
/// A grid it does not place is no list of cells, and still paints as stored.
#[cfg(feature = "render")]
fn refuse_source_view(source: &Source<'_>) -> Result<(), Error> {
    match &source.geometry {
        Ok(geometry) => require_source_view(geometry, source.ni, source.nj),
        Err(_) => Ok(()),
    }
}

/// Source-projection paint: copy the decoded values into a buffer the same
/// shape as the source grid. `NaN` encodes a masked cell, matching the buffer
/// the painter consumes.
///
/// The only operation that needs no geometry — it paints grid point `(i, j)` at
/// pixel `(i, j)` and never asks where that is — which is why a grid whose
/// projection parameters did not resolve still renders here.
#[cfg(feature = "render")]
fn paint_source(source: &Source<'_>, raw: &[Option<f64>]) -> Projected {
    let n = (source.ni as usize).saturating_mul(source.nj as usize);
    let mut values = vec![0.0f64; n];
    let mut mask = vec![0u8; n];
    for (i, v) in raw.iter().enumerate().take(n) {
        if let Some(x) = v {
            values[i] = *x;
            mask[i] = 1;
        } else {
            values[i] = f64::NAN;
        }
    }
    // Right-hand side names the actual source projection (e.g. "latlon",
    // "lambert", "polar_stereo") so the picker caption reads
    // `source: latlon 240×121 → latlon (no reprojection)`, mirroring the
    // equirectangular shape but making it explicit *what* the source projection
    // is rather than just labeling it "source projection".
    let summary = format!(
        "{} → {} (no reprojection)",
        source_projection_summary(source),
        source.family,
    );
    Projected {
        values,
        mask,
        width: source.ni,
        height: source.nj,
        // No geographic extent for the source-projection target.
        bounds: None,
        summary,
    }
}

/// Inverse-warp a field into one of the geographic targets.
#[cfg(feature = "render")]
fn warp_field(
    source: &Source<'_>,
    raw: &[Option<f64>],
    target_kind: WarpTarget,
    resolved: &ResolvedOptions,
) -> Result<Projected, Error> {
    let sample = sample_of(source.ni, raw);
    let (warped, used_bounds, method) =
        with_warp_target(source, &sample, target_kind, resolved, |grid, built| {
            built.warp(grid, resolved.resampling)
        })?;
    // A canceled warp stops partway (#1527).
    fieldglass_core::cancel::check()?;
    Ok(Projected {
        values: warped.values,
        mask: warped.mask,
        width: warped.width,
        height: warped.height,
        bounds: used_bounds.map(LonLatBox::to_array),
        summary: warp_summary(source, target_kind, method),
    })
}

/// The reader a warp samples `raw` through: cell `(i, j)` of a grid `ni`
/// columns wide, `None` past the end of `raw`.
///
/// Indexed in `u64`, as `probe_pixel` is: `raw` comes from the caller of
/// the public `project`, and on wasm32 `j * ni` in `usize` overflowed for a
/// slice shorter than `ni * nj` (#845). An index `usize` cannot hold is past
/// the end of any slice.
#[cfg(feature = "render")]
fn sample_of(ni: u32, raw: &[Option<f64>]) -> impl Fn(usize, usize) -> Option<f64> + '_ {
    move |i: usize, j: usize| -> Option<f64> {
        let k = (j as u64) * u64::from(ni) + i as u64;
        usize::try_from(k)
            .ok()
            .and_then(|k| raw.get(k))
            .copied()
            .flatten()
    }
}

/// Build the source grid and the concrete target a warp of `source` into
/// `target_kind` runs over, and hand both to `f`: what [`warp_field`] warps
/// through and [`WarpMemo`] plans through, so the two cannot set up different
/// warps. Returns `f`'s answer, the extent the target used, and the resampling
/// the warp really does (a lookup grid downgrades bilinear).
#[cfg(feature = "render")]
fn with_warp_target<R>(
    source: &Source<'_>,
    sample: &dyn Fn(usize, usize) -> Option<f64>,
    target_kind: WarpTarget,
    resolved: &ResolvedOptions,
    f: impl FnOnce(&SourceGrid<'_>, &BuiltTarget) -> R,
) -> Result<(R, Option<LonLatBox>, Resampling), Error> {
    let geometry = source.placed()?;
    require_reprojectable(geometry, source.refused_as(), source.points_per_row)?;
    let (ni, nj) = (source.ni, source.nj);
    // A nearest sample names one grid point, which on a reduced grid is the
    // one nearest the pixel, not the nearest column's (#1759). A blend reads
    // the fractional index, so it keeps the regular map.
    let inverse = match Resampling::from_grid(geometry.resampling(), resolved.resampling) {
        Resampling::Nearest => geometry.reduced_inverse_at(source.points_per_row),
        // Every method but nearest reads the fractional index.
        _ => geometry.inverse_at(),
    };

    let grid = SourceGrid {
        ni,
        nj,
        sample,
        inverse_at: inverse.as_ref(),
        periodic_i: geometry.is_periodic_x(),
        // A lookup grid answers with a cell, not a position inside one, and its
        // index-adjacent cells need not be spatially adjacent — a tripolar grid
        // folds. `warp` downgrades a bilinear request against it rather than
        // blending across the fold (#445).
        resampling: geometry.resampling(),
    };
    // Construct the concrete target (shared with the overlay-projection path so
    // both paint into byte-identical geometry), then warp the source into it.
    let (built, used_bounds) = build_warp_target(
        target_kind,
        ni,
        nj,
        geometry,
        source.points_per_row.is_some(),
        resolved,
    )?;
    let out = f(&grid, &built);
    Ok((
        out,
        used_bounds,
        Resampling::from_grid(grid.resampling, resolved.resampling),
    ))
}

/// The picker caption for a warp: what the warp actually did, not what was
/// asked for. A lookup grid downgrades bilinear, and a summary echoing the
/// request would name a blend that never happened (#445).
#[cfg(feature = "render")]
fn warp_summary(source: &Source<'_>, target_kind: WarpTarget, method: Resampling) -> String {
    format!(
        "{} → {} ({})",
        source_projection_summary(source),
        target_kind.label(),
        method.as_str(),
    )
}

/// The last warp a host drew, kept as the map from each output pixel to the
/// source cell it reads, so the next draw on the same grid and target samples
/// through it instead of warping again (#1233).
///
/// [`project`](fn@project) runs the warp's inverse map for every pixel on
/// every call. On a curvilinear grid that is a spatial-index search per pixel,
/// about five seconds for the 4500 × 3298 RTOFS tripolar grid on
/// Equirectangular, and a change of color map, reversal, scale or color
/// range needs none of it: the colors are painted after the warp. Nor does
/// another field on the same grid, which reads the same cells.
/// [`project`](Self::project) here answers what [`project`](fn@project)
/// answers, bit for bit, and plans again only when something the plan depends
/// on changes: the grid, the source shape, the target and its parameters, the
/// manual window, the output size or the resampling the warp does.
///
/// For a host that keeps state between draws, as the Node addon does. The
/// browser module keeps none; its page holds the warped field and repaints it
/// through a new `Palette`. One plan is kept, the last: a `u32` a pixel for a
/// nearest-neighbor warp (38 MB at RTOFS's 4500 × 2108 raster), 24 bytes a
/// pixel for a bilinear one, and none larger than its budget
/// ([`Self::MAX_PLAN_BYTES`] unless [`with_max_plan_bytes`](Self::with_max_plan_bytes)
/// sets another).
/// A warp over that budget runs unmemoized and leaves the kept plan allocated,
/// so its peak heap can include that plan; switching back to the kept plan's
/// options is free.
///
/// Beside the plan it keeps the target the last probe or overlay no plan
/// served was answered on ([`probe_pixel`](Self::probe_pixel), #1370;
/// [`overlay_polylines`](Self::overlay_polylines), #1382): a fixed-size value
/// with no per-pixel memory, and the grid it was built for, which is the kept
/// plan's own copy when the two are on one grid.
#[cfg(feature = "render")]
#[derive(Debug)]
#[non_exhaustive]
pub struct WarpMemo {
    last: std::sync::Mutex<Option<std::sync::Arc<PlannedWarp>>>,
    kept_target: std::sync::Mutex<Option<std::sync::Arc<KeptTarget>>>,
    /// The domain of the last warp no kept plan served (#1064), so a warp
    /// over the plan budget pays for it once and not on every repaint.
    kept_domain: std::sync::Mutex<Option<(WarpKey, DomainMask)>>,
    /// How many domains were made, by sampling a plan or projecting: what a
    /// test counts to hold that a kept one is reused.
    domains: std::sync::atomic::AtomicU64,
    planned: std::sync::atomic::AtomicU64,
    probed: std::sync::atomic::AtomicU64,
    targets: std::sync::atomic::AtomicU64,
    max_plan_bytes: u64,
}

#[cfg(feature = "render")]
impl Default for WarpMemo {
    fn default() -> Self {
        Self::with_max_plan_bytes(Self::MAX_PLAN_BYTES)
    }
}

/// Everything a warp's plan and target depend on: the grid, the source shape,
/// a reduced grid's rows, the target and its parameters, the manual window,
/// the output size and the resampling the warp does. A kept plan and a kept
/// target are matched to a request by the same key, so neither outlives a
/// change the other notices.
#[cfg(feature = "render")]
#[derive(Debug)]
struct WarpKey {
    geometry: std::sync::Arc<GridGeometry>,
    ni: u32,
    nj: u32,
    /// A reduced grid's points per row: a nearest plan reads the cell showing
    /// the point nearest each pixel (#1759), so a reduced grid and its regular
    /// sibling, alike in geometry and shape, are planned apart.
    points_per_row: Option<Vec<u32>>,
    target: WarpTarget,
    bounds: Option<LonLatBox>,
    size: Option<(u32, u32)>,
    method: Resampling,
}

/// Which pixels of a warp's raster lie on the grid's domain: those a field
/// with a value in every cell paints, as against the pixels off the grid, off
/// a projection's disc or outside a window (#1064). A pixel on the domain that
/// a draw's mask leaves out shows no data because the field has none there.
///
/// One bit a pixel, row-major from the top left as the raster is. Kept by
/// [`WarpMemo`], which counts a draw's no-data pixels against it.
#[cfg(feature = "render")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct DomainMask {
    bits: std::sync::Arc<[u64]>,
    len: usize,
}

#[cfg(feature = "render")]
impl DomainMask {
    /// The domain of a raster whose mask, with every cell present, is
    /// `mask`: a pixel is on it where `mask` is not 0.
    fn from_mask(mask: &[u8]) -> Self {
        let mut bits = vec![0u64; mask.len().div_ceil(64)];
        for (i, &m) in mask.iter().enumerate() {
            if m != 0 {
                // `i / 64` is below `bits.len()`, which is `mask.len()` / 64
                // rounded up.
                #[allow(clippy::indexing_slicing)]
                {
                    bits[i / 64] |= 1 << (i % 64);
                }
            }
        }
        Self {
            bits: bits.into(),
            len: mask.len(),
        }
    }

    /// Whether pixel `i`, counted row-major from the top left, is on the
    /// domain; `false` past the raster's end.
    fn contains(&self, i: usize) -> bool {
        i < self.len
            && self
                .bits
                .get(i / 64)
                .is_some_and(|word| word >> (i % 64) & 1 == 1)
    }
}

/// One kept plan, and everything it was made for.
#[cfg(feature = "render")]
#[derive(Debug)]
struct PlannedWarp {
    key: WarpKey,
    plan: fieldglass_core::WarpPlan,
    /// The plan's [`DomainMask`], made the first time it is asked for and
    /// kept as long as the plan is: it depends only on what the plan does.
    domain: std::sync::OnceLock<DomainMask>,
    /// The target the plan was made for, so a probe maps a pixel to its
    /// `(lat, lon)`, and an overlay projects onto it, without building it
    /// again.
    built: BuiltTarget,
    used_bounds: Option<LonLatBox>,
}

/// The target the last probe or overlay that no kept plan served was answered
/// on, and what it was built for (#1370, #1382). A fixed-size value: no
/// per-pixel memory.
#[cfg(feature = "render")]
#[derive(Debug)]
struct KeptTarget {
    key: WarpKey,
    built: BuiltTarget,
}

#[cfg(feature = "render")]
impl WarpKey {
    /// The key of a warp of `source`, placed on `geometry`, into `target`
    /// under `resolved`.
    fn new(
        geometry: std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        target: WarpTarget,
        resolved: &ResolvedOptions,
    ) -> Self {
        let method = Resampling::from_grid(geometry.resampling(), resolved.resampling);
        Self {
            geometry,
            ni: source.ni,
            nj: source.nj,
            points_per_row: source.points_per_row.map(<[u32]>::to_vec),
            target,
            bounds: resolved.bounds,
            size: resolved.size,
            method,
        }
    }

    /// Whether this key is the one a warp of `source`, placed on `geometry`,
    /// into `target` under `resolved` has.
    fn serves(
        &self,
        geometry: &GridGeometry,
        source: &Source<'_>,
        target: WarpTarget,
        resolved: &ResolvedOptions,
    ) -> bool {
        (self.ni, self.nj) == (source.ni, source.nj)
            && self.points_per_row.as_deref() == source.points_per_row
            && self.target == target
            // The resampling the warp does rather than the one asked for: a lookup
            // grid samples nearest either way, so toggling bilinear on one is
            // served from the same plan.
            && self.method == Resampling::from_grid(geometry.resampling(), resolved.resampling)
            && self.bounds == resolved.bounds
            && self.size == resolved.size
            // The pointer first: a host that shares one geometry between draws
            // (the addon's NetCDF and Zarr handles) is answered without
            // looking at a curvilinear grid's cell centers at all. Past it,
            // `same_grid` rather than `==`: a center the source left as a fill
            // value is NaN, which is not equal to itself, so `==` would call
            // the same grid new on every draw and plan again (#1273).
            && crate::align::same_grid(self.geometry.as_ref(), geometry)
    }
}

#[cfg(feature = "render")]
impl WarpMemo {
    /// A memo holding no plan, with the default budget.
    pub fn new() -> Self {
        Self::default()
    }

    /// A memo holding no plan, which keeps none larger than `bytes`. A warp
    /// whose plan would be larger runs as [`project`](fn@project) runs it, and
    /// leaves the kept plan allocated (its peak heap can include that plan).
    pub fn with_max_plan_bytes(bytes: u64) -> Self {
        Self {
            last: std::sync::Mutex::new(None),
            kept_target: std::sync::Mutex::new(None),
            kept_domain: std::sync::Mutex::new(None),
            domains: std::sync::atomic::AtomicU64::new(0),
            planned: std::sync::atomic::AtomicU64::new(0),
            probed: std::sync::atomic::AtomicU64::new(0),
            targets: std::sync::atomic::AtomicU64::new(0),
            max_plan_bytes: bytes,
        }
    }

    /// [`project`](fn@project) of `values` on `source` under `options`,
    /// warping through the kept plan when it serves and making and keeping a
    /// new one when not.
    ///
    /// `geometry` is the grid `source` places its cells on, shared so the memo
    /// can keep it to compare the next draw against. A `source` whose geometry
    /// is not that one is projected without the memo, so a mismatch costs a
    /// warp and never paints from the wrong grid. The source view and a
    /// refused option go straight to [`project`](fn@project) too.
    pub fn project(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        values: &[Option<f64>],
        options: &RenderOptions,
    ) -> Result<Projected, Error> {
        let resolved = ResolvedOptions::parse(options)?;
        let TargetKind::Warp(target) = resolved.target else {
            return project(source, values, options);
        };
        let shared = match source.geometry {
            Ok(placed) => crate::align::same_grid(placed, geometry.as_ref()),
            Err(_) => false,
        };
        if !shared {
            return project(source, values, options);
        }
        // The shape check `project` makes, for the same reason (#913).
        let sized_by_caller = resolved.size.is_some()
            && matches!(
                target,
                WarpTarget::Equirectangular | WarpTarget::WebMercator
            );
        if !sized_by_caller {
            require_values_for_shape(source, values)?;
        }
        let Some(planned) = self.plan_for(geometry, source, target, &resolved)? else {
            return project(source, values, options);
        };
        let warped = planned.plan.sample(&sample_of(source.ni, values));
        Ok(Projected {
            values: warped.values,
            mask: warped.mask,
            width: warped.width,
            height: warped.height,
            bounds: planned.used_bounds.map(LonLatBox::to_array),
            summary: warp_summary(source, target, planned.key.method),
        })
    }

    /// How many pixels `mask` leaves out that lie on the grid's domain, for
    /// the raster [`project`](Self::project) answers with these options: the
    /// pixels a draw shows no data on because the field has no value in the
    /// cell under them (#1064). `mask` is that draw's
    /// [`Projected::mask`](Projected), 0 where nothing is painted; a pixel past
    /// the raster's end is not counted. Pixels off the grid, off a
    /// projection's disc or outside the window are not counted either.
    ///
    /// `None` when the answer is not a warp's: the source view, where every
    /// pixel is a cell and the count is the zeros of `mask`, or a `source`
    /// not placed on `geometry`.
    ///
    /// The domain, the pixels a field with a value in every cell paints (each
    /// of the `ni × nj` cells the warp reads, so on a reduced grid every cell
    /// of its widened raster, not only the points its file stores), is made
    /// once and kept, keyed as a plan is, so a host counting each draw pays
    /// one pass over `mask`, not a second warp. It is read off the kept
    /// plan when one serves, and otherwise (no draw yet, or a warp over the
    /// plan budget) is the mask of [`project`](fn@project) of such a field,
    /// kept for the next call with the same key. Either is one bit a pixel:
    /// about 0.5 MB for a 2880 × 1441 raster.
    pub fn no_data_pixels(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        options: &RenderOptions,
        mask: &[u8],
    ) -> Result<Option<usize>, Error> {
        Ok(self.domain(geometry, source, options)?.map(|domain| {
            mask.iter()
                .enumerate()
                .filter(|&(i, &m)| m == 0 && domain.contains(i))
                .count()
        }))
    }

    /// The domain [`no_data_pixels`](Self::no_data_pixels) counts against,
    /// made once and kept; `None` where that answers `None`.
    fn domain(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        options: &RenderOptions,
    ) -> Result<Option<DomainMask>, Error> {
        let resolved = ResolvedOptions::parse(options)?;
        let TargetKind::Warp(target) = resolved.target else {
            return Ok(None);
        };
        match source.geometry {
            Ok(placed) if crate::align::same_grid(placed, geometry.as_ref()) => {}
            _ => return Ok(None),
        }
        if let Some(planned) = self.kept_for(geometry, source, target, &resolved) {
            return Ok(Some(
                planned
                    .domain
                    .get_or_init(|| {
                        self.domains
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        DomainMask::from_mask(&planned.plan.sample(&|_, _| Some(0.0)).mask)
                    })
                    .clone(),
            ));
        }
        let mut kept = self
            .kept_domain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((key, domain)) = kept.as_ref()
            && key.serves(geometry, source, target, &resolved)
        {
            return Ok(Some(domain.clone()));
        }
        // The warp `project` runs, of a field with a value in every cell the
        // warp reads, as the kept plan's domain above samples one: every cell
        // of the `ni × nj` raster, a reduced grid's widened one included, and
        // not a list sized by the points its file stores, which `project`
        // refused or read short (#2167). No field is allocated.
        let (warped, _, _) = with_warp_target(
            source,
            &|_, _| Some(0.0),
            target,
            &resolved,
            |grid, built| built.warp(grid, resolved.resampling),
        )?;
        // A canceled count stops as a canceled warp does (#1527).
        fieldglass_core::cancel::check()?;
        let domain = DomainMask::from_mask(&warped.mask);
        self.domains
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *kept = Some((
            WarpKey::new(std::sync::Arc::clone(geometry), source, target, &resolved),
            domain.clone(),
        ));
        Ok(Some(domain))
    }

    /// The most a kept plan may hold by default: 256 MiB, a nearest-neighbor plan for
    /// the 67-megapixel raster a derived size is held to
    /// ([`MAX_DERIVED_RASTER_PIXELS`]). A larger plan, which only a bilinear
    /// warp past about 11 megapixels or a caller's own size can ask for, is
    /// not made: that warp runs as [`project`](fn@project) runs it, rather
    /// than holding a gigabyte between draws.
    /// The plan kept before such a request stays allocated, so that warp's peak
    /// heap can include it; returning to the kept plan's options is free.
    ///
    /// Today's value, which a release may change.
    pub const MAX_PLAN_BYTES: u64 = 256 << 20;

    /// The kept plan when it serves this warp, and otherwise a new one, kept;
    /// `None` when the plan would be larger than the memo's budget.
    fn plan_for(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        target: WarpTarget,
        resolved: &ResolvedOptions,
    ) -> Result<Option<std::sync::Arc<PlannedWarp>>, Error> {
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(kept) = last.as_ref()
            && kept.key.serves(geometry, source, target, resolved)
        {
            return Ok(Some(std::sync::Arc::clone(kept)));
        }
        // The plan reads the grid's shape and inverse map, never a value.
        let unread = |_: usize, _: usize| None;
        let (plan, used_bounds, _) =
            with_warp_target(source, &unread, target, resolved, |grid, built| {
                if built.plan_bytes(grid, resolved.resampling) > self.max_plan_bytes {
                    return None;
                }
                // The target is built and the plan will be made: let the old
                // plan go now, so a change of grid or target holds one plan at
                // a time rather than two. Until here a refused request (a Web
                // Mercator band outside its range, #1278) or a plan over the
                // budget leaves the kept plan serving the window before it.
                *last = None;
                Some((built.plan(grid, resolved.resampling), built.clone()))
            })?;
        let Some((plan, built)) = plan else {
            return Ok(None);
        };
        // A canceled plan is short: never kept, never sampled (#1527).
        fieldglass_core::cancel::check()?;
        self.planned
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let planned = std::sync::Arc::new(PlannedWarp {
            key: WarpKey::new(std::sync::Arc::clone(geometry), source, target, resolved),
            plan,
            domain: std::sync::OnceLock::new(),
            built,
            used_bounds,
        });
        *last = Some(std::sync::Arc::clone(&planned));
        Ok(Some(planned))
    }

    /// [`probe_pixel`](fn@probe_pixel) of the pixel `(px, py)`, reading the
    /// cell from the kept plan when it serves (#1313), and otherwise through
    /// the target the last such probe was answered on (#1370).
    ///
    /// The probe's own path builds the warp target again on every call, and
    /// a box target's window is derived from the whole grid: about a second
    /// for the 14.8-million-cell RTOFS grid. The plan a draw of the same grid
    /// and options just kept already holds the cell each pixel reads. A probe
    /// that plan does not serve (no draw yet, other options, another grid) is
    /// answered on a target built once and kept for the next probe under the
    /// same key as a plan: the grid, the source shape, a reduced grid's rows,
    /// the target and its parameters, the manual window, the output size and
    /// the resampling. It makes no plan, because a probe should cost a lookup,
    /// not a warp of the whole raster. The kept target is a few hundred bytes,
    /// and four more a row for a reduced grid's row lengths, beside the plan
    /// the memo's budget bounds.
    ///
    /// On a reduced grid a kept bilinear plan holds the blend's index, not
    /// the cell showing the point nearest the pixel, which is the one a probe
    /// names (#1759), so that probe is answered on the plan's target instead.
    ///
    /// The answer is the one [`probe_pixel`](fn@probe_pixel) gives, field for
    /// field: all three paths read the pixel's `(lat, lon)` off the same
    /// target, and name the cell by the same rounding.
    ///
    /// The plan and the target are matched to the grid by
    /// [`same_grid`](crate::same_grid), a 64-bit fingerprint for a lookup
    /// grid, so a collision would make the probe name another grid's cell.
    pub fn probe_pixel(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        values: &[Option<f64>],
        options: &RenderOptions,
        px: u32,
        py: u32,
    ) -> Result<Option<PixelProbe>, Error> {
        let resolved = ResolvedOptions::parse(options)?;
        let TargetKind::Warp(target) = resolved.target else {
            return probe_pixel(source, values, options, px, py);
        };
        let placed = match source.geometry {
            Ok(placed) if crate::align::same_grid(placed, geometry.as_ref()) => placed,
            _ => return probe_pixel(source, values, options, px, py),
        };
        require_reprojectable(placed, source.refused_as(), source.points_per_row)?;
        let (ni, nj) = (source.ni, source.nj);
        let Some(planned) = self.kept_for(geometry, source, target, &resolved) else {
            let kept = self.kept_target_for(geometry, source, target, &resolved)?;
            return Ok(probe_by_inverse(
                &kept.built,
                (placed, source.points_per_row),
                values,
                (ni, nj),
                resolved.orientation.is_flipped(),
                (px, py),
            ));
        };
        // A plan for any method but nearest keeps the fractional index, whose
        // nearest cell on a reduced grid is the nearest column's and not always
        // the nearest point's, which is the one a probe names (#1759).
        if planned.key.method != Resampling::Nearest && source.points_per_row.is_some() {
            return Ok(probe_by_inverse(
                &planned.built,
                (placed, source.points_per_row),
                values,
                (ni, nj),
                resolved.orientation.is_flipped(),
                (px, py),
            ));
        }
        self.probed
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some((ry, lat, lon)) =
            pixel_on_target(&planned.built, resolved.orientation.is_flipped(), px, py)
        else {
            return Ok(None);
        };
        let cell = planned
            .plan
            .cell_at(px, ry)
            .map(|(i, j)| (i64::from(i), i64::from(j)));
        Ok(Some(warp_probe(values, (ni, nj), placed, lat, lon, cell)))
    }

    /// [`overlay_polylines`](fn@overlay_polylines) of `latlon`, projected onto
    /// the kept plan's target when it serves and otherwise onto the kept
    /// target, built once and kept for the next overlay or probe under the
    /// same key (#1382).
    ///
    /// The free function builds the target on every call, and a box target's
    /// window is derived from the whole grid: about a second a layer for the
    /// RTOFS grid on Equirectangular, which the panel pays for each of its
    /// coastline, border, lake and river layers on every redraw. An overlay
    /// makes no plan. The runs are the free function's, bit for bit: the
    /// target is the one it builds, through the same constructor.
    ///
    /// `geometry` is the grid `source` places its cells on, as for
    /// [`project`](Self::project); a source on another grid is projected as
    /// the free function projects it.
    pub fn overlay_polylines(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        options: &RenderOptions,
        latlon: &[f64],
        ring_lengths: &[u32],
    ) -> Result<ProjectedPolylines, Error> {
        overlay_through(
            Some((self, geometry)),
            source,
            options,
            latlon,
            ring_lengths,
        )
    }

    /// [`contour_polylines`](fn@contour_polylines), projected onto the target
    /// [`overlay_polylines`](Self::overlay_polylines) reads (#1382). The
    /// isolines are traced from `values` on every call; only the target is
    /// kept.
    #[cfg(feature = "analysis")]
    pub fn contour_polylines(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        values: &[Option<f64>],
        options: &RenderOptions,
        interval: Option<f64>,
    ) -> Result<ProjectedPolylines, Error> {
        contours_through(Some((self, geometry)), source, values, options, interval)
    }

    /// [`vector_polylines`](fn@vector_polylines), projected onto the target
    /// [`overlay_polylines`](Self::overlay_polylines) reads (#1382).
    /// `geometry` is the grid `u_source` places its cells on.
    pub fn vector_polylines(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        (u_source, u): (&Source<'_>, &[Option<f64>]),
        (v_source, v): (&Source<'_>, &[Option<f64>]),
        options: &RenderOptions,
        vectors: &VectorOptions,
    ) -> Result<VectorArrows, Error> {
        vectors_through(
            Some((self, geometry)),
            (u_source, u),
            (v_source, v),
            options,
            vectors,
        )
    }

    /// The target a warp of `source` into `target` under `resolved` paints
    /// into: the kept plan's when it serves, and otherwise the kept target,
    /// built and kept when it does not serve either (#1382). Never makes a
    /// plan.
    fn target_for(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        target: WarpTarget,
        resolved: &ResolvedOptions,
    ) -> Result<BuiltTarget, Error> {
        if let Some(planned) = self.kept_for(geometry, source, target, resolved) {
            return Ok(planned.built.clone());
        }
        Ok(self
            .kept_target_for(geometry, source, target, resolved)?
            .built
            .clone())
    }

    /// The kept target when it serves this warp, and otherwise a new one,
    /// kept in its place (#1370). A refused target (a Web Mercator band
    /// outside its range) is not kept and leaves the one before it.
    fn kept_target_for(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        target: WarpTarget,
        resolved: &ResolvedOptions,
    ) -> Result<std::sync::Arc<KeptTarget>, Error> {
        let mut kept = self
            .kept_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(k) = kept.as_ref()
            && k.key.serves(geometry, source, target, resolved)
        {
            return Ok(std::sync::Arc::clone(k));
        }
        // Built over the source's own geometry, as `probe_pixel` builds it.
        let (built, _) = build_warp_target(
            target,
            source.ni,
            source.nj,
            source.placed()?,
            source.points_per_row.is_some(),
            resolved,
        )?;
        self.targets
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // The grid is held by the key. When the kept plan is on the same grid,
        // share its copy rather than keep a second one: a GRIB handle hands
        // over a fresh geometry on every call, and a lookup grid's is as large
        // as its spatial index.
        let plan_geometry = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|p| std::sync::Arc::clone(&p.key.geometry));
        let shared = plan_geometry
            .filter(|g| crate::align::same_grid(g.as_ref(), geometry.as_ref()))
            .unwrap_or_else(|| std::sync::Arc::clone(geometry));
        let fresh = std::sync::Arc::new(KeptTarget {
            key: WarpKey::new(shared, source, target, resolved),
            built,
        });
        *kept = Some(std::sync::Arc::clone(&fresh));
        Ok(fresh)
    }

    /// The kept plan when it serves this warp; never makes one.
    fn kept_for(
        &self,
        geometry: &std::sync::Arc<GridGeometry>,
        source: &Source<'_>,
        target: WarpTarget,
        resolved: &ResolvedOptions,
    ) -> Option<std::sync::Arc<PlannedWarp>> {
        let last = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        last.as_ref()
            .filter(|kept| kept.key.serves(geometry, source, target, resolved))
            .map(std::sync::Arc::clone)
    }

    /// How many pixel probes the kept plan has answered (#1313), off-raster
    /// and off-globe ones included: what a test counts to hold that a probe of a grid already drawn reads the plan
    /// rather than building the target and the inverse map again.
    pub fn probes_served(&self) -> u64 {
        self.probed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many targets this memo has built for probes and overlays no kept
    /// plan served (#1370, #1382): one for each such call the last kept
    /// target did not serve. What a test counts to hold that a session that
    /// probes or draws overlays without a draw builds the target once.
    pub fn targets_built(&self) -> u64 {
        self.targets.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many plans this memo has made: one for each warp the last plan did
    /// not serve. What a test counts to hold the no-rewarp rule.
    pub fn plans_made(&self) -> u64 {
        self.planned.load(std::sync::atomic::Ordering::Relaxed)
    }
}

// ---------------------------------------------------------------------------
// Overlay projection
// ---------------------------------------------------------------------------

/// Project geographic `(lat, lon)` polylines onto the warped raster for a
/// field, producing pixel-space runs for a render panel's overlay layer (#72).
/// Geometry-only: it rebuilds the *same* target the warp paints into, through
/// the same constructor, but never decodes or samples values.
///
/// `latlon` is flat `[lat, lon, …]`; `ring_lengths[k]` is the vertex count of
/// input ring `k`. See [`fieldglass_core::project_polylines`] for the
/// run-splitting (visibility / antimeridian) rules.
///
/// A point is drawn in the middle of the pixel that paints its value, on every
/// target: the warp samples pixel `(px, py)` at the point the target gives for
/// those whole numbers and paints it from `(px, py)` to `(px + 1, py + 1)`, so
/// a point the target puts at `(x, y)` comes back at `(x + 0.5, y + 0.5)`
/// (#1470). The picture itself is not moved.
///
/// The `"source"` projection paints grid point `(i, j)` at pixel `(i, j)`, so
/// the warp's own inverse map (lat/lon → fractional grid index) doubles as its
/// forward pixel map — the overlay projects straight through it
/// ([`SourceOverlayTarget`]), no separate geographic forward projection needed.
#[cfg(feature = "render")]
pub fn overlay_polylines(
    source: &Source<'_>,
    options: &RenderOptions,
    latlon: &[f64],
    ring_lengths: &[u32],
) -> Result<ProjectedPolylines, Error> {
    overlay_through(None, source, options, latlon, ring_lengths)
}

/// A host's warp memo and the grid its source is placed on, which an overlay
/// reads its target from (#1382); `None` builds the target for the one call.
#[cfg(feature = "render")]
type KeptBy<'a> = Option<(&'a WarpMemo, &'a std::sync::Arc<GridGeometry>)>;

/// [`overlay_polylines`], onto the target `memo` keeps when there is one.
#[cfg(feature = "render")]
fn overlay_through(
    memo: KeptBy<'_>,
    source: &Source<'_>,
    options: &RenderOptions,
    latlon: &[f64],
    ring_lengths: &[u32],
) -> Result<ProjectedPolylines, Error> {
    with_overlay_map(memo, source, options, |map, raster| {
        project_polylines(
            map,
            raster.width,
            raster.height,
            row_order(raster.flip_y),
            latlon,
            ring_lengths,
        )
    })
}

/// The raster an overlay is projected onto: its size, whether its rows are
/// flipped to match the render, and how far into its pixel a point is drawn
/// ([`ForwardMap::pixel_offset`]: half a pixel, on every target).
#[cfg(feature = "render")]
#[derive(Debug, Clone, Copy)]
struct OverlayRaster {
    width: u32,
    height: u32,
    flip_y: bool,
    offset: f64,
}

#[cfg(feature = "render")]
impl OverlayRaster {
    /// Where a point the map put at pixel `(x, y)` is drawn: rows flipped as
    /// `project_polylines` flips a vertex, then moved by the offset. On the
    /// source projection `(x, y)` is a grid index, so this is also where a
    /// grid-space point is drawn there.
    fn drawn(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let y = if self.flip_y {
            f64::from(self.height) - 1.0 - y
        } else {
            y
        };
        if self.offset == 0.0 {
            // Left alone rather than `+ 0.0`, which would turn a `-0.0` into
            // `0.0`, as `project_polylines` leaves it.
            (x, y)
        } else {
            (x + self.offset, y + self.offset)
        }
    }
}

/// The source projection's raster: one pixel per grid point, its rows flipped
/// when that makes north up (#286) or the caller asked, each point drawn in
/// the middle of its pixel (#1464).
#[cfg(feature = "render")]
fn source_raster(source: &Source<'_>, resolved: &ResolvedOptions) -> OverlayRaster {
    OverlayRaster {
        width: source.ni,
        height: source.nj,
        flip_y: source
            .scan
            .source_rows(resolved.orientation.rows())
            .is_reversed(),
        offset: PIXEL_CENTER_OFFSET,
    }
}

/// The inverse a source-view overlay goes through: the one over the cells the
/// view draws ([`GridGeometry::cell_inverse_at`]), so a line runs to the
/// picture's edge rather than stopping at the outer grid points (#1464).
///
/// A lookup grid answers only its nearest whole cell. There the point is
/// placed within that cell from the grid's local shape ([`grid_frame`]), as an
/// arrow's direction is: without it a line steps from cell center to cell
/// center, and one that runs off the grid ends on the edge cells' centers, or
/// runs along them while it is within the index's reach of the edge. The step
/// is held to a cell on each axis, where a cell's neighbors shape it badly,
/// and a point that lands past the outer cells' edges is off the picture. A
/// cell the grid gives no shape keeps its center.
#[cfg(feature = "render")]
fn source_cell_inverse(geometry: &GridGeometry) -> Box<dyn Fn(f64, f64) -> Option<GridIndex> + '_> {
    let cells = geometry.cell_inverse_at();
    let (GridResampling::NearestOnly, Some((ni, nj))) = (geometry.resampling(), geometry.dims())
    else {
        return cells;
    };
    let forward = geometry.forward_at();
    let (ni_f, nj_f) = (f64::from(ni), f64::from(nj));
    Box::new(move |lat, lon| {
        let nearest = cells(lat, lon)?;
        let cell = (nearest.i as usize, nearest.j as usize);
        let at = |i: usize, j: usize| forward(i as u32, j as u32);
        let Some(frame) = grid_frame(&at, cell, (ni as usize, nj as usize)) else {
            return Some(nearest);
        };
        let here = at(cell.0, cell.1)?;
        let Some(towards) = bearing_between(here, (lat, lon)) else {
            // On the cell's own center, or no way to say which way it lies.
            return Some(nearest);
        };
        let d = distance_between(here, (lat, lon));
        let Some((di, dj)) = grid_step(frame, (d * towards.sin(), d * towards.cos())) else {
            return Some(nearest);
        };
        let (i, j) = (
            nearest.i + di.clamp(-1.0, 1.0),
            nearest.j + dj.clamp(-1.0, 1.0),
        );
        let on_picture = (-0.5..=ni_f - 0.5).contains(&i) && (-0.5..=nj_f - 0.5).contains(&j);
        on_picture.then_some(GridIndex { i, j })
    })
}

/// Build the target a field's render paints into, **once**, and run `f` with
/// its forward map and raster. The one place an overlay's projection is
/// chosen: [`overlay_polylines`] projects runs through it, and the vector
/// arrows project their runs and their shafts' ends through the same call, so
/// a point and a run vertex land on the same pixel bit for bit.
///
/// With a `memo` whose grid `source` is placed on, the target is the one the
/// memo keeps rather than one built for this call (#1382): the same
/// constructor over the same arguments, built once a key.
#[cfg(feature = "render")]
fn with_overlay_map<R>(
    memo: KeptBy<'_>,
    source: &Source<'_>,
    options: &RenderOptions,
    f: impl FnOnce(&dyn ForwardMap, OverlayRaster) -> R,
) -> Result<R, Error> {
    let resolved = ResolvedOptions::parse(options)?;
    let geometry = source.placed()?;
    require_reprojectable(geometry, source.refused_as(), source.points_per_row)?;
    let (ni, nj) = (source.ni, source.nj);
    match resolved.target {
        // A source grid can wrap longitude (a global grid's seam, or the cut
        // meridian of a projected grid); `SourceOverlayTarget::seam_split`
        // returns `PixelHalfWidth`, so a raster-width jump breaks the run. On a
        // regional grid, out-of-coverage vertices invert to `None` and break
        // runs there instead. A lookup grid can also fold (a tripolar mesh's
        // last row), so the grid's resampling goes with its inverse and those
        // runs break at the fold too (#1430).
        // The source raster is flipped to face north-up by default (#286); the
        // overlay must ride the same flip so coastlines track the field. The
        // inverse is the one over the drawn cells, so lines reach the
        // picture's edge (#1464).
        TargetKind::Source => {
            // No picture is painted as stored for a list of cells (#2083).
            require_source_view(geometry, ni, nj)?;
            let inverse = source_cell_inverse(geometry);
            let raster = source_raster(source, &resolved);
            Ok(f(
                &SourceOverlayTarget::new(inverse.as_ref(), geometry.resampling())
                    .wrapping(geometry.is_periodic_x()),
                raster,
            ))
        }
        TargetKind::Warp(target_kind) => {
            let built = match memo {
                Some((memo, kept)) if crate::align::same_grid(geometry, kept.as_ref()) => {
                    memo.target_for(kept, source, target_kind, &resolved)?
                }
                _ => {
                    build_warp_target(
                        target_kind,
                        ni,
                        nj,
                        geometry,
                        source.points_per_row.is_some(),
                        &resolved,
                    )?
                    .0
                }
            };
            let (width, height) = built.dims();
            Ok(built.with_map(|map| {
                // Each point in the middle of the pixel the warp sampled at
                // its whole coordinate (#1470), as `project_polylines` draws it.
                let raster = OverlayRaster {
                    width,
                    height,
                    flip_y: resolved.orientation.is_flipped(),
                    offset: map.pixel_offset(),
                };
                f(map, raster)
            }))
        }
    }
}

// ---------------------------------------------------------------------------
// Forward geolocation: grid point → (lat, lon)
// ---------------------------------------------------------------------------

// A grid's forward map is `core`'s [`ForwardAt`]: grid index `(i, j)` →
// `(lat, lon)`, or `None` for a point the projection cannot place, over a
// projector built once. What this module adds to it is below.

/// The grid families that carry a forward geolocation map, each paired with the
/// name it goes by in user-facing prose.
///
/// One table, two jobs: it is what [`geolocatable_families`] reads out in every
/// "unsupported grid" message, and it is the list [`forward_geolocation`]'s
/// dispatch is held to — so the prose and the dispatch can no longer drift apart
/// the way they did before #470 (contours and long CSV both refused the planar
/// grids their projectors had geolocated since #422/#423).
///
/// The keys are the decoder's own family names rather than
/// [`GridGeometry::kind`], because that is what a message quotes and what a user
/// reads. Two of them — the reduced pair — reach a geometry already widened to
/// their regular sibling, and `"curvilinear"` reaches it as
/// [`GridGeometry::Lookup`]; `the_geolocatable_table_matches_the_dispatch` holds
/// the two spellings together.
///
/// Two families are absent on purpose. Space view (§3.90) has grid points off
/// the disc entirely, which have no geographic position at all, and a family
/// this build does not model has none either.
#[cfg(any(feature = "render", feature = "analysis"))]
const GEOLOCATABLE_GRIDS: &[(&str, &str)] = &[
    ("latlon", "regular lat/lon"),
    ("mercator", "Mercator"),
    ("rotated_latlon", "rotated lat/lon"),
    ("gaussian", "Gaussian"),
    // A reduced grid reaches every consumer already widened to a regular
    // raster, whose columns are evenly spaced by construction — so the forward
    // map is its family's, on the derived geometry the decoder supplies from
    // the GDS's own `raster_bounds()`. GRIB2 has always taken this route,
    // reporting a reduced Gaussian grid as `"gaussian"`; GRIB1 names its
    // reduced grids and was refused here while its *inverse* map already
    // treated them the same way, so the image and the contours over it
    // disagreed about one grid (#503).
    ("reduced_latlon", "reduced lat/lon"),
    ("reduced_gaussian", "reduced Gaussian"),
    // A 2-D coordinate grid geolocates from its own cell centers rather than a
    // formula, which is a different mechanism but the same answer shape (#445).
    ("curvilinear", "2-D coordinate (curvilinear)"),
    ("lambert", "Lambert conformal"),
    ("polar_stereo", "polar stereographic"),
    ("transverse_mercator", "transverse Mercator"),
    ("lambert_azimuthal", "Lambert azimuthal equal-area"),
];

/// [`GEOLOCATABLE_GRIDS`] as an Oxford-comma list ("a, b, and c") for the
/// "unsupported grid" messages.
#[cfg(any(feature = "render", feature = "analysis"))]
fn geolocatable_families() -> String {
    let names: Vec<&str> = GEOLOCATABLE_GRIDS.iter().map(|(_, name)| *name).collect();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{}, and {last}", rest.join(", ")),
    }
}

#[cfg(any(feature = "render", feature = "analysis"))]
impl crate::api::Field {
    /// The [`Source`] a display operation reads this field through.
    ///
    /// **Use this rather than building a `Source` by hand.** Every host used to
    /// write the same five-line conversion out of `georef`, and they had already
    /// diverged: half named the family by `georef.kind` and half by
    /// `georef.label`, where #645 made `label` the right one because `kind` is
    /// the collapsed name a reduced grid loses its identity under. A sixth
    /// field made it worse — a host that builds its own source and forgets
    /// [`Source::points_per_row`] silently exports a reduced grid's widened
    /// raster as if every repeated cell were a point in the file (#244). One
    /// conversion is one place to get both right.
    pub fn source(&self) -> Source<'_> {
        Source {
            geometry: Ok(&self.georef.geometry),
            ni: self.ni,
            nj: self.nj,
            scan: self.georef.scan,
            family: &self.georef.label,
            points_per_row: self.georef.points_per_row.as_deref(),
        }
    }
}

/// Build the forward geolocation closure `(i, j) → (lat, lon)` for a geometry
/// whose family carries one ([`GEOLOCATABLE_GRIDS`]), or `None` for one that
/// does not.
///
/// [`GridGeometry::forward_at`] is the map; this adds the two things the
/// display needs on top of it.
///
/// **The gate.** Space view (§3.90) has grid points off the disc entirely,
/// which have no geographic position at all, and a family this build does not
/// model has no map. Those are the two `None`s, and they are what the contour
/// and long-CSV refusals are worded from.
///
/// **The normalization, for the planar families only.** A planar inverse
/// reports `lov ± 180°`, so the CMC grid (`lov` = 247°) would otherwise export
/// points at longitude 427. The geographic families are deliberately left alone:
/// a global lat/lon grid published from 0° runs its columns to 359°, and pulling
/// that last column back to -1° would break the monotonic sweep
/// [`forward_bilinear`] interpolates along.
#[cfg(any(feature = "render", feature = "analysis"))]
fn forward_geolocation(geometry: &GridGeometry) -> Option<ForwardAt<'_>> {
    if !has_forward_map(geometry) {
        return None;
    }
    let place = geometry.forward_at();
    Some(match geometry {
        GridGeometry::Lambert(_)
        | GridGeometry::PolarStereo(_)
        | GridGeometry::TransverseMercator(_)
        | GridGeometry::LambertAzimuthal(_) => {
            Box::new(move |i, j| place(i, j).map(|(lat, lon)| (lat, normalize_lon(lon))))
        }
        _ => place,
    })
}

/// Whether a geometry's family has the forward map [`forward_geolocation`]
/// builds, asked without building it (a boxed closure).
///
/// A space view has no forward map for the point operations yet, whatever its
/// extent, so even a sector wholly on the Earth answers `false` (#979); the
/// pixel probe reads its pixels' positions all the same, through
/// `probe_geolocation` (#1676). An unmodeled family has no map at all. Those
/// are the two `false`s. The wildcard is forced:
/// `GridGeometry` is `#[non_exhaustive]`, so a `match` in this crate cannot be
/// exhaustive over it, and a family added there without an arm here reads as
/// "no forward map" rather than failing to compile. That is why
/// `the_geolocatable_table_matches_the_dispatch` walks `GEOLOCATABLE_GRIDS`
/// and asserts each entry really has one.
fn has_forward_map(geometry: &GridGeometry) -> bool {
    match geometry {
        GridGeometry::Lambert(_)
        | GridGeometry::PolarStereo(_)
        | GridGeometry::TransverseMercator(_)
        | GridGeometry::LambertAzimuthal(_)
        | GridGeometry::LatLon(_)
        | GridGeometry::Mercator(_)
        | GridGeometry::RotatedLatLon(_)
        | GridGeometry::Lookup(_) => true,
        // A Gaussian band with no rows to sit on places nothing (#1986). The
        // readers decline such a grid, so this is the answer for one built
        // directly.
        GridGeometry::Gaussian(p) => p.row_placement_refusal().is_none(),
        // `Geostationary` and `Unsupported`, and any family added later.
        _ => false,
    }
}

/// Whether a grid's `ni × nj` is its shape in degrees over its own window
/// `own`: a regular lat/lon or Gaussian grid whose cells are square in
/// degrees ([`cells_are_square`]). Its columns are meridians evenly spaced in
/// longitude and its rows are latitudes (Gaussian rows nearly evenly), and
/// the reduced families reach here as their regular siblings (#2664). A
/// Mercator grid's rows are even in Mercator `y`, not in latitude, and a
/// rotated or projected grid's rows cross latitudes.
///
/// A lat/lon or Gaussian grid whose cells are not square is not its degree
/// shape either, and is drawn in its window's shape as a rotated or projected
/// grid is (#2706). MERRA-2's 576 × 361 cells are 0.625° × 0.5°, so its
/// `ni × nj` is 1.60:1 over a window of 2:1. An octahedral Gaussian grid
/// reaches here as its regular sibling, `4N + 16` columns over `2N` rows, so
/// its cells are `N / (N + 4)` as wide as tall: O32 is 144 × 64, 2.25:1, over
/// a window of 2.05:1.
#[cfg(feature = "render")]
fn array_is_its_degree_shape(geometry: &GridGeometry, own: LonLatBox) -> bool {
    matches!(
        geometry,
        GridGeometry::LatLon(_) | GridGeometry::Gaussian(_)
    ) && cells_are_square(geometry, own)
}

/// Whether a lat/lon or Gaussian grid's cells are square in degrees over its
/// own window `own`, to one part in a thousand ([`cell_width_over_height`]).
///
/// The tolerance is for the corners a file rounds: GRIB1 states them to a
/// millidegree, so a grid 1° across can be off by about that much. A grid
/// whose cells are that close to square draws within 0.1% of its window's
/// shape as a copy. O1280's regular sibling, whose cells are 0.3% narrower
/// than tall, is not square, and is drawn in its window's shape.
///
/// A grid whose cell shape cannot be read, one of a single row or column or
/// with a window of no extent, counts as square: it has no shape to correct,
/// and keeps the `ni × nj` copy it had.
#[cfg(feature = "render")]
fn cells_are_square(geometry: &GridGeometry, own: LonLatBox) -> bool {
    cell_width_over_height(geometry, own).is_none_or(|ratio| (ratio - 1.0).abs() <= 1e-3)
}

/// A lat/lon or Gaussian grid's cell width over its height in degrees, over
/// its own window `own`: `None` for any other family, for a grid of a single
/// row or column, and where the ratio is not finite and positive.
///
/// The width is the step between columns: `own`'s longitude span over the
/// `ni` steps round the circle of a grid that closes on itself, whose window
/// is carried a full turn ([`GridGeometry::render_window`]), or the `ni - 1`
/// between the edge columns of any other. That is the reading the Web
/// Mercator height cap takes (#2703).
///
/// The height of a lat/lon grid is the step between its rows, `own`'s
/// latitude span over `nj - 1`. A Gaussian grid's rows are not evenly spaced,
/// and its first row sits nearer the equator than half a step from the pole,
/// so the step between its edge rows is not its cell: N32's 64 rows span
/// 175.7°, 2.789° a step, where 2N rows share 180°. Its height is the step
/// the `2N` rows of the whole grid share, `90 / N` degrees, so a regular
/// Gaussian grid's `4N` columns are square at every N, and a band cut from
/// one keeps the cell of the grid it was cut from.
#[cfg(feature = "render")]
fn cell_width_over_height(geometry: &GridGeometry, own: LonLatBox) -> Option<f64> {
    let (ni, nj, height) = match geometry {
        GridGeometry::LatLon(p) => (p.ni, p.nj, None),
        GridGeometry::Gaussian(p) => (
            p.ni,
            p.nj,
            (p.n_parallels > 0).then(|| 90.0 / f64::from(p.n_parallels)),
        ),
        _ => return None,
    };
    if ni < 2 || nj < 2 {
        return None;
    }
    let steps_across = if geometry.is_periodic_x() { ni } else { ni - 1 };
    let width = (own.lon_max - own.lon_min) / f64::from(steps_across);
    let height = height.unwrap_or((own.lat_max - own.lat_min) / f64::from(nj - 1));
    Some(width / height).filter(|r| r.is_finite() && *r > 0.0)
}

/// Whether every row of a grid is a circle of latitude, which is what
/// `zonal_mean` averages along: regular lat/lon, Gaussian and Mercator, and
/// the reduced families, which reach here as their regular siblings. A rotated
/// grid's rows cross latitudes, and so do a projected grid's.
fn rows_are_latitude_circles(geometry: &GridGeometry) -> bool {
    matches!(
        geometry,
        GridGeometry::LatLon(_) | GridGeometry::Gaussian(_) | GridGeometry::Mercator(_)
    )
}

/// Whether the grid has two rows and two columns or more, so that a contour or
/// an arrow field has cells to join (#1986).
///
/// A grid with a single row or column places its points and joins none of
/// them to another: the tracer walks the gaps between rows and columns, and
/// there are none, so a contour or an arrow field over it draws nothing. It
/// reaches the display as a NetCDF slice on an axis of length one, a
/// one-row lat/lon message, or a 1 × N lookup grid (an ICON field placed by
/// its CLAT and CLON, #420). The shape the geometry already records is the answer, so no
/// flag is kept beside it, and it holds for every family that knows its
/// dimensions. A family with no dimensions places nothing, and is refused
/// by the gates before this is asked.
fn has_cell_neighbors(geometry: &GridGeometry) -> bool {
    geometry.dims().is_none_or(|(ni, nj)| ni >= 2 && nj >= 2)
}

/// The refusal for a contour or an arrow field over a grid with a single row or
/// column ([`has_cell_neighbors`]), worded from what the operation draws.
#[cfg(any(feature = "render", feature = "analysis"))]
fn require_cell_neighbors(source: &Source<'_>, what: &str) -> Result<(), Error> {
    let geometry = source.placed()?;
    if has_cell_neighbors(geometry) {
        return Ok(());
    }
    Err(no_cells_to_join(what, source.ni, source.nj))
}

/// The refusal for `what` over an `ni × nj` grid with a single row or column,
/// whose cells have no neighbors to join.
#[cfg(any(feature = "render", feature = "analysis"))]
fn no_cells_to_join(what: &str, ni: u32, nj: u32) -> Error {
    Error::unsupported(format!(
        "{what} need a grid with at least two rows and two columns, and this {ni} × {nj} grid \
         has a single row or column, so there is nothing to join"
    ))
}

/// [`require_cell_neighbors`] for a field in grid space, which needs no
/// position: `Session::contours` over an `ni × nj` field (#2083). The tracer
/// walks the gaps between rows and columns, and a single row or column has
/// none, so the lines it would return are always empty.
#[cfg(feature = "analysis")]
pub(crate) fn require_cells_to_join(what: &str, ni: u32, nj: u32) -> Result<(), Error> {
    if ni >= 2 && nj >= 2 {
        return Ok(());
    }
    Err(no_cells_to_join(what, ni, nj))
}

/// The latitude row `j` of a grid reports for a zonal mean: every point on a
/// row shares one, so the first names it. `None` where the forward map places
/// no point there, which refuses the mean (#1986).
fn row_latitude(place: &dyn Fn(u32, u32) -> Option<(f64, f64)>, j: usize) -> Option<f64> {
    place(0, u32::try_from(j).unwrap_or(u32::MAX)).map(|(lat, _)| lat)
}

/// Whether a zonal mean takes this grid: its rows are circles of latitude, and
/// the forward map gives every row a latitude. `zonal_mean` asks the same two
/// things, through [`rows_are_latitude_circles`] and [`row_latitude`], so
/// `GridSupport` cannot answer yes for a grid it then refuses. A grid with
/// no cells, or one whose map places none of a row's points, is refused by the
/// second.
fn zonal_mean_takes(geometry: &GridGeometry) -> bool {
    if !rows_are_latitude_circles(geometry) {
        return false;
    }
    let Some((_, nj)) = geometry.dims() else {
        return false;
    };
    // The rows of these families are placed by a function of the row index
    // that is monotonic in it (or, for Gaussian, by a table that
    // `row_placement_refusal` has vetted), so the first and last row having a
    // latitude is every row having one. Asked through the placement functions
    // themselves, not `forward_at`, which boxes a closure and builds a
    // Gaussian projector's table: this runs on every `Georef` a session builds
    // (#1986).
    let end_rows = |place: &dyn Fn(u32, u32) -> Option<(f64, f64)>| {
        nj >= 1
            && row_latitude(place, 0).is_some()
            && row_latitude(place, nj as usize - 1).is_some()
    };
    match geometry {
        GridGeometry::LatLon(p) => end_rows(&|i, j| fieldglass_core::latlon_point(p, i, j)),
        GridGeometry::Mercator(p) => end_rows(&|i, j| fieldglass_core::mercator_point(p, i, j)),
        GridGeometry::Gaussian(p) => nj >= 1 && p.row_placement_refusal().is_none(),
        // `rows_are_latitude_circles` is true for no other family.
        _ => false,
    }
}

/// Nothing taken: the answer for a message with no grid to ask about, whose
/// cells as stored are no picture either.
impl Default for crate::api::GridSupport {
    fn default() -> Self {
        Self {
            contours: false,
            vectors: false,
            long_csv: false,
            zonal_mean: false,
            bilinear: false,
            source_view: Some(false),
        }
    }
}

impl crate::api::GridSupport {
    /// What this grid takes, from the gates the operations themselves ask
    /// (#945).
    ///
    /// Contours, arrows and the long CSV all need a position for every grid
    /// point, and refuse a grid through one gate (`require_forward_geolocation`):
    /// a family with a forward map, whose own numbers place its points. The
    /// answer here is that gate's two halves asked directly, so the two cannot
    /// disagree. A space view has no forward map yet, whatever its extent, so
    /// even a sector wholly on the Earth is refused (#979); a planar grid on
    /// degenerate constants has one that places nothing. The zonal mean asks
    /// the checks `zonal_mean` makes, whether the rows are circles of latitude
    /// and each has a latitude to report. `bilinear` asks the
    /// rule `warp` applies before it resamples, the geometry's `resampling()`,
    /// for a geometry that places something (#1225); the scan is not asked. (Named, not linked:
    /// the operations are behind `render` and `analysis`, and this is not.)
    ///
    /// Hosts read these from [`Georef::supports`](crate::Georef::supports) and
    /// [`MessageInfo::supports`](crate::MessageInfo::supports). This is public
    /// for a host that answers for a placement it holds without a `Georef`,
    /// such as the addon's slice picker.
    pub fn of(geometry: &GridGeometry) -> Self {
        // The two halves below build no error for a grid that passes. The
        // zonal answer builds the forward map once, and only for a family whose
        // rows are circles of latitude (a Gaussian grid copies its row
        // latitudes), so the cost is one pass over the rows. This runs on every
        // `Georef` a session builds.
        let reprojects = || require_reprojectable(geometry, geometry.label(), None).is_ok();
        let positions = has_forward_map(geometry) && reprojects();
        // Contours and arrows join neighboring cells, which a grid with a
        // single row or column does not have (#1986).
        let joins = positions && has_cell_neighbors(geometry);
        // The warp's own rule, not a list of families: `warp` downgrades
        // bilinear by the geometry's `resampling()` (#445), so a lookup grid
        // draws nearest whatever a host asks (#1225). A template this build
        // does not model never warps, and is answered without formatting the
        // refusal `require_reprojectable` would build for it.
        let bilinear = geometry.resampling() == GridResampling::Any
            && !matches!(
                geometry,
                GridGeometry::Unsupported { .. } | GridGeometry::Unstructured(_)
            )
            && (positions || reprojects());
        // `render` and the `"source"` target paint the cells as stored, which
        // pictures the grid unless it is a list of cells (#2083) or a grid
        // nothing has placed yet, whose one row is the same list (ADR-0019 D7).
        let source_view = !matches!(geometry, GridGeometry::Unstructured(_))
            && geometry
                .dims()
                .is_none_or(|(ni, nj)| !lists_cells(geometry, ni, nj));
        Self {
            contours: joins,
            vectors: joins,
            long_csv: positions,
            zonal_mean: zonal_mean_takes(geometry),
            bilinear,
            source_view: Some(source_view),
        }
    }
}

/// Where column `i` of widened row `j` of a reduced grid sits, if it is the
/// column that holds one of the row's own points — or `None` for a column that
/// repeats one (#244).
///
/// A reduced row `j` stores `PL[j]` points equispaced around the full circle,
/// and `expand_reduced_to_regular` widens it by giving output column `i` the
/// source point `(i·PL[j] + ni/2) / ni mod PL[j]` — the nearest by longitude.
/// So a short row's points are each repeated across several adjacent columns,
/// and a long CSV walking every column exported every repeat as if it were a
/// separate point in the file: 8,192 rows for an N32 reduced Gaussian grid that
/// holds 6,114, with no way to tell the 2,078 copies from the originals.
///
/// This inverts that formula rather than approximating it. Before any wrap the
/// quotient `q = (i·PL[j] + ni/2) / ni` rises monotonically by at most one per
/// column (since `PL[j] ≤ ni`), so every source point `0..PL[j]` is the quotient
/// of some column, and the **first** column reaching it holds its value exactly —
/// the widened cell *is* `row[q]`. That column is emitted, at the longitude the
/// source point has: `λ₀ + q·360/PL[j]`, where `λ₀` is the row's first column.
/// Every later column with the same quotient is a repeat, and the columns whose
/// quotient reaches `PL[j]` are the antimeridian wrap back onto point 0.
#[cfg(feature = "analysis")]
fn reduced_point(
    geo: &ForwardAt<'_>,
    points_per_row: &[u32],
    ni: usize,
    i: usize,
    j: usize,
) -> Option<(f64, f64)> {
    let len = *points_per_row.get(j)? as usize;
    let q = reduced_source_point(i, len, ni)?;
    // Column 0 of every row is the row's first point, so its position gives the
    // row's latitude and the longitude the circle starts from.
    let (lat, lon_first) = geo(0, u32::try_from(j).ok()?)?;
    Some((lat, lon_first + q as f64 * 360.0 / len as f64))
}

/// Which of a reduced row's own points column `i` of its widened raster is the
/// **first** to hold — or `None` for a column that repeats one (#244, #240).
///
/// A row of `len` points widened to `ni` columns gives column `i` the source
/// point `(i·len + ni/2) / ni mod len`: the nearest by longitude, so a short
/// row's points are each repeated across adjacent columns. Before any wrap that
/// quotient rises monotonically by at most one per column (`len ≤ ni`), so every
/// source point is some column's quotient and the first column reaching it holds
/// its value exactly. Later columns with the same quotient are repeats, and the
/// tail whose quotient reaches `len` is the antimeridian wrap onto point 0.
///
/// One rule for every consumer that wants the file's points rather than the
/// widened cells — the long CSV places them, the zonal mean averages them — so
/// the two cannot disagree about which cells are real.
#[cfg(feature = "analysis")]
fn reduced_source_point(i: usize, len: usize, ni: usize) -> Option<usize> {
    if len == 0 || ni == 0 {
        return None;
    }
    let point = |col: usize| (col * len + ni / 2) / ni;
    let q = point(i);
    if q >= len {
        return None;
    }
    if i > 0 && point(i - 1) == q {
        return None;
    }
    Some(q)
}

/// The forward map, or the caller's own refusal for a family that has none.
///
/// `unsupported` supplies the message given the family name — so the shared gate
/// reads "contours not yet supported…" for the contour path and points long-CSV
/// callers at the Matrix layout, instead of one feature's hard-coded wording
/// leaking into the others (#337). `declined` is what the caller loses when the
/// grid is of a family this build supports and its numbers built no geometry,
/// which [`declined_detail`] says instead: the `unsupported` wording would name
/// the family as unsupported and then list it among those that are (#843).
#[cfg(any(feature = "render", feature = "analysis"))]
fn require_forward_geolocation<'a>(
    source: &'a Source<'_>,
    unsupported: impl Fn(&str) -> String,
    declined: &str,
) -> Result<ForwardAt<'a>, Error> {
    let geometry = source.placed()?;
    let map = forward_geolocation(geometry).ok_or_else(|| {
        Error::unsupported(match geometry.declined_family() {
            Some(family) => declined_detail(family, source.points_per_row, declined),
            None => unsupported(source.refused_as()),
        })
    })?;
    // The family gate first, the grid's own constants second, and the order is
    // load-bearing: a space view is refused for what its *family* cannot do
    // whatever its numbers say, so it must not be told instead that its
    // parameters are degenerate. Only a family that has a map at all gets asked
    // whether this grid's projection resolves.
    //
    // Without this the refusal would be silent rather than absent: every point
    // of an unplaceable planar grid comes back `None` from the map above, so a
    // contour pass would draw nothing and a long CSV would write a header and
    // no rows, with nothing said about why (#603, #610).
    require_reprojectable(geometry, source.refused_as(), source.points_per_row)?;
    Ok(map)
}

/// `(lat, lon)` of a fractional grid position, bilinearly interpolated from the
/// four surrounding integer grid points via `forward`. A contour vertex sits on
/// a cell edge (one integer coordinate, one fractional), for which the bilinear
/// collapses to a linear interpolation along that edge. Longitudes come from the
/// forward map in the grid's own frame, which is monotonic within a cell for
/// the corner-pinned families. Where it is not — a rotated or planar grid whose
/// own ±180° cut runs through the cell — the corners are pulled onto a common
/// turn first; see [`cell_crosses_lon_cut`].
#[cfg(feature = "analysis")]
fn forward_bilinear(
    forward: &dyn Fn(u32, u32) -> Option<(f64, f64)>,
    ni: u32,
    nj: u32,
    fi: f64,
    fj: f64,
    periodic_i: bool,
) -> Option<(f64, f64)> {
    if ni < 2 || nj < 2 {
        return None;
    }
    // On a periodic grid a seam vertex sits in `(ni - 1, ni)`: its west corner
    // is the last column and its east corner is column 0 again. Saturating `i0`
    // at `ni - 2` the way a bounded grid does would drag both corners back onto
    // the last two columns, collapsing the whole seam cell onto the last column.
    let seam = periodic_i && fi > (ni - 1) as f64;
    let (i0, i1) = if seam {
        (ni - 1, 0)
    } else {
        let i0 = (fi.floor().max(0.0) as u32).min(ni - 2);
        (i0, i0 + 1)
    };
    let j0 = (fj.floor().max(0.0) as u32).min(nj - 2);
    let fx = (fi - i0 as f64).clamp(0.0, 1.0);
    let fy = (fj - j0 as f64).clamp(0.0, 1.0);
    let a = forward(i0, j0)?;
    let mut b = forward(i1, j0)?;
    let mut c = forward(i0, j0 + 1)?;
    let mut d = forward(i1, j0 + 1)?;
    // Either branch below leaves a corner longitude outside [-180, 180), so
    // remember whether one ran and normalize only then.
    let mut unwrapped = seam;
    if seam {
        // Column 0 lies one full turn east of the last column, not `east_span`
        // degrees west of it. Without the +360 the interpolation sweeps
        // backwards across the entire map and the "seam" segment is drawn as a
        // streak from one rim to the other.
        b.1 = unwrap_east_of(a.1, b.1);
        d.1 = unwrap_east_of(c.1, d.1);
    } else if cell_crosses_lon_cut([a.1, b.1, c.1, d.1]) {
        // The forward map's own ±180° cut runs through this cell: one corner
        // reads +179.9 and its neighbor a few kilometres away reads -179.9. A
        // vertex interpolated between them lands near 0°, drawing the same
        // rim-to-rim streak the seam branch exists to prevent. Planar grids meet
        // this on any Pacific-crossing domain (the CMC polar grid's top row runs
        // straight across the antimeridian); pull the other three corners onto
        // whichever turn is nearest `a` and the cell is contiguous again.
        b.1 = unwrap_near(a.1, b.1);
        c.1 = unwrap_near(a.1, c.1);
        d.1 = unwrap_near(a.1, d.1);
        unwrapped = true;
    }
    let bilerp = |va: f64, vb: f64, vc: f64, vd: f64| {
        let top = va + (vb - va) * fx;
        let bot = vc + (vd - vc) * fx;
        top + (bot - top) * fy
    };
    let lat = bilerp(a.0, b.0, c.0, d.0);
    let lon = bilerp(a.1, b.1, c.1, d.1);
    // Only an unwrapped cell can push a longitude past ±180 (the branches above
    // deliberately move a corner a whole turn), so normalize just those. Every
    // other vertex keeps the exact value it had before, which leaves the
    // overwhelmingly common path bit-for-bit unchanged.
    Some((lat, if unwrapped { normalize_lon(lon) } else { lon }))
}

/// Whether a grid cell's four corner longitudes straddle the ±180° cut.
///
/// No real grid cell spans half the globe, so a corner spread wider than 180°
/// is the cut running through the cell, not geometry — the giveaway that the
/// corners sit on different turns and must be unwrapped before interpolating.
/// (The one grid whose cell genuinely reaches that far is a polar one at the
/// pole itself, where longitude is degenerate anyway and the nearest-turn
/// unwrap still keeps the vertex beside its corners.)
#[cfg(feature = "analysis")]
fn cell_crosses_lon_cut(lons: [f64; 4]) -> bool {
    let (min, max) = lons
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &l| {
            (lo.min(l), hi.max(l))
        });
    max - min > 180.0
}

/// `lon` moved onto whichever turn sits nearest `from` — i.e. `from + delta`
/// where `delta ∈ [-180, 180)`. The two-sided counterpart of
/// [`unwrap_east_of`], for a cut that a cell straddles in either direction.
#[cfg(feature = "analysis")]
fn unwrap_near(from: f64, lon: f64) -> f64 {
    from + normalize_lon(lon - from)
}

/// `lon` expressed as the first value east of `from` — i.e. `from + delta`
/// where `delta ∈ [0, 360)`. Interpolating from the last column to column 0
/// across the seam needs the eastern corner to read (say) 360.0 rather than
/// 0.0, so the sweep is the quarter-degree gap and not 359.75° the wrong way.
#[cfg(feature = "analysis")]
fn unwrap_east_of(from: f64, lon: f64) -> f64 {
    from + (lon - from).rem_euclid(360.0)
}

// ---------------------------------------------------------------------------
// Contours
// ---------------------------------------------------------------------------

/// The most levels a manual contour interval may draw (#1484). An interval
/// that would draw more is refused, not cut short: drawing the first levels
/// alone covered only the low end of the range, with nothing to say so.
#[cfg(all(feature = "render", feature = "analysis"))]
const MAX_INTERVAL_LEVELS: usize = 2000;

/// Contour levels at every multiple of `step` strictly inside `(min, max)`. The
/// manual-interval override.
///
/// # Errors
///
/// [`Error::InvalidOption`] naming the interval and the level count when it
/// would draw more than [`MAX_INTERVAL_LEVELS`] levels.
#[cfg(all(feature = "render", feature = "analysis"))]
fn levels_by_interval(min: f64, max: f64, step: f64) -> Result<Vec<f64>, Error> {
    if step <= 0.0 || !step.is_finite() || min >= max {
        return Ok(Vec::new());
    }
    // The count of multiples strictly inside the range, worked out before
    // the walk: a step so small that `min / step` overflows would otherwise
    // start the walk at infinity and answer no levels at all, in silence.
    // Rounding can put it one off the walk near the cap, so it refuses only
    // far past the cap; the walk below decides the cap itself exactly.
    let count = (max / step).ceil() - (min / step).floor() - 1.0;
    let refuse = |count: f64| {
        let count = if !count.is_finite() {
            "too many".to_string()
        } else if count < 1e15 {
            format!("{count:.0}")
        } else {
            format!("{count:.1e}")
        };
        // Written as the count is: a tiny or huge step in full would run to
        // hundreds of digits on the status line.
        let step = if (1e-4..=1e15).contains(&step) {
            format!("{step}")
        } else {
            format!("{step:e}")
        };
        Error::invalid_option(format!(
            "contour interval {step} would draw {count} levels, more than the \
             {MAX_INTERVAL_LEVELS} allowed; choose a wider interval"
        ))
    };
    if count.is_nan() || count > (2 * MAX_INTERVAL_LEVELS) as f64 {
        return Err(refuse(count));
    }
    let start = (min / step).ceil() * step;
    let mut levels = Vec::new();
    let mut k = 0i64;
    loop {
        let v = start + k as f64 * step;
        k += 1;
        if v <= min {
            continue;
        }
        if v >= max {
            break;
        }
        if levels.len() == MAX_INTERVAL_LEVELS {
            // Past the cap, by at most the early threshold: the count is
            // close enough to say, and at least one more than the cap.
            return Err(refuse(count.max((MAX_INTERVAL_LEVELS + 1) as f64)));
        }
        levels.push(v);
    }
    Ok(levels)
}

/// The forward map a contour pass places its vertices with, or the refusal for
/// a grid it cannot place.
///
/// One gate for both outputs that place contours: the Node addon's
/// `contour_polylines` and the browser's `Session::contours_lonlat` (#1750),
/// so a grid one refuses the other refuses in the same words. It is the gate
/// `GridSupport::contours` reports (see [`crate::api::GridSupport::of`]).
#[cfg(feature = "analysis")]
pub(crate) fn contour_forward_map<'a>(source: &'a Source<'_>) -> Result<ForwardAt<'a>, Error> {
    let map = require_forward_geolocation(
        source,
        |gt| {
            format!(
                "contours not yet supported for grid type {gt:?} (only {} for now)",
                geolocatable_families()
            )
        },
        "its contours have no position on a map",
    )?;
    require_cell_neighbors(source, "contours")?;
    Ok(map)
}

/// A traced segment's two ends as `(lat, lon)`, or `None` when either has no
/// position, in which case the segment is dropped rather than the contour.
///
/// Each end goes through [`forward_bilinear`], with `periodic_i` the grid's
/// [`GridGeometry::contour_seam_wraps`]: the answer that let the tracer march
/// the seam cell is the one that interpolates across it.
#[cfg(feature = "analysis")]
fn geolocate_segment(
    forward: &dyn Fn(u32, u32) -> Option<(f64, f64)>,
    ni: u32,
    nj: u32,
    seg: &[(f64, f64); 2],
    periodic_i: bool,
) -> Option<[(f64, f64); 2]> {
    let a = forward_bilinear(forward, ni, nj, seg[0].0, seg[0].1, periodic_i)?;
    let b = forward_bilinear(forward, ni, nj, seg[1].0, seg[1].1, periodic_i)?;
    Some([a, b])
}

/// Traced isolines placed on the Earth, as `[lon0, lat0, lon1, lat1]` per
/// segment (#1750). What `Session::contours_lonlat` returns; the grid-space
/// tracing is the caller's, so the levels and the seam march are exactly the
/// ones `Session::contours` uses.
///
/// `forward` is [`contour_forward_map`]'s, so a grid with no position on a map
/// was refused before anything was traced, in the words the Node addon's
/// contours use. Every vertex is placed the way `contour_polylines` places
/// it before projecting, through [`geolocate_segment`]. Longitudes then come
/// back in `[-180, 180]`, and a segment that crosses the ±180° meridian is cut
/// there into one piece per side; see [`cut_at_antimeridian`].
#[cfg(feature = "analysis")]
pub(crate) fn lonlat_isolines(
    forward: &dyn Fn(u32, u32) -> Option<(f64, f64)>,
    (ni, nj): (u32, u32),
    traced: Vec<fieldglass_core::ContourLevel>,
    periodic_i: bool,
) -> Vec<crate::api::LonLatIsoline> {
    traced
        .into_iter()
        .map(|level| {
            let mut segments = Vec::with_capacity(level.segments.len());
            for seg in &level.segments {
                if let Some(ends) = geolocate_segment(forward, ni, nj, seg, periodic_i) {
                    cut_at_antimeridian(ends, &mut segments);
                }
            }
            crate::api::LonLatIsoline {
                value: level.level,
                segments,
            }
        })
        .collect()
}

/// Push one placed segment as `[lon0, lat0, lon1, lat1]`, its longitudes in
/// `[-180, 180]`, cut at the ±180° meridian when it crosses it (#1750).
///
/// A segment never spans half the globe (it lies inside one grid cell), so
/// ends more than 180° apart in longitude are the two sides of the meridian,
/// and the segment runs the short way across it. It comes back as two
/// segments, each ending on the meridian at the same latitude, one at `+180`
/// and one at `-180`: once per side, as the Node addon's source view carries a
/// line across its wrapped edge, and as RFC 7946 §3.1.9 asks of a GeoJSON
/// line. The latitude there is linear in longitude along the segment, the
/// interpolation [`forward_bilinear`] placed the ends with.
///
/// An end exactly on the meridian takes the sign of its partner's side, so a
/// segment that only touches it stays one segment, with no zero-length piece.
#[cfg(feature = "analysis")]
fn cut_at_antimeridian(ends: [(f64, f64); 2], out: &mut Vec<[f64; 4]>) {
    let [(lat0, lon0), (lat1, lon1)] = ends;
    let (mut lon0, mut lon1) = (normalize_lon(lon0), normalize_lon(lon1));
    // `normalize_lon` folds +180 onto -180, so only -180 needs a side.
    if lon0 == -180.0 && lon1 > 0.0 {
        lon0 = 180.0;
    }
    if lon1 == -180.0 && lon0 > 0.0 {
        lon1 = 180.0;
    }
    if (lon1 - lon0).abs() <= 180.0 {
        out.push([lon0, lat0, lon1, lat1]);
        return;
    }
    // The meridian on `lon0`'s side, and `lon1` moved a turn onto that side.
    let edge = if lon0 > 0.0 { 180.0 } else { -180.0 };
    let far = lon1 + 2.0 * edge;
    let t = (edge - lon0) / (far - lon0);
    let lat = lat0 + t * (lat1 - lat0);
    out.push([lon0, lat0, edge, lat]);
    out.push([-edge, lat, lon1, lat1]);
}

/// Extract contour isolines from a decoded field and project them onto the same
/// raster the render and the overlay use, returning pixel-space runs (#238).
/// Levels come from `interval` (a manual spacing) when given and positive, else
/// from [`nice_levels`] over the used range. The grid-space isolines are
/// geolocated through the family's forward map and then run through
/// [`overlay_polylines`], so they land on every target projection with the same
/// visibility and seam handling as the coastlines. On the source view of a
/// lookup grid (any grid whose resampling is nearest-only; today only CF 2-D
/// coordinate variables in NetCDF and Zarr build one) the isolines are drawn
/// at their fractional grid positions instead, since the
/// way back from `(lat, lon)` there is the nearest whole cell (#1447). A
/// segment whose ends have no position is still dropped, as on every target.
///
/// # Errors
///
/// A range the render refuses, refused with the same error; an `interval`
/// that would draw more than 2000 levels over the range (a limit that may
/// rise in a later release, never fall), as [`Error::InvalidOption`] naming
/// the interval and the count (#1484); a
/// grid with no position on a map; and [`Error::Unsupported`] for a grid with a
/// single row or column, which has no cells to join (#1986).
#[cfg(all(feature = "render", feature = "analysis"))]
pub fn contour_polylines(
    source: &Source<'_>,
    values: &[Option<f64>],
    options: &RenderOptions,
    interval: Option<f64>,
) -> Result<ProjectedPolylines, Error> {
    contours_through(None, source, values, options, interval)
}

/// [`contour_polylines`], onto the target `memo` keeps when there is one.
#[cfg(all(feature = "render", feature = "analysis"))]
fn contours_through(
    memo: KeptBy<'_>,
    source: &Source<'_>,
    values: &[Option<f64>],
    options: &RenderOptions,
    interval: Option<f64>,
) -> Result<ProjectedPolylines, Error> {
    let forward = contour_forward_map(source)?;
    let (ni, nj) = (source.ni, source.nj);

    // Levels span the range the image is painted over, chosen by the same rule
    // and over the same whole field, so contours line up with the colors
    // under a window too (#880 item 6, #1155). A field with no present cell
    // has no range and no isoline, so it answers no runs rather than levels
    // over a range made up for it (#871); a range the render refuses, this
    // refuses with the same error.
    let resolved = ResolvedOptions::parse(options)?;
    let range = crate::color_range(
        min_max_ignoring_mask(values.iter().copied()),
        resolved.range_min,
        resolved.range_max,
        resolved.range_center,
        resolved.scale,
    )?;
    let Some((used_min, used_max)) = range.used() else {
        return Ok(ProjectedPolylines::default());
    };
    let levels = match interval {
        Some(step) if step > 0.0 => levels_by_interval(used_min, used_max, step)?,
        _ => nice_levels(used_min, used_max, crate::AUTO_CONTOUR_LEVELS),
    };

    // Each contour segment becomes a two-vertex ring in `(lat, lon)` order (what
    // `project_polylines` consumes); a vertex that can't be geolocated drops its
    // segment rather than the whole contour.
    //
    // `periodic_x` is the wrong question here and `contour_seam_wraps` is the
    // right one: the tracer may only unwrap the seam where geographic longitude
    // advances uniformly eastward with `i`, which a rotated grid's rows — small
    // circles — do not (#571).
    let periodic_i = source.placed()?.contour_seam_wraps();
    let contours = if periodic_i {
        contour_segments_global(values, ni as usize, nj as usize, &levels)
    } else {
        contour_segments(values, ni as usize, nj as usize, &levels)
    };
    // A canceled march stops partway (#1527).
    fieldglass_core::cancel::check()?;
    // The source view of a lookup grid takes the traced vertices as they are.
    // They are already its pixels, and the way back from `(lat, lon)` there is
    // the nearest cell, which would put every vertex on a whole cell center and
    // draw each contour as a staircase (#1447). A formula grid's inverse gives
    // the fractional index back, so it keeps the one path every target shares.
    let geometry = source.placed()?;
    let on_lookup_source = matches!(resolved.target, TargetKind::Source)
        && geometry.resampling() == GridResampling::NearestOnly;
    if on_lookup_source {
        // The refusals `with_overlay_map` makes for every other overlay.
        require_reprojectable(geometry, source.refused_as(), source.points_per_row)?;
    }
    let raster = source_raster(source, &resolved);

    let mut latlon: Vec<f64> = Vec::new();
    let mut ring_lengths: Vec<u32> = Vec::new();
    let mut pixels = ProjectedPolylines::default();
    for level in &contours {
        for seg in &level.segments {
            let Some([(lat0, lon0), (lat1, lon1)]) =
                geolocate_segment(forward.as_ref(), ni, nj, seg, periodic_i)
            else {
                continue;
            };
            if on_lookup_source {
                // Drawn as `project_polylines` draws a source-view vertex:
                // rows flipped, in the middle of its cell (#1464).
                let (a, b) = (raster.drawn(seg[0]), raster.drawn(seg[1]));
                let run = [a.0, a.1, b.0, b.1];
                pixels.push_visible(&run, raster.width, raster.height);
            } else {
                latlon.extend_from_slice(&[lat0, lon0, lat1, lon1]);
                ring_lengths.push(2);
            }
        }
    }
    if on_lookup_source {
        return Ok(pixels);
    }

    overlay_through(memo, source, options, &latlon, &ring_lengths)
}

// ---------------------------------------------------------------------------
// Vector arrows
// ---------------------------------------------------------------------------

/// How to draw a vector field: which cells get an arrow, how long the arrows
/// are, and which way the components point (#241).
///
/// A key this does not take is refused, not ignored (#1075): the
/// `gridRelative` boolean that `componentFrame` replaced, read as nothing,
/// would draw a grid-relative pair as east and north.
#[cfg(feature = "render")]
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub struct VectorOptions {
    /// Draw an arrow every `spacing` grid cells, in both directions. `None` and
    /// `0` mean "about 24 arrows across the grid", which reads at any size.
    #[serde(default)]
    pub spacing: Option<u32>,
    /// **Do the components run along the grid's axes, or east and north?**
    ///
    /// GRIB says so in its resolution flags, and the common projected files —
    /// HRRR, NAM — say the grid's axes. Drawn as if they were east and north, a
    /// grid-relative pair points wrong by the grid's convergence angle: up to
    /// tens of degrees away from the projection's central meridian. A
    /// grid-relative pair is rotated through the grid's own north, per cell.
    /// Left out or `null`, earth-relative. An unknown name is refused with the
    /// nearest one suggested.
    ///
    /// **One frame for both components.** GRIB states it per message, so a
    /// caller pairing two messages must check they agree before setting it: a
    /// grid-relative u with an earth-relative v lines up cell for cell and
    /// would be drawn at the wrong bearing everywhere.
    /// [`component_frame`](crate::component_frame) refuses such a pair and
    /// resolves this from the frames the two messages state (#805).
    #[serde(default, deserialize_with = "crate::vocabulary::named_or_default")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<crate::ComponentFrame>"))]
    pub component_frame: crate::ComponentFrame,
    /// The speed the longest arrow stands for.
    ///
    /// `None` takes the fastest cell **the arrow spacing samples**, so the plot
    /// fills itself at any spacing — which also means a sparser spacing can
    /// report a slower reference, having skipped the fastest cell. State one to
    /// hold the scale still across two renders a user is comparing.
    #[serde(default)]
    pub reference_speed: Option<f64>,
}

#[cfg(feature = "render")]
impl VectorOptions {
    /// The defaults: an automatic spacing, earth-relative components, and a
    /// scale from the field's own fastest cell.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(feature = "render")]
crate::vocabulary::with_setters!(VectorOptions {
    Some spacing: u32 => with_spacing,
    Set component_frame: crate::ComponentFrame => with_component_frame,
    Some reference_speed: f64 => with_reference_speed,
});

/// Roughly how many arrows the automatic spacing puts across the grid's long
/// edge. Dense enough to show a flow pattern, sparse enough that the arrows do
/// not overlap at the size a panel draws.
#[cfg(feature = "render")]
const ARROWS_ACROSS: u32 = 24;

/// Vertices in one arrow's run: tail, tip, barb, tip again, the other barb.
#[cfg(feature = "render")]
pub const ARROW_VERTICES: u32 = 5;

/// The head's barbs, as a fraction of the shaft and an angle from it.
#[cfg(feature = "render")]
const HEAD_FRACTION: f64 = 0.32;
#[cfg(feature = "render")]
const HEAD_ANGLE_DEG: f64 = 155.0;

/// The longest a full-length arrow is drawn, as a share of the raster's
/// shorter side (#1168). A full-length arrow is the spacing between arrows on
/// screen, which a zoom spreads without limit: 0.01° into a 2.5° grid at the
/// automatic spacing, it was some 1,500 map widths, drawn as a headless line
/// across the map, with a key too long to fit. Capped, it stays on the map
/// with its head, as matplotlib's quiver keeps its arrows a share of the axes'
/// width whatever the data's scale. A quarter leaves the whole-map views of
/// the automatic spacing untouched: there a full-length arrow is about a
/// twelfth of the shorter side on every target (0.066 to 0.086 on the GFS
/// fixture), so the cap first holds at about three times that spacing, or
/// two clicks of the panel's zoom in. Web Mercator's whole world is a square
/// raster (#2664), so there it is about a twentieth (0.047), further still
/// from the cap.
#[cfg(feature = "render")]
const MAX_FULL_ARROW_SHARE: f64 = 0.25;

/// How near a pole, in degrees of latitude, a cell must be for no arrow to be
/// drawn from it. A pole row's latitude comes back as exactly ±90 from a
/// regular grid and to within about 1e-13° through a rotation, so this only
/// has to absorb rounding: the nearest real row of any grid is far further off.
#[cfg(feature = "render")]
const POLE_TOLERANCE_DEG: f64 = 1e-6;

/// How close, in metres, two neighboring cells of one row must be to be the
/// same point: the row has collapsed onto a pole of the grid's own frame.
#[cfg(feature = "render")]
const COLLAPSED_ROW_M: f64 = 1e-3;

/// Whether the cell at `(i, j)` is somewhere the components have no single
/// direction to draw (#1045).
///
/// **At a geographic pole**, east and north are undefined. GRIB resolves u and
/// v "relative to easterly and northerly directions" (WMO Code table 3.3,
/// bit 5), so a writer has to pick a frame per cell, and NCEP's GFS gives each
/// cell of a pole row the one wind along its own meridian: the values turn
/// with longitude while the wind does not. A bearing measured from north also
/// means nothing there, and [`destination`] sends every arrow down the cell's
/// own meridian whatever its bearing. So each sampled cell of a pole row drew
/// a different arrow from one point, smearing along a map's top and bottom
/// edges and fanning out in a polar view. No arrow is drawn from such a cell:
/// the row is one point, and picking one cell's frame to draw it in would be a
/// convention GRIB does not state.
///
/// **At a pole of the grid's own frame** — a rotated grid whose rows reach its
/// rotated pole — grid-relative components are measured along axes that turn
/// with the column in the same way. That row is one point too, which is how it
/// is found: the cell and its neighbor along the row coincide. Earth-relative
/// components there are a real east and north, so only a grid-relative pair is
/// skipped on this test; a curvilinear grid whose coordinates repeat is not
/// thinned by it. On a lookup grid's source view such a cell has no direction
/// in grid space either, and [`grid_frame`] leaves it out the same way, before
/// anything is measured (#1456).
#[cfg(feature = "render")]
fn no_direction_at(
    at: impl Fn(usize, usize) -> Option<(f64, f64)>,
    (i, j): (usize, usize),
    ni: usize,
    frame: crate::ComponentFrame,
) -> bool {
    let Some(here) = at(i, j) else {
        return false;
    };
    if here.0.abs() >= 90.0 - POLE_TOLERANCE_DEG {
        return true;
    }
    if !frame.is_grid_relative() {
        return false;
    }
    let beside = if i + 1 < ni {
        i + 1
    } else {
        i.saturating_sub(1)
    };
    beside != i
        && at(beside, j).is_some_and(|there| distance_between(here, there) < COLLAPSED_ROW_M)
}

/// The point `distance` metres from `(lat, lon)` along `bearing` (radians,
/// clockwise from north), on a sphere. The standard great-circle destination:
/// an arrow's direction on screen is a short step along its bearing, projected,
/// so that *the projection* turns it, rather than each target needing its own
/// rotation.
#[cfg(feature = "render")]
fn destination(lat: f64, lon: f64, bearing: f64, distance: f64) -> (f64, f64) {
    let angular = distance / DEFAULT_EARTH_RADIUS_M;
    let (lat1, lon1) = (lat.to_radians(), lon.to_radians());
    let (sin_lat1, cos_lat1) = lat1.sin_cos();
    let (sin_d, cos_d) = angular.sin_cos();
    let lat2 = (sin_lat1 * cos_d + cos_lat1 * sin_d * bearing.cos()).asin();
    let lon2 = lon1 + (bearing.sin() * sin_d * cos_lat1).atan2(cos_d - sin_lat1 * lat2.sin());
    (lat2.to_degrees(), lon2.to_degrees())
}

/// The initial bearing from one point to another (radians, clockwise from
/// north), or `None` when the two coincide.
#[cfg(feature = "render")]
fn bearing_between(from: (f64, f64), to: (f64, f64)) -> Option<f64> {
    let (lat1, lon1) = (from.0.to_radians(), from.1.to_radians());
    let (lat2, lon2) = (to.0.to_radians(), to.1.to_radians());
    let d_lon = lon2 - lon1;
    let y = d_lon.sin() * lat2.cos();
    let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * d_lon.cos();
    (y != 0.0 || x != 0.0).then(|| y.atan2(x))
}

/// Great-circle distance between two points, in metres.
#[cfg(feature = "render")]
fn distance_between(from: (f64, f64), to: (f64, f64)) -> f64 {
    let (lat1, lat2) = (from.0.to_radians(), to.0.to_radians());
    let d_lat = lat2 - lat1;
    let d_lon = (to.1 - from.1).to_radians();
    let h = (d_lat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (d_lon / 2.0).sin().powi(2);
    2.0 * DEFAULT_EARTH_RADIUS_M * h.sqrt().clamp(0.0, 1.0).asin()
}

/// Arrows for a vector field, and the speed the longest one stands for (#241).
///
/// Rust vocabulary rather than a wire type: it wraps `core`'s own
/// [`ProjectedPolylines`], which a host converts on its way out — the napi
/// binding hands back the same `{ xy, segLengths }` shape the coastlines and
/// contours come in, plus this scale.
#[cfg(feature = "render")]
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct VectorArrows {
    /// Pixel-space runs, five vertices per arrow — see [`vector_polylines`].
    pub runs: ProjectedPolylines,
    /// The speed a full-length arrow stands for, in the components' own units:
    /// what a legend puts beside its reference arrow. The fastest cell the
    /// arrow spacing samples, whether or not that cell lands on the raster, so
    /// a zoomed-in view keeps the scale of the whole grid; a pole cell and a
    /// cell with no direction are left out (#1045). Or
    /// [`VectorOptions::reference_speed`] when the caller pinned one. `None`
    /// when no arrow survives onto the raster, so a legend has no scale to show
    /// and none is made up for it (#871).
    pub reference_speed: Option<f64>,
    /// How long a full-length arrow is on this raster, in the same pixel space
    /// as [`runs`](Self::runs): the length a key draws beside
    /// [`reference_speed`](Self::reference_speed) (#1046).
    ///
    /// Arrows are drawn on screen at one length per speed (#1159), so this is
    /// the length of *every* arrow at the reference speed, anywhere on the
    /// map, and each slower arrow is its speed's share of it. It is the
    /// spacing between arrows as drawn: the median, over the sampled cells on
    /// the raster, of the side of the square each cell's steps to its next
    /// sampled neighbors span on screen. So a full-speed arrow reaches about
    /// as far as its neighbor's tail, as it did when arrows were measured on
    /// the Earth, and a sparser spacing, a zoom or a projection that spreads
    /// the cells lengthens every arrow and the key together, up to a quarter
    /// of the raster's shorter side (#1168): past that, a zoom spreads the
    /// arrows apart without lengthening them, so they stay on the map with
    /// their heads. `None` when no arrow is drawn.
    pub reference_length: Option<f64>,
    /// The frame the components were read in,
    /// [`VectorOptions::component_frame`]: what a host says beside arrows it
    /// rotated to true north (#1048). Set whether or not an arrow is drawn, so
    /// a calm or all-missing step of a grid-relative pair still says so (#2200).
    pub component_frame: crate::ComponentFrame,
}

#[cfg(feature = "render")]
impl Default for VectorArrows {
    /// Nothing drawn: an empty set of runs and no scale.
    fn default() -> Self {
        Self {
            runs: ProjectedPolylines::default(),
            reference_speed: None,
            reference_length: None,
            component_frame: crate::ComponentFrame::default(),
        }
    }
}

/// Arrows for a vector field, projected onto the same raster the render and the
/// overlays use (#241).
///
/// `u` and `v` are two decoded fields — eastward and northward components, or
/// the grid's own x and y under [`VectorOptions::component_frame`] — each with
/// its own [`Source`]. Cell `k` of one is paired with cell `k` of the other, so
/// the two must line up cell for cell, and they are checked with the same gate
/// that combining two fields uses (`aligned`, #793). A cell missing in either
/// is skipped, and so is a cell at a pole: a global grid's pole row is one
/// point whose components turn with the column, and has no east or north to
/// draw them along (#1045). The arrows are drawn on `u`'s placement.
///
/// **Each arrow points the way the flow runs on the map, and is drawn on
/// screen at one length per speed** (#1159), the convention matplotlib's and
/// cartopy's quiver use. Its direction is a short geographic step from the cell
/// along the flow's own bearing, projected, so the target projection turns it
/// the same way it turns every other line: a target that turns the map — an
/// orthographic globe, a polar stereographic — turns the arrows with it, and
/// nothing here knows which projection is in use. Its shaft and head are then
/// drawn straight in pixels from the cell's own pixel, the shaft
/// `speed / reference speed` of [`VectorArrows::reference_length`] long. So two
/// equal speeds are equal lengths anywhere on any map, where an arrow drawn as
/// a geographic segment (as before #1159) was stretched with the map: twice as
/// long at lat 60 as on the equator of an equirectangular one.
///
/// Each arrow is **one run of five vertices** — tail, tip, one barb, back to the
/// tip, the other barb — so that stroking it draws the whole arrow in a single
/// path and a host can still tell one arrow from the next. An arrow is never
/// split: one at the map's seam or a globe's limb runs off the edge, as an
/// arrow on paper would, and one whose cell is off the map (the far side of a
/// globe) is not drawn. Runs wholly outside the raster and its one-raster
/// margin are dropped, as overlay runs are. The runs are pixel-space, for the
/// same canvas the coastlines use.
///
/// # Errors
///
/// [`Error::Unsupported`] when the two sources do not line up, naming the
/// property that differs as a refused combine does, and for a grid with no
/// forward geolocation (the refusal names the families that have one, as the
/// contour and CSV paths do), and for a grid with a single row or column,
/// which has no cells to join (#1986). Also the reprojection refusals
/// [`overlay_polylines`] reports, and [`Error::InvalidOption`] when a value
/// array is not the size its source states.
#[cfg(feature = "render")]
pub fn vector_polylines(
    u_source: &Source<'_>,
    u: &[Option<f64>],
    v_source: &Source<'_>,
    v: &[Option<f64>],
    options: &RenderOptions,
    vectors: &VectorOptions,
) -> Result<VectorArrows, Error> {
    vectors_through(None, (u_source, u), (v_source, v), options, vectors)
}

/// [`vector_polylines`], onto the target `memo` keeps when there is one.
#[cfg(feature = "render")]
fn vectors_through(
    memo: KeptBy<'_>,
    (u_source, u): (&Source<'_>, &[Option<f64>]),
    (v_source, v): (&Source<'_>, &[Option<f64>]),
    options: &RenderOptions,
    vectors: &VectorOptions,
) -> Result<VectorArrows, Error> {
    let forward = arrow_refusals((u_source, u), (v_source, v))?;
    let source = u_source;
    let (ni, nj) = (source.ni, source.nj);
    // Nothing drawn, in the frame the components were read in: a host says
    // that frame beside the row whether or not an arrow lands (#2200).
    let nothing = || VectorArrows {
        component_frame: vectors.component_frame,
        ..VectorArrows::default()
    };
    if ni < 2 || nj < 2 {
        return Ok(nothing());
    }

    // One arrow every `step` cells. The automatic choice keeps the count the
    // same whatever the grid's resolution, which is what makes a 0.25° global
    // field and a 3 km regional one both readable.
    let step = arrow_step(ni, nj, vectors.spacing);

    // The scale: the fastest sampled cell sets the longest arrow, unless the
    // caller pinned a reference speed so two renders compare.
    let speed_at = |index: usize| match (u[index], v[index]) {
        (Some(u), Some(v)) if u.is_finite() && v.is_finite() => Some(u.hypot(v)),
        _ => None,
    };
    let at = |i: usize, j: usize| forward(i as u32, j as u32);

    // The source view of a lookup grid paints cell `(i, j)` at pixel `(i, j)`,
    // but its way back from `(lat, lon)` is the nearest whole cell. A short
    // step along the bearing does not move there, and a long one lands on a
    // whole cell, so a direction read through it is the angle between two
    // whole-cell offsets: one of a few directions, tens of degrees off at a
    // spacing of one (#1456). There an arrow is placed in grid space instead,
    // its tail on its cell's own pixel and its direction from the grid's
    // local shape ([`grid_frame`]). A formula grid's inverse gives the
    // fractional index back, so it keeps the path every target shares. An
    // option or placement this cannot read is refused by `with_overlay_map`,
    // below, in the order it always was.
    let lookup_source = ResolvedOptions::parse(options)
        .is_ok_and(|resolved| matches!(resolved.target, TargetKind::Source))
        && source
            .placed()
            .is_ok_and(|geometry| geometry.resampling() == GridResampling::NearestOnly);
    let dims = (ni as usize, nj as usize);

    // A cell at a pole, or one the grid gives no direction on a lookup
    // grid's source view, is left out before anything is measured, so that
    // the scale is a drawn cell's as well (#1045).
    let sampled: Vec<(usize, usize)> = (0..nj as usize)
        .step_by(step)
        .flat_map(|j| (0..ni as usize).step_by(step).map(move |i| (i, j)))
        .filter(|&cell| !no_direction_at(at, cell, ni as usize, vectors.component_frame))
        .filter(|&cell| !lookup_source || grid_frame(&at, cell, dims).is_some())
        .collect();
    let fastest = vectors.reference_speed.filter(|s| *s > 0.0).or_else(|| {
        sampled
            .iter()
            .filter_map(|(i, j)| speed_at(j * ni as usize + i))
            .filter(|s| *s > 0.0)
            .fold(None, |best: Option<f64>, s| {
                Some(best.map_or(s, |b| b.max(s)))
            })
    });
    let Some(fastest) = fastest else {
        // Every sampled cell is missing or still: nothing to draw, which is not
        // an error — an all-calm field is a legitimate answer.
        return Ok(nothing());
    };

    // How far apart the sampled cells are on the Earth, on average along a row
    // and down a column. Not an arrow's length any more (that is set on
    // screen, below): it sizes the geographic steps an arrow's direction is
    // read from. Both directions, because a row next to a pole is metres
    // long, and a step sized from it alone is short enough for a projection's
    // own solver error there to tilt the arrow.
    let spacing_m = sampled
        .iter()
        .flat_map(|&(i, j)| {
            [
                ((i + step).min(ni as usize - 1), j),
                (i, (j + step).min(nj as usize - 1)),
            ]
            .map(|next| ((i, j), next))
        })
        .filter_map(|(here, next)| {
            let d = distance_between(at(here.0, here.1)?, at(next.0, next.1)?);
            (d > 0.0).then_some(d)
        })
        .fold(None, |sum: Option<(f64, u32)>, d| {
            Some(sum.map_or((d, 1), |(total, n)| (total + d, n + 1)))
        })
        .map(|(total, n)| total / f64::from(n))
        .unwrap_or(0.0);
    if spacing_m <= 0.0 {
        return Ok(nothing());
    }

    // The grid's `+y`, which grid-relative components are measured from,
    // points the way the *plane's* y increases, not the way the rows are
    // stored: the geometry states it, and the scan only where it cannot (#2197).
    let y_with_rows = source.placed().map_or(source.scan.j_positive, |geometry| {
        y_ascends_with_row(geometry, source.scan)
    });

    // Each arrow to draw: where it starts, which way the flow points there,
    // and its share of a full-length arrow.
    let mut planned: Vec<PlannedArrow> = Vec::new();
    for &(i, j) in &sampled {
        // Once an arrow: there are thousands, not millions (#1527).
        fieldglass_core::cancel::check()?;
        let index = j * ni as usize + i;
        let (Some(u), Some(v)) = (u[index], v[index]) else {
            continue;
        };
        if !u.is_finite() || !v.is_finite() {
            continue;
        }
        let speed = u.hypot(v);
        if speed <= 0.0 {
            continue;
        }
        let Some(at_cell) = at(i, j) else { continue };
        let start = Spot {
            cell: (i, j),
            at: at_cell,
        };
        let Some(bearing) = flow_bearing(
            &at,
            (i, j),
            nj as usize,
            (y_with_rows, vectors.component_frame),
            (u, v),
        ) else {
            continue;
        };
        let share = (speed / fastest).clamp(0.0, 1.0);
        if share <= 0.0 {
            continue;
        }
        planned.push(PlannedArrow {
            start,
            bearing,
            share,
        });
    }

    // Each sampled cell with its next sampled neighbor along the row and down
    // the column, whose distances apart on screen set a full-length arrow.
    let neighborhoods: Vec<Neighborhood> = sampled
        .iter()
        .filter_map(|&(i, j)| {
            let beside = |i: usize, j: usize| {
                (i < ni as usize && j < nj as usize)
                    .then(|| at(i, j))
                    .flatten()
                    .map(|at| Spot { cell: (i, j), at })
            };
            let (mut along, mut down) = (beside(i + step, j), beside(i, j + step));
            // A spacing wider than the grid samples a cell with no sampled
            // neighbor: the grid's last column and row stand in, so one arrow
            // still has a length to be drawn at.
            if along.is_none() && down.is_none() {
                along = beside((i + step).min(ni as usize - 1), j);
                down = beside(i, (j + step).min(nj as usize - 1));
            }
            Some(Neighborhood {
                here: Spot {
                    cell: (i, j),
                    at: at(i, j)?,
                },
                along,
                down,
            })
        })
        .collect();

    let built = with_overlay_map(memo, source, options, |map, raster| {
        // A point's pixel, drawn as `project_polylines` draws a vertex.
        let place = |(lat, lon): (f64, f64)| map.lonlat_to_pixel(lat, lon).map(|p| raster.drawn(p));
        // A cell's pixel: its own, on a lookup grid's source view.
        let place_cell = |spot: Spot| {
            if lookup_source {
                Some(raster.drawn((spot.cell.0 as f64, spot.cell.1 as f64)))
            } else {
                place(spot.at)
            }
        };
        let full = full_arrow_pixels(&place_cell, &neighborhoods, raster)?;
        // The geographic steps an arrow's direction is read from: a short one
        // for the tangent, and the spacing between arrows should the short
        // one not move the pixel.
        let steps = [spacing_m * DIRECTION_STEP, spacing_m];
        let mut runs = ProjectedPolylines::default();
        for arrow in &planned {
            let Some(tail) = place_cell(arrow.start) else {
                continue;
            };
            let direction = if lookup_source {
                grid_frame(&at, arrow.start.cell, dims)
                    .and_then(|frame| grid_direction(frame, arrow.bearing))
                    .map(|(dx, dy)| (dx, if raster.flip_y { -dy } else { dy }))
            } else {
                screen_direction(&place, arrow, tail, steps)
            };
            let Some((dx, dy)) = direction else {
                continue;
            };
            let length = full * arrow.share;
            let tip = (tail.0 + dx * length, tail.1 + dy * length);
            // A barb leaves the tip at `HEAD_ANGLE_DEG` from the shaft's own
            // direction, either side, `HEAD_FRACTION` of the shaft long.
            let barb = |side: f64| {
                let (sin, cos) = (side * HEAD_ANGLE_DEG.to_radians()).sin_cos();
                let head = length * HEAD_FRACTION;
                (
                    tip.0 + head * (dx * cos - dy * sin),
                    tip.1 + head * (dx * sin + dy * cos),
                )
            };
            let (left, right) = (barb(-1.0), barb(1.0));
            // Tail, tip, one barb, back to the tip, the other: one stroke.
            let run = [tail, tip, left, tip, right].map(|(x, y)| [x, y]);
            runs.push_visible(run.as_flattened(), raster.width, raster.height);
        }
        Some((runs, full))
    })?;
    let Some((runs, full)) = built else {
        return Ok(nothing());
    };
    // Every arrow can clip off the raster, as when the view is a window the
    // field does not reach. Then nothing was drawn to a scale.
    let drawn = !runs.seg_lengths.is_empty();
    Ok(VectorArrows {
        runs,
        reference_speed: drawn.then_some(fastest),
        reference_length: drawn.then_some(full),
        component_frame: vectors.component_frame,
    })
}

/// The refusals every way of drawing arrows from `u` and `v` makes, in one
/// order (#2201), and the forward map of `u`'s grid when they pass: the two
/// must line up cell for cell, the grid must have a position on a map and
/// cells to join, and each value array must be the size its source states.
#[cfg(feature = "render")]
fn arrow_refusals<'a>(
    (u_source, u): (&'a Source<'_>, &[Option<f64>]),
    (v_source, v): (&Source<'_>, &[Option<f64>]),
) -> Result<ForwardAt<'a>, Error> {
    // Before anything is projected: a u and a v that do not share cells give a
    // vector that exists at no point, which no later check would notice.
    crate::align::aligned(u_source, v_source)?;
    let forward = require_forward_geolocation(
        u_source,
        |gt| {
            format!(
                "vector arrows are not supported for grid type {gt:?} (only {} for now)",
                geolocatable_families()
            )
        },
        "its vectors have no position on a map",
    )?;
    require_cell_neighbors(u_source, "vector arrows")?;
    let (ni, nj) = (u_source.ni, u_source.nj);
    let cells = (ni as usize).saturating_mul(nj as usize);
    if u.len() != cells || v.len() != cells {
        return Err(Error::invalid_option(format!(
            "the two components must cover the same {ni} × {nj} grid; \
                 got {} and {}",
            counted(u.len(), "value"),
            counted(v.len(), "value")
        )));
    }
    Ok(forward)
}

/// One arrow every this many cells, along a row and down a column: `spacing`
/// when it is above zero, and otherwise the automatic choice, which keeps the
/// count the same whatever the grid's resolution. That is what makes a 0.25°
/// global field and a 3 km regional one both readable.
#[cfg(feature = "render")]
fn arrow_step(ni: u32, nj: u32, spacing: Option<u32>) -> usize {
    (match spacing {
        Some(s) if s > 0 => s,
        _ => (ni.max(nj) / ARROWS_ACROSS).max(1),
    }) as usize
}

/// Which way the flow of components `(u, v)` points at cell `(i, j)`, as a
/// bearing in radians clockwise from true north. Earth-relative components
/// give it outright; grid-relative ones are measured from the grid's own
/// north, the way its `+y` runs at the cell ([`grid_north_at`]), and are
/// `None` where that has no bearing.
#[cfg(feature = "render")]
fn flow_bearing(
    at: &impl Fn(usize, usize) -> Option<(f64, f64)>,
    cell: (usize, usize),
    nj: usize,
    (y_with_rows, frame): (bool, crate::ComponentFrame),
    (u, v): (f64, f64),
) -> Option<f64> {
    let from_north = u.atan2(v);
    if frame.is_grid_relative() {
        Some(grid_north_at(at, cell, nj, y_with_rows)? + from_north)
    } else {
        Some(from_north)
    }
}

/// Arrows for a vector field, placed on the Earth rather than on a raster
/// (#2201): what [`Session::vectors_lonlat`](crate::Session::vectors_lonlat)
/// returns, for a host that draws them with its own map.
///
/// One `[lon, lat, eastward, northward]` per arrow: the cell's position, its
/// longitude in `[-180, 180]`, and the flow there as east and north
/// components in the field's own units. A grid-relative pair is turned to east
/// and north through the grid's own north at the cell, as
/// [`vector_polylines`] turns it. The cells are those [`vector_polylines`]
/// samples at `spacing`, in row order, less a cell missing in either field,
/// a value that is not finite, a still cell (no direction to draw) and a cell
/// at a pole. The refusals are [`vector_polylines`]' own, in its order; the
/// reprojection ones do not arise, since nothing is projected.
#[cfg(feature = "render")]
pub(crate) fn lonlat_arrows(
    (u_source, u): (&Source<'_>, &[Option<f64>]),
    (v_source, v): (&Source<'_>, &[Option<f64>]),
    frame: crate::ComponentFrame,
    spacing: Option<u32>,
) -> Result<Vec<[f64; 4]>, Error> {
    let forward = arrow_refusals((u_source, u), (v_source, v))?;
    let (ni, nj) = (u_source.ni as usize, u_source.nj as usize);
    if ni < 2 || nj < 2 {
        return Ok(Vec::new());
    }
    let at = |i: usize, j: usize| forward(i as u32, j as u32);
    let y_with_rows = u_source
        .placed()
        .map_or(u_source.scan.j_positive, |geometry| {
            y_ascends_with_row(geometry, u_source.scan)
        });
    let step = arrow_step(u_source.ni, u_source.nj, spacing);
    let mut arrows = Vec::new();
    for j in (0..nj).step_by(step) {
        for i in (0..ni).step_by(step) {
            // Once an arrow, as the raster path checks (#1527).
            fieldglass_core::cancel::check()?;
            if no_direction_at(at, (i, j), ni, frame) {
                continue;
            }
            let index = j * ni + i;
            let (Some(cu), Some(cv)) = (u[index], v[index]) else {
                continue;
            };
            let speed = cu.hypot(cv);
            if !speed.is_finite() || speed <= 0.0 {
                continue;
            }
            let Some((lat, lon)) = at(i, j) else { continue };
            // Earth-relative components are east and north already, and pass
            // through as the file holds them.
            let (east, north) = if frame.is_grid_relative() {
                let Some(bearing) = flow_bearing(&at, (i, j), nj, (y_with_rows, frame), (cu, cv))
                else {
                    continue;
                };
                let (east, north) = bearing.sin_cos();
                (speed * east, speed * north)
            } else {
                (cu, cv)
            };
            arrows.push([normalize_lon(lon), lat, east, north]);
        }
    }
    Ok(arrows)
}

/// How far along its bearing, as a share of the spacing between arrows, the
/// geographic step an arrow's on-screen direction is read from goes. The
/// central chord over it is the projection's tangent to well under 0.01° on
/// every target, and it is long enough that neither rounding nor a forward
/// projection's own iterative error (Mollweide's Newton solve for θ, which
/// stops after 12 steps and is least converged by the poles) moves it: a
/// thousandth of the spacing, where a millionth tilted arrows by 0.03° on a
/// 0.01° grid at lat 89.9.
#[cfg(feature = "render")]
const DIRECTION_STEP: f64 = 1e-3;

/// A grid cell `(i, j)` and where it is on the Earth, `(lat, lon)`.
#[cfg(feature = "render")]
#[derive(Clone, Copy)]
struct Spot {
    cell: (usize, usize),
    at: (f64, f64),
}

/// One arrow before it is projected: the cell it starts from, the flow's
/// bearing there (radians, clockwise from north), and its share of a
/// full-length arrow (`(0, 1]`).
#[cfg(feature = "render")]
struct PlannedArrow {
    start: Spot,
    bearing: f64,
    share: f64,
}

/// A sampled cell and its next sampled neighbors along its row and down its
/// column; a neighbor is `None` past the grid's edge or where the grid places
/// no point.
#[cfg(feature = "render")]
struct Neighborhood {
    here: Spot,
    along: Option<Spot>,
    down: Option<Spot>,
}

/// The length of a full-length arrow on this raster, in its pixels: the
/// spacing between arrows as drawn, so an arrow at the reference speed reaches
/// about as far as its neighbor's tail.
///
/// Each sampled cell's spacing is the side of the square with the area its
/// two steps to the next sampled cells span on screen (the square root of
/// their cross product): the step itself on a square grid drawn square, and
/// the geometric mean of the two where a map stretches one way more than the
/// other. A cell with only one neighbor, at the grid's last sampled row or
/// column, uses that step's length. The full length is the median of these,
/// not the mean, so the few cells whose step straddles the map's seam (drawn
/// a map's width apart) or that a globe's limb squeezes flat do not move it.
///
/// Only cells on the raster are counted, so a zoomed window or a globe sizes
/// its arrows by the spacing a reader sees there, not by the far side of the
/// map; when none is (the window lies between sampled cells), every cell that
/// projects is. The result is capped at [`MAX_FULL_ARROW_SHARE`] of the
/// raster's shorter side, so a deep zoom or a sparse spacing draws arrows that
/// fit on the map with their heads, and a key that fits beside them (#1168).
/// `None` when no cell has a neighbor that projects.
#[cfg(feature = "render")]
fn full_arrow_pixels(
    place: &impl Fn(Spot) -> Option<(f64, f64)>,
    neighborhoods: &[Neighborhood],
    raster: OverlayRaster,
) -> Option<f64> {
    let (width, height) = (f64::from(raster.width), f64::from(raster.height));
    // A pixel's own point sits `raster.offset` past a whole number (half a
    // pixel, on every target), so the raster spans half a pixel either side
    // of the first and last.
    let first = raster.offset - 0.5;
    let on_raster = |(x, y): (f64, f64)| {
        (first..=width + first).contains(&x) && (first..=height + first).contains(&y)
    };
    let mut seen = Vec::new();
    let mut all = Vec::new();
    for cell in neighborhoods {
        let Some(here) = place(cell.here) else {
            continue;
        };
        let step = |to: Option<Spot>| {
            let there = place(to?)?;
            Some((there.0 - here.0, there.1 - here.1))
        };
        let spacing = match (step(cell.along), step(cell.down)) {
            (Some(a), Some(d)) => (a.0 * d.1 - a.1 * d.0).abs().sqrt(),
            (Some(s), None) | (None, Some(s)) => s.0.hypot(s.1),
            (None, None) => continue,
        };
        if !spacing.is_finite() || spacing <= 0.0 {
            continue;
        }
        if on_raster(here) {
            seen.push(spacing);
        }
        all.push(spacing);
    }
    let mut spacings = if seen.is_empty() { all } else { seen };
    spacings.sort_by(f64::total_cmp);
    let longest = MAX_FULL_ARROW_SHARE * width.min(height);
    spacings
        .get(spacings.len() / 2)
        .map(|&spacing| spacing.min(longest))
}

/// Which way an arrow points on screen: a unit vector in pixel space, the
/// way a short geographic step along its bearing goes once projected.
///
/// The step is taken ahead of the cell and, reversed, behind it. Away from any
/// edge the two agree, and the chord from the point behind to the point ahead
/// is used: a great circle bends away from a parallel, and a projection bends
/// a line, by the same amount on both sides, so the central chord is the
/// tangent to well within rounding where a one-sided step would lean. Near an
/// edge one side fails: a step across the map's seam lands a map's width away
/// and a step off a globe's disc does not land at all. Then the other side
/// answers alone, from one step and two (`4·Δ₁ − Δ₂`, which cancels the
/// lean as the central chord does), or from one step where the second lands
/// over the edge too. Each of `steps` (metres) is tried in turn until one
/// moves the pixel. `None` when none does, which leaves the arrow undrawn: it
/// has no direction here.
#[cfg(feature = "render")]
fn screen_direction(
    place: &impl Fn((f64, f64)) -> Option<(f64, f64)>,
    arrow: &PlannedArrow,
    tail: (f64, f64),
    steps: [f64; 2],
) -> Option<(f64, f64)> {
    let (lat, lon) = arrow.start.at;
    // A delta on screen and its length, kept only if it moved and is finite.
    let moved = |d: (f64, f64)| {
        let n = d.0.hypot(d.1);
        (n.is_finite() && n > 0.0).then_some((d, n))
    };
    // The screen delta `distance` along `bearing`, turned to point the way
    // the arrow does (`sign` -1 for the side behind the cell).
    let delta = |bearing: f64, sign: f64, distance: f64| {
        place(destination(lat, lon, bearing, distance))
            .and_then(|p| moved((sign * (p.0 - tail.0), sign * (p.1 - tail.1))))
    };
    let back = arrow.bearing + std::f64::consts::PI;
    for step in steps {
        let ahead = delta(arrow.bearing, 1.0, step);
        let behind = delta(back, -1.0, step);
        // One side alone, made second order by its point two steps out when
        // that lands where a straight continuation would.
        let one_sided = |(d1, n1): ((f64, f64), f64), bearing: f64, sign: f64| match delta(
            bearing,
            sign,
            2.0 * step,
        ) {
            Some((d2, n2)) if (1.5 * n1..=2.5 * n1).contains(&n2) => {
                moved((4.0 * d1.0 - d2.0, 4.0 * d1.1 - d2.1)).or(Some((d1, n1)))
            }
            _ => Some((d1, n1)),
        };
        let along = match (ahead, behind) {
            // Two sides of one step: neither crossed a seam.
            (Some((a, na)), Some((b, nb))) if na.max(nb) <= 2.0 * na.min(nb) => {
                moved((a.0 + b.0, a.1 + b.1))
            }
            (Some(a), Some(b)) if a.1 <= b.1 => one_sided(a, arrow.bearing, 1.0),
            (Some(_), Some(b)) | (None, Some(b)) => one_sided(b, back, -1.0),
            (Some(a), None) => one_sided(a, arrow.bearing, 1.0),
            (None, None) => None,
        };
        if let Some(((dx, dy), n)) = along {
            return Some((dx / n, dy / n));
        }
    }
    None
}

/// The grid's local shape at cell `(i, j)`: where on the Earth one step along
/// the row and one step down the column go, in east and north metres. What a
/// lookup grid's source view draws an arrow by (#1456), since that view paints
/// cell `(i, j)` at pixel `(i, j)` and has no inverse finer than a whole cell.
///
/// Each step comes from the forward map at the neighboring cells: a central
/// difference over the cells either side, or a one-sided one at the grid's
/// edge or beside a cell with no position. Each neighbor is measured from the
/// cell in east and north metres (its distance along its bearing from the
/// cell, which holds at any latitude and across the antimeridian). The two
/// steps are the columns of the grid's local Jacobian. `None` when an axis has
/// no neighbor, or the two steps are parallel: a cell where the rows meet,
/// like a tripolar grid's bipolar poles, which the grid gives no direction.
#[cfg(feature = "render")]
fn grid_frame(
    at: &impl Fn(usize, usize) -> Option<(f64, f64)>,
    (i, j): (usize, usize),
    (ni, nj): (usize, usize),
) -> Option<[(f64, f64); 2]> {
    let here = at(i, j)?;
    // A cell's offset from `here`, in east and north metres.
    let offset = |cell: Option<(usize, usize)>| {
        let there = cell.and_then(|(i, j)| at(i, j))?;
        let towards = bearing_between(here, there)?;
        let d = distance_between(here, there);
        Some((d * towards.sin(), d * towards.cos()))
    };
    // Metres per cell along one axis, from the cells before and after.
    let per_cell = |before, after| match (offset(before), offset(after)) {
        (Some(b), Some(a)) => Some(((a.0 - b.0) / 2.0, (a.1 - b.1) / 2.0)),
        (None, Some(a)) => Some(a),
        (Some(b), None) => Some((-b.0, -b.1)),
        (None, None) => None,
    };
    let next = |k: usize, n: usize| (k + 1 < n).then_some(k + 1);
    let along = per_cell(
        i.checked_sub(1).map(|p| (p, j)),
        next(i, ni).map(|n| (n, j)),
    )?;
    let down = per_cell(
        j.checked_sub(1).map(|p| (i, p)),
        next(j, nj).map(|n| (i, n)),
    )?;
    let det = along.0 * down.1 - down.0 * along.1;
    (det.is_finite() && det != 0.0).then_some([along, down])
}

/// Whether the grid's `+y` runs from row `j` towards row `j + 1`: the
/// direction a grid-relative `y` component is measured along (#2197).
///
/// CF's `y_wind` is "positive with increasing y", and GRIB's resolution flag
/// puts u and v "in the direction of increasing x and y" (WMO Code table 3.3,
/// bit 5). The geometry states that direction wherever it has a plane: `+y`
/// runs with the rows when `plane_affine`'s `dy` is positive. A GRIB reader
/// signs `dy` from the scanning mode, and a CF projected, WRF or GeoTIFF
/// placement from its own coordinates, with no scanning mode beside it. A
/// Gaussian grid's rows are not evenly spaced, so it has no `dy`, and answers
/// from its first and last latitudes. Only a grid with neither, such as a
/// lookup grid, falls back to the scan's `j_positive`, which a host reads
/// from the cell centers there. A zero or non-finite step states nothing.
///
/// Reading the scan alone turned grid-relative arrows 180° on every CF
/// projected and WRF grid whose `y` ascends: those read as north-down while
/// their rows run up the plane.
#[cfg(feature = "render")]
fn y_ascends_with_row(geometry: &GridGeometry, scan: Scan) -> bool {
    let step = match geometry {
        GridGeometry::Gaussian(p) => Some(p.lat_last - p.lat_first),
        _ => geometry.plane_affine().and_then(|affine| affine.dy),
    };
    match step {
        Some(dy) if dy.is_finite() && dy != 0.0 => dy > 0.0,
        _ => scan.j_positive,
    }
}

/// The grid's own north at cell `(i, j)`: the bearing its `+y` runs along
/// there, in radians clockwise from true north. `y_with_rows` says whether
/// `+y` is the step to row `j + 1` ([`y_ascends_with_row`]).
///
/// Measured at the cell itself, both ways where it can be: the bearing to the
/// `+y` neighbor and the reversed bearing to the `-y` one, averaged as unit
/// vectors. A grid's column is a curve on the sphere, and a chord to one side
/// leans off its tangent by about half the turn over one cell; the chords to
/// the two sides lean opposite ways and cancel. On an edge row only one side
/// is there, and its chord is still measured here. The last row's used to be
/// measured from the neighboring cell. Against the exact bearing of a polar
/// stereographic grid's `+y` (its longitude less the orientation longitude),
/// that put the last row 1.7° off on the CMC 60 km grid, and 10.6° and 17.5°
/// off on two 1,000 km grids. Read here, the edge rows are within 0.1° on
/// CMC's grid and 1.1° on the 1,000 km cells, and the rows inside within
/// 0.02°. A cell whose neighbor has no position has one side only. `None`
/// when neither side gives a bearing.
#[cfg(feature = "render")]
fn grid_north_at(
    at: &impl Fn(usize, usize) -> Option<(f64, f64)>,
    (i, j): (usize, usize),
    nj: usize,
    y_with_rows: bool,
) -> Option<f64> {
    let here = at(i, j)?;
    let (next, previous) = ((j + 1 < nj).then_some(j + 1), j.checked_sub(1));
    let (ahead, behind) = if y_with_rows {
        (next, previous)
    } else {
        (previous, next)
    };
    let towards = |row: Option<usize>| bearing_between(here, at(i, row?)?);
    let (east, north) = [
        towards(ahead),
        towards(behind).map(|b| b + std::f64::consts::PI),
    ]
    .into_iter()
    .flatten()
    .fold((0.0, 0.0), |(east, north), b| {
        (east + b.sin(), north + b.cos())
    });
    (east != 0.0 || north != 0.0).then(|| east.atan2(north))
}

/// Which way `bearing` (radians, clockwise from north) points in grid space,
/// given the cell's [`grid_frame`]: a unit vector in `(i, j)`, rows as stored.
/// Solving the frame for the flow's own east and north gives the step in cells
/// that runs along the flow.
#[cfg(feature = "render")]
fn grid_direction(frame: [(f64, f64); 2], bearing: f64) -> Option<(f64, f64)> {
    let (x, y) = grid_step(frame, bearing.sin_cos())?;
    let n = x.hypot(y);
    (n.is_finite() && n > 0.0).then_some((x / n, y / n))
}

/// The step in cells, `(i, j)` with rows as stored, that goes `(east, north)`
/// metres on the ground, given the cell's [`grid_frame`]. `None` when it is not
/// finite. [`grid_direction`] reads a bearing through it, and a lookup grid's
/// source view places an overlay's point within its cell by it
/// ([`source_cell_inverse`]).
#[cfg(feature = "render")]
fn grid_step([along, down]: [(f64, f64); 2], (east, north): (f64, f64)) -> Option<(f64, f64)> {
    // `along · x + down · y = (east, north)`, by Cramer's rule.
    let det = along.0 * down.1 - down.0 * along.1;
    let x = (east * down.1 - down.0 * north) / det;
    let y = (along.0 * north - east * along.1) / det;
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

// ---------------------------------------------------------------------------
// Probe
// ---------------------------------------------------------------------------

/// The result of probing one output pixel (#172): the geographic point under
/// the pixel, the source grid cell it fell on, and the decoded value there.
#[cfg(feature = "render")]
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PixelProbe {
    /// Latitude under the pixel (degrees). `None` when the grid can't be
    /// geolocated (a source-projection view of a grid whose forward map isn't
    /// wired), or when the cell has no point on the Earth, which
    /// [`off_earth`](Self::off_earth) says; the value is still reported.
    pub lat: Option<f64>,
    /// Longitude (degrees, normalized to `[-180, 180)`).
    pub lon: Option<f64>,
    /// The decoded value at the grid cell, or `None` when the pixel fell off the
    /// grid or onto a masked cell.
    pub value: Option<f64>,
    /// The source grid column the pixel resolved to; `None` off-grid.
    pub grid_i: Option<i32>,
    /// The source grid row the pixel resolved to; `None` off-grid.
    pub grid_j: Option<i32>,
    /// How far apart, in degrees, this cell sits from its neighbors: the
    /// smallest nonzero change of latitude or longitude to the next cell along
    /// a row or a column (#1466). A host writes the position with enough
    /// decimals that neighboring cells read apart. Local to the cell, so a
    /// Gaussian grid's rows, a Lambert grid's longitudes and a lookup grid's
    /// irregular cells each give their own. `None` off-grid, or where the
    /// grid has no forward map.
    pub cell_step: Option<f64>,
    /// The source view's cell has no point on the Earth (#1676): a space-view
    /// pixel whose line of sight passes the limb, such as a full-disc image's
    /// corners, or a Lambert azimuthal cell past the edge of the projection's
    /// disc (a circle of radius 2R on a sphere), the image of the antipode.
    /// `lat` and `lon` are then `None`, while the grid places its other
    /// cells. `false` for every cell that has a position, for a grid nothing
    /// places, and for a reprojected view, where a pixel off the Earth is no
    /// pixel at all and the probe is `None`.
    pub off_earth: bool,
    /// How the cell was chosen (#1973): the one nearest the pixel's point,
    /// as a nearest warp paints it, whatever resampling drew the map.
    pub method: crate::api::ProbeMethod,
}

/// [`PixelProbe::cell_step`] for cell `(gi, gj)`, read off the family's forward
/// map `place`: how far apart, in degrees, the cell is from the next one along
/// its row and along its column (the previous one at the far edge), the smaller
/// of the two.
///
/// Each neighbor is measured by the larger of its latitude and longitude
/// change, the change that tells the two cells apart. The smaller of the two
/// would be wrong on a Lambert, rotated or polar grid, where a row is tangent
/// to a parallel somewhere and its latitude barely moves from cell to cell (a
/// few millionths of a degree on HRRR): that tiny change would set the
/// decimals, and they would vary by column.
#[cfg(feature = "render")]
fn local_cell_step(place: &ForwardAt<'_>, (ni, nj): (u32, u32), gi: i64, gj: i64) -> Option<f64> {
    /// Below this a difference is rounding noise, not spacing.
    const NOISE: f64 = 1e-9;
    let at = |i: i64, j: i64| -> Option<(f64, f64)> {
        if i < 0 || j < 0 || i >= i64::from(ni) || j >= i64::from(nj) {
            return None;
        }
        place(i as u32, j as u32)
    };
    let here = at(gi, gj)?;
    let mut step = f64::INFINITY;
    for (di, dj) in [(1, 0), (0, 1)] {
        let Some(there) = at(gi + di, gj + dj).or_else(|| at(gi - di, gj - dj)) else {
            continue;
        };
        let dlat = (there.0 - here.0).abs();
        // Longitude wraps: 359.9 to 0.1 is 0.2 apart.
        let dlon = (there.1 - here.1).abs().rem_euclid(360.0);
        let apart = dlat.max(dlon.min(360.0 - dlon));
        if apart.is_finite() && apart > NOISE && apart < step {
            step = apart;
        }
    }
    step.is_finite().then_some(step)
}

/// [`local_cell_step`] on a geometry, for a probe that has not built its
/// forward map already.
#[cfg(feature = "render")]
fn local_cell_step_on(geometry: &GridGeometry, dims: (u32, u32), gi: i64, gj: i64) -> Option<f64> {
    local_cell_step(&probe_geolocation(geometry)?, dims, gi, gj)
}

/// The forward map a pixel probe reads a cell's position off:
/// [`forward_geolocation`]'s, and a space view's as well (#1676).
///
/// The point operations do not take a space view yet (#979), so
/// [`has_forward_map`] leaves it out, but the projection does place its
/// pixels, and a readout that names the cell under the pointer should say
/// where it is in every projection the grid is drawn in. A pixel whose line of
/// sight misses the Earth is `None`, as for any family. A field summary
/// places its extremes by it too.
#[cfg(any(feature = "render", feature = "analysis"))]
fn probe_geolocation(geometry: &GridGeometry) -> Option<ForwardAt<'_>> {
    match geometry {
        GridGeometry::Geostationary(_) => Some(geometry.forward_at()),
        _ => forward_geolocation(geometry),
    }
}

/// Whether a cell in range that [`probe_geolocation`] places nowhere is off
/// the Earth ([`PixelProbe::off_earth`]): the grid places its points, and its
/// family's forward map answers `None` for exactly the points past the
/// Earth's edge. A space view's past the limb, and a Lambert azimuthal grid's
/// past the edge of the projection's disc (a circle of radius 2R on a
/// sphere), the image of the antipode, where the inverse has no solution.
/// Every other family places every cell of a grid it places at all, so a
/// `None` there is a grid with nothing to place, or a lookup grid's missing
/// coordinate, and neither is a point off the Earth.
#[cfg(feature = "render")]
fn none_is_off_earth(geometry: &GridGeometry, scan: Scan) -> bool {
    matches!(
        geometry,
        GridGeometry::Geostationary(_) | GridGeometry::LambertAzimuthal(_)
    ) && geometry.reprojectable(scan)
}

/// The decoded value at an integer grid cell of an `ni × nj` field, `None` if
/// out of range or masked: what a pixel probe reads once it has the cell.
#[cfg(feature = "render")]
fn probe_value_at(values: &[Option<f64>], ni: u32, nj: u32, gi: i64, gj: i64) -> Option<f64> {
    // Compare at `i64`. Narrowing to `u32` first would wrap an index of
    // 2^32 back into range and let it through the guard; widening `ni`/`nj`
    // instead is exact for every value either side can hold.
    if gi < 0 || gj < 0 || gi >= i64::from(ni) || gj >= i64::from(nj) {
        return None;
    }
    // Both are inside a `u32` grid, but their product is not: on wasm32
    // `gj * ni` in `usize` overflowed for a `values` slice shorter than
    // `ni * nj` (#845). Index in `u64`, and an index `usize` cannot hold
    // is past the end of any slice.
    let index = (gj as u64) * u64::from(ni) + gi as u64;
    usize::try_from(index)
        .ok()
        .and_then(|i| values.get(i))
        .copied()
        .flatten()
}

/// Sample the field under one output pixel `(px, py)` in the *displayed* raster
/// (post-`flip_y`). Reproduces the warp's per-pixel map — output pixel →
/// `(lat, lon)` → source grid index → value — so the readout matches exactly
/// what the image shows. Returns `None` when the pixel is off the raster or off
/// the globe (outside an azimuthal disc), so there is nothing to report.
#[cfg(feature = "render")]
pub fn probe_pixel(
    source: &Source<'_>,
    values: &[Option<f64>],
    options: &RenderOptions,
    px: u32,
    py: u32,
) -> Result<Option<PixelProbe>, Error> {
    let resolved = ResolvedOptions::parse(options)?;
    let (ni, nj) = (source.ni, source.nj);
    let value_at = |gi: i64, gj: i64| probe_value_at(values, ni, nj, gi, gj);

    match resolved.target {
        TargetKind::Source => {
            // No picture is painted as stored for a list of cells (#2083).
            refuse_source_view(source)?;
            if px >= ni || py >= nj {
                return Ok(None);
            }
            // The source view paints grid (i, j) at pixel (i, j), then flips
            // vertically to face north-up; undo that flip to recover the row.
            let flip = source
                .scan
                .source_rows(resolved.orientation.rows())
                .is_reversed();
            let gj = if flip { nj - 1 - py } else { py };
            let (gi, gj) = (px, gj);
            let value = value_at(gi as i64, gj as i64);
            // Geolocate when the grid has a forward map; otherwise report the
            // value without a coordinate. A grid whose parameters did not
            // resolve at all reaches here too, and is the same answer.
            let placed = source.placed().ok();
            let place = placed.and_then(probe_geolocation);
            let latlon = place.as_ref().and_then(|f| f(gi, gj));
            let (lat, lon) = match latlon {
                Some((la, lo)) => (Some(la), Some(normalize_lon(lo))),
                None => (None, None),
            };
            let off_earth = place.is_some()
                && latlon.is_none()
                && placed.is_some_and(|g| none_is_off_earth(g, source.scan));
            let cell_step = place
                .as_ref()
                .and_then(|f| local_cell_step(f, (ni, nj), gi as i64, gj as i64));
            Ok(Some(PixelProbe {
                lat,
                lon,
                value,
                grid_i: Some(gi as i32),
                grid_j: Some(gj as i32),
                cell_step,
                off_earth,
                method: crate::api::ProbeMethod::Nearest,
            }))
        }
        TargetKind::Warp(target) => {
            let geometry = source.placed()?;
            require_reprojectable(geometry, source.refused_as(), source.points_per_row)?;
            let (built, _) = build_warp_target(
                target,
                ni,
                nj,
                geometry,
                source.points_per_row.is_some(),
                &resolved,
            )?;
            Ok(probe_by_inverse(
                &built,
                (geometry, source.points_per_row),
                values,
                (ni, nj),
                resolved.orientation.is_flipped(),
                (px, py),
            ))
        }
    }
}

/// The warp raster row and the `(lat, lon)` under the displayed pixel
/// `(px, py)` of `built`, or `None` when the pixel is off the raster or off
/// the globe (outside an azimuthal disc).
#[cfg(feature = "render")]
fn pixel_on_target(built: &BuiltTarget, flip_y: bool, px: u32, py: u32) -> Option<(u32, f64, f64)> {
    let (w, h) = built.dims();
    if px >= w || py >= h {
        return None;
    }
    // Undo the render's vertical flip to reach the warp raster row.
    let ry = if flip_y { h - 1 - py } else { py };
    let (lat, lon) = built.pixel_to_lonlat(px, ry)?;
    Some((ry, lat, lon))
}

/// The probe of the displayed pixel `(px, py)` of `built`, resolving its cell
/// through `geometry`'s inverse map: [`probe_pixel`]'s warp answer, and
/// [`WarpMemo::probe_pixel`]'s when no kept plan serves it.
///
/// `points_per_row` is a reduced grid's, so the cell named is the one showing
/// the grid point nearest the pixel, as a nearest warp paints it (#1759).
#[cfg(feature = "render")]
fn probe_by_inverse(
    built: &BuiltTarget,
    (geometry, points_per_row): (&GridGeometry, Option<&[u32]>),
    values: &[Option<f64>],
    (ni, nj): (u32, u32),
    flip_y: bool,
    (px, py): (u32, u32),
) -> Option<PixelProbe> {
    let (_, lat, lon) = pixel_on_target(built, flip_y, px, py)?;
    let inverse = geometry.reduced_inverse_at(points_per_row);
    // Resolved as the Nearest-resampling warp resolves it, so the probe
    // reads back the cell the pixel was painted from: wrapped across a
    // periodic grid's seam gap, not off the grid (#332), and clamped at a
    // bounded grid's edge.
    let cell = inverse(lat, lon).map(|idx| {
        let (gi, gj) = crate::session::nearest_cell(geometry, idx, (ni, nj));
        (gi as i64, gj as i64)
    });
    Some(warp_probe(values, (ni, nj), geometry, lat, lon, cell))
}

/// What a pixel probe reports for a pixel on the globe at `(lat, lon)` that
/// resolves to `cell` of an `ni × nj` field, or to none (on the globe but off
/// this grid's coverage).
#[cfg(feature = "render")]
fn warp_probe(
    values: &[Option<f64>],
    (ni, nj): (u32, u32),
    geometry: &GridGeometry,
    lat: f64,
    lon: f64,
    cell: Option<(i64, i64)>,
) -> PixelProbe {
    let lon_n = normalize_lon(lon);
    match cell {
        Some((gi, gj)) => PixelProbe {
            lat: Some(lat),
            lon: Some(lon_n),
            value: probe_value_at(values, ni, nj, gi, gj),
            grid_i: Some(gi as i32),
            grid_j: Some(gj as i32),
            cell_step: local_cell_step_on(geometry, (ni, nj), gi, gj),
            off_earth: false,
            method: crate::api::ProbeMethod::Nearest,
        },
        None => PixelProbe {
            lat: Some(lat),
            lon: Some(lon_n),
            value: None,
            grid_i: None,
            grid_j: None,
            cell_step: None,
            off_earth: false,
            method: crate::api::ProbeMethod::Nearest,
        },
    }
}

// ---------------------------------------------------------------------------
// CSV
// ---------------------------------------------------------------------------

/// The mean over longitude of each row of a field — value against latitude
/// (#240).
///
/// Panoply's one-click diagnostic: a map collapsed to how the field varies with
/// latitude. Returned as a [`crate::Line`] along `latitude`, so a host plots it
/// with whatever it already draws a profile with.
///
/// **Only grids whose rows are circles of latitude**, since a zonal mean is a
/// mean along one: regular lat/lon, Gaussian and Mercator — and the reduced
/// families, which reach here as their regular siblings. A rotated grid's rows
/// cross latitudes, and a projected grid's do too; averaging along them would
/// label a number with a latitude it does not belong to, so they are refused.
///
/// A row with no present value is a gap, not a zero. A **reduced** row averages
/// only the points the file stores, through [`Source::points_per_row`]: its
/// widened cells repeat short rows' points unevenly, and a plain mean over them
/// would weight each point by how many columns it was copied into.
///
/// Not area-weighted, and not a meridional mean — #240 leaves both out.
///
/// # Errors
///
/// [`Error::Unsupported`] for a family whose rows are not latitude circles or a
/// source with no geometry, and [`Error::InvalidOption`] for values that are not
/// `ni · nj` long.
#[cfg(feature = "analysis")]
pub fn zonal_mean(
    source: &Source<'_>,
    values: &[Option<f64>],
    variable: Option<&str>,
    units: Option<&str>,
) -> Result<crate::Line, Error> {
    let geometry = source.geometry.as_ref().map_err(Clone::clone)?;
    if !rows_are_latitude_circles(geometry) {
        return Err(Error::unsupported(format!(
            "a zonal mean needs rows that are circles of latitude, which grid type \
                 {:?} does not have (only regular lat/lon, Gaussian, Mercator and their \
                 reduced forms)",
            source.refused_as()
        )));
    }
    require_values_for_shape(source, values)?;
    let (ni, nj) = (source.ni as usize, source.nj as usize);
    let reduced = source.points_per_row.filter(|pl| pl.len() == nj);
    let place = geometry.forward_at();
    let mut means = Vec::with_capacity(nj);
    let mut latitudes = Vec::with_capacity(nj);
    for j in 0..nj {
        // Once a row (#1527).
        fieldglass_core::cancel::check()?;
        // Every point on a row shares its latitude, so the first names it.
        let Some(lat) = row_latitude(&place, j) else {
            return Err(Error::unsupported(format!(
                "row {j} of this grid has no latitude to report"
            )));
        };
        latitudes.push(lat);
        let row = &values[j * ni..(j + 1) * ni];
        let mut sum = 0.0;
        let mut count = 0u32;
        for (i, cell) in row.iter().enumerate() {
            if let Some(pl) = reduced
                && reduced_source_point(i, pl[j] as usize, ni).is_none()
            {
                continue;
            }
            if let Some(v) = cell
                && v.is_finite()
            {
                sum += v;
                count += 1;
            }
        }
        means.push((count > 0).then(|| sum / f64::from(count)));
    }
    let (values, mask, stats) =
        crate::session::pack_values(&means, &crate::DecodeOptions::new(crate::Dtype::F64));
    Ok(crate::Line {
        values,
        mask,
        stats,
        variable: variable.map(str::to_string),
        units: units.map(str::to_string),
        dimension: "latitude".to_string(),
        coordinates: Some(latitudes),
        coordinate_units: Some("degrees_north".to_string()),
        coordinate_calendar: None,
        // Latitude runs across the Earth, not up from it.
        coordinate_vertical: None,
        coordinate_not_dated: None,
        coordinate_calendar_not_dated: None,
        coordinates_with_gaps: None,
        coordinate_dates: None,
    })
}

/// The layout [`field_csv`] writes (#1075). A JavaScript host sends it by
/// name, as `"long"` or `"matrix"`, and refuses any other with the nearest
/// suggested.
#[cfg(feature = "analysis")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CsvFormat {
    /// A `lat,lon,value` table with a header, one row per grid point. It
    /// needs every point's position.
    Long,
    /// The grid as a 2-D table of values, one CSV row per grid row. It needs
    /// no coordinates.
    Matrix,
}

#[cfg(feature = "analysis")]
crate::vocabulary::option_vocabulary!(CsvFormat, "CSV format", [
    Long => "long",
    Matrix => "matrix",
]);

/// Format a decoded field as CSV. The [`CsvFormat::Long`] (`lat,lon,value`)
/// format needs the family's forward map, so it inherits that gate — space
/// view and an unmodeled family are refused, and the message reads out what is
/// left; the [`CsvFormat::Matrix`] format needs no coordinates and works for
/// any grid with declared dimensions.
///
/// Both formats write a row or cell per grid point, so `values` must hold one
/// entry per cell of the `ni × nj` grid; otherwise the call is refused before
/// anything is allocated (#913).
#[cfg(feature = "analysis")]
pub fn field_csv(
    source: &Source<'_>,
    values: &[Option<f64>],
    format: CsvFormat,
) -> Result<String, Error> {
    // Both layouts write a cell for every grid point, so the output scales
    // with the stated shape, not with `values` (#913).
    require_values_for_shape(source, values)?;
    let (ni, nj) = (source.ni, source.nj);
    let csv = match format {
        CsvFormat::Matrix => Ok(field_to_csv_matrix(values, ni as usize, nj as usize)),
        CsvFormat::Long => {
            let geo = require_forward_geolocation(
                source,
                |gt| {
                    format!(
                        "the long CSV format needs per-point coordinates, which grid type \
                         {gt:?} doesn't provide (only {}); export as the Matrix format instead",
                        geolocatable_families()
                    )
                },
                "its points have no coordinates; export as the Matrix format instead",
            )?;
            let (ni, nj) = (ni as usize, nj as usize);
            Ok(match source.points_per_row {
                // A reduced grid: emit the points each row really holds.
                Some(pl) if pl.len() == nj => {
                    field_to_csv_long(values, ni, nj, |i, j| reduced_point(&geo, pl, ni, i, j))
                }
                // `i` / `j` walk the `u32` grid dimensions, so the round trip
                // back to `u32` is exact.
                _ => field_to_csv_long(values, ni, nj, |i, j| geo(i as u32, j as u32)),
            })
        }
    };
    // A canceled export stops partway (#1527).
    fieldglass_core::cancel::check()?;
    csv
}

/// [`field_csv`]'s text under a `#` line naming the band limit, when the map
/// it was exported from is band-limited (#637, #815), so an export is never
/// silently smoother than the file. `truncation` is the field's
/// ([`Field::truncation`](crate::Field::truncation)) or the message's
/// ([`MessageInfo::truncation`](crate::MessageInfo::truncation)); `None`
/// returns `csv` as it is.
///
/// `field_csv` takes cells and a placement rather than a message, so it cannot
/// know the band limit itself; a host exporting a message passes its CSV
/// through this. Numeric readers skip `#` lines (`numpy.loadtxt` by default,
/// pandas with `comment="#"`). The line is worded for a reader, and its wording
/// may change.
#[cfg(feature = "analysis")]
#[must_use]
pub fn label_csv(csv: String, truncation: Option<&crate::SpectralTruncation>) -> String {
    match truncation {
        Some(t) => format!(
            "# spectral field shown at T{shown} of T{declared}: wavenumbers above T{shown} are not included\n{csv}",
            shown = t.truncated_to,
            declared = t.declared,
        ),
        None => csv,
    }
}

// ---------------------------------------------------------------------------
// Field summary
// ---------------------------------------------------------------------------

/// A field's values in brief (#1059): how many grid points have one, the
/// smallest, the mean and the largest, and where the two extremes are. What
/// a host says of a map to a reader who cannot see it.
///
/// Only a point with a finite value counts, as for the color range. A reduced
/// grid counts the points its file holds, not the repeats its widened raster
/// carries (#244).
#[cfg(feature = "analysis")]
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct FieldSummary {
    /// Grid points with a value. Never zero: a field with none has no summary.
    pub count: u64,
    /// The smallest value.
    pub min: f64,
    /// The mean of the values, each grid point weighted alike. Not an area
    /// mean: on a lat/lon grid the rows near a pole count as much as the
    /// equator's.
    pub mean: f64,
    /// The largest value.
    pub max: f64,
    /// The first grid point holding [`min`](Self::min), in the order the
    /// values are stored.
    pub min_at: SummaryPoint,
    /// How many grid points hold [`min`](Self::min).
    pub min_count: u64,
    /// The first grid point holding [`max`](Self::max), in the order the
    /// values are stored.
    pub max_at: SummaryPoint,
    /// How many grid points hold [`max`](Self::max).
    pub max_count: u64,
}

/// One grid point of a [`FieldSummary`]: its cell, and where it is on the
/// Earth when the grid places it.
#[cfg(feature = "analysis")]
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SummaryPoint {
    /// The column, as a pixel probe names it.
    pub grid_i: u32,
    /// The row, as a pixel probe names it.
    pub grid_j: u32,
    /// Latitude in degrees, `None` when the grid does not place the point:
    /// a grid with no coordinates, or a space view's point past the limb.
    pub lat: Option<f64>,
    /// Longitude in degrees in `[-180, 180)`, `None` exactly when
    /// [`lat`](Self::lat) is.
    pub lon: Option<f64>,
}

/// [`FieldSummary`] of `values` on `source`'s grid, `None` when no grid point
/// has a finite value, or when `values` does not hold one entry per cell of
/// the `ni × nj` grid.
///
/// A point is placed as a pixel probe places its cell: by the grid's forward
/// map, a space view's included, and a reduced grid's point at the longitude
/// the file gives it.
#[cfg(feature = "analysis")]
#[must_use]
pub fn field_summary(source: &Source<'_>, values: &[Option<f64>]) -> Option<FieldSummary> {
    let ni = source.ni as usize;
    let nj = source.nj as usize;
    if ni == 0 || ni.checked_mul(nj) != Some(values.len()) {
        return None;
    }
    let reduced = source.points_per_row.filter(|pl| pl.len() == nj);
    // Whether cell `k` is one of the file's own points, and its value if so.
    let own = |k: usize, v: Option<f64>| -> Option<f64> {
        let v = v.filter(|v| v.is_finite())?;
        match reduced {
            Some(pl) => {
                let len = *pl.get(k / ni)? as usize;
                reduced_source_point(k % ni, len, ni).map(|_| v)
            }
            None => Some(v),
        }
    };
    let mut count = 0u64;
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_k, mut max_k) = (0usize, 0usize);
    let (mut min_count, mut max_count) = (0u64, 0u64);
    for (k, &v) in values.iter().enumerate() {
        let Some(v) = own(k, v) else { continue };
        count += 1;
        if v < min {
            (min, min_k, min_count) = (v, k, 1);
        } else if v == min {
            min_count += 1;
        }
        if v > max {
            (max, max_k, max_count) = (v, k, 1);
        } else if v == max {
            max_count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    // Each value divided by the count before it is added, so a field of
    // values near f64::MAX does not sum to infinity. The sum is compensated
    // (Neumaier's form of Kahan's), so a difference field whose values
    // cancel has a mean near 0 that is not rounding noise.
    let n = count as f64;
    let (mut sum, mut carry) = (0.0f64, 0.0f64);
    for x in values
        .iter()
        .enumerate()
        .filter_map(|(k, &v)| own(k, v))
        .map(|v| v / n)
    {
        let t = sum + x;
        carry += if sum.abs() >= x.abs() {
            (sum - t) + x
        } else {
            (x - t) + sum
        };
        sum = t;
    }
    // Rounding can carry a constant field's mean a hair past its value.
    let mean = (sum + carry).clamp(min, max);
    let place = source.placed().ok().and_then(probe_geolocation);
    let point = |k: usize| {
        let (i, j) = (k % ni, k / ni);
        let at = place.as_ref().and_then(|f| match reduced {
            Some(pl) => reduced_point(f, pl, ni, i, j),
            // `i` and `j` are below the `u32` grid dimensions.
            None => f(i as u32, j as u32),
        });
        SummaryPoint {
            grid_i: i as u32,
            grid_j: j as u32,
            lat: at.map(|(lat, _)| lat),
            lon: at.map(|(_, lon)| normalize_lon(lon)),
        }
    };
    Some(FieldSummary {
        count,
        min,
        mean,
        max,
        min_at: point(min_k),
        min_count,
        max_at: point(max_k),
        max_count,
    })
}

// ---------------------------------------------------------------------------
// Session forwarding
// ---------------------------------------------------------------------------

// Three blocks rather than one because the methods do not share a gate: the
// projection pipeline is `render`, CSV is `analysis`, and `contour_polylines`
// traces with one and projects with the other (#552).
#[cfg(feature = "render")]
impl crate::Session {
    /// Project a decoded field into the target `options` names — see
    /// [`project`].
    pub fn project(
        &self,
        source: &Source<'_>,
        values: &[Option<f64>],
        options: &RenderOptions,
    ) -> Result<Projected, Error> {
        project(source, values, options)
    }

    /// Sample the field under one output pixel — see [`probe_pixel`].
    pub fn probe_pixel(
        &self,
        source: &Source<'_>,
        values: &[Option<f64>],
        options: &RenderOptions,
        px: u32,
        py: u32,
    ) -> Result<Option<PixelProbe>, Error> {
        probe_pixel(source, values, options, px, py)
    }

    /// Geographic polylines projected onto the render raster — see
    /// [`overlay_polylines`].
    pub fn overlay_polylines(
        &self,
        source: &Source<'_>,
        options: &RenderOptions,
        latlon: &[f64],
        ring_lengths: &[u32],
    ) -> Result<ProjectedPolylines, Error> {
        overlay_polylines(source, options, latlon, ring_lengths)
    }
}

#[cfg(all(feature = "render", feature = "analysis"))]
impl crate::Session {
    /// Isolines projected onto the render raster — see [`contour_polylines`].
    pub fn contour_polylines(
        &self,
        source: &Source<'_>,
        values: &[Option<f64>],
        options: &RenderOptions,
        interval: Option<f64>,
    ) -> Result<ProjectedPolylines, Error> {
        contour_polylines(source, values, options, interval)
    }
}

#[cfg(feature = "analysis")]
impl crate::Session {
    /// A decoded field as CSV text — see [`field_csv`].
    pub fn field_csv(
        &self,
        source: &Source<'_>,
        values: &[Option<f64>],
        format: CsvFormat,
    ) -> Result<String, Error> {
        field_csv(source, values, format)
    }

    /// Each row's mean over longitude, as a line against latitude — see
    /// [`zonal_mean`].
    pub fn zonal_mean(
        &self,
        source: &Source<'_>,
        values: &[Option<f64>],
        variable: Option<&str>,
        units: Option<&str>,
    ) -> Result<crate::Line, Error> {
        zonal_mean(source, values, variable, units)
    }
}

#[cfg(all(test, feature = "render"))]
mod resolved_options_tests {
    use super::*;

    fn opts(projection: &str, resampling: &str) -> RenderOptions {
        RenderOptions::new(
            projection.parse().expect("a projection"),
            resampling.parse().expect("a resampling"),
        )
    }

    #[test]
    fn bounds_parse_requires_all_four_edges_and_valid_box() {
        // Complete, valid box → Some.
        let mut o = opts("equirectangular", "nearest");
        o.bounds_lat_min = Some(10.0);
        o.bounds_lat_max = Some(50.0);
        o.bounds_lon_min = Some(-120.0);
        o.bounds_lon_max = Some(-40.0);
        assert_eq!(
            ResolvedOptions::parse(&o).unwrap().bounds,
            Some(LonLatBox {
                lat_min: 10.0,
                lat_max: 50.0,
                lon_min: -120.0,
                lon_max: -40.0,
            })
        );

        // Antimeridian window: lon_min < -180 is allowed (lon_max > lon_min).
        o.bounds_lon_min = Some(-183.0);
        o.bounds_lon_max = Some(-32.0);
        assert!(ResolvedOptions::parse(&o).unwrap().bounds.is_some());

        // Partial box → refused, naming the edge left out (#2766).
        o.bounds_lon_max = None;
        match ResolvedOptions::parse(&o) {
            Err(e @ Error::InvalidOption { .. }) => assert_eq!(
                e.to_string(),
                "the window is missing its east edge: it needs all four edges, or none \
                 for the grid's own window"
            ),
            other => panic!("{:?}", other.map(|r| r.bounds)),
        }

        // No edge → None (the grid's own window).
        o.bounds_lat_min = None;
        o.bounds_lat_max = None;
        o.bounds_lon_min = None;
        assert!(ResolvedOptions::parse(&o).unwrap().bounds.is_none());
        o.bounds_lat_min = Some(10.0);
        o.bounds_lat_max = Some(50.0);

        // A west edge east of the east one crosses the antimeridian (#2695).
        o.bounds_lon_min = Some(50.0);
        o.bounds_lon_max = Some(-50.0);
        assert_eq!(
            ResolvedOptions::parse(&o).unwrap().bounds,
            Some(LonLatBox::new(10.0, 50.0, 50.0, 310.0))
        );
    }

    /// A box that encloses no area is refused, naming it, where it used to
    /// draw the grid's own window with no word (#2695).
    #[test]
    fn a_box_that_encloses_no_area_is_refused() {
        let refused = |b: [f64; 4]| {
            let mut o = opts("equirectangular", "nearest");
            o.bounds_lat_min = Some(b[0]);
            o.bounds_lat_max = Some(b[1]);
            o.bounds_lon_min = Some(b[2]);
            o.bounds_lon_max = Some(b[3]);
            match ResolvedOptions::parse(&o) {
                Err(e @ Error::InvalidOption { .. }) => e.to_string(),
                other => panic!("{b:?}: {other:?}"),
            }
        };
        for b in [
            [0.0, 60.0, 10.0, 10.0],
            [10.0, 10.0, 0.0, 60.0],
            [60.0, 0.0, 0.0, 60.0],
            [0.0, 60.0, 10.0, -350.0],
            [0.0, 60.0, 10.0, -400.0],
            [0.0, f64::NAN, 0.0, 60.0],
            [0.0, 60.0, f64::NEG_INFINITY, 60.0],
        ] {
            let message = refused(b);
            assert!(message.contains("encloses no area"), "{b:?}: {message}");
        }
        assert!(
            refused([0.0, 60.0, 10.0, 10.0]).contains("latitude 0 to 60, longitude 10 to 10"),
            "the box is named as sent"
        );
    }

    #[test]
    fn parses_valid_combinations() {
        let r = ResolvedOptions::parse(&opts("source", "nearest")).expect("source/nearest");
        assert!(matches!(r.target, TargetKind::Source));
        assert_eq!(r.resampling, Resampling::Nearest);

        let r = ResolvedOptions::parse(&opts("equirectangular", "bilinear")).expect("eqr/bilinear");
        assert!(matches!(
            r.target,
            TargetKind::Warp(WarpTarget::Equirectangular)
        ));
        assert_eq!(r.resampling, Resampling::Bilinear);

        let r = ResolvedOptions::parse(&opts("web_mercator", "nearest")).expect("merc/nearest");
        assert!(matches!(
            r.target,
            TargetKind::Warp(WarpTarget::WebMercator)
        ));

        // Azimuthal targets resolve their preset into concrete parameters.
        let r = ResolvedOptions::parse(&opts("orthographic", "nearest")).expect("ortho/nearest");
        assert!(matches!(
            r.target,
            TargetKind::Warp(WarpTarget::Orthographic { lat0, lon0 }) if lat0 == 0.0 && lon0 == 0.0
        ));
        let r =
            ResolvedOptions::parse(&opts("polar_stereographic", "nearest")).expect("polar/nearest");
        assert!(matches!(
            r.target,
            TargetKind::Warp(WarpTarget::PolarStereographic {
                hemisphere: fieldglass_core::Hemisphere::North,
                ..
            })
        ));
    }

    #[test]
    fn orthographic_preset_selects_center() {
        let mut o = opts("orthographic", "nearest");
        o.projection_preset = Some("pacific".parse().expect("a preset"));
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::Orthographic { lat0, lon0 }) if lat0 == 0.0 && lon0 == 180.0
        ));
        o.projection_preset = Some("indian".parse().expect("a preset"));
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::Orthographic { lat0, lon0 }) if lat0 == 0.0 && lon0 == 90.0
        ));
        o.projection_preset = Some("americas".parse().expect("a preset"));
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::Orthographic { lat0, lon0 }) if lat0 == 0.0 && lon0 == 270.0
        ));
        o.projection_preset = Some("north_pole".parse().expect("a preset"));
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::Orthographic { lat0, .. }) if lat0 == 90.0
        ));
        // No preset is the Atlantic default. An unknown name no longer falls
        // back to it: it does not parse (#1075).
        assert!("nonsense".parse::<ProjectionPreset>().is_err());
        o.projection_preset = None;
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::Orthographic { lat0, lon0 }) if lat0 == 0.0 && lon0 == 0.0
        ));
    }

    #[test]
    fn polar_stereographic_preset_selects_hemisphere() {
        let mut o = opts("polar_stereographic", "nearest");
        o.projection_preset = Some("south".parse().expect("a preset"));
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::PolarStereographic {
                hemisphere: fieldglass_core::Hemisphere::South,
                ..
            })
        ));
    }

    #[test]
    fn orthographic_free_form_center_overrides_preset() {
        // A free-form center is honored verbatim, with no preset present.
        let mut o = opts("orthographic", "nearest");
        o.center_lat = Some(37.5);
        o.center_lon = Some(-122.25);
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::Orthographic { lat0, lon0 })
                if lat0 == 37.5 && lon0 == -122.25
        ));

        // Free-form center wins over a preset that would say otherwise.
        o.projection_preset = Some("pacific".parse().expect("a preset"));
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::Orthographic { lat0, lon0 })
                if lat0 == 37.5 && lon0 == -122.25
        ));

        // Each component falls back independently: lon free-form, lat from preset.
        o.center_lat = None;
        o.center_lon = Some(10.0);
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            // "pacific" preset is (0.0, 180.0); lon overridden to 10, lat from preset.
            TargetKind::Warp(WarpTarget::Orthographic { lat0, lon0 })
                if lat0 == 0.0 && lon0 == 10.0
        ));
    }

    #[test]
    fn polar_stereographic_free_form_central_meridian() {
        // center_lon sets the central meridian; hemisphere still from the preset.
        let mut o = opts("polar_stereographic", "nearest");
        o.projection_preset = Some("south".parse().expect("a preset"));
        o.center_lon = Some(-45.0);
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::PolarStereographic { hemisphere: fieldglass_core::Hemisphere::South, lon0 })
                if lon0 == -45.0
        ));

        // No center_lon → central meridian defaults to 0°.
        o.center_lon = None;
        assert!(matches!(
            ResolvedOptions::parse(&o).unwrap().target,
            TargetKind::Warp(WarpTarget::PolarStereographic { hemisphere: fieldglass_core::Hemisphere::South, lon0 })
                if lon0 == 0.0
        ));
    }

    #[test]
    fn world_targets_take_the_central_meridian_from_center_lon() {
        // center_lon sets the central meridian; no preset applies to these.
        for (name, lon0) in [
            ("mollweide", -100.0),
            ("robinson", 25.0),
            ("equal_earth", 0.0),
        ] {
            let mut o = opts(name, "nearest");
            o.center_lon = Some(lon0);
            let got = match ResolvedOptions::parse(&o).unwrap().target {
                TargetKind::Warp(WarpTarget::Mollweide { lon0 })
                | TargetKind::Warp(WarpTarget::Robinson { lon0 })
                | TargetKind::Warp(WarpTarget::EqualEarth { lon0 }) => lon0,
                other => panic!("{name} did not resolve to a world target: {other:?}"),
            };
            assert_eq!(got, lon0, "{name} central meridian");
        }

        // Each name must resolve to *its own* target, not merely to some world
        // target — a copy-paste slip in the parse arms would pass the loop above.
        assert!(matches!(
            ResolvedOptions::parse(&opts("mollweide", "nearest"))
                .unwrap()
                .target,
            TargetKind::Warp(WarpTarget::Mollweide { .. })
        ));
        assert!(matches!(
            ResolvedOptions::parse(&opts("robinson", "nearest"))
                .unwrap()
                .target,
            TargetKind::Warp(WarpTarget::Robinson { .. })
        ));
        assert!(matches!(
            ResolvedOptions::parse(&opts("equal_earth", "nearest"))
                .unwrap()
                .target,
            TargetKind::Warp(WarpTarget::EqualEarth { .. })
        ));

        // No center_lon → central meridian defaults to 0° (Greenwich-centered).
        assert!(matches!(
            ResolvedOptions::parse(&opts("robinson", "nearest"))
                .unwrap()
                .target,
            TargetKind::Warp(WarpTarget::Robinson { lon0 }) if lon0 == 0.0
        ));
    }

    /// A lookup grid's array shape says nothing about its geography, so the box
    /// raster takes its shape from the window instead (#515).
    #[test]
    fn a_box_raster_takes_its_shape_from_the_window_not_the_array() {
        // The NOAA-21 half orbit: 96 fields of view by 768 scan lines, over a
        // window 355° wide and 117° tall. Drawn at the array's shape that is a
        // 3:1 area in a 1:8 raster — more than twentyfold too tall.
        let (w, h) = box_raster_dims(
            96,
            768,
            degree_aspect(LonLatBox::new(-89.93, 26.79, -30.33, 324.58)),
        );
        let aspect = f64::from(w) / f64::from(h);
        let want = (324.58 - -30.33) / (26.79 - -89.93);
        assert!(
            (aspect - want).abs() / want < 0.01,
            "raster {w}x{h} has aspect {aspect}, window wants {want}"
        );
        // Nothing is downsampled: the longer edge keeps the source's longer edge.
        assert_eq!(
            w.max(h),
            768,
            "long edge should be the source's, got {w}x{h}"
        );

        // A window taller than it is wide puts the source's long edge on height.
        let (w, h) = box_raster_dims(
            96,
            768,
            degree_aspect(LonLatBox::new(-80.0, 80.0, 0.0, 40.0)),
        );
        assert_eq!(h, 768);
        assert!(
            w < h,
            "a tall window must not produce a wide raster: {w}x{h}"
        );

        // Degenerate windows have no aspect to honor, so the source shape stands
        // rather than collapsing the raster.
        assert_eq!(
            box_raster_dims(
                96,
                768,
                degree_aspect(LonLatBox::new(10.0, 10.0, 0.0, 40.0))
            ),
            (96, 768)
        );
        assert_eq!(
            box_raster_dims(96, 768, degree_aspect(LonLatBox::new(0.0, 10.0, 5.0, 5.0))),
            (96, 768)
        );
        assert_eq!(
            box_raster_dims(
                96,
                768,
                degree_aspect(LonLatBox::new(0.0, f64::NAN, 0.0, 40.0))
            ),
            (96, 768)
        );
    }

    /// A grid smaller than the display floor has its window's aspect rounded
    /// at the floor, not at its own size (#2650): a 2 × 2 grid has two pixels
    /// to show any shape with.
    #[test]
    fn a_small_grid_takes_its_window_shape_at_the_display_floor() {
        let tall = LonLatBox::new(36.0, 37.5, 20.0, 21.0);
        assert_eq!(box_raster_dims(2, 2, degree_aspect(tall)), (480, 720));
        let narrow = LonLatBox::new(37.0, 37.001, 20.0, 21.0);
        assert_eq!(box_raster_dims(2, 2, degree_aspect(narrow)), (720, 1));
        // Past the floor, the source's own long edge stands.
        assert_eq!(box_raster_dims(1000, 10, degree_aspect(tall)).1, 1000);
        // And the floor leaves what it is given alone.
        assert_eq!(
            raise_to_min_raster(box_raster_dims(2, 2, degree_aspect(tall))),
            (480, 720)
        );
    }

    /// An array grid drawn in a window's shape keeps its own width, and is
    /// rounded at the display floor (#2664).
    #[test]
    fn an_array_grid_keeps_its_width_in_the_windows_shape() {
        // Past the floor, the width is `ni` whatever the shape: a tall window
        // inside the grid's long edge does not take columns away.
        assert_eq!(
            array_raster_dims(1_000, 500, 1_000.0, Some(0.5), 2_000.0, DisplayFloor::On),
            (1_000, 2_000)
        );
        assert_eq!(
            array_raster_dims(1_000, 500, 1_000.0, Some(4.0), 1_000.0, DisplayFloor::On),
            (1_000, 250)
        );
        // Under it, both edges scale together before rounding.
        assert_eq!(
            array_raster_dims(20, 20, 20.0, Some(0.48), 20.0, DisplayFloor::On),
            (346, 720)
        );
        assert_eq!(
            array_raster_dims(40, 20, 40.0, Some(1.5), 40.0, DisplayFloor::On),
            (720, 480)
        );
        // No proportions, or no columns, keep the array's own shape.
        assert_eq!(
            array_raster_dims(40, 20, 40.0, None, 40.0, DisplayFloor::On),
            (40, 20)
        );
        assert_eq!(
            array_raster_dims(0, 20, 0.0, Some(1.0), 20.0, DisplayFloor::On),
            (0, 20)
        );
        // With the floor off, as `Session::warp` sizes it (#2688), nothing is
        // scaled up: the covered columns, and the rows the aspect gives them.
        assert_eq!(
            array_raster_dims(20, 20, 20.0, Some(0.48), 42.0, DisplayFloor::Off),
            (20, 42)
        );
        assert_eq!(
            array_raster_dims(1_440, 721, 4.0, Some(0.02), 1_440.0, DisplayFloor::Off),
            (4, 200)
        );
        assert_eq!(
            array_raster_dims(40, 20, 40.0, None, 40.0, DisplayFloor::Off),
            (40, 20)
        );
    }

    /// A raster taller than its height cap is scaled down to it, both edges
    /// together, and to no less than the floor where one applies (#2703).
    #[test]
    fn an_array_grids_height_is_held_to_its_cap() {
        // The 1000 × 500 grid's tall window above, held to 1000 rows:
        // 1000 × 2000 scaled by 1000 / 2000 is 500 × 1000.
        assert_eq!(
            array_raster_dims(1_000, 500, 1_000.0, Some(0.5), 1_000.0, DisplayFloor::On),
            (500, 1_000)
        );
        // One column at a 1:60,000 aspect is 1 × 60,000; held to 1440 it is
        // 1 × 1440, the width 1440 / 60,000 of a pixel kept at one. The floor
        // does not lower the cap and the cap does not lower the floor.
        let sliver = 1.0 / 60_000.0;
        assert_eq!(
            array_raster_dims(1_440, 721, 1.0, Some(sliver), 1_440.0, DisplayFloor::On),
            (1, 1_440)
        );
        assert_eq!(
            array_raster_dims(1_440, 721, 1.0, Some(sliver), 1_440.0, DisplayFloor::Off),
            (1, 1_440)
        );
        // Under the floor the cap is the floor: held to 30 rows, that column
        // is 1 × 720 with the floor, 1 × 30 without.
        assert_eq!(
            array_raster_dims(2, 30, 1.0, Some(sliver), 30.0, DisplayFloor::On),
            (1, 720)
        );
        assert_eq!(
            array_raster_dims(2, 30, 1.0, Some(sliver), 30.0, DisplayFloor::Off),
            (1, 30)
        );
        // The cap is on the height, not the long edge: a wide raster
        // 1440 × 144 held to 100 rows is 1000 × 100.
        assert_eq!(
            array_raster_dims(1_440, 721, 1_440.0, Some(10.0), 100.0, DisplayFloor::Off),
            (1_000, 100)
        );
        // Exactly at the cap: unchanged.
        assert_eq!(
            array_raster_dims(1_440, 721, 1_440.0, Some(1.0), 1_440.0, DisplayFloor::Off),
            (1_440, 1_440)
        );
        // A cap equal to the height but for rounding leaves it alone: 4.5
        // columns stay 5, where scaled by the cap they would round to 4.
        assert_eq!(
            array_raster_dims(
                10,
                10,
                4.5,
                Some(1.0),
                4.5 * (1.0 - 1e-12),
                DisplayFloor::Off
            ),
            (5, 5)
        );
        // A window so narrow that `1 / aspect` overflows is infinitely tall:
        // it takes the cap, not a NaN scale's 1 × 1.
        assert_eq!(
            array_raster_dims(1_440, 721, 1.0, Some(1e-320), 240.0, DisplayFloor::Off),
            (1, 240)
        );
        assert_eq!(
            array_raster_dims(1_440, 721, 1.0, Some(1e-320), 240.0, DisplayFloor::On),
            (1, 720)
        );
    }

    /// The rows a grid's density gives a window, and the fallback for a
    /// grid with no span down (#2703).
    #[test]
    fn a_window_holds_the_rows_the_grids_density_gives_it() {
        // 721 rows over 180°: 240.3 in 60°, 1442 in a window twice as tall.
        assert!((rows_over(721.0, 180.0, 60.0, 1_440, 721) - 240.333).abs() < 1e-3);
        assert!((rows_over(721.0, 180.0, 360.0, 1_440, 721) - 1_442.0).abs() < 1e-9);
        // A single row: `max(ni, nj)`.
        assert_eq!(rows_over(1.0, 0.0, 50.0, 16, 1), 16.0);
        assert_eq!(rows_over(1.0, 1e-320, 50.0, 16, 1), 16.0);
        // A span the wrong way round, as a degenerate window has: the same.
        assert_eq!(rows_over(1.0, -1.0, 50.0, 16, 1), 16.0);
    }

    /// A Bounds window's shape is scaled by how the grid's `ni × nj` differs
    /// from its own window's shape, so a box over that window is `ni × nj`.
    #[test]
    fn a_window_covers_its_share_of_the_grids_columns() {
        let own = LonLatBox::new(-90.0, 90.0, 0.0, 359.0);
        let cover = |lon_min, lon_max| {
            covered_columns(360, LonLatBox::new(0.0, 10.0, lon_min, lon_max), own)
        };
        assert_eq!(cover(0.0, 359.0), 360.0, "its own window: every column");
        assert!(
            (cover(0.0, 35.9) - 36.0).abs() < 1e-9,
            "{}",
            cover(0.0, 35.9)
        );
        // Wider than the grid, zoomed out past it: still `ni`, as before.
        assert_eq!(cover(-180.0, 540.0), 360.0);
        // Narrower than a column: one.
        assert_eq!(cover(0.0, 0.1), 1.0);
        // No span of its own, or none in the window: `ni`, or one.
        let line = LonLatBox::new(-90.0, 90.0, 5.0, 5.0);
        assert_eq!(covered_columns(1, line, line), 1.0);
        assert_eq!(covered_columns(360, own, line), 360.0);
    }

    /// A rotated or projected grid's own window is drawn with the pixels its
    /// floored copy had, past the floor about one pixel a cell, in its shape
    /// in degrees, whatever its `ni × nj` (#2683):
    /// HRRR's 1,905,141 cells over a 73.18° by 31.48° window are 2105
    /// columns, where its `ni` is 1799. The same cells across the other way
    /// are as many columns over a window as tall as that one is wide, so the
    /// grid's `i` axis plays no part.
    #[test]
    fn a_reshaped_grid_keeps_its_copys_pixels_in_its_windows_shape() {
        // HRRR's window to 0.01°, so 2104 here where the whole window gives 2105.
        let hrrr = LonLatBox::new(21.14, 52.62, -134.10, -60.92);
        assert_eq!(reshaped_columns(1799, 1059, hrrr, DisplayFloor::On), 2104);
        assert_eq!(reshaped_columns(1059, 1799, hrrr, DisplayFloor::On), 2104);
        let upright = LonLatBox::new(0.0, 73.18, 0.0, 31.48);
        assert_eq!(reshaped_columns(1799, 1059, upright, DisplayFloor::On), 905);
        // A window with no proportions is taken as square, and a grid under
        // the floor has the pixels of its copy raised to it: 720 × 720.
        let line = LonLatBox::new(10.0, 10.0, 0.0, 5.0);
        assert_eq!(reshaped_columns(30, 30, line, DisplayFloor::On), 720);
        // NAM 218's 614 × 428 copy was raised to 720 × 502, so over its
        // 2.11:1 window it is 873 columns, not the 744 its cells would give.
        let nam = LonLatBox::new(12.19, 61.31, -152.88, -49.42);
        assert_eq!(reshaped_columns(614, 428, nam, DisplayFloor::On), 873);
        // With the floor off (#2688) the budget is the cells themselves.
        assert_eq!(reshaped_columns(614, 428, nam, DisplayFloor::Off), 744);
        assert_eq!(reshaped_columns(30, 30, line, DisplayFloor::Off), 30);
        assert_eq!(reshaped_columns(1799, 1059, hrrr, DisplayFloor::Off), 2104);
    }

    #[test]
    fn a_bounds_window_scales_by_the_grids_own_shape() {
        // 16 × 31 cells of 2°, whose centers span 30° by 60°.
        let own = LonLatBox::new(0.0, 60.0, 0.0, 30.0);
        let same = bounds_array_aspect(16, 31, own, own).expect("proportions");
        assert!((same - 16.0 / 31.0).abs() < 1e-12, "{same}");
        let wide = LonLatBox::new(0.0, 30.0, 0.0, 30.0);
        let got = bounds_array_aspect(16, 31, wide, own).expect("proportions");
        assert!((got - 2.0 * 16.0 / 31.0).abs() < 1e-12, "{got}");
        // No proportions of its own, or no rows or columns: the window's.
        let flat = LonLatBox::new(10.0, 10.0, 0.0, 30.0);
        assert_eq!(bounds_array_aspect(16, 31, wide, flat), Some(1.0));
        assert_eq!(bounds_array_aspect(16, 0, wide, own), Some(1.0));
        assert_eq!(bounds_array_aspect(0, 31, wide, own), Some(1.0));
        assert_eq!(bounds_array_aspect(16, 31, flat, own), None);
    }

    #[test]
    fn world_raster_keeps_each_projections_true_proportions() {
        // Height is the source's larger edge; width follows the projection's own
        // aspect, so the three world maps are *not* interchangeable rasters.
        assert_eq!(
            world_raster_dims(100, 400, Mollweide::ASPECT_RATIO),
            (800, 400)
        );
        assert_eq!(
            world_raster_dims(100, 400, Robinson::ASPECT_RATIO),
            (789, 400)
        );
        assert_eq!(
            world_raster_dims(100, 400, EqualEarth::ASPECT_RATIO),
            (822, 400)
        );
        // A degenerate source stays degenerate rather than wrapping.
        assert_eq!(world_raster_dims(0, 0, Robinson::ASPECT_RATIO), (0, 0));
    }

    /// A source whose world raster falls short of the display floor has the
    /// projection's ratio rounded at the floor, not at its own size (#2660):
    /// a source whose longer edge is 2 cells has 4 pixels across to show
    /// 1.97:1 with.
    #[test]
    fn a_small_source_takes_its_world_maps_shape_at_the_display_floor() {
        assert_eq!(world_raster_dims(2, 1, Mollweide::ASPECT_RATIO), (720, 360));
        assert_eq!(world_raster_dims(2, 1, Robinson::ASPECT_RATIO), (720, 365));
        assert_eq!(
            world_raster_dims(2, 1, EqualEarth::ASPECT_RATIO),
            (720, 350)
        );
        // 26 × 14, the HEALPix `Nside 4` case of #514, was 51 × 26 here
        // and drawn 720 × 367.
        assert_eq!(
            world_raster_dims(26, 14, Robinson::ASPECT_RATIO),
            (720, 365)
        );
        // Just past the floor, the source's own height stands.
        assert_eq!(
            world_raster_dims(366, 1, Robinson::ASPECT_RATIO),
            (722, 366)
        );
        // And the floor leaves what it is given alone.
        assert_eq!(
            raise_to_min_raster(world_raster_dims(2, 1, Robinson::ASPECT_RATIO)),
            (720, 365)
        );
    }

    /// A width without a height, or the other way round, is a refusal rather
    /// than a silent fallback (#465).
    ///
    /// Deliberately *unlike* the four `bounds_*` edges beside it, which do fall
    /// back: three edges cannot make a box and "the grid's own extent" is the
    /// natural completion, where a width with no height has no completion that
    /// is not invented.
    #[test]
    fn an_output_size_is_both_edges_or_neither() {
        assert_eq!(resolve_output_size(None, None).unwrap(), None);
        assert_eq!(
            resolve_output_size(Some(512), Some(384)).unwrap(),
            Some((512, 384))
        );

        // The distinguishing phrase, not the bare word: both refusals mention
        // both edges, so searching for `"height"` alone would stay green with
        // the two arms swapped.
        for (w, h, missing) in [
            (Some(512), None, "with no height"),
            (None, Some(384), "with no width"),
        ] {
            let err = resolve_output_size(w, h).expect_err("one edge alone is not a raster");
            assert_eq!(err.code(), "invalid_option");
            assert!(
                format!("{err}").contains(missing),
                "the refusal should say {missing:?}, got {err}"
            );
        }
    }

    /// A raster this build cannot make is refused, not clamped to one it can
    /// (#465).
    #[test]
    fn an_output_size_with_no_pixels_or_too_many_is_refused() {
        for (w, h) in [(0, 512), (512, 0), (0, 0)] {
            let err = resolve_output_size(Some(w), Some(h))
                .expect_err("a zero edge has no pixels to paint");
            assert_eq!(err.code(), "invalid_option");
        }

        // The allocation ceiling. Refused on every target, because
        // `u32::MAX² × 8` is past `isize::MAX` on a 64-bit host too.
        let err = resolve_output_size(Some(u32::MAX), Some(u32::MAX))
            .expect_err("a raster of 1.8 × 10¹⁹ pixels is not one anything allocates");
        assert_eq!(err.code(), "invalid_option");
        assert!(
            format!("{err}").contains("larger than this target can allocate"),
            "got {err}"
        );
    }

    /// The bound is on *bytes*, not on the pixel count, and the difference is
    /// the whole point of it on a 32-bit target (#465).
    ///
    /// Driven against an injected ceiling rather than `isize::MAX`, because the
    /// wasm32 case cannot be reached on the host the suite runs on: a raster of
    /// 16384 × 16385 is 2.7 × 10⁸ pixels — comfortably inside `u32`, so a
    /// pixel-count guard admits it — and 2.1 GB of `f64`, which is past
    /// `isize::MAX` there and panics with "capacity overflow" inside the warp.
    #[test]
    fn the_allocation_bound_counts_bytes_not_pixels() {
        // Both ceilings are named as literals rather than as `isize::MAX`,
        // because this test also *runs* on `wasm32-wasip1` — where `isize::MAX`
        // is the 32-bit one, so writing it for the 64-bit case would assert the
        // opposite of what it says. That the suite runs on a 32-bit target is
        // exactly why the distinction below is worth pinning.
        const WASM32_CEILING: u64 = i32::MAX as u64;
        const HOST64_CEILING: u64 = i64::MAX as u64;

        assert!(
            !raster_is_allocatable(16_384, 16_385, WASM32_CEILING),
            "268 million pixels of f64 is 2.1 GB and does not fit a 32-bit isize"
        );
        // The same raster is fine where the ceiling is 64-bit, so the bound is
        // the target's and not a blanket cap.
        assert!(raster_is_allocatable(16_384, 16_385, HOST64_CEILING));

        // Either side of the wasm32 limit, exactly: 8 bytes a pixel.
        let last_that_fits = WASM32_CEILING / WIDEST_RASTER_ELEMENT;
        let w = u32::try_from(last_that_fits).expect("the limit is under u32::MAX");
        assert!(raster_is_allocatable(w, 1, WASM32_CEILING));
        assert!(!raster_is_allocatable(w + 1, 1, WASM32_CEILING));

        // A raster whose byte count overflows `u64` saturates rather than
        // wrapping into a value that looks small enough.
        assert!(!raster_is_allocatable(u32::MAX, u32::MAX, u64::MAX - 1));

        // And the ceiling the resolver actually applies is this target's, so the
        // same request is answered differently on wasm32 and on a 64-bit host —
        // which is the point of the whole guard.
        assert!(raster_is_allocatable(16_384, 16_385, isize::MAX as u64) == (usize::BITS == 64));
    }

    /// A global lat/lon geometry, for the target-building tests below.
    ///
    /// Its own `ni`/`nj` do not set the *output* raster — `build_warp_target`
    /// takes the source array's shape separately — though they are read, along
    /// with the corners, by `is_periodic_x` and `render_window`. What the
    /// dimension assertions below turn on is the family: not a `Lookup`, so the
    /// box targets read the source shape rather than the window's.
    fn global_latlon() -> GridGeometry {
        GridGeometry::LatLon(fieldglass_core::LatLonParams {
            ni: 1440,
            nj: 721,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 359.75,
        })
    }

    /// A parsed request for `projection`, at an optional named size.
    fn sized_options(projection: &str, size: Option<(u32, u32)>) -> ResolvedOptions {
        let mut o = opts(projection, "nearest");
        if let Some((width, height)) = size {
            o.width = Some(width);
            o.height = Some(height);
        }
        ResolvedOptions::parse(&o).expect("the options parse")
    }

    /// The caller's raster is the answer for the two box targets: it replaces
    /// the derived shape *and* the display floor, so 512 × 512 is 512 × 512
    /// (#465).
    #[test]
    fn a_named_output_size_is_the_box_targets_raster() {
        let geometry = global_latlon();
        for (name, target) in [
            ("equirectangular", WarpTarget::Equirectangular),
            ("web_mercator", WarpTarget::WebMercator),
        ] {
            let at = |ni, nj, size| {
                build_warp_target(target, ni, nj, &geometry, false, &sized_options(name, size))
                    .expect("the target builds")
                    .0
                    .dims()
            };
            assert_eq!(at(1440, 721, Some((512, 384))), (512, 384), "{name}");

            // Below the 720-pixel display floor, and it stays there: a caller
            // who asked for 64 × 48 and got 720 × 540 did not get the raster
            // they asked for. A caller who wants the floor leaves the size
            // unset, which the next assertions cover.
            assert_eq!(
                at(1440, 721, Some((64, 48))),
                (64, 48),
                "{name} below the floor"
            );

            // Unset is unchanged: the source's own shape on Equirectangular,
            // floored as before. Web Mercator takes the window's shape on the
            // map at the same long edge, and the whole ±85.0511° band is
            // square there (#2664).
            let (unset, floored) = match target {
                WarpTarget::WebMercator => ((1440, 1440), (720, 720)),
                _ => ((1440, 721), raise_to_min_raster((26, 14))),
            };
            assert_eq!(at(1440, 721, None), unset, "{name} with no size");
            assert_eq!(
                at(26, 14, None),
                floored,
                "{name} keeps the display floor when no size is named"
            );
        }
    }

    /// The azimuthal and world targets keep the aspect their projection fixes,
    /// so a size named alongside one of them is ignored rather than refused —
    /// the same way a `projection_preset` on a box target is (#465).
    #[test]
    fn the_azimuthal_and_world_targets_ignore_a_named_output_size() {
        let geometry = global_latlon();
        for name in [
            "orthographic",
            "polar_stereographic",
            "mollweide",
            "robinson",
            "equal_earth",
        ] {
            let dims = |size| {
                let resolved = sized_options(name, size);
                let TargetKind::Warp(target) = resolved.target else {
                    panic!("{name} is not a warp target");
                };
                build_warp_target(target, 1440, 721, &geometry, false, &resolved)
                    .expect("the target builds")
                    .0
                    .dims()
            };
            let sized = dims(Some((512, 384)));
            assert_eq!(sized, dims(None), "{name} should not read the size");
            assert_ne!(
                sized,
                (512, 384),
                "{name} must not have taken the size after all"
            );
        }
    }

    /// Every raster an arm derives from the grid stays inside the pixel budget
    /// and keeps its aspect (#918). A 100,000 × 2 grid asked the world targets
    /// for 200,000 × 100,000 and the discs for 100,000²; a 70,000² source asks
    /// the box targets for itself. Checked through the built target's
    /// dimensions, so nothing of that size is allocated here.
    #[test]
    fn every_derived_raster_stays_inside_the_pixel_budget() {
        let geometry = global_latlon();
        for (name, ni, nj) in [
            ("equirectangular", 70_000, 70_000),
            ("web_mercator", 70_000, 70_000),
            ("orthographic", 100_000, 2),
            ("polar_stereographic", 100_000, 2),
            ("mollweide", 100_000, 2),
            ("robinson", 100_000, 2),
            ("equal_earth", 100_000, 2),
        ] {
            let resolved = sized_options(name, None);
            let TargetKind::Warp(target) = resolved.target else {
                panic!("{name} is not a warp target");
            };
            let (built, _) = build_warp_target(target, ni, nj, &geometry, false, &resolved)
                .expect("the target builds");
            let (w, h) = built.dims();
            assert!(
                u64::from(w) * u64::from(h) <= MAX_DERIVED_RASTER_PIXELS,
                "{name}: {w} × {h} is past the budget"
            );
            // Scaled, not shrunk to nothing: within a pixel's rounding of the
            // budget, at the aspect the arm asked for.
            assert!(
                u64::from(w) * u64::from(h) > MAX_DERIVED_RASTER_PIXELS / 2,
                "{name}: {w} × {h} is far under the budget"
            );
            let want = match name {
                "mollweide" => Mollweide::ASPECT_RATIO,
                "robinson" => Robinson::ASPECT_RATIO,
                "equal_earth" => EqualEarth::ASPECT_RATIO,
                // The box targets here are square sources; the discs are square.
                _ => 1.0,
            };
            let aspect = f64::from(w) / f64::from(h);
            assert!(
                (aspect - want).abs() / want < 0.001,
                "{name}: {w} × {h} has aspect {aspect}, wanted {want}"
            );
        }
        // A grid at the size real files reach is drawn as before.
        let resolved = sized_options("mollweide", None);
        let TargetKind::Warp(target) = resolved.target else {
            unreachable!()
        };
        let (built, _) = build_warp_target(target, 3600, 1801, &geometry, false, &resolved)
            .expect("the target builds");
        assert_eq!(
            built.dims(),
            world_raster_dims(3600, 1801, Mollweide::ASPECT_RATIO)
        );
    }

    /// The budget's own arithmetic, including the degenerate aspects (#918).
    #[test]
    fn a_raster_past_the_budget_is_scaled_into_it() {
        assert_eq!(fit_derived_raster((7200, 3600)), (7200, 3600));
        assert_eq!(fit_derived_raster((0, 0)), (0, 0));
        for dims in [
            (200_000, 100_000),
            (u32::MAX, u32::MAX),
            (u32::MAX, 1),
            (1, u32::MAX),
            (70_000, 70_000),
        ] {
            let (w, h) = fit_derived_raster(dims);
            assert!(w >= 1 && h >= 1, "{dims:?} → {w} × {h}");
            assert!(
                u64::from(w) * u64::from(h) <= MAX_DERIVED_RASTER_PIXELS,
                "{dims:?} → {w} × {h}"
            );
        }
    }

    /// The floor raises a coarse raster to display scale and leaves everything
    /// else alone (#514).
    #[test]
    fn the_raster_floor_raises_only_what_is_below_it() {
        // A HEALPix Nside 4 field resamples to 26 × 14, the case in the report.
        let (w, h) = raise_to_min_raster((26, 14));
        assert_eq!(w, MIN_REPROJECTED_LONG_EDGE, "long edge lands on the floor");
        let aspect = f64::from(w) / f64::from(h);
        assert!(
            (aspect - 26.0 / 14.0).abs() / (26.0 / 14.0) < 0.01,
            "the source's aspect should survive, got {w}x{h}"
        );

        // Real forecast grids are already past the floor and must not move: a
        // silent resample of GFS or HRRR would be a far worse bug than the one
        // this fixes.
        assert_eq!(raise_to_min_raster((1440, 721)), (1440, 721), "GFS");
        assert_eq!(raise_to_min_raster((1799, 1059)), (1799, 1059), "HRRR");
        assert_eq!(raise_to_min_raster((2880, 1440)), (2880, 1440), "GFS world");

        // Exactly on the floor is already floored — no off-by-one rescale.
        assert_eq!(
            raise_to_min_raster((MIN_REPROJECTED_LONG_EDGE, 100)),
            (MIN_REPROJECTED_LONG_EDGE, 100)
        );

        // A square target stays square, so an azimuthal disc stays circular.
        let (w, h) = raise_to_min_raster((4, 4));
        assert_eq!(
            (w, h),
            (MIN_REPROJECTED_LONG_EDGE, MIN_REPROJECTED_LONG_EDGE)
        );

        // A degenerate raster stays degenerate, as `world_raster_dims` promises.
        assert_eq!(raise_to_min_raster((0, 0)), (0, 0));
        assert_eq!(raise_to_min_raster((0, 40)), (0, 40));
        assert_eq!(raise_to_min_raster((40, 0)), (40, 0));
    }

    /// Scaling to a *long* edge bounds the result: whatever the aspect, the
    /// short edge cannot pass the floor either, so the floor can never ask for
    /// more than `720 × 720` pixels.
    #[test]
    fn the_raster_floor_cannot_explode_an_extreme_aspect() {
        for dims in [(1, 700), (700, 1), (1, 1), (3, 719), (719, 3), (2, 2)] {
            let (w, h) = raise_to_min_raster(dims);
            assert_eq!(
                w.max(h),
                MIN_REPROJECTED_LONG_EDGE,
                "{dims:?} should reach the floor, got {w}x{h}"
            );
            assert!(
                w <= MIN_REPROJECTED_LONG_EDGE && h <= MIN_REPROJECTED_LONG_EDGE,
                "{dims:?} produced {w}x{h}, past the 720x720 bound"
            );
            assert!(w >= 1 && h >= 1, "{dims:?} collapsed an edge to zero");
        }
    }

    #[test]
    fn colormap_defaults_to_viridis_and_resolves_by_name() {
        // A caller that never sets a colormap renders exactly as before.
        let o = opts("source", "nearest");
        let r = ResolvedOptions::parse(&o).expect("default colormap");
        assert_eq!(r.colormap.name(), "viridis");
        assert!(!r.reverse_colormap);

        // Every registered name resolves to itself, so the picker and the
        // renderer can't disagree about what a name means.
        for c in fieldglass_core::colormap::colormaps() {
            let mut o = opts("source", "nearest");
            o.colormap = Some(c.name().to_string());
            o.reverse_colormap = Some(true);
            let r = ResolvedOptions::parse(&o).expect("registered colormap");
            assert_eq!(r.colormap.name(), c.name());
            assert!(r.reverse_colormap);
        }
    }

    #[test]
    fn a_colormap_table_resolves_to_the_colormap_it_describes() {
        for c in fieldglass_core::colormap::colormaps() {
            let mut o = opts("source", "nearest");
            o.colormap_table = Some(c.lut(crate::RampOrder::Forward).to_vec());
            let r = ResolvedOptions::parse(&o).expect("a 768-byte table");
            assert_eq!(
                r.colormap.lut(crate::RampOrder::Forward),
                c.lut(crate::RampOrder::Forward),
                "{}",
                c.name()
            );
        }

        let mut both = opts("source", "nearest");
        both = both.with_colormap(crate::ColormapChoice::Named("viridis".into()));
        both.colormap_table = Some(vec![0; 768]);
        let err = ResolvedOptions::parse(&both).expect_err("a name and a table");
        assert!(matches!(err, Error::InvalidOption { .. }), "{err}");

        let mut short = opts("source", "nearest");
        short.colormap_table = Some(vec![0; 3]);
        let err = ResolvedOptions::parse(&short).expect_err("a short table");
        assert!(err.to_string().contains("holds 3 bytes"), "{err}");
    }

    #[test]
    fn rejects_unknown_colormap_naming_the_known_ones() {
        let mut o = opts("source", "nearest");
        o = o.with_colormap(crate::ColormapChoice::Named("jet".into()));
        let err = ResolvedOptions::parse(&o).expect_err("unknown colormap must error");
        let msg = err.to_string();
        assert!(msg.contains("unknown colormap"), "{msg}");
        // The message must list what *is* available, or it isn't actionable.
        assert!(msg.contains("viridis"), "{msg}");
    }

    #[test]
    fn scale_mode_defaults_to_linear_and_resolves_log10() {
        // Unset renders exactly as before.
        let r = ResolvedOptions::parse(&opts("source", "nearest")).expect("default scale");
        assert_eq!(r.scale, ScaleMode::Linear);

        for (wire, want) in [("linear", ScaleMode::Linear), ("log10", ScaleMode::Log10)] {
            let o = read(serde_json::json!({
                "projection": "source", "resampling": "nearest", "scaleMode": wire
            }))
            .expect("valid scale mode");
            let r = ResolvedOptions::parse(&o).expect("valid scale mode");
            assert_eq!(r.scale, want, "wire {wire:?}");
        }
        // `null` is the default, as a key left out is.
        let o = read(serde_json::json!({
            "projection": "source", "resampling": "nearest", "scaleMode": null
        }))
        .expect("a null scale");
        assert_eq!(o.scale_mode, ScaleMode::Linear);
    }

    /// A `null` dtype or component frame is the default, as a key left out
    /// is, the same as every other named option (batch review 12).
    #[test]
    fn a_null_name_is_the_default() {
        fn read<T: serde::de::DeserializeOwned>(json: serde_json::Value) -> Result<T, String> {
            serde_json::from_value(json).map_err(|e| e.to_string())
        }
        let decode = read::<crate::DecodeOptions>(serde_json::json!({ "dtype": null }));
        let display = read::<crate::DisplayDecodeOptions>(serde_json::json!({ "dtype": null }));
        let vectors = read::<VectorOptions>(serde_json::json!({ "componentFrame": null }));
        assert_eq!(
            (
                decode.map(|d| d.dtype),
                display.map(|d| d.dtype),
                vectors.map(|v| v.component_frame),
            ),
            (
                Ok(crate::Dtype::Auto),
                Ok(crate::Dtype::Auto),
                Ok(crate::ComponentFrame::default()),
            )
        );
    }

    /// The options a host's JSON reads as, or the refusal's text.
    fn read(json: serde_json::Value) -> Result<RenderOptions, String> {
        serde_json::from_value(json).map_err(|e| e.to_string())
    }

    /// Every string a host sends is refused when it names nothing, never read
    /// as a default, and the refusal suggests the nearest name (#1075).
    #[test]
    fn an_unknown_name_is_refused_with_the_nearest() {
        // (key, name sent, projection, the name suggested or none). The
        // refusal says `did you mean "<x>"?` exactly when one is near.
        for (key, given, projection, want) in [
            ("projection", "mercator", "source", Some("web_mercator")),
            ("projection", "aitoff", "source", None),
            ("projection", "orth", "source", Some("orthographic")),
            ("resampling", "bilinera", "source", Some("bilinear")),
            ("resampling", "Nearest", "source", Some("nearest")),
            ("resampling", "bicubic", "source", None),
            ("scaleMode", "symlog", "source", None),
            ("scaleMode", "lg10", "source", Some("log10")),
            ("scaleMode", "LOG10", "source", Some("log10")),
            ("orientation", "north-up", "source", Some("north_up")),
            // A whole preset name beats a word of another: "south" before
            // "south_pole".
            (
                "projectionPreset",
                "South",
                "polar_stereographic",
                Some("south"),
            ),
            (
                "projectionPreset",
                "NORTH",
                "polar_stereographic",
                Some("north"),
            ),
            (
                "projectionPreset",
                "souht",
                "polar_stereographic",
                Some("south"),
            ),
            (
                "projectionPreset",
                "nort",
                "polar_stereographic",
                Some("north"),
            ),
            (
                "projectionPreset",
                "sout",
                "polar_stereographic",
                Some("south"),
            ),
        ] {
            let mut json = serde_json::json!({ "projection": projection, "resampling": "nearest" });
            json[key] = serde_json::json!(given);
            let err = read(json).expect_err(given);
            match want {
                Some(name) => assert!(
                    err.contains(&format!("\"{given}\"; did you mean \"{name}\"?")),
                    "{key} {given} under {projection}: {err}"
                ),
                None => assert!(
                    err.contains(&format!("\"{given}\" (expected")),
                    "{key} {given} under {projection}: {err}"
                ),
            }
        }
        // A host that has the projection reads a preset against its own: a
        // slip of "pacific" under the polar target suggests none of its two.
        let for_target = |projection, name| {
            ProjectionPreset::parse_for(projection, name)
                .expect_err(name)
                .to_string()
        };
        assert_eq!(
            for_target(Projection::PolarStereographic, "pacfic"),
            "unknown projection preset \"pacfic\" (expected \"north\" or \"south\")"
        );
        assert!(
            for_target(Projection::Orthographic, "pacfic")
                .contains("\"pacfic\"; did you mean \"pacific\"?")
        );
        assert!(
            for_target(Projection::Orthographic, "sout")
                .contains("\"sout\"; did you mean \"south_pole\"?")
        );
        // A target that reads no preset answers against all of them, and a
        // preset of the other target is returned for resolving to refuse.
        assert!(for_target(Projection::Mollweide, "nort").contains("did you mean \"north\"?"));
        assert_eq!(
            ProjectionPreset::parse_for(Projection::Orthographic, "north"),
            Ok(ProjectionPreset::North)
        );
        // The flag the orientation replaced is a type error, not a default.
        let err = read(serde_json::json!({
            "projection": "source", "resampling": "nearest", "orientation": true
        }))
        .expect_err("a boolean orientation");
        assert!(err.contains("invalid type"), "{err}");
    }

    /// A key the options do not take is refused, never ignored: `flipY`
    /// beside the `orientation` that replaced it, `scale` for `scaleMode`
    /// (#1075).
    #[test]
    fn an_unknown_key_is_refused() {
        for key in ["flipY", "scale", "bilinear"] {
            let mut json = serde_json::json!({ "projection": "source", "resampling": "nearest" });
            json[key] = serde_json::json!(true);
            let err = read(json).expect_err(key);
            assert!(
                err.contains(&format!("unknown field `{key}`")),
                "{key}: {err}"
            );
        }
        for json in [
            serde_json::json!({ "scaleMode": "log10" }),
            serde_json::json!({ "flipY": true }),
        ] {
            let err = serde_json::from_value::<crate::PaletteOptions>(json.clone())
                .expect_err("not a palette option");
            assert!(err.to_string().contains("unknown field"), "{json}: {err}");
            // Contour options are `analysis`'s, which a render-only build
            // leaves out.
            #[cfg(feature = "analysis")]
            {
                let err = serde_json::from_value::<crate::ContourOptions>(json.clone())
                    .expect_err("not a contour option");
                assert!(err.to_string().contains("unknown field"), "{json}: {err}");
            }
        }
    }

    /// The hosts' refusal of an unknown key: the replacement for a key this
    /// release replaced, else the nearest key (#1075).
    #[test]
    fn an_unknown_option_key_names_its_replacement_or_the_nearest() {
        const KEYS: &[&str] = &["projection", "resampling", "orientation", "scaleMode"];
        let said = |key: &str, keys: &[&'static str]| {
            let e = Error::unknown_option(key, keys);
            assert_eq!(e.code(), "invalid_option");
            e.message()
        };
        assert_eq!(
            said("flipY", KEYS),
            "the option \"flipY\" was replaced by \"orientation\" and is no longer read"
        );
        assert_eq!(
            said("bilinear", &["resampling", "bounds"]),
            "the option \"bilinear\" was replaced by \"resampling\" and is no longer read"
        );
        assert!(
            said("scale", KEYS)
                .starts_with("unknown option \"scale\"; did you mean \"scaleMode\"?"),
            "{}",
            said("scale", KEYS)
        );
        assert!(
            said("scaleMode", &["min", "max", "center", "scale"])
                .starts_with("unknown option \"scaleMode\"; did you mean \"scale\"?"),
        );
        // A replaced key whose replacement this object does not take is just
        // unknown.
        assert!(said("flipY", &["min", "max"]).starts_with("unknown option \"flipY\" (expected"));
    }

    /// A preset of the other target's kind is refused, not read as the
    /// target's default view (#1075).
    #[test]
    fn a_preset_of_the_other_target_is_refused() {
        let polar_with_center = opts("polar_stereographic", "nearest")
            .with_projection_preset(ProjectionPreset::Pacific);
        let err = ResolvedOptions::parse(&polar_with_center).expect_err("a center on a pole");
        assert!(
            err.to_string()
                .contains("\"pacific\" is not one \"polar_stereographic\" takes"),
            "{err}"
        );
        let globe_with_pole =
            opts("orthographic", "nearest").with_projection_preset(ProjectionPreset::South);
        let err = ResolvedOptions::parse(&globe_with_pole).expect_err("a hemisphere on a globe");
        assert!(
            err.to_string()
                .contains("\"south\" is not one \"orthographic\""),
            "{err}"
        );
        // Every preset of the right kind is taken, and none is refused for a
        // target that reads no preset.
        for p in ProjectionPreset::ALL.iter().copied() {
            let polar = matches!(p, ProjectionPreset::North | ProjectionPreset::South);
            let target = if polar {
                "polar_stereographic"
            } else {
                "orthographic"
            };
            ResolvedOptions::parse(&opts(target, "nearest").with_projection_preset(p))
                .unwrap_or_else(|e| panic!("{target} {p:?}: {e}"));
            ResolvedOptions::parse(&opts("mollweide", "nearest").with_projection_preset(p))
                .unwrap_or_else(|e| panic!("mollweide {p:?}: {e}"));
        }
    }

    /// The names each vocabulary's serde form writes are the ones its
    /// `as_str` gives and its `FromStr` reads, in both directions.
    #[test]
    fn every_option_name_round_trips() {
        fn check<T>(all: &[T], name: fn(T) -> &'static str)
        where
            T: Copy + PartialEq + std::fmt::Debug + serde::Serialize + serde::de::DeserializeOwned,
        {
            for &v in all {
                let wire = serde_json::to_value(v).expect("serializes");
                assert_eq!(wire, serde_json::json!(name(v)), "{v:?}");
                assert_eq!(serde_json::from_value::<T>(wire).expect("reads"), v);
            }
        }
        check(Projection::ALL, Projection::as_str);
        check(ProjectionPreset::ALL, ProjectionPreset::as_str);
        check(Orientation::ALL, Orientation::as_str);
        check(crate::ComponentFrame::ALL, crate::ComponentFrame::as_str);
        check(crate::Dtype::ALL, crate::Dtype::as_str);
    }

    /// The analysis choices typed in slice 2 of #1075: each name a host sends
    /// is read, a slip is refused with the nearest one, and a key the options
    /// do not take, the replaced booleans included, is refused rather than
    /// read as the default.
    #[test]
    fn an_analysis_name_or_key_is_refused_with_the_nearest() {
        fn said<T: std::str::FromStr<Err = fieldglass_core::UnknownName>>(name: &str) -> String {
            match name.parse::<T>() {
                Ok(_) => panic!("{name} was read"),
                Err(e) => Error::from(e).message(),
            }
        }
        // (refusal, the whole message) for a slip in each vocabulary.
        #[cfg(feature = "analysis")]
        for (got, want) in [
            (
                said::<CsvFormat>("lnog"),
                "unknown CSV format \"lnog\"; did you mean \"long\"? (expected \"long\" or \"matrix\")",
            ),
            (
                said::<crate::ReadB>("hold"),
                "unknown B-operand read \"hold\"; did you mean \"held\"? (expected \"along\" or \"held\")",
            ),
            (
                said::<crate::ReadB>("across"),
                "unknown B-operand read \"across\" (expected \"along\" or \"held\")",
            ),
        ] {
            assert_eq!(got, want);
        }
        for (got, want) in [
            (
                said::<crate::ComponentFrame>("grid"),
                "unknown component frame \"grid\"; did you mean \"grid_relative\"? \
                 (expected \"earth_relative\" or \"grid_relative\")",
            ),
            (
                said::<crate::ComponentFrame>("earth-relative"),
                "unknown component frame \"earth-relative\"; did you mean \"earth_relative\"? \
                 (expected \"earth_relative\" or \"grid_relative\")",
            ),
            (
                said::<crate::Dtype>("F32"),
                "unknown dtype \"F32\"; did you mean \"f32\"? (expected \"auto\", \"f32\", or \"f64\")",
            ),
        ] {
            assert_eq!(got, want);
        }
        // Every name each vocabulary lists reads back as itself.
        #[cfg(feature = "analysis")]
        {
            for v in CsvFormat::ALL.iter().copied() {
                assert_eq!(v.as_str().parse::<CsvFormat>(), Ok(v));
            }
            for v in crate::ReadB::ALL.iter().copied() {
                assert_eq!(v.as_str().parse::<crate::ReadB>(), Ok(v));
            }
        }

        // Through serde, as a host's JSON reads: the name refused with the
        // nearest, and the replaced key refused, not ignored.
        let vectors =
            |json| serde_json::from_value::<VectorOptions>(json).map_err(|e| e.to_string());
        let err = vectors(serde_json::json!({ "componentFrame": "grid" })).expect_err("a slip");
        assert!(err.contains("did you mean \"grid_relative\"?"), "{err}");
        let err = vectors(serde_json::json!({ "gridRelative": true })).expect_err("the old key");
        assert!(err.contains("unknown field `gridRelative`"), "{err}");
        assert_eq!(
            vectors(serde_json::json!({ "componentFrame": "grid_relative" }))
                .expect("reads")
                .component_frame,
            crate::ComponentFrame::GridRelative
        );
        assert_eq!(
            vectors(serde_json::json!({}))
                .expect("reads")
                .component_frame,
            crate::ComponentFrame::EarthRelative
        );
        let decode =
            |json| serde_json::from_value::<crate::DecodeOptions>(json).map_err(|e| e.to_string());
        let err = decode(serde_json::json!({ "dtype": "f16" })).expect_err("no such width");
        assert!(err.contains("unknown dtype \"f16\""), "{err}");
        let err = decode(serde_json::json!({ "dType": "f32" })).expect_err("a misspelt key");
        assert!(err.contains("unknown field `dType`"), "{err}");
        // `null` is the default, as a key left out is (batch review 12).
        assert_eq!(
            decode(serde_json::json!({ "dtype": null })),
            Ok(crate::DecodeOptions::default())
        );
        assert_eq!(
            decode(serde_json::json!({})),
            Ok(crate::DecodeOptions::default())
        );
        let err = serde_json::from_value::<crate::DisplayDecodeOptions>(
            serde_json::json!({ "reduction": 1, "dtpye": "f32" }),
        )
        .expect_err("a misspelt key");
        assert!(err.to_string().contains("unknown field `dtpye`"), "{err}");

        // The hosts' key refusal names the replacement of the two booleans.
        assert_eq!(
            Error::unknown_option("gridRelative", &["u", "v", "spacing", "componentFrame"])
                .message(),
            "the option \"gridRelative\" was replaced by \"componentFrame\" and is no longer read"
        );
        assert_eq!(
            Error::unknown_option("holdB", &["a", "b", "op", "readB"]).message(),
            "the option \"holdB\" was replaced by \"readB\" and is no longer read"
        );
    }

    /// A name and a table together are refused, from a host's two keys and
    /// from the two halves a Rust caller hands `from_parts`.
    #[test]
    fn a_colormap_named_and_sent_as_a_table_is_refused() {
        let err = ColormapChoice::from_parts(Some("viridis".into()), Some(vec![0; 768]))
            .expect_err("both");
        assert!(err.to_string().contains("send one"), "{err}");
        assert_eq!(
            ColormapChoice::from_parts(None, None).expect("neither"),
            None
        );
        assert_eq!(
            ColormapChoice::from_parts(None, Some(vec![1; 768])).expect("a table"),
            Some(ColormapChoice::Table(vec![1; 768]))
        );
        let both = read(serde_json::json!({
            "projection": "source", "resampling": "nearest",
            "colormap": "viridis", "colormapTable": vec![0u8; 768]
        }))
        .expect("both keys read");
        let err = ResolvedOptions::parse(&both).expect_err("both keys");
        assert!(err.to_string().contains("send one"), "{err}");
    }
}

#[cfg(all(test, feature = "render", feature = "analysis"))]
mod forward_geolocation_tests {
    use super::*;
    use fieldglass_core::LatLonParams;

    /// A regular lat/lon grid over a small region — the shape the contour and
    /// CSV paths walk. `MessageMeta` literals used to stand in for this; the
    /// geometry states the same four corners without a family string to get
    /// wrong (#572).
    fn latlon(ni: u32, nj: u32) -> GridGeometry {
        GridGeometry::LatLon(LatLonParams {
            ni,
            nj,
            lat_first: 40.0,
            lon_first: 0.0,
            lat_last: 10.0,
            lon_last: 40.0,
        })
    }

    /// A global west-to-east grid: `ni` columns whose last one stops a step
    /// short of the seam, so the gap past it closes the circle back to column 0.
    fn global_latlon(ni: u32, nj: u32) -> GridGeometry {
        let GridGeometry::LatLon(mut p) = latlon(ni, nj) else {
            unreachable!("latlon builds a LatLon")
        };
        p.lon_first = 0.0;
        p.lon_last = 360.0 - 360.0 / f64::from(ni);
        GridGeometry::LatLon(p)
    }

    /// The spacing a host writes the probe's position to (#1466): the smallest
    /// nonzero latitude or longitude step to the neighboring cell, wherever the
    /// cell sits, edges and the seam included.
    #[test]
    fn local_cell_step_is_the_finer_of_the_two_axes() {
        // 5 columns over 40 degrees (10 apart), 4 rows over 30 degrees (10 apart).
        let geometry = latlon(5, 4);
        assert_eq!(local_cell_step_on(&geometry, (5, 4), 2, 1), Some(10.0));
        // A fine grid: 0.001 apart in longitude, 0.0005 in latitude.
        let fine = GridGeometry::LatLon(LatLonParams {
            ni: 11,
            nj: 5,
            lat_first: 10.002,
            lon_first: 20.0,
            lat_last: 10.0,
            lon_last: 20.01,
        });
        let step = local_cell_step_on(&fine, (11, 5), 3, 2).expect("a step");
        assert!(
            (step - 0.0005).abs() < 1e-9,
            "the finer axis wins, got {step}"
        );
        // The last column and row look back to the previous cell.
        let step = local_cell_step_on(&fine, (11, 5), 10, 4).expect("a step at the corner");
        assert!((step - 0.0005).abs() < 1e-9, "got {step}");
        // The seam cell of a global grid: columns are 90 apart and rows 15, so 15.
        let global = global_latlon(4, 3);
        assert_eq!(local_cell_step_on(&global, (4, 3), 3, 1), Some(15.0));
        // Off the grid there is no cell, so no step.
        assert_eq!(local_cell_step_on(&geometry, (5, 4), 5, 0), None);
    }

    #[test]
    fn levels_by_interval_walks_the_range_on_multiples() {
        let levels = |min, max, step| levels_by_interval(min, max, step).expect("levels");
        assert_eq!(levels(0.0, 10.0, 2.0), vec![2.0, 4.0, 6.0, 8.0]);
        // Endpoints are excluded; a start below the range is skipped.
        assert_eq!(levels(-3.0, 3.0, 3.0), vec![0.0]);
        // Degenerate inputs yield nothing.
        assert!(levels(5.0, 5.0, 1.0).is_empty());
        assert!(levels(0.0, 10.0, 0.0).is_empty());
        assert!(levels(0.0, 10.0, -1.0).is_empty());
    }

    /// An interval past the cap is refused, naming the interval and how many
    /// levels it asks for, where it used to draw the first 2001 and stop
    /// (#1484). Exactly the cap is drawn in full.
    #[test]
    fn levels_by_interval_refuses_more_than_the_cap() {
        let full = levels_by_interval(0.0, 2001.0, 1.0).expect("2000 levels are drawn");
        assert_eq!(full.len(), MAX_INTERVAL_LEVELS);
        assert_eq!((full[0], full[1999]), (1.0, 2000.0));
        let Err(e) = levels_by_interval(0.0, 2002.0, 1.0) else {
            panic!("2001 levels must be refused");
        };
        assert_eq!(e.code(), "invalid_option");
        assert!(e.range_refusal().is_none());
        assert_eq!(
            e.message(),
            "contour interval 1 would draw 2001 levels, more than the 2000 allowed; \
             choose a wider interval"
        );
        // The issue's case: 0.01 over 210.4 … 309.7 K.
        let Err(e) = levels_by_interval(210.4, 309.7, 0.01) else {
            panic!("about 9930 levels must be refused");
        };
        assert!(
            e.message()
                .starts_with("contour interval 0.01 would draw 9929 levels"),
            "{e}"
        );
        // A step so small its count has no sensible integer form.
        let Err(e) = levels_by_interval(0.0, 1.0, 1e-300) else {
            panic!("refused");
        };
        assert_eq!(
            e.message(),
            "contour interval 1e-300 would draw 1.0e300 levels, more than the 2000 \
             allowed; choose a wider interval"
        );
        // Near the cap the walk decides, not the closed-form count: here the
        // count reads 2001 but the walk finds exactly 2000 multiples inside.
        let edge = levels_by_interval(-111.0, 89.1, 0.1).expect("2000 levels are drawn");
        assert_eq!(edge.len(), MAX_INTERVAL_LEVELS);
        // Between the cap and twice it, the walk refuses with the count.
        let Err(e) = levels_by_interval(0.0, 3001.0, 1.0) else {
            panic!("3000 levels must be refused");
        };
        assert!(e.message().contains("would draw 3000 levels"), "{e}");
        // One so small `min / step` overflows: it used to start the walk at
        // infinity and answer no levels at all.
        let Err(e) = levels_by_interval(1.0, 2.0, 1e-320) else {
            panic!("refused");
        };
        assert!(e.message().contains("would draw too many levels"), "{e}");
    }

    #[test]
    fn forward_geolocation_latlon_places_corners_then_interior() {
        let geometry = latlon(5, 4);
        let fwd = forward_geolocation(&geometry).expect("latlon forward map");
        // Corner (0,0) is (latFirst, lonFirst); (4,3) is (latLast, lonLast).
        assert_eq!(fwd(0, 0), Some((40.0, 0.0)));
        assert_eq!(fwd(4, 3), Some((10.0, 40.0)));
        // A fractional vertex on the bottom edge interpolates the longitude.
        let (lat, lon) = forward_bilinear(fwd.as_ref(), 5, 4, 2.5, 0.0, false).expect("interior");
        assert!(
            (lat - 40.0).abs() < 1e-9,
            "on the first row, lat = latFirst"
        );
        assert!(
            (lon - 25.0).abs() < 1e-9,
            "i=2.5 over 0..40/4 steps → lon 25, got {lon}"
        );
    }

    /// A seam vertex sits in `(ni-1, ni)`, where the west corner is the last
    /// column and the east corner is column 0 one turn further east. Clamping
    /// `i0` at `ni-2` (the bounded rule) drags both corners onto the last two
    /// columns and the seam collapses; interpolating without the +360 sweeps
    /// backwards across the whole map instead of across the seam gap.
    #[test]
    fn forward_bilinear_interpolates_across_the_periodic_seam() {
        let geometry = global_latlon(4, 3);
        let fwd = forward_geolocation(&geometry).expect("latlon forward map");
        // Columns are 90° apart: 0, 90, 180, 270.
        assert_eq!(fwd(0, 0).map(|p| p.1), Some(0.0));
        assert_eq!(fwd(3, 0).map(|p| p.1), Some(270.0));

        // Midway through the seam cell → 315°, which normalizes to -45.
        let (_, lon) = forward_bilinear(fwd.as_ref(), 4, 3, 3.5, 0.0, true).expect("seam vertex");
        assert!(
            (normalize_lon(315.0) - lon).abs() < 1e-9,
            "the seam midpoint must read 315 (≡ -45), got {lon}",
        );

        // Without the periodic flag the same vertex clamps back onto the last
        // column — the collapse that left a gap at the seam meridian.
        let (_, bounded) =
            forward_bilinear(fwd.as_ref(), 4, 3, 3.5, 0.0, false).expect("bounded vertex");
        assert!(
            (bounded - 270.0).abs() < 1e-9,
            "the bounded rule clamps the seam vertex onto the last column \
             (lon 270, un-normalized), got {bounded}",
        );
    }
}

/// The default raster of a list of cells (#2083), on the windows the
/// integration tests cannot reach: one the default never makes, with no area.
#[cfg(all(test, feature = "render"))]
mod list_raster_tests {
    use super::*;

    /// A window with no proportions is taken as square: a zero-height box
    /// has an aspect that is not finite, and read as one it made a strip of
    /// the cells' count by one, or with no clamp a raster `u32::MAX` wide.
    #[test]
    fn a_window_with_no_area_sizes_a_list_as_a_square() {
        let flat = LonLatBox::new(50.0, 50.0, 10.0, 12.0);
        assert_eq!(list_raster_dims(9, degree_aspect(flat)), (3, 3));
        let point = LonLatBox::new(50.0, 50.0, 10.0, 10.0);
        assert_eq!(list_raster_dims(9, degree_aspect(point)), (3, 3));
        let nan = LonLatBox::new(f64::NAN, 50.0, 10.0, 12.0);
        assert_eq!(list_raster_dims(9, degree_aspect(nan)), (3, 3));
        // Both edges the wrong way round make a positive quotient, not a
        // window.
        let reversed = LonLatBox::new(51.0, 50.0, 12.0, 10.0);
        assert_eq!(degree_aspect(reversed), None);
        // An infinite edge spans a positive amount with no proportions.
        let endless = LonLatBox::new(50.0, 51.0, 10.0, f64::INFINITY);
        assert_eq!(degree_aspect(endless), None);
    }

    /// Each edge keeps at least one pixel and at most one a cell, so a sliver
    /// window is a strip of the cells and no wider.
    #[test]
    fn a_sliver_window_sizes_a_list_as_a_strip_no_wider_than_it() {
        let sliver = LonLatBox::new(0.0, 0.001, 0.0, 100.0);
        assert_eq!(list_raster_dims(5_000, degree_aspect(sliver)), (5_000, 1));
        let tall = LonLatBox::new(0.0, 100.0, 0.0, 0.001);
        assert_eq!(list_raster_dims(5_000, degree_aspect(tall)), (1, 5_000));
        assert_eq!(list_raster_dims(0, degree_aspect(sliver)), (1, 1));
    }
}

#[cfg(all(test, feature = "render"))]
mod warp_default_tests {
    use super::*;
    use fieldglass_core::{LatLonParams, RotatedLatLonParams};

    /// A global 0.25° grid, 1440 × 721, west to east from 0°E and north to
    /// south.
    fn global() -> GridGeometry {
        GridGeometry::LatLon(LatLonParams {
            ni: 1440,
            nj: 721,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 359.75,
        })
    }

    fn dims(window: Option<LonLatBox>) -> (u32, u32) {
        let geometry = global();
        let own = geometry_render_window(&geometry);
        warp_default_dims(
            &geometry,
            1440,
            721,
            window.unwrap_or(own),
            window.is_some(),
        )
    }

    /// The issue's case (#2688): the cells a window covers, with no floor.
    #[test]
    fn a_window_takes_the_cells_it_covers() {
        assert_eq!(dims(None), (1440, 721));
        assert_eq!(dims(Some(LonLatBox::new(10.0, 11.0, 20.0, 21.0))), (4, 4));
        assert_eq!(dims(Some(LonLatBox::new(0.0, 50.0, 0.0, 1.0))), (4, 200));
        // Narrower than a column: one column, at the rows the grid has in
        // the window (#2703), `721 × 50 / 180 = 200.3`. The window's shape
        // alone gave it 1 × 5007.
        assert_eq!(dims(Some(LonLatBox::new(0.0, 50.0, 0.0, 0.01))), (1, 200));
    }

    /// A window far narrower than a column is held to the rows the grid has
    /// in it, well inside the budget it used to reach: at 1e-12° the rows
    /// would saturate `u32`, and at 1e-310° the width is subnormal and its
    /// aspect's reciprocal infinite (#2703). 160° holds `721 × 160 / 180 =
    /// 640.9` rows.
    #[test]
    fn a_hairline_window_is_held_to_the_rows_in_view() {
        assert_eq!(dims(Some(LonLatBox::new(0.0, 50.0, 0.0, 1e-12))), (1, 200));
        assert_eq!(dims(Some(LonLatBox::new(-80.0, 80.0, 0.0, 1e-7))), (1, 641));
        assert_eq!(dims(Some(LonLatBox::new(0.0, 50.0, 0.0, 1e-310))), (1, 200));
    }

    /// A rotated grid whose columns are far closer than its rows, 2 × 801
    /// 1e-6° apart across and 0.1° down with the pole where it is, is
    /// reshaped over its own window to 1 column of its 1602 cells, and its
    /// rows are held to those cells, not to the `1 / aspect` = 8e7 that
    /// column's shape gives it (#2703).
    #[test]
    fn a_degenerate_rotated_grid_is_held_to_its_cells() {
        let geometry = GridGeometry::RotatedLatLon(RotatedLatLonParams {
            ni: 2,
            nj: 801,
            lat_first: 0.0,
            lon_first: 0.0,
            lat_last: 80.0,
            lon_last: 1e-6,
            south_pole_lat: -90.0,
            south_pole_lon: 0.0,
            angle_of_rotation: 0.0,
        });
        let own = geometry_render_window(&geometry);
        assert_eq!(warp_default_dims(&geometry, 2, 801, own, true), (1, 1_602));
    }

    /// A single row has no span down to take a density from, so a window
    /// narrower than one of its columns is held to its `max(ni, nj)`.
    #[test]
    fn a_single_row_is_held_to_its_long_edge() {
        let geometry = GridGeometry::LatLon(LatLonParams {
            ni: 16,
            nj: 1,
            lat_first: 10.0,
            lon_first: 0.0,
            lat_last: 10.0,
            lon_last: 337.5,
        });
        let window = LonLatBox::new(0.0, 50.0, 0.0, 0.01);
        assert_eq!(warp_default_dims(&geometry, 16, 1, window, true), (1, 16));
    }
}

#[cfg(all(test, feature = "render", feature = "analysis"))]
mod warp_target_tests {
    use super::*;
    use fieldglass_core::{
        DEFAULT_EARTH_RADIUS_M, GeostationaryParams, LambertParams, LatLonParams, MercatorParams,
        PolarStereoParams, RotatedLatLonParams,
    };

    /// Assert a reprojected raster sits on the minimum long edge and kept the
    /// aspect the target asked for (#514).
    ///
    /// `unfloored` is the raster the arm would have produced before the floor:
    /// the source's shape for the lat/lon-box targets, a square for the
    /// azimuthal discs. Spelled out as two properties rather than by calling
    /// [`raise_to_min_raster`], so the test states the contract instead of
    /// re-running the implementation it is checking.
    #[track_caller]
    fn assert_floored_raster(got: (u32, u32), unfloored: (u32, u32)) {
        let (w, h) = got;
        assert_eq!(
            w.max(h),
            super::MIN_REPROJECTED_LONG_EDGE,
            "long edge should sit on the floor, got {w}x{h}"
        );
        let want = f64::from(unfloored.0) / f64::from(unfloored.1);
        let aspect = f64::from(w) / f64::from(h);
        assert!(
            (aspect - want).abs() / want < 0.01,
            "raster {w}x{h} has aspect {aspect}, wanted {want}"
        );
    }

    /// Assert an Equirectangular raster of a rotated or projected `ni × nj`
    /// grid is in the shape of the window it reports, in degrees, since its
    /// `ni × nj` is not that shape, with at least the pixels its copy had once
    /// raised to the floor: `ni × nj` scaled until its long edge is 720 (#2683).
    #[track_caller]
    fn assert_floored_in_its_window(out: &Projected, (ni, nj): (u32, u32)) {
        let [lat_min, lat_max, lon_min, lon_max] = out.bounds.expect("a lat/lon box");
        let (w, h) = (out.width, out.height);
        let floor = f64::from(super::MIN_REPROJECTED_LONG_EDGE);
        assert!(f64::from(w.max(h)) >= floor, "{w}x{h} is under the floor");
        let scale = floor / f64::from(ni.max(nj));
        let copy = f64::from(ni) * scale * f64::from(nj) * scale;
        let pixels = f64::from(w) * f64::from(h);
        // At least the copy's pixels; more only when that many in the
        // window's shape still fall short of the floor, which then raises them.
        let on_the_floor = w.max(h) == super::MIN_REPROJECTED_LONG_EDGE;
        assert!(
            pixels >= copy * 0.99 && (on_the_floor || pixels <= copy * 1.01),
            "{w}x{h} is {pixels} pixels, its floored copy {copy}"
        );
        let want = (lon_max - lon_min) / (lat_max - lat_min);
        let aspect = f64::from(w) / f64::from(h);
        assert!(
            (aspect - want).abs() / want < 0.01,
            "raster {w}x{h} has aspect {aspect}, the window {want} in degrees"
        );
    }

    /// A [`Source`] over one geometry, with the raster shape read back off it
    /// and the north-down scan every synthetic here declares.
    fn source<'a>(geometry: &'a GridGeometry, family: &'a str) -> Source<'a> {
        let (ni, nj) = geometry
            .dims()
            .expect("every synthetic here states its dimensions");
        Source {
            geometry: Ok(geometry),
            ni,
            nj,
            scan: Scan::north_down(),
            family,
            points_per_row: None,
        }
    }

    /// The resolved options a warp reads: a resampling and an optional manual
    /// window. [`warp_field`] takes its target as an argument, so the
    /// `projection` string here only has to be one the parser accepts.
    fn resolved(resampling: &str, window: Option<LonLatBox>) -> ResolvedOptions {
        let mut opts = RenderOptions::new(
            crate::Projection::Equirectangular,
            resampling.parse().expect("a resampling"),
        );
        if let Some(w) = window {
            opts.bounds_lat_min = Some(w.lat_min);
            opts.bounds_lat_max = Some(w.lat_max);
            opts.bounds_lon_min = Some(w.lon_min);
            opts.bounds_lon_max = Some(w.lon_max);
        }
        ResolvedOptions::parse(&opts).expect("the strings above are the vocabulary")
    }

    /// The grid of the `cmc_wind_300_2010052400_p012.grib` fixture: 135×95
    /// polar-stereographic, 60 km at 60°N, north-polar. The message declares no
    /// Earth of its own, so it is placed on the WMO default sphere — which is
    /// what the host's parameter builder substitutes for an absent radius.
    fn cmc_polar() -> PolarStereoParams {
        PolarStereoParams {
            earth_radius_m: DEFAULT_EARTH_RADIUS_M,
            ni: 135,
            nj: 95,
            lat_first: 11.43,
            lon_first: -110.27,
            lov: 247.0,
            lad: 60.0,
            dx_metres: 60_000.0,
            dy_metres: 60_000.0,
            south_pole: false,
        }
    }

    #[test]
    fn source_overlay_projects_onto_a_polar_stereo_grid() {
        // #72: the source-projection overlay must work for *projected* grids,
        // not just regular lat/lon — it reuses the grid's own inverse map. A
        // short polyline over North America (inside the CMC polar grid)
        // projects to a non-empty, shape-consistent run.
        let opts = RenderOptions::new(crate::Projection::Source, crate::Resampling::Nearest);
        let geometry = GridGeometry::PolarStereo(cmc_polar());
        let latlon = [40.0, -100.0, 41.0, -99.0, 42.0, -98.0];
        let out = overlay_polylines(&source(&geometry, "polar_stereo"), &opts, &latlon, &[3])
            .expect("source overlay on polar grid");
        let total: u32 = out.seg_lengths.iter().copied().sum();
        assert_eq!(total as usize * 2, out.xy.len(), "shape invariant");
        assert!(!out.xy.is_empty(), "polyline over the grid should project");
    }

    #[test]
    fn warps_polar_stereo_to_equirectangular() {
        let geometry = GridGeometry::PolarStereo(cmc_polar());
        // Synthetic uniform field — we're testing the warp geometry, not
        // value transport. Every present output pixel should read back
        // exactly 1.0.
        let raw: Vec<Option<f64>> = vec![Some(1.0); 135 * 95];
        let out = warp_field(
            &source(&geometry, "polar_stereo"),
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect("warp");

        assert_floored_in_its_window(&out, (135, 95));
        let present_count = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(
            present_count > 0,
            "polar-stereo warp produced an entirely empty mask — \
             either the inverse map rejects every pixel or the render window \
             is wrong"
        );
        for (i, &m) in out.mask.iter().enumerate() {
            if m == 1 {
                assert_eq!(out.values[i], 1.0, "present pixel {i} should be 1.0");
            }
        }
        assert!(
            out.summary.contains("polar_stereo") && out.summary.contains("equirectangular"),
            "summary should name source kind + target, got: {}",
            out.summary
        );
    }

    #[test]
    fn warps_polar_stereo_to_web_mercator() {
        // The Web Mercator target shares the polar-stereo source inverse map
        // and render window; it just distributes rows in Mercator Y. Verify the
        // path produces a non-empty mask, transports values, clamps the latitude
        // extent into the Mercator band, and names the target in the summary.
        let geometry = GridGeometry::PolarStereo(cmc_polar());
        let raw: Vec<Option<f64>> = vec![Some(1.0); 135 * 95];
        let out = warp_field(
            &source(&geometry, "polar_stereo"),
            &raw,
            WarpTarget::WebMercator,
            &resolved("nearest", None),
        )
        .expect("mercator warp");

        // The raster takes the window's shape on the map, not the array's
        // (#2664), with its long edge on the floor.
        let bounds = LonLatBox::from_array(out.bounds.expect("web mercator has bounds"));
        let on_the_map = WebMercator::new(
            0,
            0,
            bounds.lat_min,
            bounds.lat_max,
            bounds.lon_min,
            bounds.lon_max,
            false,
        )
        .aspect_ratio()
        .expect("a window with proportions");
        assert_eq!(out.width.max(out.height), MIN_REPROJECTED_LONG_EDGE);
        let aspect = f64::from(out.width) / f64::from(out.height);
        assert!(
            (aspect - on_the_map).abs() / on_the_map < 0.01,
            "raster {}x{} has aspect {aspect}, the window {on_the_map} on the map",
            out.width,
            out.height
        );
        let present_count = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(present_count > 0, "mercator warp produced an empty mask");
        for (i, &m) in out.mask.iter().enumerate() {
            if m == 1 {
                assert_eq!(out.values[i], 1.0, "present pixel {i} should be 1.0");
            }
        }
        let LonLatBox {
            lat_min, lat_max, ..
        } = LonLatBox::from_array(out.bounds.expect("web mercator has bounds"));
        assert!(
            lat_min >= -85.06 && lat_max <= 85.06,
            "lat extent must be clamped to the Mercator band, got {lat_min}..{lat_max}"
        );
        assert!(
            out.summary.contains("polar_stereo") && out.summary.contains("web mercator"),
            "summary should name source kind + target, got: {}",
            out.summary
        );
    }

    #[test]
    fn warps_polar_stereo_to_azimuthal_targets() {
        // The orthographic and polar-stereographic *targets* fit a disc to the
        // raster: they share the source inverse map but report no lat/lon-box
        // extent. Verify both produce a non-empty mask and the right summary,
        // and that bounds come back `None`.
        let geometry = GridGeometry::PolarStereo(cmc_polar());
        let raw: Vec<Option<f64>> = vec![Some(1.0); 135 * 95];

        for (target, name) in [
            (
                WarpTarget::Orthographic {
                    lat0: 90.0,
                    lon0: 0.0,
                },
                "orthographic",
            ),
            (
                WarpTarget::PolarStereographic {
                    hemisphere: fieldglass_core::Hemisphere::North,
                    lon0: 0.0,
                },
                "polar stereographic",
            ),
        ] {
            let out = warp_field(
                &source(&geometry, "polar_stereo"),
                &raw,
                target,
                &resolved("nearest", None),
            )
            .unwrap_or_else(|e| panic!("{name} warp failed: {e}"));
            // Azimuthal discs render into a square raster (side = the larger
            // source axis) so the globe stays circular rather than stretching
            // into an ellipse on the 135×95 source.
            assert_floored_raster((out.width, out.height), (135, 135));
            let present = out.mask.iter().filter(|&&m| m == 1).count();
            assert!(present > 0, "{name} target produced an empty mask");
            for (i, &m) in out.mask.iter().enumerate() {
                if m == 1 {
                    assert_eq!(out.values[i], 1.0, "{name} present pixel {i} should be 1.0");
                }
            }
            assert!(
                out.bounds.is_none(),
                "{name} target has no lat/lon-box extent"
            );
            assert!(
                out.summary.contains("polar_stereo") && out.summary.contains(name),
                "{name} summary should name source + target, got: {}",
                out.summary
            );
        }
    }

    #[test]
    fn warps_south_polar_stereo_to_equirectangular() {
        // Mirror the CMC tile into the southern hemisphere: south-pole
        // projection, negative lat_first. Exercises the `sign = -1` branch
        // through the full warp path, not just the projection-level
        // round-trip tests.
        let geometry = GridGeometry::PolarStereo(PolarStereoParams {
            lat_first: -11.43,
            south_pole: true,
            ..cmc_polar()
        });
        let raw: Vec<Option<f64>> = vec![Some(1.0); 135 * 95];
        let out = warp_field(
            &source(&geometry, "polar_stereo"),
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect("south-polar warp");

        assert_floored_in_its_window(&out, (135, 95));
        let present_count = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(
            present_count > 0,
            "south-polar warp produced an entirely empty mask"
        );
        for (i, &m) in out.mask.iter().enumerate() {
            if m == 1 {
                assert_eq!(out.values[i], 1.0, "present pixel {i} should be 1.0");
            }
        }
        assert!(out.summary.contains("polar_stereo") && out.summary.contains("equirectangular"));
    }

    #[test]
    fn warps_hemispheric_grid_with_pole_inside() {
        // A synthetic hemispheric grid whose projected extent surrounds the
        // pole (same geometry as the projection-level
        // `polar_stereo_pole_inside_grid_detection` test). Two things this
        // pins that the regional CMC test does not:
        //   1. negative `dy_metres` (south-scanning) is handled by the warp,
        //      not just the projector unit test;
        //   2. the 360°-longitude / pole-clamp override path in
        //      `GridGeometry::lonlat_bbox` is reachable through the render
        //      window and produces a fully-covered raster instead of a thin
        //      four-corner sliver.
        let geometry = GridGeometry::PolarStereo(PolarStereoParams {
            ni: 4,
            nj: 4,
            lat_first: 50.8,
            lon_first: -135.0,
            lov: 0.0,
            dx_metres: 2_000_000.0,
            dy_metres: -2_000_000.0,
            south_pole: false,
            ..cmc_polar()
        });
        let raw: Vec<Option<f64>> = vec![Some(1.0); 4 * 4];
        let out = warp_field(
            &source(&geometry, "polar_stereo"),
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect("hemispheric warp");

        assert_floored_in_its_window(&out, (4, 4));
        // With the pole inside the grid the target spans the full hemisphere,
        // so a clear majority of the output pixels resolve to a source sample
        // rather than the handful a four-corner bbox would cover. Stated as a
        // fraction because the raster is floored to display scale (#514) — a
        // fixed count would be met by a sliver once the raster is this large.
        let total = (out.width * out.height) as usize;
        let present_count = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(
            present_count * 2 >= total,
            "pole-inside grid should fill most of the raster, got {present_count}/{total} present"
        );
    }

    #[test]
    fn warps_grid_with_pole_exactly_on_origin() {
        // lat_first = 90° puts the first scanned point at the pole, so the
        // projected grid origin is exactly (0, 0). `pole_inside_grid` uses
        // inclusive bounds, so this edge case must still take the
        // 360°-longitude override and warp without panicking.
        let geometry = GridGeometry::PolarStereo(PolarStereoParams {
            ni: 4,
            nj: 4,
            lat_first: 90.0,
            lon_first: 0.0,
            lov: 0.0,
            dx_metres: 2_000_000.0,
            dy_metres: 2_000_000.0,
            south_pole: false,
            ..cmc_polar()
        });
        let raw: Vec<Option<f64>> = vec![Some(1.0); 4 * 4];
        let out = warp_field(
            &source(&geometry, "polar_stereo"),
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect("pole-on-origin warp");
        assert_floored_in_its_window(&out, (4, 4));
        assert!(
            out.mask.contains(&1),
            "pole-on-origin grid should still resolve some pixels"
        );
    }

    #[test]
    fn a_grid_the_host_could_not_state_is_refused_by_the_warp() {
        // The host reads its own wire fields, so a message that names a family
        // and then fails to supply the numbers for it refuses *there*, with a
        // message naming the field. `Source` carries that refusal rather than
        // raising it, and this is the operation that surfaces it: a warp needs
        // a geometry and there is none.
        let raw: Vec<Option<f64>> = vec![Some(1.0); 135 * 95];
        let refusal = Error::unsupported("missing polarStereoLov");
        let src = Source {
            geometry: Err(refusal.clone()),
            ni: 135,
            nj: 95,
            scan: Scan::north_down(),
            family: "polar_stereo",
            points_per_row: None,
        };
        let err = warp_field(
            &src,
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect_err("a source with no geometry cannot be warped");
        assert_eq!(err, refusal, "the host's own words reach the caller intact");
    }

    /// A values slice shorter than `ni * nj` reports no value rather than
    /// panicking (#845). On wasm32 the cell index `gj * ni` overflowed `usize`
    /// at this size; the `wasm32-wasip1` CI run is the one that bites.
    #[test]
    fn probe_pixel_on_a_short_slice_reports_no_value() {
        let geometry = GridGeometry::Unsupported {
            label: "test".to_string(),
            declared: None,
        };
        let src = Source {
            geometry: Ok(&geometry),
            ni: 70_000,
            nj: 70_000,
            scan: Scan::north_down(),
            family: "test",
            points_per_row: None,
        };
        let values = vec![Some(1.0); 4];
        let options = RenderOptions::default();
        let probe = probe_pixel(&src, &values, &options, 0, 69_999)
            .expect("the source view probes")
            .expect("on the raster");
        assert_eq!(probe.value, None);
        // A north-down grid is painted as stored, so pixel (0, 0) is cell 0,
        // which the slice does hold.
        assert!(
            !Scan::north_down()
                .source_rows(fieldglass_core::RowOrder::AsGiven)
                .is_reversed()
        );
        let first = probe_pixel(&src, &values, &options, 0, 0).unwrap().unwrap();
        assert_eq!(first.value, Some(1.0));
    }

    /// A warp over a values slice shorter than `ni * nj` samples no value
    /// rather than panicking (#845): `warp_field` indexed `j * ni` in `usize`,
    /// the same overflow on wasm32 as `probe_pixel`.
    #[test]
    fn a_warp_over_a_short_slice_samples_no_value() {
        let geometry = GridGeometry::LatLon(fieldglass_core::LatLonParams {
            ni: 70_000,
            nj: 70_000,
            lat_first: 89.0,
            lon_first: -179.0,
            lat_last: -89.0,
            lon_last: 179.0,
        });
        let src = Source {
            geometry: Ok(&geometry),
            ni: 70_000,
            nj: 70_000,
            scan: Scan::north_down(),
            family: "latlon",
            points_per_row: None,
        };
        let values = vec![Some(1.0); 4];
        // A small output, which still samples rows near `nj`, where `j * ni`
        // passes `u32::MAX`; the default would size the raster from the source.
        let options = RenderOptions {
            projection: Projection::Equirectangular,
            width: Some(64),
            height: Some(32),
            ..RenderOptions::default()
        };
        let projected = project(&src, &values, &options).expect("the warp runs");
        assert!(!projected.mask.is_empty());
        let present = projected.mask.iter().filter(|&&m| m != 0).count();
        assert!(
            present <= 4,
            "only cells the slice holds have a value: {present}"
        );
    }

    #[test]
    fn a_family_this_build_does_not_model_is_named_in_the_refusal() {
        // `GridGeometry::Unsupported` is not an error on its own — a source
        // render paints such a field happily — so the warp is where it becomes
        // one, and the message quotes the family the *file* named rather than
        // the `"unsupported"` tag the geometry reports.
        let geometry = GridGeometry::Unsupported {
            label: "healpix".to_string(),
            declared: None,
        };
        let src = Source {
            geometry: Ok(&geometry),
            ni: 8,
            nj: 8,
            scan: Scan::north_down(),
            family: "healpix",
            points_per_row: None,
        };
        let raw: Vec<Option<f64>> = vec![Some(1.0); 8 * 8];
        let err = warp_field(
            &src,
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect_err("an unmodeled family cannot be reprojected");
        assert_eq!(
            err.message(),
            "reprojection not yet supported for grid type \"healpix\""
        );
    }

    #[test]
    fn bounds_override_replaces_computed_extent_and_echoes_back() {
        let geometry = GridGeometry::PolarStereo(cmc_polar());
        let raw: Vec<Option<f64>> = vec![Some(1.0); 135 * 95];

        // Default: no override → echoed bounds are the computed source extent.
        let default_bounds = warp_field(
            &source(&geometry, "polar_stereo"),
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect("default warp")
        .bounds
        .expect("equirectangular has bounds");

        // Explicit window → that window is rendered and echoed back verbatim.
        let window = LonLatBox::new(30.0, 60.0, -140.0, -60.0);
        let used = warp_field(
            &source(&geometry, "polar_stereo"),
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", Some(window)),
        )
        .expect("windowed warp")
        .bounds;
        assert_eq!(used, Some(window.to_array()));
        assert_ne!(
            used.unwrap(),
            default_bounds,
            "override should differ from the computed default"
        );
    }

    #[test]
    fn web_mercator_band_outside_clamp_is_rejected() {
        // A manual latitude band lying entirely poleward of the ±85.0511°
        // Web Mercator cutoff clamps to a single edge (zero Y span), which
        // would smear every row to one latitude. It must be rejected instead.
        let geometry = GridGeometry::PolarStereo(cmc_polar());
        let raw = vec![Some(1.0); 135 * 95];
        let band = LonLatBox::new(86.0, 88.0, -10.0, 10.0);
        let err = warp_field(
            &source(&geometry, "polar_stereo"),
            &raw,
            WarpTarget::WebMercator,
            &resolved("nearest", Some(band)),
        )
        .expect_err("a lat band entirely outside ±85.05° must be rejected");
        assert!(
            err.message().contains("Web Mercator"),
            "expected a Web-Mercator-band error, got: {}",
            err.message()
        );
    }

    /// A GRIB2 §3.10 Mercator grid (100×100 over the western tropics). The
    /// Mercator inverse map is pinned by the corner coordinates, so — like the
    /// regular lat/lon source — no metric grid spacing is needed.
    fn mercator() -> MercatorParams {
        MercatorParams {
            ni: 100,
            nj: 100,
            lat_first: 0.0,
            lon_first: -100.0,
            lat_last: 30.0,
            lon_last: -60.0,
        }
    }

    #[test]
    fn warps_mercator_to_equirectangular() {
        // #119: a GRIB2 Mercator (§3.10) source grid must reproject. Synthetic
        // uniform field — testing warp geometry, not value transport.
        let geometry = GridGeometry::Mercator(mercator());
        let raw: Vec<Option<f64>> = vec![Some(1.0); 100 * 100];
        let out = warp_field(
            &source(&geometry, "mercator"),
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect("mercator warp");

        assert_floored_in_its_window(&out, (100, 100));
        let present = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(present > 0, "mercator warp produced an empty mask");
        for (i, &m) in out.mask.iter().enumerate() {
            if m == 1 {
                assert_eq!(out.values[i], 1.0, "present pixel {i} should be 1.0");
            }
        }
        // The source extent is the geographic corner box.
        let LonLatBox {
            lat_min,
            lat_max,
            lon_min,
            lon_max,
        } = LonLatBox::from_array(out.bounds.expect("mercator has bounds"));
        assert!(
            lat_min >= -0.01 && lat_max <= 30.01,
            "lat box {lat_min}..{lat_max}"
        );
        assert!(
            lon_min >= -100.01 && lon_max <= -59.99,
            "lon box {lon_min}..{lon_max}"
        );
        assert!(
            out.summary.contains("mercator") && out.summary.contains("equirectangular"),
            "summary should name source kind + target, got: {}",
            out.summary
        );
    }

    /// A GRIB2 §3.30 Lambert grid (100×100, 3 km, CONUS-like), on the WMO
    /// default sphere the host substitutes for a message declaring no radius.
    fn lambert() -> LambertParams {
        LambertParams {
            earth_radius_m: DEFAULT_EARTH_RADIUS_M,
            ni: 100,
            nj: 100,
            lat_first: 21.14,
            lon_first: -122.72,
            lad: 38.5,
            lov: -97.5,
            dx_metres: 3000.0,
            dy_metres: 3000.0,
            latin1: 38.5,
            latin2: 38.5,
        }
    }

    #[test]
    fn warps_grib2_lambert_to_equirectangular() {
        // #119 audit half: confirm the GRIB2 Lambert (§3.30) params reach the
        // warp and reproject a non-empty field — the same path GRIB1 Lambert
        // already uses.
        let geometry = GridGeometry::Lambert(lambert());
        let raw: Vec<Option<f64>> = vec![Some(1.0); 100 * 100];
        let out = warp_field(
            &source(&geometry, "lambert"),
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect("lambert warp");

        assert_floored_in_its_window(&out, (100, 100));
        let present = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(present > 0, "lambert warp produced an empty mask");
        for (i, &m) in out.mask.iter().enumerate() {
            if m == 1 {
                assert_eq!(out.values[i], 1.0, "present pixel {i} should be 1.0");
            }
        }
        assert!(
            out.summary.contains("lambert") && out.summary.contains("equirectangular"),
            "summary should name source kind + target, got: {}",
            out.summary
        );
    }

    /// A GRIB2 §3.1 rotated lat/lon grid, mirroring the committed
    /// `rotated_latlon_surface.grib2` fixture: 16×31 grid, rotated corners
    /// (60,0)→(0,30), southern pole at geographic (0,0), no rotation.
    fn rotated_latlon() -> RotatedLatLonParams {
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

    /// The 2×2 corner of a regular lat/lon grid the CSV tests export. The
    /// dimensions are the raster's, not the fixture's: `field_csv` walks
    /// `ni × nj` cells and asks the geometry for each one's position.
    fn latlon_2x2() -> LatLonParams {
        LatLonParams {
            ni: 2,
            nj: 2,
            lat_first: 60.0,
            lon_first: 0.0,
            lat_last: 0.0,
            lon_last: 30.0,
        }
    }

    /// A band-limited export names its limit in one `#` line above the CSV,
    /// and any other export is the CSV as it was (#637, #815).
    #[test]
    fn label_csv_names_a_band_limit_and_nothing_else() {
        let csv = "lat,lon,value\n90,0,1\n".to_string();
        assert_eq!(label_csv(csv.clone(), None), csv);
        let t = crate::SpectralTruncation {
            declared: 383,
            truncated_to: 359,
        };
        assert_eq!(
            label_csv(csv.clone(), Some(&t)),
            format!(
                "# spectral field shown at T359 of T383: wavenumbers above T359 are not \
                 included\n{csv}"
            )
        );
    }

    #[test]
    fn field_csv_matrix_format() {
        // 2×2 grid with a missing hole at (i=1, j=0).
        let values = vec![Some(1.0), None, Some(3.0), Some(4.0)];
        let geometry = GridGeometry::LatLon(latlon_2x2());
        let csv =
            field_csv(&source(&geometry, "latlon"), &values, CsvFormat::Matrix).expect("matrix");
        assert_eq!(csv, "1,\n3,4\n");
    }

    #[test]
    fn field_csv_long_format_has_header_and_values() {
        let values = vec![Some(1.0), None, Some(3.0), Some(4.0)];
        let geometry = GridGeometry::LatLon(latlon_2x2());
        let csv = field_csv(&source(&geometry, "latlon"), &values, CsvFormat::Long).expect("long");
        let mut lines = csv.lines();
        assert_eq!(lines.next(), Some("lat,lon,value"));
        // One row per grid point, values in scan order in the 3rd column;
        // the missing point (i=1, j=0) has an empty value cell.
        let value_col: Vec<&str> = lines.map(|l| l.rsplit(',').next().unwrap()).collect();
        assert_eq!(value_col, vec!["1", "", "3", "4"]);
    }

    #[test]
    fn field_csv_rejects_unknown_format() {
        let parse = |name: &str| Error::from(name.parse::<CsvFormat>().expect_err(name));
        let err = parse("tsv");
        assert!(format!("{err}").contains("unknown CSV format"));
        assert_eq!(err.code(), "invalid_option");
        let err = parse("matirx");
        assert_eq!(
            err.message(),
            "unknown CSV format \"matirx\"; did you mean \"matrix\"? (expected \"long\" or \"matrix\")"
        );
    }

    #[test]
    fn field_csv_long_gates_grids_without_a_forward_map() {
        // A projected grid geolocates now (#470), so the long format exports it
        // rather than refusing.
        let polar = GridGeometry::PolarStereo(PolarStereoParams {
            ni: 1,
            nj: 1,
            ..cmc_polar()
        });
        let csv = field_csv(
            &source(&polar, "polar_stereo"),
            &[Some(1.0)],
            CsvFormat::Long,
        )
        .expect("a polar-stereographic grid exports the long format");
        let first = csv.lines().nth(1).expect("one data row");
        let cells: Vec<f64> = first
            .split(',')
            .map(|c| c.parse().expect("numeric"))
            .collect();
        assert!(
            (cells[0] - 11.43).abs() < 1e-6 && (cells[1] + 110.27).abs() < 1e-6,
            "the row carries the grid's own first point, got: {first}"
        );

        // Space view (§3.90) still has no forward map — part of its scan-angle
        // grid is off the disc — so it must error rather than emit bad
        // coordinates. The message must be about CSV and point at the Matrix
        // layout, not leak the shared gate's contour wording (#337).
        //
        // The disc below is nominal GOES-East: nothing here reads a coordinate
        // off it, because the refusal is the family's, not this grid's.
        let space_view = GridGeometry::Geostationary(GeostationaryParams {
            ni: 1,
            nj: 1,
            h_metres: 42_164_000.0,
            r_eq: 6_378_137.0,
            r_pol: 6_356_752.314,
            sub_lon_deg: -75.0,
            sweep_x: true,
            x0: -0.1012,
            dx_rad: 0.0202,
            y0: 0.1012,
            dy_rad: -0.0202,
        });
        let err = field_csv(
            &source(&space_view, "space_view"),
            &[Some(1.0)],
            CsvFormat::Long,
        )
        .expect_err("a grid without coordinates is gated");
        let msg = format!("{err}");
        assert!(
            msg.contains("long CSV") && msg.contains("Matrix"),
            "actionable CSV-specific message, got: {msg}"
        );
        assert!(
            !msg.contains("contour"),
            "the CSV gate must not surface contour wording, got: {msg}"
        );
    }

    #[test]
    fn warps_grib2_rotated_latlon_to_equirectangular() {
        // #120: a GRIB2 rotated lat/lon (§3.1) source grid must reproject. The
        // corners are rotated-frame coordinates, so the warp rotates each
        // geographic output point into the grid's frame before sampling.
        // Synthetic uniform field — testing warp geometry, not value transport.
        let geometry = GridGeometry::RotatedLatLon(rotated_latlon());
        let raw: Vec<Option<f64>> = vec![Some(1.0); 16 * 31];
        let out = warp_field(
            &source(&geometry, "rotated_latlon"),
            &raw,
            WarpTarget::Equirectangular,
            &resolved("nearest", None),
        )
        .expect("rotated lat/lon warp");

        let present = out.mask.iter().filter(|&&m| m == 1).count();
        assert!(present > 0, "rotated warp produced an empty mask");
        for (i, &m) in out.mask.iter().enumerate() {
            if m == 1 {
                assert_eq!(out.values[i], 1.0, "present pixel {i} should be 1.0");
            }
        }
        // The geographic extent is the unrotated perimeter box. With the pole at
        // (0,0) the fixture's grid sweeps the high-latitude north side; the
        // reported box must be non-degenerate and stay within valid ranges.
        let LonLatBox {
            lat_min,
            lat_max,
            lon_min,
            lon_max,
        } = LonLatBox::from_array(out.bounds.expect("rotated grid has bounds"));
        assert!(
            lat_max > lat_min && lat_max <= 90.01,
            "lat box {lat_min}..{lat_max}"
        );
        assert!(lon_max > lon_min, "lon box {lon_min}..{lon_max}");
        assert!(out.width > 0 && out.height > 0);
        assert!(
            out.summary.contains("rotated_latlon") && out.summary.contains("equirectangular"),
            "summary should name source kind + target, got: {}",
            out.summary
        );
    }
}
#[cfg(all(
    test,
    feature = "grib1",
    feature = "grib2",
    feature = "render",
    feature = "analysis"
))]
mod planar_geolocation_tests {
    use super::*;
    use fieldglass_core::{
        GaussianParams, GeostationaryParams, LambertAzimuthalParams, LambertParams, LatLonParams,
        MercatorParams, PolarStereoParams, RotatedLatLonParams, SpatialIndex,
        TransverseMercatorParams,
    };

    /// NOAA Eta, GDS template 3.30 (Lambert conformal), 93×65 at 81.271 km.
    const ETA_LAMBERT: &str = "../fieldglass-grib2/tests/fixtures/eta_lambert_msg0.grib2";
    /// CMC 300 hPa wind, GRIB1 grid type 5 (polar stereographic), 135×95 at
    /// 60 km. Its top row runs across the antimeridian, which is why it is the
    /// fixture for the longitude-cut case below.
    const CMC_POLAR: &str = "../fieldglass-grib1/tests/fixtures/cmc_wind_300_2010052400_p012.grib";

    /// The geometry of message 0 of a GRIB2 fixture, as the decoder states it.
    /// Both fixtures belong to the format crates, so every test that reaches
    /// one asks [`outside_workspace`](crate::test_fixtures::outside_workspace)
    /// first.
    fn grib2_geometry(path: &str) -> GridGeometry {
        let bytes = crate::test_fixtures::sibling(path);
        let reader = fieldglass_grib2::Grib2Reader::from_bytes(bytes).expect("grib2 parse");
        GridGeometry::from(reader.messages()[0].gds())
    }

    /// The geometry of message 0 of a GRIB1 fixture.
    fn grib1_geometry(path: &str) -> GridGeometry {
        let bytes = crate::test_fixtures::sibling(path);
        let reader = fieldglass_grib1::Grib1Reader::from_bytes(bytes).expect("grib1 parse");
        let gds = reader.messages()[0]
            .gds()
            .expect("the message carries a GDS");
        GridGeometry::from(gds)
    }

    /// A [`Source`] over a geometry that resolved, with the family name a host
    /// would print for it and the scan a message with no flags reads as.
    ///
    /// The dimensions fall back to zero for a family that states none — an
    /// unmodeled one — because the cases that use those are asking what the
    /// operation *refuses*, and a refusal never reaches the raster.
    fn source<'a>(geometry: &'a GridGeometry, family: &'a str) -> Source<'a> {
        let (ni, nj) = geometry.dims().unwrap_or((0, 0));
        Source {
            geometry: Ok(geometry),
            ni,
            nj,
            scan: Scan::north_down(),
            family,
            points_per_row: None,
        }
    }

    /// The Lambert cone the Eta fixture declares, so a case below can collapse
    /// one parameter of it and leave the rest real.
    fn eta_lambert_params() -> LambertParams {
        match grib2_geometry(ETA_LAMBERT) {
            GridGeometry::Lambert(p) => p,
            other => panic!("the Eta fixture is a Lambert grid, got {}", other.kind()),
        }
    }

    /// The polar stereographic grid the CMC fixture declares.
    fn cmc_polar_params() -> PolarStereoParams {
        match grib1_geometry(CMC_POLAR) {
            GridGeometry::PolarStereo(p) => p,
            other => panic!("the CMC fixture is a polar grid, got {}", other.kind()),
        }
    }

    /// A cell the ±180° cut runs through interpolates *across* the cut, not the
    /// long way round the globe. The CMC polar grid's top rows cross the
    /// antimeridian, so the naive average of two corners a few kilometres apart
    /// lands half a world away — the streak this guards against.
    #[test]
    fn a_cell_straddling_the_longitude_cut_interpolates_across_it() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let geometry = grib1_geometry(CMC_POLAR);
        let (ni, nj) = geometry.dims().expect("the polar grid states dims");
        assert_eq!((ni, nj), (135, 95), "the CMC fixture's raster");
        let forward = forward_geolocation(&geometry).expect("a polar grid geolocates");
        let lon = |i, j| forward(i, j).expect("every point geolocates").1;

        // The first cell whose two upper corners sit on opposite sides of the
        // cut — a contour vertex on that edge is the one that used to jump. The
        // search finding a cell at all is part of the assertion: without one the
        // test would pass vacuously.
        let straddle = (0..nj - 1)
            .flat_map(|j| (0..ni - 1).map(move |i| (i, j)))
            .find(|&(i, j)| (lon(i + 1, j) - lon(i, j)).abs() > 180.0);
        let (i, j) = straddle.expect("the CMC polar grid crosses the antimeridian");
        let (west, east) = (lon(i, j), lon(i + 1, j));
        assert!(
            cell_crosses_lon_cut([west, east, lon(i, j + 1), lon(i + 1, j + 1)]),
            "the cut runs through cell ({i},{j}): {west}..{east}"
        );

        let (_, mid) = forward_bilinear(forward.as_ref(), ni, nj, i as f64 + 0.5, j as f64, false)
            .expect("the cell's midpoint geolocates");
        // Half the short way from the west corner to the east one.
        let want = normalize_lon(west + normalize_lon(east - west) * 0.5);
        assert!(
            normalize_lon(mid - want).abs() < 1e-9,
            "cell ({i},{j}) spans {west}..{east}; its midpoint read {mid}, want {want}"
        );
        // What it used to read: the plain average of two corners on opposite
        // turns, most of a hemisphere from either of them.
        let naive = (west + east) / 2.0;
        assert!(
            normalize_lon(naive - want).abs() > 90.0,
            "this cell should be one the naive average gets badly wrong, \
             got {naive} against {want}"
        );
        // The vertex an unstraddled cell reports is untouched by any of this.
        let m = ni / 2;
        let (_, plain) = forward_bilinear(forward.as_ref(), ni, nj, m as f64 + 0.5, 0.0, false)
            .expect("a mid-grid vertex geolocates");
        let (w, e) = (lon(m, 0), lon(m + 1, 0));
        assert!(
            (plain - (w + e) / 2.0).abs() < 1e-9,
            "an ordinary cell still interpolates plainly: {plain} vs {w}..{e}"
        );
    }

    /// A grid whose projection constants are degenerate is refused outright,
    /// rather than exporting the coordinates such a projector still produces.
    /// The Lambert cone collapses when both standard parallels sit on the
    /// equator (`n = sin 0 = 0`), and the collapse is quiet: the arithmetic
    /// stays finite and every grid point simply inverts to the pole, so a CSV
    /// row of `-90,117.9,101333` looks exactly like a position.
    ///
    /// Both directions are asked. The warp refuses through
    /// [`require_reprojectable`]; the forward map — what the long CSV and the
    /// contour tracer read — must refuse with the same words, or the export
    /// comes back as a header with no rows under it, which reads as "no data"
    /// rather than as a broken grid.
    #[test]
    fn a_degenerate_projection_is_refused_rather_than_geolocated() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let real = GridGeometry::Lambert(eta_lambert_params());
        let flat_cone = GridGeometry::Lambert(LambertParams {
            latin1: 0.0,
            latin2: 0.0,
            ..eta_lambert_params()
        });

        let collapsed = source(&flat_cone, "lambert");
        let err = require_forward_geolocation(&collapsed, |gt| format!("unsupported {gt}"), "")
            .err()
            .expect("a collapsed cone has no forward map");
        assert!(
            err.message().contains("degenerate"),
            "the message should say why, got: {}",
            err.message()
        );
        assert!(
            require_reprojectable(&flat_cone, "lambert", None).is_err(),
            "and the warp refuses the same grid"
        );

        // The grid it was cloned from still geolocates, so the refusal is about
        // the parameters and not the family.
        let intact = source(&real, "lambert");
        assert!(
            require_forward_geolocation(&intact, |_| String::new(), "").is_ok(),
            "the real Eta cone geolocates"
        );
        assert!(require_reprojectable(&real, "lambert", None).is_ok());
    }

    /// A declined reduced grid is refused as a part circle only when its list
    /// is usable and has a row with points in it (#1967); a list of empty
    /// rows has no circle to cover part of.
    #[test]
    fn only_a_reduced_list_with_points_is_refused_as_a_part_circle() {
        let part = |family, pl: Option<&[u32]>| {
            declined_detail(family, pl, "x").contains("covers only part of a circle")
        };
        assert!(part("reduced_gaussian", Some(&[4, 8, 4])));
        assert!(part("reduced_latlon", Some(&[0, 8, 0])));
        assert!(!part("reduced_gaussian", Some(&[0, 0, 0])));
        assert!(!part("reduced_latlon", Some(&[])));
        assert!(!part("reduced_gaussian", None));
        assert!(!part("gaussian", Some(&[4, 8, 4])));
    }

    /// The other way to collapse a polar stereographic plane, and the one a
    /// radius check cannot reach: `LaD` past ±90°.
    ///
    /// The pole scale factor `k₀ = (1 + sin|LaD|)/2` is in `[0.5, 1]` for a real
    /// latitude of true scale, which is why this arm carried no constants check
    /// at all. §3.20 states `LaD` in sign-magnitude microdegrees though, so a
    /// message can say 270°, where `sin|LaD|` is -1 and `k₀` is exactly zero.
    /// The radius is untouched and every number stays finite, so a host's own
    /// radius guard passes it straight through and only the projector's check
    /// refuses it (#603).
    #[test]
    fn a_polar_stereo_lad_past_the_pole_is_refused() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let real = GridGeometry::PolarStereo(cmc_polar_params());
        let intact = source(&real, "polar_stereo");
        assert!(
            require_forward_geolocation(&intact, |gt| format!("unsupported {gt}"), "").is_ok(),
            "the real CMC grid geolocates"
        );

        let past_the_pole = GridGeometry::PolarStereo(PolarStereoParams {
            lad: 270.0,
            ..cmc_polar_params()
        });
        // The radius is intact, so the check that catches this is the
        // projector's and not a guard on the declared sphere.
        let radius = cmc_polar_params().earth_radius_m;
        assert!(
            radius.is_finite() && radius > 0.0,
            "the radius has nothing to object to here, but reads {radius}"
        );
        let collapsed = source(&past_the_pole, "polar_stereo");
        let err = require_forward_geolocation(&collapsed, |gt| format!("unsupported {gt}"), "")
            .err()
            .expect("a zero pole scale factor leaves no plane");
        assert!(
            err.message().contains("degenerate projection parameters"),
            "the message should name the degeneracy, got: {}",
            err.message()
        );
        assert!(
            require_reprojectable(&past_the_pole, "polar_stereo", None).is_err(),
            "and the warp refuses it too"
        );
    }

    /// The table is the gate: every grid type it names resolves to a forward
    /// map, and the refusal message for one it doesn't name reads the same list
    /// back. A family added to the dispatch without a table row simply never
    /// arrives here, and a row without a dispatch arm fails the first half.
    ///
    /// The keys are the *decoder's* family names and the dispatch is over
    /// [`GridGeometry`], so the two spellings differ for three rows: the reduced
    /// pair arrive widened to their regular sibling, and `"curvilinear"` arrives
    /// as [`GridGeometry::Lookup`]. That mapping is the interesting half — it is
    /// where a row could quietly stop matching anything.
    #[test]
    fn the_geolocatable_table_matches_the_dispatch() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let prose = geolocatable_families();
        for (grid_type, name) in GEOLOCATABLE_GRIDS {
            assert!(
                prose.contains(name),
                "{grid_type} is geolocatable but {name:?} is missing from {prose:?}"
            );
        }
        assert!(
            prose.starts_with("regular lat/lon, Mercator") && prose.contains(", and "),
            "the families read as a list: {prose}"
        );

        for (grid_type, _) in GEOLOCATABLE_GRIDS {
            let geometry = representative(grid_type);
            let place = forward_geolocation(&geometry).unwrap_or_else(|| {
                panic!(
                    "{grid_type} is in the table but its geometry ({}) has no forward map",
                    geometry.kind()
                )
            });
            // And it really does place a point, so an arm wired to a geometry
            // whose parameters it cannot use fails here rather than exporting a
            // CSV header with no rows under it.
            assert!(
                place(0, 0).is_some(),
                "{grid_type}: the first grid point has no position"
            );
        }

        // The families that deliberately have no forward map: space view, where
        // points off the disc have no position at all, and one this build does
        // not model. Reduced grids used to be here; they are widened to a
        // regular raster before any consumer sees them, and that raster
        // geolocates (#503).
        for (grid_type, geometry) in [
            ("space_view", representative("space_view")),
            (
                "bifourier",
                GridGeometry::Unsupported {
                    label: "bifourier".to_string(),
                    declared: None,
                },
            ),
            (
                "",
                GridGeometry::Unsupported {
                    label: String::new(),
                    declared: None,
                },
            ),
        ] {
            let declined = source(&geometry, grid_type);
            let err = require_forward_geolocation(
                &declined,
                |gt| {
                    format!(
                        "no coordinates for {gt:?} (only {})",
                        geolocatable_families()
                    )
                },
                "",
            )
            .err()
            .unwrap_or_else(|| panic!("{grid_type} must not geolocate"));
            let message = err.message();
            assert!(
                message.contains(grid_type) && message.contains(&prose),
                "the refusal for {grid_type:?} should name the grid and the \
                 supported list: {message}"
            );
        }
    }

    /// A grid of a family this build supports, declined because its numbers
    /// built no geometry, is refused for that rather than as an unsupported
    /// family (#843). Every refusal it reaches says so: the reprojection gate
    /// (warp, overlay, probe on a map) and the forward-map gate (contours,
    /// arrows, long CSV). A template this build does not model keeps its
    /// "not yet supported" wording at both.
    #[test]
    fn a_declined_family_is_refused_as_unbuilt_not_unsupported() {
        for family in ["rotated_latlon", "transverse_mercator", "space_view"] {
            let geometry = GridGeometry::Unsupported {
                label: family.to_string(),
                declared: None,
            };
            let src = source(&geometry, family);
            for message in [
                require_reprojectable(&geometry, family, None)
                    .expect_err("no geometry to reproject")
                    .message(),
                require_forward_geolocation(&src, |gt| format!("unsupported {gt}"), "a loss")
                    .err()
                    .expect("no geometry to place a point")
                    .message(),
            ] {
                assert!(
                    message.starts_with(&format!(
                        "the {family:?} grid's geometry could not be built"
                    )),
                    "{family}: {message}"
                );
                assert!(
                    !message.contains("not yet supported"),
                    "{family}: {message}"
                );
                assert!(!message.contains("unsupported"), "{family}: {message}");
            }
        }
        let unmodeled = GridGeometry::Unsupported {
            label: "unsupported(3.4)".to_string(),
            declared: None,
        };
        assert_eq!(
            require_reprojectable(&unmodeled, "unsupported(3.4)", None)
                .expect_err("unmodeled")
                .message(),
            "reprojection not yet supported for grid type \"unsupported(3.4)\""
        );
        let src = source(&unmodeled, "unsupported(3.4)");
        assert_eq!(
            require_forward_geolocation(&src, |gt| format!("unsupported {gt}"), "a loss")
                .err()
                .expect("unmodeled")
                .message(),
            "unsupported unsupported(3.4)"
        );
    }

    /// Bilinear is offered exactly where the warp would blend (#1225): every
    /// formula grid that reprojects, the space view included, and no lookup
    /// grid, which `warp` draws nearest whatever it is asked. A geometry that
    /// places nothing has no warp to resample, whatever its family.
    #[test]
    fn bilinear_is_offered_where_the_warp_blends() {
        // The Lambert and polar representatives read the format crates'
        // fixtures, which a packaged crate does not carry.
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        for (grid_type, _) in GEOLOCATABLE_GRIDS
            .iter()
            .chain(&[("space_view", "space view")])
        {
            let geometry = representative(grid_type);
            let blends = Resampling::from_grid(geometry.resampling(), Resampling::Bilinear)
                == Resampling::Bilinear;
            assert_eq!(
                crate::api::GridSupport::of(&geometry).bilinear,
                blends,
                "{grid_type}: the answer is the warp's"
            );
            assert_eq!(
                blends,
                *grid_type != "curvilinear",
                "{grid_type}: only the list of cell centers draws nearest"
            );
        }
        let unmodeled = GridGeometry::Unsupported {
            label: "unsupported(3.4)".to_string(),
            declared: None,
        };
        assert_eq!(unmodeled.resampling(), GridResampling::Any);
        assert!(
            !crate::api::GridSupport::of(&unmodeled).bilinear,
            "a geometry that places nothing has nothing to resample"
        );
    }

    /// The source-view probe of every cell of `geometry`, row 0 at pixel row 0.
    fn source_probes(geometry: &GridGeometry) -> Vec<PixelProbe> {
        let src = source(geometry, geometry.label());
        let (ni, nj) = (src.ni, src.nj);
        let values = vec![Some(1.0); (ni * nj) as usize];
        let options = RenderOptions::new(crate::Projection::Source, crate::Resampling::Nearest);
        let flip = src
            .scan
            .source_rows(options.orientation.rows())
            .is_reversed();
        (0..nj)
            .flat_map(|j| (0..ni).map(move |i| (i, j)))
            .map(|(i, j)| {
                let py = if flip { nj - 1 - j } else { j };
                probe_pixel(&src, &values, &options, i, py)
                    .expect("the probe runs")
                    .expect("the pixel is on the raster")
            })
            .collect()
    }

    /// A Lambert azimuthal grid wider than the Earth (#1676): its far cells lie
    /// past the edge of the projection's disc (a circle of radius 2R on a
    /// sphere), the antipode's image, where the inverse has no solution. Each
    /// such cell says it is off the Earth; every placed cell does not.
    #[test]
    fn a_lambert_azimuthal_cell_past_the_2r_circle_is_off_the_earth() {
        let wide = GridGeometry::LambertAzimuthal(LambertAzimuthalParams {
            dx_metres: 3_000_000.0,
            dy_metres: 3_000_000.0,
            ..match representative("lambert_azimuthal") {
                GridGeometry::LambertAzimuthal(p) => p,
                other => panic!("{}", other.kind()),
            }
        });
        let probes = source_probes(&wide);
        let off = probes.iter().filter(|p| p.lat.is_none()).count();
        assert!(
            off > 0 && off < probes.len(),
            "{off} of {} cells unplaced: the grid should straddle the disc's edge",
            probes.len()
        );
        for p in &probes {
            assert_eq!(p.off_earth, p.lat.is_none(), "{p:?}");
        }
    }

    /// A lookup grid's cell with no coordinate has no position, and is not
    /// called off the Earth: nothing says where it looks.
    #[test]
    fn a_lookup_cell_without_a_coordinate_is_not_off_the_earth() {
        let lookup = GridGeometry::Lookup(
            SpatialIndex::new(
                2,
                2,
                &[50.0, f64::NAN, 49.0, 49.0],
                &[-1.0, f64::NAN, -1.0, 0.0],
            )
            .expect("three finite centers build an index"),
        );
        let probes = source_probes(&lookup);
        assert_eq!(probes[1].lat, None, "the cell without a coordinate");
        assert!(probes[0].lat.is_some());
        assert!(probes.iter().all(|p| !p.off_earth), "{probes:?}");
    }

    /// `geometry` with its grid reshaped to `ni × nj` columns and rows, where
    /// the family states its own shape. A lookup grid is rebuilt over centers
    /// strung along a diagonal, and a family with no dimensions is `None`.
    fn reshaped(geometry: &GridGeometry, ni: u32, nj: u32) -> Option<GridGeometry> {
        Some(match geometry {
            GridGeometry::LatLon(p) => GridGeometry::LatLon(LatLonParams { ni, nj, ..*p }),
            GridGeometry::Gaussian(p) => GridGeometry::Gaussian(GaussianParams { ni, nj, ..*p }),
            GridGeometry::Mercator(p) => GridGeometry::Mercator(MercatorParams { ni, nj, ..*p }),
            GridGeometry::RotatedLatLon(p) => {
                GridGeometry::RotatedLatLon(RotatedLatLonParams { ni, nj, ..*p })
            }
            GridGeometry::Lambert(p) => GridGeometry::Lambert(LambertParams { ni, nj, ..*p }),
            GridGeometry::PolarStereo(p) => {
                GridGeometry::PolarStereo(PolarStereoParams { ni, nj, ..*p })
            }
            GridGeometry::TransverseMercator(p) => {
                GridGeometry::TransverseMercator(TransverseMercatorParams { ni, nj, ..*p })
            }
            GridGeometry::LambertAzimuthal(p) => {
                GridGeometry::LambertAzimuthal(LambertAzimuthalParams { ni, nj, ..*p })
            }
            GridGeometry::Geostationary(p) => {
                GridGeometry::Geostationary(GeostationaryParams { ni, nj, ..*p })
            }
            GridGeometry::Lookup(_) => {
                let n = (ni * nj) as usize;
                let lats: Vec<f64> = (0..n).map(|k| 50.0 - 0.5 * k as f64).collect();
                let lons: Vec<f64> = (0..n).map(|k| -2.0 + 0.5 * k as f64).collect();
                GridGeometry::Lookup(SpatialIndex::new(ni, nj, &lats, &lons)?)
            }
            _ => return None,
        })
    }

    /// Each `GridSupport` answer is "the operation succeeds and draws or writes
    /// something" (#1986). An operation that returns `Ok` with nothing in it (a
    /// long CSV that is only its header, contours with no line) is a refusal in
    /// a host's eyes, so it counts as one here; that is the difference between a
    /// grid the operation takes and one it merely does not fail on.
    ///
    /// Held over every family at its full shape and again with one row, one
    /// column and a single cell, so a family whose short grid places nothing, or
    /// a future family, fails here rather than in a panel. The panel's reason
    /// for a grid with the long CSV and no contours, a single row or column,
    /// rests on the pairs asserted last.
    #[test]
    fn grid_support_is_whether_the_operation_gives_something_for_every_family() {
        // The Lambert and polar representatives read the format crates'
        // fixtures, which a packaged crate does not carry.
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let mut full: Vec<(String, GridGeometry)> = GEOLOCATABLE_GRIDS
            .iter()
            .map(|(key, _)| ((*key).to_string(), representative(key)))
            .collect();
        full.push(("space_view".into(), representative("space_view")));
        let mut grids = full.clone();
        for (name, geometry) in &full {
            for (ni, nj) in [(9, 1), (1, 7), (1, 1)] {
                if let Some(short) = reshaped(geometry, ni, nj) {
                    grids.push((format!("{name} {ni} × {nj}"), short));
                }
            }
        }
        // More rows than the Gaussian nodes have: its last rows have no
        // latitude, so a zonal mean is refused while the points that are
        // placed still write.
        grids.push((
            "gaussian with rows past its nodes".into(),
            GridGeometry::Gaussian(GaussianParams {
                ni: 8,
                nj: 12,
                lat_first: 73.8,
                lon_first: 0.0,
                lat_last: -73.8,
                lon_last: 315.0,
                n_parallels: 4,
            }),
        ));
        grids.push((
            "unsupported".into(),
            GridGeometry::Unsupported {
                label: "x".into(),
                declared: None,
            },
        ));
        let mut short_with_csv_only = 0;
        for (name, geometry) in &grids {
            let s = crate::api::GridSupport::of(geometry);
            let (ni, nj) = geometry.dims().unwrap_or((2, 2));
            let source = Source {
                geometry: Ok(geometry),
                ni,
                nj,
                scan: Scan::north_down(),
                family: geometry.label(),
                points_per_row: None,
            };
            // Not constant, so a contour has a line to draw wherever it can.
            let values: Vec<Option<f64>> = (0..ni as usize * nj as usize)
                .map(|k| Some((k % 7) as f64 + (k / 7) as f64 * 0.5))
                .collect();
            let options = RenderOptions::new(crate::Projection::Source, crate::Resampling::Nearest);
            let contours = contour_polylines(&source, &values, &options, None)
                .is_ok_and(|c| !c.seg_lengths.is_empty());
            let vectors = vector_polylines(
                &source,
                &values,
                &source,
                &values,
                &options,
                &VectorOptions::default(),
            )
            .is_ok_and(|a| !a.runs.seg_lengths.is_empty());
            let zonal =
                zonal_mean(&source, &values, None, None).is_ok_and(|l| l.stats.valid_count > 0);
            let long_csv = field_csv(&source, &values, CsvFormat::Long)
                .is_ok_and(|csv| csv.lines().count() > 1);
            assert_eq!(s.contours, contours, "{name}: contours");
            assert_eq!(s.vectors, vectors, "{name}: vectors");
            assert_eq!(s.zonal_mean, zonal, "{name}: zonal mean");
            assert_eq!(s.long_csv, long_csv, "{name}: long CSV");

            // The pairs the panel reads its reason from.
            assert_eq!(
                s.vectors, s.contours,
                "{name}: arrows and contours go together"
            );
            assert!(!s.contours || s.long_csv, "{name}: contours need positions");
            if s.long_csv && !s.contours {
                let short = geometry.dims().is_some_and(|(ni, nj)| ni < 2 || nj < 2);
                assert!(
                    short,
                    "{name}: long CSV without contours means a short side"
                );
                short_with_csv_only += 1;
            }
        }
        assert!(short_with_csv_only > 0, "the pattern is exercised");
    }

    /// One well-formed geometry per [`GEOLOCATABLE_GRIDS`] key, plus the space
    /// view. Written out rather than read from fixtures because the point is the
    /// *key → variant* mapping: a row whose family no longer resolves to a
    /// variant with a forward map has to fail, and a corpus that happens not to
    /// carry that family would hide it.
    fn representative(grid_type: &str) -> GridGeometry {
        match grid_type {
            // Both reduced rows arrive widened to their regular sibling.
            "latlon" | "reduced_latlon" => GridGeometry::LatLon(LatLonParams {
                ni: 8,
                nj: 5,
                lat_first: 60.0,
                lon_first: -10.0,
                lat_last: 40.0,
                lon_last: 25.0,
            }),
            "gaussian" | "reduced_gaussian" => GridGeometry::Gaussian(GaussianParams {
                ni: 16,
                nj: 8,
                lat_first: 79.0,
                lon_first: 0.0,
                lat_last: -79.0,
                lon_last: 337.5,
                n_parallels: 4,
            }),
            "mercator" => GridGeometry::Mercator(MercatorParams {
                ni: 8,
                nj: 5,
                lat_first: 40.0,
                lon_first: -10.0,
                lat_last: 20.0,
                lon_last: 25.0,
            }),
            "rotated_latlon" => GridGeometry::RotatedLatLon(RotatedLatLonParams {
                ni: 8,
                nj: 5,
                lat_first: 10.0,
                lon_first: -10.0,
                lat_last: -10.0,
                lon_last: 25.0,
                south_pole_lat: -30.0,
                south_pole_lon: 10.0,
                angle_of_rotation: 0.0,
            }),
            // A lookup grid is a list of cell centers, so its representative is
            // the smallest index that builds: four cells with real positions.
            "curvilinear" => GridGeometry::Lookup(
                SpatialIndex::new(2, 2, &[50.0, 50.0, 49.0, 49.0], &[-1.0, 0.0, -1.0, 0.0])
                    .expect("four finite centers build an index"),
            ),
            "lambert" => GridGeometry::Lambert(eta_lambert_params()),
            "polar_stereo" => GridGeometry::PolarStereo(cmc_polar_params()),
            "transverse_mercator" => GridGeometry::TransverseMercator(TransverseMercatorParams {
                semi_major_m: 6_377_563.396,
                semi_minor_m: 6_356_256.909,
                ni: 8,
                nj: 5,
                lat_ref: 49.0,
                lon_ref: -2.0,
                scale_factor: 0.999_601_27,
                false_easting_m: 400_000.0,
                false_northing_m: -100_000.0,
                x1_metres: 200_000.0,
                y1_metres: 200_000.0,
                dx_metres: 2_000.0,
                dy_metres: 2_000.0,
            }),
            "lambert_azimuthal" => GridGeometry::LambertAzimuthal(LambertAzimuthalParams {
                semi_major_m: 6_378_137.0,
                semi_minor_m: 6_356_752.314_2,
                ni: 8,
                nj: 5,
                lat_first: 35.0,
                lon_first: -10.0,
                standard_parallel: 52.0,
                central_longitude: 10.0,
                dx_metres: 250_000.0,
                dy_metres: 250_000.0,
            }),
            "space_view" => GridGeometry::Geostationary(GeostationaryParams {
                ni: 8,
                nj: 5,
                h_metres: 35_786_023.0,
                r_eq: 6_378_137.0,
                r_pol: 6_356_752.314_2,
                sub_lon_deg: -75.0,
                sweep_x: true,
                x0: -0.101_332,
                dx_rad: 5.6e-5,
                y0: 0.128_212,
                dy_rad: -5.6e-5,
            }),
            other => panic!("no representative geometry for {other:?}"),
        }
    }
}

#[cfg(all(test, feature = "analysis"))]
mod lonlat_isoline_tests {
    use super::*;

    fn cut(ends: [(f64, f64); 2]) -> Vec<[f64; 4]> {
        let mut out = Vec::new();
        cut_at_antimeridian(ends, &mut out);
        out
    }

    #[test]
    fn a_segment_away_from_the_meridian_is_kept_longitude_first() {
        // (lat, lon) in, [lon, lat, lon, lat] out, longitudes folded into
        // [-180, 180].
        assert_eq!(
            cut([(10.0, 20.0), (11.0, 22.0)]),
            [[20.0, 10.0, 22.0, 11.0]]
        );
        assert_eq!(
            cut([(10.0, 350.0), (11.0, 352.0)]),
            [[-10.0, 10.0, -8.0, 11.0]]
        );
    }

    #[test]
    fn a_segment_across_the_meridian_comes_back_once_per_side() {
        // 178 east to 184 (= -176): a third of the way along, at 180, the
        // latitude is a third of the way from 10 to 16.
        assert_eq!(
            cut([(10.0, 178.0), (16.0, 184.0)]),
            [[178.0, 10.0, 180.0, 12.0], [-180.0, 12.0, -176.0, 16.0]]
        );
        // And west, from -179 to 177.
        assert_eq!(
            cut([(0.0, -179.0), (4.0, 177.0)]),
            [[-179.0, 0.0, -180.0, 1.0], [180.0, 1.0, 177.0, 4.0]]
        );
    }

    #[test]
    fn an_end_on_the_meridian_takes_its_partners_side() {
        // One segment each: no zero-length piece, no span across the map.
        assert_eq!(
            cut([(5.0, 180.0), (6.0, 178.0)]),
            [[180.0, 5.0, 178.0, 6.0]]
        );
        assert_eq!(
            cut([(5.0, 178.0), (6.0, -180.0)]),
            [[178.0, 5.0, 180.0, 6.0]]
        );
        assert_eq!(
            cut([(5.0, 180.0), (6.0, 182.0)]),
            [[-180.0, 5.0, -178.0, 6.0]]
        );
    }

    #[test]
    fn a_grid_straddling_the_meridian_cuts_the_cell_across_it() {
        // Three columns at 175, 179 and 183 (= -177), rows at 0 and 4. No
        // committed fixture has a cell that straddles 180 between columns, so
        // this grid is built for it.
        let forward = |i: u32, j: u32| Some((f64::from(j) * 4.0, 175.0 + f64::from(i) * 4.0));
        // Level 0.75 crosses the middle cell from (1, 0.25), at 179 and lat 1,
        // to (1.75, 1), at 182 and lat 4: a third of the way along, at 180,
        // the latitude is 2.
        let values: Vec<Option<f64>> = [0.0, 1.0, 2.0, 0.0, 0.0, 1.0].map(Some).to_vec();
        let traced = fieldglass_core::contour_segments(&values, 3, 2, &[0.75]);
        let grid_segments = traced[0].segments.len();
        let placed = lonlat_isolines(&forward, (3, 2), traced, false);
        assert_eq!(placed[0].value, 0.75);
        let segs = &placed[0].segments;
        assert_eq!(
            segs.len(),
            grid_segments + 1,
            "one segment cut in two: {segs:?}"
        );
        assert!(
            segs.windows(2).any(|w| w[0] == [179.0, 1.0, 180.0, 2.0]
                && w[1][..2] == [-180.0, 2.0]
                && (w[1][2] + 178.0).abs() < 1e-12
                && (w[1][3] - 4.0).abs() < 1e-12),
            "{segs:?}"
        );
        assert!(
            segs.iter().all(|s| (s[2] - s[0]).abs() <= 180.0),
            "{segs:?}"
        );
    }
}

#[cfg(all(test, feature = "render"))]
mod domain_mask_tests {
    use super::*;
    use fieldglass_core::LatLonParams;

    fn grid() -> GridGeometry {
        GridGeometry::LatLon(LatLonParams {
            ni: 36,
            nj: 19,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 350.0,
        })
    }

    fn source(geometry: &GridGeometry) -> Source<'_> {
        Source {
            geometry: Ok(geometry),
            ni: 36,
            nj: 19,
            scan: Scan::north_down(),
            family: "latlon",
            points_per_row: None,
        }
    }

    fn mollweide() -> RenderOptions {
        RenderOptions::new(Projection::Mollweide, Resampling::Nearest)
    }

    fn made(memo: &WarpMemo) -> u64 {
        memo.domains.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[test]
    fn a_bitset_holds_the_mask_it_was_made_from() {
        let mask: Vec<u8> = (0..200).map(|i| u8::from(i % 3 == 0 || i == 199)).collect();
        let domain = DomainMask::from_mask(&mask);
        for (i, &m) in mask.iter().enumerate() {
            assert_eq!(domain.contains(i), m != 0, "pixel {i}");
        }
        assert!(!domain.contains(200) && !domain.contains(usize::MAX));
    }

    /// The domain is made once a key (#1064): a second count, a repaint or a
    /// warp over the plan budget reuses the one kept rather than projecting
    /// again.
    #[test]
    fn a_kept_domain_is_made_once() {
        let geometry = std::sync::Arc::new(grid());
        let src = source(&geometry);
        let o = mollweide();
        let none = |memo: &WarpMemo| {
            memo.no_data_pixels(&geometry, &src, &o, &[])
                .expect("parses")
                .expect("a warp counts")
        };

        // Over the budget: projected the first time, kept after.
        let tight = WarpMemo::with_max_plan_bytes(0);
        none(&tight);
        none(&tight);
        assert_eq!(made(&tight), 1, "the second call projects nothing");
        assert_eq!(tight.plans_made(), 0);

        // Within it: before a draw, kept on its own; once a plan is kept, read
        // off it once and reused by every repaint.
        let memo = WarpMemo::new();
        none(&memo);
        none(&memo);
        assert_eq!(made(&memo), 1);
        let values = vec![Some(1.0); 36 * 19];
        memo.project(&geometry, &src, &values, &o)
            .expect("projects");
        none(&memo);
        memo.project(&geometry, &src, &values, &o)
            .expect("repaints");
        none(&memo);
        assert_eq!(made(&memo), 2, "one more, off the plan");
        assert_eq!(memo.plans_made(), 1);
        // Another window is another key: a new domain.
        let mut window = o.clone();
        window.bounds_lat_min = Some(-30.0);
        window.bounds_lat_max = Some(30.0);
        window.bounds_lon_min = Some(10.0);
        window.bounds_lon_max = Some(60.0);
        window.projection = Projection::Equirectangular;
        memo.no_data_pixels(&geometry, &src, &window, &[])
            .expect("parses");
        assert_eq!(made(&memo), 3);
    }
}

#[cfg(all(test, feature = "analysis"))]
mod field_summary_tests {
    use super::*;
    use fieldglass_core::LatLonParams;

    /// 3 columns 10° apart from 0°E, 2 rows from 40°N to 30°N.
    fn grid() -> GridGeometry {
        GridGeometry::LatLon(LatLonParams {
            ni: 3,
            nj: 2,
            lat_first: 40.0,
            lon_first: 0.0,
            lat_last: 30.0,
            lon_last: 20.0,
        })
    }

    fn on(geometry: Result<&GridGeometry, Error>, ni: u32, nj: u32) -> Source<'_> {
        Source {
            geometry,
            ni,
            nj,
            scan: Scan::north_down(),
            family: "latlon",
            points_per_row: None,
        }
    }

    fn point(grid_i: u32, grid_j: u32, lat: Option<f64>, lon: Option<f64>) -> SummaryPoint {
        SummaryPoint {
            grid_i,
            grid_j,
            lat,
            lon,
        }
    }

    #[test]
    fn names_the_extremes_where_they_are_and_the_mean() {
        let g = grid();
        // Row 0: 2, 8, 5. Row 1: 1, 9, 5.
        let values = [2.0, 8.0, 5.0, 1.0, 9.0, 5.0].map(Some);
        let s = field_summary(&on(Ok(&g), 3, 2), &values).expect("a summary");
        assert_eq!((s.count, s.min, s.max), (6, 1.0, 9.0));
        assert!((s.mean - 5.0).abs() < 1e-12, "{}", s.mean);
        assert_eq!((s.min_count, s.max_count), (1, 1));
        assert_eq!(s.min_at, point(0, 1, Some(30.0), Some(0.0)));
        assert_eq!(s.max_at, point(1, 1, Some(30.0), Some(10.0)));
    }

    #[test]
    fn counts_only_finite_values_and_names_the_first_of_a_tie() {
        let g = grid();
        let values = [
            None,
            Some(f64::NAN),
            Some(4.0),
            Some(f64::INFINITY),
            Some(4.0),
            Some(-1.0),
        ];
        let s = field_summary(&on(Ok(&g), 3, 2), &values).expect("a summary");
        assert_eq!((s.count, s.min, s.max), (3, -1.0, 4.0));
        assert!((s.mean - 7.0 / 3.0).abs() < 1e-12, "{}", s.mean);
        // The first 4 in storage order.
        assert_eq!((s.max_count, s.max_at.grid_i, s.max_at.grid_j), (2, 2, 0));
        assert_eq!((s.min_count, s.min_at.grid_i, s.min_at.grid_j), (1, 2, 1));
    }

    #[test]
    fn a_constant_field_is_its_value_everywhere() {
        let g = grid();
        let s = field_summary(&on(Ok(&g), 3, 2), &[Some(0.1); 6]).expect("a summary");
        assert_eq!((s.min, s.mean, s.max), (0.1, 0.1, 0.1));
        assert_eq!((s.min_count, s.max_count), (6, 6));
    }

    #[test]
    fn values_near_the_largest_double_keep_a_finite_mean() {
        let g = grid();
        let s = field_summary(&on(Ok(&g), 3, 2), &[Some(f64::MAX); 6]).expect("a summary");
        assert_eq!(s.mean, f64::MAX);
        let both = [
            f64::MAX,
            -f64::MAX,
            f64::MAX,
            -f64::MAX,
            f64::MAX,
            -f64::MAX,
        ]
        .map(Some);
        let s = field_summary(&on(Ok(&g), 3, 2), &both).expect("a summary");
        assert!(s.mean.is_finite() && s.mean.abs() < 1e300, "{}", s.mean);
    }

    #[test]
    fn values_that_cancel_keep_a_mean_free_of_rounding_noise() {
        // A plain running sum of these thirds loses the 1/3 to the rounding
        // of the 1e16 terms, and says 0 or 0.5.
        let g = grid();
        let values = [Some(1e16), Some(1.0), Some(-1e16), None, None, None];
        let s = field_summary(&on(Ok(&g), 3, 2), &values).expect("a summary");
        assert!((s.mean - 1.0 / 3.0).abs() < 1e-15, "{}", s.mean);
    }

    #[test]
    fn nothing_to_summarize_is_none() {
        let g = grid();
        assert_eq!(field_summary(&on(Ok(&g), 3, 2), &[None; 6]), None);
        assert_eq!(field_summary(&on(Ok(&g), 3, 2), &[Some(f64::NAN); 6]), None);
        // Not one value per cell.
        assert_eq!(field_summary(&on(Ok(&g), 3, 2), &[Some(1.0); 5]), None);
        assert_eq!(field_summary(&on(Ok(&g), 3, 2), &[Some(1.0); 7]), None);
        assert_eq!(field_summary(&on(Ok(&g), 0, 0), &[]), None);
    }

    #[test]
    fn an_unplaced_grid_still_names_its_cells() {
        let values = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0].map(Some);
        let unplaced = on(Err(Error::unsupported("not placed")), 3, 2);
        let s = field_summary(&unplaced, &values).expect("a summary");
        assert_eq!(s.max_at, point(2, 1, None, None));
    }

    /// A reduced row's widened repeats are not points of the file (#244):
    /// the count and the mean are over the file's own, and an extreme sits at
    /// the longitude the file gives its point.
    #[test]
    fn a_reduced_grid_counts_its_own_points() {
        let g = GridGeometry::LatLon(LatLonParams {
            ni: 4,
            nj: 2,
            lat_first: 45.0,
            lon_first: 0.0,
            lat_last: -45.0,
            lon_last: 270.0,
        });
        let pl = [4, 2];
        // Row 1 holds 2 points widened to 4 columns as (a, b, b, a): columns
        // 0 and 1 are the file's, at 0° and 180°.
        let values = [1.0, 2.0, 3.0, 4.0, 10.0, 0.0, 0.0, 10.0].map(Some);
        let source = Source {
            points_per_row: Some(&pl),
            ..on(Ok(&g), 4, 2)
        };
        let s = field_summary(&source, &values).expect("a summary");
        assert_eq!(s.count, 6);
        assert!((s.mean - 20.0 / 6.0).abs() < 1e-12, "{}", s.mean);
        assert_eq!((s.max_count, s.min_count), (1, 1));
        assert_eq!(s.max_at, point(0, 1, Some(-45.0), Some(0.0)));
        assert_eq!(s.min_at, point(1, 1, Some(-45.0), Some(-180.0)));
    }
}

#[cfg(all(test, feature = "render"))]
mod plus_y_tests {
    use super::*;
    use fieldglass_core::{GaussianParams, LambertParams, LatLonParams};

    fn lambert(earth_radius_m: f64, dy_metres: f64) -> GridGeometry {
        GridGeometry::Lambert(LambertParams {
            earth_radius_m,
            ni: 100,
            nj: 80,
            lat_first: 21.14,
            lon_first: -122.72,
            lad: 38.5,
            lov: -97.5,
            dx_metres: 3000.0,
            dy_metres,
            latin1: 38.5,
            latin2: 38.5,
        })
    }

    fn gaussian(lat_first: f64, lat_last: f64) -> GridGeometry {
        GridGeometry::Gaussian(GaussianParams {
            ni: 8,
            nj: 4,
            lat_first,
            lon_first: 0.0,
            lat_last,
            lon_last: 315.0,
            n_parallels: 2,
        })
    }

    /// Only the `ni × nj` of a lat/lon or Gaussian grid of square cells is its
    /// shape in degrees, so only those take a Bounds window's shape on Equirectangular (#2664).
    #[test]
    fn only_a_lat_lon_or_gaussian_grid_is_its_degree_shape() {
        let is = |g: &GridGeometry| array_is_its_degree_shape(g, geometry_render_window(g));
        assert!(is(&gaussian(60.0, -60.0)));
        assert!(!is(&lambert(6_371_229.0, 3000.0)));
    }

    /// A regular lat/lon grid over `lats` by `lons`, first to last point.
    fn latlon(ni: u32, nj: u32, lats: (f64, f64), lons: (f64, f64)) -> GridGeometry {
        GridGeometry::LatLon(LatLonParams {
            ni,
            nj,
            lat_first: lats.0,
            lon_first: lons.0,
            lat_last: lats.1,
            lon_last: lons.1,
        })
    }

    /// A global Gaussian grid of `ni` columns on its `2N` rows.
    fn global_gaussian(ni: u32, n: u32) -> GridGeometry {
        let lats = fieldglass_core::projection::gaussian_latitudes(n);
        GridGeometry::Gaussian(GaussianParams {
            ni,
            nj: 2 * n,
            lat_first: lats[0],
            lon_first: 0.0,
            lat_last: lats[lats.len() - 1],
            lon_last: 360.0 - 360.0 / f64::from(ni),
            n_parallels: n,
        })
    }

    fn cell(g: &GridGeometry) -> Option<f64> {
        cell_width_over_height(g, geometry_render_window(g))
    }

    /// A lat/lon grid's cell is its column step over its row step: `ni`
    /// steps round the circle when it closes on itself, `ni - 1` between its
    /// edge columns otherwise. A Gaussian grid's rows are read at `90 / N`,
    /// so a regular one is square at every `N` and an octahedral one's
    /// regular sibling is `N / (N + 4)` (#2706).
    #[test]
    fn a_grids_cell_is_read_step_for_step() {
        let close = |got: Option<f64>, want: f64| {
            let got = got.expect("a cell shape");
            assert!((got - want).abs() < 1e-9, "{got} against {want}");
        };
        // MERRA-2: 0.625° by 0.5°, periodic.
        close(
            cell(&latlon(576, 361, (90.0, -90.0), (-180.0, 179.375))),
            1.25,
        );
        // A 16 × 31 grid of 2° cells, not periodic: `ni - 1` steps.
        close(cell(&latlon(16, 31, (60.0, 0.0), (0.0, 30.0))), 1.0);
        // The 2N rows of N32 span 175.7°, 2.789° a step; read at 90 / N
        // they are square.
        close(cell(&global_gaussian(128, 32)), 1.0);
        close(cell(&global_gaussian(144, 32)), 32.0 / 36.0);
        close(cell(&global_gaussian(5136, 1280)), 1280.0 / 1284.0);
        // A single row or column has no cell shape to read.
        assert_eq!(cell(&latlon(16, 1, (10.0, 10.0), (0.0, 30.0))), None);
        assert_eq!(cell(&latlon(1, 16, (0.0, 30.0), (10.0, 10.0))), None);
        let mut single_row = global_gaussian(16, 8);
        if let GridGeometry::Gaussian(p) = &mut single_row {
            p.nj = 1;
            p.lat_last = p.lat_first;
        }
        assert_eq!(cell(&single_row), None);
        assert_eq!(cell(&lambert(6_371_229.0, 3000.0)), None);
    }

    /// Cells within one part in a thousand of square count as square, so a
    /// corner a GRIB1 file rounds to the millidegree does not move a grid;
    /// O1280's 0.3% does (#2706). A window of no extent reads no shape and
    /// keeps the copy.
    #[test]
    fn cells_within_a_part_in_a_thousand_are_square() {
        // 11 × 11 points over 10° × 10°, then the last column moved east.
        let shifted = |east: f64| latlon(11, 11, (10.0, 0.0), (0.0, 10.0 + east));
        let square = |g: &GridGeometry| cells_are_square(g, geometry_render_window(g));
        assert!(square(&shifted(0.0)));
        assert!(square(&shifted(0.0099)));
        assert!(!square(&shifted(0.0101)));
        assert!(!square(&global_gaussian(5136, 1280)));
        assert!(square(&global_gaussian(5120, 1280)));
        let sliver = LonLatBox::new(5.0, 5.0, 0.0, 10.0);
        assert!(cells_are_square(&shifted(0.5), sliver));
    }

    /// A strip's rows are kept only where they are rows of the map: a lat/lon,
    /// Gaussian or Mercator grid, under a box that meets it in longitude
    /// (#2706, #2778). A
    /// projected grid's `nj` read against latitude counts nothing the map
    /// draws, and a box beside the grid holds none of its rows.
    #[test]
    fn only_a_grid_of_latitude_rows_under_a_box_it_meets_keeps_its_rows() {
        let flat = |a: f64, b: f64| b - a;
        let strip = latlon(720, 2, (0.25, 0.0), (0.25, 359.75));
        let own = geometry_render_window(&strip);
        let over = LonLatBox::new(-0.25, 0.5, 0.0, 360.0);
        assert_eq!(
            strip_rows(&strip, 2, own, over, &flat, None).map(|w| w.lines),
            Some(7.0)
        );
        let gaussian = global_gaussian(128, 32);
        let own_g = geometry_render_window(&gaussian);
        assert!(strip_rows(&gaussian, 64, own_g, own_g, &flat, None).is_some());
        let projected = lambert(6_371_229.0, 3000.0);
        let own_p = geometry_render_window(&projected);
        let world = LonLatBox::new(-90.0, 90.0, -180.0, 180.0);
        assert!(strip_rows(&projected, 20, own_p, world, &flat, None).is_none());
        // A Mercator grid's rows are circles of latitude, even in `y`, and are
        // read at their own latitudes (#2778).
        let mercator = GridGeometry::Mercator(fieldglass_core::MercatorParams {
            ni: 100,
            nj: 100,
            lat_first: 0.0,
            lon_first: -100.0,
            lat_last: 30.0,
            lon_last: -60.0,
        });
        let own_m = geometry_render_window(&mercator);
        assert!(strip_rows(&mercator, 100, own_m, world, &flat, None).is_some());
        let regional = latlon(20, 20, (50.0, 40.0), (0.0, 10.0));
        let own_r = geometry_render_window(&regional);
        let beside = LonLatBox::new(40.0, 50.0, 20.0, 30.0);
        assert!(strip_rows(&regional, 20, own_r, beside, &flat, None).is_none());
        let across = LonLatBox::new(40.0, 50.0, 355.0, 365.0);
        assert!(strip_rows(&regional, 20, own_r, across, &flat, None).is_some());
    }

    /// Longitudes meet a turn apart, and across the antimeridian as #2695
    /// carries a box past ±180°.
    #[test]
    fn longitudes_meet_a_turn_apart() {
        let lon = |min: f64, max: f64| LonLatBox::new(0.0, 1.0, min, max);
        assert!(lon_ranges_meet(lon(170.0, 190.0), lon(-180.0, -170.0)));
        assert!(lon_ranges_meet(lon(-180.0, -170.0), lon(170.0, 190.0)));
        assert!(lon_ranges_meet(lon(0.0, 10.0), lon(355.0, 365.0)));
        assert!(lon_ranges_meet(lon(0.0, 10.0), lon(-5.0, 5.0)));
        assert!(lon_ranges_meet(lon(0.0, 360.0), lon(100.0, 101.0)));
        assert!(lon_ranges_meet(lon(5.0, 5.0), lon(0.0, 10.0)));
        assert!(!lon_ranges_meet(lon(0.0, 10.0), lon(20.0, 30.0)));
        assert!(!lon_ranges_meet(lon(0.0, 10.0), lon(-40.0, -30.0)));
        assert!(!lon_ranges_meet(lon(170.0, 175.0), lon(-180.0, -170.0)));
    }

    /// `+y` is read from the geometry wherever it states one, whatever the
    /// scan says, and from the scan only where it does not (#2197).
    #[test]
    fn the_plus_y_row_is_the_geometrys_where_it_states_one() {
        let up = Scan::new(false, true, false);
        let down = Scan::north_down();
        for scan in [up, down] {
            // A planar grid: the sign of `dy`, which a CF projected or WRF
            // placement states with a north-down scan beside it.
            let radius = fieldglass_core::DEFAULT_EARTH_RADIUS_M;
            assert!(
                y_ascends_with_row(&lambert(radius, 3000.0), scan),
                "{scan:?}"
            );
            assert!(
                !y_ascends_with_row(&lambert(radius, -3000.0), scan),
                "{scan:?}"
            );
            // Lat/lon: the corners, through the same `dy`.
            let latlon = GridGeometry::LatLon(LatLonParams {
                ni: 8,
                nj: 4,
                lat_first: 40.0,
                lon_first: 0.0,
                lat_last: -40.0,
                lon_last: 315.0,
            });
            assert!(!y_ascends_with_row(&latlon, scan), "{scan:?}");
            // Gaussian: no `dy`, so the first and last latitudes.
            assert!(y_ascends_with_row(&gaussian(-80.0, 80.0), scan), "{scan:?}");
            assert!(
                !y_ascends_with_row(&gaussian(80.0, -80.0), scan),
                "{scan:?}"
            );
            // No plane and no corners: the scan.
            let unplaced = GridGeometry::Unsupported {
                label: "source".to_string(),
                declared: None,
            };
            assert_eq!(y_ascends_with_row(&unplaced, scan), scan.j_positive);
            // Nor does a plane that places nothing (a zero radius) state one.
            assert_eq!(
                y_ascends_with_row(&lambert(0.0, 3000.0), scan),
                scan.j_positive
            );
            // A single-row Gaussian grid has no order to state either, nor
            // does one whose corner is not a number.
            assert_eq!(
                y_ascends_with_row(&gaussian(10.0, 10.0), scan),
                scan.j_positive
            );
            assert_eq!(
                y_ascends_with_row(&gaussian(f64::NAN, 10.0), scan),
                scan.j_positive
            );
        }
    }
}

#[cfg(all(test, feature = "render"))]
mod count_message_tests {
    use super::*;
    use fieldglass_core::FieldglassError;

    /// Each count-built message gives the noun the count's number (#2366).
    #[test]
    fn messages_agree_in_number() {
        let error = colormap_from_table(&[0], None).expect_err("too short");
        assert_eq!(
            error.message(),
            "a colormap table holds 1 byte; it must hold 768, three for each of 256 entries"
        );
        let short = Error::from(FieldglassError::ShortRead {
            at: 0,
            got: 0,
            wanted: 1,
        });
        assert_eq!(
            short.message(),
            "the source served 0 of 1 byte at 0; the transfer was short"
        );
    }
}

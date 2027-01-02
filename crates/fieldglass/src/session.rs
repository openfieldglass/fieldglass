//! [`Session`] — open bytes, list messages, decode a field, and operate on it.
//!
//! Everything here takes `&[u8]` in and returns owned plain data. No host type
//! appears, and no operation touches the filesystem or the network: ADR-0005
//! puts fetching in the host, so a session is handed the bytes it works on.
//!
//! **The session holds no decode cache.** The napi handles do, because Node's
//! heap is reclaimed; wasm linear memory never shrinks, and an animation holds
//! many fields at once, so a field is handed to the caller and passed back by
//! reference to every operation that consumes one.

// Split by feature: a braced `use` list takes no `#[cfg]` on its members, so
// the items behind `core`'s optional surfaces need their own statement (#552).
use fieldglass_core::bytes::ByteSource;
#[cfg(feature = "zarr")]
use fieldglass_core::bytes::ObjectSource;
#[cfg(any(feature = "grib1", feature = "grib2"))]
use fieldglass_core::bytes::read_head;
#[cfg(any(
    feature = "netcdf",
    feature = "zarr",
    feature = "geotiff",
    feature = "render",
    feature = "grib1",
    feature = "grib2"
))]
use fieldglass_core::error::counted;
#[cfg(any(feature = "grib1", feature = "grib2"))]
use fieldglass_core::units::normalize_table_units;
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fieldglass_core::cf::SlicePlacement;
use fieldglass_core::{Format as CoreFormat, GridGeometry, GridIndex};
#[cfg(feature = "render")]
use fieldglass_core::{LonLatBox, Resampling, SourceGrid, TargetRaster, colormap::Palette, warp};
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
use fieldglass_core::{
    array::{ArraySource, AttributeValue, ElementType, attribute},
    cf::{
        AxisKind, CurvilinearPair, RenderableArray, axis_by_name_alone, curvilinear_pair,
        curvilinear_pairs, renderable_arrays, slice_placement_with_absent, values_out_of_range,
    },
};
#[cfg(feature = "analysis")]
use fieldglass_core::{contour_segments, contour_segments_global, nice_levels};

#[cfg(feature = "render")]
use crate::api::{ColorRange, Warped};
#[cfg(feature = "analysis")]
use crate::api::{Isoline, LonLatIsoline};
// Only the message streams name a placement themselves; a slice's comes from
// `Georef::from_slice`.
use crate::api::{
    Addressing, DimensionInfo, DisplayField, Dtype, Field, FullDetail, Georef, LeftOutArray, Line,
    MessageInfo, MessageListing, MessageProbe, Probe, ProbeMethod, ProbeProvenance, ProbeSource,
    Scan, SourceFormat, Stats, ValueOrigin, Values, VariableInfo, VectorMismatch, VectorPairing,
};
#[cfg(any(feature = "grib1", feature = "grib2"))]
use crate::api::{GridSupport, Placement};
// The band-limit label only a spectral message carries (#637).
#[cfg(any(feature = "grib1", feature = "grib2"))]
use crate::api::SpectralTruncation;
// The edition-tagged identification only a GRIB message carries (#773).
#[cfg(any(feature = "grib1", feature = "grib2"))]
use crate::api::Identification;
// What makes a GRIB message the same message in another copy of its file (#959).
#[cfg(any(feature = "grib1", feature = "grib2"))]
use crate::api::MessageFingerprint;
// The axis a cross-section labels itself from: only an array container has one
// (#171), so the import is gated the way its readers are.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
use crate::api::Unreadable;
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
use crate::api::{AxisValues, CoordinatesWithGaps};
#[cfg(feature = "analysis")]
use crate::combine::CombineOp;
use crate::error::{Error, ErrorLocation};
#[cfg(any(feature = "render", feature = "analysis"))]
use fieldglass_core::ScaleMode;

/// How a decode should be shaped.
///
/// A key this does not take is refused, not ignored (#1075): a misspelt
/// `dType` read as nothing would decode at the source's own width and say
/// nothing.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct DecodeOptions {
    /// Element type to decode into. [`Dtype::Auto`] keeps the source's own
    /// width and is the only setting that never loses precision. Left out or
    /// `null`, `auto`.
    #[serde(default)]
    #[cfg_attr(
        any(feature = "render", feature = "analysis"),
        serde(deserialize_with = "crate::vocabulary::named_or_default")
    )]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Dtype>"))]
    pub dtype: Dtype,
}

crate::vocabulary::option_vocabulary!(Dtype, "dtype", [
    Auto => "auto",
    F32 => "f32",
    F64 => "f64",
]);

impl DecodeOptions {
    /// The one field this type has.
    ///
    /// A constructor rather than a struct literal because the type is
    /// `#[non_exhaustive]`: a caller outside this crate cannot write one, and
    /// `Default::default()` followed by a field assignment is the pattern
    /// `clippy::field_reassign_with_default` exists to discourage. Every option
    /// type on this surface has one for that reason (#573).
    #[must_use]
    pub fn new(dtype: Dtype) -> Self {
        Self { dtype }
    }
}

crate::vocabulary::with_setters!(DecodeOptions {
    Set dtype: Dtype => with_dtype,
});

/// How a decode to **draw** should be shaped: [`Session::decode_display`]'s
/// options (#1082).
///
/// A type of its own rather than a field on [`DecodeOptions`], because the two
/// decodes return different types: `decode` a [`Field`], whose values are the
/// file's, and `decode_display` a [`DisplayField`], whose values may not be.
///
/// A key this does not take is refused, not ignored, as on
/// [`DecodeOptions`].
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct DisplayDecodeOptions {
    /// How many of the finest JPEG 2000 wavelet levels to discard: `0` (the
    /// default) is the message's own field, `1` half the size on each axis, `2`
    /// a quarter. Only a GRIB2 message packed as JPEG 2000 (§5.40) honors a
    /// non-zero value, and only on a regular grid with no bitmap; every other
    /// message refuses one as [`Error::Unsupported`] rather than decoding in
    /// full and pretending.
    #[serde(default)]
    pub reduction: u8,
    /// Element type to decode into, as [`DecodeOptions::dtype`]. Left out or
    /// `null`, `auto`.
    #[serde(default)]
    #[cfg_attr(
        any(feature = "render", feature = "analysis"),
        serde(deserialize_with = "crate::vocabulary::named_or_default")
    )]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Dtype>"))]
    pub dtype: Dtype,
}

impl DisplayDecodeOptions {
    /// The reduction, with the source's own element width. A constructor for
    /// the reason [`DecodeOptions::new`] gives.
    #[must_use]
    pub fn new(reduction: u8) -> Self {
        Self {
            reduction,
            dtype: Dtype::Auto,
        }
    }
}

crate::vocabulary::with_setters!(DisplayDecodeOptions {
    Set reduction: u8 => with_reduction,
    Set dtype: Dtype => with_dtype,
});

/// Which slice of a variable a host asks for: the variable, its two image axes,
/// and the step on every other axis (#1073, #1075).
///
/// What a JavaScript host's `decodeSlice` takes as one object, where
/// [`Session::decode_slice`] takes the same four as arguments. The object is
/// the JS shape because four positional numbers are four chances to pass them
/// in the wrong order, and the hosts take it identically so that code written
/// against one reads against the other.
///
/// `variable` is a position in `variables()` on every host: the list
/// [`Session::variables`] returns. `y_dim` and `x_dim` are
/// positions in that variable's axes, and `selection` holds every other axis
/// at a step, by its name, as [`Selection`] says.
///
/// **On the wire** it is a camelCase object. Every key is required and an
/// unknown one is refused: a misspelt `selecton` dropped silently would
/// decode the first time step and label it the one asked for. The
/// `sliceIndices` list of 0.6 is refused naming `selection`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct SliceRequest {
    /// Which variable, as the host's `variables()` numbers it.
    pub variable: u32,
    /// Which of its axes runs down the rows.
    pub y_dim: u32,
    /// Which of its axes runs across the columns.
    pub x_dim: u32,
    /// The step on every other axis, by the axis's name (#1075).
    pub selection: Selection,
}

impl SliceRequest {
    /// A request, from its parts. A constructor for the reason
    /// [`DecodeOptions::new`] gives.
    #[must_use]
    pub fn new(variable: u32, y_dim: u32, x_dim: u32, selection: Selection) -> Self {
        Self {
            variable,
            y_dim,
            x_dim,
            selection,
        }
    }
}

/// Which line through a variable a host asks for: the variable, the axis to
/// read along, and the step on every other axis (#1073, #1075).
///
/// What a JavaScript host's `decodeLine` takes as one object, where
/// [`Session::decode_line`] takes the same three as arguments, for the reason
/// [`SliceRequest`] gives. `selection` holds every axis but the one read
/// along, as [`Selection`] says. Every key is required and an unknown one is
/// refused.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct LineRequest {
    /// Which variable, as the host's `variables()` numbers it.
    pub variable: u32,
    /// The axis to read along, as a position in the variable's axes.
    pub along_dim: u32,
    /// The step on every other axis, by the axis's name (#1075).
    pub selection: Selection,
}

impl LineRequest {
    /// A request, from its parts. A constructor for the reason
    /// [`DecodeOptions::new`] gives.
    #[must_use]
    pub fn new(variable: u32, along_dim: u32, selection: Selection) -> Self {
        Self {
            variable,
            along_dim,
            selection,
        }
    }
}

/// How line `b` of a combined line is read (#1075): along the axis the line
/// runs on, or held at its one cell.
///
/// What [`Session::decode_line_combined`] and `line_through_combined` take in
/// place of the `hold_b: bool` they took before. A JavaScript host sends it
/// by name, as `"along"` or `"held"`, and refuses any other with the nearest
/// suggested.
#[cfg(feature = "analysis")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadB {
    /// The line runs along an axis of the map itself: `b` is read along it
    /// too, point for point, and the line is a row or column of the combined
    /// map. A host writes the clicked cell into both positions.
    Along,
    /// The line runs along a held axis (a time or a level): `b` is the one
    /// value at its own position, its entry for the axis included, combined
    /// with every step of `a`.
    Held,
}

#[cfg(feature = "analysis")]
crate::vocabulary::option_vocabulary!(ReadB, "B-operand read", [
    Along => "along",
    Held => "held",
]);

/// How a field should be resampled onto a geographic box.
#[cfg(feature = "render")]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct WarpOptions {
    /// Nearest or bilinear, bilinear when left out or `null`. A grid that is
    /// a list of cell centers downgrades to nearest whatever this says.
    ///
    /// It replaced the `bilinear` boolean (#1075), and an unknown key is
    /// refused, so a caller still sending `bilinear: false` hears about it
    /// rather than getting a bilinear warp.
    #[serde(
        default = "bilinear",
        deserialize_with = "crate::vocabulary::named_or_bilinear"
    )]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::vocabulary::resampling_or_null")
    )]
    pub resampling: Resampling,
    /// Output window `[lat_min, lat_max, lon_min, lon_max]`. `None` uses the
    /// source grid's own extent, widened to enclose an area for a lookup grid
    /// with a single row or column whose cells do not (#2083). A `lon_max`
    /// below `lon_min` names a box across the antimeridian and is read as
    /// `lon_max + 360`: `179` to `-179.5` is `179` to `180.5`, which
    /// [`Warped::bounds`] echoes (#2695). A box that encloses no area is
    /// refused as [`Error::InvalidOption`], and so is one with a latitude
    /// below -90 or above 90, naming the edge (#2810). On a lat/lon,
    /// Gaussian or Mercator grid, an edge within 0.0005° of the grid's outer
    /// row or column, and no more than half a grid step from it, is read as
    /// on that line, and [`Warped::bounds`] gives the line (#2805).
    #[serde(default)]
    pub bounds: Option<[f64; 4]>,
    /// Output raster columns. `None` takes the width of the raster
    /// [`Session::warp`] derives: the source grid's `ni` with no
    /// [`bounds`](Self::bounds), and otherwise the columns the window covers,
    /// in its shape (#2688). A lookup grid keeps
    /// its `ni`, except one with a single row or column, such as an ICON
    /// field placed by its CLAT and CLON: there `None` takes the width of a
    /// raster of about one pixel a cell, in the window's proportions (#2083).
    /// Name `ni` and `nj` to keep the source grid's shape over any window.
    #[serde(default)]
    pub width: Option<u32>,
    /// Output raster rows — the other half of [`width`](Self::width). `None`
    /// takes the height of the raster `width` describes.
    ///
    /// Together with [`bounds`](Self::bounds) this is the whole of what a map
    /// view asks for: *this window at W × H pixels*. Send both or neither; one
    /// alone is an [`Error::InvalidOption`], for the reason
    /// [`crate::RenderOptions::height`] gives. Zero on either axis, and a raster
    /// past this target's allocation ceiling, are refused rather than
    /// allocated.
    #[serde(default)]
    pub height: Option<u32>,
}

#[cfg(feature = "render")]
fn bilinear() -> Resampling {
    Resampling::Bilinear
}

#[cfg(feature = "render")]
impl Default for WarpOptions {
    fn default() -> Self {
        Self {
            resampling: Resampling::Bilinear,
            bounds: None,
            width: None,
            height: None,
        }
    }
}

#[cfg(feature = "render")]
impl WarpOptions {
    /// The resampling this warp wants, with the source grid's own extent as the
    /// window. Set [`bounds`](Self::bounds) with
    /// [`with_bounds`](Self::with_bounds) for a manual one.
    ///
    /// A constructor for the reason [`DecodeOptions::new`] gives.
    #[must_use]
    pub fn new(resampling: Resampling) -> Self {
        Self {
            resampling,
            ..Self::default()
        }
    }
}

#[cfg(feature = "render")]
crate::vocabulary::with_setters!(WarpOptions {
    Set resampling: Resampling => with_resampling,
    Some bounds: [f64; 4] => with_bounds,
    Some width: u32 => with_width,
    Some height: u32 => with_height,
});

/// Color, decided once in Rust and exported as data.
#[cfg(feature = "render")]
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct PaletteOptions {
    /// A colormap name `core` knows. Unknown names are an error rather than a
    /// silent fallback: a host that misspells one should hear about it.
    #[serde(default)]
    pub colormap: Option<String>,
    /// A colormap given as its 768-byte lookup table instead of by name, as
    /// [`ColormapChoice::Table`](crate::ColormapChoice::Table) describes, and
    /// refused on the same terms. Naming a `colormap` as well is refused.
    #[serde(default)]
    pub colormap_table: Option<Vec<u8>>,
    /// Walk the colormap high-to-low. Applied after `colormap` is resolved,
    /// so a reversed unknown name is still an error.
    #[serde(default)]
    pub reversed: bool,
    /// Low end of the display range. `None` takes the field's own minimum, by
    /// the rule [`crate::color_range()`] states.
    #[serde(default)]
    pub min: Option<f64>,
    /// High end of the display range. `None` takes the field's own maximum.
    #[serde(default)]
    pub max: Option<f64>,
    /// A value to center the ramp on, for a diverging map: the range is made
    /// symmetric about it. Validated like the two ends.
    #[serde(default)]
    pub center: Option<f64>,
    /// Linear or log10. Left out or `null`, linear.
    #[serde(default, deserialize_with = "crate::vocabulary::named_or_default")]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::vocabulary::scale_mode_or_null")
    )]
    pub scale: ScaleMode,
}

#[cfg(feature = "render")]
impl PaletteOptions {
    /// Paint with `colormap`, by name or as a table. Every other field is set
    /// with its own `with_*` setter, starting from [`Default`]: the default
    /// colormap, linear, over the field's own range (#1075).
    #[must_use]
    pub fn with_colormap(mut self, colormap: crate::ColormapChoice) -> Self {
        (self.colormap, self.colormap_table) = crate::ColormapChoice::into_parts(Some(colormap));
        self
    }

    /// The colormap these options name, by name or table, or the default.
    pub(crate) fn resolved_colormap(
        &self,
    ) -> Result<std::borrow::Cow<'static, fieldglass_core::colormap::Colormap>, Error> {
        crate::render::resolve_colormap(self.colormap_table.as_deref(), self.colormap.as_deref())
    }
}

#[cfg(feature = "render")]
crate::vocabulary::with_setters!(PaletteOptions {
    Set reversed: bool => with_reversed,
    Some min: f64 => with_min,
    Some max: f64 => with_max,
    Some center: f64 => with_center,
    Set scale: ScaleMode => with_scale,
});

/// The color range contours are spaced over when no levels are named: the
/// range fields of `PaletteOptions`, so a host sends contours the range it
/// renders with and the two agree (#1155). Every field `None` is the field's
/// own range on a linear scale.
#[cfg(feature = "analysis")]
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct ContourOptions {
    /// Low end of the range. `None` takes the field's own minimum.
    #[serde(default)]
    pub min: Option<f64>,
    /// High end of the range. `None` takes the field's own maximum.
    #[serde(default)]
    pub max: Option<f64>,
    /// A value to center the range on, as `PaletteOptions::center`.
    #[serde(default)]
    pub center: Option<f64>,
    /// Linear or log10, linear when left out or `null`. The levels stay evenly
    /// spaced; the scale decides which ranges are refused, as it does for a
    /// render.
    #[serde(default, deserialize_with = "crate::vocabulary::named_or_default")]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::vocabulary::scale_mode_or_null")
    )]
    pub scale: ScaleMode,
}

#[cfg(feature = "analysis")]
crate::vocabulary::with_setters!(ContourOptions {
    Some min: f64 => with_min,
    Some max: f64 => with_max,
    Some center: f64 => with_center,
    Set scale: ScaleMode => with_scale,
});

/// A painted raster: RGBA bytes plus the dimensions they cover.
#[cfg(feature = "render")]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Raster {
    /// Non-premultiplied RGBA, `width * height * 4` bytes, row-major from the
    /// top-left. Ready for `putImageData` or an `RGBA8` texture upload.
    pub rgba: Vec<u8>,
    /// Raster columns.
    pub width: u32,
    /// Raster rows.
    pub height: u32,
    /// The range the cells were colored over, and how many fell outside it,
    /// counted as they were painted (#1155).
    pub range: crate::api::ColorRange,
}

/// An open file.
///
/// `Session` is `Send` and `Sync` (#1527): a host may open a file on one
/// thread and read it on another, and may read one session from several
/// threads at once through `&self`. That is why every constructor that takes
/// a host's source asks for a `Send + Sync` one.
#[derive(Debug)]
pub struct Session {
    reader: Reader,
    /// The nearest-point index of the reduced grid [`Session::probe`] last
    /// read, kept for the next probe of the same grid (#1796).
    reduced_hover: ReducedHover,
    /// Coordinates for the §3.101 grids of this session's messages, and the
    /// placement built over each (ADR-0019, #420).
    #[cfg(feature = "grib2")]
    grids: unstructured::UnstructuredGrids,
    /// What detection read past to find the container (#2245): a GRIB or
    /// BUFR message after bytes that are not bulletin framing. Listed first
    /// in [`Session::findings`].
    detected: Vec<fieldglass_core::Finding>,
}

/// The nearest-point index of one reduced grid, kept between probes (#1796).
///
/// A probe on a reduced grid reads the cell showing the grid point nearest
/// the point asked about, through
/// [`GridGeometry::reduced_nearest`]. Building that index is a pass over the
/// rows, and a hover asks one point at a time, so building it on every probe
/// cost most of the probe: about 57 µs on O1280 and 1.8 ms on a crafted
/// 65,535-row grid. This keeps the last one built.
///
/// It is kept under what it is built from, the grid's geometry and its row
/// lengths, and used only when both equal the probed field's. The index is a
/// function of those two alone, so it is never stale: a probe of another
/// message, another slice or another session's field that has the same grid
/// gets the same index it would build, and any other grid builds its own and
/// replaces this one. Comparing the rows is a pass over them too, but only a
/// comparison of four bytes a row: about 11 µs a probe on the crafted grid
/// and under 1 µs on O1280.
///
/// In a [`Mutex`] because a probe takes `&self` and `Session` is `Sync`
/// (#1527). A probe that finds its grid's index refines under the lock, which
/// is one lock a probe and a wait of a comparison and a refine for another
/// thread probing the same session. The build is not under it: a probe that
/// misses drops the kept index, builds its own with the lock released and
/// leaves it, so threads probing different grids replace each other's index
/// and never wait on a build. A probe that panics under the lock leaves the
/// index as it was, since a refine only reads it, so a poisoned lock is read
/// through.
#[derive(Default)]
struct ReducedHover(Mutex<Option<Box<ReducedHoverEntry>>>);

/// What [`ReducedHover`] keeps: the index and the key it was built under.
struct ReducedHoverEntry {
    geometry: GridGeometry,
    points_per_row: Vec<u32>,
    /// `None` where the rows do not describe the raster, and the probe reads
    /// the regular inverse's cell, as `reduced_inverse_at` does.
    nearest: Option<fieldglass_core::projection::gaussian::ReducedNearest>,
}

// A probe is counted where it builds the index, so a test can see it was not
// rebuilt (#1796). Gated as the one test that reads it is: a bare
// `#[cfg(test)]` at the top level is where `tests/api_rules.rs` stops scanning.
#[cfg(all(test, feature = "grib1"))]
thread_local! {
    static REDUCED_INDEX_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

impl std::fmt::Debug for ReducedHover {
    // Not the rows: they are 32 bytes each, and a session's `Debug` would
    // print tens of thousands of them.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let rows = self.lock().as_ref().map(|e| e.points_per_row.len());
        f.debug_struct("ReducedHover")
            .field("rows", &rows)
            .finish_non_exhaustive()
    }
}

impl ReducedHover {
    /// `index`, the regular inverse's answer at `(lat, lon)` on `geometry`,
    /// moved to the cell showing the grid point nearest `(lat, lon)` on a
    /// reduced grid of `points_per_row`: what
    /// `geometry.reduced_inverse_at(points_per_row)` answers there, through
    /// the kept index when it was built for this grid.
    fn refine(
        &self,
        geometry: &GridGeometry,
        points_per_row: Option<&[u32]>,
        (lat, lon): (f64, f64),
        index: GridIndex,
    ) -> GridIndex {
        let Some(pl) = points_per_row else {
            return index;
        };
        // No other family refines (`reduced_nearest` answers `None`), and
        // keeping a lookup grid as the key would copy its spatial index.
        if !matches!(
            geometry,
            GridGeometry::LatLon(_) | GridGeometry::Gaussian(_)
        ) {
            return index;
        }
        {
            let mut slot = self.lock();
            if let Some(kept) = slot
                .as_ref()
                .filter(|e| e.geometry == *geometry && e.points_per_row == pl)
            {
                return kept
                    .nearest
                    .as_ref()
                    .map_or(index, |nearest| nearest.refine(lat, lon, index));
            }
            // Dropped before the new one is built, so at most one index is
            // held at a time.
            *slot = None;
        }
        #[cfg(all(test, feature = "grib1"))]
        REDUCED_INDEX_BUILDS.with(|n| n.set(n.get() + 1));
        let entry = Box::new(ReducedHoverEntry {
            geometry: geometry.clone(),
            points_per_row: pl.to_vec(),
            nearest: geometry.reduced_nearest(pl),
        });
        let cell = entry
            .nearest
            .as_ref()
            .map_or(index, |nearest| nearest.refine(lat, lon, index));
        *self.lock() = Some(entry);
        cell
    }

    /// The kept index, locked, read through a poisoned lock (see the type).
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Box<ReducedHoverEntry>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// One variant per format feature (#552). `lib.rs` refuses a build with none of
/// them, so this enum always has at least one variant and every `match` on it
/// below stays exhaustive with its arms gated the same way.
/// The bytes a ranged reader reads, type-erased.
///
/// One instantiation of each GRIB reader and of the NetCDF reader in this crate
/// rather than one per source type (#709, #950). `Session::open` boxes the
/// buffer it was handed and `Session::open_source` boxes whatever the host
/// brought, so both arrive here as the same type and the readers are
/// monomorphized once — which is what keeps a source-taking constructor from
/// costing the browser bundle a second copy of every decode path. The cost is a
/// virtual call per `read`, against a decode that does far more work per slab
/// than that. `Send + Sync` because the session is (#1527).
type Bytes = Box<dyn ByteSource + Send + Sync>;

enum Reader {
    #[cfg(feature = "grib1")]
    Grib1(Box<fieldglass_grib1::Grib1Reader<Bytes>>),
    #[cfg(feature = "grib2")]
    Grib2(Box<fieldglass_grib2::Grib2Reader<Bytes>>),
    /// A container of named arrays — a NetCDF file or a Zarr store — held as
    /// the [`ArraySource`] its reader presents (#704). One arm for every such
    /// container: the variable list, the slice and its placement are core's CF
    /// rules over that seam, so a second container needs no second copy of them.
    #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
    Arrays(Box<Arrays>),
    /// A BUFR file's messages, read as reports and the features they
    /// describe rather than as fields (#1997, ADR-0020).
    #[cfg(feature = "bufr")]
    Bufr(Box<fieldglass_bufr::BufrReader<Bytes>>),
}

/// Written rather than derived: the bytes behind a message reader are a
/// `dyn ByteSource` the host brought, and a trait object cannot describe itself.
/// Requiring `Debug` of every host source to satisfy a derive would be the tail
/// wagging the dog, and the variant plus the message count is what a reader of
/// this actually wants.
impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(feature = "grib1")]
            Self::Grib1(r) => f
                .debug_struct("Grib1")
                .field("messages", &r.messages().len())
                .finish(),
            #[cfg(feature = "grib2")]
            Self::Grib2(r) => f
                .debug_struct("Grib2")
                .field("messages", &r.messages().len())
                .finish(),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Self::Arrays(a) => f.debug_struct("Arrays").field("format", &a.format).finish(),
            #[cfg(feature = "bufr")]
            Self::Bufr(r) => f
                .debug_struct("Bufr")
                .field("messages", &r.message_count())
                .finish(),
        }
    }
}

/// A container of named arrays, and which one it is.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
struct Arrays {
    /// The container's structure and values. For NetCDF the dataset view is
    /// resolved once, on open: for a NetCDF-4 backing it walks the whole object
    /// model, and every variable and slice question is asked of it afterwards.
    source: Box<Source>,
    /// What [`Session::format`] reports.
    format: SourceFormat,
    /// Slice placements already derived, keyed by what determines them
    /// (ADR-0011).
    ///
    /// A placement is a pure function of the container's metadata and its
    /// coordinate arrays, both fixed for the session's lifetime, so serving a
    /// second identical question from here is unobservable except in time. It
    /// is memoized rather than left to each host because *every* host needs
    /// it and only one had it: `fieldglass-napi` cached the curvilinear index
    /// for NetCDF, did not for Zarr — its Zarr handle re-derived it on every
    /// repaint — and the browser host cached neither.
    placements: Mutex<HashMap<PlacementKey, Arc<SlicePlacement>>>,
}

/// What a slice placement is determined by, and so what the memo is keyed on.
///
/// Two shapes because the expensive placement is not per-slice. Keeping one
/// key per *slice* would rebuild a whole-mesh index once per field, which is
/// the cost this memo exists to remove.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum PlacementKey {
    /// A slice placed by a 2-D coordinate pair, keyed on that pair.
    ///
    /// One file's fields share one mesh: every RTOFS ice field sits on the
    /// same tripolar grid, so keying on the field would pay an `O(n log n)`
    /// build and the tree's whole footprint again for an identical answer.
    /// The names are group-qualified, so two groups each holding a `lat` and
    /// a `lon` stay distinct.
    ///
    /// Used **only** when the pair spans exactly the axes asked for. A
    /// cross-section through a curvilinear array — time against X, say — is
    /// not placed by the pair at all, and must not be handed the pair's
    /// answer.
    Coordinates { lat: String, lon: String },
    /// Every other placement, keyed on the array and the two axes.
    ///
    /// These are the cheap families — 1-D lat/lon, a WRF or CF projected
    /// domain, or nothing placed it — whose values are a handful of
    /// parameters. Memoized all the same, because deriving them re-reads the
    /// coordinate arrays, which on a chunked backing is a chunk read and a
    /// decompress per repaint.
    Axes { array: String, y: usize, x: usize },
}

#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
impl std::fmt::Debug for Arrays {
    // The source is a trait object with no `Debug` of its own to lean on, and
    // printing a whole dataset would not help anyone reading a session.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Arrays")
            .field("format", &self.format)
            .field("arrays", &self.source.group().arrays_qualified().len())
            // How much the memo is holding, which is the one part of a session
            // that grows with use. A poisoned lock prints nothing rather than
            // panicking inside a formatter.
            .field("placements", &self.placements().len())
            .finish()
    }
}

/// One slice's physical cells, read but not yet packed, and what a field
/// built from them states beside them.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
struct SliceCells {
    cells: Vec<Option<f64>>,
    placement: Arc<SlicePlacement>,
    ni: u32,
    nj: u32,
    name: String,
    units: Option<String>,
}

#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
impl Arrays {
    /// One slice of the variable at `variable`, read and placed: what
    /// [`Session::decode_slice`] packs and [`Session::decode_slice_cells`]
    /// returns, read once for both.
    fn slice_cells(
        &self,
        variable: u32,
        y_dim: u32,
        x_dim: u32,
        selection: &Selection,
    ) -> Result<SliceCells, Error> {
        let source = self.source.as_ref();
        let vars = renderable_arrays(source.group());
        let var = vars.get(variable as usize).ok_or(Error::NoSuchMessage {
            index: variable,
            count: u32::try_from(vars.len()).unwrap_or(u32::MAX),
        })?;
        let (y, x) = (y_dim as usize, x_dim as usize);
        check_slice_axes(&var.name, &var.dims, y, x)?;
        let slice_indices =
            selection::resolve(source, &var.name, &var.dims, &[y, x], selection, "slice")?;
        check_slice_request(&var.name, &var.dims, y, x, &slice_indices)?;
        let fixed: Vec<usize> = slice_indices.iter().map(|&i| i as usize).collect();
        // The CF mask-and-scale, from the array's own attributes, so a
        // packed `int16` arrives in physical units the way a GRIB field
        // does. Once: a second `scale_factor` / `add_offset` pass
        // computes `(raw·s + o)·s + o`, which for the committed CF
        // fixture turns 250 K into 265.625 K. Every number is finite and
        // plausible, so nothing downstream can tell.
        let cells = read_plane_physical(source, var, y, x, &fixed)?;
        Ok(SliceCells {
            cells,
            placement: self.placement(var, y, x)?,
            ni: u32::try_from(var.dims[x].length).unwrap_or(u32::MAX),
            nj: u32::try_from(var.dims[y].length).unwrap_or(u32::MAX),
            name: var.name.clone(),
            units: array_units(source, &var.name),
        })
    }

    /// A container of arrays with an empty memo, which is how every arm that
    /// opens one starts.
    fn new(source: Box<Source>, format: SourceFormat) -> Self {
        Self {
            source,
            format,
            placements: Mutex::new(HashMap::new()),
        }
    }

    /// Where a slice sits on the Earth, derived once per thing that determines
    /// it (ADR-0011).
    ///
    /// The single call to [`slice_placement_with_absent`] in this crate
    /// outside the listing's notes, so [`Session::decode_slice`] and
    /// [`Session::place_slice`] cannot disagree about a slice's geometry —
    /// they already shared the derivation, and now share the memo of it too.
    /// A coordinate the source cannot decode is placed as if absent (#1855).
    ///
    /// A poisoned lock is read through. Nothing panics while it is held but a
    /// lookup or an insert, and neither leaves the map holding a wrong
    /// placement, so one panic does not turn the memo off for the rest of the
    /// session.
    fn placement(
        &self,
        var: &RenderableArray,
        y: usize,
        x: usize,
    ) -> Result<Arc<SlicePlacement>, fieldglass_core::FieldglassError> {
        let key = self.placement_key(var, y, x);
        if let Some(hit) = self.placements().get(&key).cloned() {
            return Ok(hit);
        }
        // Asked on a miss only, and empty, so allocating nothing, for a
        // source that names nothing undecodable. A source's list is fixed for
        // its lifetime, as the memo needs.
        let undecodable = self.source.undecodable();
        let built = Arc::new(with_row_order(slice_placement_with_absent(
            self.source.as_ref(),
            &var.name,
            y,
            x,
            |name| undecodable.iter().any(|u| u.name == name),
        )?));
        self.placements().insert(key, Arc::clone(&built));
        Ok(built)
    }

    /// The placement memo, locked, read through a poisoned lock (see
    /// [`placement`](Self::placement)).
    fn placements(&self) -> std::sync::MutexGuard<'_, HashMap<PlacementKey, Arc<SlicePlacement>>> {
        self.placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// What this slice's placement is determined by — see [`PlacementKey`].
    ///
    /// Metadata only: [`curvilinear_pair`] reads the `coordinates` attribute
    /// and never a coordinate's values, so deriving the key costs nothing the
    /// memo is there to avoid.
    fn placement_key(&self, var: &RenderableArray, y: usize, x: usize) -> PlacementKey {
        // The guard on sharing across fields: the pair may only answer for the
        // axes it spans. Written as the pair's axis *names*, in order, because
        // that is exactly the test `slice_placement` applies before it reaches
        // for the pair — so the key cannot disagree with the placement about
        // whether this slice is placed by the pair at all. Restating it
        // positionally would: an array declaring one dimension name twice
        // resolves both positions to the first, and the key would then say "not
        // the pair" for a slice the placement does place by it.
        if let (Some(y_axis), Some(x_axis)) = (var.dims.get(y), var.dims.get(x))
            && let Some(pair) = curvilinear_pair(self.source.group(), &var.name)
            && pair.y_dim == y_axis.name
            && pair.x_dim == x_axis.name
        {
            return PlacementKey::Coordinates {
                lat: pair.lat,
                lon: pair.lon,
            };
        }
        PlacementKey::Axes {
            array: var.name.clone(),
            y,
            x,
        }
    }
}

/// A placement with the row order its geometry implies, where the container
/// stated none (#1807, #2222).
///
/// `core` leaves the scan unstated for every placement but the 1-D lat/lon
/// one: a WRF or CF projected domain has absorbed its direction into a signed
/// `dy`, a GeoTIFF into its transform, and a grid placed by 2-D coordinates has
/// no axis to read an order from. Its rows still run one way or the other, and
/// the source view and [`Georef::scan`](crate::api::Georef) say which way: a
/// grid whose rows step the way its plane's `y` rises is stored with row 0 at
/// the bottom, as a GRIB grid that scans in the `+y` direction is, and its
/// source view is turned to face up (#286). Read here, once per placement the
/// memo keeps, so every container and every host gives one answer.
///
/// A grid with a plane ([`GridGeometry::plane_affine`]) and a finite, nonzero
/// `dy` takes its order from the sign of `dy`. That covers a WRF domain, every
/// CF projected and `geostationary` mapping that places, and a GeoTIFF, from a
/// NetCDF file or a Zarr store alike. A grid with no plane, such as one whose
/// projection does not resolve, or a plane with no `dy` (a single row) or a
/// zero one, keeps the default.
///
/// A grid placed by 2-D coordinates is compared by the *mean* latitude of its
/// first and last rows rather than a single column. Latitude is not monotonic
/// in `j` near a tripolar fold, where a row runs up over a pole and back down,
/// so one sample can land on the wrong side of it and answer backwards for the
/// whole grid. A grid of one row, or one with no finite center in either end
/// row, has nothing to compare and keeps the default.
///
/// The end rows must also differ by a clear margin: at least half the mean
/// step between the means of neighboring rows. A grid whose rows all sit at
/// about one mean latitude (its axes swapped, so its rows are meridians) has
/// means that wander up and down by rounding, and its end rows can differ
/// either way by less than one such step; no order is read from that, and it
/// keeps the default too. A steady rise passes however slight it is, as the
/// band of rows by a tripolar fold rises by 0.05° over 28 rows.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn with_row_order(mut placement: SlicePlacement) -> SlicePlacement {
    if placement.scan.is_none()
        && let Some(ascending) = rows_ascend(&placement.geometry)
    {
        placement.scan = Some(Scan::new(false, ascending, false));
    }
    placement
}

/// Whether a grid's rows step the way its `y` rises: by the sign of its
/// plane's `dy`, or for a grid of cell centers by its rows' latitudes. `None`
/// when the geometry says neither. See [`with_row_order`].
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn rows_ascend(geometry: &GridGeometry) -> Option<bool> {
    match geometry {
        GridGeometry::Lookup(index) => rows_run_south_to_north(index),
        other => other
            .plane_affine()?
            .dy
            .filter(|dy| dy.is_finite() && *dy != 0.0)
            .map(|dy| dy > 0.0),
    }
}

/// Whether a cell-center index's rows run south to north, by the mean latitude
/// of its first and last rows; `None` when there is nothing to compare, or
/// when the two differ by less than half the mean step between neighboring
/// rows' means. See [`with_row_order`].
///
/// A row's mean is taken over at most [`ROW_ORDER_COLUMNS`] evenly spaced
/// columns, the first and last among them, so the rule costs the same on a
/// 15-million-cell grid as on one a hundredth its size. The end rows are read
/// first, and a grid with nothing to compare stops there.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn rows_run_south_to_north(index: &fieldglass_core::SpatialIndex) -> Option<bool> {
    let (ni, nj) = index.dims();
    if nj < 2 || ni == 0 {
        return None;
    }
    let sampled = ni.min(ROW_ORDER_COLUMNS);
    let column = |k: u32| {
        if sampled == 1 {
            0
        } else {
            // Evenly spaced from 0 to ni - 1, both ends included.
            u32::try_from(u64::from(k) * u64::from(ni - 1) / u64::from(sampled - 1))
                .unwrap_or(ni - 1)
        }
    };
    let row_mean = |j: u32| {
        let (sum, n) = (0..sampled)
            .filter_map(|k| index.center(column(k), j))
            .fold((0.0, 0u32), |(sum, n), (lat, _)| (sum + lat, n + 1));
        (n > 0).then(|| sum / f64::from(n))
    };
    let (first, last) = (row_mean(0)?, row_mean(nj - 1)?);
    // Rows with no finite center are passed over, not compared.
    let means: Vec<f64> = (0..nj).filter_map(row_mean).collect();
    let steps = means.windows(2).map(|w| (w[1] - w[0]).abs());
    let mean_step = steps.sum::<f64>() / (means.len() - 1) as f64;
    let rise = last - first;
    (rise != 0.0 && rise.abs() >= 0.5 * mean_step).then_some(rise > 0.0)
}

/// How many columns of a row [`rows_run_south_to_north`] averages at most.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
const ROW_ORDER_COLUMNS: u32 = 256;

/// What counts as a value, decided once: mask the absent and the non-finite
/// cells, range the rest, and pack them at the requested width.
///
/// Shared by every decode that hands back values — a field (message or slice)
/// and a line (#172) — so a line through a field cannot disagree with the field
/// about which of its cells are masked.
///
/// Public for a host that keeps decoded values of its own: `fieldglass-napi`
/// memoizes the engine's `Vec<Option<f64>>` per message and per plane, and
/// packs from that memo for its `decode` and `decodeSlice` (#1073), so the
/// element width it reports under [`Dtype::Auto`] is this rule's and not a
/// second one. The pattern `combine_values` set (ADR-0006, #579).
pub fn pack_values(raw: &[Option<f64>], options: &DecodeOptions) -> (Values, Vec<u8>, Stats) {
    let mut values = Vec::with_capacity(raw.len());
    let mut mask = Vec::with_capacity(raw.len());
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut valid_count = 0u32;
    for cell in raw {
        match cell {
            // A non-finite decoded value is not a value: it cannot be ranged,
            // colored, or interpolated, so it joins the masked cells rather
            // than poisoning the min / max.
            Some(v) if is_a_value(*v) => {
                values.push(*v);
                mask.push(1);
                min = min.min(*v);
                max = max.max(*v);
                valid_count += 1;
            }
            _ => {
                values.push(0.0);
                mask.push(0);
            }
        }
    }
    let stats = Stats {
        min: (valid_count > 0).then_some(min),
        max: (valid_count > 0).then_some(max),
        valid_count,
    };
    (Values::build(values, &mask, options.dtype), mask, stats)
}

/// Whether a decoded number is a value: [`pack_values`] masks one that is
/// not, and [`Session::decode_slice_cells`] leaves it out, by this one rule.
fn is_a_value(v: f64) -> bool {
    v.is_finite()
}

/// The half of a decode that is the same whichever way the container was
/// addressed: mask the absent cells, range the present ones, and pack.
///
/// Shared by [`Session::decode`] and [`Session::decode_slice`] rather than
/// written twice (#662). A second copy would be a second place for "what counts
/// as a value" to be decided, and the two would drift the first time one of
/// them learned something.
// A build with BUFR alone decodes no field.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(
    not(any(
        feature = "grib1",
        feature = "grib2",
        feature = "netcdf",
        feature = "zarr",
        feature = "geotiff"
    )),
    allow(dead_code)
)]
fn build_field(
    raw: &[Option<f64>],
    ni: u32,
    nj: u32,
    geometry: &GridGeometry,
    scan: Scan,
    declared: &str,
    parameter: Option<String>,
    units: Option<String>,
    options: &DecodeOptions,
) -> Field {
    let (values, mask, stats) = pack_values(raw, options);
    Field {
        values,
        mask,
        ni,
        nj,
        // A field with cells and no geometry to put them anywhere is a raster
        // nothing places, not "no raster" (#776) — `from_slice` states the rule
        // once, for this and for a host placing a slice without decoding it.
        georef: Georef::from_slice(geometry, scan, declared, ni, nj),
        // Set by `Session::decode` for the one family it applies to; nothing
        // else a field is built from is band-limited.
        truncation: None,
        // Set by `Session::decode` for a synthesized family; a slice and every
        // other message is decoded.
        origin: ValueOrigin::Decoded,
        stats,
        parameter,
        units,
    }
}

/// Enough for [`detect_from_bytes`](fieldglass_core::detect_from_bytes) to
/// tell a GRIB edition (`"GRIB"` plus the edition octet): what [`Session::open_message_at`] reads at its offset,
/// and not the file (#709).
#[cfg(any(feature = "grib1", feature = "grib2"))]
const DETECT_PREFIX: usize = 8;

/// What a refusal of bytes `detection` found no container in says: that,
/// and detection's reason (#2336).
pub(crate) fn no_container(detection: &fieldglass_core::Detection) -> String {
    let refused = "the bytes match no container this build knows";
    match detection.unknown_reason() {
        // With no more to say, detection's reason is these same words.
        Some(why) if why != refused => format!("{refused}; {why}"),
        _ => refused.to_string(),
    }
}

/// The container `source` holds, from its first bytes, and what detection
/// read past to find it: what [`Session::open_source`] and
/// `Session::attach_grid_source` open by.
///
/// `fieldglass_core::detection_from_source`: the answer `detect_from_bytes`
/// gives on the whole source, read as eight bytes, the HDF5 signature's few
/// offsets (#936), and then the window when neither matched (#1998, #2245).
/// A source shorter than eight bytes says "no container" instead of "short
/// read".
#[cfg(any(
    feature = "grib1",
    feature = "grib2",
    feature = "netcdf",
    feature = "geotiff",
    feature = "bufr",
    feature = "zarr"
))]
fn detect_source(source: &Bytes) -> Result<fieldglass_core::Detection, Error> {
    Ok(fieldglass_core::detection_from_source(source)?)
}

/// Where a GRIB or BUFR reader of `format` starts its scan, by `detection`:
/// where the message detection found as a repair starts, when it found one
/// of that format (#2265), and otherwise byte 0.
///
/// Every place in this crate that builds a GRIB or BUFR reader over a whole
/// file, or validates one, starts it here, so none stops at a `GRIB` or
/// `BUFR` among the bytes detection skipped: the session readers,
/// `grib1::with_p1_octet` and `validate_grib2` (#2326) (not linked: they are
/// behind the `grib1` and `grib2` features).
#[cfg(any(feature = "grib1", feature = "grib2", feature = "bufr"))]
pub(crate) fn scan_start(detection: &fieldglass_core::Detection, format: CoreFormat) -> u64 {
    if detection.format() == format {
        detection.message_start().unwrap_or(0)
    } else {
        0
    }
}

/// One slice's placement: the grid, its storage order, and its raster shape.
///
/// What [`Session::place_slice`] hands back, and what
/// `source()` turns into the projection pipeline's own input — named rather than
/// linked, because that method is behind `render`/`analysis` and this type is
/// not. Owned
/// rather than borrowed because the geometry is *derived* — a 2-D coordinate pair
/// becomes a cell-center lookup, a CF `grid_mapping` becomes a projection — so
/// there is nothing inside the container to borrow it from.
///
/// Not a wire type: it carries a [`GridGeometry`], which is the engine's own
/// shape rather than anything a host serializes. A host reports placement to its
/// UI from [`Field::georef`](crate::api::Field), and paints with this.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlacedSlice {
    /// The memoized placement, shared rather than copied.
    ///
    /// Every accessor below borrows out of this. Holding the `Arc` is what
    /// makes placing a curvilinear slice twice actually cheap: the cached
    /// value is a [`GridGeometry::Lookup`] over every cell — 28 bytes of
    /// index per cell, ~400 MB on a global ocean mesh — so returning it *by
    /// value* would pay an `O(n)` copy on each call and give back most of what
    /// the memo saves (ADR-0011).
    ///
    /// Private, and the type is `#[non_exhaustive]`, so this is a
    /// representation change rather than an API one.
    placement: Arc<SlicePlacement>,
    ni: u32,
    nj: u32,
}

impl PlacedSlice {
    /// Where the cells are.
    pub fn geometry(&self) -> &GridGeometry {
        &self.placement.geometry
    }

    /// The storage order, defaulted to north-down where the container states
    /// none — see [`fieldglass_core::cf::SlicePlacement::scan`] for why that is
    /// a different answer from "the container said north-down". A grid placed
    /// by 2-D coordinates states its order by its cell centers: one whose
    /// latitudes rise with the row index is south to north (#1807). A grid on
    /// a plane, such as a WRF or CF projected domain or a GeoTIFF, states it
    /// by the sign of its row step: one whose `y` rises with the row index
    /// scans in the `+y` direction (#2222).
    pub fn scan(&self) -> Scan {
        self.placement.scan.unwrap_or_else(Scan::north_down)
    }

    /// Raster columns.
    pub fn ni(&self) -> u32 {
        self.ni
    }

    /// Raster rows.
    pub fn nj(&self) -> u32 {
        self.nj
    }

    /// What to call the family in a picker caption or a refusal.
    pub fn family(&self) -> &str {
        self.placement.geometry.label()
    }

    /// This placement as the projection pipeline's input.
    ///
    /// The one call that makes a host able to paint a container it has never
    /// heard of: hand it to `Session::project`, `probe_pixel`,
    /// `overlay_polylines` or `field_csv` beside the values
    /// [`Session::decode_slice`] returned.
    ///
    /// Those four are named rather than linked because they do not share a gate
    /// — three are behind `render` and `field_csv` behind `analysis` — and a doc
    /// link only resolves in a build where both ends are compiled.
    #[cfg(any(feature = "render", feature = "analysis"))]
    pub fn source(&self) -> crate::render::Source<'_> {
        crate::render::Source {
            geometry: Ok(&self.placement.geometry),
            ni: self.ni,
            nj: self.nj,
            scan: self.scan(),
            family: self.family(),
            points_per_row: None,
        }
    }
}

/// A container as a refusal names it, after "these bytes are".
pub(crate) fn format_words(format: CoreFormat) -> &'static str {
    match format {
        CoreFormat::Grib1 => "a GRIB1 file",
        CoreFormat::Grib2 => "a GRIB2 file",
        CoreFormat::NetCdf => "a NetCDF file",
        CoreFormat::GeoTiff => "a TIFF file",
        CoreFormat::Bufr => "a BUFR file",
        CoreFormat::Zip => "a ZIP archive",
        // `Format` is `#[non_exhaustive]`.
        _ => "a file of another format",
    }
}

/// The refusal [`Session::open_message_at`] gives a container that is not a
/// message stream, naming the call to make instead.
///
/// Each answer says *why* rather than only "no": NetCDF because it holds
/// variables rather than messages, so there is no message at an offset to
/// open, and anything else because it is no container this build knows.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn not_a_message_stream(format: CoreFormat, called: &str) -> Error {
    let detail = match format {
        CoreFormat::NetCdf => format!(
            "`{called}` opens one message, and these bytes are NetCDF, which holds variables \
             rather than messages; call `Session::open_source` with the whole file instead"
        ),
        CoreFormat::Unknown => format!(
            "`{called}` found no container this build knows in the bytes at the offset it was \
             given"
        ),
        CoreFormat::GeoTiff => format!(
            "`{called}` opens one GRIB message, and these bytes are TIFF, which holds images \
             rather than messages; call `Session::open_source` with the whole file instead"
        ),
        CoreFormat::Bufr => format!(
            "`{called}` opens one GRIB message, and these bytes are BUFR, which this build \
             has no reader for"
        ),
        CoreFormat::Zip => format!(
            "`{called}` opens one GRIB message, and these bytes are a ZIP archive, which is read \
             as a zipped Zarr store rather than as messages; call `Session::open_source` with \
             the whole file instead"
        ),
        // A GRIB edition this build was compiled without, or a format core
        // learns to detect later.
        other => format!(
            "`{called}` found {}; this build has no reader for it",
            format_words(other)
        ),
    };
    Error::UnsupportedFormat { detail }
}

/// The refusal a message call gets from a variable dataset, and vice versa.
///
/// One place so the two halves cannot word it differently, and so the `detail`
/// always names the call to make instead — an error that only says "no" costs
/// the caller a trip to the docs.
///
/// `mode` is how *this* session is addressed, which is the wire value
/// `expected` carries; `called` belongs to the other mode. Both are derived
/// from it rather than written at the call site, because until #679 the
/// message-stream direction reported a GRIB session as addressed by variables
/// and said `decode_slice` addressed messages.
///
/// The calls are `Session` method names; a JavaScript host renames them by
/// [`Error::in_javascript`] (#2144).
fn wrong_addressing(mode: Addressing, called: &str, instead: &str) -> Error {
    Error::wrong_addressing(mode, called, Some(instead))
}

/// The hint a message stream gives a call that reads along a variable's axes.
/// The Node addon words its own refusals of those calls the same.
#[cfg(any(feature = "grib1", feature = "grib2"))]
const NO_AXES: &str = "a message has no axes to read along";

/// The element type's name on the wire.
///
/// NetCDF's own type names (`short`, `float`, `double`, `ubyte`, …), which is
/// what a NetCDF variable reported before #704 and so what a host already shows.
/// A Zarr array of the same type reports the same name; a width the classic
/// NetCDF types have no name for is spelled from its kind and width, so a
/// half is `float16` from a GeoTIFF, an HDF5 file or, once read, a Zarr store.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn dtype_name(element_type: &ElementType) -> String {
    match element_type {
        ElementType::Int(8) => "byte".to_string(),
        ElementType::Int(16) => "short".to_string(),
        ElementType::Int(32) => "int".to_string(),
        ElementType::Int(64) => "int64".to_string(),
        ElementType::Uint(8) => "ubyte".to_string(),
        ElementType::Uint(16) => "ushort".to_string(),
        ElementType::Uint(32) => "uint".to_string(),
        ElementType::Uint(64) => "uint64".to_string(),
        ElementType::Float(32) => "float".to_string(),
        ElementType::Float(64) => "double".to_string(),
        ElementType::Int(bits) => format!("int{bits}"),
        ElementType::Uint(bits) => format!("uint{bits}"),
        ElementType::Float(bits) => format!("float{bits}"),
        ElementType::Text => "char".to_string(),
        ElementType::Other(name) => name.clone(),
        _ => "unknown".to_string(),
    }
}

/// A reader's left-out or undrawable array, as the wire states it (#1129),
/// with the issue that tracks its cause in `format`, the container it came
/// from. With no container named, it names no issue (#2389).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn left_out_wire(l: fieldglass_core::LeftOut, format: Option<&SourceFormat>) -> LeftOutArray {
    use crate::api::{CoordinateAxis, LeftOutCause};
    use fieldglass_core::LeftOutCause as Core;
    let cause = match l.cause {
        Core::UnsupportedDtype { dtype, .. } => LeftOutCause::UnsupportedDtype { dtype },
        Core::Text => LeftOutCause::Text,
        Core::DimensionClash {
            dimension,
            length,
            other,
            other_length,
            ..
        } => LeftOutCause::DimensionClash {
            dimension,
            length,
            other,
            other_length,
        },
        Core::Unsupported => LeftOutCause::Unsupported,
        Core::UnreadableMetadata => LeftOutCause::UnreadableMetadata,
        Core::UnreadableDocument { document, .. } => LeftOutCause::UnreadableDocument { document },
        Core::TooFewDimensions { rank, .. } => LeftOutCause::TooFewDimensions { rank },
        Core::Coordinate => LeftOutCause::Coordinate,
        Core::UnsupportedCodec { codec, .. } => LeftOutCause::UnsupportedCodec { codec },
        Core::Imagery { kind, .. } => LeftOutCause::Imagery { kind },
        Core::GridCoordinate { axis, of, .. } => LeftOutCause::GridCoordinate {
            axis: match axis {
                fieldglass_core::cf::AxisKind::Latitude => CoordinateAxis::Latitude,
                fieldglass_core::cf::AxisKind::Longitude => CoordinateAxis::Longitude,
            },
            of,
        },
        Core::RectilinearChunks => LeftOutCause::RectilinearChunks,
        Core::VirtualDataset => LeftOutCause::VirtualDataset,
        Core::ExternalStorage => LeftOutCause::ExternalStorage,
        // Required because core's enum is `#[non_exhaustive]` (#2055). With
        // the workspace's `=` pins this arm should never run: the guard is
        // `left_out_wire_tests`, which fails for any core code with no arm
        // here. Were one to reach it, it would cross as the general code,
        // with the reader's own words still in `reason`.
        _ => LeftOutCause::Unsupported,
    };
    LeftOutArray {
        name: l.name,
        reason: l.reason,
        tracking_issue: format.and_then(|format| cause.tracking_issue(format)),
        cause,
    }
}

#[cfg(all(test, any(feature = "netcdf", feature = "zarr", feature = "geotiff")))]
mod left_out_wire_tests {
    use super::left_out_wire;
    use fieldglass_core::{LeftOut, LeftOutCause};

    /// Every code core lists crosses to the wire as a code of its own, with
    /// its payload, and the name and reason unchanged (#2055).
    ///
    /// Core's enum is `#[non_exhaustive]`, so `left_out_wire` has a fallback
    /// arm and no longer fails to build when core gains a code. This is the
    /// guard that took its place: a code in `LeftOutCause::one_of_each` with
    /// no arm of its own crosses as `unsupported` and fails here.
    #[test]
    fn every_core_code_has_a_wire_code_of_its_own() {
        let mut seen = std::collections::BTreeSet::new();
        for cause in LeftOutCause::one_of_each() {
            let core = serde_json::to_value(&cause).expect("core code serializes");
            let wire = left_out_wire(
                LeftOut {
                    name: "group/t2m".to_string(),
                    reason: "the reader's words".to_string(),
                    cause,
                },
                None,
            );
            assert_eq!(wire.name, "group/t2m");
            assert_eq!(wire.reason, "the reader's words");
            let wire_cause = serde_json::to_value(&wire.cause).expect("wire code serializes");
            assert_eq!(wire_cause, core, "core code {core} crossed as {wire_cause}");
            let code = wire_cause["code"].as_str().expect("tagged by `code`");
            assert!(
                seen.insert(code.to_string()),
                "two core codes share `{code}`"
            );
        }
    }

    /// A cause an open issue tracks carries its number across the wire, in
    /// the container the issue is about, and every other cause none (#2389):
    /// LERC in a TIFF is #1983, a rectilinear Zarr chunk grid #2074. A Zarr
    /// codec or HDF5 filter called LERC is no TIFF compression, and a list
    /// with no container named names no issue.
    #[test]
    fn a_tracked_cause_carries_its_issue() {
        use crate::api::SourceFormat;
        let issue = |cause: LeftOutCause, format: Option<&SourceFormat>| {
            left_out_wire(
                LeftOut {
                    name: "t".to_string(),
                    reason: "why".to_string(),
                    cause,
                },
                format,
            )
            .tracking_issue
        };
        let codec = |name: &str| LeftOutCause::unsupported_codec(name);
        let tiff = Some(&SourceFormat::GeoTiff);
        let zarr = Some(&SourceFormat::Zarr);
        assert_eq!(issue(codec("LERC"), tiff), Some(1983));
        assert_eq!(issue(codec("lerc"), tiff), Some(1983), "in any case");
        assert_eq!(issue(codec("LERC"), zarr), None, "only in a TIFF");
        assert_eq!(issue(codec("LERC"), Some(&SourceFormat::NetCdf)), None);
        assert_eq!(issue(codec("LERC"), None), None, "no container, no issue");
        assert_eq!(issue(codec("LZMA"), tiff), None);
        assert_eq!(issue(LeftOutCause::RectilinearChunks, zarr), Some(2074));
        assert_eq!(issue(LeftOutCause::RectilinearChunks, tiff), None);
        for format in [tiff, zarr, Some(&SourceFormat::NetCdf)] {
            let tracked = LeftOutCause::one_of_each()
                .into_iter()
                .filter(|cause| issue(cause.clone(), format).is_some())
                .count();
            let expected = usize::from(format == zarr);
            assert_eq!(
                tracked, expected,
                "of one_of_each, only rectilinear_chunks in Zarr"
            );
        }
    }

    /// `LeftOutCause::one_of_each` lists every code core has (#2055).
    ///
    /// Core's exhaustive `match` in `one_of_each` fails to build for a code
    /// it does not name, but a code named there and left out of the list
    /// would build, skip the test above, and cross as `unsupported`. serde's
    /// derive knows every variant, and its error for an unknown tag lists
    /// them. This reads that error's text, which is not a stable format;
    /// inside a test that is fine, since a change to it fails here rather
    /// than passing quietly.
    #[test]
    fn one_of_each_lists_every_code_serde_knows() {
        let error = serde_json::from_str::<LeftOutCause>(r#"{"code":"\u0000none"}"#)
            .expect_err("no code is spelled with a NUL");
        let message = error.to_string();
        let (_, expected) = message
            .split_once("expected one of ")
            .unwrap_or_else(|| panic!("serde's unknown-variant error changed: {message}"));
        let known: std::collections::BTreeSet<String> = expected
            .split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect();
        let listed: std::collections::BTreeSet<String> = LeftOutCause::one_of_each()
            .iter()
            .map(|cause| {
                serde_json::to_value(cause).expect("core code serializes")["code"]
                    .as_str()
                    .expect("tagged by `code`")
                    .to_string()
            })
            .collect();
        assert!(!known.is_empty(), "no codes parsed from: {message}");
        assert_eq!(listed, known, "one_of_each against serde's codes");
    }
}

/// The variables `source` offers to slice — the implementation behind
/// [`Session::variables`], for a host that holds an [`ArraySource`] rather
/// than a `Session` (#1073).
///
/// `index` is the position in this list, which every slice and line request
/// names, on every host: `fieldglass-napi` reads NetCDF through its own reader
/// and view, and lists and numbers its variables through this, so the two
/// hosts mean the same variable by the same number.
///
/// Never canceled: a cancel flag in force is not read, so the listing is
/// always whole (#2337).
///
/// A variable's [`Unreadable::tracking_issue`] is `None` here, as the
/// container is not known; a [`Session`]'s list names it (#2389).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn variables_of(source: &dyn ArraySource) -> Vec<VariableInfo> {
    listing(source, None, &mut |_, _, _, _| None)
}

/// [`variables_of`], with each variable's
/// [`VariableInfo::coordinates_not_written`] from `not_written`, given the
/// variable, the axes it opens on, `y` then `x`, and the variable's
/// [`NotesNotRead`] to name in each coordinate whose read the source failed.
/// Only a keyed container can answer that, so [`variables_of`] answers
/// `None`.
///
/// Run outside any cancel flag in force (#2337). The listing returns no
/// error, so it has no way to fail as canceled, and its notes read
/// coordinates: a canceled read there would leave a variable's
/// `not_placed`, `coordinates_not_written` or the like out of an answer
/// that looks whole. So a listing is never canceled, and always finishes.
/// A read the source itself fails is named in
/// [`VariableInfo::notes_not_read`] instead (#2575).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn listing(
    source: &dyn ArraySource,
    format: Option<&SourceFormat>,
    not_written: &mut NotWritten<'_>,
) -> Vec<VariableInfo> {
    let uncanceled = fieldglass_core::cancel::CancelFlag::new();
    fieldglass_core::cancel::scope(&uncanceled, || {
        uncanceled_listing(source, format, not_written)
    })
}

/// How [`listing`] asks for a variable's
/// [`VariableInfo::coordinates_not_written`]: the variable, its `y` and `x`
/// axes, and the [`NotesNotRead`] each failed read of the source goes in.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
type NotWritten<'n> =
    dyn FnMut(&RenderableArray, usize, usize, &mut NotesNotRead) -> Option<String> + 'n;

/// [`listing`], which runs it outside any cancel flag. A read below that
/// the source fails, in [`PlacementNotes::of`] or in the Zarr arm's
/// `coordinates_not_written`, leaves its note out and names the coordinate
/// in [`VariableInfo::notes_not_read`] (#2575). One that fails because the
/// file's bytes do not decode leaves the note out, as a coordinate that
/// holds no values says nothing.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn uncanceled_listing(
    source: &dyn ArraySource,
    format: Option<&SourceFormat>,
    not_written: &mut NotWritten<'_>,
) -> Vec<VariableInfo> {
    // Asked once for the whole listing: a Zarr store answers it by building
    // each array's codec chain (#1136).
    let undecodable = source.undecodable();
    let notes = PlacementNotes::new(source, &undecodable);
    // The first of a name, as a search of the list in turn finds it, without
    // one search per variable (#2495).
    let mut undecodable_by_name: HashMap<&str, &fieldglass_core::LeftOut> = HashMap::new();
    for u in &undecodable {
        undecodable_by_name.entry(u.name.as_str()).or_insert(u);
    }
    renderable_arrays(source.group())
        .into_iter()
        .enumerate()
        .map(|(i, v)| {
            let (default_y, default_x) = default_image_axes(
                v.dims.len(),
                v.detected_y_dim,
                v.detected_x_dim,
                v.detected_time_dim,
            );
            let mut not_read = NotesNotRead::default();
            let (placed_by_name, not_placed) = notes.of(&v, default_y, default_x, &mut not_read);
            let coordinates_not_written = not_written(&v, default_y, default_x, &mut not_read);
            // A read of it fails in this build, and says why (#1136). Listed
            // all the same, so no index moves with the build's codecs.
            let unreadable = undecodable_by_name.get(v.name.as_str()).map(|&u| {
                let wire = left_out_wire(u.clone(), format);
                Unreadable {
                    reason: wire.reason,
                    cause: wire.cause,
                    tracking_issue: wire.tracking_issue,
                }
            });
            // The rule a slice of the whole variable is read by, for an
            // integer: a container whose parts unpack by different rules
            // gives none. Asked of integers alone, as before, since a
            // float's values are never read as another type and its rule
            // says nothing `whole_numbers` or `reads_as` use.
            let rule = matches!(v.element_type, ElementType::Int(_) | ElementType::Uint(_))
                .then(|| {
                    let whole: Vec<std::ops::Range<u64>> =
                        v.dims.iter().map(|d| 0..d.length).collect();
                    source.unpacking(&v.name, &whole)
                })
                .flatten();
            let dtype = dtype_name(&v.element_type);
            VariableInfo {
                // Position in *this* list, not anything the reader numbers by: a
                // host should never have to know that a reader counts every array
                // while this offers only the renderable ones.
                index: u32::try_from(i).unwrap_or(u32::MAX),
                dims: v
                    .dims
                    .iter()
                    .map(|d| DimensionInfo {
                        name: d.name.clone(),
                        length: d.length,
                    })
                    .collect(),
                // As the values read, from the rule that reads them (#2561).
                // No one rule is no unsigned view: only NetCDF and Zarr read
                // one, and an integer variable of theirs always has a rule.
                reads_as: rule
                    .as_ref()
                    .and_then(fieldglass_core::CfUnpacking::unsigned_type)
                    .map_or_else(|| dtype.clone(), |t| dtype_name(&t)),
                dtype,
                whole_numbers: whole_numbers(&v, rule.as_ref()),
                units: array_units(source, &v.name),
                standard_name: array_text(source, &v.name, "standard_name")
                    .map(|s| s.trim().to_string()),
                long_name: array_text(source, &v.name, "long_name").map(|s| s.trim().to_string()),
                // Read as the container reads its data: a netCDF byte whose
                // valid range is one of unsigned bytes lists it (#2570).
                valid_range: source.array(&v.name).and_then(|d| {
                    fieldglass_core::CfUnpacking::for_container(
                        source,
                        &d.element_type,
                        &d.attributes,
                    )
                    .valid_range()
                }),
                cell_methods: array_text(source, &v.name, "cell_methods")
                    .map(|s| s.trim().to_string()),
                detected_y_dim: v.detected_y_dim.and_then(|d| u32::try_from(d).ok()),
                detected_x_dim: v.detected_x_dim.and_then(|d| u32::try_from(d).ok()),
                default_y_dim: u32::try_from(default_y).unwrap_or(u32::MAX),
                default_x_dim: u32::try_from(default_x).unwrap_or(u32::MAX),
                detected_time_dim: v.detected_time_dim.and_then(|d| u32::try_from(d).ok()),
                attributes_not_read: source.attributes_not_read(&v.name),
                placed_by_name,
                not_placed,
                coordinates_not_written,
                notes_not_read: not_read.note(),
                unreadable,
                name: v.name,
            }
        })
        .collect()
}

/// Whether `array`'s slices hold whole numbers (#1950): stored as integers,
/// and unpacked by no `scale_factor` or
/// `add_offset`, or by ones that are themselves whole. A fractional scale or
/// offset turns them into physical quantities with fractions. A fill value or
/// a valid range only masks cells, so it leaves them whole.
///
/// CF says the unpacked type is the type of the attribute, so integer scale
/// and offset give integers. The model keeps an attribute's numbers as `f64`
/// and not its type, so this judges them by value: `2.0` counts as whole,
/// and the unpacked values are whole numbers either way.
///
/// `rule` is the rule over the whole array, asked for an integer array: a
/// container whose parts unpack by different rules gives none, and then not
/// every value is whole.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn whole_numbers(array: &RenderableArray, rule: Option<&fieldglass_core::CfUnpacking>) -> bool {
    if !matches!(
        array.element_type,
        ElementType::Int(_) | ElementType::Uint(_)
    ) {
        return false;
    }
    let Some(unpacking) = rule else {
        return false;
    };
    let whole = |v: f64| v.is_finite() && v.fract() == 0.0;
    whole(unpacking.scale()) && whole(unpacking.offset())
}

/// The Y and X axes a variable of `rank` dimensions opens on (#1397).
///
/// The detected horizontals when the file names both. Otherwise the last two
/// dimensions, the fastest-varying ones in C order and where CF puts the
/// horizontal axes, skipping a detected time axis while two others remain, so
/// an unnamed `time × scanline × ground_pixel` swath opens on the swath. A
/// lone detected axis keeps its place and takes the last remaining dimension
/// as its partner. `rank` is at least 2: a variable with fewer is never
/// listed.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn default_image_axes(
    rank: usize,
    y: Option<usize>,
    x: Option<usize>,
    time: Option<usize>,
) -> (usize, usize) {
    if let (Some(y), Some(x)) = (y, x)
        && y != x
    {
        return (y, x);
    }
    let all: Vec<usize> = (0..rank).collect();
    let spatial: Vec<usize> = all.iter().copied().filter(|&d| Some(d) != time).collect();
    let pool = if spatial.len() >= 2 { spatial } else { all };
    // The last pooled dimension other than `taken`.
    let last_but = |taken: usize| pool.iter().rev().copied().find(|&d| d != taken);
    match (y, x) {
        (Some(y), _) => (y, last_but(y).unwrap_or(0)),
        (None, Some(x)) => (last_but(x).unwrap_or(0), x),
        (None, None) => match pool[..] {
            [.., a, b] => (a, b),
            _ => (0, 1),
        },
    }
}

#[cfg(all(test, any(feature = "netcdf", feature = "zarr", feature = "geotiff")))]
mod default_image_axes_tests {
    use super::default_image_axes;

    #[test]
    fn the_last_two_dimensions_without_a_detected_pair() {
        assert_eq!(default_image_axes(2, None, None, None), (0, 1));
        assert_eq!(default_image_axes(3, None, None, None), (1, 2));
        assert_eq!(default_image_axes(4, None, None, None), (2, 3));
    }

    #[test]
    fn a_detected_pair_wins_wherever_it_sits() {
        assert_eq!(default_image_axes(4, Some(2), Some(3), Some(0)), (2, 3));
        assert_eq!(default_image_axes(3, Some(0), Some(1), None), (0, 1));
    }

    /// Time is never an image axis while two others remain.
    #[test]
    fn a_detected_time_is_skipped() {
        // y × x × time: the image is the first two.
        assert_eq!(default_image_axes(3, None, None, Some(2)), (0, 1));
        // time × y × x: the last two, as without the hint.
        assert_eq!(default_image_axes(3, None, None, Some(0)), (1, 2));
        // A 2-D time × x has nothing else to show.
        assert_eq!(default_image_axes(2, None, None, Some(0)), (0, 1));
    }

    #[test]
    fn a_lone_detected_axis_keeps_its_place() {
        assert_eq!(default_image_axes(3, Some(2), None, None), (2, 1));
        assert_eq!(default_image_axes(3, None, Some(0), None), (2, 0));
        // A degenerate pair naming one axis twice keeps Y.
        assert_eq!(default_image_axes(3, Some(2), Some(2), None), (2, 1));
    }
}

/// The dataset's shared dimensions, in the order `source` declares them — the
/// implementation behind [`Session::dimensions`], for a host that holds an
/// [`ArraySource`] rather than a `Session` (#1205).
///
/// `fieldglass-napi` reads NetCDF through its own reader and view, so without
/// this its slider list would be a second derivation of one answer.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn dimensions_of(source: &dyn ArraySource) -> Vec<DimensionInfo> {
    source
        .group()
        .dimensions_qualified()
        .into_iter()
        .map(|(name, d)| DimensionInfo {
            name,
            length: d.length,
        })
        .collect()
}

/// Whether variables `u` and `v` of `source` are the two components of one
/// vector, by each one's CF `standard_name` — the implementation behind
/// [`Session::vector_pairing`] for a variable container, for a host that holds
/// an [`ArraySource`] rather than a `Session` (#1205).
///
/// `u` and `v` are positions in [`variables_of`]'s list.
///
/// # Errors
///
/// [`Error::NoSuchMessage`] when either index is past the end of that list.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn vector_pairing_of(source: &dyn ArraySource, u: u32, v: u32) -> Result<VectorPairing, Error> {
    let vars = renderable_arrays(source.group());
    let standard_name = |index: u32| {
        let var = vars.get(index as usize).ok_or(Error::NoSuchMessage {
            index,
            count: u32::try_from(vars.len()).unwrap_or(u32::MAX),
        })?;
        Ok::<_, Error>(
            source
                .array(&var.name)
                .and_then(|d| attribute(&d.attributes, "standard_name"))
                .and_then(AttributeValue::text)
                .map(|s| s.trim().to_string()),
        )
    };
    let (u, v) = (standard_name(u)?, standard_name(v)?);
    Ok(fieldglass_core::vector_pair::pairing_of_standard_names(u.as_deref(), v.as_deref()).into())
}

/// What variable `name` of `source` states about its components' frame, for
/// [`Session::vector_frame`] (#2199).
///
/// Two attributes can state it. A CF `standard_name` does by its name
/// (`x_wind` along the grid, `eastward_wind` east and north), and a
/// `GRIB_uvRelativeToGrid` of `0` or `1` does as the GRIB flag it was copied
/// from: cfgrib writes it on every variable it converts, and names a u
/// component `eastward_wind` from the parameter alone, whichever way the
/// components run. So the GRIB attribute is the more specific of the two and
/// is followed where they disagree, with both named in the note. A
/// `GRIB_uvRelativeToGrid` that is not a single `0` or `1` states nothing,
/// and the note says it was not read.
///
/// With neither, a variable of a WRF file (one whose global `MAP_PROJ` names a
/// projection Fieldglass places) runs along the model grid: WRF writes `U`,
/// `V`, `U10` and `V10` that way, with no `standard_name`, and gives
/// `COSALPHA` and `SINALPHA` for turning them to east and north.
#[cfg(all(
    any(feature = "render", feature = "analysis"),
    any(feature = "netcdf", feature = "zarr", feature = "geotiff")
))]
fn variable_frame(source: &dyn ArraySource, name: &str) -> crate::align::FrameStatement {
    use crate::ComponentFrame;
    use crate::align::FrameStatement;
    let array = source.array(name);
    let read = |key: &str| array.and_then(|d| attribute(&d.attributes, key));
    let by_name = read("standard_name")
        .and_then(AttributeValue::text)
        .and_then(|s| ComponentFrame::of_standard_name(s.trim()));
    let flag = read(GRIB_UV_RELATIVE_TO_GRID);
    let by_flag = flag.and_then(|value| match value.numbers() {
        [f] if *f == 0.0 => Some(ComponentFrame::EarthRelative),
        [f] if *f == 1.0 => Some(ComponentFrame::GridRelative),
        _ => None,
    });
    let frame_words = |f: ComponentFrame| match f {
        ComponentFrame::EarthRelative => "east and north",
        ComponentFrame::GridRelative => "along the grid's axes",
    };
    let mut statement = FrameStatement::stated(by_flag.or(by_name));
    statement.repair = match (flag, by_flag, by_name) {
        (_, Some(f), Some(n)) if f != n => Some(format!(
            "its standard_name says {}, and its {GRIB_UV_RELATIVE_TO_GRID} says {}; \
             the GRIB flag is followed.",
            frame_words(n),
            frame_words(f)
        )),
        (Some(_), None, _) => Some(format!(
            "its {GRIB_UV_RELATIVE_TO_GRID} is not 0 or 1, and is not read."
        )),
        _ => None,
    };
    if statement.stated.is_none()
        && fieldglass_core::cf::resolvers::wrf_map_proj(&source.group().attributes).is_some()
    {
        statement.convention = Some((
            ComponentFrame::GridRelative,
            "WRF writes its winds along the model grid",
        ));
    }
    statement
}

/// The attribute cfgrib copies the GRIB flag for grid-relative components
/// to: GRIB1 GDS octet 17 and GRIB2 Flag Table 3.3, bit 5.
#[cfg(all(
    any(feature = "render", feature = "analysis"),
    any(feature = "netcdf", feature = "zarr", feature = "geotiff")
))]
const GRIB_UV_RELATIVE_TO_GRID: &str = "GRIB_uvRelativeToGrid";

/// Whether variables `u` and `v` of `source` are held at one level and time,
/// and at one ensemble member (`run` and `derived_forecast` are `None` there today) — the implementation behind [`Session::vector_mismatch`] for a
/// variable container, for a host that holds an [`ArraySource`] rather than a
/// `Session` (#1140), as [`vector_pairing_of`] is.
///
/// `u` and `v` are positions in [`variables_of`]'s list.
///
/// # Errors
///
/// [`Error::NoSuchMessage`] when either index is past the end of that list;
/// [`Error::Canceled`] under a set cancel flag while it reads a coordinate
/// either is held at (#2337), and any other failure of the source reading
/// one (#2522): [`Error::ShortRead`], [`Error::NotFetched`], or
/// [`Error::Decode`] for an I/O error. A coordinate that does not decode
/// otherwise is one the variable is not held at, as before.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn vector_mismatch_of(
    source: &dyn ArraySource,
    u: u32,
    v: u32,
) -> Result<VectorMismatch, Error> {
    let vars = renderable_arrays(source.group());
    let held = |index: u32| {
        let var = vars.get(index as usize).ok_or(Error::NoSuchMessage {
            index,
            count: u32::try_from(vars.len()).unwrap_or(u32::MAX),
        })?;
        HeldCoordinates::of(source, var)
    };
    let (u, v) = (held(u)?, held(v)?);
    Ok(VectorMismatch {
        level: HeldValue::mismatch(u.level, v.level),
        time: HeldValue::mismatch(u.time, v.time),
        // A variable has no reference time apart from its time coordinate.
        run: None,
        ensemble: HeldValue::mismatch(u.member, v.member),
        // No derived forecast is read from a variable's coordinates.
        derived_forecast: None,
    })
}

/// One coordinate value a variable is held at whatever the slice, and its
/// units as the file spells them.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
#[derive(PartialEq)]
struct HeldValue {
    value: f64,
    units: Option<String>,
}

#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
impl HeldValue {
    /// Both labels when both are known and they differ, by value or units.
    fn mismatch(u: Option<Self>, v: Option<Self>) -> Option<[String; 2]> {
        let (u, v) = (u?, v?);
        (u != v).then(|| [u.label(), v.label()])
    }

    /// The value, then its units: `10 m`, `85000 Pa`.
    fn label(&self) -> String {
        // `-0` reads as `0`, as `spell_numbers` writes it.
        let value = if self.value == 0.0 { 0.0 } else { self.value };
        match &self.units {
            Some(units) => format!("{value} {units}"),
            None => value.to_string(),
        }
    }
}

/// The vertical, the time and the ensemble member coordinate (CF
/// `standard_name` `realization`) a variable is held at whatever the slice: a CF scalar coordinate (§5.7), a 0-D array its `coordinates`
/// attribute names, or the coordinate of one of its own axes of length one.
/// The first of each kind, axes before scalar coordinates. An axis of more
/// than one value is not held by the variable but by the host's slice, so it
/// is not here.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
#[derive(Default)]
struct HeldCoordinates {
    level: Option<HeldValue>,
    time: Option<HeldValue>,
    /// Compared and worded by its value alone: a member number has no units.
    member: Option<HeldValue>,
}

#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
impl HeldCoordinates {
    /// `var`'s held coordinates. A coordinate whose value does not decode is
    /// not held.
    ///
    /// # Errors
    ///
    /// A failure of the source reading one, as [`single_value`] says
    /// (#2337, #2522).
    fn of(source: &dyn ArraySource, var: &RenderableArray) -> Result<Self, Error> {
        let axes = var
            .dims
            .iter()
            .filter(|d| d.length == 1)
            .map(|d| d.name.clone());
        // A name in `coordinates` is looked up as written, then under the
        // variable's own group, as `coordinates_lost_attributes` looks.
        let group = var.name.rsplit_once('/').map(|(group, _)| group);
        let scalars = source
            .array(&var.name)
            .and_then(|a| attribute(&a.attributes, "coordinates"))
            .and_then(AttributeValue::text)
            .map(|names| {
                names
                    .split_whitespace()
                    .filter_map(|name| {
                        let qualified = group.map(|g| format!("{g}/{name}"));
                        [Some(name.to_string()), qualified]
                            .into_iter()
                            .flatten()
                            .find(|n| source.array(n).is_some_and(|a| a.dimensions.is_empty()))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut held = Self::default();
        for name in axes.chain(scalars) {
            let Some(array) = source.array(&name) else {
                continue;
            };
            let member = attribute(&array.attributes, "standard_name")
                .and_then(AttributeValue::text)
                .is_some_and(|name| name.trim() == "realization");
            let slot = if member {
                &mut held.member
            } else if fieldglass_core::cf::vertical_axis(array).is_some() {
                &mut held.level
            } else if fieldglass_core::cf::is_time_axis(array) {
                &mut held.time
            } else {
                continue;
            };
            if slot.is_some() {
                continue;
            }
            let Some(value) = single_value(source, &name)? else {
                continue;
            };
            *slot = Some(HeldValue {
                value,
                units: (!member).then(|| array_units(source, &name)).flatten(),
            });
        }
        Ok(held)
    }
}

/// The one value of a 0-D array, or of a 1-D array of length 1 spanning the
/// axis it is named after, in physical units; `None` for any other array, or
/// a value that is missing, not finite or does not decode.
///
/// # Errors
///
/// A failure of the source reading it (#2337, #2522): [`Error::Canceled`],
/// [`Error::ShortRead`], [`Error::NotFetched`], or [`Error::Decode`] for an
/// I/O error. None is a value that does not decode.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn single_value(source: &dyn ArraySource, name: &str) -> Result<Option<f64>, Error> {
    let Some(array) = source.array(name) else {
        return Ok(None);
    };
    let region: Vec<std::ops::Range<u64>> = match array.dimensions.as_slice() {
        [] => Vec::new(),
        [dim] if dim == name => std::iter::once(0..1).collect(),
        _ => return Ok(None),
    };
    // Physical as the container reads it, which compares a 64-bit
    // integer's sentinels as integers (#2772); the rule alone compares them
    // in `f64`. A region no one rule covers is refused, and answered as
    // none.
    let Some(values) = passed_over(source.read_region_physical(name, &region))? else {
        return Ok(None);
    };
    Ok(match values.as_slice() {
        [Some(value)] if value.is_finite() => Some(*value),
        _ => None,
    })
}

/// The arrays `source` holds and this build will not read — the
/// implementation behind [`Session::left_out`], for a host that holds an
/// [`ArraySource`] rather than a `Session` (#1073).
///
/// `fieldglass-napi` reads NetCDF through its own reader and view, so without
/// this its list would be a second derivation of one answer, and the two hosts
/// could disagree about which arrays a file leaves out.
///
/// Each one's [`LeftOutArray::tracking_issue`] is `None` here, as the
/// container is not known; a [`Session`]'s list names it (#2389).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn left_out_of(source: &dyn ArraySource) -> Vec<LeftOutArray> {
    left_out_in(source, None)
}

/// [`left_out_of`], with the issues that track each cause in `format`.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn left_out_in(source: &dyn ArraySource, format: Option<&SourceFormat>) -> Vec<LeftOutArray> {
    source
        .left_out()
        .into_iter()
        .map(|l| left_out_wire(l, format))
        .collect()
}

/// The arrays `source` reads that no map can be drawn from — the
/// implementation behind [`Session::undrawable`], for the host
/// [`left_out_of`] serves (#1073).
///
/// No undrawable cause has a tracking issue, so this is what a [`Session`]
/// lists too.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn undrawable_of(source: &dyn ArraySource) -> Vec<LeftOutArray> {
    fieldglass_core::cf::undrawable_arrays(source.group())
        .into_iter()
        .map(|l| left_out_wire(l, None))
        .collect()
}

/// The arrays `source` lists that a read cannot decode — the implementation
/// behind [`Session::undecodable`], for the host [`left_out_of`] serves
/// (#1855).
///
/// Each one's [`LeftOutArray::tracking_issue`] is `None` here, as the
/// container is not known; a [`Session`]'s list names it (#2389).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn undecodable_of(source: &dyn ArraySource) -> Vec<LeftOutArray> {
    undecodable_in(source, None)
}

/// [`undecodable_of`], with the issues that track each cause in `format`.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn undecodable_in(source: &dyn ArraySource, format: Option<&SourceFormat>) -> Vec<LeftOutArray> {
    source
        .undecodable()
        .into_iter()
        .map(|l| left_out_wire(l, format))
        .collect()
}

/// What the reader of `source` found wrong and read anyway, as wire
/// [`Finding`](crate::Finding)s — the implementation behind
/// [`Session::findings`], for the host [`left_out_of`] serves (ADR-0022).
///
/// At most [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of a
/// rule, whatever the source returns: the list is passed through
/// [`capped`](fieldglass_core::capped), so the last finding kept of a rule
/// counts every one dropped in its `unlisted`.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn findings_of(source: &dyn ArraySource) -> Vec<crate::Finding> {
    fieldglass_core::capped(source.findings())
        .iter()
        .map(crate::Finding::from)
        .collect()
}

/// The refusal of `given` indices for `array`, of `rank` dimensions, that
/// takes one per dimension: the slice checks' and a line's (#1804), so the two
/// are worded alike. `why` goes in the parenthesis.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn wrong_index_count(array: &str, rank: usize, given: usize, why: &str) -> Error {
    Error::invalid_option(format!(
        "{given} {} given for {array}, which has {rank} {} ({why})",
        if given == 1 { "index" } else { "indices" },
        if rank == 1 { "dimension" } else { "dimensions" },
        array = fieldglass_core::quoted(array)
    ))
}

/// [`line_region`] for a line held where `selection` says (#1075): the axis
/// read along is checked first, then the selection is resolved against
/// `var`'s axes, with the `along` axis drawn when `span` is true and held
/// like any other when it is false (a held combined line's Field B).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn line_selection_region(
    source: &dyn ArraySource,
    var: &RenderableArray,
    along: usize,
    selection: &Selection,
    span: bool,
) -> Result<Vec<std::ops::Range<u64>>, Error> {
    let rank = var.dims.len();
    if span && along >= rank {
        return Err(Error::invalid_option(format!(
            "{} has {}, so along_dim {along} is outside them",
            fieldglass_core::quoted(&var.name),
            counted(rank, "dimension")
        )));
    }
    let drawn: &[usize] = if span { &[along] } else { &[] };
    let indices = selection::resolve(source, &var.name, &var.dims, drawn, selection, "line")?;
    line_region(var, along, &indices, span)
}

/// The region of `var` a line through `indices` reads, or the one cell at
/// `indices` when `span` is false (a held combined line's Field B, #1220).
///
/// With `span` true the `along` axis is read whole and its entry in `indices`
/// is ignored; with `span` false that entry is a position like any other and
/// is checked against `var`'s own axis. Every refusal is
/// [`Error::InvalidOption`].
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn line_region(
    var: &RenderableArray,
    along: usize,
    indices: &[u32],
    span: bool,
) -> Result<Vec<std::ops::Range<u64>>, Error> {
    let rank = var.dims.len();
    if span && along >= rank {
        return Err(Error::invalid_option(format!(
            "{} has {}, so along_dim {along} is outside them",
            fieldglass_core::quoted(&var.name),
            counted(rank, "dimension")
        )));
    }
    if indices.len() != rank {
        return Err(wrong_index_count(
            &var.name,
            rank,
            indices.len(),
            if span {
                "one per dimension; the one being read along is ignored"
            } else {
                "one per dimension"
            },
        ));
    }
    let mut region = Vec::with_capacity(rank);
    for (d, dim) in var.dims.iter().enumerate() {
        if span && d == along {
            region.push(0..dim.length);
            continue;
        }
        let at = u64::from(indices[d]);
        check_index_in_axis(&var.name, d, &dim.name, dim.length, at)?;
        region.push(at..at + 1);
    }
    Ok(region)
}

/// The one refusal for a held index at or past the end of its axis, worded the
/// same for a line and for a slice (#1301). An axis of length 0 has no index
/// to hold, so it is refused as [`empty_axis`] rather than as a stale index.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn check_index_in_axis(
    array: &str,
    d: usize,
    dim_name: &str,
    length: u64,
    at: u64,
) -> Result<(), Error> {
    if length == 0 {
        return Err(empty_axis(array, d, dim_name));
    }
    if at >= length {
        return Err(Error::invalid_option(format!(
            "index {at} is past the end of {array}'s dimension {d} \
                 ({dim_name}, length {length})",
            dim_name = fieldglass_core::quoted(dim_name),
            array = fieldglass_core::quoted(array)
        )));
    }
    Ok(())
}

/// The refusal for a slice or a line across an axis of length 0 (#1425): an
/// unlimited `time` with no records, say. There are no cells, so nothing can be
/// drawn, and no index on the axis would change that. [`Error::Unsupported`],
/// since the file is valid and the caller asked for nothing wrong.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn empty_axis(array: &str, d: usize, dim_name: &str) -> Error {
    Error::unsupported(format!(
        "nothing to draw: {dim_name} (dimension {d} of {array}) has length 0",
        dim_name = fieldglass_core::quoted(dim_name),
        array = fieldglass_core::quoted(array)
    ))
}

/// Check a slice against its axes before its plane is read: the two drawn
/// must each hold at least one entry, and every held entry of `indices` must be
/// on its own axis, as [`Session::decode_line`] checks a line. `dims` is the
/// array's axes in declared order; the entries at `y_dim` and `x_dim` are
/// drawn, not held, so their indices are not checked.
///
/// An axis of length 0, drawn or held, is [`Error::Unsupported`] naming it: the
/// plane has no cells, and a raster with no pixels is what a host cannot draw
/// (#1425). A held index past the end of a non-empty axis is
/// [`Error::InvalidOption`], so a stale index is the caller's mistake and not a
/// file that did not parse (#1301). [`check_slice_request`] runs it after
/// the length and axis-pair checks; call that one to check a whole request
/// before reading the plane.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn check_slice_indices(
    array: &str,
    dims: &[fieldglass_core::array::Dimension],
    y_dim: usize,
    x_dim: usize,
    indices: &[u32],
) -> Result<(), Error> {
    for (d, (dim, &at)) in dims.iter().zip(indices).enumerate() {
        if d == y_dim || d == x_dim {
            if dim.length == 0 {
                return Err(empty_axis(array, d, &dim.name));
            }
            continue;
        }
        check_index_in_axis(array, d, &dim.name, dim.length, u64::from(at))?;
    }
    Ok(())
}

/// Check a request to read a 2-D slice of `array` before anything is read:
/// the check [`Session::decode_slice`], the window calls and a host holding
/// its own array source run, so each refuses a bad request the same way and
/// in the same words (#1804). A call that places a slice without reading it
/// has no held indices, and [`check_slice_axes`] is its check.
///
/// `dims` is the array's axes in declared order, and `y_dim` and `x_dim` are
/// positions in it. `indices` holds one entry per axis, as
/// [`Session::resolve_selection`] gives them, with the entries at `y_dim` and
/// `x_dim` ignored.
///
/// Three checks, in this order, so a request wrong in more than one way is
/// refused for the first:
///
/// 1. `indices` has one entry per axis. Any other length is
///    [`Error::InvalidOption`].
/// 2. The axis pair, as [`check_slice_axes`] checks it: the same axis twice,
///    or one at or past the number of axes, is [`Error::InvalidOption`].
/// 3. The indices themselves, as [`check_slice_indices`] checks them: a held
///    index past the end of its axis is [`Error::InvalidOption`], and an axis
///    of length 0, drawn or held, is [`Error::Unsupported`].
///
/// The refusal text is worded for a person and may change; match on
/// [`Error::code`], not the message.
///
/// # Errors
///
/// As listed above.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn check_slice_request(
    array: &str,
    dims: &[fieldglass_core::array::Dimension],
    y_dim: usize,
    x_dim: usize,
    indices: &[u32],
) -> Result<(), Error> {
    let rank = dims.len();
    if indices.len() != rank {
        return Err(wrong_index_count(
            array,
            rank,
            indices.len(),
            "one per dimension; the two drawn are ignored",
        ));
    }
    check_slice_axes(array, dims, y_dim, x_dim)?;
    check_slice_indices(array, dims, y_dim, x_dim, indices)
}

/// Check the two axes of a slice of `array` that is placed without being
/// read, as [`Session::place_slice`] places one (#1804). With no held indices
/// to check, this is the axis-pair check alone. A request to read a slice is
/// checked by [`check_slice_request`], which runs this one second, after the
/// number of indices and before the held indices.
///
/// `dims` is the array's axes in declared order, and `y_dim` and `x_dim` are
/// positions in it; the two must be different axes of `array`. An axis of
/// length 0 is not refused here: such a slice has no cells to read, but it
/// can still be placed.
///
/// The refusal text is worded for a person and may change; match on
/// [`Error::code`], not the message.
///
/// # Errors
///
/// [`Error::InvalidOption`] for the same axis twice, or for one at or past
/// the number of axes.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn check_slice_axes(
    array: &str,
    dims: &[fieldglass_core::array::Dimension],
    y_dim: usize,
    x_dim: usize,
) -> Result<(), Error> {
    match fieldglass_core::cf::slice_axes_refusal(array, dims.len(), y_dim, x_dim) {
        Some(refusal) => Err(Error::invalid_option(refusal)),
        None => Ok(()),
    }
}

/// The one cell of `array` at `indices`, in physical units: a held combined
/// line's Field B (#1220). Reads that cell alone, not the line through it.
#[cfg(all(
    feature = "analysis",
    any(feature = "netcdf", feature = "zarr", feature = "geotiff")
))]
fn cell_through(
    source: &dyn ArraySource,
    array: &str,
    along_dim: u32,
    selection: &Selection,
) -> Result<Option<f64>, Error> {
    let vars = renderable_arrays(source.group());
    let var = vars
        .iter()
        .find(|v| v.name == array)
        .ok_or_else(|| no_such_array(source, array))?;
    let region = line_selection_region(source, var, along_dim as usize, selection, false)?;
    let mut physical = read_physical(source, &var.name, &region)?;
    // A non-finite value is not a value, as `pack_values` treats it on a line.
    Ok(physical.pop().flatten().filter(|v| v.is_finite()))
}

/// One line through the array named `array` in `source` — the implementation
/// behind [`Session::decode_line`], for a host that holds an [`ArraySource`]
/// rather than a `Session` (#172).
///
/// Keyed by the array's **name** rather than a position in a variable list,
/// because the two kinds of caller number variables differently: `Session`
/// counts positions in [`Session::variables`], while a host that built its own
/// listing — `fieldglass-napi`'s NetCDF handle numbers by the file's decode
/// index — has only the name in common with it. One implementation keyed on the
/// thing both have is what stops a line from having two definitions.
///
/// See [`Session::decode_line`] for the meaning of every argument and the
/// errors, with one difference: `array` is a name, so one this source does
/// not list as renderable is refused as [`Session::variable`] refuses it
/// (#2729). An array the source left out is refused for its cause, as a read
/// of it is: [`Error::Unsupported`] for what this build does not read, or
/// [`Error::Decode`] for damaged metadata. Any other name is
/// [`Error::NoSuchVariable`]. It is not [`Error::NoSuchMessage`], which is
/// about a position, and a name has none to report (#872).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn line_through(
    source: &dyn ArraySource,
    array: &str,
    along_dim: u32,
    selection: &Selection,
    options: &DecodeOptions,
) -> Result<Line, Error> {
    let vars = renderable_arrays(source.group());
    let var = vars
        .iter()
        .find(|v| v.name == array)
        .ok_or_else(|| no_such_array(source, array))?;
    let along = along_dim as usize;
    let region = line_selection_region(source, var, along, selection, true)?;
    // A region with every axis but one a single index comes back as
    // exactly the points on the line, in index order.
    let physical = read_physical(source, &var.name, &region)?;
    let (values, mask, stats) = pack_values(&physical, options);
    let dimension = var.dims[along].name.clone();
    let length = var.dims[along].length;
    let read = axis_coordinates(source, &dimension, length)?;
    let coordinates = read.as_deref().and_then(complete);
    let coordinates_with_gaps = read
        .filter(|_| coordinates.is_none())
        .and_then(|values| with_gaps(source, &dimension, length, values));
    Ok(Line {
        values,
        mask,
        stats,
        variable: Some(var.name.clone()),
        units: array_units(source, &var.name),
        coordinate_units: coordinates
            .as_ref()
            .and_then(|_| array_units(source, &dimension)),
        coordinate_calendar: coordinates
            .as_ref()
            .and_then(|_| array_calendar(source, &dimension)),
        coordinate_vertical: coordinates
            .as_ref()
            .and_then(|_| array_vertical(source, &dimension)),
        coordinate_not_dated: coordinates
            .as_ref()
            .and_then(|_| array_not_dated(source, &dimension)),
        coordinate_calendar_not_dated: coordinates
            .as_ref()
            .and_then(|_| array_calendar_not_dated(source, &dimension)),
        coordinate_dates: coordinates
            .as_ref()
            .and_then(|c| array_dates(source, &dimension, c)),
        coordinates,
        coordinates_with_gaps,
        dimension,
    })
}

/// One line through a combined map (#1208): line `a` combined point by point
/// with line `b` under `op` — the implementation behind
/// [`Session::decode_line_combined`], keyed by name for the reason
/// [`line_through`] is.
///
/// `a` and `b` each name an array and a [`Selection`] of it, as
/// [`line_through`] takes them. Both lines run along `along_dim`. With
/// [`ReadB::Along`] it must be the same axis, by name and length, in each
/// array; with [`ReadB::Held`] `b` is one cell and its axes are its own
/// (#1220).
///
/// `read_b` says which kind of axis the line runs along, which only the host
/// knows:
///
/// * [`ReadB::Along`], an axis of the map itself: `b` is read along it too,
///   point for point, and the line is a row or column of the combined map. A
///   host writes the clicked cell into both selections. Neither names
///   `along_dim`, as on a single line.
/// * [`ReadB::Held`], a held axis (a time or a level): `b` is the one value at
///   its own position, which `b`'s selection names on every axis of it with
///   more than one step, `along_dim` included, combined with every step of
///   `a`. That is what the map shows as Field A steps along the axis with
///   Field B where it is drawn, so the point at `a`'s own entry is the map's
///   value (#1208).
///
/// Both lines are read at full precision and combined by the rule
/// [`crate::combine_values`] applies to every cell, then packed under
/// `options`. The name, units, axis and coordinates are `a`'s: the caption
/// `A − B` is the host's to compose, as for [`Session::combine`].
///
/// # Errors
///
/// Whatever [`line_through`] reports for either line; [`Error::InvalidOption`]
/// for a held `b` whose selection leaves out an axis of more than one step,
/// `along_dim` included, or names a step past the end of one; and [`Error::Unsupported`] when two lines that are
/// both read along an axis do not run along the same one.
#[cfg(all(
    feature = "analysis",
    any(feature = "netcdf", feature = "zarr", feature = "geotiff")
))]
pub fn line_through_combined(
    source: &dyn ArraySource,
    a: (&str, &Selection),
    b: (&str, &Selection),
    along_dim: u32,
    read_b: ReadB,
    op: CombineOp,
    options: &DecodeOptions,
) -> Result<Line, Error> {
    let exact = DecodeOptions::new(Dtype::F64);
    let line_a = line_through(source, a.0, along_dim, a.1, &exact)?;
    let n = line_a.mask.len();
    let values_a = line_a.values.to_f64();
    let points_a: Vec<Option<f64>> = line_a
        .mask
        .iter()
        .zip(values_a.iter())
        .map(|(&m, &v)| (m == 1).then_some(v))
        .collect();
    // A held `b` is its one cell, read alone and checked against `b`'s own
    // axes: its along axis need not match `a`'s in name or length (#1220).
    let cells: Vec<Option<f64>> = if read_b == ReadB::Held {
        let held = cell_through(source, b.0, along_dim, b.1)?;
        points_a
            .iter()
            .map(|&value_a| crate::combine::combine_cell(value_a, held, op))
            .collect()
    } else {
        let line_b = line_through(source, b.0, along_dim, b.1, &exact)?;
        if line_a.dimension != line_b.dimension || n != line_b.mask.len() {
            return Err(Error::unsupported(format!(
                "the two lines of a combined line run along the same axis; `a` runs along \
                     {} ({}), `b` along {} ({})",
                fieldglass_core::quoted(&line_a.dimension),
                counted(n, "point"),
                fieldglass_core::quoted(&line_b.dimension),
                counted(line_b.mask.len(), "point")
            )));
        }
        let values_b = line_b.values.to_f64();
        points_a
            .iter()
            .zip(line_b.mask.iter().zip(values_b.iter()))
            .map(|(&value_a, (&m, &v))| {
                crate::combine::combine_cell(value_a, (m == 1).then_some(v), op)
            })
            .collect()
    };
    let (values, mask, stats) = pack_values(&cells, options);
    Ok(Line {
        values,
        mask,
        stats,
        ..line_a
    })
}

/// One axis of the array named `array` in `source` — the implementation behind
/// [`Session::axis_values`], keyed by name for the reason [`line_through`] is
/// (#171).
///
/// Reads the coordinate array and nothing else: labeling a cross-section's
/// axes must not decode the field.
///
/// # Errors
///
/// An array this source does not list as renderable is refused as
/// [`line_through`] refuses it: for its cause when the source left it out,
/// and otherwise [`Error::NoSuchVariable`] (#2729). [`Error::InvalidOption`]
/// for a `dim` outside its axes. A coordinate array that does not decode is
/// not an error — the axis comes back without coordinates, which is the same
/// answer as having none, because an axis a host cannot label is still an
/// axis it can draw. A
/// failure of the source reading it says nothing about the array, and is the
/// call's error (#2337, #2522): [`Error::Canceled`] under a set cancel flag,
/// [`Error::ShortRead`], [`Error::NotFetched`] for keys a store's source was
/// never given, or [`Error::Decode`] for an I/O error, so a host can fetch or
/// read again.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub fn axis_values(source: &dyn ArraySource, array: &str, dim: u32) -> Result<AxisValues, Error> {
    let vars = renderable_arrays(source.group());
    let var = vars
        .iter()
        .find(|v| v.name == array)
        .ok_or_else(|| no_such_array(source, array))?;
    let axis = var
        .dims
        .get(dim as usize)
        .ok_or(Error::invalid_option(format!(
            "{} has {}, so dim {dim} is outside them",
            fieldglass_core::quoted(&var.name),
            counted(var.dims.len(), "dimension")
        )))?;
    let read = axis_coordinates(source, &axis.name, axis.length)?;
    let coordinates = read.as_deref().and_then(complete);
    let coordinates_with_gaps = read
        .filter(|_| coordinates.is_none())
        .and_then(|values| with_gaps(source, &axis.name, axis.length, values));
    Ok(AxisValues {
        units: coordinates
            .as_ref()
            .and_then(|_| array_units(source, &axis.name)),
        calendar: coordinates
            .as_ref()
            .and_then(|_| array_calendar(source, &axis.name)),
        vertical: coordinates
            .as_ref()
            .and_then(|_| array_vertical(source, &axis.name)),
        not_dated: coordinates
            .as_ref()
            .and_then(|_| array_not_dated(source, &axis.name)),
        calendar_not_dated: coordinates
            .as_ref()
            .and_then(|_| array_calendar_not_dated(source, &axis.name)),
        dates: coordinates
            .as_ref()
            .and_then(|c| array_dates(source, &axis.name, c)),
        dimension: axis.name.clone(),
        length: axis.length,
        coordinates,
        coordinates_with_gaps,
    })
}

/// Every value of an axis, or `None` when any is missing: the all-or-nothing
/// reading behind [`AxisValues::coordinates`] and [`Line::coordinates`]. A
/// coordinate with a hole has no position to plot its point at, and a host
/// is better served falling back to indices than handed a gap to invent
/// across.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn complete(values: &[Option<f64>]) -> Option<Vec<f64>> {
    values.iter().copied().collect()
}

/// The values of an axis with gaps in it, as
/// [`AxisValues::coordinates_with_gaps`] and [`Line::coordinates_with_gaps`]
/// give them (#2535, #2559), with the
/// attributes [`axis_values`] reads for an axis with every coordinate:
/// `None` unless one value per index was read and at least one is present.
/// The caller asks only when [`complete`] found one missing.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn with_gaps(
    source: &dyn ArraySource,
    dimension: &str,
    length: u64,
    values: Vec<Option<f64>>,
) -> Option<CoordinatesWithGaps> {
    if u64::try_from(values.len()).ok() != Some(length) || !values.iter().any(Option::is_some) {
        return None;
    }
    let dates = array_dates_with_gaps(source, dimension, &values);
    let mask = values.iter().map(|v| u8::from(v.is_some())).collect();
    Some(CoordinatesWithGaps {
        values: values.into_iter().map(|v| v.unwrap_or(0.0)).collect(),
        mask,
        units: array_units(source, dimension),
        calendar: array_calendar(source, dimension),
        vertical: array_vertical(source, dimension),
        not_dated: array_not_dated(source, dimension),
        calendar_not_dated: array_calendar_not_dated(source, dimension),
        dates,
    })
}

/// The refusal for an array name `line_through` and `axis_values` do not find
/// among the renderable ones (#2729): the refusal a read of it gives for an
/// array the source left out, and otherwise [`Error::NoSuchVariable`], as
/// [`Session::variable`] refuses a name. Matched by whole name, as those
/// calls match one.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn no_such_array(source: &dyn ArraySource, array: &str) -> Error {
    match source.left_out().into_iter().find(|l| l.name == array) {
        Some(left_out) => Error::from(left_out.refusal()),
        None => Error::no_such_variable(array),
    }
}

/// The coordinate values of an axis, from the 1-D array CF names after it
/// (#172), `None` at an index with no value.
///
/// `None` unless that array exists, spans exactly this axis, and reads.
/// [`complete`] keeps it only with a value at every position, and
/// [`with_gaps`] with some (#2535).
///
/// A value that is present but not finite (`NaN`, `±inf`) is a hole too (#574).
/// It has no position to plot at either, and it would not reach the two hosts
/// alike: the Node addon's `serde_json` writes it as `null` where the browser
/// binding passes `NaN`, so a declaration saying `number[]` would be wrong in
/// one of them. Refused here, no non-finite coordinate crosses either wire.
///
/// # Errors
///
/// A failure of the source reading the array (#2337, #2522):
/// [`Error::Canceled`], [`Error::ShortRead`], [`Error::NotFetched`], or
/// [`Error::Decode`] for an I/O error. An array that does not decode
/// otherwise is `Ok(None)`, an axis without coordinates.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn axis_coordinates(
    source: &dyn ArraySource,
    dimension: &str,
    length: u64,
) -> Result<Option<Vec<Option<f64>>>, Error> {
    let Some(array) = source.array(dimension) else {
        return Ok(None);
    };
    if array.dimensions.len() != 1 || array.dimensions[0] != dimension {
        return Ok(None);
    }
    // A one-axis region, the whole axis. Spelled through `from_ref` because
    // `&[0..length]` reads to clippy as a mistyped `[0; length]`.
    let whole = 0..length;
    // As `single_value` reads it (#2772).
    let Some(values) =
        passed_over(source.read_region_physical(dimension, std::slice::from_ref(&whole)))?
    else {
        return Ok(None);
    };
    Ok(Some(
        values
            .into_iter()
            .map(|v| v.filter(|x| x.is_finite()))
            .collect(),
    ))
}

/// An array's `units`, as the container spells them, or `None` when it states
/// none (#775). An empty or all-blank `units` attribute states none either,
/// which is how [`Line::coordinate_units`] already read it.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn array_units(source: &dyn ArraySource, array: &str) -> Option<String> {
    array_text(source, array, "units")
}

/// An array's `calendar`, as the container spells it, or `None` when it
/// states none (#1033): the reading behind [`AxisValues::calendar`] and
/// [`Line::coordinate_calendar`]. Blank states none, as for
/// [`array_units`].
///
/// A number, or a list of numbers, states one too, though CF §4.4.1 makes a
/// calendar a string, so it comes through as written: each number as its
/// `f64` `Display`, so a float prints at `f64` precision (a NetCDF `float`
/// `0.1` as `0.10000000149011612`, since the model keeps only the widened
/// value) and an `int64` above 2^53 as its nearest `f64`, and a list joined
/// by `", "`, as `ncdump` joins one (#1645). It names no calendar a host
/// knows, so a host dates it on none. An empty list states none: it is
/// `None` here, and [`array_not_dated`] notes it as not text.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn array_calendar(source: &dyn ArraySource, array: &str) -> Option<String> {
    let value = attribute(&source.array(array)?.attributes, "calendar");
    if let Some(AttributeValue::Numbers(numbers)) = value {
        return (!numbers.is_empty()).then(|| spell_numbers(numbers));
    }
    array_text(source, array, "calendar")
}

/// Numbers each by their `f64` `Display` (`360`, not `360.0`; negative zero
/// as `0`), joined by `", "`.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn spell_numbers(numbers: &[f64]) -> String {
    numbers
        .iter()
        .map(|n| {
            if *n == 0.0 {
                "0".to_string()
            } else {
                n.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Why a time array's values are not dates, when its own attributes are why
/// (#1604, #1630), or when the reader lost them (#1687): the reading behind
/// [`AxisValues::not_dated`] and [`Line::coordinate_not_dated`].
///
/// A time is an array whose `units` say `since`, as every CF time unit does
/// (CF §4.4). Its `calendar` and `units` are each one string (CF §4.4.1). One
/// that is anything else names no one calendar or unit, so the host shows the
/// number, and this says what the attribute is instead: several values (a list
/// of two or more, [`AttributeValue::Opaque`] as every reader keeps one, #1570)
/// or not text (a boolean, `null`, an object, a list of one thing that is not
/// a string). A number says nothing here, as in 0.6.1;
/// [`array_calendar_not_dated`] gives its note (#1645).
/// A list of one string is that string, in a NetCDF file as in a Zarr store
/// (#1630), so it is dated and says nothing.
///
/// A `calendar` or `units` the reader could not read is no better (#1687).
/// A lost calendar is not the standard one CF reads an absent one as, and
/// what is left of one read in part may not be what the file means, so
/// either says so. A lost `units` says so on any axis, since nothing then
/// says whether it is a time. So does an absent one, when the array lost
/// attributes whose names were not read, since it may be one of them. Such a
/// note leads with the loss (`its units were not read, so it is not shown as
/// a date`), since it also lands on an axis that is no time at all.
///
/// A time with a `month_lengths` attribute is on a calendar the file defines
/// for itself (CF §4.4.5), which is not counted, so it says that when nothing
/// else is at fault (#1033).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn array_not_dated(source: &dyn ArraySource, array: &str) -> Option<String> {
    not_dated_note(source, array, false)
}

/// Each of a time array's `values` as a date on its calendar, or `None` when
/// they are not all dates (#1033): the reading behind [`AxisValues::dates`] and
/// [`Line::coordinate_dates`].
///
/// Only a time [`array_not_dated`] and [`array_calendar_not_dated`] say
/// nothing about, so no host is handed a date beside a note saying the time
/// is not one. The `units` and `calendar` are those [`array_units`] and
/// [`array_calendar`] hand the host, counted by
/// [`fieldglass_core::cf::time`].
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn array_dates(source: &dyn ArraySource, array: &str, values: &[f64]) -> Option<Vec<String>> {
    let time = array_time(source, array)?;
    // All or nothing: one value with no date leaves the axis numbers.
    values
        .iter()
        .map(|&v| time.date_time(v).map(|d| d.to_string()))
        .collect()
}

/// [`array_dates`] for values with gaps (#2535): an empty string at a gap,
/// and `None` when any value that is present has no date. The reading behind
/// [`CoordinatesWithGaps::dates`].
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn array_dates_with_gaps(
    source: &dyn ArraySource,
    array: &str,
    values: &[Option<f64>],
) -> Option<Vec<String>> {
    let time = array_time(source, array)?;
    values
        .iter()
        .map(|v| match v {
            Some(v) => time.date_time(*v).map(|d| d.to_string()),
            None => Some(String::new()),
        })
        .collect()
}

/// The CF time a time array's values count, on its calendar, or `None` when
/// they are not dated: the rules [`array_dates`] states.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn array_time(source: &dyn ArraySource, array: &str) -> Option<fieldglass_core::cf::time::CfTime> {
    use fieldglass_core::cf::time::{Calendar, CfTime};
    if array_not_dated(source, array).is_some() || array_calendar_not_dated(source, array).is_some()
    {
        return None;
    }
    let calendar = Calendar::from_attribute(array_calendar(source, array).as_deref())?;
    CfTime::parse(&array_units(source, array)?, calendar)
}

/// Why a time array's values are not dates when its `calendar` is a number or
/// a list of numbers (#1645): the reading behind
/// [`AxisValues::calendar_not_dated`] and
/// [`Line::coordinate_calendar_not_dated`].
///
/// CF §4.4.1 makes `calendar` a string, and a number names no calendar for
/// certain, so such a time is dated on none, the standard one included. The
/// note is [`array_not_dated`]'s with the number counted as not text, which
/// that one does not count, so `None` for any other `calendar`. An empty
/// list holds no number: [`array_not_dated`] notes it as not text, as it
/// does a Zarr `[]`, so this is `None` for it, as for that one.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn array_calendar_not_dated(source: &dyn ArraySource, array: &str) -> Option<String> {
    let calendar = attribute(&source.array(array)?.attributes, "calendar");
    if !matches!(calendar, Some(AttributeValue::Numbers(n)) if !n.is_empty()) {
        return None;
    }
    not_dated_note(source, array, true)
}

/// The note behind [`array_not_dated`], and with `numbers_not_text` the one
/// behind [`array_calendar_not_dated`]: a `calendar` that is numbers is then
/// [`Undatable::NotText`] rather than no note.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn not_dated_note(source: &dyn ArraySource, array: &str, numbers_not_text: bool) -> Option<String> {
    let attributes = &source.array(array)?.attributes;
    let lost = source.unread_attribute_names(array);
    let state = |name: &str| {
        let value = attribute(attributes, name);
        match &lost {
            Some(lost) if lost.read_in_part().any(|n| n == name) => Some(Undatable::ReadInPart),
            Some(lost) if lost.names().any(|n| n == name) => Some(Undatable::NotRead),
            Some(lost) if lost.unnamed() > 0 && value.is_none() => Some(Undatable::MaybeNotRead),
            _ if numbers_not_text
                && name == "calendar"
                && matches!(value, Some(AttributeValue::Numbers(_))) =>
            {
                Some(Undatable::NotText)
            }
            _ => not_one_string(value),
        }
    };
    let units = state("units");
    let is_time = attribute(attributes, "units")
        .and_then(AttributeValue::text)
        .is_some_and(|u| u.to_ascii_lowercase().contains(" since "));
    let units_lost = matches!(units, Some(Undatable::NotRead | Undatable::MaybeNotRead));
    if !is_time && !units_lost {
        return None;
    }
    // With no units to say it is a time, a calendar that may be among the
    // unnamed losses says nothing about this axis.
    let calendar = state("calendar").filter(|c| is_time || *c != Undatable::MaybeNotRead);
    let what = match (units, calendar) {
        // A calendar the file defines for itself (CF §4.4.5), with or
        // without a `calendar` naming it, is not counted, and is not the
        // standard one an absent `calendar` reads as (#1033).
        (None, None) if is_time && attribute(attributes, "month_lengths").is_some() => {
            "its calendar is one the file defines with month_lengths".to_string()
        }
        (None, None) => return None,
        (Some(u), None) => format!("its units {}", u.phrase(true)),
        (None, Some(c)) => format!("its calendar {}", c.phrase(false)),
        (Some(u), Some(c)) if u == c => format!("its units and calendar {}", u.phrase(true)),
        (Some(u), Some(c)) => format!(
            "its units {} and its calendar {}",
            u.phrase(true),
            c.phrase(false)
        ),
    };
    // Lost units leave no time to speak of, and the axis may be one placed as
    // a latitude or longitude by its name, so the note leads with the loss.
    if units_lost {
        Some(format!("{what}, so it is not shown as a date"))
    } else {
        Some(format!("not shown as a date: {what}"))
    }
}

/// Why an attribute that should be one string cannot be dated on.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Undatable {
    /// A list of two or more values.
    Several,
    /// A value that is no string: a boolean, `null`, an object.
    NotText,
    /// The reader left it out (#1687).
    NotRead,
    /// The reader kept only its first element (#1687).
    ReadInPart,
    /// Absent, from an array that lost attributes whose names were not read
    /// (#1687).
    MaybeNotRead,
}

#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
impl Undatable {
    /// The verb phrase for a plural subject (`units`, or `units and calendar`)
    /// or a singular one (`calendar`).
    fn phrase(self, plural: bool) -> &'static str {
        match (self, plural) {
            (Self::Several, false) => "holds several values",
            (Self::Several, true) => "hold several values",
            (Self::NotText, false) => "is not text",
            (Self::NotText, true) => "are not text",
            (Self::NotRead, false) => "was not read",
            (Self::NotRead, true) => "were not read",
            (Self::ReadInPart, false) => "was read only in part",
            (Self::ReadInPart, true) => "were read only in part",
            (Self::MaybeNotRead, _) => "may not have been read",
        }
    }
}

/// What `value` is when it is not one string, `None` when it is, when it is a
/// number (see [`array_not_dated`]), or when it is absent.
///
/// An [`AttributeValue::Opaque`] is the container's own rendering, and the two
/// that make one differ. NetCDF writes several strings as `"a", "b"`, each
/// quoted. Zarr writes the attribute's JSON, `["a","b"]` for a list and
/// `null`, `true` or `{..}` for the rest. A string is never Zarr's Opaque, so a
/// leading quote is NetCDF's list, and a list is several when it has a comma
/// outside its strings and nested lists.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn not_one_string(value: Option<&AttributeValue>) -> Option<Undatable> {
    match value? {
        AttributeValue::Text(_) => None,
        AttributeValue::Opaque(rendering) if lists_several(rendering) => Some(Undatable::Several),
        // An empty list is no number, but nothing, which the 0.6.1 doc
        // already notes as not text. netCDF-C writes one as a zero-length
        // numeric attribute, and `array_calendar` hands the host no calendar
        // for it, which a host reads as standard (#1645).
        AttributeValue::Numbers(numbers) if numbers.is_empty() => Some(Undatable::NotText),
        // A number is no note here: `array_calendar` hands the host the
        // number, and `array_calendar_not_dated` gives its note (#1645).
        AttributeValue::Numbers(_) => None,
        _ => Some(Undatable::NotText),
    }
}

/// Whether an [`AttributeValue::Opaque`] rendering lists two or more values:
/// quoted strings (NetCDF), or a JSON array with a comma at its own level.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn lists_several(rendering: &str) -> bool {
    let rendering = rendering.trim_start();
    if rendering.starts_with('"') {
        return true;
    }
    if !rendering.starts_with('[') {
        return false;
    }
    let (mut depth, mut in_string, mut escaped) = (0u32, false, false);
    for c in rendering.chars() {
        match (in_string, c) {
            (true, _) if escaped => escaped = false,
            (true, '\\') => escaped = true,
            (true, '"') => in_string = false,
            (true, _) => {}
            (false, '"') => in_string = true,
            (false, '[' | '{') => depth += 1,
            (false, ']' | '}') => depth = depth.saturating_sub(1),
            (false, ',') if depth == 1 => return true,
            (false, _) => {}
        }
    }
    false
}

/// One text attribute of an array, `None` when it is absent, not text, or
/// blank.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn array_text(source: &dyn ArraySource, array: &str, name: &str) -> Option<String> {
    source
        .array(array)
        .and_then(|d| attribute(&d.attributes, name))
        .and_then(AttributeValue::text)
        .filter(|u| !u.trim().is_empty())
        .map(str::to_string)
}

/// Whether an array is a vertical coordinate, and which way its values
/// increase, by CF §4.3 (#1043): the reading behind [`AxisValues::vertical`]
/// and [`Line::coordinate_vertical`].
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn array_vertical(source: &dyn ArraySource, array: &str) -> Option<crate::api::Vertical> {
    let array = source.array(array)?;
    let mut vertical = crate::api::Vertical::from(fieldglass_core::cf::vertical_axis(array)?);
    vertical.pascals = fieldglass_core::cf::is_pressure_in_pascals(array);
    Some(vertical)
}

/// The last part of a path-qualified name, which [`PlacementNotes::may_skip`]
/// compares so a group's spelling does not hide an array.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn leaf(name: &str) -> &str {
    name.rsplit_once('/').map_or(name, |(_, leaf)| leaf)
}

/// The attributes that can say which horizontal axis a coordinate is, ahead
/// of its name ([`fieldglass_core::cf::detect_axis`]).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
const PLACING_ATTRIBUTES: [&str; 3] = ["axis", "standard_name", "units"];

/// What the variable list says about where each variable's default slice is
/// placed: [`VariableInfo::placed_by_name`] and [`VariableInfo::not_placed`].
///
/// The slice the variable opens on, `y` down and `x` across, is placed at
/// most once, and only when a 1-D axis it is placed by holds values no
/// latitude or longitude can (#1727): a listing of a file whose coordinates
/// are degrees reads its 1-D axes and places nothing. Each 1-D coordinate is
/// read once per listing, however many variables share it, and a slice a
/// 2-D pair spans reads neither array of the pair, since the pair, not the
/// 1-D axes, decides where it sits.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
struct PlacementNotes<'s> {
    source: &'s dyn ArraySource,
    /// Each 1-D coordinate's lowest and highest value when they are no
    /// degrees, by name, as read so far in this listing, or the words of
    /// the source's failure to read it (#2575). A failure is kept like an
    /// answer, so every variable on the coordinate says the same of it.
    ranges: std::cell::RefCell<HashMap<String, Result<Option<ValueRange>, String>>>,
    /// The arrays a read cannot decode ([`ArraySource::undecodable`]), by
    /// name, which placement takes as absent (#1855), as [`Arrays`] does.
    /// Empty, and so allocating nothing, for most sources.
    undecodable: std::collections::HashSet<&'s str>,
    /// The last part of each name in `undecodable`, which
    /// [`Self::may_skip`] compares.
    undecodable_leaves: std::collections::HashSet<&'s str>,
    /// Every array's 2-D coordinate pair, by name, read from the tree once
    /// when a variable first asks (#2495): asked one variable at a time,
    /// each would read the whole tree.
    pairs: std::cell::OnceCell<HashMap<String, CurvilinearPair>>,
    /// The placements of this listing, made when a variable first asks
    /// (#2504): each [`slice_placement_with_absent`] or
    /// [`fieldglass_core::cf::coordinate_plane`] call on its own reads the
    /// whole tree.
    placer: std::cell::OnceCell<fieldglass_core::cf::Placer<'s>>,
}

#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
impl<'s> PlacementNotes<'s> {
    /// `undecodable` is what `source` names undecodable, asked once by the
    /// listing.
    fn new(source: &'s dyn ArraySource, undecodable: &'s [fieldglass_core::LeftOut]) -> Self {
        Self {
            source,
            ranges: std::cell::RefCell::new(HashMap::new()),
            undecodable_leaves: undecodable.iter().map(|l| leaf(&l.name)).collect(),
            undecodable: undecodable.iter().map(|l| l.name.as_str()).collect(),
            pairs: std::cell::OnceCell::new(),
            placer: std::cell::OnceCell::new(),
        }
    }

    /// The listing's [`fieldglass_core::cf::Placer`], made on first use.
    fn placer(&self) -> &fieldglass_core::cf::Placer<'s> {
        self.placer
            .get_or_init(|| fieldglass_core::cf::Placer::new(self.source))
    }

    /// The 2-D coordinate pair `array` names, as [`curvilinear_pair`]
    /// answers.
    fn pair(&self, array: &str) -> Option<CurvilinearPair> {
        self.pairs
            .get_or_init(|| curvilinear_pairs(self.source.group()))
            .get(array)
            .cloned()
    }

    /// Whether placing the slice of `var` on `(y, x)` may ask about an array
    /// named undecodable: one named as its `y` or `x` axis, in its
    /// `coordinates` attribute, or as WRF's `XLAT` or `XLONG`, compared by
    /// the last part of the name so a group's spelling does not hide one.
    /// Those are every coordinate placement reads, so a variable this
    /// answers `false` for is placed as if nothing were undecodable, and the
    /// listing places it only for its 1-D axes' values, as before (#1855).
    /// `false` without a look when nothing is undecodable.
    fn may_skip(&self, var: &RenderableArray, y: usize, x: usize) -> bool {
        if self.undecodable.is_empty() {
            return false;
        }
        let mut own: Vec<&str> = [y, x]
            .iter()
            .filter_map(|&d| var.dims.get(d))
            .map(|d| leaf(&d.name))
            .chain(["XLAT", "XLONG"])
            .collect();
        let named = self
            .source
            .array(&var.name)
            .and_then(|a| attribute(&a.attributes, "coordinates"))
            .and_then(AttributeValue::text);
        if let Some(named) = named {
            own.extend(named.split_whitespace().map(leaf));
        }
        own.iter().any(|o| self.undecodable_leaves.contains(o))
    }

    /// [`VariableInfo::placed_by_name`] and [`VariableInfo::not_placed`] for
    /// the slice of `var` on `(y, x)`, with each coordinate whose read the
    /// source failed put in `not_read` (#2575).
    fn of(
        &self,
        var: &RenderableArray,
        y: usize,
        x: usize,
        not_read: &mut NotesNotRead,
    ) -> (Option<String>, Option<String>) {
        // A coordinate that does not decode holds no values to name. One the
        // source failed to read is named in `not_read`, since its values may
        // be what a note would have named (#2575).
        let unread = std::cell::RefCell::new(NotesNotRead::default());
        let Ok(past) =
            axes_past_any_degree(self.source, var, y, x, &|a| self.pair(a), &|name, kind| {
                let mut ranges = self.ranges.borrow_mut();
                let range = ranges.entry(name.to_string()).or_insert_with(|| {
                    match self.placer().coordinate_plane(name) {
                        Ok(v) => Ok(values_out_of_range(kind, &v)),
                        Err(e) if e.is_source_failure() => Err(e.to_string()),
                        Err(_) => Ok(None),
                    }
                });
                Ok::<_, std::convert::Infallible>(match range {
                    Ok(range) => *range,
                    Err(why) => {
                        unread.borrow_mut().add(Some(name), why);
                        None
                    }
                })
            });
        not_read.extend(unread.into_inner());
        // The slice placed as a session places it, at most once: when one of
        // its own coordinates is named undecodable, so `skipped` gathers each
        // coordinate placement went without for that reason (#1855), and
        // otherwise only once an axis holds no degrees. Each name `absent`
        // answers `true` for is one the placement did not read. A source
        // that names nothing undecodable costs nothing more.
        let skipped = std::cell::RefCell::new(Vec::<String>::new());
        let placement_unread = std::cell::Cell::new(None::<String>);
        let unplaced = std::cell::OnceCell::new();
        let unplaced = || {
            *unplaced.get_or_init(|| {
                let absent = |name: &str| {
                    let hit = self.undecodable.contains(name);
                    let mut seen = skipped.borrow_mut();
                    if hit && !seen.iter().any(|s| s == name) {
                        seen.push(name.to_owned());
                    }
                    hit
                };
                // Any failure to place is unplaced. One of the source's own
                // is named too, as nothing can be said of where the slice
                // sits (#2575).
                match self
                    .placer()
                    .slice_placement_with_absent(&var.name, y, x, absent)
                {
                    Ok(p) => matches!(p.geometry, GridGeometry::Unsupported { .. }),
                    Err(e) => {
                        if e.is_source_failure() {
                            placement_unread.set(Some(e.to_string()));
                        }
                        true
                    }
                }
            })
        };
        if self.may_skip(var, y, x) {
            unplaced();
        }
        // Placed only once an axis holds no degrees: the values are the
        // reason only when nothing ahead of the 1-D axes, such as a WRF
        // domain, placed the slice instead. A latitude that says it is one
        // is refused outright since #1305, which is the same reason.
        let refused: Vec<&PastAnyDegree> = if !past.is_empty() && unplaced() {
            past.iter().collect()
        } else {
            Vec::new()
        };
        if let Some(why) = placement_unread.take() {
            not_read.add(None, &why);
        }
        let (by_name, told) = placed_by_name(self.source, var, &refused, &|a| self.pair(a));
        let not_placed: Vec<String> = refused
            .iter()
            .filter(|p| !told.contains(&p.name.as_str()))
            .map(|p| {
                let (low, high, beyond) = p.values();
                format!(
                    "{} holds {} from {low} to {high}, {beyond}, so the field is not placed \
                     on the map by it",
                    fieldglass_core::quoted(&p.name),
                    p.kind_plural(),
                )
            })
            .chain(skipped.take().into_iter().map(|name| {
                format!(
                    "{name} cannot be decoded, so the field is not placed on the map by it",
                    name = fieldglass_core::quoted(&name)
                )
            }))
            .collect();
        (
            by_name,
            (!not_placed.is_empty()).then(|| not_placed.join("; ")),
        )
    }
}

/// What [`VariableInfo::notes_not_read`] says of one variable (#2575): each
/// coordinate a note reads that the source failed to give, once, in the
/// order met, with the failure's words. `None` for the slice's placement,
/// which names no one coordinate.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
#[derive(Default)]
pub(crate) struct NotesNotRead(Vec<(Option<String>, String)>);

#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
impl NotesNotRead {
    /// `name` was not read, because of `why`. The first failure of a name
    /// is the one kept. The placement's is not kept when a coordinate
    /// already failed in the same words: placing the slice read that
    /// coordinate again, and the clause would say it twice.
    pub(crate) fn add(&mut self, name: Option<&str>, why: &str) {
        let told = self
            .0
            .iter()
            .any(|(n, w)| n.as_deref() == name || (name.is_none() && w == why));
        if !told {
            self.0.push((name.map(str::to_owned), why.to_owned()));
        }
    }

    /// Every failure of `other`, as [`Self::add`] takes them.
    fn extend(&mut self, other: Self) {
        for (name, why) in other.0 {
            self.add(name.as_deref(), &why);
        }
    }

    /// The note, or `None` when every read was given.
    fn note(self) -> Option<String> {
        let clauses: Vec<String> = self
            .0
            .into_iter()
            .map(|(name, why)| match name {
                Some(name) => format!(
                    "{} was not read, so a note about it may be missing: {why}",
                    fieldglass_core::quoted(&name)
                ),
                None => format!(
                    "the field's placement was not worked out, so a note about it may be \
                     missing: {why}"
                ),
            })
            .collect();
        (!clauses.is_empty()).then(|| clauses.join("; "))
    }
}

/// A 1-D axis whose values no latitude or longitude can hold, read where
/// placement reads it (#1719): its coordinate, what it is read as, and its
/// lowest and highest value.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub(crate) struct PastAnyDegree {
    pub(crate) name: String,
    pub(crate) kind: AxisKind,
    low: f64,
    high: f64,
}

#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
impl PastAnyDegree {
    /// `latitudes` or `longitudes`.
    pub(crate) fn kind_plural(&self) -> &'static str {
        match self.kind {
            AxisKind::Latitude => "latitudes",
            AxisKind::Longitude => "longitudes",
        }
    }

    /// The lowest and highest value, printed, and what they run past: the
    /// words every note about these values uses.
    ///
    /// Each number is printed in as few digits as still show the rule
    /// broken (#1727): six significant digits, or more when six would round
    /// a longitude of 720.0000001 to the 720 it is said to be past.
    pub(crate) fn values(&self) -> (String, String, &'static str) {
        let (low, high) = (self.low, self.high);
        let (beyond, broken): (&str, fn(f64, f64) -> bool) = match self.kind {
            AxisKind::Latitude => ("past the poles", |lo, hi| {
                values_out_of_range(AxisKind::Latitude, &[lo, hi]).is_some()
            }),
            AxisKind::Longitude if high - low > LONGITUDE_TURNS => {
                ("more than twice around the globe", |lo, hi| {
                    hi - lo > LONGITUDE_TURNS
                })
            }
            AxisKind::Longitude => ("more than twice around the globe from 0", |lo, hi| {
                values_out_of_range(AxisKind::Longitude, &[lo, hi]).is_some()
            }),
        };
        let printed = (6..=17)
            .map(|digits| (short_number(low, digits), short_number(high, digits)))
            .find(|(lo, hi)| match (lo.parse::<f64>(), hi.parse::<f64>()) {
                (Ok(lo), Ok(hi)) => broken(lo, hi),
                _ => false,
            });
        let (low, high) = printed.unwrap_or_else(|| (low.to_string(), high.to_string()));
        (low, high, beyond)
    }
}

/// A coordinate's lowest and highest value.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
type ValueRange = (f64, f64);

/// The 2-D coordinate pair an array names, as [`curvilinear_pair`] answers.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub(crate) type PairOf<'p> = dyn Fn(&str) -> Option<CurvilinearPair> + 'p;

/// How [`axes_past_any_degree`] reads a coordinate's range: `None` for one
/// it names nothing for, or the error that fails it.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
type RangeRead<'r, E> = dyn Fn(&str, AxisKind) -> Result<Option<ValueRange>, E> + 'r;

/// How far a 1-D longitude axis may run, first value to last: twice around
/// the globe, as `fieldglass_core::cf::values_out_of_range` reads it.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
const LONGITUDE_TURNS: f64 = 720.0;

/// The 1-D axes of the slice of `var` on `(y, x)` whose values no latitude or
/// longitude can hold, when they are the axes placement reads it by (#1719),
/// each read through `range`.
///
/// Placement reads 1-D axes only when nothing ahead of them applies and only
/// in one arrangement, so none is named:
///
/// - when a 2-D coordinate pair spans the two axes, since the pair decides;
/// - when the variable names a projected `grid_mapping`, whose `x` and `y`
///   are meters, not degrees refused;
/// - unless the `y` axis's coordinate reads as a latitude and the `x` axis's
///   as a longitude. A slice of time against latitude, or a pair transposed,
///   is not placed whatever its values, so they are not the reason (#1727).
///
/// The WRF domain placement checks before the 1-D axes is not ruled out
/// here; a caller that says the values are why the slice is not placed
/// places it to see.
///
/// `pair` answers what [`curvilinear_pair`] does for an array of `source`,
/// so a listing asking of every variable reads the tree once (#2495).
///
/// # Errors
///
/// The first error `range` returns: a cancel, for a caller that reads the
/// values under one (#2337). A caller whose `range` cannot fail says so with
/// [`std::convert::Infallible`].
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub(crate) fn axes_past_any_degree<E>(
    source: &dyn ArraySource,
    var: &RenderableArray,
    y: usize,
    x: usize,
    pair: &PairOf<'_>,
    range: &RangeRead<'_, E>,
) -> Result<Vec<PastAnyDegree>, E> {
    let (Some(y_axis), Some(x_axis)) = (var.dims.get(y), var.dims.get(x)) else {
        return Ok(Vec::new());
    };
    if y == x {
        return Ok(Vec::new());
    }
    // The axis's own 1-D coordinate, read as `want`. Its dimension is named
    // without the group path its array carries.
    let coordinate = |axis: &fieldglass_core::array::Dimension, want: AxisKind| {
        let own = axis.name.rsplit('/').next().unwrap_or(&axis.name);
        source
            .array(&axis.name)
            .filter(|c| c.dimensions.len() == 1 && c.dimensions[0] == own)
            .is_some_and(|c| fieldglass_core::cf::detect_axis(c) == Some(want))
    };
    if !coordinate(y_axis, AxisKind::Latitude) || !coordinate(x_axis, AxisKind::Longitude) {
        return Ok(Vec::new());
    }
    let mapping = source
        .array(&var.name)
        .and_then(|a| attribute(&a.attributes, "grid_mapping"))
        .and_then(AttributeValue::text)
        .and_then(|name| {
            // Looked up in the variable's own group, as placement does.
            let qualified = match var.name.rsplit_once('/') {
                Some((home, _)) => format!("{home}/{name}"),
                None => name.to_string(),
            };
            source.array(&qualified)
        });
    if mapping.is_some_and(|m| {
        fieldglass_core::cf::classify_grid_mapping(&m.attributes)
            != fieldglass_core::cf::CfMapping::LatLon
    }) {
        return Ok(Vec::new());
    }
    if pair(&var.name).is_some_and(|pair| pair.y_dim == y_axis.name && pair.x_dim == x_axis.name) {
        return Ok(Vec::new());
    }
    let mut past = Vec::new();
    for (axis, kind) in [(y_axis, AxisKind::Latitude), (x_axis, AxisKind::Longitude)] {
        if let Some((low, high)) = range(&axis.name, kind)? {
            past.push(PastAnyDegree {
                name: axis.name.clone(),
                kind,
                low,
                high,
            });
        }
    }
    Ok(past)
}

/// Which of `var`'s coordinates are read as latitude or longitude from their
/// names alone because the reader lost the attributes that would have said
/// otherwise, or `None` (#1687): the reading behind
/// [`VariableInfo::placed_by_name`]. Beside it, the coordinates whose clause
/// says their values are why the slice is not placed.
///
/// The coordinates are the 1-D array of each of its axes and the 2-D pair
/// its `coordinates` attribute names. One is named when
/// [`axis_by_name_alone`] reads it and it lost an `axis`, `standard_name` or
/// `units`, left out or read in part, or lost attributes whose names were not
/// read while one of those three is absent.
///
/// A 1-D axis's clause also says when its values are no degrees and the
/// slice the variable opens on is not placed because of them (#1719): when
/// it is one of `refused`.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn placed_by_name<'r>(
    source: &dyn ArraySource,
    var: &RenderableArray,
    refused: &[&'r PastAnyDegree],
    pair: &PairOf<'_>,
) -> (Option<String>, Vec<&'r str>) {
    let mut notes: Vec<String> = Vec::new();
    let mut told = Vec::new();
    for d in &var.dims {
        let name = d.name.as_str();
        let one_d = source
            .array(name)
            .is_some_and(|a| a.dimensions.len() == 1 && a.dimensions[0] == name);
        if !one_d {
            continue;
        }
        let past = refused.iter().copied().find(|p| p.name == name);
        if let Some((note, values)) = placed_by_name_note(source, name, past) {
            if let (Some(past), true) = (past, values) {
                told.push(past.name.as_str());
            }
            notes.push(note);
        }
    }
    // The 2-D pair is resolved only when one of the arrays the variable's
    // `coordinates` attribute names lost attributes: the first resolution
    // reads the whole tree, which every listing would otherwise pay for.
    if coordinates_lost_attributes(source, &var.name)
        && let Some(pair) = pair(&var.name)
    {
        for name in [&pair.lat, &pair.lon] {
            if let Some((note, _)) = placed_by_name_note(source, name, None) {
                notes.push(note);
            }
        }
    }
    ((!notes.is_empty()).then(|| notes.join("; ")), told)
}

/// Whether any array `var`'s `coordinates` attribute names, as written or
/// under `var`'s own group, lost attributes.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn coordinates_lost_attributes(source: &dyn ArraySource, var: &str) -> bool {
    let Some(coordinates) = source
        .array(var)
        .and_then(|a| attribute(&a.attributes, "coordinates"))
        .and_then(AttributeValue::text)
    else {
        return false;
    };
    let group = var.rsplit_once('/').map(|(group, _)| group);
    coordinates.split_whitespace().any(|name| {
        source.unread_attribute_names(name).is_some()
            || group.is_some_and(|g| {
                source
                    .unread_attribute_names(&format!("{g}/{name}"))
                    .is_some()
            })
    })
}

/// The clause [`placed_by_name`] gives for one coordinate, or `None`, and
/// whether it says the coordinate's values are why the slice is not placed.
///
/// With `past`, the coordinate's values are no latitude or longitude and the
/// slice is not placed because of them, and the clause says so (#1719).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn placed_by_name_note(
    source: &dyn ArraySource,
    name: &str,
    past: Option<&PastAnyDegree>,
) -> Option<(String, bool)> {
    // The reader's record first: it is `None`, and costs nothing, for an
    // array that lost nothing.
    let lost = source.unread_attribute_names(name)?;
    let array = source.array(name)?;
    let kind = axis_by_name_alone(array)?;
    let named: Vec<&str> = PLACING_ATTRIBUTES
        .into_iter()
        .filter(|p| lost.names().any(|n| n == *p))
        .collect();
    let absent = PLACING_ATTRIBUTES
        .iter()
        .any(|p| attribute(&array.attributes, p).is_none());
    let why = match named.as_slice() {
        [] if lost.unnamed() > 0 && absent => "some of its attributes were not read".into(),
        [] => return None,
        [one] => format!(
            "its attribute {one} was not read",
            one = fieldglass_core::quoted(one)
        ),
        several => {
            let quoted: Vec<String> = several.iter().map(|n| fieldglass_core::quoted(n)).collect();
            format!("its attributes {} were not read", quoted.join(", "))
        }
    };
    let past = past.filter(|p| p.kind == kind);
    let told = past.is_some();
    let past = past.map_or_else(String::new, |p| {
        let (low, high, beyond) = p.values();
        format!(
            ", and its values run from {low} to {high}, {beyond}, so the field is not \
                 placed on the map by it"
        )
    });
    let kind = match kind {
        AxisKind::Latitude => "latitude",
        AxisKind::Longitude => "longitude",
    };
    Some((
        format!(
            "{name} is read as {kind} from its name alone: {why}{past}",
            name = fieldglass_core::quoted(name)
        ),
        told,
    ))
}

/// `v` in at most `digits` significant digits, in exponent form outside 1e-4
/// to 1e6, so a coordinate stored as `1e308` reads as `1e308` rather than as
/// 309 digits (#1719). A zero is `0`, never `-0` (#1727).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn short_number(v: f64, digits: usize) -> String {
    fn trimmed(digits: &str) -> &str {
        if digits.contains('.') {
            digits.trim_end_matches('0').trim_end_matches('.')
        } else {
            digits
        }
    }
    let precision = digits.saturating_sub(1);
    // Rounded first, so the exponent is the rounded value's: 999999.7 is 1e6.
    let sci = format!("{v:.precision$e}");
    let Some((mantissa, exponent)) = sci.split_once('e') else {
        return sci;
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let printed = if (-4..6).contains(&exponent) {
        let decimals =
            usize::try_from(i32::try_from(precision).unwrap_or(16) - exponent).unwrap_or(0);
        trimmed(&format!("{v:.decimals$}")).to_string()
    } else {
        format!("{}e{exponent}", trimmed(mantissa))
    };
    match printed.strip_prefix('-') {
        Some(rest) if rest.trim_start_matches(['0', '.']).is_empty() => rest.to_string(),
        _ => printed,
    }
}

/// One 2-D plane of an array, in physical units ([`physical_region`]), as
/// `nj` rows (along `y`) of `ni` values (along `x`).
///
/// Read as one region — the full extent of the two horizontal axes, one index
/// of every other — so a container that fetches by chunk fetches only the
/// chunks the plane covers, and a NetCDF variable reads only the plane (#939).
/// The region and the transpose of an array whose `x` axis precedes its `y` are
/// `fieldglass_core::cf::read_plane`'s, the one implementation the NetCDF
/// reader's own plane read shares.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn read_plane_physical(
    source: &dyn ArraySource,
    var: &fieldglass_core::cf::RenderableArray,
    y: usize,
    x: usize,
    fixed: &[usize],
) -> Result<Vec<Option<f64>>, Error> {
    let shape: Vec<u64> = var.dims.iter().map(|d| d.length).collect();
    Ok(fieldglass_core::cf::read_plane(
        &shape,
        y,
        x,
        fixed,
        |region| physical_region(source, &var.name, region),
    )?)
}

/// One region of `array` in physical units, as
/// [`ArraySource::read_region_physical`] reads it: for NetCDF and Zarr the
/// rule [`ArraySource::unpacking`] gives, applied once, and for a GeoTIFF
/// each band's own rule and the image's mask and alpha as well, which no
/// rule carries (#1980).
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn physical_region(
    source: &dyn ArraySource,
    array: &str,
    region: &[std::ops::Range<u64>],
) -> Result<Vec<Option<f64>>, fieldglass_core::FieldglassError> {
    source.read_region_physical(array, region)
}

/// [`physical_region`], in this crate's error.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn read_physical(
    source: &dyn ArraySource,
    array: &str,
    region: &[std::ops::Range<u64>],
) -> Result<Vec<Option<f64>>, Error> {
    Ok(physical_region(source, array, region)?)
}

/// A read whose refusal the caller passes over: `Some` for what it read,
/// `None` for a refusal, which the caller answers without, as a coordinate
/// that does not decode is answered as none.
///
/// A failure of the source is no refusal of what was read, and is passed up
/// ([`source_failed`]): a cancel, so a canceled call fails as canceled rather
/// than answer with something missing (#2324, #2337), and a short read, keys
/// the source was never given, or an I/O error, so the host can fetch or read
/// again rather than be told the file holds nothing there (#2522).
#[cfg(any(
    feature = "grib2",
    feature = "netcdf",
    feature = "zarr",
    feature = "geotiff"
))]
fn passed_over<T, E: Into<Error>>(read: Result<T, E>) -> Result<Option<T>, Error> {
    match read.map_err(Into::into) {
        Ok(found) => Ok(Some(found)),
        Err(e) if source_failed(&e) => Err(e),
        Err(_) => Ok(None),
    }
}

/// Whether `e` is the source failing rather than the file
/// ([`FieldglassError::is_source_failure`](fieldglass_core::FieldglassError::is_source_failure)),
/// in this crate's error: [`Error::ShortRead`], [`Error::NotFetched`],
/// [`Error::Canceled`], or an [`Error::Decode`] whose cause is an I/O error,
/// which has no code of its own.
#[cfg(any(
    feature = "grib2",
    feature = "netcdf",
    feature = "zarr",
    feature = "geotiff"
))]
fn source_failed(e: &Error) -> bool {
    match e {
        Error::ShortRead { .. } | Error::NotFetched { .. } | Error::Canceled => true,
        Error::Decode { cause, .. } => cause
            .get()
            .is_some_and(fieldglass_core::FieldglassError::is_source_failure),
        _ => false,
    }
}

impl Session {
    /// Open a container from its bytes.
    ///
    /// The format is detected from the bytes, never from a name: ADR-0005 hands
    /// the host's fetched buffer straight in, and a range-fetched GRIB message
    /// has no filename to guess from.
    ///
    /// A ZIP archive is read as a zipped Zarr store (`.zarr.zip`, #2066),
    /// behind the `zarr` feature, and the session is then a Zarr store's:
    /// [`SourceFormat::Zarr`], addressed by variables. The store may sit at
    /// the archive's root, as zarr-python's `ZipStore` writes it, or in one
    /// folder, as zipping a `.zarr` folder leaves it.
    ///
    /// A GRIB or BUFR message found after bytes that are not bulletin
    /// framing names the format, as a repair, and [`Session::findings`]
    /// names the bytes read past (#2245). The reader then reads the file
    /// from that message (#2265), so a broken section 0 among those bytes is
    /// skipped with the rest. A GRIB2 session also lists them in its
    /// reader's own finding for bytes outside any message.
    pub fn open(bytes: Vec<u8>) -> Result<Self, Error> {
        let detection = fieldglass_core::detection_from_bytes(&bytes);
        Self::from_detected(detection, Box::new(bytes))
    }

    /// The reader a detected format asks for, over a source, and what
    /// detection read past to find it.
    ///
    /// A GRIB or BUFR reader scans from where detection found the message,
    /// when it read past other bytes to find it (#2265), so the two agree
    /// about those bytes: a `GRIB` or `BUFR` among them that the repair
    /// stepped over is not read as a message.
    ///
    /// Shared by [`Session::open`] and [`Session::open_source`], so the two
    /// build the same readers and a build without an edition refuses it in the
    /// same words whichever way the file came in.
    // A build with no ranged reader (Zarr alone) refuses every format here, so
    // the source goes unread and the arm after the match is never reached.
    #[cfg_attr(
        not(any(
            feature = "grib1",
            feature = "grib2",
            feature = "netcdf",
            feature = "geotiff",
            feature = "bufr"
        )),
        allow(unused_variables, unreachable_code)
    )]
    fn from_detected(detection: fieldglass_core::Detection, source: Bytes) -> Result<Self, Error> {
        let reader = match detection.format() {
            #[cfg(feature = "grib1")]
            CoreFormat::Grib1 => Reader::Grib1(Box::new(
                fieldglass_grib1::Grib1Reader::from_source_starting_at(
                    source,
                    scan_start(&detection, CoreFormat::Grib1),
                )?,
            )),
            #[cfg(not(feature = "grib1"))]
            CoreFormat::Grib1 => {
                return Err(Error::UnsupportedFormat {
                    detail: "GRIB1; this build was compiled without the `grib1` feature"
                        .to_string(),
                });
            }
            #[cfg(feature = "grib2")]
            CoreFormat::Grib2 => Reader::Grib2(Box::new(
                fieldglass_grib2::Grib2Reader::from_source_starting_at(
                    source,
                    scan_start(&detection, CoreFormat::Grib2),
                )?,
            )),
            #[cfg(not(feature = "grib2"))]
            CoreFormat::Grib2 => {
                return Err(Error::UnsupportedFormat {
                    detail: "GRIB2; this build was compiled without the `grib2` feature"
                        .to_string(),
                });
            }
            // The view is resolved here, so a variable list costs one walk per
            // file rather than one per question.
            #[cfg(feature = "netcdf")]
            CoreFormat::NetCdf => Reader::Arrays(Box::new(Arrays::new(
                Box::new(fieldglass_netcdf::NetcdfArrays::open(
                    fieldglass_netcdf::NetcdfReader::from_source(source)?,
                )?),
                SourceFormat::NetCdf,
            ))),
            #[cfg(not(feature = "netcdf"))]
            CoreFormat::NetCdf => {
                return Err(Error::UnsupportedFormat {
                    detail: "NetCDF; this build was compiled without the `netcdf` feature"
                        .to_string(),
                });
            }
            // Each image an array on (band, y, x), resolved here as a NetCDF
            // file's variables are (#1980).
            #[cfg(feature = "geotiff")]
            CoreFormat::GeoTiff => {
                let arrays = fieldglass_geotiff::GeoTiffArrays::open(source)?;
                Reader::Arrays(Box::new(Arrays::new(
                    Box::new(arrays),
                    SourceFormat::GeoTiff,
                )))
            }
            #[cfg(not(feature = "geotiff"))]
            CoreFormat::GeoTiff => {
                return Err(Error::UnsupportedFormat {
                    detail: "TIFF; this build was compiled without the `geotiff` feature"
                        .to_string(),
                });
            }
            // Every message listed from sections 0 to 3 here; the data is
            // read when a report or the points ask for it (#1997).
            #[cfg(feature = "bufr")]
            CoreFormat::Bufr => Reader::Bufr(Box::new(
                fieldglass_bufr::BufrReader::from_source_starting_at(
                    source,
                    scan_start(&detection, CoreFormat::Bufr),
                )?,
            )),
            #[cfg(not(feature = "bufr"))]
            CoreFormat::Bufr => {
                return Err(Error::UnsupportedFormat {
                    detail: "BUFR; this build was compiled without the `bufr` feature".to_string(),
                });
            }
            // A Zarr store zipped into one file (#2066), read entry by entry
            // through the archive's central directory. A store zipped inside
            // its folder names a root array after the folder, as a directory
            // host names it after the directory (#1468).
            #[cfg(feature = "zarr")]
            CoreFormat::Zip => {
                let objects = fieldglass_zarr::ZipObjects::new(source)?;
                let root_name = objects.root_folder().unwrap_or_default().to_string();
                let store =
                    session_store(fieldglass_zarr::ZarrStore::open_named(objects, &root_name)?);
                Reader::Arrays(Box::new(Arrays::new(Box::new(store), SourceFormat::Zarr)))
            }
            #[cfg(not(feature = "zarr"))]
            CoreFormat::Zip => {
                return Err(Error::UnsupportedFormat {
                    detail: "a ZIP archive, which this build reads only as a zipped Zarr \
                             store, and it was compiled without the `zarr` feature"
                        .to_string(),
                });
            }
            CoreFormat::Unknown => {
                return Err(Error::UnsupportedFormat {
                    detail: no_container(&detection),
                });
            }
            // `Format` is `#[non_exhaustive]`: a format core learns to detect
            // before this crate opens it is still named in the refusal.
            other => {
                return Err(Error::UnsupportedFormat {
                    detail: format!("{}; this build has no reader for it", format_words(other)),
                });
            }
        };
        Ok(Self {
            reader,
            reduced_hover: ReducedHover::default(),
            #[cfg(feature = "grib2")]
            grids: unstructured::UnstructuredGrids::default(),
            detected: detection.into_findings(),
        })
    }

    /// Open a file from a source the host reads through, rather than from a
    /// buffer it has all of (#709, #950).
    ///
    /// [`Session::open`] takes the whole file. That is the right shape when the
    /// host has it — and the wrong one for the work ADR-0005 exists for: a file
    /// too large to hold (#114), an archive reached over HTTP range requests
    /// (#247), an object in a bucket (#252). Those hosts have a
    /// [`ByteSource`], and until now reaching a reader with one meant going
    /// around this crate to `Grib1Reader::from_source` — the host divergence
    /// [ADR-0006] exists to prevent.
    ///
    /// The format is detected from the first eight bytes, which is all
    /// [`detect_from_bytes`](fieldglass_core::detect_from_bytes) needs to
    /// tell a GRIB edition or a classic NetCDF file; an HDF5 signature after a userblock is looked for at the few
    /// offsets it may sit at. Only when none of those match are the first
    /// [`DETECT_WINDOW`](fieldglass_core::DETECT_WINDOW) bytes read, for a
    /// GRIB or BUFR message behind a bulletin heading or other bytes, and then
    /// four bytes where each section 0 after other bytes says its message ends. The
    /// first that ends on `7777` names the format, as a repair, which
    /// [`Session::findings`] names (#2245), and the reader reads from that
    /// message, as [`Session::open`]'s does (#2265). Opening costs those
    /// small reads and not the file.
    ///
    /// # Files, not stores
    ///
    /// A GRIB file of either edition, or a NetCDF file, classic or NetCDF-4.
    /// A NetCDF file is read by range like a GRIB one (#950). Opening reads a
    /// classic file's header, or an HDF5 file's superblock and then its
    /// metadata, because the session resolves the variable list once, at open.
    /// After that each slice reads only its own runs or chunks. A GeoTIFF or
    /// plain TIFF file, behind the `geotiff` feature (#1980), is read the same
    /// way: opening reads its image directories and GeoKeys, and a slice
    /// fetches only the strips or tiles it touches.
    ///
    /// Have the source answer [`ByteSource::identity`], with
    /// [`SourceIdentity::named`](fieldglass_core::bytes::SourceIdentity::named)
    /// if it has nothing better. The HDF5 reader memoizes what it walked
    /// (object headers, chunk records, recently decompressed chunks) only for
    /// a source that says which file it is. One that declines is read
    /// correctly, but every slice walks the metadata again.
    ///
    /// A Zarr store is keyed rather than ranged and
    /// has `Session::open_store` — named rather than linked, because that one
    /// is behind the `zarr` feature and this is not. A store zipped into one
    /// file is a file, and with the `zarr` feature it opens here as it does
    /// in [`Session::open`] (#2066): opening reads the archive's central
    /// directory and the store's metadata entries, and a slice reads the
    /// entries of the chunks it covers.
    ///
    /// # Errors
    ///
    /// A source whose leading bytes match no container this build opens, and
    /// any failure of the source, of the scan, of the NetCDF header and
    /// metadata walk, or of a zipped store's central directory and walk.
    ///
    /// [ADR-0006]: https://github.com/openfieldglass/fieldglass/blob/master/docs/decisions/0006-one-umbrella-crate-and-host-bindings-over-it.md
    #[cfg(any(
        feature = "grib1",
        feature = "grib2",
        feature = "netcdf",
        feature = "geotiff",
        feature = "bufr",
        feature = "zarr"
    ))]
    pub fn open_source<S: ByteSource + Send + Sync + 'static>(source: S) -> Result<Self, Error> {
        let source: Bytes = Box::new(source);
        let detection = detect_source(&source)?;
        Self::from_detected(detection, source)
    }

    /// Open the single message at `offset` in `source`, without scanning for it.
    ///
    /// What a host does with a sidecar index (#685): the index says where a
    /// message begins, so there is no reason to walk the file to find it — and
    /// over a transport that walk is the whole point of having the index. The
    /// session holds exactly that one message, from entry 0 whatever its place
    /// in the file. Its [`count`](Session::count) is the number of fields the
    /// message carries: 1 for most, and for a GRIB2 message that repeats its
    /// sections (#1840) one entry per field, so a sidecar's `N.k` is entry
    /// `k - 1` ([`MessageInfo::field_in_message`]).
    ///
    /// The source need hold nothing but that message's range. It still has to
    /// report the whole file's [`size`](ByteSource::size), because the message's
    /// own length is read from its indicator section.
    ///
    /// # Errors
    ///
    /// Bytes at `offset` that are not the start of a GRIB message of an edition
    /// this build decodes, and any failure of the source.
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    pub fn open_message_at<S: ByteSource + Send + Sync + 'static>(
        source: S,
        offset: u64,
    ) -> Result<Self, Error> {
        let source: Bytes = Box::new(source);
        // Detected *at the offset*, not at the start of the file: a sidecar
        // index points into an archive whose first bytes may be another
        // message, another edition, or not a message at all.
        let head = read_head(&source, offset, DETECT_PREFIX)?;
        let format = fieldglass_core::detect_from_bytes(&head);
        drop(head);
        let reader = match format {
            #[cfg(feature = "grib1")]
            CoreFormat::Grib1 => Reader::Grib1(Box::new(
                fieldglass_grib1::Grib1Reader::from_message_at(source, offset)?,
            )),
            #[cfg(feature = "grib2")]
            CoreFormat::Grib2 => Reader::Grib2(Box::new(
                fieldglass_grib2::Grib2Reader::from_message_at(source, offset)?,
            )),
            other => return Err(not_a_message_stream(other, "open_message_at")),
        };
        Ok(Self {
            reader,
            reduced_hover: ReducedHover::default(),
            #[cfg(feature = "grib2")]
            grids: unstructured::UnstructuredGrids::default(),
            detected: Vec::new(),
        })
    }

    /// Open a Zarr store from the objects a host holds for it (#704).
    ///
    /// A store is many objects rather than one run of bytes, so it cannot come
    /// through [`Session::open`]: the host fills an [`ObjectSource`] — a map of
    /// the files it read from a directory, or the objects it fetched from a
    /// bucket — and hands that over, which is ADR-0005's split for a keyed
    /// store. Both editions, consolidated or not. The session is addressed by
    /// variables, like NetCDF's, and answers through the same rules.
    ///
    /// # Errors
    ///
    /// When the objects are not a Zarr store or a root document does not parse.
    /// An array that fails on its own is left out of [`Session::variables`]
    /// rather than failing the store.
    #[cfg(feature = "zarr")]
    pub fn open_store<O: ObjectSource + Send + Sync + 'static>(objects: O) -> Result<Self, Error> {
        Self::open_store_named(objects, "")
    }

    /// [`Session::open_store`] for a store whose root is itself an array.
    ///
    /// An array at the root has no name inside the store, so a host that knows
    /// what the store is called, such as the folder it was opened from, passes
    /// that as `root_name` and the array is listed, drawn and reported under it
    /// (#1468). An empty `root_name`, and any store whose root is a group, is
    /// as [`Session::open_store`].
    ///
    /// # Errors
    ///
    /// As [`Session::open_store`].
    #[cfg(feature = "zarr")]
    pub fn open_store_named<O: ObjectSource + Send + Sync + 'static>(
        objects: O,
        root_name: &str,
    ) -> Result<Self, Error> {
        let store = session_store(fieldglass_zarr::ZarrStore::open_named(objects, root_name)?);
        Ok(Self {
            reader: Reader::Arrays(Box::new(Arrays::new(Box::new(store), SourceFormat::Zarr))),
            reduced_hover: ReducedHover::default(),
            #[cfg(feature = "grib2")]
            grids: unstructured::UnstructuredGrids::default(),
            detected: Vec::new(),
        })
    }

    /// Which container the bytes turned out to be. Detected at
    /// [`Session::open`], never re-sniffed.
    pub fn format(&self) -> SourceFormat {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => SourceFormat::Grib1,
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => SourceFormat::Grib2,
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => a.format.clone(),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => SourceFormat::Bufr,
        }
    }

    /// How this container is addressed: messages, variables and slices, or
    /// reports and features.
    ///
    /// Asked once on open. It says which part of this type applies, and a host
    /// that ignores it meets [`Error::WrongAddressing`] from the first call.
    pub fn addressing(&self) -> Addressing {
        match self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Addressing::Messages,
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Addressing::Messages,
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(_) => Addressing::Variables,
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Addressing::Features,
        }
    }

    /// How many entries the container holds: one per field of every message,
    /// in file order. Entry indices run `0..count()`; anything outside is
    /// [`Error::NoSuchMessage`].
    ///
    /// An entry is one field. A GRIB1 message, and most GRIB2 messages, carry
    /// one field and are one entry. A GRIB2 message that repeats its sections
    /// 2 to 7, 3 to 7 or 4 to 7 (WMO FM 92 GRIB code form, Note 4) carries a
    /// field per repeat and is that many entries, in the order they appear in it,
    /// each with its own index (#1840). Before 0.7.0 such a message was one
    /// entry, its first field. [`MessageInfo::field_in_message`] says which
    /// field of its message an entry is, and
    /// [`MessageInfo::offset_bytes`] which message.
    ///
    /// An array dataset is addressed by variables and holds no entries: 0.
    /// So is a BUFR file, addressed by features: its messages are reports,
    /// not fields, so none is an entry here, and the number of them is the
    /// length of `report_messages` (#1997).
    pub fn count(&self) -> u32 {
        let n = match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(r) => r.message_count(),
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => r.message_count(),
            // Not an error and not a lie: an array dataset holds no messages.
            // `message` and `decode` say so properly; this is the count of the
            // thing being counted.
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(_) => 0,
            // Every index below `count` is a valid `message(i)`, which a BUFR
            // message, holding no grid, can't answer (ADR-0020 decision 6).
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => 0,
        };
        // A file with more messages than a `u32` counts does not exist; the
        // saturating cast is here so the index type and the count type agree
        // rather than because the clamp is reachable.
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// The rows and columns message `i`'s grid section states, when it states
    /// them: what [`decode`](Self::decode) lays values onto when the geometry
    /// could not be built from the section (#823).
    ///
    /// The same answer [`grib2_without_geometry`] and
    /// [`grib1_without_geometry`] read to call such a grid `unplaceable`, so a
    /// message `message` reports as a raster nothing places decodes as one. A
    /// template this build does not model states none, and still refuses.
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    fn declared_raster(&self, i: usize) -> Option<(u32, u32)> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(r) => r.messages()[i].gds().and_then(|g| g.dimensions()),
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => r.messages()[i].gds().dimensions(),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(_) => None,
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => None,
        }
        // As `raster_without_geometry` reads them: a side of zero is no raster.
        .filter(|&(ni, nj)| ni > 0 && nj > 0)
    }

    /// Message `i`'s points per row, when its grid is reduced (#244).
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    fn message_points_per_row(&self, i: usize) -> Option<Vec<u32>> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(r) => r.messages()[i]
                .gds()
                .and_then(|g| g.points_per_row())
                .map(<[u32]>::to_vec),
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => r.messages()[i].gds().points_per_row().map(<[u32]>::to_vec),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(_) => None,
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => None,
        }
    }

    /// Message `i`'s band-limit label, when its map is a spectral field cut
    /// down to what the synthesis grid carries (#637).
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    fn message_truncation(&self, i: usize) -> Option<SpectralTruncation> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(r) => r.synthesis_truncation(i).map(Into::into),
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => r.synthesis_truncation(i).map(Into::into),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(_) => None,
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => None,
        }
    }

    /// How message `i`'s decoded values come from the file (#1973): what
    /// [`decode`](Self::decode) sets as [`Field::origin`]. Read from the grid
    /// description alone, by the same family list the synthesis seam uses: a
    /// message the format crate synthesizes a grid for is spectral or HEALPix,
    /// and every other message is decoded.
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    fn origin_at(&self, i: usize) -> ValueOrigin {
        // The truncation the map carries: the declared one, or the band
        // limit `message_truncation` names when it is lower.
        let synthesized = |declared: u32| {
            ValueOrigin::synthesized(
                self.message_truncation(i)
                    .map_or(declared, |t| t.truncated_to),
                declared,
            )
        };
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(r) => match r.messages().get(i).and_then(|m| m.gds()) {
                Some(fieldglass_grib1::GridDescription::SphericalHarmonic(sh)) => {
                    synthesized(u32::from(sh.j))
                }
                _ => ValueOrigin::Decoded,
            },
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => {
                if r.synthesis_grid(i).is_none() {
                    return ValueOrigin::Decoded;
                }
                // The format crate's two synthesis families: spectral, and
                // HEALPix, which it resamples.
                match r
                    .messages()
                    .get(i)
                    .and_then(|m| m.gds().spherical_harmonic())
                {
                    Some(sh) => synthesized(sh.j),
                    None => ValueOrigin::Resampled,
                }
            }
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(_) => ValueOrigin::Decoded,
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => ValueOrigin::Decoded,
        }
    }

    /// How the values of message `index` come from the file (#1973): the
    /// [`Field::origin`] [`decode`](Self::decode) gives its field, answered
    /// from the grid description without decoding. For a host that probes
    /// from values it keeps rather than from a [`Field`], so its readout says
    /// what [`probe`](Self::probe) would.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a container of arrays, whose slices are
    /// all [`ValueOrigin::Decoded`]; [`Error::NoSuchMessage`] past the end.
    pub fn message_origin(&self, index: u32) -> Result<ValueOrigin, Error> {
        #[cfg(feature = "bufr")]
        if matches!(self.reader, Reader::Bufr(_)) {
            return Err(wrong_addressing(
                Addressing::Features,
                "message_origin",
                "report",
            ));
        }
        #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
        if matches!(self.reader, Reader::Arrays(_)) {
            return Err(wrong_addressing(
                Addressing::Variables,
                "message_origin",
                "decode_slice",
            ));
        }
        #[cfg(any(feature = "grib1", feature = "grib2"))]
        {
            let i = self.check_index(index)?;
            Ok(self.origin_at(i))
        }
        #[cfg(not(any(feature = "grib1", feature = "grib2")))]
        {
            let _ = index;
            Err(wrong_addressing(
                Addressing::Variables,
                "message_origin",
                "decode_slice",
            ))
        }
    }

    // Only a message container range-checks an index; a build with no GRIB
    // decoder never reaches one.
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    fn check_index(&self, index: u32) -> Result<usize, Error> {
        let count = self.count();
        if index >= count {
            return Err(Error::NoSuchMessage { index, count });
        }
        Ok(index as usize)
    }

    /// One message's metadata. Built on demand — a thousand-message file costs
    /// nothing to open.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a container not addressed by messages;
    /// [`Error::NoSuchMessage`] for an index outside
    /// [`count`](Self::count). [`Error::Canceled`] under a set cancel flag
    /// while it places a §3.101 grid from coordinates (#2324), and any other
    /// failure of the source reading those coordinates in the file (#2522):
    /// [`Error::ShortRead`], [`Error::NotFetched`], or [`Error::Decode`] for
    /// an I/O error. For GRIB1, a
    /// failure of the source reading the message's data section header or
    /// PDS extension, which the scan did not keep, is that failure (#2512):
    /// [`Error::ShortRead`], [`Error::NotFetched`], [`Error::Canceled`], or
    /// [`Error::Decode`] for an I/O error.
    pub fn message(&self, index: u32) -> Result<MessageInfo, Error> {
        self.message_called(index, "message")
    }

    /// One message as a message list shows it: [`message`](Self::message)'s
    /// answer without the grid's per-row point counts and engine geometry
    /// (#811). See [`MessageListing`].
    ///
    /// What a host lists a file with. A reduced grid's
    /// [`Georef::points_per_row`] is one number per row, 2,560 of them on an
    /// O1280 grid, and a listing of a thousand such messages would otherwise
    /// carry millions. Refuses as [`message`](Self::message) does, naming this
    /// call.
    ///
    /// # Errors
    ///
    /// Those of [`message`](Self::message): [`Error::Canceled`] among them,
    /// under a set cancel flag while it places a §3.101 grid from coordinates
    /// (#2324), and any other failure of the source reading them (#2522).
    pub fn message_listing(&self, index: u32) -> Result<MessageListing, Error> {
        self.message_called(index, "message_listing")
            .map(MessageListing::from)
    }

    /// The variable at `variable`, as a place an error names (#1072): its name,
    /// or nothing for a message stream or an index past the end.
    #[cfg_attr(
        not(any(feature = "netcdf", feature = "zarr", feature = "geotiff")),
        allow(unused_variables, clippy::unused_self)
    )]
    fn variable_location(&self, variable: u32) -> ErrorLocation {
        match &self.reader {
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => renderable_arrays(a.source.group())
                .get(variable as usize)
                .map_or_else(ErrorLocation::default, |var| {
                    ErrorLocation::variable(var.name.clone())
                }),
            // Unreachable in a build with arrays alone.
            #[allow(unreachable_patterns)]
            _ => ErrorLocation::default(),
        }
    }

    /// [`message`](Self::message), with `called` the call a refusal names.
    fn message_called(&self, index: u32, called: &str) -> Result<MessageInfo, Error> {
        // Asked before the index is range-checked: against a variable dataset
        // `count()` is zero, so the range check would answer "index 0 is
        // outside the 0 available" — which tells a caller its index was wrong
        // when its whole question was.
        #[cfg(feature = "bufr")]
        if matches!(self.reader, Reader::Bufr(_)) {
            return Err(wrong_addressing(
                Addressing::Features,
                called,
                "report_messages",
            ));
        }
        #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
        if matches!(self.reader, Reader::Arrays(_)) {
            return Err(wrong_addressing(Addressing::Variables, called, "variables"));
        }
        // A build with no variable reader never refuses by addressing.
        #[cfg(not(any(feature = "netcdf", feature = "zarr", feature = "geotiff")))]
        let _ = called;
        #[cfg(any(feature = "grib1", feature = "grib2"))]
        {
            let i = self.check_index(index)?;
            Ok(match &self.reader {
                #[cfg(feature = "grib1")]
                Reader::Grib1(r) => grib1_message(r, i)?,
                #[cfg(feature = "grib2")]
                Reader::Grib2(r) => grib2_message(r, i, self.unstructured_placement(r, i)?),
                #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
                Reader::Arrays(_) => {
                    return Err(wrong_addressing(Addressing::Variables, called, "variables"));
                }
                #[cfg(feature = "bufr")]
                Reader::Bufr(_) => {
                    return Err(wrong_addressing(
                        Addressing::Features,
                        called,
                        "report_messages",
                    ));
                }
            })
        }
        // A build with no GRIB decoder has no message path at all. Answering
        // rather than panicking: the guard above already returned for the only
        // reader such a build can hold, so this is unreachable in fact and
        // total in type.
        #[cfg(not(any(feature = "grib1", feature = "grib2")))]
        {
            let _ = index;
            Err(wrong_addressing(Addressing::Variables, called, "variables"))
        }
    }

    /// Decode one message into a field: values, mask, geometry, and the range
    /// a palette is built from.
    ///
    /// **A family with no raster of its own is synthesized first.** Spectral
    /// coefficients and HEALPix pixels are not values on a grid, so the reader
    /// puts them on one — a global lat/lon grid at the
    /// [`fieldglass_core::global_grid`] convention — and what comes back is an
    /// ordinary [`crate::Georef`] of kind `"latlon"`. Everything downstream
    /// (warp, palette, render, probe, contours, combine) therefore needs no
    /// special case, which is `docs/architecture/planned/03-composition.md`'s
    /// rule for these families and what the napi host has done since 0.4.0
    /// (#580). [`Session::message`] keeps reporting the *native* shape —
    /// `size_label` is `"T63"`, not `720×361` — so the message list still
    /// describes the file rather than describing Fieldglass.
    pub fn decode(&self, index: u32, options: &DecodeOptions) -> Result<Field, Error> {
        self.decode_message(index, options)
            .map_err(|e| e.at(ErrorLocation::message(index)))
    }

    /// [`decode`](Self::decode), before its error says which message.
    fn decode_message(&self, index: u32, options: &DecodeOptions) -> Result<Field, Error> {
        // Before the range check, for the reason `message` explains.
        #[cfg(feature = "bufr")]
        if matches!(self.reader, Reader::Bufr(_)) {
            return Err(wrong_addressing(Addressing::Features, "decode", "report"));
        }
        #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
        if matches!(self.reader, Reader::Arrays(_)) {
            return Err(wrong_addressing(
                Addressing::Variables,
                "decode",
                "decode_slice",
            ));
        }
        #[cfg(any(feature = "grib1", feature = "grib2"))]
        {
            let i = self.check_index(index)?;
            // Asked before anything else, and the same question of both readers:
            // which families need synthesizing, and onto what grid, is the format
            // crate's answer, not one this crate re-derives (#546, #580).
            let synthesized = match &self.reader {
                #[cfg(feature = "grib1")]
                Reader::Grib1(r) => r.synthesize_message_global(i)?,
                #[cfg(feature = "grib2")]
                Reader::Grib2(r) => r.synthesize_message_global(i)?,
                #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
                Reader::Arrays(_) => {
                    return Err(wrong_addressing(
                        Addressing::Variables,
                        "decode",
                        "decode_slice",
                    ));
                }
                #[cfg(feature = "bufr")]
                Reader::Bufr(_) => {
                    return Err(wrong_addressing(Addressing::Features, "decode", "report"));
                }
            };
            let was_synthesized = synthesized.is_some();
            let (parameter, units) = match &self.reader {
                #[cfg(feature = "grib1")]
                Reader::Grib1(r) => {
                    let (_, parameter, units) = grib1_parameter(&r.messages()[i]);
                    (parameter, units)
                }
                #[cfg(feature = "grib2")]
                Reader::Grib2(r) => {
                    let (_, parameter, units) = grib2_parameter(&r.messages()[i]);
                    (parameter, units)
                }
                #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
                Reader::Arrays(_) => {
                    return Err(wrong_addressing(
                        Addressing::Variables,
                        "decode",
                        "decode_slice",
                    ));
                }
                #[cfg(feature = "bufr")]
                Reader::Bufr(_) => {
                    return Err(wrong_addressing(Addressing::Features, "decode", "report"));
                }
            };
            // `declared` is the family name the message states, which survives the
            // conversion only if it is carried (#645): both decoders widen a
            // reduced grid onto its regular sibling's raster, so the geometry no
            // longer knows it was a `reduced_gg`. A **synthesized** grid is the
            // case where the geometry is the honest answer — the values really are
            // on the lat/lon raster the transform filled, and nothing of the
            // declared family survives it — so that arm reads the geometry's own
            // label rather than the message's.
            let (raw, geometry, scan, declared) = match synthesized {
                Some((grid, values)) => {
                    let geometry = GridGeometry::LatLon(grid.into());
                    let declared = geometry.label().to_string();
                    (
                        values,
                        geometry,
                        // A synthesized grid runs west-to-east from 0° and
                        // north-down from the pole whatever the message it came
                        // from scanned like: nothing of the source layout survives
                        // an inverse transform or a HEALPix resample. The napi host
                        // says the same thing at its own seam.
                        Scan::north_down(),
                        declared,
                    )
                }
                None => match &self.reader {
                    #[cfg(feature = "grib1")]
                    Reader::Grib1(r) => {
                        let msg = &r.messages()[i];
                        let gds = msg.gds().ok_or_else(|| grib1_no_grid(msg))?;
                        let geometry = GridGeometry::from(gds);
                        (
                            r.decode_message_raster(i)?,
                            geometry,
                            grib1_scan(msg),
                            gds.grid_type_name().to_string(),
                        )
                    }
                    #[cfg(feature = "grib2")]
                    Reader::Grib2(r) => {
                        let msg = &r.messages()[i];
                        let geometry = GridGeometry::from(msg.gds());
                        (
                            r.decode_message_raster(i)?,
                            geometry,
                            grib2_scan(msg),
                            msg.gds().template_name(),
                        )
                    }
                    #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
                    Reader::Arrays(_) => {
                        return Err(wrong_addressing(
                            Addressing::Variables,
                            "decode",
                            "decode_slice",
                        ));
                    }
                    #[cfg(feature = "bufr")]
                    Reader::Bufr(_) => {
                        return Err(wrong_addressing(Addressing::Features, "decode", "report"));
                    }
                },
            };

            // A modeled grid whose geometry could not be built — a §3.90
            // camera that sees no Earth, a rotation or scale factor that is not
            // a finite number (#823) — still states its rows and columns, and
            // its values are laid out on them in grid coordinates: the
            // `unplaceable` raster `message` reports. `from_slice` in
            // `build_field` gives such a field that placement.
            let (ni, nj) = geometry
                .dims()
                .or_else(|| {
                    (!was_synthesized)
                        .then(|| self.declared_raster(i))
                        .flatten()
                })
                .ok_or_else(|| {
                    Error::unsupported(format!(
                        "a {} field has no raster to decode onto",
                        geometry.label()
                    ))
                })?;
            let expected = (ni as usize).saturating_mul(nj as usize);
            if raw.len() != expected {
                return Err(Error::decode(format!(
                    "decoded {} for a {ni}×{nj} grid, which needs {expected}",
                    counted(raw.len(), "value")
                )));
            }
            let mut field = build_field(
                &raw, ni, nj, &geometry, scan, &declared, parameter, units, options,
            );
            // An unstructured grid is placed by coordinates from outside the
            // message, when this session has them (ADR-0019): the placement
            // built over them once, shared rather than recomputed. Without
            // them the field is the `grid_unresolved` its geometry says.
            #[cfg(feature = "grib2")]
            if let Reader::Grib2(r) = &self.reader
                && let Some(placed) = self.unstructured_placement(r, i)?
            {
                field.georef = (*placed).clone();
            }
            // A reduced grid's values arrive widened to its widest row, and the
            // field has to say how many of each row's cells are the file's own
            // (#244). A synthesized grid is not reduced whatever the message
            // declared, so it states none.
            if !was_synthesized {
                field.georef.points_per_row = self.message_points_per_row(i);
            }
            // A spectral message past what the synthesis grid carries was
            // band-limited on the way, and the field says so (#637). The
            // format crate's answer, read from the same declaration the
            // transform band-limited by, and the one `message` reports.
            field.truncation = self.message_truncation(i);
            // Decoded, or which of the synthesis families made the values
            // (#1973), so a probe of the field can say.
            field.origin = self.origin_at(i);
            Ok(field)
        }
        // As in `message`: with no GRIB decoder compiled there is no
        // message path, and the guard above has already answered.
        #[cfg(not(any(feature = "grib1", feature = "grib2")))]
        {
            let _ = (index, options);
            Err(wrong_addressing(
                Addressing::Variables,
                "decode",
                "decode_slice",
            ))
        }
    }

    /// Decode message `index` to **draw**, at the resolution `options` asks
    /// for (#1082).
    ///
    /// A zoomed-out map samples a grid far more coarsely than it is stored, and
    /// a JPEG 2000 (§5.40) message can answer coarsely without decoding the
    /// whole field: on the committed RAP fixture a reduction of 1 decodes in
    /// about a quarter of the time. The values are then a wavelet low-pass the
    /// message does not hold, on every `2^r`-th point of its grid, so what comes
    /// back is a [`DisplayField`] and not a [`Field`]: `render_display`,
    /// `warp_display` and `palette_display` take it (named, not linked: they
    /// are behind `render`, and this method is not), and nothing that measures
    /// does.
    ///
    /// ```compile_fail,E0308
    /// # use fieldglass::{DisplayDecodeOptions, Session};
    /// # fn demo(session: &Session) {
    /// let coarse = session.decode_display(0, &DisplayDecodeOptions::new(1)).unwrap();
    /// // A display field is not a `Field`, so it cannot be probed.
    /// session.probe(&coarse, 40.0, -100.0);
    /// # }
    /// ```
    ///
    /// Nor contoured, nor combined:
    ///
    /// ```compile_fail,E0308
    /// # use fieldglass::{ContourOptions, DisplayDecodeOptions, Session};
    /// # fn demo(session: &Session) {
    /// let coarse = session.decode_display(0, &DisplayDecodeOptions::new(1)).unwrap();
    /// session.contours(&coarse, &[], &ContourOptions::default());
    /// # }
    /// ```
    ///
    /// ```compile_fail,E0308
    /// # use fieldglass::{CombineOp, DisplayDecodeOptions, Session};
    /// # fn demo(session: &Session) {
    /// let coarse = session.decode_display(0, &DisplayDecodeOptions::new(1)).unwrap();
    /// session.combine(&coarse, &coarse, CombineOp::Difference);
    /// # }
    /// ```
    ///
    /// The same calls on a full decode compile, so each block above fails for
    /// the reason it says and not for a typo:
    ///
    #[cfg_attr(feature = "analysis", doc = "```")]
    #[cfg_attr(not(feature = "analysis"), doc = "```ignore")]
    /// # use fieldglass::{CombineOp, ContourOptions, DecodeOptions, Dtype, Session};
    /// # fn demo(session: &Session) {
    /// let full = session.decode(0, &DecodeOptions::new(Dtype::Auto)).unwrap();
    /// session.probe(&full, 40.0, -100.0);
    /// session.contours(&full, &[], &ContourOptions::default());
    /// session.combine(&full, &full, CombineOp::Difference);
    /// # }
    /// ```
    ///
    /// At reduction zero this is [`decode`](Self::decode)'s field, values,
    /// placement and labels alike, for every message `decode` serves: a host
    /// that picks the reduction from the zoom has one code path.
    ///
    /// # Errors
    ///
    /// Whatever [`decode`](Self::decode) raises, and above reduction zero
    /// [`Error::Unsupported`] for a message that has no coarse field to give:
    /// any GRIB1 message, a GRIB2 packing other than JPEG 2000, a bitmap, a
    /// reduced grid, alternate-row or column-major scanning, and a grid family
    /// with no derivable coarse grid (Gaussian among them), a level past the
    /// codestream's pyramid, and a codestream whose image origin is not zero.
    /// A caller falls back to a lower level. A codestream that is broken is
    /// [`Error::Decode`], as it is at reduction zero. A valid one that uses a
    /// JPEG 2000 feature the codec does not implement, or is past its
    /// resource limits, is [`Error::Unsupported`] at every level, reduction
    /// zero included, so a caller that falls back gets the same answer there
    /// (#1061).
    /// [`Error::WrongAddressing`] for a variable container.
    pub fn decode_display(
        &self,
        index: u32,
        options: &DisplayDecodeOptions,
    ) -> Result<DisplayField, Error> {
        self.decode_display_message(index, options)
            .map_err(|e| e.at(ErrorLocation::message(index)))
    }

    /// [`decode_display`](Self::decode_display), before its error says which
    /// message.
    fn decode_display_message(
        &self,
        index: u32,
        options: &DisplayDecodeOptions,
    ) -> Result<DisplayField, Error> {
        // Before anything else, for the reason `decode` gives, and naming this
        // call rather than `decode`.
        #[cfg(feature = "bufr")]
        if matches!(self.reader, Reader::Bufr(_)) {
            return Err(wrong_addressing(
                Addressing::Features,
                "decode_display",
                "report",
            ));
        }
        #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
        if matches!(self.reader, Reader::Arrays(_)) {
            return Err(wrong_addressing(
                Addressing::Variables,
                "decode_display",
                "decode_slice",
            ));
        }
        let decode = DecodeOptions::new(options.dtype);
        if options.reduction == 0 {
            let field = self.decode(index, &decode)?;
            return Ok(DisplayField {
                values: field.values,
                mask: field.mask,
                ni: field.ni,
                nj: field.nj,
                georef: field.georef,
                reduction: 0,
                truncation: field.truncation,
                parameter: field.parameter,
                units: field.units,
            });
        }
        match &self.reader {
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => {
                let i = self.check_index(index)?;
                // The reader refuses a level a message has no coarse field
                // for as `UnsupportedSection`, which is `unsupported`: ask at
                // reduction zero. A codestream that does not decode is
                // `Parse` there, and `decode` here.
                let raster = r.decode_message_raster_with(
                    i,
                    fieldglass_grib2::RasterOptions::new(options.reduction),
                )?;
                Ok(grib2_display_field(&r.messages()[i], &raster, &decode))
            }
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => {
                self.check_index(index)?;
                Err(Error::unsupported(format!(
                    "resolution reduction {} was asked of a GRIB1 message, and only \
                         GRIB2 JPEG 2000 (§5.40) carries the resolution pyramid a reduced \
                         decode reads; decode it at reduction 0",
                    options.reduction
                )))
            }
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(_) => Err(wrong_addressing(
                Addressing::Variables,
                "decode_display",
                "decode_slice",
            )),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "decode_display",
                "report",
            )),
        }
    }

    /// [`decode_display`](Self::decode_display) for a GRIB2 message of which
    /// only the start has arrived: `bytes` hold §0 to §6 and some prefix of §7
    /// (#1785).
    ///
    /// A host that streams a message body can paint it coarse first and refine
    /// it as bytes arrive, when the message is JPEG 2000 (§5.40) packed, since
    /// a prefix of its codestream holds every resolution up to some point. The
    /// field is at `options.reduction` when the bytes reach that level, and
    /// otherwise at the finest coarser level they hold in full.
    /// [`DisplayField::reduction`] says which, so a field whose reduction is
    /// larger than the one asked for says the rest has not arrived. The values
    /// are the ones `decode_display` gives for the whole message at that level,
    /// and are display values in the same way.
    ///
    /// An associated function rather than a method: there is no session until
    /// the message is whole, and a field from here is drawn by any session's
    /// `render_display`, `warp_display` and `palette_display`, which read no
    /// file.
    ///
    /// Bytes that hold the whole message are `decode_display` of a session
    /// opened on it, for any message `open_message_at` reads, GRIB1 included.
    ///
    /// # Errors
    ///
    /// [`Error::UnsupportedFormat`] when the bytes are not a GRIB message.
    /// [`Error::Decode`] when they are a GRIB2 message that ends before §7 or
    /// holds a §0 to §6 that does not parse, and for a codestream that is
    /// broken as far as it goes. A GRIB1 message has no prefix decode, so
    /// a partial one is read as a whole one and is [`Error::Decode`] too, as
    /// [`open_message_at`](Self::open_message_at) gives. For a partial GRIB2
    /// message,
    /// [`Error::Unsupported`] for every message `decode_display` refuses above
    /// reduction zero, whatever reduction is asked: a packing other than JPEG
    /// 2000, a bitmap, a reduced grid, alternate-row or column-major scanning,
    /// a grid family with no derivable coarse grid (Gaussian among them), a
    /// level past the codestream's pyramid, and a codestream whose image
    /// origin is not zero at the level served. [`Error::Unsupported`] too when
    /// the bytes serve no level yet, which more bytes answer. A host waits for
    /// the whole message on either, then decodes it. [`Error::Unsupported`]
    /// as well for a valid codestream this build reads at no level: one that
    /// uses a JPEG 2000 feature the codec does not implement, or is past its
    /// resource limits or the reader's sample limit (#1061). The whole
    /// message gives the same answer, so a host need not wait for it.
    #[cfg(feature = "grib2")]
    pub fn decode_display_prefix(
        bytes: Vec<u8>,
        options: &DisplayDecodeOptions,
    ) -> Result<DisplayField, Error> {
        // Whole, or not a GRIB2 message at all: a session on it answers, as it
        // would for the same bytes opened any other way.
        let whole = bytes
            .get(..fieldglass_grib2::INDICATOR_SECTION_LEN)
            .and_then(|head| fieldglass_grib2::parse_indicator(head).ok())
            .is_none_or(|is| is.total_length <= bytes.len() as u64);
        if whole {
            return Self::open_message_at(bytes, 0)?.decode_display(0, options);
        }
        let prefix = fieldglass_grib2::MessagePrefix::parse(bytes)?;
        let raster =
            prefix.decode_display(fieldglass_grib2::RasterOptions::new(options.reduction))?;
        let decode = DecodeOptions::new(options.dtype);
        Ok(grib2_display_field(prefix.message(), &raster, &decode))
    }

    /// The dataset's shared dimensions, in the order the file declares them.
    ///
    /// Shared is the point: two variables naming the same dimension are on the
    /// same axis, so a host offers one time slider for a file rather than one
    /// per variable.
    ///
    /// Empty for a message container — see [`Self::addressing`].
    pub fn dimensions(&self) -> Vec<DimensionInfo> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Vec::new(),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Vec::new(),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => dimensions_of(a.source.as_ref()),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Vec::new(),
        }
    }

    /// The arrays this container holds and this build will not read, each with
    /// why.
    ///
    /// One answer for every container (#709). A NetCDF file and a Zarr store used
    /// to state this in two different shapes — a named struct behind one reader
    /// and a tuple of two strings behind the other — so a host reading both had
    /// to know which was which. Names are spelled as [`Session::variables`]
    /// spells a readable one, so a caller can match the two lists.
    ///
    /// Empty for a message stream, which has no arrays to leave out, and for a
    /// container that reads everything it can describe. **Never an error**: one
    /// unreadable array does not fail a container.
    ///
    /// Each carries a [`LeftOutCause`](crate::LeftOutCause) beside the
    /// reader's prose (#1129), so a host can say why in its own words.
    pub fn left_out(&self) -> Vec<LeftOutArray> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Vec::new(),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Vec::new(),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => left_out_in(a.source.as_ref(), Some(&a.format)),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Vec::new(),
        }
    }

    /// Which of the container's global attributes its reader could not read,
    /// and why, or `None` when it read them all (#1604).
    ///
    /// A NetCDF-4 file opens without a global string attribute that a
    /// damaged file or a listing cap left unread, and this names it, as
    /// [`VariableInfo::attributes_not_read`] names a variable's. `None` for a
    /// message stream, which has no global attributes. The reader's prose,
    /// for showing.
    pub fn global_attributes_not_read(&self) -> Option<String> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => None,
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => None,
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => a.source.global_attributes_not_read(),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => None,
        }
    }

    /// The arrays this container reads that no map can be drawn from, each
    /// with why (#1129): text, a type no decode turns into numbers, a
    /// coordinate, or fewer than two dimensions.
    ///
    /// [`Session::variables`], [`Session::left_out`] and this name every array
    /// in the container once between them, so a host that finds nothing to
    /// draw can say why for each array rather than only that there is
    /// nothing. Empty for a message stream.
    pub fn undrawable(&self) -> Vec<LeftOutArray> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Vec::new(),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Vec::new(),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => undrawable_of(a.source.as_ref()),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Vec::new(),
        }
    }

    /// The arrays this container lists that a read cannot decode in this
    /// build, each with the error a read of it returns (#1855): an HDF5
    /// dataset stored with a filter Fieldglass does not undo, such as
    /// scale-offset, or a Zarr array whose codec chain this build does not
    /// decode, such as bz2, or any array of a build without the Zarr
    /// `codecs` feature (#1136). The cause names the codec or filter when
    /// the reader can.
    ///
    /// Each is still in [`Session::variables`], marked by its
    /// [`VariableInfo::unreadable`](crate::VariableInfo::unreadable), or in
    /// [`Session::undrawable`], whichever it was in; this names them beside
    /// those lists, so a host
    /// offers none of them for drawing and says why. A coordinate named here
    /// is placed as if absent, a 1-D axis, a 2-D pair, WRF's corners or a
    /// geostationary scan angle, so a variable on it is drawn source-only or
    /// by what else places it, and
    /// [`VariableInfo::not_placed`](crate::VariableInfo::not_placed) names
    /// each such coordinate. Empty for a message stream and for a container whose listing
    /// does not look ahead at what a read refuses. **Never an error.**
    pub fn undecodable(&self) -> Vec<LeftOutArray> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Vec::new(),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Vec::new(),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => undecodable_in(a.source.as_ref(), Some(&a.format)),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Vec::new(),
        }
    }

    /// What the reader found wrong in this file and read anyway: each
    /// [`Finding`](crate::Finding) with the rule it broke, where, and what the
    /// reader did (ADR-0022, #2003).
    ///
    /// Today that is, first, what detection read past to find the
    /// container: a GRIB or BUFR message after bytes that are not bulletin
    /// framing, opened as a repair (`gts.message.start`, #2245). Then a
    /// GeoTIFF's problems (`fieldglass_geotiff::Problem`): a tag ignored or
    /// repaired, an IFD chain ended, byte counts computed, entries or
    /// GeoKeys out of order; and a GRIB2 file's repairs: bytes outside any
    /// message, a stale count of values, a template number its code table
    /// reserves (#2004), including those met decoding a field so far; and a
    /// Zarr store's repairs (#2338): a document that states no version, read
    /// as the edition its file name fixes, a v2 consolidated key with a
    /// leading `/`, attributes that are not an object, a group whose version
    /// is refused, a v3 node with no known `node_type`, and a zipped store
    /// whose names use `\` for folders; and a NetCDF-4 file's floating-point
    /// variables and attributes read past a bit offset and precision that
    /// run off the element, or past byte-order bit 6 before datatype message
    /// version 3 (#2413), found from the messages the listing read. Every
    /// other reader adds nothing until it reports findings, which ADR-0022
    /// schedules format by format; an empty list does not yet mean the file
    /// broke no rule. A GRIB2 file's refusals are `validate_grib2`'s (not
    /// linked: it is behind the `grib2` feature).
    ///
    /// In the order the reader met them, and at most
    /// [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of one rule's
    /// refusals and as many of its other findings: the last of each counts
    /// the rest in
    /// [`Finding::unlisted`](crate::Finding::unlisted). Built when asked,
    /// from what the reader kept on open. **Never an error.**
    pub fn findings(&self) -> Vec<crate::Finding> {
        let read: Vec<crate::Finding> = match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Vec::new(),
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => fieldglass_core::capped(r.findings())
                .iter()
                .map(crate::Finding::from)
                .collect(),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => findings_of(a.source.as_ref()),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Vec::new(),
        };
        self.detected
            .iter()
            .map(crate::Finding::from)
            .chain(read)
            .collect()
    }

    /// The variables a caller can decode a slice of.
    ///
    /// Renderable ones only — a variable of fewer than two dimensions has no
    /// raster to put on a map, and a coordinate variable is an axis rather than
    /// a field. `index` is the handle [`Self::decode_slice`] takes.
    ///
    /// Empty for a message container — see [`Self::addressing`].
    ///
    /// Never canceled: it returns no error, so a cancel flag in force is not
    /// read, and the listing is always whole (#2337). A coordinate a note
    /// reads that the source fails to give, such as a Zarr chunk not fetched
    /// yet, is named in [`VariableInfo::notes_not_read`] rather than failing
    /// the listing (#2575).
    pub fn variables(&self) -> Vec<VariableInfo> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Vec::new(),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Vec::new(),
            // A Zarr store also says which coordinate chunks it never wrote
            // (#1305), which only its keyed source can answer.
            #[cfg(feature = "zarr")]
            Reader::Arrays(a) => {
                let mut asked = HashMap::new();
                listing(
                    a.source.as_ref(),
                    Some(&a.format),
                    &mut |v, y, x, not_read| {
                        a.coordinates_not_written(v, [y, x], &mut asked, not_read)
                    },
                )
            }
            #[cfg(all(any(feature = "netcdf", feature = "geotiff"), not(feature = "zarr")))]
            Reader::Arrays(a) => {
                listing(a.source.as_ref(), Some(&a.format), &mut |_, _, _, _| None)
            }
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Vec::new(),
        }
    }

    /// Whether `u` and `v` are the two components of one vector, read from
    /// the parameter each names (#1049): the note a host puts beside arrows
    /// drawn from a pair that is not one.
    ///
    /// `u` and `v` index what [`Self::addressing`] says this container is
    /// addressed by: messages for GRIB, compared by the names their
    /// parameter tables give them, and the [`Self::variables`] list for
    /// NetCDF and Zarr, compared by each variable's CF `standard_name`. The
    /// rule, and every table it covers, is [`fieldglass_core::vector_pair`]'s.
    ///
    /// [`VectorPairing::Unknown`] when a field has no name to read and its
    /// partner does not settle it: a GRIB parameter no table names (the
    /// `Parameter 0/2/250` [`Self::message`] shows is a stand-in, not a
    /// name), one its table names only with a placeholder such as
    /// `Experimental product`, a message with no parameter codes, or a
    /// variable with no `standard_name`. A variable's `long_name` is not
    /// read: it is free text, and two unrelated ones can read as a pair.
    ///
    /// Not a gate. `render::vector_polylines` draws a pair that is not one,
    /// and the answer here is what a host says beside it. It is about the
    /// parameters alone: two fields at different levels or times still pair.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchMessage`] when either index is past the end of the
    /// messages or the variables.
    #[cfg_attr(
        not(any(
            feature = "grib1",
            feature = "grib2",
            feature = "netcdf",
            feature = "zarr",
            feature = "geotiff"
        )),
        allow(unused_variables)
    )]
    pub fn vector_pairing(&self, u: u32, v: u32) -> Result<VectorPairing, Error> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => self.message_vector_pairing(u, v),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => self.message_vector_pairing(u, v),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => vector_pairing_of(a.source.as_ref(), u, v),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "vector_pairing",
                "report_elements",
            )),
        }
    }

    /// The frame arrows from fields `u` and `v` are drawn in, and what it
    /// rests on (#2199): what `render::VectorOptions::component_frame` takes,
    /// and what a host says beside the arrows.
    ///
    /// `u` and `v` are addressed as [`Self::vector_pairing`]'s are. Each
    /// field's own frame is read from what the file states:
    ///
    /// * a GRIB message, from its resolution flag (GRIB1 GDS octet 17, GRIB2
    ///   Flag Table 3.3, bit 5), [`MessageInfo::component_frame`];
    /// * a NetCDF or Zarr variable, from a `GRIB_uvRelativeToGrid` attribute
    ///   of `0` or `1`, which cfgrib copies from the GRIB flag, and from its
    ///   CF `standard_name` (`x_wind` along the grid, `eastward_wind` east and
    ///   north). cfgrib names a u component `eastward_wind` from its parameter
    ///   alone, so where the two disagree the GRIB attribute is followed, the
    ///   basis is [`FrameBasis::Repaired`](crate::FrameBasis::Repaired), and
    ///   [`VectorFrame::note_on`](crate::VectorFrame::note_on) says so on a
    ///   grid where the frame is in question.
    ///
    /// A pair that states two different frames is refused, as
    /// [`component_frame`](crate::component_frame) refuses it, and a field
    /// that states none takes its partner's. Where neither states one, a
    /// variable of a WRF file (one whose global `MAP_PROJ` names a projection
    /// Fieldglass places) is read along the model grid, which is how WRF
    /// writes its winds ([`FrameBasis::Convention`](crate::FrameBasis::Convention)),
    /// and anything else as east and north
    /// ([`FrameBasis::Unstated`](crate::FrameBasis::Unstated)). Unless a
    /// frame is requested, both say so in
    /// [`VectorFrame::note_on`](crate::VectorFrame::note_on) on a grid where
    /// the frame is in question, which is not a latitude/longitude grid or a
    /// list of cells such as ICON's (`note_on` names the grids).
    /// `requested`, when given,
    /// replaces the frame and leaves the basis as the file has it.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchMessage`] when either index is past the end of the
    /// messages or the variables, and [`Error::Unsupported`] when the two
    /// state different frames. A failure of the source reading a GRIB1
    /// message's data section header or PDS extension, as
    /// [`Session::message`] reads them, is that failure (#2512): [`Error::ShortRead`], [`Error::NotFetched`],
    /// [`Error::Canceled`], or [`Error::Decode`] for an I/O error.
    #[cfg(any(feature = "render", feature = "analysis"))]
    #[cfg_attr(
        not(any(
            feature = "grib1",
            feature = "grib2",
            feature = "netcdf",
            feature = "zarr",
            feature = "geotiff"
        )),
        allow(unused_variables)
    )]
    pub fn vector_frame(
        &self,
        u: u32,
        v: u32,
        requested: Option<crate::ComponentFrame>,
    ) -> Result<crate::VectorFrame, Error> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => self.message_vector_frame(u, v, requested),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => self.message_vector_frame(u, v, requested),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => {
                let source = a.source.as_ref();
                let vars = renderable_arrays(source.group());
                let read = |index: u32| -> Result<(String, crate::align::FrameStatement), Error> {
                    let var = vars.get(index as usize).ok_or(Error::NoSuchMessage {
                        index,
                        count: u32::try_from(vars.len()).unwrap_or(u32::MAX),
                    })?;
                    Ok((var.name.clone(), variable_frame(source, &var.name)))
                };
                let (u, v) = (read(u)?, read(v)?);
                crate::VectorFrame::resolve((&u.1, &v.1), (&u.0, &v.0), requested)
            }
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "vector_frame",
                "report_elements",
            )),
        }
    }

    /// [`Self::vector_frame`] for a message container, whose messages each
    /// state their frame or none.
    #[cfg(all(
        any(feature = "render", feature = "analysis"),
        any(feature = "grib1", feature = "grib2")
    ))]
    fn message_vector_frame(
        &self,
        u: u32,
        v: u32,
        requested: Option<crate::ComponentFrame>,
    ) -> Result<crate::VectorFrame, Error> {
        use crate::align::FrameStatement;
        let read = |index: u32| -> Result<(String, FrameStatement), Error> {
            let stated = self.message(index)?.component_frame();
            Ok((format!("message {index}"), FrameStatement::stated(stated)))
        };
        let (u, v) = (read(u)?, read(v)?);
        crate::VectorFrame::resolve((&u.1, &v.1), (&u.0, &v.0), requested)
    }

    /// [`Self::vector_pairing`] for a message container.
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    fn message_vector_pairing(&self, u: u32, v: u32) -> Result<VectorPairing, Error> {
        let (u, v) = (self.table_name(u)?, self.table_name(v)?);
        Ok(fieldglass_core::vector_pair::pairing_of_parameter_names(u, v).into())
    }

    /// The name message `index`'s parameter table gives its parameter, or
    /// `None` when no table names it or it has no parameter codes. Unlike
    /// [`MessageInfo::parameter`], never the `Parameter d/c/n` placeholder,
    /// and it builds no [`MessageInfo`].
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    fn table_name(&self, index: u32) -> Result<Option<&'static str>, Error> {
        let i = self.check_index(index)?;
        let name = match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(r) => grib1_entry(&r.messages()[i]).map(|p| p.name),
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => {
                let msg = &r.messages()[i];
                msg.pds().common().and_then(|common| {
                    fieldglass_grib2::lookup_parameter(
                        msg.ids().originator(),
                        msg.is().discipline,
                        common.parameter_category,
                        common.parameter_number,
                    )
                    .map(|(_, long, _)| long)
                })
            }
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(_) => None,
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => None,
        };
        Ok(name.filter(|n| !n.is_empty()))
    }

    /// Whether `u` and `v` are at one level and one time, from one run and
    /// one ensemble member (#1140), and one kind of ensemble field (#1794):
    /// the note a host puts beside arrows drawn from two fields that are not,
    /// such as a u at 10 m with a v at 850 hPa, a u and a v six hours apart,
    /// member 1's u with member 7's v, or the ensemble mean's u with member
    /// 7's v.
    ///
    /// Beside [`Self::vector_pairing`], which reads the parameters alone and
    /// says nothing about levels or times. `u` and `v` index what it indexes:
    /// messages for GRIB and the [`Self::variables`] list for NetCDF and Zarr.
    /// What is compared, and how each side is worded, is
    /// [`VectorMismatch`]'s. A NetCDF or Zarr variable is compared on the
    /// coordinates it is held at whatever the slice; which positions a host
    /// holds the other axes at is the host's, so a level or time it picks
    /// along an axis of more than one value is not seen here.
    ///
    /// Not a gate, as [`Self::vector_pairing`] is not: `render::vector_polylines`
    /// draws the two whatever this says. A host asks it once the arrows are
    /// drawn, after the grid and component-frame refusals, which are the more
    /// basic mismatches.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchMessage`] when either index is past the end of the
    /// messages or the variables; [`Error::WrongAddressing`] for a container
    /// addressed by features (BUFR), which has neither. [`Error::Canceled`]
    /// under a set cancel flag while it reads the coordinates a variable is
    /// held at (#2337), or while it places a message's §3.101 grid from
    /// coordinates (#2324). A failure of the source reading a GRIB1 message's data section header or
    /// PDS extension, as [`Session::message`] reads them, is that failure
    /// (#2512): [`Error::ShortRead`], [`Error::NotFetched`],
    /// [`Error::Canceled`], or [`Error::Decode`] for an I/O error. So is any
    /// other failure of the source reading the coordinates a variable is
    /// held at, or those a §3.101 grid is placed from (#2522):
    /// [`Error::ShortRead`], [`Error::NotFetched`], or [`Error::Decode`] for
    /// an I/O error.
    #[cfg_attr(
        not(any(
            feature = "grib1",
            feature = "grib2",
            feature = "netcdf",
            feature = "zarr",
            feature = "geotiff"
        )),
        allow(unused_variables)
    )]
    pub fn vector_mismatch(&self, u: u32, v: u32) -> Result<VectorMismatch, Error> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => self.message_vector_mismatch(u, v),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => self.message_vector_mismatch(u, v),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => vector_mismatch_of(a.source.as_ref(), u, v),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "vector_mismatch",
                "report_elements",
            )),
        }
    }

    /// [`Self::vector_mismatch`] for a message container, from the two
    /// messages' [`MessageInfo`].
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    fn message_vector_mismatch(&self, u: u32, v: u32) -> Result<VectorMismatch, Error> {
        let (u, v) = (self.message(u)?, self.message(v)?);
        Ok(VectorMismatch {
            level: message_level_mismatch(&u, &v),
            time: message_time_mismatch(&u, &v),
            run: message_run_mismatch(&u, &v),
            ensemble: message_ensemble_mismatch(&u, &v),
            derived_forecast: message_derived_mismatch(&u, &v),
        })
    }

    /// Decode one 2-D slice of a variable into the same [`Field`]
    /// [`Self::decode`] returns.
    ///
    /// `y_dim` and `x_dim` index into the variable's own `dims`, and
    /// `selection` holds every other axis at a step, by the axis's name
    /// (#1075). The rules are [`Selection`]'s: each held axis of more than one
    /// step is named, by index or by coordinate value, and the two drawn axes
    /// are not.
    ///
    /// A held axis left out is [`Error::InvalidOption`] rather than a guess:
    /// silently defaulting the unstated axes to zero is how a host renders the
    /// first time step and labels it the last. A slice across an axis of
    /// length 0, drawn or held (an unlimited `time` with no records), has no
    /// cells and is [`Error::Unsupported`] naming that axis, rather than a
    /// field with no pixels to paint (#1425).
    ///
    /// A coordinate that states it is a latitude, by `units` such as
    /// `degrees_north` or by `standard_name = "latitude"`, and holds a value
    /// more than 0.001° past a pole is wrong per CF, so the slice is
    /// [`Error::Decode`] naming the values (#1305), as `plan_window` (a Zarr build)
    /// refuses a box over it. A coordinate read as a latitude only by its name
    /// or its `axis` still decodes, placed nowhere.
    ///
    /// The returned field is not special: `render`, `probe`, `contours`,
    /// `combine`, `warp` and `palette` take it exactly as they take a decoded
    /// message. That is the whole reason the addressing split stops here.
    // Every parameter is read by the arrays arm alone, so a GRIB-only build
    // sees a signature it cannot use. Kept in the signature regardless: the API
    // a host compiles against must not change shape with the feature set, or a
    // build without NetCDF would not be the same crate.
    pub fn decode_slice(
        &self,
        variable: u32,
        y_dim: u32,
        x_dim: u32,
        selection: &Selection,
        options: &DecodeOptions,
    ) -> Result<Field, Error> {
        self.decode_slice_unlocated(variable, y_dim, x_dim, selection, options)
            .map_err(|e| e.at(self.variable_location(variable)))
    }

    /// [`decode_slice`](Self::decode_slice), before its error says which
    /// variable.
    #[cfg_attr(
        not(any(feature = "netcdf", feature = "zarr", feature = "geotiff")),
        allow(unused_variables)
    )]
    fn decode_slice_unlocated(
        &self,
        variable: u32,
        y_dim: u32,
        x_dim: u32,
        selection: &Selection,
        options: &DecodeOptions,
    ) -> Result<Field, Error> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Err(wrong_addressing(
                Addressing::Messages,
                "decode_slice",
                "decode",
            )),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Err(wrong_addressing(
                Addressing::Messages,
                "decode_slice",
                "decode",
            )),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "decode_slice",
                "report",
            )),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => {
                let slice = a.slice_cells(variable, y_dim, x_dim, selection)?;
                let placement = &slice.placement;
                let declared = placement.geometry.label().to_string();
                Ok(build_field(
                    &slice.cells,
                    slice.ni,
                    slice.nj,
                    &placement.geometry,
                    placement.scan.unwrap_or_else(Scan::north_down),
                    &declared,
                    Some(slice.name),
                    slice.units,
                    options,
                ))
            }
        }
    }

    /// The cells of one slice, as [`Self::decode_slice`] reads them, before
    /// it packs them into a [`Field`]: one entry a cell, row by row in the
    /// order the container stores them, `None` for a cell with no value.
    ///
    /// For a host that keeps a slice as the `Option<f64>` a cell the render
    /// calls take, beside the placement [`Self::place_slice`] gives. Packing
    /// into a dense array and a mask, then reading them back, costs two
    /// passes over every cell and buffers the size of the slice, which is
    /// about a sixth of a second for 15 million cells (#1807).
    ///
    /// The cells are the field's: a cell is `None` exactly where the field's
    /// mask is `0`, which includes a value that is not finite, and every
    /// other cell holds the field's value as `f64`. The arguments and every
    /// error are [`Self::decode_slice`]'s, the error naming the variable.
    // As on `decode_slice`, every parameter is read by the arrays arm alone.
    pub fn decode_slice_cells(
        &self,
        variable: u32,
        y_dim: u32,
        x_dim: u32,
        selection: &Selection,
    ) -> Result<Vec<Option<f64>>, Error> {
        self.decode_slice_cells_unlocated(variable, y_dim, x_dim, selection)
            .map_err(|e| e.at(self.variable_location(variable)))
    }

    /// [`decode_slice_cells`](Self::decode_slice_cells), before its error
    /// says which variable.
    #[cfg_attr(
        not(any(feature = "netcdf", feature = "zarr", feature = "geotiff")),
        allow(unused_variables)
    )]
    fn decode_slice_cells_unlocated(
        &self,
        variable: u32,
        y_dim: u32,
        x_dim: u32,
        selection: &Selection,
    ) -> Result<Vec<Option<f64>>, Error> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Err(wrong_addressing(
                Addressing::Messages,
                "decode_slice_cells",
                "decode",
            )),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Err(wrong_addressing(
                Addressing::Messages,
                "decode_slice_cells",
                "decode",
            )),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "decode_slice_cells",
                "report",
            )),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => {
                let mut cells = a.slice_cells(variable, y_dim, x_dim, selection)?.cells;
                // Written only where a cell changes: most cells are values,
                // and a pass that rewrote all of them would cost as much as
                // the read beside it on a large slice.
                for cell in &mut cells {
                    if cell.is_some_and(|v| !is_a_value(v)) {
                        *cell = None;
                    }
                }
                Ok(cells)
            }
        }
    }

    /// The step a `selection` holds each axis of a variable at, by the rules
    /// [`Selection`] states, as a list of one index per axis in the variable's
    /// order (#1075).
    ///
    /// `drawn` names the axes read whole, as positions in the variable's
    /// axes: a slice's `[y_dim, x_dim]`, a line's `[along_dim]`. Their entries
    /// are `0`. This is how a host shows which step a [`Pick::Value`] found,
    /// and how it keys a cache of slices by the step rather than by the words
    /// that chose it. [`Selection::from_indices`] turns the list back.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a message stream;
    /// [`Error::NoSuchMessage`] for a variable index outside
    /// [`variables`](Self::variables); [`Error::InvalidOption`] for a drawn
    /// axis outside the variable's rank, or a `selection` the rules of
    /// [`Selection`] refuse; and a read failure of a coordinate a
    /// [`Pick::Value`] is looked up in. An index past the end of its axis is
    /// not refused here: the call that reads the step refuses it.
    #[cfg_attr(
        not(any(feature = "netcdf", feature = "zarr", feature = "geotiff")),
        allow(unused_variables)
    )]
    pub fn resolve_selection(
        &self,
        variable: u32,
        drawn: &[u32],
        selection: &Selection,
    ) -> Result<Vec<u32>, Error> {
        let resolved = match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Err(wrong_addressing(
                Addressing::Messages,
                "resolve_selection",
                "decode",
            )),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Err(wrong_addressing(
                Addressing::Messages,
                "resolve_selection",
                "decode",
            )),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "resolve_selection",
                "report",
            )),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => {
                let source = a.source.as_ref();
                let vars = renderable_arrays(source.group());
                let var = vars.get(variable as usize).ok_or(Error::NoSuchMessage {
                    index: variable,
                    count: u32::try_from(vars.len()).unwrap_or(u32::MAX),
                })?;
                let rank = var.dims.len();
                let mut axes = Vec::with_capacity(drawn.len());
                for &d in drawn {
                    let d = d as usize;
                    if d >= rank {
                        return Err(Error::invalid_option(format!(
                            "{} has {}, so axis {d} is outside them",
                            fieldglass_core::quoted(&var.name),
                            counted(rank, "dimension")
                        )));
                    }
                    axes.push(d);
                }
                let what = match axes.len() {
                    1 => "line",
                    2 => "slice",
                    _ => "request",
                };
                selection::resolve(source, &var.name, &var.dims, &axes, selection, what)
            }
        };
        resolved.map_err(|e| e.at(self.variable_location(variable)))
    }

    /// One line through a variable: its values along `along_dim`, with every
    /// other axis held where `selection` says (#172).
    ///
    /// The profile or time series a viewer plots when a user clicks a cell. The
    /// click has already been resolved to a cell by a probe; this reads the
    /// variable through that cell along the axis the user picked, with the
    /// axis's coordinate values to label it against.
    ///
    /// `selection` holds every axis but `along_dim`, by name, by the rules
    /// [`Selection`] states (#1075): a host names the held axes of the slice
    /// on screen and the clicked cell on its two horizontal ones, and leaves
    /// out the axis the line reads along.
    ///
    /// **One region read**, of exactly the points on the line. On a Zarr store
    /// that fetches only the chunks the line crosses, and on a NetCDF file only
    /// the line's bytes or the chunks it crosses (#939).
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a message stream, which has no axes to read
    /// along; [`Error::NoSuchMessage`] for a variable index outside
    /// [`variables`](Self::variables); [`Error::InvalidOption`] for an axis
    /// outside the variable's rank, a `selection` the rules of [`Selection`]
    /// refuse, or an index past the end of its axis; [`Error::Unsupported`]
    /// for a held axis of
    /// length 0, which has no index to hold (#1425); and a decode failure from
    /// the container.
    pub fn decode_line(
        &self,
        variable: u32,
        along_dim: u32,
        selection: &Selection,
        options: &DecodeOptions,
    ) -> Result<Line, Error> {
        self.decode_line_unlocated(variable, along_dim, selection, options)
            .map_err(|e| e.at(self.variable_location(variable)))
    }

    /// [`decode_line`](Self::decode_line), before its error says which
    /// variable.
    fn decode_line_unlocated(
        &self,
        variable: u32,
        along_dim: u32,
        selection: &Selection,
        options: &DecodeOptions,
    ) -> Result<Line, Error> {
        #[cfg(not(any(feature = "netcdf", feature = "zarr", feature = "geotiff")))]
        let _ = (variable, along_dim, selection, options);
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => {
                Err(
                    wrong_addressing(Addressing::Messages, "decode_line", "decode")
                        .with_hint(NO_AXES),
                )
            }
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => {
                Err(
                    wrong_addressing(Addressing::Messages, "decode_line", "decode")
                        .with_hint(NO_AXES),
                )
            }
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "decode_line",
                "report",
            )),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => {
                let source = a.source.as_ref();
                let vars = renderable_arrays(source.group());
                let var = vars.get(variable as usize).ok_or(Error::NoSuchMessage {
                    index: variable,
                    count: u32::try_from(vars.len()).unwrap_or(u32::MAX),
                })?;
                line_through(source, &var.name, along_dim, selection, options)
            }
        }
    }

    /// One line through a combined map (#1208): line `a` combined point by
    /// point with line `b` under `op`, both along the same `along_dim`.
    ///
    /// Each request is what [`Session::decode_line`] takes. With
    /// [`ReadB::Along`] the line runs along an axis of the map and `b` is read
    /// along it too; with [`ReadB::Held`] it runs along a held axis (a time or
    /// a level) and `b` is its one cell at its own position, combined with
    /// every step of `a`. See `line_through_combined` for the rule and what the line is
    /// labeled with (named in prose: it needs `netcdf` or `zarr` as well, and
    /// this method is on every build with `analysis`).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidOption`] when the two requests read along different
    /// axes, [`Error::WrongAddressing`] for a message stream, and otherwise
    /// what [`Session::decode_line`] and `line_through_combined` report.
    #[cfg(feature = "analysis")]
    pub fn decode_line_combined(
        &self,
        a: &LineRequest,
        b: &LineRequest,
        read_b: ReadB,
        op: CombineOp,
        options: &DecodeOptions,
    ) -> Result<Line, Error> {
        #[cfg(not(any(feature = "netcdf", feature = "zarr", feature = "geotiff")))]
        let _ = (a, b, read_b, op, options);
        if a.along_dim != b.along_dim {
            return Err(Error::invalid_option(format!(
                "the two lines of a combined line run along the same axis; `a` reads along \
                 dimension {}, `b` along dimension {}",
                a.along_dim, b.along_dim
            )));
        }
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => {
                Err(
                    wrong_addressing(Addressing::Messages, "decode_line_combined", "decode")
                        .with_hint(NO_AXES),
                )
            }
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => {
                Err(
                    wrong_addressing(Addressing::Messages, "decode_line_combined", "decode")
                        .with_hint(NO_AXES),
                )
            }
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "decode_line_combined",
                "report",
            )),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(arrays) => {
                let source = arrays.source.as_ref();
                let vars = renderable_arrays(source.group());
                let name = |variable: u32| {
                    vars.get(variable as usize).map(|v| v.name.as_str()).ok_or(
                        Error::NoSuchMessage {
                            index: variable,
                            count: u32::try_from(vars.len()).unwrap_or(u32::MAX),
                        },
                    )
                };
                line_through_combined(
                    source,
                    (name(a.variable)?, &a.selection),
                    (name(b.variable)?, &b.selection),
                    a.along_dim,
                    read_b,
                    op,
                    options,
                )
            }
        }
    }

    /// The coordinate values along one axis of a variable, for labeling a plot
    /// of it (#171).
    ///
    /// `variable` is a position in [`Session::variables`] and `dim` a position
    /// in that variable's own axes. See [`axis_values`] for what is read and
    /// what an absent coordinate array means.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a message-addressed file, and whatever
    /// [`axis_values`] reports.
    #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
    pub fn axis_values(&self, variable: u32, dim: u32) -> Result<AxisValues, Error> {
        self.axis_values_unlocated(variable, dim)
            .map_err(|e| e.at(self.variable_location(variable)))
    }

    /// [`axis_values`](Self::axis_values), before its error says which
    /// variable.
    #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
    fn axis_values_unlocated(&self, variable: u32, dim: u32) -> Result<AxisValues, Error> {
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Err(wrong_addressing(
                Addressing::Messages,
                "axis_values",
                "message",
            )),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Err(wrong_addressing(
                Addressing::Messages,
                "axis_values",
                "message",
            )),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "axis_values",
                "report",
            )),
            Reader::Arrays(a) => {
                let source = a.source.as_ref();
                let vars = renderable_arrays(source.group());
                let var = vars.get(variable as usize).ok_or(Error::NoSuchMessage {
                    index: variable,
                    count: u32::try_from(vars.len()).unwrap_or(u32::MAX),
                })?;
                axis_values(source, &var.name, dim)
            }
        }
    }

    /// Where one slice of a variable sits on the Earth, for a host that paints
    /// it itself.
    ///
    /// **This is for placing a slice you are not decoding.** A host that has
    /// decoded one already has the answer:
    /// [`Field::georef`](crate::api::Field::georef) carries the whole
    /// [`GridGeometry`] along with the scan and the family, so
    /// `Source { geometry: Ok(&field.georef.geometry), ni: field.ni, nj: field.nj,
    /// scan: field.georef.scan, family: &field.georef.label }` projects without
    /// any of this — and `place_slice.rs` checks the two give pixel-identical
    /// rasters, so neither is a second opinion.
    ///
    /// What this buys is *not decoding*. A picker drawing a caption, or deciding
    /// whether a variable can be drawn at all, wants where the cells are and not
    /// the values in them — and decoding a slice is the expensive half: on a
    /// NetCDF file or a Zarr store it is every chunk the slice covers.
    ///
    /// `PlacedSlice::source()` then hands the projection pipeline its own input,
    /// so a host never assembles one by hand (#659). Named rather than linked:
    /// that method is behind `render`/`analysis`, and this one is not.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a message stream, which has variables to
    /// slice; [`Error::NoSuchMessage`] for a variable index outside
    /// [`variables`](Self::variables); [`Error::InvalidOption`] when the two
    /// axes are the same or outside the variable's rank; and a decode failure
    /// when the container cannot say where the cells are.
    pub fn place_slice(&self, variable: u32, y_dim: u32, x_dim: u32) -> Result<PlacedSlice, Error> {
        self.place_slice_unlocated(variable, y_dim, x_dim)
            .map_err(|e| e.at(self.variable_location(variable)))
    }

    /// [`place_slice`](Self::place_slice), before its error says which
    /// variable.
    fn place_slice_unlocated(
        &self,
        variable: u32,
        y_dim: u32,
        x_dim: u32,
    ) -> Result<PlacedSlice, Error> {
        // With no array container compiled there is no slice to place, and every
        // arm below refuses — so the arguments are genuinely unused in that build.
        // The same shape `decode` uses for the mirror case.
        #[cfg(not(any(feature = "netcdf", feature = "zarr", feature = "geotiff")))]
        let _ = (variable, y_dim, x_dim);
        match &self.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => Err(wrong_addressing(
                Addressing::Messages,
                "place_slice",
                "message",
            )),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => Err(wrong_addressing(
                Addressing::Messages,
                "place_slice",
                "message",
            )),
            #[cfg(feature = "bufr")]
            Reader::Bufr(_) => Err(wrong_addressing(
                Addressing::Features,
                "place_slice",
                "report",
            )),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(a) => {
                let source = a.source.as_ref();
                let vars = renderable_arrays(source.group());
                let var = vars.get(variable as usize).ok_or(Error::NoSuchMessage {
                    index: variable,
                    count: u32::try_from(vars.len()).unwrap_or(u32::MAX),
                })?;
                let (y, x) = (y_dim as usize, x_dim as usize);
                check_slice_axes(&var.name, &var.dims, y, x)?;
                // The same call `decode_slice` makes, so the geometry a host
                // paints with cannot disagree with the one the field reports —
                // and the same memo, so the second ask is free (ADR-0011).
                Ok(PlacedSlice {
                    placement: a.placement(var, y, x)?,
                    ni: u32::try_from(var.dims[x].length).unwrap_or(u32::MAX),
                    nj: u32::try_from(var.dims[y].length).unwrap_or(u32::MAX),
                })
            }
        }
    }

    /// Where a message's values will land, without decoding them.
    ///
    /// The message-side mirror of [`place_slice`](Self::place_slice), and for
    /// the same reason: **what this buys is not decoding.** An overlay, a
    /// caption, or a decision about whether a message can be drawn wants the
    /// resolved geometry, and decoding is the expensive half — for a spectral
    /// message it is an inverse spherical-harmonic transform, which is seconds
    /// rather than milliseconds.
    ///
    /// **Resolved, not declared**, which is the difference from
    /// [`message`](Self::message)'s [`MessageInfo::grid`]. A family that carries
    /// no raster of its own — spectral coefficients, HEALPix pixels — declares a
    /// grid nothing can place a point on, and its values land on the synthesized
    /// global lat/lon raster instead. This reports the raster: the same
    /// [`Georef`] [`decode`](Self::decode) puts on the field, so a host that
    /// paints an overlay before decoding cannot disagree with the field it later
    /// draws. `place_message_agrees_with_decode.rs` holds the two to that over
    /// the whole fixture corpus — geometry, family, dimensions, scan and bounds.
    ///
    /// **A grid can be real where a single 2-D field is not.** A message whose
    /// values are not one scalar per grid point — the GRIB1 true
    /// `matrixOfValues` form, GRIB2 bi-Fourier coefficients — has a genuine
    /// grid, so this succeeds, while `decode` refuses and names the call that
    /// reads them. That is not the two disagreeing: this answers about the
    /// grid, `decode` about a field of scalars. A host deciding whether it can
    /// *draw* a message therefore needs `decode`'s answer and not only this
    /// one. The corpus test pins that set by packing family so a new member has
    /// to be acknowledged.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a container of arrays, which has slices to
    /// place rather than messages; [`Error::NoSuchMessage`] for an index outside
    /// [`count`](Self::count). A GRIB1 message that carries no grid
    /// description gets the refusal `decode` gives it: [`Error::Decode`] when
    /// its grid number is 255, which says the grid is in that description,
    /// and [`Error::Unsupported`] when it names a predefined grid this build
    /// does not know (#1061). [`Error::Canceled`] under a set cancel flag
    /// while it places a §3.101 grid from coordinates (#2324), and any other
    /// failure of the source reading those coordinates (#2522):
    /// [`Error::ShortRead`], [`Error::NotFetched`], or [`Error::Decode`] for
    /// an I/O error.
    pub fn place_message(&self, index: u32) -> Result<Georef, Error> {
        self.place_message_unlocated(index)
            .map_err(|e| e.at(ErrorLocation::message(index)))
    }

    /// [`place_message`](Self::place_message), before its error says which
    /// message.
    fn place_message_unlocated(&self, index: u32) -> Result<Georef, Error> {
        // Before the range check, for the reason `message` explains.
        #[cfg(feature = "bufr")]
        if matches!(self.reader, Reader::Bufr(_)) {
            return Err(wrong_addressing(
                Addressing::Features,
                "place_message",
                "report",
            ));
        }
        #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
        if matches!(self.reader, Reader::Arrays(_)) {
            return Err(wrong_addressing(
                Addressing::Variables,
                "place_message",
                "place_slice",
            ));
        }
        #[cfg(any(feature = "grib1", feature = "grib2"))]
        {
            let i = self.check_index(index)?;
            // The grid a synthesized family lands on, asked of the format crate
            // as metadata — this reads the GDS, where `decode`'s
            // `synthesize_message_global` runs the transform. The two answer the
            // same question and the corpus test holds them to it.
            let synthesis = match &self.reader {
                #[cfg(feature = "grib1")]
                Reader::Grib1(r) => r.synthesis_grid(i),
                #[cfg(feature = "grib2")]
                Reader::Grib2(r) => r.synthesis_grid(i),
                #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
                Reader::Arrays(_) => {
                    return Err(wrong_addressing(
                        Addressing::Variables,
                        "place_message",
                        "place_slice",
                    ));
                }
                #[cfg(feature = "bufr")]
                Reader::Bufr(_) => {
                    return Err(wrong_addressing(
                        Addressing::Features,
                        "place_message",
                        "report",
                    ));
                }
            };
            if let Some(grid) = synthesis {
                return Ok(synthesized_georef(grid));
            }
            match &self.reader {
                #[cfg(feature = "grib1")]
                Reader::Grib1(r) => {
                    let msg = &r.messages()[i];
                    let gds = msg.gds().ok_or_else(|| grib1_no_grid(msg))?;
                    // `raster_bounds`, not `bounds`: this is where the values
                    // land, and a reduced grid's values land on the widened
                    // raster.
                    Ok(Georef::from_container(
                        &GridGeometry::from(gds),
                        grib1_scan(msg),
                        &gds.grid_type_name(),
                        gds.raster_bounds(),
                        grib1_without_geometry(gds),
                        gds.dimensions(),
                    )
                    .with_points_per_row(gds.points_per_row()))
                }
                #[cfg(feature = "grib2")]
                Reader::Grib2(r) => {
                    // Placed by coordinates from outside the message, when
                    // this session has them (ADR-0019).
                    if let Some(placed) = self.unstructured_placement(r, i)? {
                        return Ok((*placed).clone());
                    }
                    let msg = &r.messages()[i];
                    // A grid the reader refuses to place lands nowhere, as
                    // `MessageInfo::placement` says (#2103).
                    let refused = grib2_refused_placement(msg);
                    let mut placed = Georef::from_container(
                        &GridGeometry::from(msg.gds()),
                        grib2_scan(msg),
                        &msg.gds().template_name(),
                        msg.gds().raster_bounds(),
                        refused
                            .as_ref()
                            .map_or_else(|| grib2_without_geometry(msg.gds()), |(p, _)| *p),
                        msg.gds().dimensions(),
                    )
                    .with_points_per_row(msg.gds().points_per_row());
                    if refused.is_some() {
                        placed.reprojectable = false;
                        placed.supports = GridSupport::default();
                    }
                    Ok(placed)
                }
                #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
                Reader::Arrays(_) => Err(wrong_addressing(
                    Addressing::Variables,
                    "place_message",
                    "place_slice",
                )),
                #[cfg(feature = "bufr")]
                Reader::Bufr(_) => Err(wrong_addressing(
                    Addressing::Features,
                    "place_message",
                    "report",
                )),
            }
        }
        // No GRIB decoder, so no message to place — the mirror of `message`.
        #[cfg(not(any(feature = "grib1", feature = "grib2")))]
        {
            let _ = index;
            Err(wrong_addressing(
                Addressing::Variables,
                "place_message",
                "place_slice",
            ))
        }
    }

    /// Resample a field onto a geographic box, without painting it.
    ///
    /// This is the render pipeline split at the paint step: a GPU host wants
    /// the resampled *values*, so restyling never re-decodes. The output raster
    /// is [`WarpOptions::width`] × [`WarpOptions::height`] when the caller names
    /// one (#465). Otherwise it is the raster the render path's
    /// Equirectangular target derives for the same window, without that
    /// target's 720-pixel display floor, since these are values for the host
    /// to draw (#2688):
    ///
    /// - A lat/lon or Gaussian grid of square cells, whose step between
    ///   columns is within 0.1% of its step between rows (for a Gaussian
    ///   grid, 90° over its `N`), with no window is its `ni × nj`. Over a
    ///   [`WarpOptions::bounds`] window it is the grid columns the window
    ///   covers, by the share of the grid's own longitude span it spans, at
    ///   least one and at most `ni`, with the rows the window's shape gives
    ///   them, scaled as `ni × nj` is to the grid's own window. A 1° square on
    ///   a global 0.25° grid is 4 × 4, where it used to be 1440 × 721. The
    ///   grid's own window named as a window is its `ni × nj`. The height is
    ///   held to the rows the grid has in the window, both edges scaled down
    ///   together, each keeping at least one value: a window narrower than
    ///   one column would otherwise be that column at the rows its shape
    ///   gives it, and 0.01° by 50° is 1 × 200 on that grid, not 1 × 5007
    ///   (#2703). A grid with a single row is held to its `max(ni, nj)`.
    /// - Any other array grid, rotated or projected, or a lat/lon or
    ///   Gaussian grid whose cells are not square (#2706), with no window is
    ///   its `ni × nj` too. Its `ni × nj` is not its shape in degrees, so over a
    ///   window it takes the window's shape in degrees, as the render path
    ///   draws it (#2683): about its `ni × nj` cells over its own window, and
    ///   the share of those columns a window covers. HRRR's 1799 × 1059 is
    ///   1799 × 1059 with no window, 2105 × 905 with its own window named, and
    ///   1697 × 748 over 24°N to 50°N by 125°W to 66°W. Its own window named
    ///   as a window is therefore not the raster it has with none. Its height
    ///   is held to the rows its raster over its own window has in the
    ///   window, at most one a cell (#2703).
    /// - A lookup grid with two rows and columns or more keeps its `ni × nj`.
    ///
    /// A default other than the field's own `ni × nj` is held to
    /// [`render::MAX_DERIVED_RASTER_PIXELS`](crate::render::MAX_DERIVED_RASTER_PIXELS),
    /// keeping its shape. A caller that wants the old size names it: `width`
    /// and `height` set to the field's `ni` and `nj`. The default needs a
    /// field holding one value per cell of its stated shape; one that does not
    /// is refused as [`Error::InvalidOption`] (#913).
    ///
    /// A lookup grid with a single row or column is a list of cells, not a
    /// raster: an ICON field placed by its CLAT and CLON is 542,040 cells by
    /// one row. Its `ni × nj` would be a raster one row tall, on the edge of
    /// the window, with no pixel inside the grid. Its default is instead as
    /// many pixels as it has cells, in the proportions of the window in
    /// degrees, as [`crate::RenderOptions`]' lat/lon map targets size it. Each
    /// edge keeps at least one pixel and at most one a cell, and the raster
    /// is held to [`render::MAX_DERIVED_RASTER_PIXELS`](crate::render::MAX_DERIVED_RASTER_PIXELS).
    /// ICON-D2 warps to 941 × 576 over its own extent (#2083). With no window
    /// named, the cells of a lookup grid that have a position and enclose no
    /// area, a single cell or cells that share a latitude or a longitude, are
    /// drawn over a square of their longer side centered on them, or of 1°
    /// for a single cell, clipped at the poles, and [`Warped::bounds`] is
    /// that window: one cell at 89.9°N is drawn over 89.4°N to 90°N. That holds
    /// for a list of cells and for a 2-D grid whose coordinates leave
    /// positions on one parallel or meridian only, or on one cell (#2614).
    /// Cells closer than a fiftieth of the grid's own nearest spacing across
    /// the line, whatever cutoff the grid's index sets, such as a column
    /// stored as float32, are on it (#2630, #2651). The window is
    /// `core`'s [`GridGeometry::render_window`](fieldglass_core::GridGeometry::render_window).
    ///
    /// A lookup grid where nearly all cells with a position share it with
    /// another (about 95% or more of those sampled) measures no spacing between cells, so a nearest-cell lookup draws
    /// nothing. It is refused as [`Error::Unsupported`], with a window named
    /// or not (#2630).
    ///
    /// A grid nothing places — one whose numbers built no geometry, a slice no
    /// coordinates place, a planar grid with degenerate parameters — is
    /// refused as [`Error::Unsupported`] with the message the render path
    /// gives it, whether or not [`WarpOptions::bounds`] names a window. A
    /// window says where to look, not where the grid is (#843). So is a field
    /// whose placement is [`GridUnresolved`](crate::Placement::GridUnresolved), before anything else.
    #[cfg(feature = "render")]
    pub fn warp(&self, field: &Field, options: &WarpOptions) -> Result<Warped, Error> {
        field.georef.check_drawable()?;
        warp_field(field, options)
    }

    /// [`warp`](Self::warp) for a field decoded to draw (#1082), on the grid it
    /// was decoded onto — the derived one, above reduction zero.
    ///
    /// The output is display values, as `warp`'s always are, so nothing here
    /// needs the full field: the window and the raster size are the caller's,
    /// and the cells are sampled from the coarse grid by its own geometry.
    /// With no size named, the raster is sized by `warp`'s rule from the
    /// coarse grid's own `ni × nj` and geometry (#2688).
    ///
    /// # Errors
    ///
    /// As [`warp`](Self::warp).
    #[cfg(feature = "render")]
    pub fn warp_display(
        &self,
        field: &DisplayField,
        options: &WarpOptions,
    ) -> Result<Warped, Error> {
        field.georef.check_drawable()?;
        warp_cells(&Cells::from(field), options)
    }

    /// The color decision, as data (ADR-0006 decision 3). The CPU painter
    /// reads the same value, so it is the oracle a GPU path is checked against
    /// rather than a second color implementation.
    ///
    /// The domain is the range [`crate::color_range()`] chooses. A field with
    /// no present cell and an automatic range has none, and is not refused
    /// (#1155): the palette spans a placeholder domain no cell reads, since
    /// every cell of such a field is masked. [`Session::render`] reports that
    /// as a `null` [`ColorRange`].
    ///
    /// # Errors
    ///
    /// [`Error::InvalidOption`] for an unknown colormap or scale, and for a
    /// range the rule refuses, with the refusal's fields on it.
    #[cfg(feature = "render")]
    pub fn palette(&self, field: &Field, options: &PaletteOptions) -> Result<Palette, Error> {
        build_palette(field.stats.min.zip(field.stats.max), options).map(|(palette, _)| palette)
    }

    /// [`palette`](Self::palette) for a field decoded to draw (#1082), with its
    /// automatic range taken from **the full field's** statistics, which the
    /// caller supplies, never from the display field's own values.
    ///
    /// A wavelet low-pass trims some of a field's extremes and overshoots
    /// others, so a coarse field's own range is not the file's, and two viewers
    /// at different reductions would get different colors for the same
    /// message. `full` is therefore the
    /// [`Stats`] of the same message decoded with [`decode`](Self::decode), held
    /// from an earlier full decode (the rule #880 settled: the automatic range
    /// is the whole decoded field's). A display cell outside it takes the end's
    /// color, as any out-of-range cell does, except under a zero-width range,
    /// where every cell takes the ramp's middle color (#2669).
    ///
    /// `full` may be `None` when [`PaletteOptions::min`] and
    /// [`PaletteOptions::max`] are both given, since the range needs no data
    /// then.
    ///
    /// # Errors
    ///
    /// As [`palette`](Self::palette), and [`Error::InvalidOption`] when an end
    /// is left to the data and `full` is `None`, or states no range while the
    /// display field has present cells, or is not a range (an end missing, not
    /// finite, or the minimum above the maximum).
    #[cfg(feature = "render")]
    pub fn palette_display(
        &self,
        field: &DisplayField,
        full: Option<&Stats>,
        options: &PaletteOptions,
    ) -> Result<Palette, Error> {
        let extremes =
            crate::full_field_extremes(full, field.mask.contains(&1), options.min, options.max)?;
        build_palette(extremes, options).map(|(palette, _)| palette)
    }

    /// The range [`palette`](Self::palette) spans for the same `options`, with
    /// the cells of `field` counted against it (#1156).
    ///
    /// It is the [`Raster::range`] [`render`](Self::render) reports for the
    /// same field and options, counts included, without painting: a GPU host
    /// colors from the palette and labels its legend from this. The counts
    /// cost one pass over the field.
    ///
    /// # Errors
    ///
    /// As [`palette`](Self::palette), with the same `RangeRefusal`.
    #[cfg(feature = "render")]
    pub fn palette_range(
        &self,
        field: &Field,
        options: &PaletteOptions,
    ) -> Result<ColorRange, Error> {
        self.palette_with_range(field, options)
            .map(|(_, range)| range)
    }

    /// [`palette_range`](Self::palette_range) for a field decoded to draw: the
    /// range [`palette_display`](Self::palette_display) spans, from the full
    /// field's `full` statistics, with the display field's cells counted. It
    /// is the range [`render_display`](Self::render_display) reports.
    ///
    /// # Errors
    ///
    /// As [`palette_display`](Self::palette_display).
    #[cfg(feature = "render")]
    pub fn palette_display_range(
        &self,
        field: &DisplayField,
        full: Option<&Stats>,
        options: &PaletteOptions,
    ) -> Result<ColorRange, Error> {
        self.palette_display_with_range(field, full, options)
            .map(|(_, range)| range)
    }

    /// [`palette`](Self::palette) and [`palette_range`](Self::palette_range) in
    /// one call: the palette and the range it spans, with the cells of
    /// `field` counted against it (#1196).
    ///
    /// The palette is built once. Calling the two separately builds it twice
    /// (the colormap resolved, a `colormap_table` text parsed, the lookup
    /// table filled), since the count needs one too. This is what a browser
    /// host binds, so it is the call the perf harness measures. The pair equals
    /// what the two separate calls return.
    ///
    /// # Errors
    ///
    /// As [`palette_range`](Self::palette_range): the refusals of
    /// [`palette`](Self::palette), and a field whose values are not one per
    /// cell.
    #[cfg(feature = "render")]
    pub fn palette_with_range(
        &self,
        field: &Field,
        options: &PaletteOptions,
    ) -> Result<(Palette, ColorRange), Error> {
        count_range(
            &Cells::from(field),
            field.stats.min.zip(field.stats.max),
            options,
        )
    }

    /// [`palette_with_range`](Self::palette_with_range) for a field decoded to
    /// draw: [`palette_display`](Self::palette_display) and
    /// [`palette_display_range`](Self::palette_display_range) from one build.
    ///
    /// # Errors
    ///
    /// As [`palette_display`](Self::palette_display), and a field whose values
    /// are not one per cell.
    #[cfg(feature = "render")]
    pub fn palette_display_with_range(
        &self,
        field: &DisplayField,
        full: Option<&Stats>,
        options: &PaletteOptions,
    ) -> Result<(Palette, ColorRange), Error> {
        let extremes =
            crate::full_field_extremes(full, field.mask.contains(&1), options.min, options.max)?;
        count_range(&Cells::from(field), extremes, options)
    }

    /// Paint a field to RGBA on the CPU. The fallback path: a GPU host colors
    /// from [`Session::palette`] instead. The raster is the field's `ni × nj`,
    /// so a field not holding one value per cell is refused (#913), and so is
    /// one with no cells, as [`Error::Unsupported`]: a raster with no pixels is
    /// one a browser's `ImageData` throws on (#1425). A field whose placement
    /// is [`GridUnresolved`](crate::Placement::GridUnresolved) is refused as [`Error::Unsupported`]
    /// before anything else: its one row of cells is not a picture of its grid.
    /// Nor is a lookup grid with a single row or column once it is placed, such
    /// as an ICON field with its CLAT and CLON: it is refused as
    /// [`Error::Unsupported`] too, and [`warp`](Self::warp) draws it (#2083).
    /// Its [`GridSupport::source_view`](crate::GridSupport::source_view) says
    /// so beforehand.
    ///
    /// **`orientation` composes with the field's own row order, it does not
    /// replace it.** Grid point `(i, j)` paints at pixel `(i, j)`, so a field
    /// stored south-to-north (`jScansPositively`) arrives upside down on a
    /// canvas whose first row is the top; [`Orientation::NorthUp`] therefore
    /// turns it over, and [`Orientation::Flipped`] asks for the other one. This
    /// is the same question [`Scan::source_rows`] answers for
    /// [`crate::render::probe_pixel`] and [`crate::render::overlay_polylines`],
    /// asked here so all three agree about which row a pixel is (#573). A host
    /// that composed the scan itself before calling this would flip twice;
    /// hand the user's request straight through instead.
    ///
    /// [`Orientation::NorthUp`]: crate::Orientation::NorthUp
    /// [`Orientation::Flipped`]: crate::Orientation::Flipped
    #[cfg(feature = "render")]
    pub fn render(
        &self,
        field: &Field,
        options: &PaletteOptions,
        orientation: crate::Orientation,
    ) -> Result<Raster, Error> {
        field.georef.check_drawable()?;
        paint_cells(
            &Cells::from(field),
            field.stats.min.zip(field.stats.max),
            options,
            orientation,
        )
    }

    /// [`render`](Self::render) for a field decoded to draw (#1082): its own
    /// `ni × nj` raster, colored over the range
    /// [`palette_display`](Self::palette_display) chooses from the full field's
    /// `full` statistics, so a coarse map and the full one color a value alike.
    /// [`Raster::range`] counts the display field's cells.
    ///
    /// # Errors
    ///
    /// As [`render`](Self::render), and as
    /// [`palette_display`](Self::palette_display) for `full`.
    #[cfg(feature = "render")]
    pub fn render_display(
        &self,
        field: &DisplayField,
        full: Option<&Stats>,
        options: &PaletteOptions,
        orientation: crate::Orientation,
    ) -> Result<Raster, Error> {
        field.georef.check_drawable()?;
        let extremes =
            crate::full_field_extremes(full, field.mask.contains(&1), options.min, options.max)?;
        paint_cells(&Cells::from(field), extremes, options, orientation)
    }

    /// Sample one geographic point out of a field.
    ///
    /// `None` where the point is off the grid, and everywhere for a field
    /// whose placement is [`GridUnresolved`](crate::Placement::GridUnresolved).
    pub fn probe(&self, field: &Field, lat: f64, lon: f64) -> Option<Probe> {
        // An empty raster has no cell to report, and `f64::clamp` *panics* when
        // its bounds cross — which `0.0 ..= ni - 1.0` does at `ni == 0`. A
        // malformed file reaching here is exactly the input a fuzzer supplies.
        if field.ni == 0 || field.nj == 0 {
            return None;
        }
        // No cell of a `grid_unresolved` field has a position to find.
        if field.georef.check_drawable().is_err() {
            return None;
        }
        let geometry = &field.georef.geometry;
        let index = geometry.inverse(lat, lon)?;
        // The cell read is the one showing the grid point nearest the point,
        // which on a reduced grid is not always the nearest column (#1759);
        // `i` and `j` stay where the point lies on the widened raster.
        // The index for that is kept between probes (#1796).
        let cell = self.reduced_hover.refine(
            geometry,
            field.georef.points_per_row.as_deref(),
            (lat, lon),
            index,
        );
        let (i, j) = nearest_cell(geometry, cell, (field.ni, field.nj));
        // In `u64`: `Field` is public, so a caller can hand back one whose
        // `ni·nj` passes a 32-bit `usize` (#902). An index `usize` cannot
        // hold is past the end of any slice.
        let flat =
            usize::try_from((j as u64) * u64::from(field.ni) + i as u64).unwrap_or(usize::MAX);
        let present = field.mask.get(flat).copied().unwrap_or(0) == 1;
        let value = present.then(|| field.values.get(flat)).flatten();
        Some(Probe {
            lat,
            lon,
            i: index.i,
            j: index.j,
            value,
            // The cell read above, by the one method a probe has (#1973).
            // Both indices are below `ni` and `nj`, so they fit `u32`.
            provenance: ProbeProvenance::new(
                ProbeMethod::Nearest,
                Some([i as u32, j as u32]),
                vec![ProbeSource::new(field.origin.clone(), value.is_none())],
            ),
        })
    }

    /// Probe message `index` at one geographic point: the value the decoded
    /// field shows there, and — for a spectral message whose map is
    /// band-limited — the file's full-detail value at the same cell (#637).
    ///
    /// The first is [`probe`](Self::probe) of the decoded field, so it matches
    /// the color under the cursor. The second is
    /// [`probe_full_detail`](Self::probe_full_detail), set only when
    /// [`Field::truncation`](crate::Field::truncation) is: the map then shows
    /// the field band-limited to what its grid carries, and this is the full
    /// sum over every wavenumber the message holds at the node the first value
    /// was read at. For every other message the answer is the ordinary probe
    /// with no second value.
    ///
    /// Decodes the message, so it costs a decode per call; a host that already
    /// holds the field should call [`probe`](Self::probe) and
    /// [`probe_full_detail`](Self::probe_full_detail) itself.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a variable container, whose question is a
    /// slice; [`Error::NoSuchMessage`] past the end; and whatever decoding the
    /// message raises.
    pub fn probe_message(
        &self,
        index: u32,
        lat: f64,
        lon: f64,
    ) -> Result<Option<MessageProbe>, Error> {
        self.probe_message_unlocated(index, lat, lon)
            .map_err(|e| e.at(ErrorLocation::message(index)))
    }

    /// [`probe_message`](Self::probe_message), before its error says which
    /// message.
    fn probe_message_unlocated(
        &self,
        index: u32,
        lat: f64,
        lon: f64,
    ) -> Result<Option<MessageProbe>, Error> {
        // Asked first, so a variable container is refused naming this call
        // rather than by `probe_full_detail`'s or `decode`'s refusal, which
        // name another (#2144).
        #[cfg(feature = "bufr")]
        if matches!(self.reader, Reader::Bufr(_)) {
            return Err(wrong_addressing(
                Addressing::Features,
                "probe_message",
                "report",
            ));
        }
        #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
        if matches!(self.reader, Reader::Arrays(_)) {
            return Err(wrong_addressing(
                Addressing::Variables,
                "probe_message",
                "decode_slice",
            ));
        }
        let full_detail = self.probe_full_detail(index, lat, lon)?;
        let field = self.decode(index, &DecodeOptions::new(Dtype::Auto))?;
        Ok(self.probe(&field, lat, lon).map(|p| MessageProbe {
            lat: p.lat,
            lon: p.lon,
            i: p.i,
            j: p.j,
            value: p.value,
            full_detail,
            provenance: p.provenance,
        }))
    }

    /// [`probe_message`](Self::probe_message) for a combined map: message
    /// `index_a` combined with message `index_b` under `op`, probed at one
    /// geographic point (#815).
    ///
    /// `value` is [`probe`](Self::probe) of [`combine`](Self::combine) of the
    /// two decoded fields, so it matches the color a difference map shows
    /// under the cursor. `full_detail` is set when either operand is a
    /// band-limited spectral message
    /// ([`Field::truncation`](crate::Field::truncation) is set): `op` applied
    /// at full detail, where each band-limited operand's
    /// [`probe_full_detail`](Self::probe_full_detail) stands in for its shown
    /// value and the other operand keeps its own, labeled with the truncation
    /// the combined field carries. [`crate::combine_full_detail`] is that rule.
    /// `full_detail` is `None` too where `op` leaves that cell empty, as a
    /// ratio over zero does.
    ///
    /// Decodes and combines both messages on every call; a host that already
    /// holds the fields should call [`combine`](Self::combine),
    /// [`probe`](Self::probe) and [`probe_full_detail`](Self::probe_full_detail)
    /// itself.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a variable container;
    /// [`Error::NoSuchMessage`] when either index is past the end;
    /// [`Error::Unsupported`] when the two do not align cell for cell, as for
    /// [`combine`](Self::combine); and whatever decoding either message raises.
    #[cfg(feature = "analysis")]
    pub fn probe_combined(
        &self,
        index_a: u32,
        index_b: u32,
        op: CombineOp,
        lat: f64,
        lon: f64,
    ) -> Result<Option<MessageProbe>, Error> {
        // Asked first, so a variable container is refused by this call's name
        // rather than by `decode`'s.
        if self.addressing() == Addressing::Variables {
            return Err(wrong_addressing(
                Addressing::Variables,
                "probe_combined",
                "decode_slice",
            ));
        }
        let options = DecodeOptions::new(Dtype::Auto);
        let a = self.decode(index_a, &options)?;
        let b = self.decode(index_b, &options)?;
        let combined = self.combine(&a, &b, op)?;
        let Some(p) = self.probe(&combined, lat, lon) else {
            return Ok(None);
        };
        // Only after the probe landed: the full sum costs a coefficient decode
        // and `(T+1)(T+2)/2` terms per band-limited operand.
        let detail_a = self.probe_full_detail(index_a, lat, lon)?;
        let detail_b = self.probe_full_detail(index_b, lat, lon)?;
        let shown = |field: &Field| self.probe(field, lat, lon).and_then(|p| p.value);
        let (shown_a, shown_b) = (shown(&a), shown(&b));
        let full_detail = crate::combine::combine_full_detail(
            detail_a.as_ref(),
            shown_a,
            detail_b.as_ref(),
            shown_b,
            op,
        )
        .and_then(|d| {
            Some(FullDetail {
                value: d.value?,
                truncation: d.truncation,
            })
        });
        // The combined field's own origin is only `Combined`: each operand
        // says how it was obtained, and whether it had a value at the cell,
        // which the two are aligned to share (#1973).
        let provenance = ProbeProvenance::new(
            p.provenance.method,
            p.provenance.cell,
            vec![
                ProbeSource::new(a.origin.clone(), shown_a.is_none()),
                ProbeSource::new(b.origin.clone(), shown_b.is_none()),
            ],
        );
        Ok(Some(MessageProbe {
            lat: p.lat,
            lon: p.lon,
            i: p.i,
            j: p.j,
            value: p.value,
            full_detail,
            provenance,
        }))
    }

    /// The full-detail value of message `index` at the cell a probe at
    /// `(lat, lon)` lands on, or `None` when the message's decoded field
    /// already holds the file's values there (#637).
    ///
    /// Only a spectral message whose map is band-limited
    /// ([`Field::truncation`](crate::Field::truncation) is set) answers: its
    /// decoded field is the smoothed one, so a value read off it is not the
    /// file's. This evaluates the full spherical-harmonic sum over every
    /// wavenumber the message holds, at the synthesis-grid node
    /// [`probe`](Self::probe) would read — the cell's own point, not the raw
    /// click, which is the rule every other field's probe follows — so the two
    /// values describe the same cell and differ only in the detail they carry.
    /// `None` too when the point is off the grid.
    ///
    /// Decodes the coefficients each call, then `(T+1)(T+2)/2` terms: about a
    /// fifth of a second at T7999 on top of the decode.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a variable container; [`Error::NoSuchMessage`]
    /// past the end; and whatever decoding the coefficients raises.
    pub fn probe_full_detail(
        &self,
        index: u32,
        lat: f64,
        lon: f64,
    ) -> Result<Option<FullDetail>, Error> {
        #[cfg(feature = "bufr")]
        if matches!(self.reader, Reader::Bufr(_)) {
            return Err(wrong_addressing(
                Addressing::Features,
                "probe_full_detail",
                "report",
            ));
        }
        #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
        if matches!(self.reader, Reader::Arrays(_)) {
            return Err(wrong_addressing(
                Addressing::Variables,
                "probe_full_detail",
                "decode_slice",
            ));
        }
        #[cfg(any(feature = "grib1", feature = "grib2"))]
        {
            let i = self.check_index(index)?;
            let grid = match &self.reader {
                #[cfg(feature = "grib1")]
                Reader::Grib1(r) => r.synthesis_grid(i),
                #[cfg(feature = "grib2")]
                Reader::Grib2(r) => r.synthesis_grid(i),
                #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
                Reader::Arrays(_) => None,
                #[cfg(feature = "bufr")]
                Reader::Bufr(_) => None,
            };
            let (Some(grid), Some(truncation)) = (grid, self.message_truncation(i)) else {
                // The decoded field holds the file's values already.
                return Ok(None);
            };
            // The cell `probe` would pick on the decoded field, by the same
            // rule, on the same geometry `decode` gave it.
            let geometry = GridGeometry::LatLon(grid.into());
            let Some(at) = geometry.inverse(lat, lon) else {
                return Ok(None);
            };
            let (lats, lons) = grid.axes();
            // `f64::clamp` panics when its bounds cross, which an empty axis
            // would make them do; the synthesis grid is never empty, but this
            // is the same guard `probe` keeps.
            if lats.is_empty() || lons.is_empty() {
                return Ok(None);
            }
            // Both lengths fit `u32`: they are the grid's own `ni` and `nj`.
            let (col, row) = nearest_cell(&geometry, at, (lons.len() as u32, lats.len() as u32));
            let value = match &self.reader {
                #[cfg(feature = "grib1")]
                Reader::Grib1(r) => r.evaluate_spectral_point(i, lats[row], lons[col])?,
                #[cfg(feature = "grib2")]
                Reader::Grib2(r) => r.evaluate_spectral_point(i, lats[row], lons[col])?,
                #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
                Reader::Arrays(_) => return Ok(None),
                #[cfg(feature = "bufr")]
                Reader::Bufr(_) => return Ok(None),
            };
            Ok(Some(FullDetail { value, truncation }))
        }
        #[cfg(not(any(feature = "grib1", feature = "grib2")))]
        {
            let _ = (index, lat, lon);
            Err(wrong_addressing(
                Addressing::Variables,
                "probe_full_detail",
                "decode_slice",
            ))
        }
    }

    /// Combine two aligned fields element by element — the difference map and
    /// its siblings (#239, #579).
    ///
    /// The result is a [`Field`] like any other, on **A's** placement, so
    /// `warp`, `palette`, `render`, [`probe`](Self::probe) and
    /// [`contours`](Self::contours) all apply to it with no special case (the
    /// first three are named in code spans because they are behind the `render`
    /// feature, and a link to a compiled-out item is a rustdoc error). Its
    /// `parameter` and `units` are A's verbatim: the caption `A − B` is the
    /// host's to compose, and a units algebra here would have to answer what
    /// `A / B` of two different parameters is measured in.
    ///
    /// This is the one operation that takes two fields. It stays on `Session`
    /// rather than moving to `Field` because ADR-0006 decision 2 makes the API
    /// types plain data a binding is generated from — a method on one would be
    /// a smart object every host had to mirror — and because `warp` and the
    /// rest already take a field this session need not have produced. Arity is
    /// the only difference.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] when the two do not align cell for cell, naming
    /// the property that differs. See [`crate::combine::aligned`].
    #[cfg(feature = "analysis")]
    pub fn combine(&self, a: &Field, b: &Field, op: CombineOp) -> Result<Field, Error> {
        crate::combine::combine_api_fields(a, b, op)
    }

    /// Isolines through a field, in fractional grid coordinates.
    ///
    /// The vertices are grid indices, not pixels: index `(i, j)` is the middle
    /// of the cell `render` paints as pixel `(i, j)`, so a host drawing them on
    /// that picture adds half a pixel (`(i + 0.5, j + 0.5)`) and mirrors the row
    /// (`y = nj - j - 0.5`) when `render` flipped the raster. [`Isoline`] has
    /// the detail. The Node addon's `projectContours` does both for its caller.
    ///
    /// `levels` empty asks for [`crate::AUTO_CONTOUR_LEVELS`] nice levels
    /// spanning the color range `options` chooses: the same range
    /// `Session::render` colors over for the same `min`, `max`, `center`
    /// and `scale`, so a manual range spaces the levels in this host as it
    /// does in the Node addon's contours (#1155).
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] for a field whose placement is
    /// [`GridUnresolved`](crate::Placement::GridUnresolved), asked before anything else,
    /// then for a field with a single row or column, which has no cells to join
    /// (#2083), in the words [`contours_lonlat`](Self::contours_lonlat) uses.
    /// [`Error::InvalidOption`] for a range the render would refuse, with the
    /// same `RangeRefusal`, whether or not `levels` is empty, and for more than
    /// [`crate::MAX_CONTOUR_LEVELS`] levels.
    #[cfg(feature = "analysis")]
    pub fn contours(
        &self,
        field: &Field,
        levels: &[f64],
        options: &ContourOptions,
    ) -> Result<Vec<Isoline>, Error> {
        field.georef.check_drawable()?;
        // As `contours_lonlat` refuses it, before any level is chosen (#2083).
        crate::render::require_cells_to_join("contours", field.ni, field.nj)?;
        let Some((raw, _)) = trace_contours(field, levels, options)? else {
            return Ok(Vec::new());
        };
        Ok(raw
            .into_iter()
            .map(|level| Isoline {
                value: level.level,
                segments: level
                    .segments
                    .into_iter()
                    .map(|[a, b]| [a.0, a.1, b.0, b.1])
                    .collect(),
            })
            .collect())
    }

    /// [`contours`](Self::contours), with each vertex as a longitude and
    /// latitude rather than a grid index (#1750): `[lon0, lat0, lon1, lat1]`
    /// per segment, longitude first.
    ///
    /// The same levels, traced the same way, so the two calls describe the
    /// same lines. Each vertex is placed as the Node addon's `projectContours`
    /// places it before projecting it onto its raster: a whole grid index is
    /// that grid point's own position, the one [`probe`](Self::probe) and
    /// `warp` read the cell at, and a vertex between grid points is linear
    /// between their positions. Longitudes are in `[-180, 180]`, and a segment
    /// crossing the ±180° meridian comes back cut on it, once per side.
    /// [`LonLatIsoline`] has the detail.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] for a grid with no position on a map, or with a
    /// single row or column to join (its `supports.contours` is `false` for
    /// either), in the words the Node addon's contours
    /// refuse it with, and asked before anything else. Then the range refusal
    /// and the level cap [`contours`](Self::contours) gives.
    #[cfg(feature = "analysis")]
    pub fn contours_lonlat(
        &self,
        field: &Field,
        levels: &[f64],
        options: &ContourOptions,
    ) -> Result<Vec<LonLatIsoline>, Error> {
        field.georef.check_drawable()?;
        let source = field.source();
        let forward = crate::render::contour_forward_map(&source)?;
        let Some((raw, periodic_i)) = trace_contours(field, levels, options)? else {
            return Ok(Vec::new());
        };
        Ok(crate::render::lonlat_isolines(
            forward.as_ref(),
            (field.ni, field.nj),
            raw,
            periodic_i,
        ))
    }
}

/// The grid-space tracing [`Session::contours`] and
/// [`Session::contours_lonlat`] share: the levels `options` and `levels`
/// choose, traced through the field, and whether the tracer crossed the seam.
/// `None` when no level is chosen.
#[cfg(feature = "analysis")]
fn trace_contours(
    field: &Field,
    levels: &[f64],
    options: &ContourOptions,
) -> Result<Option<(Vec<fieldglass_core::ContourLevel>, bool)>, Error> {
    let range = crate::color_range(
        field.stats.min.zip(field.stats.max),
        options.min,
        options.max,
        options.center,
        options.scale,
    )?;
    if levels.len() > crate::MAX_CONTOUR_LEVELS {
        return Err(Error::invalid_option(format!(
            "{} contour levels asked for, more than the {} allowed",
            levels.len(),
            crate::MAX_CONTOUR_LEVELS
        )));
    }
    let chosen: Vec<f64> = if levels.is_empty() {
        match range.used() {
            Some((min, max)) => nice_levels(min, max, crate::AUTO_CONTOUR_LEVELS),
            None => Vec::new(),
        }
    } else {
        levels.to_vec()
    };
    if chosen.is_empty() {
        return Ok(None);
    }
    let cells: Vec<Option<f64>> = optional_values(field);
    let ni = field.ni as usize;
    let nj = field.nj as usize;
    // `periodic_x` is the wrong question here, and asking it was the same
    // host divergence #571 set out to end: the tracer may only unwrap the
    // seam where geographic longitude advances uniformly eastward with `i`,
    // which a rotated grid's rows — small circles — do not. Unwrapping one
    // of those eastward sweeps most of the way round the globe and draws a
    // rim-to-rim streak in place of closing a one-cell gap.
    let periodic_i = field.georef.geometry.contour_seam_wraps();
    let raw = if periodic_i {
        contour_segments_global(&cells, ni, nj, &chosen)
    } else {
        contour_segments(&cells, ni, nj, &chosen)
    };
    // A canceled march stops partway (#1527).
    fieldglass_core::cancel::check()?;
    Ok(Some((raw, periodic_i)))
}

// ---------------------------------------------------------------------------
// Operations, as free functions so a caller with only a `Field` can run them
// ---------------------------------------------------------------------------

/// The cell of an `ni × nj` grid on `geometry` that a nearest sample at the
/// fractional index `at` reads, as `(column, row)`: the rounding the
/// nearest-neighbor warp makes (`nearest_cell` in `fieldglass-core`'s warp),
/// so a probe reads the cell a pixel was painted from.
///
/// On a grid whose columns close on themselves, the eastern half of the seam
/// gap lands in `(ni - 0.5, ni)` and rounds to `ni`, which is column 0 one
/// cell east; `rem_euclid` brings it there. Clamping it read column `ni - 1`,
/// a cell west of the nearest point (#332 on the render path, #1759 here).
/// Every other column, and every row, is clamped to the grid, against float
/// error at an edge.
pub(crate) fn nearest_cell(
    geometry: &GridGeometry,
    at: GridIndex,
    (ni, nj): (u32, u32),
) -> (usize, usize) {
    // `f64::clamp` panics when its bounds cross, so an empty axis holds
    // column or row 0, which no slice has; the callers refuse one first.
    let (last_i, last_j) = (f64::from(ni.max(1) - 1), f64::from(nj.max(1) - 1));
    let i = if geometry.is_periodic_x() && ni > 0 {
        at.i.round().rem_euclid(f64::from(ni))
    } else {
        at.i.round().clamp(0.0, last_i)
    };
    (i as usize, at.j.round().clamp(0.0, last_j) as usize)
}

/// The field as `core`'s own `Option`-per-cell shape, which the contour and
/// warp kernels consume. One allocation, at the boundary, rather than a branch
/// per element inside them.
#[cfg(any(feature = "analysis", feature = "render"))]
fn optional_values(field: &Field) -> Vec<Option<f64>> {
    (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect()
}

/// Refuse a field whose values are not one per point of its stated
/// `ni × nj` grid (#913), before an output of that shape is allocated.
/// `Field`'s members are public, so a caller can hand back one stating
/// 70,000 × 70,000 with four values, and a raster that size is gigabytes of
/// nothing.
#[cfg(feature = "render")]
fn require_field_shape(field: &Cells<'_>) -> Result<(), Error> {
    let cells = usize::try_from(u64::from(field.ni) * u64::from(field.nj)).ok();
    if cells == Some(field.values.len()) {
        return Ok(());
    }
    Err(Error::invalid_option(format!(
        "a {}×{} grid has {}, and {} {} given",
        field.ni,
        field.nj,
        cells.map_or_else(|| "too many cells".to_string(), |n| counted(n, "cell")),
        counted(field.values.len(), "value"),
        if field.values.len() == 1 {
            "was"
        } else {
            "were"
        }
    )))
}

/// What the drawing calls read of a field: its values, mask, shape and
/// placement, borrowed from a [`Field`] or a [`DisplayField`] (#1082).
///
/// So `render` / `render_display` and `warp` / `warp_display` are one
/// implementation each, and the two field types differ only in where a color
/// range comes from, which is the one thing they must differ in. Private: the
/// public surface keeps the two types apart, and this is how the drawing half
/// treats them alike without letting a display field reach anything that
/// measures.
#[cfg(feature = "render")]
struct Cells<'a> {
    values: &'a Values,
    mask: &'a [u8],
    ni: u32,
    nj: u32,
    georef: &'a Georef,
}

#[cfg(feature = "render")]
impl<'a> From<&'a Field> for Cells<'a> {
    fn from(f: &'a Field) -> Self {
        Self {
            values: &f.values,
            mask: &f.mask,
            ni: f.ni,
            nj: f.nj,
            georef: &f.georef,
        }
    }
}

#[cfg(feature = "render")]
impl<'a> From<&'a DisplayField> for Cells<'a> {
    fn from(f: &'a DisplayField) -> Self {
        Self {
            values: &f.values,
            mask: &f.mask,
            ni: f.ni,
            nj: f.nj,
            georef: &f.georef,
        }
    }
}

#[cfg(feature = "render")]
fn warp_field(field: &Field, options: &WarpOptions) -> Result<Warped, Error> {
    warp_cells(&Cells::from(field), options)
}

#[cfg(feature = "render")]
fn warp_cells(field: &Cells<'_>, options: &WarpOptions) -> Result<Warped, Error> {
    let geometry = &field.georef.geometry;
    // Refused before the window is resolved, so a bad size is reported as a bad
    // size rather than being masked by a grid that also states no extent.
    let size = crate::render::resolve_output_size(options.width, options.height)?;
    // The render path's own gate, before the window, so a grid nothing places
    // is refused the same way with bounds or without. With bounds it used to
    // warp through an inverse map that answers `None` everywhere and hand back
    // a raster with every cell masked, saying nothing (#843). The family is
    // the geometry's label, which is what `Source::refused_as` quotes for the
    // one arm that reads it.
    crate::render::require_reprojectable(
        geometry,
        geometry.label(),
        field.georef.points_per_row.as_deref(),
    )?;
    // Bounds or none: cells that share one position are drawn nowhere (#2630).
    crate::render::require_lookup_spacing(geometry)?;
    let window = match options.bounds {
        // The host hands the window over positionally, which is the one place
        // the order is not the type's statement; read it back through the
        // type so it is stated once rather than at the destructure below.
        // A box across the antimeridian written `179` to `-179.5` is read as
        // the render path reads it (#2695).
        // An edge typed a hair past a lat/lon, Gaussian or Mercator grid's
        // outer line is read as on it, as the render reads it (#2805).
        Some(b) => crate::render::edges_typed_on_grid(
            crate::render::asked_window(LonLatBox::from_array(b))?,
            geometry,
        ),
        // `lonlat_bbox` reports where the data is, which is the right answer
        // to a different question; `render_window` is the window question, and
        // states once — in `core`, for both hosts — that a periodic grid's
        // window runs the full turn rather than stopping at its last declared
        // column (#571). A lookup grid whose cells with a position enclose no
        // area, a single cell or cells on one latitude, is given a window that
        // does (#2083, #2614). Its latitudes are held to -90 to 90, so the
        // window echoed reads back as a box (#2810).
        None => crate::render::own_render_window(geometry).ok_or_else(|| {
            Error::unsupported(format!(
                "a {} grid states no extent to warp onto",
                geometry.label()
            ))
        })?,
    };
    let LonLatBox {
        lat_min,
        lat_max,
        lon_min,
        lon_max,
    } = window;
    if !(lat_min.is_finite() && lat_max.is_finite() && lon_min.is_finite() && lon_max.is_finite())
        || lat_max <= lat_min
        || lon_max <= lon_min
    {
        return Err(Error::invalid_option(format!(
            "the warp window (latitude {lat_min} to {lat_max}, longitude {lon_min} to {lon_max}) \
             encloses no area"
        )));
    }

    // Sampled in place rather than through `optional_values`: that shape is
    // 16 bytes a cell, so a 3.7-million-point NBM field would cost 60 MB of
    // linear memory on top of the field it already holds, for no gain here.
    // Indexed in `u64`, as `render`'s warp is (#897, #902): a caller can hand
    // back a `Field` whose `ni·nj` passes a 32-bit `usize`.
    let ni = u64::from(field.ni);
    let sample = |i: usize, j: usize| -> Option<f64> {
        let k = usize::try_from((j as u64) * ni + i as u64).ok()?;
        if field.mask.get(k).copied().unwrap_or(0) != 1 {
            return None;
        }
        field.values.get(k)
    };
    let method = options.resampling;
    // As the render path chooses it: a nearest sample on a reduced grid reads
    // the cell showing the point nearest the pixel (#1759).
    let inverse = match Resampling::from_grid(geometry.resampling(), method) {
        Resampling::Nearest => geometry.reduced_inverse_at(field.georef.points_per_row.as_deref()),
        // Every method but nearest reads the fractional index.
        _ => geometry.inverse_at(),
    };
    let source = SourceGrid {
        ni: field.ni,
        nj: field.nj,
        sample: &sample,
        inverse_at: &inverse,
        periodic_i: field.georef.periodic_x,
        resampling: geometry.resampling(),
    };
    // The caller's raster when they named one (#465); otherwise the raster
    // the render path's Equirectangular target derives for the same window,
    // without its display floor (#2688). There is no floor here: this call
    // returns values, not pixels, and upsampling values a caller did not ask
    // for would cost linear memory the browser host never gets back. So an
    // array grid's default is the render rule with the floor off: a lat/lon
    // or Gaussian grid's columns a named window covers, in that window's
    // shape, when its cells are square; any other array grid in the
    // window's shape, at its `ni × nj`
    // cells over its own window. With no window every grid keeps its
    // `ni × nj` (`render::warp_default_dims`). A raster other than the field's own
    // `ni × nj` is held to the pixel budget a raster the engine derives is
    // held to there, but not to the edge limit a drawn raster is (#2792).
    // That default reads the field's stated shape, so it must be the shape of
    // the values the field holds (#913). A named raster samples by index and
    // needs no such check. The default also gets the allocation check a named
    // raster gets: a field of 32-bit values can hold more cells than a raster
    // of `f64` fits in on wasm32.
    //
    // A grid that is a list of cells (a lookup grid with a single row or
    // column, #2083) has no shape to take: a raster of its `ni × nj` is one
    // or two rows on the edges of the window, and samples nothing inside the
    // grid. Its default is about one pixel a cell in the window's
    // proportions in degrees, as the Node addon's Equirectangular target
    // sizes it, and is held to the same budget. Any other lookup grid keeps
    // its `ni × nj`.
    let default = || {
        crate::render::warp_default_dims(
            geometry,
            field.ni,
            field.nj,
            window,
            options.bounds.is_some(),
        )
    };
    let (width, height) = match size {
        Some(named) => named,
        None => {
            require_field_shape(field)?;
            let (width, height) = default();
            if !crate::render::raster_is_allocatable(width, height, isize::MAX as u64) {
                return Err(Error::invalid_option(format!(
                    "a {}×{} field warps to a raster larger than this target can allocate; \
                         name a smaller width and height",
                    field.ni, field.nj
                )));
            }
            (width, height)
        }
    };
    let target = TargetRaster {
        width,
        height,
        lat_max,
        lat_min,
        lon_min,
        lon_max,
        lon_periodic: field.georef.periodic_x,
    };
    let out = warp(&source, &target, method);
    // A canceled warp stops partway (#1527).
    fieldglass_core::cancel::check()?;
    Ok(Warped {
        // f32 by design: a warped raster is a display product, and the host
        // uploads it as a texture. The unwarped `Field` keeps the source width.
        values: out.values.into_iter().map(|v| v as f32).collect(),
        mask: out.mask,
        width: out.width,
        height: out.height,
        bounds: window.to_array(),
    })
}

// How many times this thread has run `build_palette`, for the tests that hold
// a combined call to one build (#1196).
#[cfg(all(test, feature = "render"))]
thread_local! {
    static PALETTE_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The palette for a field whose present-cell range is `extremes`, under
/// `options`, and the range it was built over.
///
/// The range is [`crate::color_range()`] over those extremes (a field's own
/// statistics, or for a display field the full field's), so this host and the
/// addon choose it by one rule (#1155). A field with no present cell and an
/// automatic range has no range: the palette is built over a placeholder
/// domain no cell reads, every cell paints transparent, and the range reports
/// `null` ends rather than an error (#880 item 1).
#[cfg(feature = "render")]
fn build_palette(
    extremes: Option<(f64, f64)>,
    options: &PaletteOptions,
) -> Result<(Palette, ColorRange), Error> {
    #[cfg(test)]
    PALETTE_BUILDS.with(|n| n.set(n.get() + 1));
    let colormap = options.resolved_colormap()?;
    let scale = options.scale;
    let range = crate::color_range(extremes, options.min, options.max, options.center, scale)?;
    let (min, max) = range.paint_domain();
    Ok((
        Palette::build(
            &colormap,
            crate::render::ramp_order(options.reversed),
            min,
            max,
            scale,
        ),
        range,
    ))
}

/// Paint `field`'s own `ni × nj` raster over the range `extremes` gives:
/// [`Session::render`] and [`Session::render_display`].
#[cfg(feature = "render")]
fn paint_cells(
    field: &Cells<'_>,
    extremes: Option<(f64, f64)>,
    options: &PaletteOptions,
    orientation: crate::Orientation,
) -> Result<Raster, Error> {
    // A list of cells painted as stored is not a picture of its grid (#2083).
    crate::render::require_source_view(&field.georef.geometry, field.ni, field.nj)?;
    // The raster is the field's stated shape, so that has to be the shape
    // of the values it holds (#913).
    require_field_shape(field)?;
    // Nor is a raster with no pixels handed back: a browser's `ImageData`
    // throws on a zero side (#1425). A slice across an empty axis is refused
    // before this, by name; this is for a field that came any other way.
    if field.ni == 0 || field.nj == 0 {
        return Err(Error::unsupported(format!(
            "nothing to draw: the field is {} by {}",
            counted(field.ni, "column"),
            counted(field.nj, "row")
        )));
    }
    let (palette, range) = build_palette(extremes, options)?;
    let values = field.values.to_f64();
    let flip = field.georef.scan.source_rows(orientation.rows());
    let (rgba, counts) = palette.paint_counted(&values, Some(field.mask), field.ni, field.nj, flip);
    // `paint` answers an empty buffer for a raster whose byte count this
    // target cannot address (`usize` is 32 bits on wasm32, the host this
    // exists for). Say so, rather than handing back dimensions with no
    // pixels behind them for a host to read off the end of.
    let expected = (field.ni as usize)
        .checked_mul(field.nj as usize)
        .and_then(|px| px.checked_mul(4));
    if Some(rgba.len()) != expected {
        return Err(Error::unsupported(format!(
            "a {}×{} RGBA raster does not fit this target's address space",
            field.ni, field.nj
        )));
    }
    Ok(Raster {
        rgba,
        width: field.ni,
        height: field.nj,
        range: range.counted(&counts, u64::from(field.ni) * u64::from(field.nj)),
    })
}

/// The palette and the range [`paint_cells`] reports for the same cells and
/// options, counted without painting: [`Session::palette_with_range`],
/// [`Session::palette_range`] and their display twins (#1156, #1196). The
/// palette is built here once, for the count and for the caller.
///
/// Refuses a field whose values are not one per cell, as `paint_cells` does,
/// so the two never disagree about what `total` counts.
#[cfg(feature = "render")]
fn count_range(
    field: &Cells<'_>,
    extremes: Option<(f64, f64)>,
    options: &PaletteOptions,
) -> Result<(Palette, ColorRange), Error> {
    require_field_shape(field)?;
    let (palette, range) = build_palette(extremes, options)?;
    // Widened as it goes: a palette is the cheap call, and a copy of the field
    // to count it would be the largest allocation it makes.
    let mask = Some(field.mask);
    let counts = match field.values {
        Values::F32(v) => palette.count(v.iter().map(|&x| f64::from(x)), mask),
        Values::F64(v) => palette.count(v.iter().copied(), mask),
    };
    let range = range.counted(&counts, u64::from(field.ni) * u64::from(field.nj));
    Ok((palette, range))
}

// ---------------------------------------------------------------------------
// Per-format metadata
// ---------------------------------------------------------------------------

/// The refusal of a GRIB1 message with no grid to decode onto: the reader's
/// own, so a decode through either says the same (#1061). A grid number of
/// 255 with no GDS is `decode`; a predefined grid this build does not know is
/// `unsupported`.
#[cfg(feature = "grib1")]
fn grib1_no_grid(msg: &fieldglass_grib1::Grib1Message) -> Error {
    msg.missing_grid_refusal().map_or_else(
        || Error::unsupported("the message carries no grid description"),
        Error::from,
    )
}

#[cfg(feature = "grib1")]
fn grib1_scan(msg: &fieldglass_grib1::Grib1Message) -> Scan {
    match msg.gds().and_then(|gds| gds.scanning_mode()) {
        Some(m) => decoded_scan(m.i_negative, m.j_positive),
        None => Scan::north_down(),
    }
}

/// The [`DisplayField`] of a reduced GRIB2 raster of `msg`.
#[cfg(feature = "grib2")]
fn grib2_display_field(
    msg: &fieldglass_grib2::Grib2Message,
    raster: &fieldglass_grib2::ReducedRaster,
    decode: &DecodeOptions,
) -> DisplayField {
    let (_, parameter, units) = grib2_parameter(msg);
    let (ni, nj) = (raster.ni(), raster.nj());
    let (values, mask, _) = pack_values(raster.display_values(), decode);
    DisplayField {
        values,
        mask,
        ni,
        nj,
        // The derived geometry, never the message's own: the coarse raster is
        // every `2^r`-th point, and on the GDS it would draw at `1/2^r` of its
        // size. A reduced grid and the two scanning orders that are undone
        // after the decode are refused before it, so the scan bits are the
        // message's own and there are no points per row to state.
        georef: Georef::from_slice(
            raster.geometry(),
            grib2_scan(msg),
            &msg.gds().template_name(),
            ni,
            nj,
        ),
        reduction: raster.reduction(),
        truncation: None,
        parameter,
        units,
    }
}

#[cfg(feature = "grib2")]
fn grib2_scan(msg: &fieldglass_grib2::Grib2Message) -> Scan {
    match msg.gds().scanning_mode() {
        Some(sm) => decoded_scan(sm & 0x80 != 0, sm & 0x40 != 0),
        None => Scan::north_down(),
    }
}

/// The scan of the raster a GRIB reader's `decode_message_raster` returns,
/// from the two direction bits the message states.
///
/// `j_consecutive` is always `false` because that raster is always row-major,
/// whatever bit 3 (`0x20`) says. On a regular grid the reader transposes a
/// column-major message (`fieldglass_core::transpose_j_consecutive`); on a
/// quasi-regular grid it ignores the bit, as eccodes 2.34.1 does, and walks
/// rows; and a message with no rows and columns has no raster to order. Both
/// editions go through here so they cannot disagree.
///
/// Reporting the stored bit instead told a consumer to transpose values that
/// were already row-major, and made `combine::aligned` refuse a column-major
/// message against a row-major one on the same grid (#792). The two direction
/// bits are kept: no reader reorders the raster to undo them, so they still
/// describe `values`.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn decoded_scan(i_negative: bool, j_positive: bool) -> Scan {
    Scan::new(i_negative, j_positive, false)
}

/// `(abbreviation, name, units)` for one message, each `None` where the
/// message or its table states none (#775).
#[cfg(any(feature = "grib1", feature = "grib2"))]
type ParameterNames = (Option<String>, Option<String>, Option<String>);

/// A resolved parameter's table entry, as [`ParameterNames`].
///
/// The tables encode "no short name" and "no units" as an empty string, which
/// is how a dimensionless quantity or an entry with no short name is written in
/// them. That is the table's encoding, not a display placeholder, so it is read
/// once here rather than handed to hosts. Units are normalized first, so a
/// spelling the normalizer empties is `None` too.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn stated(abbreviation: &str, name: &str, units: &str) -> ParameterNames {
    let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
    let units = normalize_table_units(units);
    (
        some(abbreviation),
        some(name),
        (!units.is_empty()).then(|| units.into_owned()),
    )
}

/// `(abbreviation, name, units)` for one GRIB1 message.
///
/// Split out of [`grib1_message`] so [`Session::decode`] does not build a whole
/// `MessageInfo` for the two strings it needs: that would build the `Georef`
/// too, and a projected family's `lonlat_bbox` walks its perimeter 512 times
/// per edge.
#[cfg(feature = "grib1")]
fn grib1_parameter(msg: &fieldglass_grib1::Grib1Message) -> ParameterNames {
    match grib1_entry(msg) {
        // Units are normalized at the display seam, the same way the napi host
        // does it: the ECMWF local tables are generated from eccodes'
        // Fortran-style exponents and ON388 chains solidi, so the raw strings
        // disagree about the same unit.
        Some(param) => stated(param.abbreviation, param.name, param.units),
        // The format crate owns the fallback rendering, so this seam and the
        // napi one cannot disagree about it (#633).
        None => (
            None,
            Some(fieldglass_grib1::unresolved_parameter(
                msg.pds().originating_centre,
                msg.pds().table_version,
                msg.pds().parameter_id,
            )),
            None,
        ),
    }
}

/// One GRIB1 message's parameter table entry, `None` when no table names it.
#[cfg(feature = "grib1")]
fn grib1_entry(msg: &fieldglass_grib1::Grib1Message) -> Option<fieldglass_grib1::ParameterEntry> {
    fieldglass_grib1::lookup_parameter(
        msg.pds().parameter_id,
        msg.pds().table_version,
        msg.pds().originating_centre,
        msg.pds().sub_centre,
    )
}

/// Where a synthesized family's values land, as
/// [`Session::place_message`] reports it and [`MessageInfo::placement`] reads
/// it.
///
/// The same three the synthesized arm of `decode` builds: nothing of the source
/// layout survives an inverse transform, so the scan is north-down and the
/// family is the geometry's own. A synthesized raster is built here rather than
/// stated by the file, so its corners are the geometry's — there is no
/// container value to prefer.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn synthesized_georef(grid: fieldglass_core::GlobalGrid) -> Georef {
    let geometry = GridGeometry::LatLon(grid.into());
    let declared = geometry.label().to_string();
    Georef::from_declared(&geometry, Scan::north_down(), &declared)
}

/// `(placement, reprojectable, supports)` of the grid a message's values land
/// on — the [`MessageInfo`] answers a message list reads (#776, #945).
///
/// The synthesis grid when the family has one, the declared grid otherwise, and
/// `without_grid` with no grid at all. The declared grid is the right answer for
/// every message that is not synthesized: [`Session::place_message`] builds the
/// same geometry from the same section and differs only in which corner pair it
/// reports, which neither answer reads.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn landing(
    synthesis: Option<fieldglass_core::GlobalGrid>,
    declared: Option<&Georef>,
    without_grid: Placement,
) -> (Placement, bool, GridSupport) {
    if let Some(grid) = synthesis {
        let placed = synthesized_georef(grid);
        return (placed.placement, placed.reprojectable, placed.supports);
    }
    declared.map_or((without_grid, false, GridSupport::default()), |g| {
        (g.placement, g.reprojectable, g.supports)
    })
}

/// What a GRIB1 grid the geometry has no points for is (#776).
///
/// A data representation type this parser does not model still declares a grid
/// (`unsupported`); one it models with no raster (spherical harmonics) has
/// nothing to place; one it models with a raster the geometry cannot build has
/// a raster nothing places. The format crate's own answers, read rather than
/// re-derived: `GridDescription::Unsupported` is its "not modeled", and
/// `dimensions` its "has rows and columns".
#[cfg(feature = "grib1")]
fn grib1_without_geometry(gds: &fieldglass_grib1::GridDescription) -> Placement {
    if matches!(gds, fieldglass_grib1::GridDescription::Unsupported { .. }) {
        return Placement::Unsupported;
    }
    raster_without_geometry(gds.dimensions())
}

/// The GRIB2 half of [`grib1_without_geometry`]. A §3 template this build does
/// not model is `unsupported` when the section states grid points at all
/// (octets 7–10, present in every template); a modeled one with a raster the
/// geometry cannot build — a §3.90 camera that sees no Earth — is
/// `unplaceable`; spectral, bi-Fourier and HEALPix have no rows and columns.
#[cfg(feature = "grib2")]
fn grib2_without_geometry(gds: &fieldglass_grib2::GridDefinitionSection) -> Placement {
    // A §3.101 grid has its points in another file, and this session has
    // none for it (ADR-0019); its placement is built elsewhere when it has.
    if matches!(
        gds.template,
        fieldglass_grib2::GridTemplate::Unstructured(_)
    ) {
        return Placement::GridUnresolved;
    }
    if matches!(gds.template, fieldglass_grib2::GridTemplate::Unsupported(_)) {
        return if gds.num_data_points > 0 {
            Placement::Unsupported
        } else {
            Placement::NoRaster
        };
    }
    raster_without_geometry(gds.dimensions())
}

/// Where a GRIB2 message's values land when its reader refuses to place a grid
/// it reads, and the reader's reason, or `None` for every other message
/// (#2103).
///
/// Today that is a HEALPix grid whose template places its pixels some way this
/// build does not (#2061). It declares a `no_raster` grid, as any HEALPix
/// message does, but its values land nowhere, which `no_raster` would not say:
/// damage, a value its code table reserves or codes missing, is `refused`,
/// and a defined value this build does not place is `unsupported`, by the
/// variant the format crate refuses it with (#2119). A value reserved in the
/// tables edition this build knows is damage only in a message that follows
/// that edition; under a newer one it is `unsupported` (#1061). Not
/// `unplaceable`, which still renders in its own grid coordinates, and a list
/// of pixels has none.
#[cfg(feature = "grib2")]
fn grib2_refused_placement(msg: &fieldglass_grib2::Grib2Message) -> Option<(Placement, String)> {
    let refusal = msg.placement_refusal()?;
    // By kind: a refusal that names its rule (#2004) arrives wrapped.
    Some(match refusal.kind() {
        fieldglass_grib2::FieldglassError::UnsupportedSection(why) => {
            (Placement::Unsupported, why.clone())
        }
        fieldglass_grib2::FieldglassError::Parse(why) => (Placement::Refused, why.clone()),
        // `placement_refusal` returns those two alone; anything else would
        // still be a refusal, and is reported as damage with its own words.
        _ => (Placement::Refused, refusal.to_string()),
    })
}

/// A modeled template whose geometry has no points: a raster nothing places
/// when the section states rows and columns, and nothing to place otherwise.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn raster_without_geometry(dims: Option<(u32, u32)>) -> Placement {
    match dims {
        Some((ni, nj)) if ni > 0 && nj > 0 => Placement::Unplaceable,
        _ => Placement::NoRaster,
    }
}

/// A sub-center's name from WMO Common Code Table C-12, keyed on the pair.
///
/// `None` only for code 0, which GRIB writes to mean "no sub-center". Any other
/// code the table does not assign under this center keeps its number, as
/// `"Sub-center <n>"`, so "none" and "one we cannot name" never read alike
/// (#774). The text is for display; a caller that asks which sub-center
/// reads `sub_centre_code` (#1684). C-12 defines no missing-value code for
/// the field, so there is no `"Missing"` here: 255 (GRIB1) and 65535 (GRIB2)
/// are codes like any other.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn sub_centre_name(centre: u16, sub_centre: u16) -> Option<String> {
    (sub_centre != 0).then(|| {
        fieldglass_core::center_tables::lookup_sub_centre(centre, sub_centre)
            .map_or_else(|| format!("Sub-center {sub_centre}"), str::to_string)
    })
}

/// An originating center's name from WMO Common Code Table C-11, or
/// `"Center <n>"` for a code the table does not name, so the code survives
/// into the text (#774). One wording for both editions; a caller that asks
/// which center reads `originating_centre_code`.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn centre_name(name: Option<&'static str>, centre: u16) -> String {
    name.map_or_else(|| format!("Center {centre}"), str::to_string)
}

/// A GRIB2 code table's name for a code, or `"<what> <code>"` where the table
/// has none — unassigned, or in a range WMO delegates to centers — so the code
/// survives into the string (#774), as `originating_centre`'s `"Center <n>"`
/// does. `"Missing"` is the table's own name for its missing code.
#[cfg(feature = "grib2")]
fn named(name: Option<&'static str>, what: &str, code: u8) -> String {
    name.map_or_else(|| format!("{what} {code}"), str::to_string)
}

/// [`MessageInfo`] of GRIB1 message `index`, which is below the reader's
/// count.
///
/// A failure of the source reading the data section's header or the PDS
/// extension is the error (#2512), not a packing, a count note or an
/// extension the message lacks.
#[cfg(feature = "grib1")]
fn grib1_message(
    reader: &fieldglass_grib1::Grib1Reader<Bytes>,
    index: usize,
) -> Result<MessageInfo, Error> {
    let msg = &reader.messages()[index];
    // N, which the scan recorded, so this reads nothing. `None` only if it
    // could not be had, when the text and the hours go without it, as 0.6.1
    // showed them.
    let number_included = reader.number_included(index).ok();
    let grid = msg.gds().map(|gds| {
        // `bounds`, not `raster_bounds`: this is what the message *declares*,
        // and a reduced grid declares the corner of the grid it really is.
        Georef::from_container(
            &GridGeometry::from(gds),
            grib1_scan(msg),
            &gds.grid_type_name(),
            gds.bounds(),
            grib1_without_geometry(gds),
            gds.dimensions(),
        )
        .with_points_per_row(gds.points_per_row())
    });
    let (abbreviation, parameter, units) = grib1_parameter(msg);
    // No grid description and no catalog entry: the message either names a
    // predefined grid this build does not have (ON388 Table B), or names none —
    // 255 is Table B's "no predefined grid".
    let without_grid = if msg.pds().grid_number == 255 {
        Placement::NoRaster
    } else {
        Placement::PredefinedUnresolved
    };
    let (placement, reprojectable, supports) =
        landing(reader.synthesis_grid(index), grid.as_ref(), without_grid);
    let (display_level, display_level_type) = grib1_display_level(msg.pds());
    Ok(MessageInfo {
        // Round-trips the `u32` handle `Session::message` was given and
        // `check_index` widened, so it cannot be a narrowing in practice.
        index: index as u32,
        offset_bytes: msg.byte_offset(),
        // A GRIB1 message carries one field.
        field_in_message: Some(1),
        parameter,
        abbreviation,
        units,
        level: fieldglass_grib1::level_value_str(msg.pds()),
        level_type: Some(fieldglass_grib1::level_type_str(msg.pds())),
        display_level,
        display_level_type: Some(display_level_type),
        level_coordinate: level_coordinate::grib1(msg.pds()),
        reference_time: fieldglass_grib1::reference_time(msg.pds()),
        // With N, so a statistic over one product reads as that product
        // (#1623).
        forecast: Some(match number_included {
            Some(n) => fieldglass_grib1::forecast_display_with_number_included(msg.pds(), n),
            None => fieldglass_grib1::forecast_display(msg.pds()),
        }),
        // `None` when the data section's header does not parse (#775).
        packing: reader.try_packing_label(index)?.map(str::to_string),
        size_label: msg.gds().and_then(|g| g.size_label()),
        truncation: reader.synthesis_truncation(index).map(Into::into),
        counts_disagree: reader.try_spectral_counts_disagree(index)?,
        // GRIB1 has no HEALPix grid, the one family either is set for.
        placement_refusal: None,
        grid_turned: None,
        // From ECMWF's or NCEP's PDS extension, which the scan read (#1793).
        // The identity still compares the extension's octets whole (#994).
        ensemble_member: reader.ensemble_member(index).ok().flatten(),
        // GRIB1 has no derived-forecast code that FM 92 defines (#1850).
        derived_forecast: None,
        grid,
        placement,
        // Only GRIB2 has a template that names its grid this way.
        unstructured_grid: None,
        reprojectable,
        supports,
        // Where the product starts, by the rule both editions share, read
        // with N as `forecast` is (#1684).
        forecast_hours: match number_included {
            Some(n) => fieldglass_grib1::forecast_hours_with_number_included(msg.pds(), n),
            None => fieldglass_grib1::forecast_hours(msg.pds()),
        },
        uv_relative_to_grid: msg.gds().and_then(|g| g.uv_relative_to_grid()),
        originating_centre: centre_name(
            fieldglass_grib1::lookup_centre(msg.pds().originating_centre),
            msg.pds().originating_centre.into(),
        ),
        originating_centre_code: Some(msg.pds().originating_centre.into()),
        sub_centre: sub_centre_name(
            msg.pds().originating_centre.into(),
            msg.pds().sub_centre.into(),
        ),
        sub_centre_code: Some(msg.pds().sub_centre.into()),
        // GRIB1 has no discipline, production status or data type: these are
        // §0 and §1 fields that arrived with edition 2, so its variant does not
        // carry them (#773).
        identification: Identification::Grib1 {
            // Time range 10 spends `P1` as the high octet of a two-octet value,
            // so reporting it as a lead time there would be reporting half a
            // number.
            p1_octet: (msg.pds().time_range != 10).then_some(i32::from(msg.pds().p1)),
        },
        fingerprint: grib1_fingerprint(reader, index)?,
        total_length_bytes: u64::from(msg.is().total_length),
    })
}

/// The GRIB1 half of [`MessageFingerprint`] (#959): the PDS and GDS codes as
/// written, and the center's PDS extension as octets (#994).
///
/// A failure of the source reading the extension is the error (#2512): left
/// out, the extension would read as a 28-octet PDS, so two messages could
/// match that the extension tells apart. Any other error reading it (the
/// scan bounded the PDS to the message, so none is expected) leaves it out.
#[cfg(feature = "grib1")]
fn grib1_fingerprint(
    reader: &fieldglass_grib1::Grib1Reader<Bytes>,
    index: usize,
) -> Result<MessageFingerprint, fieldglass_core::FieldglassError> {
    let extension = fieldglass_core::unless_source_failed(reader.pds_extension(index))?;
    Ok(grib1_fingerprint_with(reader, index, extension.as_deref()))
}

/// [`grib1_fingerprint`] with the PDS extension's octets given, `None` to
/// leave them out.
#[cfg(feature = "grib1")]
fn grib1_fingerprint_with(
    reader: &fieldglass_grib1::Grib1Reader<Bytes>,
    index: usize,
    extension: Option<&[u8]>,
) -> MessageFingerprint {
    use std::fmt::Write as _;
    let msg = &reader.messages()[index];
    let pds = &msg.pds();
    // FM 92 Code Table 2: table versions from 128, and parameters from 128 in
    // any version, are the originating center's own, so the same code means
    // another parameter at another center.
    let local = pds.table_version >= 128 || pds.parameter_id >= 128;
    let dimensions = msg.gds().and_then(|gds| match gds {
        fieldglass_grib1::GridDescription::SphericalHarmonic(sh) => {
            Some([u32::from(sh.j), u32::from(sh.k)])
        }
        _ => gds.dimensions().map(|(ni, nj)| [ni, nj]),
    });
    MessageFingerprint::Grib1 {
        table_version: pds.table_version,
        parameter: pds.parameter_id,
        local_centre: local.then_some(pds.originating_centre),
        level_type: pds.level_type,
        level_octets: [pds.level_value_1, pds.level_value_2],
        reference_time: fieldglass_grib1::reference_time(pds),
        time_unit: pds.time_unit,
        p1: pds.p1,
        p2: pds.p2,
        time_range: pds.time_range,
        extension_octets: extension.filter(|octets| !octets.is_empty()).map(|octets| {
            octets
                .iter()
                .fold(String::with_capacity(2 * octets.len()), |mut hex, b| {
                    // Writing to a `String` cannot fail.
                    let _ = write!(hex, "{b:02x}");
                    hex
                })
        }),
        grid_type: msg.gds().map(fieldglass_grib1::GridDescription::grid_type),
        grid_number: msg.gds().is_none().then_some(pds.grid_number),
        dimensions,
    }
}

/// A message's level as its codes state it, for [`message_level_mismatch`]
/// to compare, or `None` when the message states no level to compare: a
/// GRIB2 product template the reader does not parse, a first surface coded
/// missing (255), a first surface that takes a value whose value is coded
/// missing and no stated second value, or a GRIB1 level coded missing whole.
/// A GRIB2 second surface whose value is coded missing leaves the first to
/// compare (#2500): see [`Second`]. A GRIB2 first surface whose value is
/// coded missing beside a stated second leaves its type and the second to
/// compare (#2534): see [`LevelCodes::Grib2TopMissing`]. A GRIB1 layer with
/// one bound coded missing leaves its type and the other bound to compare
/// (#2514).
///
/// A value is compared only where it is the level. A surface that names a
/// place ("Ground or water surface", or GRIB1's level types that take no
/// value) is one level whatever its value octets hold. A GRIB2 value is
/// `scaled_value × 10^-scale_factor`, reduced to the fewest digits, so 3 with
/// scale factor 1 and 30 with scale factor 2 are one height.
#[cfg(any(feature = "grib1", feature = "grib2"))]
enum LevelCodes {
    /// The level type, and PDS octets 11-12 when the type takes a value.
    /// An octet is `None` where it is a layer bound coded missing, which
    /// [`fieldglass_grib1::level_coded_missing`] says of one bound of types
    /// 101, 108 and 120 and the top of 141 (ADR 0024). The layer's other
    /// bound is still stated, and compared (#2514).
    #[cfg(feature = "grib1")]
    Grib1(u8, Option<[Option<u8>; 2]>),
    /// The first surface, and a layer's second.
    #[cfg(feature = "grib2")]
    Grib2(Surface, Second),
    /// A layer whose first surface's type takes a value and whose scale
    /// factor or scaled value is coded missing (all ones), with that type,
    /// and its second surface, which states a value or names a place. The
    /// layer's top is unknown and its bottom is not (#2534), as for a GRIB1
    /// layer with its top coded missing (#2514). The type and the second
    /// surface are compared. It matches a layer of that first type at any
    /// value with a second surface that [`Second::matches`] this one, so two
    /// layers of one type that each miss a different end are not said to
    /// differ. It does not match a single level: a stated second surface
    /// makes it a layer.
    ///
    /// [`of_codes`](LevelCodes::of_codes) gives `None` for it, as the message
    /// panel and a group read the level from the first surface. Only
    /// [`of`](LevelCodes::of), the vector-pair reading, gives it.
    #[cfg(feature = "grib2")]
    Grib2TopMissing(u8, Surface),
}

/// A GRIB2 message's second fixed surface as [`LevelCodes`] compares it.
#[cfg(feature = "grib2")]
#[derive(Clone, Copy)]
enum Second {
    /// A layer's second surface, or `None` for a single level: a second
    /// surface coded missing (255), or a template that states none.
    Stated(Option<Surface>),
    /// The type of a second surface that takes a value and whose scale
    /// factor or scaled value is coded missing (all ones). The layer's
    /// bottom is unknown, so its value is not compared, and the first
    /// surface still is (#2500).
    ///
    /// It matches a single level (no second surface, or one coded missing),
    /// because a type with its value coded missing may mean the producer
    /// wrote no bottom at all. It matches an unknown second surface of its
    /// type, and a known one of its type at any value. It does not match a
    /// second surface of another type: when both types are known they are
    /// compared, as eccodes 2.34.1 names such a layer by its types
    /// (`typeOfLevel=isobaricLayer` for type 100 beside `isobaricInhPa` for
    /// a single level). So the note stays quiet only when the first surfaces
    /// and the known types agree.
    ///
    /// eccodes' `level` key reads the first surface alone, and the label
    /// leaves the unknown bottom out, unless the two first surfaces read
    /// alike, when [`message_level_mismatch`] names it.
    ///
    /// A GRIB1 layer with its bottom coded missing does not match a single
    /// level, and the two editions differ on purpose. Here the second
    /// surface has the first's type, so its missing value can mean the
    /// producer wrote no bottom, which leaves a single level. GRIB1 types
    /// 101, 108 and 120 declare a layer by the type itself, so such a layer
    /// is not a single level of type 100, 107 or 119, and
    /// [`LevelCodes::same_level`] keeps the type. `verify_message` follows
    /// each edition's rule (#2543).
    Unknown(u8),
}

#[cfg(feature = "grib2")]
impl Second {
    /// The surface a label words: none when it is unknown.
    fn surface(self) -> Option<Surface> {
        match self {
            Self::Stated(surface) => surface,
            Self::Unknown(_) => None,
        }
    }

    /// Whether two second surfaces may be one, as [`Second::Unknown`] says.
    fn matches(self, other: Self) -> bool {
        match (self, other) {
            (Self::Stated(a), Self::Stated(b)) => a == b,
            (Self::Unknown(a), Self::Unknown(b)) => a == b,
            (Self::Unknown(_), Self::Stated(None)) | (Self::Stated(None), Self::Unknown(_)) => true,
            (Self::Unknown(a), Self::Stated(Some((b, _))))
            | (Self::Stated(Some((b, _))), Self::Unknown(a)) => a == b,
        }
    }
}

/// A GRIB2 surface's type, and its value as `(digits, scale)` reduced, or
/// `None` for a surface that names a place.
#[cfg(feature = "grib2")]
type Surface = (u8, Option<(i64, i32)>);

#[cfg(any(feature = "grib1", feature = "grib2"))]
impl LevelCodes {
    /// Whether the two codes state one level: every code equal, except a
    /// GRIB2 second surface that either states as [`Second::Unknown`], whose
    /// value is not compared, and a GRIB1 layer bound that either codes as
    /// missing, which is not compared either (#2514).
    fn same_level(&self, other: &Self) -> bool {
        match (self, other) {
            #[cfg(feature = "grib1")]
            (Self::Grib1(kind, octets), Self::Grib1(other_kind, other_octets)) => {
                kind == other_kind
                    && match (octets, other_octets) {
                        (Some(a), Some(b)) => a
                            .iter()
                            .zip(b)
                            .all(|(a, b)| a.is_none() || b.is_none() || a == b),
                        (a, b) => a == b,
                    }
            }
            #[cfg(feature = "grib2")]
            (Self::Grib2(first, second), Self::Grib2(other_first, other_second)) => {
                first == other_first && second.matches(*other_second)
            }
            #[cfg(feature = "grib2")]
            (Self::Grib2TopMissing(kind, second), Self::Grib2TopMissing(other_kind, other)) => {
                kind == other_kind && second == other
            }
            #[cfg(feature = "grib2")]
            (Self::Grib2TopMissing(kind, bottom), Self::Grib2((other_kind, _), second))
            | (Self::Grib2((other_kind, _), second), Self::Grib2TopMissing(kind, bottom)) => {
                kind == other_kind && second.matches(Second::Stated(Some(*bottom)))
            }
            // A file holds one edition, so its messages' codes are one kind.
            #[cfg(all(feature = "grib1", feature = "grib2"))]
            _ => false,
        }
    }

    /// The level type's code: a GRIB2 layer's first surface's.
    fn first_kind(&self) -> u8 {
        match self {
            #[cfg(feature = "grib1")]
            Self::Grib1(kind, _) => *kind,
            #[cfg(feature = "grib2")]
            Self::Grib2((kind, _), _) | Self::Grib2TopMissing(kind, _) => *kind,
        }
    }

    fn of(info: &MessageInfo) -> Option<Self> {
        // `Session::message` always sets the center's code; GRIB1's is one
        // octet.
        let centre = info
            .originating_centre_code
            .and_then(|code| u8::try_from(code).ok());
        Self::of_codes(&info.fingerprint, info.level.is_some(), centre)
            .or_else(|| Self::half_layer(&info.fingerprint, centre))
    }

    /// A GRIB1 layer with one bound coded missing, which
    /// [`of_codes`](Self::of_codes) reads as missing whole, with that bound
    /// `None` and the other kept, so a vector pair still compares the type
    /// and the other bound (#2514). Likewise a GRIB2 first surface whose
    /// value is coded missing beside a second surface that is stated, as
    /// [`Self::Grib2TopMissing`] (#2534). `None` for any other message.
    /// `level_coded_missing` holds a level of two octets that are not both
    /// all ones missing only when it is such a layer, and never level type
    /// 255, which takes no value.
    fn half_layer(fingerprint: &MessageFingerprint, centre: Option<u8>) -> Option<Self> {
        #[cfg(feature = "grib1")]
        if let MessageFingerprint::Grib1 {
            level_type,
            level_octets,
            local_centre,
            ..
        } = fingerprint
            && *level_octets != [0xFF, 0xFF]
            && fieldglass_grib1::level_coded_missing(
                *level_type,
                centre.or(*local_centre).unwrap_or(0),
                *level_octets,
            )
        {
            return Some(Self::Grib1(
                *level_type,
                Some(level_octets.map(|o| (o != 0xFF).then_some(o))),
            ));
        }
        #[cfg(feature = "grib2")]
        if let MessageFingerprint::Grib2 {
            first_surface: Some(first),
            second_surface: Some(second),
            ..
        } = fingerprint
            && surface_codes(first).is_none()
            && let Some(Some(bottom)) = surface_codes(second)
        {
            return Some(Self::Grib2TopMissing(first.surface_type, bottom));
        }
        #[cfg(not(feature = "grib1"))]
        let _ = centre;
        None
    }

    /// [`of`](Self::of) from the message's identity, whether it states a
    /// level value ([`MessageInfo::level`] is set), which a GRIB1 level type
    /// that takes none does not, and its originating center, which says
    /// whether a GRIB1 value is coded missing (#2364).
    fn of_codes(
        fingerprint: &MessageFingerprint,
        states_level: bool,
        centre: Option<u8>,
    ) -> Option<Self> {
        // Only GRIB1 reads whether a level is stated.
        #[cfg(not(feature = "grib1"))]
        let _ = (states_level, centre);
        match fingerprint {
            // Level type 255 is coded missing (GRIB1 Table 3): nothing to
            // compare. The reader states no level value for a level type that
            // takes none, so its octets are not compared.
            #[cfg(feature = "grib1")]
            MessageFingerprint::Grib1 {
                level_type: 255, ..
            } => None,
            // A value coded missing: nothing to compare, as GRIB2's. A layer
            // with one bound coded missing is missing whole here, as the
            // message panel and a group read it; `of` compares its other
            // bound (#2514).
            #[cfg(feature = "grib1")]
            MessageFingerprint::Grib1 {
                level_type,
                level_octets,
                local_centre,
                ..
            } if fieldglass_grib1::level_coded_missing(
                *level_type,
                centre.or(*local_centre).unwrap_or(0),
                *level_octets,
            ) =>
            {
                None
            }
            #[cfg(feature = "grib1")]
            MessageFingerprint::Grib1 {
                level_type,
                level_octets,
                ..
            } => Some(Self::Grib1(
                *level_type,
                states_level.then_some(level_octets.map(Some)),
            )),
            #[cfg(not(feature = "grib1"))]
            MessageFingerprint::Grib1 { .. } => None,
            #[cfg(feature = "grib2")]
            MessageFingerprint::Grib2 {
                first_surface,
                second_surface,
                ..
            } => {
                let first = surface_codes(first_surface.as_ref()?)??;
                let second = match second_surface {
                    Some(second) => surface_codes(second)
                        .map_or(Second::Unknown(second.surface_type), Second::Stated),
                    None => Second::Stated(None),
                };
                Some(Self::Grib2(first, second))
            }
            #[cfg(not(feature = "grib2"))]
            MessageFingerprint::Grib2 { .. } => None,
        }
    }
}

/// One GRIB2 surface's codes as [`LevelCodes`] compares them: `Some(None)`
/// for a surface coded missing (255), and `None` for a surface that takes a
/// value whose value is coded missing, which leaves nothing to compare on
/// that surface.
#[cfg(feature = "grib2")]
fn surface_codes(s: &crate::api::SurfaceCodes) -> Option<Option<Surface>> {
    if s.surface_type == 255 {
        return Some(None);
    }
    if fieldglass_grib2::is_named_surface(s.surface_type) {
        return Some(Some((s.surface_type, None)));
    }
    let (scale, value) = (s.scale_factor?, s.scaled_value?);
    Some(Some((
        s.surface_type,
        Some(reduced(value, i32::from(scale))),
    )))
}

/// `value × 10^-scale` with the trailing zeros of `value` taken into the
/// scale, so one number has one spelling.
#[cfg(feature = "grib2")]
fn reduced(mut value: i64, mut scale: i32) -> (i64, i32) {
    if value == 0 {
        return (0, 0);
    }
    while value % 10 == 0 {
        value /= 10;
        scale -= 1;
    }
    (value, scale)
}

/// A message's level as a note words it. A level whose unit the level
/// type's name states reads plainly, the value then its unit (#2427,
/// #2475): `850 hPa`, `30 hPa above ground`, `10 m above ground`, `2 m
/// above sea level`, `0.1 m below ground` (GRIB1's in `cm`), `320 K
/// isentropic`, `263 K isotherm`, `2 PVU`, `10 m below sea level`, and in
/// GRIB2 `1500 m cumulonimbus base` (Code Table 4.5 types 11, 12, 26 and
/// 27 alike), `50 m mixed layer depth` and `700000000 m from the center of
/// the Sun` and `0.995 σ` (104), and in GRIB1 `150 cm above ground` (type
/// 125), `0.995 σ` (107) and NCEP's `26 °C ocean isotherm` (235). A GRIB2 mixed-layer
/// parcel's departure level, a level at a threshold and an ocean level at a
/// difference from the near-surface value put the value in the sentence:
/// `Departure level of a 90 hPa mixed-layer parcel`, `Lowest level where
/// cloud cover exceeds 50%`, `Ocean level where water potential temperature
/// differs from near-surface by 0.2 K` (169 to 171). That covers every
/// GRIB1 type Code Table 3 states a unit for, and every GRIB2 type Code
/// Table 4.5 does but 172, whose unit the table gives as `m` for a density
/// difference. Every other level reads as the message panel's heading
/// words it, the value then the level type, and a surface that names a
/// place reads as its name. A GRIB2 layer is its first surface `to` its
/// second, except a layer of two surfaces of one of the types other than
/// isobaric, height, cloud base or top, mixed layer depth and radius from
/// the Sun, which reads as one range: `90–0 hPa above ground` (also GRIB1
/// type 116), `0–0.1 m below ground` (GRIB1 112 in `cm`), `300–320 K
/// isentropic` (GRIB1 114), `263–273 K isotherms`. A GRIB1 layer reads
/// the same way: `500 hPa to 1000 hPa` (101, 121 and 141), `100 m above
/// ground to 300 m above ground` (104 and 106), and as one range
/// `0.95–1 σ` (108 and 128) and NCEP's `0–30 m below ocean surface`
/// (236). Each edition's level stays in its table's unit, so a GRIB1 soil
/// depth reads in `cm` where GRIB2 states it in `m`, with two exceptions:
/// a pressure reads in hectopascals, whatever unit the message states it
/// in, and a GRIB1 height or depth Code Table 3 states in `hm` (104 and
/// 106) or `dam` (NCEP's 236) reads in metres (#2497). A GRIB1 layer with
/// one bound coded missing names that bound missing, `500 hPa top, bottom
/// missing` (#2514).
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn level_label(info: &MessageInfo, codes: &LevelCodes) -> String {
    level_label_of(
        codes,
        info.display_level.as_deref(),
        info.display_level_type.as_deref(),
    )
}

/// [`level_label`] from the [`MessageInfo::display_level`] and
/// [`MessageInfo::display_level_type`] a GRIB1 level that is not pressure or
/// height falls back to.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn level_label_of(codes: &LevelCodes, level: Option<&str>, level_type: Option<&str>) -> String {
    // Only GRIB1's fallback reads the panel's strings.
    #[cfg(not(feature = "grib1"))]
    let _ = (level, level_type);
    match codes {
        #[cfg(feature = "grib1")]
        LevelCodes::Grib1(kind, octets) => {
            if let Some([top, bottom]) = *octets
                && (top.is_none() || bottom.is_none())
            {
                return grib1_half_layer_label(*kind, top, bottom, level_type);
            }
            let value = octets.and_then(|[a, b]| Some(u16::from_be_bytes([a?, b?])));
            // A layer whose two surfaces each read in `words`, as a GRIB2
            // isobaric or height layer does: `500 hPa to 1000 hPa`. `level`
            // writes a layer `<top> – <bottom>`.
            let to = |level: &str, words: &str| match level.split_once(" – ") {
                Some((top, bottom)) => format!("{top} {words} to {bottom} {words}"),
                None => format!("{level} {words}"),
            };
            // A layer that reads as one range: `0–10 cm below ground`.
            let range = |level: &str, words: &str| format!("{} {words}", level.replace(" – ", "–"));
            // NCEP's local types, which no other center defines: the level
            // type's unit, as Code Table 3 states it at the message's
            // center, says which table the code is from.
            let unit_is = |unit: &str| {
                level_type.is_some_and(|t| {
                    t.strip_prefix('(')
                        .and_then(|t| t.strip_prefix(unit))
                        .is_some_and(|t| t.starts_with(") "))
                })
            };
            // An isobaric surface in pascals, which `level` gives in
            // hectopascals where Code Table 3 says so at the message's
            // center: 210 at every center but NCEP, which gives it another
            // meaning, and 126 at NCEP (#2354).
            let stated_in_hpa = level_type.is_some_and(|t| t.starts_with("(hPa) "));
            match (kind, value, level) {
                (100, Some(v), _) => format!("{v} hPa"),
                (210 | 126, Some(_), Some(level)) if stated_in_hpa => format!("{level} hPa"),
                (105, Some(v), _) => format!("{v} m above ground"),
                // A pressure difference from the ground: one level (115), or
                // a layer (116), written as wgrib2 writes it, in hPa.
                // `value` is `None` for a level coded missing, which reads as
                // its type below.
                (115, Some(_), Some(level)) => format!("{level} hPa above ground"),
                (116, Some(_), Some(level)) => {
                    format!("{} hPa above ground", level.replace(" – ", "–"))
                }
                (103, Some(v), _) => format!("{v} m above sea level"),
                // As GRIB2's types 20, 106, 107, 109 and 160 read (#2427),
                // each in the unit Code Table 3 states it in.
                (20, Some(v), _) => format!("{} K isotherm", exact_decimal(v, 2)),
                (111, Some(v), _) => format!("{v} cm below ground"),
                (112, Some(_), Some(level)) => {
                    format!("{} cm below ground", level.replace(" – ", "–"))
                }
                (113, Some(v), _) => format!("{v} K isentropic"),
                (114, Some(_), Some(level)) => {
                    format!("{} K isentropic", level.replace(" – ", "–"))
                }
                (117, Some(v), _) => format!("{} PVU", exact_decimal(v, 3)),
                (160, Some(v), _) => format!("{v} m below sea level"),
                // The rest of Code Table 3's types that state a unit (#2475),
                // each in that unit, as `level` gives it. Layers of two
                // isobaric surfaces (101 in kPa, which `level` gives in hPa,
                // 121 and 141) and of two heights (104 and 106, in hm, which
                // `level` gives in m, #2497) read as GRIB2's isobaric and
                // height layers do. A sigma level (107) and a layer of two
                // (108, 128) read in σ.
                (101 | 121 | 141, Some(_), Some(level)) => to(level, "hPa"),
                (104, Some(_), Some(level)) => to(level, "m above sea level"),
                (106, Some(_), Some(level)) => to(level, "m above ground"),
                (107, Some(v), _) => format!("{} σ", exact_decimal(v, 4)),
                (108 | 128, Some(_), Some(level)) => range(level, "σ"),
                (125, Some(v), _) => format!("{v} cm above ground"),
                // NCEP's ocean isotherm, in tenths of a degree Celsius, and
                // layer between two depths below the ocean surface, in dam,
                // which `level` gives in m (#2497).
                (235, Some(v), _) if unit_is("°C") => {
                    format!("{} °C ocean isotherm", exact_decimal(v, 1))
                }
                (236, Some(_), Some(level)) if unit_is("m") => {
                    range(level, "m below ocean surface")
                }
                _ => match (level, level_type) {
                    (Some(level), Some(kind)) => format!("{level} {kind}"),
                    (Some(level), None) => level.to_string(),
                    (None, Some(kind)) => kind.to_string(),
                    (None, None) => format!("Level type {kind}"),
                },
            }
        }
        #[cfg(feature = "grib2")]
        LevelCodes::Grib2(first, second) => {
            // A layer between two surfaces of one type that reads as one
            // range, as wgrib2 writes it: `90–0 hPa above ground`,
            // `0–0.1 m below ground`.
            if let ((kind, Some((top, ts))), Some((other, Some((bottom, bs))))) =
                (*first, second.surface())
                && kind == other
                && let Some((shift, unit)) = grib2_range_unit(kind)
            {
                use fieldglass_grib2::scaled_value_text as decimal;
                // Two isotherms bound the layer: `263–273 K isotherms`.
                let plural = if kind == 20 { "s" } else { "" };
                return format!(
                    "{}–{} {unit}{plural}",
                    decimal(top, ts + shift),
                    decimal(bottom, bs + shift)
                );
            }
            let first = surface_label(*first);
            match second.surface() {
                Some(second) => format!("{first} to {}", surface_label(second)),
                None => first,
            }
        }
        // As a GRIB1 layer with its top coded missing reads (#2514), and
        // with the top named by its type when the bottom is of another
        // type, as an unknown bottom is named (#2500): `850 hPa bottom, top
        // missing` and `10 m above ground bottom, isobaric surface top
        // missing`.
        #[cfg(feature = "grib2")]
        LevelCodes::Grib2TopMissing(kind, second) => {
            let bottom = surface_label(*second);
            if *kind == second.0 {
                format!("{bottom} bottom, top missing")
            } else {
                format!("{bottom} bottom, {} top missing", surface_type_words(*kind))
            }
        }
    }
}

/// A GRIB2 surface type's Code Table 4.5 name without its unit, its first
/// letter lowercased, to follow a label: `Isobaric surface (Pa)` is
/// `isobaric surface`.
#[cfg(feature = "grib2")]
fn surface_type_words(kind: u8) -> String {
    let name = surface_label((kind, None));
    let name = match name.rsplit_once(" (") {
        Some((name, unit)) if unit.ends_with(')') => name.to_string(),
        _ => name,
    };
    lowercase_first(&name)
}

/// The label of a GRIB1 layer of type `kind` with one bound coded missing
/// (#2514), `top` or `bottom` `None`: the stated bound as a whole layer's
/// label words it, then the other named missing, so the label reads in
/// the note's "U is at ..." sentence: `500 hPa top, bottom missing` and
/// `850 hPa bottom, top missing` (101, and 141, whose top alone can be
/// missing), `0.95 σ top, bottom missing` (108), and for an eta layer
/// (120), which states no unit, its level type after it, `0.95 top, bottom
/// missing, layer between two eta levels`. Those are the layers
/// [`fieldglass_grib1::level_coded_missing`] can find one bound of missing,
/// each WMO's Code Table 3 row at every center (ADR 0024). Any other type
/// reads its octet as it stands, with its level type after it.
#[cfg(feature = "grib1")]
fn grib1_half_layer_label(
    kind: u8,
    top: Option<u8>,
    bottom: Option<u8>,
    level_type: Option<&str>,
) -> String {
    let named = || match level_type {
        Some(name) => lowercase_first(unitless_level_type(name)),
        None => format!("level type {kind}"),
    };
    let bound = |octet: u8, is_top: bool| match (kind, is_top) {
        // kPa, in hPa.
        (101, _) | (141, true) => format!("{} hPa", u16::from(octet) * 10),
        // 1100 hPa minus the octet.
        (141, false) => format!("{} hPa", 1100 - u16::from(octet)),
        (108, _) => format!("{} σ", exact_decimal(u16::from(octet), 2)),
        (120, _) => exact_decimal(u16::from(octet), 2),
        _ => octet.to_string(),
    };
    let layer = match (top, bottom) {
        (Some(top), None) => format!("{} top, bottom missing", bound(top, true)),
        (None, Some(bottom)) => format!("{} bottom, top missing", bound(bottom, false)),
        // Not a layer with one bound missing, which the caller does not
        // pass: its level type.
        _ => return named(),
    };
    match kind {
        101 | 108 | 141 => layer,
        _ => format!("{layer}, {}", named()),
    }
}

/// Whether a GRIB2 surface of Code Table 4.5 type `kind`, which states its
/// value in pascals, is shown in hectopascals (#2309): the departure level
/// of a mixed-layer parcel (18), an isobaric surface (100) and a pressure
/// difference from the ground (108), every type the table states in Pa.
#[cfg(feature = "grib2")]
pub(super) fn in_hectopascals(kind: u8) -> bool {
    matches!(kind, 18 | 100 | 108)
}

/// A GRIB2 level type's name in hectopascals: `Isobaric surface (Pa)` reads
/// `Isobaric surface (hPa)`. For the types whose values are shown in
/// hectopascals ([`in_hectopascals`]), so the name says the unit they are
/// in. GRIB1's names convert by [`Grib1Shown::name`].
#[cfg(feature = "grib2")]
pub(super) fn hectopascal_name(name: &str) -> String {
    name.replace("(Pa)", "(hPa)")
}

/// The unit of a GRIB1 level that Code Table 3 states in pascals or
/// kilopascals, which is shown in hectopascals (#2354), or in hectometres or
/// decametres, which is shown in metres (#2497).
#[cfg(feature = "grib1")]
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Grib1Shown {
    /// Pascals: an isobaric surface, type 210 at every center but NCEP (an
    /// ECMWF extension, eccodes' `isobaricInPa`) and type 126 at NCEP
    /// (ON388 Table 3).
    Pascals,
    /// Kilopascals: both surfaces of a layer between two isobaric levels,
    /// type 101.
    Kilopascals,
    /// Hectometres: both surfaces of a layer between two altitudes above
    /// sea level (104) or two heights above the ground (106).
    Hectometres,
    /// Decametres: both surfaces of NCEP's layer between two depths below
    /// the ocean surface (236).
    Decametres,
}

#[cfg(feature = "grib1")]
impl Grib1Shown {
    /// `raw`, a value in this unit, in hectopascals or metres, written out
    /// exactly as a decimal with no trailing zeros: 7 Pa is `0.07`, 85000 Pa
    /// `850`, 50 kPa `500`, 3 hm `300` and 3 dam `30`. The rule
    /// `fieldglass_grib2::scaled_value_text` writes a GRIB2 level by, here
    /// without that crate, which a GRIB1-only build does not have.
    fn text(self, raw: u16) -> String {
        match self {
            Grib1Shown::Pascals => exact_decimal(raw, 2),
            Grib1Shown::Kilopascals | Grib1Shown::Decametres => (u32::from(raw) * 10).to_string(),
            Grib1Shown::Hectometres => (u32::from(raw) * 100).to_string(),
        }
    }

    /// `raw`, a value in this unit, in hectopascals or metres, correctly
    /// rounded.
    pub(super) fn number(self, raw: f64) -> f64 {
        match self {
            Grib1Shown::Pascals => raw / 100.0,
            Grib1Shown::Kilopascals | Grib1Shown::Decametres => raw * 10.0,
            Grib1Shown::Hectometres => raw * 100.0,
        }
    }

    /// `name`, a level type as `level_type_str` gives it, with its unit
    /// prefix in the shown unit: `(kPa) Layer between two isobaric levels`
    /// reads `(hPa) Layer between two isobaric levels`, and `(hm) Layer
    /// between two heights above ground` reads `(m) Layer between two
    /// heights above ground`.
    fn name(self, name: &str) -> String {
        let (from, to) = match self {
            Grib1Shown::Pascals => ("(Pa) ", "(hPa) "),
            Grib1Shown::Kilopascals => ("(kPa) ", "(hPa) "),
            Grib1Shown::Hectometres => ("(hm) ", "(m) "),
            Grib1Shown::Decametres => ("(dam) ", "(m) "),
        };
        match name.strip_prefix(from) {
            Some(rest) => format!("{to}{rest}"),
            None => name.to_string(),
        }
    }
}

/// `raw × 10^-places` written out exactly as a decimal with no trailing
/// zeros: `exact_decimal(7, 2)` is `0.07`, `(26300, 2)` is `263` and
/// `(1500, 3)` is `1.5`. The rule `fieldglass_grib2::scaled_value_text`
/// writes a GRIB2 level by, here without that crate, which a GRIB1-only
/// build does not have.
#[cfg(feature = "grib1")]
fn exact_decimal(raw: u16, places: usize) -> String {
    let padded = format!("{raw:0>width$}", width = places + 1);
    let (whole, fraction) = padded.split_at(padded.len() - places);
    without_trailing_zeros(&format!("{whole}.{fraction}")).to_string()
}

/// `text`, a decimal, without the trailing zeros of its fraction, and
/// without its point when no fraction is left: `2.000` is `2`, `263.10` is
/// `263.1`, and `250` stays `250`. The rule [`exact_decimal`] writes by.
#[cfg(feature = "grib1")]
fn without_trailing_zeros(text: &str) -> &str {
    match text.split_once('.') {
        Some((whole, fraction)) => match fraction.trim_end_matches('0') {
            "" => whole,
            kept => &text[..=whole.len() + kept.len()],
        },
        None => text,
    }
}

/// The unit a GRIB1 message's level is stated in when Code Table 3, as it
/// applies at the message's center, states it in pascals, kilopascals,
/// hectometres or decametres, which [`grib1_display_level`] converts;
/// `None` for every other level type. The table's rows are what
/// [`fieldglass_grib1::level_unit`] reads, so this follows them.
#[cfg(feature = "grib1")]
pub(super) fn grib1_shown_unit(pds: &fieldglass_grib1::ProductDefinition) -> Option<Grib1Shown> {
    match fieldglass_grib1::level_unit(pds.level_type, pds.originating_centre)? {
        "Pa" => Some(Grib1Shown::Pascals),
        "kPa" => Some(Grib1Shown::Kilopascals),
        "hm" => Some(Grib1Shown::Hectometres),
        "dam" => Some(Grib1Shown::Decametres),
        _ => None,
    }
}

/// [`MessageInfo::display_level`] and [`MessageInfo::display_level_type`] of
/// a GRIB1 message (#2354): its level and level type in hectopascals where
/// [`grib1_shown_unit`] says Code Table 3 states them in pascals or
/// kilopascals, and in metres where it states them in hectometres or
/// decametres (#2497), each of a layer's two surfaces converted, and as
/// `level_value_str` and `level_type_str` give them otherwise, except that
/// each value is written without trailing zeros (#2475): `2` for a 2 PVU
/// surface, which `level_value_str` writes `2.000`, and `0.95 – 1` for a
/// sigma layer it writes `0.95 – 1.00`. That text is the exact decimal of
/// the octets in the table's decimals, so dropping the zeros keeps it
/// exact. A level coded missing reads as its level type there too (#2364),
/// as `level_value_str` gives it.
#[cfg(feature = "grib1")]
pub(super) fn grib1_display_level(
    pds: &fieldglass_grib1::ProductDefinition,
) -> (Option<String>, String) {
    let level = fieldglass_grib1::level_value_str(pds);
    let level_type = fieldglass_grib1::level_type_str(pds);
    let Some(unit) = grib1_shown_unit(pds) else {
        if grib1_level_missing(pds) {
            return (level, level_type);
        }
        let shown = level.map(|level| {
            level
                .split(" – ")
                .map(without_trailing_zeros)
                .collect::<Vec<_>>()
                .join(" – ")
        });
        return (shown, level_type);
    };
    let display_level_type = unit.name(&level_type);
    if grib1_level_missing(pds) {
        // `level` is the level type: so is this, in the shown unit (#2364).
        return (Some(display_level_type.clone()), display_level_type);
    }
    let (top, bottom) = (pds.level_value_1, pds.level_value_2);
    let shown = if lookup::grib1_layer(pds.level_type, pds.originating_centre) {
        // As `level_value_str` writes a layer.
        format!(
            "{} – {}",
            unit.text(u16::from(top)),
            unit.text(u16::from(bottom))
        )
    } else {
        unit.text(u16::from_be_bytes([top, bottom]))
    };
    (level.map(|_| shown), display_level_type)
}

/// Whether a GRIB1 message's level value is coded missing (#2364), which
/// [`fieldglass_grib1::level_coded_missing`] says from Code Table 3 at the
/// message's center.
#[cfg(feature = "grib1")]
pub(super) fn grib1_level_missing(pds: &fieldglass_grib1::ProductDefinition) -> bool {
    fieldglass_grib1::level_coded_missing(
        pds.level_type,
        pds.originating_centre,
        [pds.level_value_1, pds.level_value_2],
    )
}

/// [`MessageInfo::display_level`] and [`MessageInfo::display_level_type`] of
/// a GRIB2 message whose [`MessageInfo::level`] and
/// [`MessageInfo::level_type`] are `level` and `level_type` (#2328): the two
/// in the unit [`grib2_display_shift`] shows its first surface in, so in
/// hectopascals for a surface stated in pascals and in PVU for a potential
/// vorticity surface (#2427), and as they are otherwise.
#[cfg(feature = "grib2")]
pub(super) fn grib2_display_level(
    common: &fieldglass_grib2::HorizontalProductCommon,
    level: Option<&str>,
    level_type: Option<&str>,
) -> (Option<String>, Option<String>) {
    let first = &common.first_surface;
    let kind = first.surface_type;
    let shift = grib2_display_shift(kind);
    if shift == 0 {
        return (level.map(str::to_string), level_type.map(str::to_string));
    }
    let display_level = match (level, first.scaled_value, first.scale_factor) {
        (None, ..) => None,
        // The value `level` writes out, moved to the unit shown: Pa to hPa,
        // K m² kg⁻¹ s⁻¹ to PVU.
        (Some(_), Some(value), Some(scale)) => Some(fieldglass_grib2::scaled_value_text(
            value,
            i32::from(scale) + shift,
        )),
        // No value: `level` is the surface's name.
        (Some(name), ..) => Some(grib2_display_name(kind, name)),
    };
    (
        display_level,
        level_type.map(|name| grib2_display_name(kind, name)),
    )
}

/// The power of ten a GRIB2 surface of Code Table 4.5 type `kind` is shown
/// at against the unit the table states it in: 2 for a surface stated in
/// pascals and shown in hectopascals ([`in_hectopascals`], #2309), -6 for a
/// potential vorticity surface (109), stated in K m² kg⁻¹ s⁻¹ and shown in
/// PVU, 10⁻⁶ of that (#2427), and 0 for every other type, shown as stated.
/// The labels, [`MessageInfo::display_level`] and a group's level numbers
/// all move by it, so they state one unit.
#[cfg(feature = "grib2")]
pub(super) fn grib2_display_shift(kind: u8) -> i32 {
    match kind {
        _ if in_hectopascals(kind) => 2,
        109 => -6,
        _ => 0,
    }
}

/// A Code Table 4.5 type's name in the unit [`grib2_display_shift`] shows
/// it in: `Isobaric surface (Pa)` reads `Isobaric surface (hPa)`
/// ([`hectopascal_name`]), and `Potential vorticity surface (K m² kg⁻¹
/// s⁻¹)` reads `Potential vorticity surface (PVU)`. Every other name is
/// unchanged.
#[cfg(feature = "grib2")]
pub(super) fn grib2_display_name(kind: u8, name: &str) -> String {
    match kind {
        _ if in_hectopascals(kind) => hectopascal_name(name),
        109 => name.replace("(K m² kg⁻¹ s⁻¹)", "(PVU)"),
        _ => name.to_string(),
    }
}

/// One GRIB2 surface as [`level_label`] words it, its value in the decimals
/// its codes give it, as the message list prints a level.
#[cfg(feature = "grib2")]
fn surface_label((kind, value): Surface) -> String {
    use fieldglass_grib2::scaled_value_text as decimal;
    let name = || {
        fieldglass_grib2::lookup_fixed_surface(kind)
            .map_or_else(|| format!("Fixed surface {kind}"), str::to_string)
    };
    let Some((v, scale)) = value else {
        // A surface stated in pascals is named in hectopascals, as its value
        // would read (#2328), and a potential vorticity surface in PVU.
        return grib2_display_name(kind, &name());
    };
    if let Some((shift, unit)) = grib2_unit_words(kind) {
        return format!("{} {unit}", decimal(v, scale + shift));
    }
    // A level the table defines by a value in a sentence: the value goes
    // where the table says "the specified" (#2427).
    let (before, unit) = match kind {
        // Pa to hPa (#2309): no level reads in pascals.
        18 => {
            return format!(
                "Departure level of a {} hPa mixed-layer parcel",
                decimal(v, scale + 2)
            );
        }
        13 => (
            "Lowest level where vertically integrated cloud cover exceeds",
            "%",
        ),
        19 => ("Lowest level where cloud cover exceeds", "%"),
        21 => ("Lowest level where mass density exceeds", " kg m-3"),
        22 => ("Highest level where mass density exceeds", " kg m-3"),
        23 => ("Lowest level where air concentration exceeds", " Bq m-3"),
        24 => ("Highest level where air concentration exceeds", " Bq m-3"),
        25 => ("Highest level where radar reflectivity exceeds", " dBZ"),
        // An ocean level the table defines by a difference from the
        // near-surface value, which the value gives. Not 172, whose unit
        // the table gives as `m`, which no density difference is in: that
        // one keeps the table's own name.
        169 => (
            "Ocean level where water density (sigma-theta) differs from near-surface by",
            " kg m-3",
        ),
        170 => (
            "Ocean level where water potential temperature differs from near-surface by",
            " K",
        ),
        171 => (
            "Ocean level where vertical eddy diffusivity differs from near-surface by",
            " m2 s-1",
        ),
        _ => return format!("{} {}", decimal(v, scale), name()),
    };
    format!("{before} {}{unit}", decimal(v, scale))
}

/// The words a GRIB2 surface of Code Table 4.5 type `kind` reads in after
/// its value, and the power of ten its value is shown at against the unit
/// the table states it in, for the types whose name ends in that unit and
/// that read as `850 hPa` does (#2309, #2427, #2475): pressure in
/// hectopascals (100 and 108, stated in Pa), a height, depth or radius in
/// meters (a cloud base or top, 11, 12, 26 and 27, and a mixed layer depth,
/// 117, among them), a sigma level in σ (104), a temperature in kelvin, and potential vorticity in
/// PVU (109, stated in K m² kg⁻¹ s⁻¹, of which a PVU is 10⁻⁶). `None` for
/// every other type.
#[cfg(feature = "grib2")]
fn grib2_unit_words(kind: u8) -> Option<(i32, &'static str)> {
    Some(match kind {
        11 => (0, "m cumulonimbus base"),
        12 => (0, "m cumulonimbus top"),
        26 => (0, "m convective cloud layer base"),
        27 => (0, "m convective cloud layer top"),
        // Prose spells it American; the table's name keeps `centre`.
        30 => (0, "m from the center of the Sun"),
        117 => (0, "m mixed layer depth"),
        20 => (0, "K isotherm"),
        100 => (2, "hPa"),
        102 => (0, "m above sea level"),
        // Table 4.5 gives its unit as the "sigma" value: `0.995 σ`, as
        // GRIB1's type 107 reads.
        104 => (0, "σ"),
        103 => (0, "m above ground"),
        106 => (0, "m below ground"),
        107 => (0, "K isentropic"),
        108 => (2, "hPa above ground"),
        109 => (-6, "PVU"),
        160 => (0, "m below sea level"),
        161 => (0, "m below water surface"),
        _ => return None,
    })
}

/// [`grib2_unit_words`] for the types whose layer, two surfaces of the type,
/// reads as one range, `0–0.1 m below ground`: every one but an isobaric
/// layer and a height above the ground or the sea, which read
/// `1000 hPa to 850 hPa` as before, and a layer of two cloud bases or tops,
/// mixed layer depths or radii from the Sun, which reads `1000 m
/// cumulonimbus base to 2000 m cumulonimbus base`: as a range it would read
/// as one base spread over both heights.
#[cfg(feature = "grib2")]
fn grib2_range_unit(kind: u8) -> Option<(i32, &'static str)> {
    match kind {
        11 | 12 | 26 | 27 | 30 | 100 | 102 | 103 | 117 => None,
        _ => grib2_unit_words(kind),
    }
}

/// [`VectorMismatch::level`] for two messages: their labels when their level
/// codes differ. Not when either states no level to compare. The two are
/// always one edition, since a file holds one, so their codes compare.
///
/// Two levels of different types can read the same: a GRIB1 isobaric level
/// (100) at 500 hPa and an isobaric surface in pascals (210) at 50000 Pa
/// both read `500 hPa`, and a layer between two isobaric levels (101) reads
/// as one in mixed precision (141) does (#2475). Then each label names its
/// level type after it, its first letter lowercased, `500 hPa, isobaric
/// level` beside `500 hPa, isobaric surface`, so the note says what
/// differs. Where the two types share a name too, as NCEP's isobaric level
/// in pascals (126) shares 100's, each also gives its level type's code:
/// `500 hPa, isobaric level (type 100)` beside `500 hPa, isobaric level
/// (type 126)`. Two GRIB2 levels whose first surfaces read alike differ in
/// their second, so a second surface whose value is coded missing
/// ([`Second::Unknown`]) is named by its type rather than left out: `500 hPa
/// to isobaric surface, value missing` beside `500 hPa to 10 m above
/// ground`.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn message_level_mismatch(u: &MessageInfo, v: &MessageInfo) -> Option<[String; 2]> {
    let (cu, cv) = (LevelCodes::of(u)?, LevelCodes::of(v)?);
    if cu.same_level(&cv) {
        return None;
    }
    // Two levels whose first surfaces read alike differ in their second, so
    // an unknown one is named rather than left out, which would read as a
    // single level (#2500): `500 hPa to isobaric surface, value missing`
    // beside `500 hPa to 10 m above ground`. No two names in Code Table 4.5
    // are alike, so two unknown bottoms of two types read apart too.
    #[cfg(feature = "grib2")]
    {
        let grib2 = |codes: &LevelCodes| match codes {
            LevelCodes::Grib2(first, second) => Some((*first, *second)),
            LevelCodes::Grib2TopMissing(..) => None,
            #[cfg(feature = "grib1")]
            LevelCodes::Grib1(..) => None,
        };
        if let (Some((first_u, second_u)), Some((first_v, second_v))) = (grib2(&cu), grib2(&cv))
            && (matches!(second_u, Second::Unknown(_)) || matches!(second_v, Second::Unknown(_)))
            && surface_label(first_u) == surface_label(first_v)
        {
            let word = |codes: &LevelCodes, info: &MessageInfo| match grib2(codes) {
                // `Isobaric surface (hPa)` is `isobaric surface`.
                Some((first, Second::Unknown(kind))) => format!(
                    "{} to {}, value missing",
                    surface_label(first),
                    surface_type_words(kind)
                ),
                _ => level_label(info, codes),
            };
            return Some([word(&cu, u), word(&cv, v)]);
        }
    }
    let labels = [level_label(u, &cu), level_label(v, &cv)];
    if labels[0] != labels[1] {
        return Some(labels);
    }
    let named = |label: &str, info: &MessageInfo| match info.display_level_type.as_deref() {
        Some(kind) => format!("{label}, {}", lowercase_first(unitless_level_type(kind))),
        None => label.to_string(),
    };
    let named = [named(&labels[0], u), named(&labels[1], v)];
    if named[0] != named[1] {
        return Some(named);
    }
    Some([
        format!("{} (type {})", named[0], cu.first_kind()),
        format!("{} (type {})", named[1], cv.first_kind()),
    ])
}

/// `name` with its first letter lowercased, to follow a label after a
/// comma: `Isobaric level` is `isobaric level`. No name in Code Table 3 or
/// 4.5 starts with an acronym or a proper noun.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn lowercase_first(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A level type's name without the `(<unit>) ` GRIB1's
/// `fieldglass_grib1::level_type_str` puts before it, which the label it
/// follows already states: `(hPa) Isobaric level` is `Isobaric level`.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn unitless_level_type(kind: &str) -> &str {
    kind.strip_prefix('(')
        .and_then(|rest| rest.split_once(") "))
        .map_or(kind, |(_, name)| name)
}

/// [`VectorMismatch::time`] for two messages: their reference time and
/// forecast, as each states them, when either differs. The reference time is
/// left out of both labels when the two share it. Not when the two share a
/// reference time and either states no forecast to compare (a GRIB2 product
/// template that carries none).
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn message_time_mismatch(u: &MessageInfo, v: &MessageInfo) -> Option<[String; 2]> {
    if u.reference_time == v.reference_time {
        let (fu, fv) = (u.forecast.as_ref()?, v.forecast.as_ref()?);
        return (fu != fv).then(|| [fu.clone(), fv.clone()]);
    }
    let label = |m: &MessageInfo| match &m.forecast {
        Some(forecast) => format!("{} {forecast}", m.reference_time),
        None => m.reference_time.clone(),
    };
    Some([label(u), label(v)])
}

/// [`VectorMismatch::run`] for two messages: their reference times, when
/// they differ.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn message_run_mismatch(u: &MessageInfo, v: &MessageInfo) -> Option<[String; 2]> {
    (u.reference_time != v.reference_time)
        .then(|| [u.reference_time.clone(), v.reference_time.clone()])
}

/// [`VectorMismatch::ensemble`] for two messages: their member numbers, when
/// both are ensemble members and the members differ.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn message_ensemble_mismatch(u: &MessageInfo, v: &MessageInfo) -> Option<[String; 2]> {
    let (mu, mv) = (u.ensemble_member?, v.ensemble_member?);
    (mu != mv).then(|| [mu.to_string(), mv.to_string()])
}

/// [`VectorMismatch::derived_forecast`] for two messages: what each is, when
/// one is a derived forecast and the other a member, or the two are derived
/// forecasts with different Code Table 4.7 codes (#1794). Not when either is
/// neither, or its derived forecast is coded missing (255); two members are
/// [`message_ensemble_mismatch`]'s.
#[cfg(any(feature = "grib1", feature = "grib2"))]
fn message_derived_mismatch(u: &MessageInfo, v: &MessageInfo) -> Option<[String; 2]> {
    let (ku, kv) = (EnsembleKind::of(u)?, EnsembleKind::of(v)?);
    let either_derived =
        matches!(ku, EnsembleKind::Derived(_)) || matches!(kv, EnsembleKind::Derived(_));
    (either_derived && ku != kv).then(|| [ku.label(), kv.label()])
}

/// What one GRIB message is of an ensemble, for
/// [`message_derived_mismatch`].
#[cfg(any(feature = "grib1", feature = "grib2"))]
#[derive(Clone, Copy, PartialEq)]
enum EnsembleKind {
    /// One member, by its perturbation number.
    Member(u8),
    /// A derived forecast, by its Code Table 4.7 code, never 255.
    Derived(u8),
}

#[cfg(any(feature = "grib1", feature = "grib2"))]
impl EnsembleKind {
    /// `None` for a message that is neither, or whose derived forecast is
    /// coded missing. Only GRIB2 states a derived forecast this reads: it is
    /// [`MessageFingerprint`]'s, templates 4.2 and 4.12.
    fn of(m: &MessageInfo) -> Option<Self> {
        if let MessageFingerprint::Grib2 {
            derived_forecast: Some(code),
            ..
        } = m.fingerprint
        {
            return (code != 255).then_some(Self::Derived(code));
        }
        m.ensemble_member.map(Self::Member)
    }

    /// `member 7`, or the derived forecast in Code Table 4.7's words, lower
    /// case after `the` as it reads mid-sentence: `the spread of all
    /// members`. A code the table leaves unassigned or local reads as
    /// `derived forecast 200`.
    fn label(self) -> String {
        match self {
            Self::Member(n) => format!("member {n}"),
            Self::Derived(code) => derived_forecast_name(code).map_or_else(
                || format!("derived forecast {code}"),
                |name| format!("the {}", name.to_lowercase()),
            ),
        }
    }
}

/// Code Table 4.7's name for `code`, which only a GRIB2 build has.
#[cfg(feature = "grib2")]
fn derived_forecast_name(code: u8) -> Option<&'static str> {
    fieldglass_grib2::lookup_derived_forecast(code)
}

/// Code Table 4.7's name for `code`, which only a GRIB2 build has. A GRIB1
/// build reads no GRIB2 message, so never asks.
#[cfg(all(feature = "grib1", not(feature = "grib2")))]
fn derived_forecast_name(_code: u8) -> Option<&'static str> {
    None
}

/// [`MessageInfo::derived_forecast`] for a Code Table 4.7 code: the table's
/// name, `Derived forecast <code>` for a code it leaves unassigned or to local
/// use, and `Derived forecast, kind missing` for 255, whose table name
/// (`Missing`) would not say what the message is (#1850).
#[cfg(feature = "grib2")]
fn derived_forecast_wording(code: u8) -> String {
    match code {
        255 => "Derived forecast, kind missing".to_string(),
        _ => fieldglass_grib2::lookup_derived_forecast(code)
            .map_or_else(|| format!("Derived forecast {code}"), str::to_string),
    }
}

/// The GRIB2 half of [`MessageFingerprint`] (#959): the §0, §1, §3 and §4 codes
/// as written.
#[cfg(feature = "grib2")]
fn grib2_fingerprint(msg: &fieldglass_grib2::Grib2Message) -> MessageFingerprint {
    let common = msg.pds().common();
    let surface = |s: &fieldglass_grib2::FixedSurface| crate::api::SurfaceCodes {
        surface_type: s.surface_type,
        scale_factor: s.scale_factor,
        scaled_value: s.scaled_value,
    };
    let stats = msg.pds().stats();
    // The ensemble block (4.1) and the derived-forecast block (4.2, 4.12) are
    // read into named fields below, and their counts are not part of the
    // identity, so neither reaches `product_octets` (#959). A template the
    // reader could not parse keeps every octet, whatever its number. A
    // chemistry or aerosol template keeps its constituent type and size and
    // wavelength ranges there as written, which tell two of its fields apart;
    // its ensemble block is the named fields, as 4.1's is (#1130).
    let unread = match &msg.pds().template {
        fieldglass_grib2::ProductTemplate::SharedLayout(t) if matches!(t.number, 1 | 2 | 12) => {
            &[][..]
        }
        fieldglass_grib2::ProductTemplate::Constituent(t) => &t.qualifier[..],
        _ => msg.pds().unread_octets(),
    };
    let ensemble = msg.pds().ensemble_member();
    // Code Tables 4.1 and 4.2 reserve 192-254 for local use.
    let local = common.is_some_and(|c| {
        (192..=254).contains(&c.parameter_category) || (192..=254).contains(&c.parameter_number)
    });
    MessageFingerprint::Grib2 {
        discipline: msg.is().discipline,
        product_template: msg.pds().template_number,
        product_octets: (!unread.is_empty())
            .then(|| unread.iter().map(|b| format!("{b:02x}")).collect()),
        ensemble_type: ensemble.map(|(kind, _)| kind),
        ensemble_member: ensemble.map(|(_, member)| member),
        derived_forecast: msg.pds().derived_forecast(),
        local_centre: local.then_some(msg.ids().centre),
        parameter_category: common.map(|c| c.parameter_category),
        parameter_number: common.map(|c| c.parameter_number),
        first_surface: common.map(|c| surface(&c.first_surface)),
        second_surface: common.map(|c| surface(&c.second_surface)),
        reference_time: msg.ids().reference_time_iso8601(),
        forecast_time_unit: common.map(|c| c.forecast_time_unit),
        forecast_time: common.map(|c| c.forecast_time),
        range_end: stats.map(fieldglass_grib2::StatisticalProcessing::end_time_iso8601),
        statistics: stats
            .map(|st| {
                st.specs
                    .iter()
                    .map(|spec| crate::api::StatisticalStep {
                        process: spec.stat_process,
                        length_unit: spec.stat_length_unit,
                        length: spec.stat_length,
                        // How far apart the fields are, and which time moves
                        // between them, tell two statistics apart, as wgrib2's
                        // `124@6 hour ave(anl)` does (#1636).
                        increment_type: Some(spec.time_increment_type),
                        increment_unit: Some(spec.increment_unit),
                        increment: Some(spec.increment),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        grid_template: msg.gds().template_number,
        dimensions: msg.gds().dimensions().map(|(ni, nj)| [ni, nj]),
        data_points: msg.gds().num_data_points,
    }
}

/// `(abbreviation, name, units)` for one GRIB2 message. Split out for the
/// reason [`grib1_parameter`] is.
#[cfg(feature = "grib2")]
fn grib2_parameter(msg: &fieldglass_grib2::Grib2Message) -> ParameterNames {
    let discipline = msg.is().discipline;
    // A template with no horizontal product common carries no category and no
    // number, so there is nothing to name and nothing to report as unresolved
    // either — every field is `None` (#775). Only a message that *has* the
    // codes and finds no table for them gets the fallback (#633).
    let Some(common) = msg.pds().common() else {
        return (None, None, None);
    };
    match fieldglass_grib2::lookup_parameter(
        msg.ids().originator(),
        discipline,
        common.parameter_category,
        common.parameter_number,
    ) {
        Some((abbr, long, units)) => stated(abbr, long, units),
        // The format crate owns the fallback rendering, so this seam and the
        // napi one cannot disagree about it (#633).
        None => (
            None,
            Some(fieldglass_grib2::unresolved_parameter(
                discipline,
                common.parameter_category,
                common.parameter_number,
            )),
            None,
        ),
    }
}

#[cfg(feature = "grib2")]
/// `unstructured` is the placement of the message's §3.101 grid when the
/// session has coordinates for it (ADR-0019), and replaces the declared grid,
/// which places nothing.
fn grib2_message(
    reader: &fieldglass_grib2::Grib2Reader<Bytes>,
    index: usize,
    unstructured: Option<Arc<Georef>>,
) -> MessageInfo {
    let msg = &reader.messages()[index];
    let common = msg.pds().common();
    let (abbreviation, parameter, units) = grib2_parameter(msg);
    // The format crate owns every display rule (#545); a template with no
    // horizontal product common has none of the three fields to render, and
    // says so with `None` rather than a placeholder of the library's choosing
    // (#775).
    let (level, level_type) = match common {
        Some(c) => (
            fieldglass_grib2::level_value_str(c),
            Some(fieldglass_grib2::level_type_str(c)),
        ),
        None => (None, None),
    };
    let (display_level, display_level_type) = match common {
        Some(c) => grib2_display_level(c, level.as_deref(), level_type.as_deref()),
        None => (None, None),
    };
    let grid = match (unstructured, unstructured::identity(msg.gds())) {
        // The placement says where the grid is, but the message list carries
        // no coordinate array: a D2 grid's is 2 × 542,040 numbers, which no
        // list needs and napi's JSON conversion refuses. Its geometry is the
        // grid's identity, as before it was placed; the cell centers stay
        // behind `decode`, `probe` and the render calls.
        (Some(placed), Some(id)) => Georef {
            geometry: GridGeometry::Unstructured(id),
            ..(*placed).clone()
        },
        (Some(placed), None) => (*placed).clone(),
        (None, _) => Georef::from_container(
            &GridGeometry::from(msg.gds()),
            grib2_scan(msg),
            &msg.gds().template_name(),
            msg.gds().bounds(),
            grib2_without_geometry(msg.gds()),
            msg.gds().dimensions(),
        )
        .with_points_per_row(msg.gds().points_per_row()),
    };
    // A HEALPix grid placed some way this build does not lands nowhere, and
    // nothing draws it (#2103).
    let refused = grib2_refused_placement(msg);
    // Every GRIB2 message carries a §3, so the no-grid answer is unreachable;
    // `NoRaster` is what it would be.
    let (placement, reprojectable, supports) = match &refused {
        Some((placement, _)) => (*placement, false, GridSupport::default()),
        None => landing(
            reader.synthesis_grid(index),
            Some(&grid),
            Placement::NoRaster,
        ),
    };
    // Nothing draws it in any form, so the declared grid offers nothing
    // either, its source view included (#2119).
    let mut grid = grid;
    if refused.is_some() {
        grid.supports = GridSupport::default();
    }
    let grid_turned = match &msg.gds().template {
        fieldglass_grib2::GridTemplate::Healpix(t) => t.turned_note(),
        _ => None,
    };
    MessageInfo {
        // Round-trips the `u32` handle `Session::message` was given and
        // `check_index` widened, so it cannot be a narrowing in practice.
        index: index as u32,
        offset_bytes: msg.byte_offset(),
        field_in_message: Some(msg.field_in_message()),
        parameter,
        abbreviation,
        units,
        level,
        level_type,
        display_level,
        display_level_type,
        level_coordinate: common.and_then(level_coordinate::grib2),
        reference_time: msg.ids().reference_time_iso8601(),
        // A statistic shows its window, not its start (#1566).
        forecast: fieldglass_grib2::product_forecast_display(msg.pds()),
        packing: Some(msg.drs().template_name()),
        grid: Some(grid),
        placement,
        unstructured_grid: unstructured::info(msg.ids().centre, msg.gds()),
        reprojectable,
        supports,
        size_label: msg.gds().size_label(),
        truncation: reader.synthesis_truncation(index).map(Into::into),
        counts_disagree: reader.spectral_counts_disagree(index),
        placement_refusal: refused.map(|(_, why)| why),
        grid_turned,
        // What the identity's `ensemble_member` is read from, so the two agree.
        ensemble_member: msg.pds().ensemble_member().map(|(_, member)| member),
        // And the identity's `derived_forecast`, worded (#1850).
        derived_forecast: msg.pds().derived_forecast().map(derived_forecast_wording),
        // Where the product starts, by the rule both editions share (#1684).
        forecast_hours: common.and_then(fieldglass_grib2::forecast_hours),
        uv_relative_to_grid: msg.gds().uv_relative_to_grid(),
        originating_centre: centre_name(
            fieldglass_grib2::lookup_centre(msg.ids().centre),
            msg.ids().centre,
        ),
        originating_centre_code: Some(msg.ids().centre),
        sub_centre: sub_centre_name(msg.ids().centre, msg.ids().sub_centre),
        sub_centre_code: Some(msg.ids().sub_centre),
        // The reader only yields messages whose §0 octet 8 is 2.
        identification: Identification::Grib2 {
            discipline: named(
                fieldglass_grib2::lookup_discipline(msg.is().discipline),
                "Discipline",
                msg.is().discipline,
            ),
            production_status: named(
                fieldglass_grib2::lookup_production_status(msg.ids().production_status),
                "Production status",
                msg.ids().production_status,
            ),
            data_type: named(
                fieldglass_grib2::lookup_data_type(msg.ids().data_type),
                "Data type",
                msg.ids().data_type,
            ),
        },
        fingerprint: grib2_fingerprint(msg),
        total_length_bytes: msg.is().total_length,
    }
}

#[cfg(all(test, feature = "grib2", feature = "render", feature = "analysis"))]
mod tests {
    use super::*;
    use fieldglass_core::{LatLonParams, RotatedLatLonParams, projection::GridGeometry};

    /// The shape refusals give each noun and verb its count's number (#2366).
    #[test]
    fn a_field_shape_refusal_agrees_in_number() {
        let geometry = GridGeometry::LatLon(LatLonParams {
            ni: 1,
            nj: 1,
            lat_first: 0.0,
            lon_first: 0.0,
            lat_last: 0.0,
            lon_last: 0.0,
        });
        let georef = Georef::from_geometry(&geometry, Scan::north_down());
        let refused = |ni, nj, values: Vec<f64>| {
            let values = Values::F64(values);
            let mask = vec![1; values.len()];
            require_field_shape(&Cells {
                values: &values,
                mask: &mask,
                ni,
                nj,
                georef: &georef,
            })
            .expect_err("not one value per cell")
            .message()
            .to_string()
        };
        assert_eq!(
            refused(1, 1, vec![1.0, 2.0]),
            "a 1×1 grid has 1 cell, and 2 values were given"
        );
        assert_eq!(
            refused(2, 1, vec![1.0]),
            "a 2×1 grid has 2 cells, and 1 value was given"
        );

        let values = Values::F64(Vec::new());
        let empty = Cells {
            values: &values,
            mask: &[],
            ni: 1,
            nj: 0,
            georef: &georef,
        };
        let error = paint_cells(
            &empty,
            None,
            &PaletteOptions::default(),
            crate::Orientation::NorthUp,
        )
        .expect_err("no cells");
        assert_eq!(
            error.message(),
            "nothing to draw: the field is 1 column by 0 rows"
        );
    }

    /// A whole number of hectopascals reads whole, 0 Pa as `0 hPa` (#1140).
    #[cfg(feature = "grib2")]
    #[test]
    fn an_isobaric_level_reads_in_whole_hectopascals_when_it_is_whole() {
        let hpa = |value, scale| surface_label((100, Some(reduced(value, scale))));
        assert_eq!(hpa(0, 0), "0 hPa");
        assert_eq!(hpa(0, 3), "0 hPa");
        assert_eq!(hpa(85000, 0), "850 hPa");
        assert_eq!(hpa(1, -5), "1000 hPa");
        assert_eq!(hpa(5, 0), "0.05 hPa");
        assert_eq!(hpa(-25, 1), "-0.025 hPa");
    }

    /// A surface stated in pascals with no value is named in hectopascals, as
    /// `MessageInfo::display_level` and the group labels name it (#2328);
    /// every other surface with no value keeps its own name.
    #[cfg(feature = "grib2")]
    #[test]
    fn a_surface_stated_in_pascals_is_named_in_hectopascals_without_a_value() {
        assert_eq!(surface_label((100, None)), "Isobaric surface (hPa)");
        assert_eq!(
            surface_label((108, None)),
            "Level at specified pressure difference from ground (hPa)"
        );
        assert_eq!(
            surface_label((18, None)),
            "Departure level of a mixed layer parcel of air with specified layer depth (hPa)"
        );
        assert_eq!(
            surface_label((103, None)),
            "Specified height above ground (m)"
        );
        assert_eq!(
            surface_label((109, None)),
            "Potential vorticity surface (PVU)"
        );
        assert_eq!(surface_label((1, None)), "Ground or water surface");
    }

    /// `palette_with_range` and its display twin build the palette once each,
    /// where calling the separate methods builds it twice (#1196).
    #[cfg(all(feature = "render", feature = "grib2"))]
    #[test]
    fn a_palette_with_its_range_builds_the_palette_once() {
        fn builds(f: impl FnOnce()) -> u32 {
            let before = PALETTE_BUILDS.with(std::cell::Cell::get);
            f();
            PALETTE_BUILDS.with(std::cell::Cell::get) - before
        }
        // The palette methods read only the field, not the reader behind the
        // session, so a small field built in memory is enough.
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let geometry = GridGeometry::LatLon(LatLonParams {
            ni: 2,
            nj: 2,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 180.0,
        });
        let georef = Georef::from_geometry(&geometry, Scan::north_down());
        let field = Field {
            values: Values::F64(vec![1.0, 2.0, 3.0, 4.0]),
            mask: vec![1; 4],
            ni: 2,
            nj: 2,
            georef: georef.clone(),
            truncation: None,
            origin: ValueOrigin::Decoded,
            stats: Stats {
                min: Some(1.0),
                max: Some(4.0),
                valid_count: 4,
            },
            parameter: None,
            units: None,
        };
        let display = DisplayField {
            values: Values::F64(vec![1.0, 2.0, 3.0, 4.0]),
            mask: vec![1; 4],
            ni: 2,
            nj: 2,
            georef,
            reduction: 1,
            truncation: None,
            parameter: None,
            units: None,
        };
        let session = grib2_session();
        let options = PaletteOptions::default();

        assert_eq!(
            builds(|| {
                session.palette_with_range(&field, &options).expect("both");
            }),
            1
        );
        assert_eq!(
            builds(|| {
                session.palette(&field, &options).expect("a palette");
                session.palette_range(&field, &options).expect("a range");
            }),
            2,
            "the separate calls are the cost the combined one removes"
        );
        assert_eq!(
            builds(|| {
                session
                    .palette_display_with_range(&display, Some(&field.stats), &options)
                    .expect("both");
            }),
            1
        );
    }

    /// A message can declare a zero-width grid, and `decode` accepts it: zero
    /// values match a zero-cell raster. `probe` must answer `None` for such a
    /// field.
    ///
    /// The guard it exercises is belt-and-braces, and honestly so: every
    /// geometry's own inverse already refuses a grid with no extent, so the
    /// clamp below it is not reached today. It is there because the clamp's
    /// bounds are `0.0 ..= ni - 1.0`, which *cross* at `ni == 0`, and
    /// `f64::clamp` panics rather than saturating when its bounds cross —
    /// see the assertion at the end. A future geometry whose inverse is more
    /// permissive would turn that into an aborted Worker.
    #[test]
    fn probing_an_empty_raster_answers_rather_than_panicking() {
        let geometry = GridGeometry::LatLon(LatLonParams {
            ni: 0,
            nj: 0,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 359.0,
        });
        let field = Field {
            values: Values::F64(Vec::new()),
            mask: Vec::new(),
            ni: 0,
            nj: 0,
            georef: Georef::from_geometry(&geometry, Scan::north_down()),
            truncation: None,
            origin: ValueOrigin::Decoded,
            stats: Stats {
                min: None,
                max: None,
                valid_count: 0,
            },
            parameter: None,
            units: None,
        };
        // The session is irrelevant to `probe`; it reads only the field.
        if !crate::test_fixtures::outside_workspace() {
            assert!(grib2_session().probe(&field, 0.0, 0.0).is_none());
        }

        // The hazard the guard exists for, stated rather than assumed.
        assert!(
            std::panic::catch_unwind(|| 0.0_f64.clamp(0.0, -1.0)).is_err(),
            "f64::clamp is expected to panic on crossed bounds; if it ever \
             saturates instead, the guard above is redundant"
        );
    }

    /// A session over an arbitrary fixture, for the operations that read only
    /// the `Field` handed to them and never the reader behind it. The fixture
    /// is `fieldglass-grib2`'s, so a caller first asks
    /// [`outside_workspace`](crate::test_fixtures::outside_workspace).
    fn grib2_session() -> Session {
        Session {
            reader: Reader::Grib2(Box::new(
                fieldglass_grib2::Grib2Reader::from_source(Box::new(crate::test_fixtures::sibling(
                    "../fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2",
                )) as Bytes)
                .expect("parse"),
            )),
            reduced_hover: ReducedHover::default(),
            #[cfg(feature = "grib2")]
            grids: unstructured::UnstructuredGrids::default(),
            detected: Vec::new(),
        }
    }

    /// A field on a grid periodic in its *rotated* frame, for the two questions
    /// this crate used to answer with `periodic_x` and now asks the geometry.
    fn rotated_periodic_field(values: Vec<f64>) -> Field {
        let geometry = GridGeometry::RotatedLatLon(RotatedLatLonParams {
            ni: 16,
            nj: 8,
            lat_first: 40.0,
            lon_first: 0.0,
            lat_last: -40.0,
            // A full turn once the 22.5° step is counted.
            lon_last: 337.5,
            south_pole_lat: -30.0,
            south_pole_lon: 10.0,
            angle_of_rotation: 0.0,
        });
        let mask = vec![1u8; values.len()];
        Field {
            values: Values::F64(values),
            mask,
            ni: 16,
            nj: 8,
            georef: Georef::from_geometry(&geometry, Scan::north_down()),
            truncation: None,
            origin: ValueOrigin::Decoded,
            stats: Stats {
                min: Some(0.0),
                max: Some(15.0),
                valid_count: 128,
            },
            parameter: None,
            units: None,
        }
    }

    /// The two answers this crate composed for itself, now the geometry's — and
    /// rotated lat/lon is the family where the two questions come apart.
    ///
    /// A rotated grid's columns close on themselves, so `periodic_x` is `true`
    /// and the warp may wrap a column index. Neither of the questions below
    /// follows from that, because both are about *geographic* longitude, which
    /// along a rotated row is neither uniform nor monotonic:
    ///
    /// * the default warp window used to be widened a full turn on the strength
    ///   of `periodic_x`, which frames a rotated polar cap 23° wide as the whole
    ///   globe;
    /// * the contour tracer used to be told to unwrap the seam on the same
    ///   strength, which sweeps most of the way round the globe and draws a
    ///   rim-to-rim streak in place of closing a one-cell gap.
    ///
    /// `fieldglass-napi` never did either, which is the divergence #571 closed.
    #[test]
    fn a_periodic_rotated_grid_neither_widens_its_window_nor_unwraps_its_seam() {
        let field = rotated_periodic_field((0..128).map(|k| f64::from(k % 16)).collect());
        assert!(
            field.georef.periodic_x,
            "the columns really do close on themselves"
        );

        let warped = warp_field(
            &field,
            &WarpOptions {
                bounds: None,
                resampling: Resampling::Nearest,
                width: None,
                height: None,
            },
        )
        .expect("a periodic rotated grid warps");
        let extent = field
            .georef
            .geometry
            .lonlat_bbox()
            .expect("the walk places it");
        let window = LonLatBox::from_array(warped.bounds);
        assert!(
            (window.lon_max - window.lon_min - (extent.lon_max - extent.lon_min)).abs() < 1e-9,
            "the window must be the walked extent, not a full turn: got {}°, \
             extent {}°",
            window.lon_max - window.lon_min,
            extent.lon_max - extent.lon_min
        );

        // The tracer takes the bounded march, asked through `Session::contours`
        // itself rather than through a copy of its rule. A ramp across the
        // columns crosses every level once per row, and the global march adds
        // the seam cell between column 15 and column 0 — where the ramp falls 15
        // back to 0 and so crosses every level a second time — so the two are
        // distinguishable by segment count alone.
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let session = grib2_session();
        let levels = [4.5, 9.5];
        let bounded: usize = session
            .contours(&field, &levels, &ContourOptions::default())
            .expect("contours")
            .iter()
            .map(|l| l.segments.len())
            .sum();
        let cells: Vec<Option<f64>> = optional_values(&field);
        let unwrapped: usize = fieldglass_core::contour_segments_global(&cells, 16, 8, &levels)
            .iter()
            .map(|l| l.segments.len())
            .sum();
        assert!(
            bounded < unwrapped,
            "the bounded march must draw fewer segments than the unwrapped one, \
             or this test cannot tell them apart: {bounded} vs {unwrapped}"
        );
    }

    /// The swath fixture: four variables, all placed by one 2-D coordinate
    /// pair. Reached from a unit test rather than `tests/` because what is
    /// being asserted is the memo's *keying*, which is private — an
    /// integration test can only see that the answers agree, not that they
    /// came from one entry.
    #[cfg(feature = "netcdf")]
    const SWATH: &str = "../fieldglass-netcdf/tests/fixtures/mirs_swath_n21.nc";

    /// A real tripolar ocean mesh, whose fields carry a third axis — so a
    /// cross-section through one is a slice its 2-D coordinates do not span.
    #[cfg(feature = "netcdf")]
    const TRIPOLAR: &str = "../fieldglass-netcdf/tests/fixtures/rtofs_tripolar_arctic.nc";

    /// The memo a session is holding, panicking if the session is not one that
    /// holds arrays.
    #[cfg(feature = "netcdf")]
    fn memo(session: &Session) -> Vec<PlacementKey> {
        let Reader::Arrays(a) = &session.reader else {
            panic!("this fixture is a container of arrays");
        };
        let mut keys: Vec<_> = a
            .placements
            .lock()
            .expect("not poisoned")
            .keys()
            .cloned()
            .collect();
        keys.sort_by_key(|k| format!("{k:?}"));
        keys
    }

    /// Every field on one mesh shares one cached index (ADR-0011).
    ///
    /// This is the property the whole memo turns on, and the reason the key is
    /// the coordinate pair rather than the field: the four swath variables are
    /// on the same lat/lon pair, so placing all four must leave **one** entry.
    /// Keyed per field it would leave four, and a global ocean grid would pay
    /// its `O(n log n)` build and its whole footprint once per variable.
    #[cfg(feature = "netcdf")]
    #[test]
    fn one_coordinate_pair_serves_every_field_on_it() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let session = Session::open(crate::test_fixtures::sibling(SWATH)).expect("the swath opens");
        let vars = session.variables();
        assert_eq!(vars.len(), 4, "the fixture's four swath variables");

        for (i, v) in vars.iter().enumerate() {
            let (Some(y), Some(x)) = (v.detected_y_dim, v.detected_x_dim) else {
                panic!("{}: a swath variable has detected axes", v.name);
            };
            let placed = session
                .place_slice(i as u32, y, x)
                .unwrap_or_else(|e| panic!("{}: {e}", v.name));
            // Placed by a coordinate lookup, and captioned by the name a user
            // knows it by (#808).
            assert_eq!(placed.family(), "curvilinear", "{} is curvilinear", v.name);
        }

        let keys = memo(&session);
        assert_eq!(keys.len(), 1, "four fields, one mesh, one entry: {keys:?}");
        let PlacementKey::Coordinates { lat, lon } = &keys[0] else {
            panic!("a curvilinear slice is keyed on its coordinate pair: {keys:?}");
        };
        assert!(
            lat.contains("Latitude") && lon.contains("Longitude"),
            "keyed on the pair that built it, qualified: {lat:?} {lon:?}"
        );
    }

    /// The guard on sharing: a cross-section is not placed by the pair, so it
    /// must not be served the pair's answer.
    ///
    /// The failure this rules out is the one coordinate-keying invites. Asking
    /// for a *different* axis pair on a curvilinear array — here the swath's
    /// scan-line axis against its channel axis — is a slice the 2-D
    /// coordinates do not span. If the key ignored the axes, the second call
    /// would hit the first call's entry and report a lookup geometry for a
    /// slice that has none, placing the raster on the wrong cells entirely.
    #[cfg(feature = "netcdf")]
    #[test]
    fn a_slice_the_pair_does_not_span_is_keyed_and_placed_on_its_own() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let session =
            Session::open(crate::test_fixtures::sibling(TRIPOLAR)).expect("the mesh opens");
        let vars = session.variables();
        let (index, var) = vars
            .iter()
            .enumerate()
            .find(|(_, v)| v.dims.len() > 2 && v.detected_y_dim.is_some())
            .map(|(i, v)| (i as u32, v))
            .expect("a variable with a third axis to cut against");
        let (y, x) = (
            var.detected_y_dim.expect("a detected Y"),
            var.detected_x_dim.expect("a detected X"),
        );
        let other = (0..var.dims.len() as u32)
            .find(|d| *d != y && *d != x)
            .expect("a third axis");

        let image = session.place_slice(index, y, x).expect("the image slice");
        assert_eq!(image.family(), "curvilinear");

        // The same array, cut the other way: the third axis against X.
        let cross = session
            .place_slice(index, other, x)
            .expect("the cross-section places");
        assert_ne!(
            cross.family(),
            "curvilinear",
            "the coordinate pair does not span these axes, so it cannot place them"
        );

        let keys = memo(&session);
        assert_eq!(
            keys.len(),
            2,
            "two distinct questions, two entries: {keys:?}"
        );
        assert!(
            keys.iter()
                .any(|k| matches!(k, PlacementKey::Coordinates { .. })),
            "the image slice keyed on its pair: {keys:?}"
        );
        assert!(
            keys.iter().any(|k| matches!(
                k,
                PlacementKey::Axes { array, y: ky, x: kx }
                    if array == &var.name
                        && *ky == other as usize
                        && *kx == x as usize
            )),
            "the cross-section keyed on its own array and axes: {keys:?}"
        );
    }

    /// RTOFS's three ice fields, each decoded and placed twice and read as
    /// cells, build the mesh once: the memo holds one entry, keyed on the
    /// coordinate pair, which is what a repaint and a step through the
    /// fields of the extension's NetCDF handle now read (#1807).
    #[cfg(feature = "netcdf")]
    #[test]
    fn every_read_of_a_mesh_builds_its_placement_once() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let session = Session::open(crate::test_fixtures::sibling(TRIPOLAR)).expect("opens");
        let vars = session.variables();
        assert_eq!(vars.len(), 3, "the three ice fields");
        for _ in 0..2 {
            for (index, var) in vars.iter().enumerate() {
                let index = index as u32;
                let (y, x) = (
                    var.detected_y_dim.expect("a detected Y"),
                    var.detected_x_dim.expect("a detected X"),
                );
                let indices = Selection::from_indices(&var.dims, &[y, x], &vec![0; var.dims.len()])
                    .expect("one index per axis");
                session
                    .decode_slice(index, y, x, &indices, &DecodeOptions::default())
                    .expect("decodes");
                session
                    .decode_slice_cells(index, y, x, &indices)
                    .expect("reads");
                session.place_slice(index, y, x).expect("places");
            }
        }
        let keys = memo(&session);
        assert!(
            matches!(keys.as_slice(), [PlacementKey::Coordinates { .. }]),
            "one mesh, one build: {keys:?}"
        );
    }

    /// A curvilinear slice whose latitudes rise with the row index says it
    /// runs south to north, on its placement and on the field decoded from
    /// it, so its source view faces north up (#1807). RTOFS's rows rise; the
    /// swath's run north to south and keep the default.
    #[cfg(feature = "netcdf")]
    #[test]
    fn a_curvilinear_slice_states_which_way_its_rows_run() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        for (path, south_to_north) in [(TRIPOLAR, true), (SWATH, false)] {
            let session = Session::open(crate::test_fixtures::sibling(path)).expect("opens");
            let (index, var) = session
                .variables()
                .into_iter()
                .enumerate()
                .find(|(_, v)| v.detected_y_dim.is_some())
                .map(|(i, v)| (i as u32, v))
                .expect("a placed variable");
            let (y, x) = (
                var.detected_y_dim.expect("a detected Y"),
                var.detected_x_dim.expect("a detected X"),
            );
            let placed = session.place_slice(index, y, x).expect("places");
            assert_eq!(placed.family(), "curvilinear", "{path}");
            let expected = if south_to_north {
                Scan::new(false, true, false)
            } else {
                Scan::north_down()
            };
            assert_eq!(placed.scan(), expected, "{path}");
            let indices = Selection::from_indices(&var.dims, &[y, x], &vec![0; var.dims.len()])
                .expect("one index per axis");
            let field = session
                .decode_slice(index, y, x, &indices, &DecodeOptions::default())
                .expect("decodes");
            assert_eq!(field.georef.scan, expected, "{path}: the field agrees");
        }
    }

    /// The row comparison reads each end row's mean, which a fold does not
    /// turn round. The last row here folds back below the first at its edge
    /// columns, as a tripolar top row runs back down past its seam, so a
    /// reading of column 0 alone would say the rows run north to south.
    #[cfg(feature = "netcdf")]
    #[test]
    fn the_row_comparison_is_not_fooled_by_a_fold() {
        let (ni, nj) = (9u32, 3u32);
        let (mut lats, mut lons) = (Vec::new(), Vec::new());
        for j in 0..nj {
            for i in 0..ni {
                let lat = match j {
                    0 => 10.0,
                    1 => 40.0,
                    _ if i == 0 || i == ni - 1 => 5.0,
                    _ => 70.0,
                };
                lats.push(lat);
                lons.push(-160.0 + 40.0 * f64::from(i));
            }
        }
        let index = fieldglass_core::SpatialIndex::new(ni, nj, &lats, &lons).expect("index builds");
        assert!(
            index.center(0, nj - 1).expect("a center").0 < index.center(0, 0).expect("a center").0,
            "column 0 alone reads the rows as running north to south"
        );
        assert_eq!(rows_run_south_to_north(&index), Some(true));
        // Turned over, the same grid runs north to south, and one row has
        // nothing to compare.
        let flipped: Vec<f64> = lats.iter().map(|l| -l).collect();
        let index =
            fieldglass_core::SpatialIndex::new(ni, nj, &flipped, &lons).expect("index builds");
        assert_eq!(rows_run_south_to_north(&index), Some(false));
        let row =
            fieldglass_core::SpatialIndex::new(ni, 1, &lats[..ni as usize], &lons[..ni as usize])
                .expect("index builds");
        assert_eq!(rows_run_south_to_north(&row), None);
    }

    /// A grid whose rows are meridians states no order. Its row means sit at
    /// one latitude and wander by 0.002° either way, and its end rows differ by
    /// 0.001°: under half the mean step of about 0.0037°, so the bare comparison's
    /// "south to north" is not taken (#1807).
    #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
    #[test]
    fn rows_that_are_meridians_state_no_order() {
        let n = 10u32;
        let wander = |j: u32| match j {
            0 => 0.0,
            j if j == n - 1 => 0.001,
            j if j % 2 == 1 => 0.002,
            _ => -0.002,
        };
        let (mut lats, mut lons) = (Vec::new(), Vec::new());
        for j in 0..n {
            for i in 0..n {
                lats.push(-9.0 + 2.0 * f64::from(i) + wander(j));
                lons.push(2.0 * f64::from(j));
            }
        }
        let index = fieldglass_core::SpatialIndex::new(n, n, &lats, &lons).expect("index builds");
        assert_eq!(rows_run_south_to_north(&index), None);
        // A steady rise as slight, 0.001° a row, is an order.
        let (mut lats, mut lons) = (Vec::new(), Vec::new());
        for j in 0..n {
            for i in 0..n {
                lats.push(-9.0 + 2.0 * f64::from(i) + 0.001 * f64::from(j));
                lons.push(2.0 * f64::from(j));
            }
        }
        let index = fieldglass_core::SpatialIndex::new(n, n, &lats, &lons).expect("index builds");
        assert_eq!(rows_run_south_to_north(&index), Some(true));
    }

    /// `decode_slice_cells` is the field `decode_slice` returns, before it is
    /// packed: the same cells, `None` exactly where the mask is `0`, over
    /// every variable of a file with fill values and of one with
    /// non-finite half floats (#1807).
    #[cfg(feature = "netcdf")]
    #[test]
    fn the_cells_are_the_fields() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        for path in [
            TRIPOLAR,
            SWATH,
            "../fieldglass-netcdf/tests/fixtures/hdf5_float16.h5",
        ] {
            let session = Session::open(crate::test_fixtures::sibling(path)).expect("opens");
            let mut checked = 0;
            for (index, var) in session.variables().into_iter().enumerate() {
                let index = index as u32;
                let rank = var.dims.len() as u32;
                let (y, x) = (
                    var.detected_y_dim.unwrap_or(rank - 2),
                    var.detected_x_dim.unwrap_or(rank - 1),
                );
                let indices = Selection::from_indices(&var.dims, &[y, x], &vec![0; var.dims.len()])
                    .expect("one index per axis");
                let field = session.decode_slice(index, y, x, &indices, &DecodeOptions::default());
                let cells = session.decode_slice_cells(index, y, x, &indices);
                let (field, cells) = match (field, cells) {
                    (Ok(f), Ok(c)) => (f, c),
                    (Err(a), Err(b)) => {
                        assert_eq!(a.to_string(), b.to_string(), "{path}#{}", var.name);
                        continue;
                    }
                    (f, c) => panic!("{path}#{}: {f:?} against {c:?}", var.name),
                };
                let packed: Vec<Option<f64>> = field
                    .mask
                    .iter()
                    .enumerate()
                    .map(|(k, &m)| (m == 1).then(|| field.values.get(k)).flatten())
                    .collect();
                assert_eq!(cells, packed, "{path}#{}", var.name);
                checked += 1;
            }
            assert!(checked > 0, "{path}: something decoded");
        }
    }

    /// A second ask returns the same placement, not merely an equal one.
    ///
    /// `Arc::ptr_eq` on what the two calls borrow is the only assertion that
    /// distinguishes "memoized" from "rebuilt and happened to agree", and it
    /// does it without timing anything.
    #[cfg(feature = "netcdf")]
    #[test]
    fn the_second_ask_borrows_the_first_answer() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        let session = Session::open(crate::test_fixtures::sibling(SWATH)).expect("the swath opens");
        let v = &session.variables()[0];
        let (y, x) = (
            v.detected_y_dim.expect("a detected Y"),
            v.detected_x_dim.expect("a detected X"),
        );
        let first = session.place_slice(0, y, x).expect("places");
        let second = session.place_slice(0, y, x).expect("places again");
        assert!(
            Arc::ptr_eq(&first.placement, &second.placement),
            "the second call served the cached placement"
        );
        assert_eq!(memo(&session).len(), 1);
    }

    /// A dimensionless parameter reads the same whichever table resolved it
    /// (#873). One real entry per "no unit" spelling, from every table that
    /// uses it, all reaching a host as `None`, including one quantity that
    /// three tables spell two ways (the rime factor).
    #[cfg(all(feature = "grib1", feature = "grib2"))]
    #[test]
    fn every_table_spelling_of_no_unit_reads_as_none() {
        use fieldglass_grib2::Originator;

        // (table version, center, parameter, spelling): NCEP's ON388 Table 2
        // and an ECMWF local table.
        for (table_version, centre, id, spelling) in [
            (2, 7, 252, "non-dim"),          // Drag coefficient
            (2, 7, 191, "numeric"),          // Probability from ensemble
            (2, 7, 21, "-"),                 // Radar spectra (1)
            (140, 98, 233, "dimensionless"), // Coefficient of drag with waves
        ] {
            let param = fieldglass_grib1::lookup_parameter(id, table_version, centre, 0)
                .expect("a real GRIB1 entry");
            assert_eq!(param.units, spelling, "GRIB1 {centre}/{table_version}/{id}");
            let (_, _, units) = stated(param.abbreviation, param.name, param.units);
            assert_eq!(
                units, None,
                "GRIB1 {centre}/{table_version}/{id} {spelling:?}"
            );
        }

        // (center, discipline, category, number, spelling): WMO, NCEP, DWD
        // and ECMWF.
        for (centre, d, c, n, spelling) in [
            (0, 0, 2, 29, "Numeric"),        // WMO: Drag coefficient
            (0, 0, 1, 44, "Numeric"),        // WMO: Rime factor
            (0, 0, 22, 0, "dimensionless"),  // WMO: Standard Precipitation Index
            (7, 0, 1, 203, "non-dim"),       // NCEP: Rime factor
            (7, 0, 1, 192, "-"),             // NCEP: Categorical rain
            (78, 0, 1, 44, "Numeric"),       // DWD: Rime factor
            (98, 0, 22, 0, "dimensionless"), // ECMWF: Standard Precipitation Index
        ] {
            let originator = Originator::new(centre, 0, 0);
            let (abbreviation, name, table_units) =
                fieldglass_grib2::lookup_parameter(originator, d, c, n)
                    .expect("a real GRIB2 entry");
            assert_eq!(table_units, spelling, "GRIB2 {centre} {d}.{c}.{n}");
            let (_, _, units) = stated(abbreviation, name, table_units);
            assert_eq!(units, None, "GRIB2 {centre} {d}.{c}.{n} {spelling:?}");
        }
    }

    /// A probe of a reduced grid reuses the nearest-point index the last
    /// probe of that grid built, and builds another for another grid, keyed
    /// on the geometry and the rows and on nothing else (#1796). Every answer
    /// is the one the probe gave when it built the index each time.
    #[cfg(feature = "grib1")]
    #[test]
    fn a_reduced_grid_probe_builds_its_nearest_point_index_once_per_grid() {
        if crate::test_fixtures::outside_workspace() {
            return;
        }
        fn builds() -> u32 {
            REDUCED_INDEX_BUILDS.with(std::cell::Cell::get)
        }
        let open = |path: &str| {
            let session = Session::open(crate::test_fixtures::sibling(path)).expect("open");
            let field = session
                .decode(0, &DecodeOptions::default())
                .expect("decode");
            (session, field)
        };
        let (session, n32) = open("../fieldglass-grib1/tests/fixtures/reduced_gg_n32_smooth.grib1");
        let (_, o32) = open("../fieldglass-grib2/tests/fixtures/octahedral_gaussian_o32.grib2");
        let (_, regular) = open("../fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2");
        // The same rows on a grid placed 1° further east, and the same grid
        // with one row a point shorter: each is another index.
        let mut shifted = n32.clone();
        let GridGeometry::Gaussian(p) = &mut shifted.georef.geometry else {
            panic!("N32 is a Gaussian grid");
        };
        p.lon_first += 1.0;
        p.lon_last += 1.0;
        let mut short_row = n32.clone();
        let pl = short_row.georef.points_per_row.as_mut().expect("reduced");
        let j = pl
            .iter()
            .position(|&n| n < short_row.ni)
            .expect("a short row");
        pl[j] -= 1;

        // The probe as it was before the index was kept: built per call.
        let uncached = |field: &Field, lat: f64, lon: f64| -> Option<Option<f64>> {
            let geometry = &field.georef.geometry;
            let index = geometry.inverse(lat, lon)?;
            let pl = field.georef.points_per_row.as_deref();
            let cell = geometry.reduced_inverse_at(pl)(lat, lon).unwrap_or(index);
            let (i, j) = nearest_cell(geometry, cell, (field.ni, field.nj));
            let flat = j * field.ni as usize + i;
            Some(
                (field.mask[flat] == 1)
                    .then(|| field.values.get(flat))
                    .flatten(),
            )
        };
        let points: Vec<(f64, f64)> = (0..12)
            .flat_map(|k| {
                let lat = -87.0 + 15.7 * f64::from(k);
                (0..9).map(move |m| (lat, 3.3 + 41.0 * f64::from(m)))
            })
            .collect();
        let probe_all = |field: &Field| {
            for &(lat, lon) in &points {
                let got = session.probe(field, lat, lon).map(|p| p.value);
                assert_eq!(got, uncached(field, lat, lon), "({lat}, {lon})");
            }
        };

        let start = builds();
        probe_all(&n32);
        assert_eq!(
            builds() - start,
            1,
            "the probes of one grid build one index"
        );
        probe_all(&n32);
        assert_eq!(builds() - start, 1, "a probe of the same grid builds none");
        // A regular grid has no index to build, and keeps the reduced one.
        probe_all(&regular);
        probe_all(&n32);
        assert_eq!(builds() - start, 1, "a regular grid between them");
        probe_all(&o32);
        assert_eq!(builds() - start, 2, "another reduced grid builds its own");
        probe_all(&n32);
        assert_eq!(builds() - start, 3, "one index is kept, the last");
        probe_all(&shifted);
        assert_eq!(builds() - start, 4, "the same rows placed elsewhere");
        probe_all(&short_row);
        assert_eq!(builds() - start, 5, "the same placement with other rows");
        // A second decode of the message is another `Field` of the same grid.
        let again = session
            .decode(0, &DecodeOptions::default())
            .expect("decode");
        probe_all(&short_row);
        probe_all(&again);
        assert_eq!(builds() - start, 6, "back to N32 from its short-row twin");
        probe_all(&n32);
        assert_eq!(builds() - start, 6, "N32 again, through another decode");
    }
}

/// The refusal a build gets for a container it can recognize but not decode.
///
/// One module per format feature, each compiled only when that feature is
/// *off*, so between them they cover every partial build the
/// `cargo-clippy-umbrella-features` hook constructs — and they run rather than
/// only compile, because that hook's sibling runs `cargo test --lib` over the
/// same sets. Under default features neither module exists, which is why the
/// assertion lives here and not in `tests/`: no integration test can observe a
/// dispatch arm the build it runs in compiled out (#552).
#[cfg(all(test, not(feature = "grib1")))]
mod grib1_compiled_out {
    use super::*;

    #[test]
    fn a_grib1_message_is_refused_as_grib1_and_not_as_unknown_bytes() {
        // A minimal GRIB1 message: "GRIB", a 3-byte total length, edition 1.
        // Detection reads the magic and the edition byte and nothing else, so
        // this is enough to reach the dispatch arm under test.
        let mut bytes = b"GRIB".to_vec();
        bytes.extend_from_slice(&[0, 0, 8, 1]);
        match Session::open(bytes) {
            Err(Error::UnsupportedFormat { detail }) => {
                assert!(
                    detail.contains("GRIB1") && detail.contains("grib1"),
                    "the refusal must name the container and the feature that \
                     would decode it, not just decline: {detail}"
                );
            }
            other => panic!("expected an UnsupportedFormat naming GRIB1, got {other:?}"),
        }
    }
}

/// The `grib2` half of [`grib1_compiled_out`].
#[cfg(all(test, not(feature = "grib2")))]
mod grib2_compiled_out {
    use super::*;

    #[test]
    fn a_grib2_message_is_refused_as_grib2_and_not_as_unknown_bytes() {
        // GRIB2 Section 0: "GRIB", two reserved bytes, discipline at offset
        // 6, edition at offset 7 — which is the byte `detect_from_bytes`
        // reads to tell the editions apart.
        let mut bytes = b"GRIB".to_vec();
        bytes.extend_from_slice(&[0, 0, 0, 2]);
        match Session::open(bytes) {
            Err(Error::UnsupportedFormat { detail }) => {
                assert!(
                    detail.contains("GRIB2") && detail.contains("grib2"),
                    "the refusal must name the container and the feature that \
                     would decode it, not just decline: {detail}"
                );
            }
            other => panic!("expected an UnsupportedFormat naming GRIB2, got {other:?}"),
        }
    }
}

/// The `bufr` half of [`grib1_compiled_out`] (#1997). The reduced builds of
/// `cargo-test-umbrella-features` reach it: a workspace test build has `bufr`
/// on, since the addon asks for it.
#[cfg(all(test, not(feature = "bufr")))]
mod bufr_compiled_out {
    use super::*;

    #[test]
    fn a_bufr_message_is_refused_as_bufr_and_not_as_unknown_bytes() {
        // BUFR section 0: "BUFR", a 3-byte total length, edition 4. Detection
        // reads the magic and nothing past it.
        let mut bytes = b"BUFR".to_vec();
        bytes.extend_from_slice(&[0, 0, 8, 4]);
        match Session::open(bytes) {
            Err(Error::UnsupportedFormat { detail }) => {
                assert!(
                    detail.contains("BUFR") && detail.contains("bufr"),
                    "the refusal must name the container and the feature that \
                     would decode it, not just decline: {detail}"
                );
            }
            other => panic!("expected an UnsupportedFormat naming BUFR, got {other:?}"),
        }
    }
}

// Which step of each held axis a slice or a line reads, by name (#1075).
mod selection;
pub use selection::{Pick, Selection};

// Finding messages and variables by name (#1071). A child module, as `window`
// is, so the rest of this file is unchanged by it.
mod lookup;
pub use lookup::{KeyCondition, MessageFilter, variable_named};

// A GRIB message's level on a vertical coordinate (#2565), from the format
// crates' level tables.
#[cfg(any(feature = "grib1", feature = "grib2"))]
mod level_coordinate;

// A GRIB file's messages grouped into hypercubes (#2292). A child module, as
// `lookup` is, so the rest of this file is unchanged by it.
mod groups;
pub use groups::{GroupCell, GroupDimension, GroupDimensionKind, GroupValue, MessageGroup};

// A lat/lon box planned into the chunks of a Zarr store it touches, and decoded
// from them (#1083). A child module so it reaches the arrays arm without
// widening it, and written below everything else so the rest of this file is
// unchanged by it: a build without `zarr`, which is what the browser bundle is,
// compiles exactly what it did before.
#[cfg(feature = "zarr")]
mod window;

// The GRIB decode behind kerchunk's `grib` codec, handed to every store a
// session opens (#2065).
#[cfg(all(feature = "zarr", any(feature = "grib1", feature = "grib2")))]
mod kerchunk_grib;

/// A store as a session reads it: with the decode behind kerchunk's `grib`
/// codec when this build has a GRIB reader (#2065). Without one, an array of
/// that codec is listed as undecodable, naming it.
#[cfg(feature = "zarr")]
fn session_store<O: ObjectSource>(
    store: fieldglass_zarr::ZarrStore<O>,
) -> fieldglass_zarr::ZarrStore<O> {
    // Built only for a store that names the codec, so opening any other
    // allocates nothing for it.
    #[cfg(any(feature = "grib1", feature = "grib2"))]
    let store = if store.needs_grib_decoder() {
        store.with_grib_decoder(std::sync::Arc::new(kerchunk_grib::KerchunkGrib))
    } else {
        store
    };
    store
}

// BUFR's reports and the point feature (#1997, ADR-0020). A child module, as
// `window` is, so a build without `bufr` compiles what it did before.
#[cfg(feature = "bufr")]
mod features;
#[cfg(feature = "bufr")]
pub use features::{
    ElementKey, ElementKind, FeatureType, PointFeatures, PointsRequest, Report, ReportElement,
    ReportElements, ReportEntry, ReportMessage, ReportRefusal, ReportTime, ReportValue,
    SkippedReports,
};

// Arrows from two fields over an optional third (#2201): the checks, the
// component frame and the pairing every host asks in one order.
#[cfg(feature = "render")]
mod vectors;
#[cfg(feature = "render")]
pub use vectors::{GridField, LonLatVectors, ResolvedVectorPair, VectorPair};

// Coordinates for GRIB2 §3.101 grids, which carry none (ADR-0019, #420).
#[cfg(feature = "grib2")]
mod unstructured;
#[cfg(feature = "grib2")]
pub use unstructured::{GridAttachment, SkippedCoordinates};
#[cfg(feature = "zarr")]
pub use window::{
    ChunkRef, IndexLocation, InnerChunkRef, ShardIndexRef, WindowPlan, WindowRequest,
};

/// The container [`Arrays`] holds. With `zarr` it is the array seam plus the
/// one question a window plan asks of a store and not of a file, which objects
/// a region read fetches (`window::Keyed`); without it, the seam alone. Either
/// way `Send + Sync`, because the session is (#1527).
#[cfg(feature = "zarr")]
type Source = dyn window::Keyed + Send + Sync;
#[cfg(all(any(feature = "netcdf", feature = "geotiff"), not(feature = "zarr")))]
type Source = dyn ArraySource + Send + Sync;

#[cfg(all(test, any(feature = "netcdf", feature = "zarr", feature = "geotiff")))]
mod note_number_tests {
    use super::{AxisKind, PastAnyDegree, short_number};

    fn past(kind: AxisKind, low: f64, high: f64) -> (String, String, &'static str) {
        PastAnyDegree {
            name: "c".to_string(),
            kind,
            low,
            high,
        }
        .values()
    }

    /// A negative zero, or a negative number too small for the digits asked,
    /// prints as `0`, never `-0` (#1727).
    #[test]
    fn a_zero_has_no_sign() {
        assert_eq!(short_number(-0.0, 6), "0");
        assert_eq!(short_number(0.0, 6), "0");
        assert_eq!(short_number(-0.0000001, 2), "-1e-7");
        assert_eq!(short_number(-1.5, 6), "-1.5");
        assert_eq!(short_number(1e308, 6), "1e308");
        assert_eq!(short_number(999_999.7, 6), "1e6");
    }

    /// A value is never printed as the limit it is said to be past (#1727):
    /// six digits round 720.0000001 to 720, so more are used.
    #[test]
    fn a_value_past_a_limit_is_not_printed_as_the_limit() {
        let (low, high, beyond) = past(AxisKind::Longitude, 0.0, 720.000_000_1);
        assert_eq!(beyond, "more than twice around the globe");
        assert!(high.parse::<f64>().unwrap() > 720.0, "{high}");
        assert_eq!((low.as_str(), high.as_str()), ("0", "720.0000001"));

        let (low, high, beyond) = past(AxisKind::Latitude, -0.0, 90.001_000_1);
        assert_eq!(beyond, "past the poles");
        assert_eq!(low, "0");
        assert!(high.parse::<f64>().unwrap() > 90.0 + 1e-3, "{high}");

        // Six digits do when they already show it.
        let (low, high, _) = past(AxisKind::Latitude, -1000.0, 1000.0);
        assert_eq!((low.as_str(), high.as_str()), ("-1000", "1000"));
    }
}

#[cfg(all(test, any(feature = "netcdf", feature = "zarr", feature = "geotiff")))]
mod line_region_tests {
    use super::*;
    use fieldglass_core::array::Dimension;

    fn var(dims: &[(&str, u64)]) -> RenderableArray {
        RenderableArray {
            name: "sst".to_string(),
            element_type: ElementType::Float(32),
            dims: dims
                .iter()
                .map(|&(name, length)| Dimension {
                    name: name.to_string(),
                    length,
                })
                .collect(),
            detected_y_dim: None,
            detected_x_dim: None,
            detected_time_dim: None,
        }
    }

    /// A held combined line's Field B reads one cell, so no axis is read along
    /// and the parenthesis says only what the indices are (#1804).
    #[test]
    fn a_cell_of_the_wrong_length_is_worded_without_an_axis_read_along() {
        let sst = var(&[("time", 2), ("lev", 1), ("lat", 3), ("lon", 4)]);
        let err = line_region(&sst, 0, &[0, 0], false).expect_err("two for four");
        assert_eq!(err.code(), "invalid_option");
        assert_eq!(
            err.message(),
            "2 indices given for \"sst\", which has 4 dimensions (one per dimension)"
        );
    }

    /// A line through a variable of one dimension names it in the singular.
    #[test]
    fn a_line_of_one_dimension_says_dimension() {
        let series = var(&[("time", 5)]);
        let err = line_region(&series, 0, &[0, 0], true).expect_err("two for one");
        assert_eq!(
            err.message(),
            "2 indices given for \"sst\", which has 1 dimension \
             (one per dimension; the one being read along is ignored)"
        );
    }
}

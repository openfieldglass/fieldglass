// Type declarations + runtime loader for the napi-rs native module.
//
// The Rust crate `fieldglass-napi` exports these types in
// `extension/bin/index.d.ts` after `napi build`; we mirror them here so
// the TypeScript checker has stable shapes regardless of whether the
// generated `.d.ts` exists in the workspace (CI generates it before
// `tsc` runs; locally during development it may lag).
// `tools/check_native_declarations.py` compares the two in CI.
//
// The API's own wire types (`MessageInfo`, `Georef`, `AxisValues`, …) are not
// written here: they are generated from the Rust schema into `api.generated.ts`
// by `tools/gen_api_declarations.py` (#574).
//
// Every object the addon returns carries every key, and a field with nothing to
// report is `null`, never missing (#574). So an optional field below is
// `field: T | null`, and a `?` is left only on an object the extension sends
// rather than receives (`RenderOptions`, `ContourSpacing`, `VectorPair`). Guard
// with `!= null` or `??`, which see both `null` and `undefined`.
//
// The addon exports one `Handle` (#1073), from `open(bytes)` or
// `openStore(path)`, whose opening, listing and decoding calls are the browser
// package's, name for name.

import { nativeModulePath } from "./native-path";
import { nativeNotLoaded, reportProblem } from "./problems";

export { nativeBinaryName } from "./native-path";

import type { Addressing, AxisValues, ColorRange, ComponentFrame, CoordinatesWithGaps, DecodeOptions, DimensionInfo, DisplayDecodeOptions, FeatureType, Finding, Georef, GridAttachment, GridSupport, LeftOutArray, LineRequest, MessageFilter, MessageGroup, MessageInfo, MessageListing, PaletteDefault, PaletteSubject, Placement, PointFeatures, PointsRequest, ProbeProvenance, Report, ReportElements, ReportMessage, Rule, SliceRequest, SourceFormat, Stats, Unreadable, VariableInfo, VectorMismatch, VectorPairing, Vertical, ViewSpec } from "./api.generated";

export type {
  Addressing,
  AxisValues,
  ColorRange,
  ComponentFrame,
  CoordinatesWithGaps,
  Finding,
  Georef,
  GridSupport,
  Identification,
  LeftOutArray,
  LeftOutCause,
  KeyCondition,
  LineRequest,
  GroupCell,
  GroupDimension,
  GroupDimensionKind,
  GroupValue,
  MessageFilter,
  MessageGroup,
  MessageInfo,
  MessageListing,
  ListedGrid,
  PaletteDefault,
  PaletteReason,
  PaletteSubject,
  Placement,
  ProbeMethod,
  ProbeProvenance,
  ProbeSource,
  RangeRefusal,
  Pick,
  Selection,
  Reference,
  Rule,
  SliceRequest,
  SourceFormat,
  Unreadable,
  ValueOrigin,
  DimensionInfo,
  VariableInfo,
  VectorMismatch,
  VectorPairing,
  Vertical,
} from "./api.generated";

// ---------------------------------------------------------------------------
// NetCDF dataset types (returned from the native module)
// ---------------------------------------------------------------------------

export interface DimensionMeta {
  name: string;
  length: number;
  isRecord: boolean;
}

export interface AttributeMeta {
  name: string;
  ncType: string;
  /** The value on one line. A list of several strings is its CDL, as
   *  `ncdump` prints it: each element quoted and escaped, joined by `", "`. */
  value: string;
  /** Each string of an attribute holding two or more, as the file stores
   *  them, with no quotes or escapes (#1733); empty for any other attribute.
   *  At most the first 512: `elementCount` says how many there are. The
   *  metadata pages show these one at a time. */
  elements: string[];
  /** How many strings the attribute holds when it holds two or more; 0 for
   *  any other attribute. */
  elementCount: number;
}

export interface VariableMeta {
  name: string;
  ncType: string;
  dimensions: string[];
  /** The variable's CF `units`, typeset by the native side (ADR-0007); `null`
   *  when the variable declares none (#775). Lifted out of `attributes` so the
   *  metadata table can show units without them being lost to the
   *  three-attribute preview. */
  units: string | null;
  attributes: AttributeMeta[];
  /** Which of the variable's attributes the reader could not read, and why,
   *  or `null` when it read them all (#1604): attributes, such as
   *  `long_name` or `units`, that a damaged file or a listing cap left
   *  unread on a variable that is still listed (#1681). */
  attributesNotRead: string | null;
  /** Why every read of the variable fails in this build, or `null` when it
   *  reads (#1136): a NetCDF-4 variable whose filter pipeline this build does
   *  not undo. The same as the handle's `variables()` gives. Listed in its
   *  place all the same, as a Zarr array is (#2057). */
  unreadable: Unreadable | null;
}

/** A NetCDF-4 dataset left out of {@link DatasetMeta.variables} because its
 *  HDF5 datatype is outside the decoded subset, or its dataspace or datatype
 *  message is damaged (#2331). The handle's `leftOut()` carries which, as a
 *  cause. */
export interface UnsupportedVariableMeta {
  name: string;
  reason: string;
}

export interface DatasetMeta {
  backing: string;
  backingLabel: string;
  /** Whether the tables below are populated. A file with one undecodable
   *  variable keeps this `true` and lists that variable in
   *  {@link DatasetMeta.unsupportedVariables} — showing the rest is the point,
   *  so this must not gate the tables on it. */
  fullyParsed: boolean;
  /** Why the metadata could not be fully resolved, when it could not; `null`
   *  otherwise. */
  note: string | null;
  dimensions: DimensionMeta[];
  globalAttributes: AttributeMeta[];
  /** Which global attributes the reader could not read, and why, or `null`
   *  when it read them all (#1604). Set whatever {@link DatasetMeta.fullyParsed}
   *  is. */
  globalAttributesNotRead: string | null;
  variables: VariableMeta[];
  /** HDF5 superblock version; `null` for a classic file. */
  hdf5SuperblockVersion: number | null;
  /** NetCDF-4 datasets whose HDF5 datatype (compound, enum, variable-length,
   *  opaque, array) this build does not decode. Empty for classic files and
   *  for NetCDF-4 files every dataset of which was described. A variable whose
   *  filter pipeline this build does not undo (scale-offset, #1855) is in
   *  {@link DatasetMeta.variables} with its `unreadable` set (#2057). */
  unsupportedVariables: UnsupportedVariableMeta[];
}

// ---------------------------------------------------------------------------
// Render-pipeline types (handle methods + their return shapes)
// ---------------------------------------------------------------------------

/** Picker state posted from the render panel and forwarded into the
 *  Rust render pipeline. */
export interface RenderOptions {
  projection:
    | "source"
    | "equirectangular"
    | "web_mercator"
    | "orthographic"
    | "polar_stereographic"
    | "mollweide"
    | "robinson"
    | "equal_earth";
  /** Preset for the parameterized targets. "orthographic" reads a center
   *  preset ("atlantic" (default), "indian", "pacific", "americas",
   *  "north_pole", "south_pole"); "polar_stereographic" reads a hemisphere
   *  preset ("north" (default),
   *  "south"). Ignored by the lat/lon-box and world targets. Superseded
   *  per-component by centerLat/centerLon when those are supplied. An unknown
   *  name, or a preset of the other target's kind, throws (#1075). */
  projectionPreset?: string;
  /** Free-form projection center for the azimuthal and world targets
   *  (degrees). "orthographic" reads both (center lat/lon);
   *  "polar_stereographic" reads only centerLon as the central meridian (its
   *  pole comes from the hemisphere preset), as do the world targets
   *  ("mollweide", "robinson", "equal_earth"). Either omitted falls back to the
   *  preset/default for that component. Ignored by the lat/lon-box targets.
   *  On "orthographic", a centerLat past a pole throws, and a centerLon that
   *  is not a number throws on every target that reads it (#2810). */
  centerLat?: number;
  centerLon?: number;
  resampling: "nearest" | "bilinear";
  /** "north_up" (also when omitted) or "flipped": the north-up picture turned
   *  over. Composes with the field's own row order (#1075). */
  orientation?: "north_up" | "flipped";
  /** A manual color range. Either end may be sent alone; the other comes
   *  from the field. A range that does not hold is refused with an error
   *  carrying `rangeRefusal` (#1155). */
  rangeMin?: number;
  rangeMax?: number;
  /** A value to center the ramp on, for a diverging map (#1155). */
  rangeCenter?: number;
  /** Manual lat/lon extent override (degrees). Consulted for the warped
   *  lat/lon targets — "equirectangular" and "web_mercator". Pass all four to
   *  render that window, or none for the computed source bounds. On those
   *  two targets a partial box is refused, naming the edges left out
   *  (#2766), and so is one that encloses no area or has a latitude past a
   *  pole, naming the edge (#2810); the other targets ignore all four.
   *  lonMin/lonMax may sit
   *  outside [-180, 180] to describe an antimeridian-crossing window, and a
   *  lonMax below lonMin is read as lonMax + 360 (#2695) — pass back the
   *  echoed values verbatim to reproduce a view. For web_mercator the latitude extent is clamped to the
   *  projection's valid band (~±85.05°). */
  boundsLatMin?: number;
  boundsLatMax?: number;
  boundsLonMin?: number;
  boundsLonMax?: number;
  /** Output raster size in pixels for the warped lat/lon targets —
   *  "equirectangular" and "web_mercator" (#465). Pass both or neither: one
   *  alone is an error on the Rust side, unlike the bounds box, which falls
   *  back. An explicit size is taken as given, so it bypasses the 720-pixel
   *  display floor a reprojection otherwise gets. Every other target ignores
   *  it: the azimuthal and world ones keep the aspect their projection fixes,
   *  and "source" paints the array as stored.
   *
   *  Read by renderGrid, projectOverlay, projectContours and probePixel alike
   *  (combined targets too), so a caller that sets it for one must set it
   *  for all of them or the overlays and the probe will be reading a different
   *  raster than the image. The panel does not set it yet (#403). */
  width?: number;
  height?: number;
  /** Name of the colormap to paint with — one of the names `colormaps()`
   *  reports. Omitted uses the default ("viridis"). An unknown name is an
   *  error on the Rust side rather than a silent fallback. */
  colormap?: string;
  /** A colormap as its 768-byte lookup table instead of by name — 256 RGB
   *  entries, low to high — which is how an imported color table is painted
   *  (#236). Sending `colormap` as well is an error on the Rust side, and so is
   *  any other length. */
  colormapTable?: number[];
  /** Flip the colormap end-for-end. Omitted is false. */
  reverseColormap?: boolean;
  /** Value→color scaling: "linear" (default) or "log10". Under "log10" the
   *  color position is log10(value), so quantities spanning orders of
   *  magnitude resolve across their whole range; non-positive values render as
   *  missing. Omitted is "linear"; an unknown name throws. Log10 needs a positive
   *  minimum: an auto range whose minimum is ≤ 0 is an error on the Rust side,
   *  so the panel keeps the toggle disabled until a positive manual minimum is
   *  set. */
  scaleMode?: "linear" | "log10";
}

/** One entry of the Rust colormap registry — everything the picker and the
 *  legend need. `stops` are sampled from the same lookup table that paints the
 *  grid, so the legend gradient cannot drift from the image. */
export interface ColormapInfo {
  name: string;
  label: string;
  kind: "sequential" | "diverging" | "cyclic";
  stops: string[];
}

/** A color palette table (`.cpt`) read and compiled by `parseColorTable`. */
export interface ParsedColorTable {
  /** Legend stops, sampled from `table` as a registered colormap's are. */
  stops: string[];
  /** The 768-byte lookup table to send as `RenderOptions.colormapTable`. */
  table: number[];
  /** How many slices the file held. */
  slices: number;
}

/** Projected vector arrows plus the speed a full-length arrow stands for
 *  (#241). The runs are the overlay's shape — five vertices per arrow.
 *  `referenceSpeed` is `null` when no arrow was drawn (#871).
 *  `referenceLength` is how long a full-length arrow is drawn, in the same
 *  raster pixels as `xy`, for the key (#1046): every arrow at the reference
 *  speed, since arrows are one on-screen length per speed (#1159); `null`
 *  when no arrow is drawn. `pairing` says whether the two messages are a u/v pair at all, by
 *  the parameter each names (#1049), or `"unknown"` when a parameter has no
 *  name to read (#1142); the arrows are drawn either way. `componentFrame`
 *  is the frame they were drawn in: the one the pair states, a message by its
 *  flag and a variable by its `standard_name` or `GRIB_uvRelativeToGrid`,
 *  the one WRF writes its winds in, or the one asked for (#1048, #2199).
 *  `frameBasis` is what the pair's own frame rests on, whatever was asked
 *  for, and `frameNote` what to say beside arrows whose frame the file does
 *  not plainly state, `null` when there is nothing to say (#2199). */
export interface ProjectedVectors {
  xy: Float64Array;
  segLengths: Uint32Array;
  referenceSpeed: number | null;
  referenceLength: number | null;
  pairing: VectorPairing;
  componentFrame: ComponentFrame;
  frameBasis: "stated" | "convention" | "repaired" | "unstated";
  frameNote: string | null;
}

/** What a u/v pair's own frame rests on (#2199): the file states it, WRF's
 *  convention gives it, an attribute stating it needed a repair, or nothing
 *  states it. The panel offers a choice of frame for anything but
 *  `"stated"` where the answer has a note about the frame, and keeps it once
 *  the user has picked one. */
export type FrameBasis = ProjectedVectors["frameBasis"];

export interface RenderedGrid {
  rgba: Uint8Array;
  width: number;
  height: number;
  /** The range the field was painted over; `null` when the range was
   *  automatic and no cell had a value, so there is none to show (#871). */
  usedMin: number | null;
  usedMax: number | null;
  /** How many pixels of `rgba` show the no-data color because the field has
   *  no value there (#1064): masked, not finite, or at or below zero under
   *  log10. Pixels off the grid or a projection's disc are not counted. The
   *  color bar's no-data swatch shows only when this is above zero. */
  maskedPixels: number;
  /** Of `maskedPixels`, those whose cell has a value at or below zero under
   *  a log10 scale, which has no logarithm (#1064). The swatch then reads
   *  "No data or ≤ 0", so zero rainfall does not read as missing. Always 0 on
   *  a linear scale. */
  nonPositivePixels: number;
  /** The whole range result (#1155): which ends were given, the center, and
   *  how many present cells were below and above the range. */
  range: ColorRange;
  /** Geographic extent actually rendered (degrees), echoed back so the
   *  panel can pre-fill the manual-bounds inputs. Present for the warped
   *  lat/lon targets (equirectangular, web_mercator); `null` for the
   *  source-projection target (no geographic extent). */
  usedLatMin: number | null;
  usedLatMax: number | null;
  usedLonMin: number | null;
  usedLonMax: number | null;
  projectionSummary: string;
  /** The band limit of a spectral map drawn below what its message declares
   *  (#637); for a combined map, the label either operand carries (#814).
   *  `null` for every other map. */
  truncation: SpectralTruncation | null;
  /** The values drawn in brief, the whole field's and not the window's
   *  (#1059), which the map's text for a screen reader is written from.
   *  `null` when no grid point has a value, and for a display grid
   *  ({@link Handle.renderDisplayGrid}), whose values are not the file's. */
  summary: FieldSummary | null;
}

/** A field's values in brief (#1059): `fieldglass::render::FieldSummary`.
 *  Only finite values count, and a reduced grid counts the points its file
 *  holds. `mean` weights each grid point alike; it is not an area mean. */
export interface FieldSummary {
  count: number;
  min: number;
  mean: number;
  max: number;
  /** The first grid point holding `min`, in storage order. */
  minAt: SummaryPoint;
  minCount: number;
  /** The first grid point holding `max`, in storage order. */
  maxAt: SummaryPoint;
  maxCount: number;
}

/** One grid point of a {@link FieldSummary}: its cell, and its position, which
 *  is `null` where the grid does not place it. */
export interface SummaryPoint {
  gridI: number;
  gridJ: number;
  lat: number | null;
  lon: number | null;
}

/** A rendered spectral map's band limit (#637): the truncation its message
 *  declares and the one the map was synthesized at. The same shape as the
 *  API's `SpectralTruncation` on `MessageInfo`. */
export interface SpectralTruncation {
  declared: number;
  truncatedTo: number;
}

/** One decoded field, from {@link Handle.decode} or {@link Handle.decodeSlice}:
 *  `values` at the width `dtype` asked for, a masked cell's value `0`, so read
 *  `mask` first. `stats` is what {@link Handle.renderDisplayGrid} takes back. */
export interface DecodedGrid {
  values: Float32Array | Float64Array;
  dtype: "f32" | "f64";
  mask: Uint8Array;
  ni: number;
  nj: number;
  stats: Stats;
}

/** Geographic polylines projected into the warped raster's pixel space for
 *  the overlay layer (coastline / graticule / future user shapes). `xy` is
 *  flat `[x0, y0, x1, y1, …]` in output pixel coordinates (post-flipY,
 *  identical to the rendered raster); `segLengths` gives the vertex count of
 *  each visible run, so `sum(segLengths) * 2 === xy.length`. May be empty when
 *  no run survives clipping (every vertex projects off the visible domain). */
export interface ProjectedOverlay {
  xy: Float64Array;
  segLengths: Uint32Array;
}

/** The field under a rendered pixel (#172). `lat`/`lon` are `null` when the
 *  grid can't be geolocated (a source view of a grid whose forward map isn't
 *  wired) or the cell is off the Earth (`offEarth`); `value` is `null`
 *  off-grid or on a masked cell. */
export interface ProbeResult {
  lat: number | null;
  lon: number | null;
  value: number | null;
  gridI: number | null;
  gridJ: number | null;
  /** Degrees between this cell and its neighbors (#1466), for writing the
   *  position with the decimals the grid needs. `null` off-grid or where the
   *  grid has no forward map. */
  cellStep: number | null;
  /** For a spectral map drawn band-limited below what its message declares
   *  (#637): the full sum over every wavenumber the file holds at the same
   *  cell. `value` is the map's own, matching the color under the cursor;
   *  the readout shows this one beside it. `null` for every other field. */
  fullDetailValue: number | null;
  /** The truncation `fullDetailValue` carries (the message's declared T; for a
   *  combined map, the larger operand's). Set whenever the probe read a
   *  full-detail value; `fullDetailValue` is then `null` only on a combined
   *  cell the operation leaves empty. */
  fullDetailTruncation: number | null;
  /** The source view's cell has no point on the Earth (#1676): a space-view
   *  pixel past the limb, such as a full-disc image's corners, or a Lambert
   *  azimuthal cell past the edge of the projection's disc (a circle of radius 2R
   *  on a sphere), where the far side of the Earth (its antipode) is drawn.
   *  `lat` and `lon` are then `null`. `false` wherever the cell has a position,
   *  for a grid nothing places, and in a reprojected view. */
  offEarth: boolean;
  /** How `value` was obtained (#1973): the cell read and how it was chosen,
   *  and how each field read there came from the file, a combined map's two
   *  included. The readout's second line is written from this alone. */
  provenance: ProbeProvenance;
}

/** One line through a variable — a vertical profile or a time series at a cell
 *  (#172). `values` holds `NaN` where `mask` is 0, so read `mask` first. A field
 *  with nothing to report is `null` (#574). */
export interface LineResult {
  values: number[];
  mask: number[];
  min: number | null;
  max: number | null;
  /** `null` for the zonal mean of a GRIB2 message that carries no parameter
   *  codes (#775). */
  variable: string | null;
  /** `null` when the variable states no units (#775). */
  units: string | null;
  dimension: string;
  /** The axis's coordinate values, in index order; `null` when the axis has no
   *  coordinate array, or when one of its values is missing or not finite. Fall
   *  back to indices. */
  coordinates: number[] | null;
  coordinateUnits: string | null;
  /** The coordinate array's `calendar`, as the file spells it, when there are
   *  coordinates and it states one; `null` otherwise (#1033). */
  coordinateCalendar: string | null;
  /** Why the coordinates are not shown as dates, when there are coordinates
   *  and a `units` or `calendar` that would date them was not read, was read
   *  only in part, or holds several values; `null` otherwise (#1687). Do not
   *  date a line this is set on. */
  coordinateNotDated: string | null;
  /** Why the coordinates are not shown as dates, when there are coordinates
   *  and the axis's `calendar` is a number or a list of numbers; `null`
   *  otherwise (#1645). Do not date a line this is set on, and show this in
   *  place of `coordinateNotDated`. */
  coordinateCalendarNotDated: string | null;
  /** Each coordinate as a date and time on the axis's own calendar,
   *  `YYYY-MM-DDTHH:MM:SS`, when there are coordinates, they are CF times on
   *  a calendar the engine counts, and every one has a date; `null` otherwise
   *  (#1033). The panel counts the same calendars itself, for its ticks. */
  coordinateDates: string[] | null;
  /** Whether the axis is vertical, and which way its values increase (CF
   *  §4.3), when there are coordinates; `null` otherwise (#1043). */
  coordinateVertical: Vertical | null;
  /** The axis's coordinates when it has some of them and gaps where the rest
   *  are missing, as `AxisValues.coordinatesWithGaps` gives them; `null`
   *  otherwise (#2559). At most one of `coordinates` and this is set. */
  coordinatesWithGaps: CoordinatesWithGaps | null;
}

/** Element-wise combine operation on two aligned fields (#239). `aMinusB` is
 *  the difference / anomaly map. The tags mirror `CombineOp` in
 *  `fieldglass-core`; the runtime op list (picker + validation) comes from
 *  {@link FieldglassNative.combineOps}, so a new op added in Rust surfaces here
 *  as a compile error at any call site that hasn't been updated — never a
 *  silent drift (#342). */
export type CombineOp = "a_minus_b" | "b_minus_a" | "a_plus_b" | "mean" | "ratio";

/** One entry of the Rust field-combine op vocabulary — what the Compare picker
 *  and its validation need (#342). */
export interface CombineOpInfo {
  value: string;
  label: string;
}

// ---------------------------------------------------------------------------
// NetCDF 2-D slice rendering (#122)
// ---------------------------------------------------------------------------

/** Where one slice sits, as the render panel asks it (#574): the family to
 *  caption, whether it can be placed, and whether the reprojection targets may
 *  be offered. The same placement the handle renders from, so the picker cannot
 *  offer a target the render then refuses. */
export interface SliceGrid {
  /** `"latlon"`, `"lambert"`, `"curvilinear"`, … or `"source"` for a slice with
   *  no coordinates to place it by. */
  label: string;
  placement: Placement;
  reprojectable: boolean;
  /** Which of contours, arrows, the long CSV and the zonal mean the slice
   *  takes (#945): the umbrella's answer, so the panel keeps no family list. */
  supports: GridSupport;
}

/** One field of a file, as the map pipeline addresses it: a message index for
 *  a GRIB file, or one slice of a variable for a NetCDF file or a Zarr store. */
export type GridField = number | SliceRequest;

/** Two fields combined cell by cell under `op` (#239, #329): the difference
 *  map. `op` is a {@link CombineOp}, a `value` from `combineOps()`; Rust refuses
 *  any other. Both must sit on the same grid, and two slices on the same axes;
 *  the result is drawn against `a`'s grid. */
export interface CombinedFields {
  a: GridField;
  b: GridField;
  op: string;
}

/** Two fields of two files combined as {@link CombinedFields} are (#1070):
 *  `a` of the handle called, and `b` of `fileB`, another open file on the
 *  same grid. */
export interface CombinedFiles extends CombinedFields {
  fileB: Handle;
}

/** What the map pipeline draws: one field, or two combined. */
export type GridTarget = GridField | CombinedFields | CombinedFiles;

/** Two lines combined point by point under `op` (#1208): the line plot
 *  through a Compare map. Both run along the same `alongDim`. Along an axis of
 *  the map (`readB: "along"`) `b` is read along it too; along a held axis
 *  (`readB: "held"`) `b` is its one cell at its own position, its entry for
 *  `alongDim` included, combined with every step of `a`. Any other name, and
 *  the `holdB` boolean it replaced, throws `invalid_option` (#1075). */
export interface CombinedLines {
  a: LineRequest;
  b: LineRequest;
  op: string;
  readB: "along" | "held";
}

/** The polylines an overlay projects (#72): flat `[lat, lon, …]` and how many
 *  points each ring has. */
export interface Polylines {
  latlon: Float64Array;
  ringLengths: Uint32Array;
}

/** How contours are spaced (#238). `interval` left out picks about eight round
 *  levels over the range painted. */
export interface ContourSpacing {
  interval?: number;
}

/** Two fields drawn as arrows (#241): two messages, or two slices of a NetCDF
 *  or Zarr file (#1048). `u` eastward and `v` northward, or along the grid's
 *  own axes, as each message's `MessageInfo.uvRelativeToGrid` reports (a
 *  variable by its `standard_name` or `GRIB_uvRelativeToGrid`, a WRF
 *  variable along the model grid, #2199); `componentFrame` overrides
 *  the frame the pair states, and left out the pair's own is used. Any other
 *  name, and the `gridRelative` boolean it replaced, throws `invalid_option`
 *  (#1075). `over` is the field the map colors, `a` for a combined map:
 *  given, a `u` on another grid is refused as a combine is (#1048). */
export interface VectorPair {
  u: GridField;
  v: GridField;
  over?: GridField;
  spacing?: number;
  componentFrame?: "earth_relative" | "grid_relative";
}

/** A variable's two image axes, without a position on the rest: all that
 *  placing a slice needs. */
export interface SliceAxes {
  variable: number;
  yDim: number;
  xDim: number;
}

/** An open container: a GRIB file, a NetCDF file or a Zarr store (#1073).
 *
 *  The browser package's `Handle` has the same shape for opening, listing and
 *  decoding: `count`, `message`, `variables`, `dimensions`, `vectorPairing`,
 *  `vectorMismatch`, `leftOut`, `undrawable`, `undecodable`, `decode`, `decodeSlice`, `decodeLine`, `decodeDisplay`,
 *  `findMessages`, `messageGroups`, `variable`, `format`,
 *  `addressing` and `close` are spelt and called the same in both. The rest is
 *  the panel's map pipeline, which draws a {@link GridTarget}. A message
 *  question asked of a variable container, or the reverse, throws with
 *  `code: "wrong_addressing"`. Every refusal the addon raises carries the API's
 *  `code`, and any call on a closed handle or display grid throws with
 *  `code: "closed"`.
 *
 *  `close()` releases the file now rather than when the garbage collector runs;
 *  `[Symbol.dispose]` is the same method, so `using` works. */
export interface Handle {
  close(): void;
  [Symbol.dispose](): void;
  format(): SourceFormat;
  addressing(): Addressing;
  /** How many messages the file holds; `message(i)` answers for each `i` below
   *  it. Zero for a variable container, and zero for a BUFR file, whose
   *  messages are reports: the number of them is `reportMessages().length`. */
  count(): number;
  /** One message's metadata as the fieldglass API states it, the same
   *  `MessageInfo` the browser package returns. Every key is present; a field
   *  with nothing to report is `null` (#574). */
  message(index: number): MessageInfo;
  /** One message as a message list shows it, the API's `MessageListing`:
   *  `message(index)` without the grid's per-row point counts and engine
   *  geometry (#811), the same object the browser package's
   *  `messageListing(index)` returns. What the extension lists a file with: a
   *  reduced grid's `pointsPerRow` is one number per row, 2,560 of them on an
   *  O1280 grid. */
  messageListing(index: number): MessageListing;
  /** Give the session a GRIB2 file of grid coordinates, a CLAT or CLON for
   *  an ICON grid from any center (#420, #2256). They place the fields whose
   *  grid they match by UUID, number, reference and point count; once both
   *  halves are there the field is placed. Coordinates that match no field
   *  are passed over and named in the result's `skipped` (#2282). Throws,
   *  keeping nothing, when none matches a field, when they are not GRIB2, or
   *  when they hold one half twice, or one the session has, with other
   *  values, and with `code: "busy"` while an `*Async` call that reads the
   *  handle has not settled (#2329). The same file again changes nothing
   *  (#1987). */
  attachGrid(bytes: Uint8Array): GridAttachment;
  /** {@link attachGrid} from the file at `path`, read by range (#1987): a
   *  file that holds no coordinates for this file is refused from its
   *  headers, and a grid NetCDF file is read for its `clat` and `clon` only.
   *  Throws `decode` when the file can't be read, when more than
   *  `readLimit` bytes of it would be read or its grid's coordinates would
   *  be read into more than `readLimit` bytes (16 a point, asked from its
   *  headers, #2206), or when reading it panicked. `readLimit` is a whole
   *  number of bytes from 0 to `Number.MAX_SAFE_INTEGER`; anything else
   *  throws `invalid_option` (#2210). Returns what {@link attachGrid}
   *  returns. */
  attachGridFile(path: string, readLimit?: number | null): GridAttachment;
  /** The variables a slice can be drawn from, as the browser package lists
   *  them (#1073): `index` is the position every slice request names, and
   *  `units` is the file's own spelling, which {@link FieldglassNative.typesetUnits}
   *  typesets for display. Empty for a message stream. */
  variables(): VariableInfo[];
  /** The dataset's shared dimensions in the order the file declares them (#1205).
   *  Two variables naming one dimension are on one axis. Empty for a message
   *  stream. */
  dimensions(): DimensionInfo[];
  /** Whether `u` and `v` are the two components of one vector, by the parameter
   *  each names (#1205). The indices are messages for GRIB and the
   *  {@link variables} list for NetCDF and Zarr. An index past the end throws
   *  `code: "no_such_message"`. */
  vectorPairing(u: number, v: number): VectorPairing;
  /** Whether `u` and `v` are at different levels, times, runs or ensemble
   *  members (#1140), or one is an ensemble mean or spread and the other a
   *  member or another such product (#1794), as two labels for each that
   *  differs, `u`'s first;
   *  `null` when they agree or either does not say. Indexed as
   *  {@link vectorPairing}. */
  vectorMismatch(u: number, v: number): VectorMismatch;
  /** The index of every message `filter` keeps, in file order: a `grib_ls -w`
   *  where-clause as data (#1071). Every match, never one picked from several;
   *  empty when nothing matches. An unknown key throws `invalid_option`, and a
   *  variable container throws `wrong_addressing`.
   *
   *  `typeOfLevel` and `level` are eccodes' (#2053): `isobaricInhPa` and
   *  `925` for 92500 Pa, as `grib_ls -w` reads them. `abbreviation` is what
   *  `message(i)` reports, wgrib2's for a GRIB2 message from every center
   *  (`TMP`, not `t` or `2t`). A numeric `step` is the hours to where the
   *  message ends, exactly (`0.5` or `30m` for 30 minutes), and `a-b` is a
   *  statistic's period. The keys 0.7.0 renamed, `shortName` and
   *  `levelType`, throw `invalid_option` naming their replacements, and so
   *  do any other `step`, a `level` that is not a number and a `typeOfLevel`
   *  eccodes never gives; `missing` never does. */
  findMessages(filter: MessageFilter): number[];
  /** The file's messages grouped into hypercubes (#2292): one group per
   *  parameter and level type, with the levels, forecast steps, ensemble
   *  members and reference times it holds as its dimensions, and each message
   *  as a cell decoded by its index. Every message is in exactly one group; a
   *  message the rule cannot place is a group of its own whose `notGrouped`
   *  says why. Nothing is decoded. A variable container throws
   *  `wrong_addressing`. */
  messageGroups(): MessageGroup[];
  /** The variable called `name`, by its whole path-qualified name or the end of
   *  one (#1071). A name that starts with `/` is a path from the root, so `/t2m`
   *  is only a `t2m` at the root. An end that could mean several variables throws
   *  `ambiguous_variable` with the `candidates`, the name of an array
   *  `leftOut()` lists `unsupported` or `decode` for its cause (#2729), an
   *  unknown name `no_such_variable`, and a message stream `wrong_addressing`. */
  variable(name: string): VariableInfo;
  /** A BUFR file's messages as sections 0 to 3 describe them, each with why it
   *  can't be read if it can't (#1997). Any other file throws
   *  `wrong_addressing`. */
  reportMessages(): ReportMessage[];
  /** One report of a BUFR file: subset `subset` of message `message`. */
  report(message: number, subset: number): Report;
  /** Every element a BUFR file's reports carry, by descriptor and rank. */
  reportElements(): ReportElements;
  /** `["point"]` when a BUFR file's reports carry a position. */
  featureTypes(): FeatureType[];
  /** One element at every report of a BUFR file that has a position. */
  points(request: PointsRequest): PointFeatures;
  /** The arrays the container holds and this build will not read (#709), each
   *  with the reader's reason and a `cause` code (#1129). */
  leftOut(): LeftOutArray[];
  /** The arrays the container reads that no map can be drawn from, each with
   *  why (#1129). With {@link leftOut} and the variable list, every array once. */
  undrawable(): LeftOutArray[];
  /** The arrays the container lists that a read cannot decode, each with the
   *  read's refusal (#1855). Each is still in the variable list or
   *  {@link undrawable}; none is offered for drawing. */
  undecodable(): LeftOutArray[];
  /** What the reader found wrong in the file and read anyway, each with the
   *  rule it broke, where, and what the reader did (ADR-0022): a GRIB2 file's
   *  repairs and a GeoTIFF's problems. Empty for a format whose reader reports
   *  none yet. Look a finding's `rule` up in {@link FieldglassNative.rules}. */
  findings(): Finding[];
  /** A NetCDF file's dimensions, attributes and variables, for the metadata
   *  view. Throws for any other container. */
  metadata(): DatasetMeta;
  /** One message's field, resolved: a spectral or HEALPix message comes back on
   *  the global lat/lon grid `renderGrid` paints (#580). */
  decode(index: number, options?: DecodeOptions | null): DecodedGrid;
  /** One slice of a variable, as {@link decode} returns a message. */
  decodeSlice(slice: SliceRequest, options?: DecodeOptions | null): DecodedGrid;
  /** One line along `line.alongDim`, every other axis held where
   *  `line.selection` names it (#172, #1075). */
  decodeLine(line: LineRequest, options?: DecodeOptions | null): LineResult;
  /** One line through a combined map (#1208): `a` and `b` along the same
   *  axis, combined point by point; see {@link CombinedLines} for `readB`.
   *  The point at `a`'s entry is the map's value. Named as `a`'s line. */
  decodeLineCombined(line: CombinedLines, options?: DecodeOptions | null): LineResult;
  /** Decode a message to draw, at a reduced resolution (#1082): `reduction`
   *  discards that many of a JPEG 2000 message's finest wavelet levels. The
   *  values are not the file's, so the result is a {@link DisplayGrid}, which
   *  only `renderDisplayGrid` takes. Throws `unsupported` above `reduction: 0` for
   *  a message with no coarse field. */
  decodeDisplay(index: number, options?: DisplayDecodeOptions | null): DisplayGrid;
  /** Decode, project and paint `target` under `options`. */
  renderGrid(target: GridTarget, options: RenderOptions): RenderedGrid;
  /** Paint a {@link DisplayGrid} through the `renderGrid` pipeline. The
   *  automatic color range is the full field's, from `fullStats`; `null` is
   *  allowed only when both range ends are set. */
  renderDisplayGrid(field: DisplayGrid, fullStats: Stats | null, options: RenderOptions): RenderedGrid;
  /** Geographic polylines projected onto the raster `renderGrid` paints for
   *  this target and these options (#72). Geometry only. */
  projectOverlay(target: GridTarget, options: RenderOptions, lines: Polylines): ProjectedOverlay;
  /** Contour isolines of the target, projected onto its render raster (#238).
   *  A combined target is contoured as the combined map (#329). */
  projectContours(target: GridTarget, options: RenderOptions, spacing?: ContourSpacing | null): ProjectedOverlay;
  /** Arrows for a vector field built from two messages or two slices (#241,
   *  #1048). One arrow is one run of five vertices. Throws when the two are
   *  not on the same grid (#793), when `u` is not on `over`'s grid (#1048), or
   *  when they state different component frames (#805). */
  projectVectors(pair: VectorPair, options: RenderOptions): ProjectedVectors;
  /** The field under a rendered pixel (#172): `px`/`py` are output-raster
   *  pixels (post-flip). `null` off the raster or off the globe. A combined
   *  target reads the combined map (#329). */
  probePixel(target: GridTarget, options: RenderOptions, px: number, py: number): ProbeResult | null;
  /** Each row's mean over longitude, against latitude (#240). Throws for a grid
   *  whose rows are not circles of latitude (rotated, projected, curvilinear).
   *  A combined target is averaged as the combined map (#1208). */
  zonalMean(target: GridTarget): LineResult;
  /** One field as CSV, as its UTF-8 bytes to write straight to disk (#341).
   *  `format` is `"matrix"` (a 2-D grid of values) or `"long"` (a
   *  `lat,lon,value` table); missing points are empty value cells. Any other
   *  format throws `invalid_option`, with the nearest suggested. */
  exportCsv(field: GridField, format: "matrix" | "long"): Uint8Array;
  /** Why field `a` of this file and field `b` of `other` do not line up cell
   *  for cell, in the words a combined map of the two is refused with, or
   *  `null` when they do (#1070). `other` may be this handle. Decodes
   *  nothing. */
  gridMismatch(a: GridField, other: Handle, b: GridField): string | null;
  /** Where the slice on these image axes sits (#574). Decodes nothing. */
  sliceGrid(axes: SliceAxes): SliceGrid;
  /** The coordinate values along one axis, for labeling a cross-section
   *  (#171). Reads the coordinate array only, never the field. */
  axisValues(variable: number, dim: number): AxisValues;
  /** Patch one GRIB1 message's PDS `P1` octet and return the whole edited
   *  file. Throws for any other container. */
  setP1(index: number, value: number): Uint8Array;
  /** Run one of the long calls above on a libuv pool thread (#1527), with the
   *  arguments that call takes; the promise settles as it returns or throws.
   *  An abort of `signal` stops the work at its next row or chunk, but work
   *  that has started still settles: the caller rejects on the abort itself.
   *  Internal, and no longer called: `AsyncOffThread` runs the `*Async`
   *  methods below (#1085). */
  runOffThread(method: string, args: unknown[], signal?: AbortSignal | null): Promise<unknown>;
  /** Abort every `*Async` call made on this handle that has not settled
   *  (#2288), with `reason`, or the `AbortError` `AbortController.abort()`
   *  gives; see {@link AsyncOptions}. The handle stays open, and it works
   *  after `close()` too. A getter of yours that throws while it runs is
   *  thrown once every call is stopped. */
  abortCalls(reason?: unknown): void;
  // The `*Async` methods (#1085): each long call above, run on a libuv pool
  // thread, with its arguments and then `asyncOptions`. Each resolves to what
  // the synchronous call returns and rejects with what it throws; see
  // {@link AsyncOptions} for `signal`.
  decodeAsync(index: number, options?: DecodeOptions | null, asyncOptions?: AsyncOptions | null): Promise<DecodedGrid>;
  decodeSliceAsync(slice: SliceRequest, options?: DecodeOptions | null, asyncOptions?: AsyncOptions | null): Promise<DecodedGrid>;
  decodeLineAsync(line: LineRequest, options?: DecodeOptions | null, asyncOptions?: AsyncOptions | null): Promise<LineResult>;
  decodeLineCombinedAsync(
    line: CombinedLines,
    options?: DecodeOptions | null,
    asyncOptions?: AsyncOptions | null,
  ): Promise<LineResult>;
  decodeDisplayAsync(index: number, options?: DisplayDecodeOptions | null, asyncOptions?: AsyncOptions | null): Promise<DisplayGrid>;
  renderGridAsync(target: GridTarget, options: RenderOptions, asyncOptions?: AsyncOptions | null): Promise<RenderedGrid>;
  renderDisplayGridAsync(
    field: DisplayGrid,
    fullStats: Stats | null,
    options: RenderOptions,
    asyncOptions?: AsyncOptions | null,
  ): Promise<RenderedGrid>;
  projectOverlayAsync(
    target: GridTarget,
    options: RenderOptions,
    lines: Polylines,
    asyncOptions?: AsyncOptions | null,
  ): Promise<ProjectedOverlay>;
  projectContoursAsync(
    target: GridTarget,
    options: RenderOptions,
    spacing?: ContourSpacing | null,
    asyncOptions?: AsyncOptions | null,
  ): Promise<ProjectedOverlay>;
  projectVectorsAsync(pair: VectorPair, options: RenderOptions, asyncOptions?: AsyncOptions | null): Promise<ProjectedVectors>;
  probePixelAsync(
    target: GridTarget,
    options: RenderOptions,
    px: number,
    py: number,
    asyncOptions?: AsyncOptions | null,
  ): Promise<ProbeResult | null>;
  zonalMeanAsync(target: GridTarget, asyncOptions?: AsyncOptions | null): Promise<LineResult>;
  exportCsvAsync(field: GridField, format: "matrix" | "long", asyncOptions?: AsyncOptions | null): Promise<Uint8Array>;
  /** `reportMessages` on a libuv pool thread (#1085). */
  reportMessagesAsync(asyncOptions?: AsyncOptions | null): Promise<ReportMessage[]>;
  /** `report` on a libuv pool thread (#1085). */
  reportAsync(message: number, subset: number, asyncOptions?: AsyncOptions | null): Promise<Report>;
  /** `reportElements` on a libuv pool thread: it reads every message, and
   *  an abort stops it at the next one (#1085). */
  reportElementsAsync(asyncOptions?: AsyncOptions | null): Promise<ReportElements>;
  /** `featureTypes` on a libuv pool thread (#1085). */
  featureTypesAsync(asyncOptions?: AsyncOptions | null): Promise<FeatureType[]>;
  /** `points` on a libuv pool thread; an abort stops it at the next message
   *  (#1085). */
  pointsAsync(request: PointsRequest, asyncOptions?: AsyncOptions | null): Promise<PointFeatures>;
}

/** The last argument of every `*Async` method (#1085). A call resolves to
 *  what the synchronous method returns, and rejects with what it throws. It
 *  reads its arguments when it is called: a change to an options or request
 *  object afterwards is not seen. A refusal of an argument rejects rather
 *  than throws. An exception your own getter or proxy throws while the
 *  arguments are read may be thrown rather than turned into a rejection. The
 *  contract covers a method's arguments, not the object it is called on: a
 *  method called on something that is not a handle throws. `signal` follows
 *  the WHATWG rules for a promise-returning API. A signal already aborted
 *  rejects at once with `signal.reason`, before any other argument is
 *  refused, and nothing runs. Once `signal` has passed as an `AbortSignal`,
 *  a value its `aborted` or `reason` getter or its `addEventListener` throws
 *  as the call starts rejects the call with that value, and a listener
 *  `addEventListener` threw on is taken off again with `removeEventListener`.
 *  An abort after the call returns, and before it
 *  settles, rejects it with `signal.reason`: work that has not started never
 *  runs, and work that has started may stop early. When the promise settles
 *  is up to the host. An abort after it settles changes nothing. Any other
 *  key, or a `signal` that is not an `AbortSignal`, rejects with
 *  `code: "invalid_option"`.
 *
 *  `close()` does not stop a call already made: a call made before `close()`
 *  of its handle, or of an object it was handed, settles as it would have,
 *  with its answer, its refusal or its abort, and the memory is released once
 *  it has. A call made after `close()` rejects with `code: "closed"`. To stop
 *  the calls too, call the handle's `abortCalls(reason?)`, before or after
 *  `close()`: every call made on the handle that has not settled rejects with
 *  `reason`, as an abort of its own `signal` would, or, with no `reason`, with
 *  the `DOMException` named `"AbortError"` that `AbortController.abort()`
 *  gives. A call whose own signal aborted first rejects with that signal's
 *  reason. If a getter of yours, such as a signal's `aborted`, throws while
 *  `abortCalls` runs, every call is still stopped, and then `abortCalls`
 *  throws the first such error, the value itself. Once a call's own signal
 *  has aborted, the call rejects with that signal's reason even if the
 *  signal later reports that it has not. The handle stays open, and a call
 *  made afterwards runs as usual.
 *
 *  `attachGrid` and `attachGridFile` change the handle, so they throw with
 *  `code: "busy"` while a call made on it has not settled, or while a call
 *  that was handed it as `fileB` still reads it. Once those calls have
 *  settled they run as usual.
 *
 *  In the Node addon the work runs on a libuv pool thread. An abort while it
 *  waits or runs sets a flag that most of the work checks as it goes, a row,
 *  chunk or message at a time. The call rejects once the work has stopped, so
 *  a caller that awaits it knows the thread and the handle are free again. */
export interface AsyncOptions {
  signal?: AbortSignal;
}

/** A message decoded to draw, from {@link Handle.decodeDisplay} (#1082).
 *  It carries no values or stats to measure with, and the handle's measuring
 *  calls take a {@link GridTarget}, which this is not. */
export interface DisplayGrid {
  /** Wavelet levels discarded; `0` is the message's own field. */
  reduction(): number;
  ni(): number;
  nj(): number;
  /** The derived grid above reduction zero, never the message's own. */
  grid(): Georef;
  close(): void;
  [Symbol.dispose](): void;
}

// ---------------------------------------------------------------------------
// Native module loader
// ---------------------------------------------------------------------------

export interface FieldglassNative {
  /** `"grib1"`, `"grib2"`, `"netcdf"`, `"geotiff"`, `"zarr"` (a ZIP
   *  archive, read as a zipped store), `"bufr"` (#1998) or `"unknown"`, from
   *  the bytes alone. */
  detectBytes(bytes: Uint8Array): string;
  /** Open a GRIB1, GRIB2, NetCDF, GeoTIFF or BUFR file, or a zipped Zarr
   *  store (`.zarr.zip`, #2066), from its bytes; the format is detected.
   *  Throws with `code: "unsupported_format"` for anything else. */
  open(bytes: Uint8Array): Handle;
  /** Open the Zarr store rooted at the directory `path` (#659). Throws when the
   *  directory holds none of `zarr.json`, `.zmetadata`, `.zgroup` or
   *  `.zarray`. */
  openStore(path: string): Handle;
  /** Whether a directory looks like a store, without opening it — what the
   *  folder picker asks so it can refuse in its own words. The `.zarr` suffix
   *  is a convention and is **not** what this checks. */
  isStore(path: string): boolean;
  /** The colormap registry, in picker order; the first entry is the default. */
  colormaps(): ColormapInfo[];
  /** Read a GMT color palette table from its text. Throws with the line and
   *  the reason when the file cannot be imported. */
  parseColorTable(text: string): ParsedColorTable;
  /** The field-combine op vocabulary, in menu order (#342). */
  combineOps(): CombineOpInfo[];
  /** Every finding a GRIB2 file gives, read past each message the reader
   *  refuses (#2004), for a file `open` refuses at its first bad message. */
  validateGrib2(bytes: Uint8Array): Finding[];
  /** `validateGrib2` on a libuv pool thread; the bytes are copied when it is
   *  called, and an abort stops it between fields (#2267). */
  validateGrib2Async(bytes: Uint8Array, asyncOptions?: AsyncOptions | null): Promise<Finding[]>;
  /** Every rule a finding can cite, by `id`, with its title and references. */
  rules(): Rule[];
  /** The palette a field is drawn with when the user has chosen none, or
   *  `null` when it has none of its own (#1972): a difference gets `balance`
   *  centered on 0, a direction `phase` over 0 to 360. Rust's rule, which the
   *  browser module's `defaultPalette` answers by too. Throws
   *  `invalid_option` for an unknown `combineOp` or key. */
  defaultPalette(subject: PaletteSubject): PaletteDefault | null;
  /** The message table's label for a `MessageInfo.packing` identifier, e.g.
   *  `"Second-order (SPD-2)"`; an identifier with no label comes back as
   *  itself. */
  packingLabel(packing: string): string;
  /** A unit string typeset for display (ADR-0007), as the panel shows a
   *  variable's units; blank comes back empty. */
  typesetUnits(units: string): string;
  /** Read a `.fgview.json` document (#1528), every key present. Throws
   *  with `code: "invalid_view"` for one this build does not read, with
   *  `newerVersion` set when it is of a newer version, and `newerWriter`
   *  when a newer Fieldglass wrote one of this version that is refused. */
  readView(text: string): ViewSpec;
  /** `view` as the text of a `.fgview.json` file, which `readView` reads
   *  back to the same view. Throws `invalid_view` for one it would refuse. */
  writeView(view: ViewSpec): string;
  /** `png` carrying `view` in an `iTXt` chunk keyed `fieldglass:view`,
   *  replacing one it carries already. */
  pngWithView(png: Uint8Array, view: ViewSpec): Uint8Array;
  /** The view a PNG carries, or `null` for none. */
  viewInPng(png: Uint8Array): ViewSpec | null;
  /** A BUFR file's points placed and colored for the station map (#1998),
   *  on the raster `options` gives a lat/lon grid around them. Colors are
   *  the API's color range and palette over the present values, as a
   *  field's cells take them. A globe, polar view or world map given no
   *  center is centered on the points. Throws `invalid_option` for columns
   *  of different lengths or an option a field's render refuses. */
  pointsMap(points: MapPoints, options: RenderOptions): PointsMap;
  /** Polylines projected onto the raster `pointsMap` draws the same points
   *  on with the same options (#1998). */
  projectPointsOverlay(points: MapPoints, options: RenderOptions, lines: Polylines): ProjectedOverlay;
  /** `pointsMap` on a libuv pool thread; the points are copied when it is
   *  called (#1085). */
  pointsMapAsync(points: MapPoints, options: RenderOptions, asyncOptions?: AsyncOptions | null): Promise<PointsMap>;
  /** `projectPointsOverlay` on a libuv pool thread (#1085). */
  projectPointsOverlayAsync(
    points: MapPoints,
    options: RenderOptions,
    lines: Polylines,
    asyncOptions?: AsyncOptions | null,
  ): Promise<ProjectedOverlay>;
}

/** The points a station map draws (#1998): one latitude, longitude and
 *  value each, the value `NaN` for none. */
export interface MapPoints {
  lat: Float64Array;
  lon: Float64Array;
  values: Float64Array;
}

/** A station map from {@link FieldglassNative.pointsMap} (#1998). */
export interface PointsMap {
  width: number;
  height: number;
  /** Each point's column on the raster, in the order given; `NaN` for one
   *  the projection can't place or that falls off the raster. */
  x: Float64Array;
  /** Each point's row from the top; `NaN` where `x` is. */
  y: Float64Array;
  /** Four bytes a point; alpha 0 for a point with no value. */
  rgba: Uint8Array;
  /** The range the points were colored over, counted over the points. */
  range: ColorRange;
}

let cached: FieldglassNative | undefined;

export function loadNative(): FieldglassNative | undefined {
  if (cached) {
    return cached;
  }
  const nodePath = nativeModulePath();
  try {
    // The native module path is computed at runtime from process.platform
    // / arch, so we must use require() rather than a static import. The
    // path is built from a closed set of platform/arch tokens — never
    // user input.
    // eslint-disable-next-line @typescript-eslint/no-require-imports, security/detect-non-literal-require
    cached = require(nodePath) as FieldglassNative;
  } catch (err) {
    // The whole error, stack included, for a bug report; the toast's
    // Details has only its message.
    console.error(`[Fieldglass] failed to load ${nodePath}:`, err);
    void reportProblem("error", nativeNotLoaded(nodePath, err));
  }
  return cached;
}

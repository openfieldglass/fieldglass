//! The rules ADR-0006 decision 2 states in prose, enforced (#573).
//!
//! > Every type on the `Session` surface: has no generics, lifetimes, or trait
//! > objects; carries fields as contiguous `Vec<f32>` / `Vec<f64>` plus a
//! > `Vec<u8>` mask, never `Vec<Option<f64>>`; uses strings only for labels; is
//! > `#[non_exhaustive]`; derives `serde::Serialize` / `Deserialize` and
//! > `schemars::JsonSchema`.
//!
//! # Why a source scan and not only trait bounds
//!
//! Half of these are compile-time properties and are checked that way below —
//! a missing `Serialize` fails [`is_wire_shaped`] to compile, and a lifetime
//! fails its `'static` bound. The other half are not visible to the type
//! system at all: `#[non_exhaustive]` has no trait, a `Vec<Option<f64>>` field
//! is a perfectly good `Serialize`, and neither says anything about a type
//! that was simply never registered here.
//!
//! **The last one is the failure mode that matters.** A rules test that walks a
//! list passes just as happily when the list is empty, or when a new type was
//! added and nobody added it. So [`declarations`] reads the crate's own source
//! — through `include_str!`, which resolves at compile time and so needs no
//! filesystem on any target this runs on — and
//! [`every_public_api_type_is_classified`](fn@every_public_api_type_is_classified)
//! fails when a public type in an API module is not in the table below.
//!
//! # The negative cases
//!
//! Every rule is also shown *failing*, in
//! [`the_scanner_rejects_a_non_conforming_type`](fn@the_scanner_rejects_a_non_conforming_type)
//! and [`the_schema_rule_rejects_an_optional_element_array`](fn@the_schema_rule_rejects_an_optional_element_array),
//! against types written here to break exactly one rule each. A gate nobody has
//! watched fail is a gate nobody knows is connected.

use std::collections::{BTreeMap, BTreeSet};

// A file's findings and the rules they cite (ADR-0022, #2003).
use fieldglass::{
    Addressing, Affine, AxisUnits, AxisValues, ColorRange, ColormapChoice, CombineOpInfo,
    ComponentFrame, ContourOptions, CoordinateAxis, CoordinatesWithGaps, CsvFormat, DecodeOptions,
    DimensionInfo, DisplayDecodeOptions, DisplayField, Dtype, Error, ErrorLocation, Field,
    FullDetail, Georef, GridSupport, Identification, Isoline, KeyCondition, LeftOutArray,
    LeftOutCause, LevelCoordinate, Line, LineRequest, ListedGrid, LonLatIsoline, MessageFilter,
    MessageFingerprint, MessageInfo, MessageListing, MessageProbe, Orientation, OutOfRange,
    PaletteDefault, PaletteOptions, PaletteReason, PaletteSubject, Pick, PixelProbe, Placement,
    Positive, Probe, ProbeMethod, ProbeProvenance, ProbeSource, Projected, Projection,
    ProjectionPreset, RangeEnd, RangeRefusal, RangeRefusalReason, RangeSource, Raster, ReadB,
    RenderOptions, Resampling, ResolvedOptions, ScaleMode, Selection, SliceRequest, SourceFormat,
    SpectralTruncation, StatisticalStep, Stats, SurfaceCodes, TargetKind, Unreadable,
    UnstructuredGridInfo, ValueOrigin, Values, VariableInfo, VectorMismatch, VectorOptions,
    VectorPairing, Vertical, WarpOptions, WarpTarget, Warped,
};
use fieldglass::{Finding, Reference, Rule};
// Arrows from two fields (#2201).
use fieldglass::{FrameBasis, GridField, LonLatVectors, ResolvedVectorPair, VectorPair};
// A GRIB file's messages grouped into hypercubes (#2292).
use fieldglass::{GroupCell, GroupDimension, GroupDimensionKind, GroupValue, MessageGroup};
// What an attach of grid coordinates passed over (#2282).
use fieldglass::{GridAttachment, SkippedCoordinates};
// A view as a document (#1528), behind `view`, a default feature.
use fieldglass::{
    MessageIdentity, ViewAnimation, ViewArrows, ViewCamera, ViewColormap, ViewCompare,
    ViewContours, ViewLayer, ViewMode, ViewOverlays, ViewPlots, ViewProjection, ViewRange,
    ViewSelection, ViewSource, ViewSpec,
};
// The window planner's (#1083), behind `zarr`, a default feature.
use fieldglass::{
    ChunkRef, IndexLocation, InnerChunkRef, ShardIndexRef, WindowPlan, WindowRequest,
};
// BUFR's reports and points (#1997), behind `bufr`, which the self
// dev-dependency turns on for this crate's tests.
use fieldglass::{
    ElementKey, ElementKind, FeatureType, PointFeatures, PointsRequest, Report, ReportElement,
    ReportElements, ReportEntry, ReportMessage, ReportRefusal, ReportTime, ReportValue,
    SkippedReports,
};
// The planner's wire types (#1081). `fetchplan` is a default feature, so this
// suite names them unconditionally: a build without it is not one this file is
// meant to pass, and a compile error says so louder than a skipped check would.
use fieldglass::fetchplan::{
    Address, Candidate, CandidateOptions, Expectation, LevelSpec, ParameterId, PlanItem, PlanRange,
    Query, SourceSpec, Surface,
};

// ---------------------------------------------------------------------------
// The classification
// ---------------------------------------------------------------------------

/// What a public type in an API module is, and therefore which rules it owes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// A DTO. Crosses a host boundary by serialization, so it owes every rule
    /// in ADR-0006 decision 2.
    Wire,
    /// Public Rust vocabulary the display half is written in. A host reads
    /// these in Rust and converts; nothing serializes them, so they owe
    /// `#[non_exhaustive]`, the no-generics rule and the no-`Vec<Option<…>>`
    /// rule, but not the serde ones — and not the no-borrows rule either,
    /// because a `&'static` borrow is owned-equivalent and
    /// `ResolvedOptions::colormap` is a `Cow<'static, _>` of one.
    Engine,
    /// A type a host builds with **struct-literal syntax**, because it borrows
    /// and so cannot be deserialized or handed over by a constructor that owns
    /// its parts.
    ///
    /// The one rule that runs the other way: `#[non_exhaustive]` blocks literal
    /// syntax downstream, so such a type must *not* carry it. Every other
    /// constructible type on this surface is an option struct a host either
    /// deserializes or builds through `new`, which is why `#[non_exhaustive]`
    /// costs those nothing.
    Borrowed,
    /// A handle. Owns state, is never plain data, and is not serialized.
    Handle,
    /// The conformance harness's own data — the case list and the recording
    /// (`conformance/suite.json`). It is a `pub mod` under a published feature,
    /// so it is public surface and has to be classified; it is not part of the
    /// host contract. It follows the same `#[non_exhaustive]` rule as `Wire`:
    /// hosts read these types, or start from `Default` or `Tolerance::new`, and
    /// no code outside the crate writes a literal of one (#1683).
    Suite,
}

/// Every public type the API modules declare, with the class it belongs to and
/// the reason it is not `Wire` where that is not obvious.
///
/// A type missing from here fails
/// [`every_public_api_type_is_classified`](fn@every_public_api_type_is_classified),
/// which is what stops this test from silently covering less over time.
const CLASSIFICATION: &[(&str, Class, &str)] = &[
    // --- api.rs: the DTOs #574 generates `native.ts` from -------------------
    ("SourceFormat", Class::Wire, ""),
    ("Dtype", Class::Wire, ""),
    ("AxisUnits", Class::Wire, ""),
    // A grid's plane origin, step and units, all or none (#870).
    ("Affine", Class::Wire, ""),
    // Why a grid can or cannot be placed, beside the corners it explains (#776).
    ("Placement", Class::Wire, ""),
    // Which point operations a grid takes, asked ahead of the call (#945).
    ("GridSupport", Class::Wire, ""),
    // That a spectral field's map is band-limited below what it declares (#637).
    ("SpectralTruncation", Class::Wire, ""),
    ("Georef", Class::Wire, ""),
    ("Values", Class::Wire, ""),
    ("Stats", Class::Wire, ""),
    ("Field", Class::Wire, ""),
    // A field decoded to draw, possibly at a reduced resolution (#1082).
    ("DisplayField", Class::Wire, ""),
    // A line through an array (#172): a profile or time series at a cell.
    ("Line", Class::Wire, ""),
    ("MessageInfo", Class::Wire, ""),
    // A message as a list shows it: `MessageInfo` without the grid's per-row
    // counts and engine geometry (#811).
    ("MessageListing", Class::Wire, ""),
    ("ListedGrid", Class::Wire, ""),
    // The identity of a §3.101 grid, beside the placement (ADR-0019 D8).
    ("UnstructuredGridInfo", Class::Wire, ""),
    // The edition and the identification only that edition carries (#773).
    ("Identification", Class::Wire, ""),
    // What makes a GRIB message the same message in a changed file (#959),
    // and the two §4 groups it carries as written.
    ("MessageFingerprint", Class::Wire, ""),
    ("SurfaceCodes", Class::Wire, ""),
    // A message's level on a vertical coordinate (#2565).
    ("LevelCoordinate", Class::Wire, ""),
    ("StatisticalStep", Class::Wire, ""),
    // The second addressing mode (#662): how a container is addressed, and the
    // variables and dimensions that addressing names.
    ("Addressing", Class::Wire, ""),
    ("DimensionInfo", Class::Wire, ""),
    ("VariableInfo", Class::Wire, ""),
    // How a vector plot is drawn: spacing, the components' convention, and the
    // speed the longest arrow stands for (#241).
    ("VectorOptions", Class::Wire, ""),
    (
        "VectorArrows",
        Class::Engine,
        "the arrows of a vector field plus their scale; a host converts the runs \
         on its way out, as it already does for a coastline's (#241)",
    ),
    // One axis of a variable with its coordinate values, for labeling a
    // cross-section's axes (#171).
    ("AxisValues", Class::Wire, ""),
    // An axis's coordinates where some are missing (#2535).
    ("CoordinatesWithGaps", Class::Wire, ""),
    // Which way a vertical axis runs, so a host draws it the right way up
    // (#1043).
    ("Vertical", Class::Wire, ""),
    ("Positive", Class::Wire, ""),
    // Whether the two fields arrows are drawn from are a u/v pair (#1049).
    ("VectorPairing", Class::Wire, ""),
    // Whether those two fields are at one level and time, from one run and
    // one ensemble member (#1140).
    ("VectorMismatch", Class::Wire, ""),
    // --- session/unstructured.rs: what `attach_grid` passed over (#2282) ---
    ("GridAttachment", Class::Wire, ""),
    ("SkippedCoordinates", Class::Wire, ""),
    // --- session/groups.rs: a GRIB file's messages as hypercubes (#2292) ---
    ("MessageGroup", Class::Wire, ""),
    ("GroupDimension", Class::Wire, ""),
    ("GroupDimensionKind", Class::Wire, ""),
    ("GroupValue", Class::Wire, ""),
    ("GroupCell", Class::Wire, ""),
    // Arrows from two fields over an optional third, checked, framed and
    // paired in one order for every host (#2201).
    ("GridField", Class::Wire, ""),
    ("VectorPair", Class::Wire, ""),
    ("LonLatVectors", Class::Wire, ""),
    (
        "ResolvedVectorPair",
        Class::Engine,
        "the checks' frame and pairing for a host that draws arrows from values \
         it holds (the Node addon); on the wire they are `LonLatVectors`' \
         `componentFrame` and `pairing` (#2201)",
    ),
    // The arrays a container holds and would not read, one shape for every
    // container (#709).
    ("LeftOutArray", Class::Wire, ""),
    // Why an array is left out or no map, as a code a host words (#1129).
    ("LeftOutCause", Class::Wire, ""),
    // Which half of a 2-D latitude and longitude pair a coordinate is (#2389).
    ("CoordinateAxis", Class::Wire, ""),
    // Why a listed variable cannot be read in this build (#1136).
    ("Unreadable", Class::Wire, ""),
    ("CombineOpInfo", Class::Wire, ""),
    ("Warped", Class::Wire, ""),
    ("Probe", Class::Wire, ""),
    // A probe by message index: the shown value and, for a band-limited
    // spectral map, the full-detail one (#637).
    ("FullDetail", Class::Wire, ""),
    ("MessageProbe", Class::Wire, ""),
    // How a probe obtained its value, for the readout's second line (#1973).
    ("ValueOrigin", Class::Wire, ""),
    ("ProbeMethod", Class::Wire, ""),
    ("ProbeSource", Class::Wire, ""),
    ("ProbeProvenance", Class::Wire, ""),
    ("Isoline", Class::Wire, ""),
    // The same isolines placed on the Earth, for a host with its own map (#1750).
    ("LonLatIsoline", Class::Wire, ""),
    // The color range a render used, and why one was refused (#1155).
    ("ColorRange", Class::Wire, ""),
    ("RangeSource", Class::Wire, ""),
    ("OutOfRange", Class::Wire, ""),
    ("RangeRefusal", Class::Wire, ""),
    ("RangeRefusalReason", Class::Wire, ""),
    ("RangeEnd", Class::Wire, ""),
    // The palette a difference or a direction gets when the user chose none
    // (#1972), and what it is chosen from.
    ("PaletteDefault", Class::Wire, ""),
    ("PaletteReason", Class::Wire, ""),
    ("PaletteSubject", Class::Wire, ""),
    // --- error.rs -----------------------------------------------------------
    ("Error", Class::Wire, ""),
    // Where an error happened (#1072).
    ("ErrorLocation", Class::Wire, ""),
    // --- findings.rs: what a reader found wrong (ADR-0022, #2003) ----------
    ("Finding", Class::Wire, ""),
    ("Rule", Class::Wire, ""),
    ("Reference", Class::Wire, ""),
    (
        "Cause",
        Class::Engine,
        "the reader's error behind an `Error`, for `source()` in Rust; skipped on the wire, \
         where a host carries the error's `detail` and builds its own `cause`",
    ),
    (
        "RuleId",
        Class::Engine,
        "the rule id an `Error` cites, held privately so its form can change; on the wire it \
         is the plain string `rule`, which the schema states on the field",
    ),
    // --- session.rs ---------------------------------------------------------
    ("DecodeOptions", Class::Wire, ""),
    ("DisplayDecodeOptions", Class::Wire, ""),
    // What a JS host's `decodeSlice` and `decodeLine` take (#1073).
    ("SliceRequest", Class::Wire, ""),
    ("LineRequest", Class::Wire, ""),
    // --- session/selection.rs: the held axes of a slice, by name (#1075) ---
    ("Selection", Class::Wire, ""),
    ("Pick", Class::Wire, ""),
    (
        "ReadB",
        Class::Engine,
        "how line b of a combined line is read, for a Rust caller of \
         `decode_line_combined`; a host sends it by name as the `readB` key, \
         which the Node addon reads itself (#1075)",
    ),
    // --- session/lookup.rs: a where-clause over messages (#1071) -----------
    ("MessageFilter", Class::Wire, ""),
    ("KeyCondition", Class::Wire, ""),
    ("WarpOptions", Class::Wire, ""),
    ("PaletteOptions", Class::Wire, ""),
    // The range contours are spaced over (#1155).
    ("ContourOptions", Class::Wire, ""),
    ("Raster", Class::Wire, ""),
    (
        "PlacedSlice",
        Class::Engine,
        "where one slice sits, for a host that paints it itself (#659); it \
         carries a `GridGeometry`, which is the engine's own shape rather than \
         anything a host serializes — placement reaches the wire as \
         `Field::georef`",
    ),
    (
        "Session",
        Class::Handle,
        "owns the parsed message index; a host holds it, never sends it",
    ),
    // --- combine.rs ---------------------------------------------------------
    (
        "CombinedFullDetail",
        Class::Engine,
        "one combined cell's full-detail reading (#815), which a host that \
         probes from its own values reads in Rust; the wire form is \
         `MessageProbe::full_detail`",
    ),
    // --- session/window.rs: a lat/lon box over a variable (#1083) -----------
    ("WindowRequest", Class::Wire, ""),
    ("WindowPlan", Class::Wire, ""),
    ("ChunkRef", Class::Wire, ""),
    // A sharded variable read by range (#1123).
    ("ShardIndexRef", Class::Wire, ""),
    ("InnerChunkRef", Class::Wire, ""),
    ("IndexLocation", Class::Wire, ""),
    // --- session/features.rs: BUFR's reports and points (#1997) -------------
    ("ReportMessage", Class::Wire, ""),
    ("ReportTime", Class::Wire, ""),
    ("ReportRefusal", Class::Wire, ""),
    ("Report", Class::Wire, ""),
    ("ReportEntry", Class::Wire, ""),
    ("ReportValue", Class::Wire, ""),
    ("ElementKey", Class::Wire, ""),
    ("ElementKind", Class::Wire, ""),
    ("ReportElement", Class::Wire, ""),
    ("ReportElements", Class::Wire, ""),
    ("SkippedReports", Class::Wire, ""),
    ("FeatureType", Class::Wire, ""),
    ("PointFeatures", Class::Wire, ""),
    ("PointsRequest", Class::Wire, ""),
    // --- render.rs ----------------------------------------------------------
    ("RenderOptions", Class::Wire, ""),
    // The typed choices a render takes, sent by name (#1075).
    ("Projection", Class::Wire, ""),
    ("ProjectionPreset", Class::Wire, ""),
    ("Orientation", Class::Wire, ""),
    (
        "CsvFormat",
        Class::Engine,
        "the layout `field_csv` writes, for a Rust caller; a host sends it by \
         name as the `exportCsv` argument (#1075)",
    ),
    // --- align.rs: which way a vector's components run, sent by name (#1075).
    ("ComponentFrame", Class::Wire, ""),
    // What a pair's frame rests on, `LonLatVectors::frame_basis` (#2199).
    ("FrameBasis", Class::Wire, ""),
    (
        "VectorFrame",
        Class::Engine,
        "`Session::vector_frame`'s answer, read in Rust through its methods; \
         a host takes the frame, basis and note out of it (#2199)",
    ),
    (
        "ColormapChoice",
        Class::Engine,
        "a colormap by name or table, for a Rust caller's `with_colormap`; a \
         host sends the two as the `colormap` and `colormapTable` keys",
    ),
    (
        "Source",
        Class::Borrowed,
        "borrows the host's geometry for one call — the one lifetime on the \
         surface, and the reason it is neither a DTO nor #[non_exhaustive]: \
         `fieldglass-napi` writes the literal",
    ),
    (
        "ResolvedOptions",
        Class::Engine,
        "the parsed form of RenderOptions; a host's paint step reads it in Rust",
    ),
    (
        "TargetKind",
        Class::Engine,
        "which branch ResolvedOptions took",
    ),
    (
        "WarpTarget",
        Class::Engine,
        "the closed target vocabulary behind RenderOptions::projection",
    ),
    (
        "Projected",
        Class::Engine,
        "one projection stage's output, handed to the binding's own painter",
    ),
    (
        "PixelProbe",
        Class::Engine,
        "the pixel-probe result; napi converts it into its own DTO",
    ),
    (
        "FieldSummary",
        Class::Engine,
        "a field's extremes and mean for the map's text (#1059); napi converts \
         it into its own DTO",
    ),
    (
        "SummaryPoint",
        Class::Engine,
        "where a FieldSummary extreme is; converted with it",
    ),
    (
        "WarpMemo",
        Class::Engine,
        "the last warp's plan, which a stateful host keeps between draws (#1233); \
         not plain data, so not `Clone` like the others, and never serialized",
    ),
    // --- fetchplan.rs: what the umbrella adds to the planner (#1081) --------
    // The clock and step a host sends to `candidates`.
    ("CandidateOptions", Class::Wire, ""),
    (
        "TableResolver",
        Class::Engine,
        "the GRIB2 tables inverted into a name index; a host holds one and \
         passes it to `select`, and nothing serializes it",
    ),
    // --- conformance.rs: the suite's own shape, not the host contract -------
    (
        "Tolerance",
        Class::Suite,
        "how close a real-valued leaf has to be",
    ),
    ("Op", Class::Suite, "which operation a case exercises"),
    ("Args", Class::Suite, "one call's inputs"),
    ("Case", Class::Suite, "one case"),
    ("RecordedCase", Class::Suite, "a case and what it produced"),
    ("Suite", Class::Suite, "the whole recording"),
    // --- view.rs: a view as a document every host reads (#1528) -----------
    ("ViewSpec", Class::Wire, ""),
    ("ViewSource", Class::Wire, ""),
    ("ViewSelection", Class::Wire, ""),
    ("MessageIdentity", Class::Wire, ""),
    ("ViewColormap", Class::Wire, ""),
    ("ViewMode", Class::Wire, ""),
    ("ViewRange", Class::Wire, ""),
    ("ViewProjection", Class::Wire, ""),
    ("ViewCamera", Class::Wire, ""),
    ("ViewOverlays", Class::Wire, ""),
    ("ViewLayer", Class::Wire, ""),
    ("ViewContours", Class::Wire, ""),
    ("ViewArrows", Class::Wire, ""),
    ("ViewCompare", Class::Wire, ""),
    ("ViewAnimation", Class::Wire, ""),
    ("ViewPlots", Class::Wire, ""),
];

/// Types re-exported from another crate at this crate's root, which the source
/// scan cannot see because they are declared elsewhere.
///
/// `Palette` is the one that matters: it is what [`fieldglass::Session::palette`]
/// returns, so it crosses to every host, and nothing here would have held it to
/// a rule. The rest arrive with it.
const FOREIGN_REEXPORTS: &[(&str, Class, &str)] = &[
    (
        "Severity",
        Class::Wire,
        "how bad a `Finding` is; `core`'s, so a reader's own match classifies \
         its actions with no wildcard (ADR-0022)",
    ),
    (
        "ReaderAction",
        Class::Wire,
        "what a reader did about a `Finding`; `core`'s, for the reason \
         `Severity` is (ADR-0022)",
    ),
    (
        "Scan",
        Class::Wire,
        "core's own type on `Georef::scan`; its schema is written by hand in \
         `api::scan_schema` because `core` cannot derive `JsonSchema`",
    ),
    (
        "Palette",
        Class::Wire,
        "the return of `Session::palette`, and the color decision as data",
    ),
    (
        "ScaleMode",
        Class::Wire,
        "which transform a `Palette`'s domain is expressed in",
    ),
    (
        "Resampling",
        Class::Wire,
        "how a warp samples the source, sent by name in `RenderOptions` and \
         `WarpOptions` (#1075)",
    ),
    (
        "RowOrder",
        Class::Engine,
        "the row order `paint` and `project_polylines` draw in, the raw order a \
         host composes from `Orientation` and the source scan; read in Rust, \
         never sent (#1075)",
    ),
    (
        "Hemisphere",
        Class::Engine,
        "which pole a polar stereographic `WarpTarget` is centered on; a host \
         names it by preset string and never sends it (#1075)",
    ),
    (
        "RampOrder",
        Class::Engine,
        "which end of a ramp the low values take, for the `Palette` and \
         `colormap` builders; the wire option stays a `bool` (#1075)",
    ),
    (
        "UnknownName",
        Class::Engine,
        "a string option that names nothing, with the nearest name; a host \
         receives it as the `Error::InvalidOption` it converts to (#1075)",
    ),
    (
        "Colormap",
        Class::Engine,
        "a table a host names by string or sends as its 768-byte lookup table, \
         and never receives by value; `colormaps()` hands out `&'static [Colormap]`",
    ),
    (
        "ColorTable",
        Class::Engine,
        "a parsed `.cpt`, read in Rust; a host keeps and sends only the lookup \
         table it compiles to, never the table itself (#236)",
    ),
    (
        "CptError",
        Class::Engine,
        "why a `.cpt` did not parse; a host shows its `Display` and nothing \
         serializes it",
    ),
    (
        "CombineOp",
        Class::Engine,
        "the closed combine vocabulary; a host names one by the string in \
         `CombineOpInfo::value` and never receives the enum",
    ),
    // The seams a host *implements*, rather than receives (#659). A host brings
    // its own `ObjectSource` — the addon reading a directory, a browser filling
    // one from a bucket — so it has to be able to name the trait, and
    // `fieldglass-wasm` depends on nothing else it could name it from.
    (
        "ObjectSource",
        Class::Engine,
        "the keyed-object seam `Session::open_store` takes; a host implements it \
         and never serializes one",
    ),
    (
        "ByteSource",
        Class::Engine,
        "the ranged seam `Session::open_source` takes, for the same reason",
    ),
    (
        "MemoryObjects",
        Class::Engine,
        "the `ObjectSource` a host that has already fetched everything wants; \
         built in Rust and handed to `Session::open_store`",
    ),
    (
        "PrefetchedObjects",
        Class::Engine,
        "the `ObjectSource` a host fills as it fetches (#1124), which names keys \
         it was never given; built in Rust and handed to `Session::open_store`",
    ),
    (
        "RangeOrigin",
        Class::Engine,
        "what `ObjectSource::range_origin` returns (#2398): the object, offset \
         and length a key's bytes are read from; built in Rust by the source \
         and said only in an error's words",
    ),
    (
        "ByteRange",
        Class::Engine,
        "the range an `ObjectSource` reads part of an object by (#1123); a host \
         implementing the seam names it in Rust, and a plan's ranges reach the \
         wire as `InnerChunkRef`'s offset and length",
    ),
    (
        "FieldglassError",
        Class::Engine,
        "what every method of both seams returns, so a host implementing one has \
         to be able to name it; `Error` is what a host *receives*",
    ),
    (
        "FieldglassErrorLocation",
        Class::Engine,
        "what `FieldglassError::at` takes and `location` returns, so a source \
         author who places an error has to be able to name it (#2034); the wire \
         form a host *receives* is `ErrorLocation`",
    ),
    // What a host names so it can depend on this crate alone (#574): the addon
    // dropped its direct `fieldglass-core` edge, and these are the pieces of
    // `core` it had been reaching for.
    (
        "GridGeometry",
        Class::Engine,
        "the grid `Georef::geometry` and `Source::geometry` carry; a host holds \
         one between calls and never serializes it — placement reaches the wire \
         as `Georef`",
    ),
    (
        "SpatialIndex",
        Class::Engine,
        "the cell-center index a lookup `GridGeometry` wraps; a host asks it which \
         way a curvilinear grid's rows run, in Rust",
    ),
    (
        "Format",
        Class::Engine,
        "which container a buffer holds, asked before a host picks a handle; a \
         host maps it to its own string",
    ),
    (
        "ProjectedPolylines",
        Class::Engine,
        "the pixel-space runs `render::overlay_polylines` returns; a host \
         converts them on its way out",
    ),
];

/// The planner types `fieldglass::fetchplan` re-exports from
/// `fieldglass-fetchplan`, classified the way [`FOREIGN_REEXPORTS`] classifies
/// `core`'s (#1081).
///
/// The `Wire` ones cross to a host as they are, so they owe what a DTO owes:
/// they are in the schema, round-trip from a document, and pass the source scan
/// against the planner's own files
/// ([`every_planner_wire_type_follows_the_rules`](fn@every_planner_wire_type_follows_the_rules)).
/// A wire entry's third column is not a reason but an exemption, and only one
/// rule can be exempted: `#[non_exhaustive]`, named by [`PLANNER_EXHAUSTIVE`].
const PLANNER_REEXPORTS: &[(&str, Class, &str)] = &[
    // What a host receives from a plan, and sends back to verify it.
    ("PlanItem", Class::Wire, ""),
    ("PlanRange", Class::Wire, ""),
    ("Address", Class::Wire, ""),
    ("Expectation", Class::Wire, ""),
    ("ParameterId", Class::Wire, ""),
    ("LevelSpec", Class::Wire, ""),
    ("Surface", Class::Wire, ""),
    // What a host sends to select, and the run discovery's input and output.
    ("Query", Class::Wire, ""),
    ("SourceSpec", Class::Wire, ""),
    ("Candidate", Class::Wire, ""),
    (
        "Wgrib2Idx",
        Class::Engine,
        "a parsed sidecar a host holds and asks; its items cross, it does not",
    ),
    (
        "EcmwfIndex",
        Class::Engine,
        "a parsed sidecar a host holds and asks; its items cross, it does not",
    ),
    (
        "Manifest",
        Class::Engine,
        "the trait both sidecars and the reference document implement",
    ),
    (
        "MessageManifest",
        Class::Engine,
        "the trait `select` is on; a host calls it, never sends it",
    ),
    (
        "ParameterResolver",
        Class::Engine,
        "the seam `TableResolver` implements, so a host can name it",
    ),
    (
        "NoResolver",
        Class::Engine,
        "the resolver that resolves nothing, for the purely syntactic path",
    ),
    (
        "FetchPlanError",
        Class::Engine,
        "what the planner fails with; a host receives it as `Error`, \
         `decode` or `invalid_option`",
    ),
    (
        "Mismatch",
        Class::Engine,
        "why fetched bytes are not what a plan promised; a host receives it as \
         `Error`, through `fetchplan::verify_envelope`",
    ),
    (
        "Dialect",
        Class::Engine,
        "which grammar a `FetchPlanError` names; reaches a host only as prose",
    ),
    // The chunk half (#687). No host binds it yet; #1081 binds the message half.
    (
        "KerchunkRefs",
        Class::Engine,
        "a parsed reference document; the chunk half, which no host binds yet",
    ),
    (
        "ArrayMetadata",
        Class::Engine,
        "an array's parsed metadata, read in Rust on the way to a chunk key",
    ),
    (
        "ArrayError",
        Class::Engine,
        "why array metadata did not read; reaches a host only as prose",
    ),
    (
        "ChunkGrid",
        Class::Engine,
        "chunk-grid arithmetic, used in Rust to spell a chunk key",
    ),
    (
        "ChunkKeyEncoding",
        Class::Engine,
        "how a chunk key is spelt, read in Rust",
    ),
];

/// Planner wire types exempt from `#[non_exhaustive]`, with the reason.
const PLANNER_EXHAUSTIVE: &[(&str, &str)] = &[(
    "ParameterId",
    "three octets, the identity GRIB2 gives a parameter (discipline, category, \
     number); it cannot grow, and `#[non_exhaustive]` would stop a caller \
     writing the triple it is",
)];

/// The planner's source files, for the source scan. Its types are declared
/// there, not here, so the scan reads them where they are.
const PLANNER_MODULES: &[(&str, &str)] = &[
    (
        "fetchplan/plan.rs",
        include_str!("../../fieldglass-fetchplan/src/plan.rs"),
    ),
    (
        "fetchplan/level.rs",
        include_str!("../../fieldglass-fetchplan/src/level.rs"),
    ),
    (
        "fetchplan/manifest.rs",
        include_str!("../../fieldglass-fetchplan/src/manifest.rs"),
    ),
    (
        "fetchplan/discovery.rs",
        include_str!("../../fieldglass-fetchplan/src/discovery.rs"),
    ),
];

// ---------------------------------------------------------------------------
// The compile-time half
// ---------------------------------------------------------------------------

/// A wire type is owned, comparable, and round-trips through serde.
///
/// Every bound here is one of ADR-0006's rules made into something the
/// compiler checks: `'static` rejects a lifetime, `Sized` and the absence of a
/// type parameter reject a generic, and `DeserializeOwned` rejects a type that
/// can only be borrowed out of its input.
fn is_wire_shaped<T>()
where
    T: serde::Serialize
        + serde::de::DeserializeOwned
        + std::fmt::Debug
        + Clone
        + PartialEq
        + Send
        + Sync
        + Sized
        + 'static,
{
}

/// Engine types are owned Rust vocabulary: cloneable and printable, but not
/// serialized.
fn is_engine_shaped<T>()
where
    T: std::fmt::Debug + Clone + Sized,
{
}

/// Every wire type satisfies the bounds, or this test does not compile.
///
/// Deliberately not a loop over a list of names: the point is that the
/// *compiler* checked each one, and a name in a list is checked by nothing.
#[test]
fn every_wire_type_is_owned_and_round_trips() {
    is_wire_shaped::<SourceFormat>();
    is_wire_shaped::<Dtype>();
    is_wire_shaped::<AxisUnits>();
    is_wire_shaped::<Affine>();
    is_wire_shaped::<Placement>();
    is_wire_shaped::<GridSupport>();
    is_wire_shaped::<SpectralTruncation>();
    is_wire_shaped::<Georef>();
    is_wire_shaped::<Values>();
    is_wire_shaped::<Stats>();
    is_wire_shaped::<Field>();
    is_wire_shaped::<DisplayField>();
    is_wire_shaped::<MessageInfo>();
    is_wire_shaped::<VectorMismatch>();
    is_wire_shaped::<GridAttachment>();
    is_wire_shaped::<SkippedCoordinates>();
    is_wire_shaped::<MessageGroup>();
    is_wire_shaped::<GroupDimension>();
    is_wire_shaped::<GroupDimensionKind>();
    is_wire_shaped::<GroupValue>();
    is_wire_shaped::<GroupCell>();
    is_wire_shaped::<GridField>();
    is_wire_shaped::<VectorPair>();
    is_wire_shaped::<LonLatVectors>();
    is_wire_shaped::<MessageListing>();
    is_wire_shaped::<ListedGrid>();
    is_wire_shaped::<CombineOpInfo>();
    is_wire_shaped::<Warped>();
    is_wire_shaped::<Probe>();
    is_wire_shaped::<FullDetail>();
    is_wire_shaped::<MessageProbe>();
    is_wire_shaped::<ValueOrigin>();
    is_wire_shaped::<ProbeMethod>();
    is_wire_shaped::<ProbeSource>();
    is_wire_shaped::<ProbeProvenance>();
    is_wire_shaped::<Isoline>();
    is_wire_shaped::<LonLatIsoline>();
    is_wire_shaped::<ColorRange>();
    is_wire_shaped::<RangeSource>();
    is_wire_shaped::<OutOfRange>();
    is_wire_shaped::<RangeRefusal>();
    is_wire_shaped::<RangeRefusalReason>();
    is_wire_shaped::<RangeEnd>();
    is_wire_shaped::<PaletteDefault>();
    is_wire_shaped::<PaletteReason>();
    is_wire_shaped::<PaletteSubject>();
    is_wire_shaped::<Error>();
    is_wire_shaped::<ErrorLocation>();
    is_wire_shaped::<Finding>();
    is_wire_shaped::<Rule>();
    is_wire_shaped::<Reference>();
    is_wire_shaped::<DecodeOptions>();
    is_wire_shaped::<DisplayDecodeOptions>();
    is_wire_shaped::<SliceRequest>();
    is_wire_shaped::<LineRequest>();
    is_wire_shaped::<Selection>();
    is_wire_shaped::<Pick>();
    is_wire_shaped::<MessageFilter>();
    is_wire_shaped::<KeyCondition>();
    is_wire_shaped::<WarpOptions>();
    is_wire_shaped::<PaletteOptions>();
    is_wire_shaped::<ContourOptions>();
    is_wire_shaped::<Raster>();
    is_wire_shaped::<RenderOptions>();
    is_wire_shaped::<Projection>();
    is_wire_shaped::<ProjectionPreset>();
    is_wire_shaped::<Orientation>();
    is_wire_shaped::<ComponentFrame>();
    is_wire_shaped::<FrameBasis>();
    is_wire_shaped::<CandidateOptions>();
    is_wire_shaped::<WindowRequest>();
    is_wire_shaped::<WindowPlan>();
    is_wire_shaped::<ChunkRef>();
    is_wire_shaped::<ShardIndexRef>();
    is_wire_shaped::<InnerChunkRef>();
    is_wire_shaped::<IndexLocation>();
    is_wire_shaped::<ReportMessage>();
    is_wire_shaped::<ReportTime>();
    is_wire_shaped::<ReportRefusal>();
    is_wire_shaped::<Report>();
    is_wire_shaped::<ReportEntry>();
    is_wire_shaped::<ReportValue>();
    is_wire_shaped::<ElementKey>();
    is_wire_shaped::<ElementKind>();
    is_wire_shaped::<ReportElement>();
    is_wire_shaped::<ReportElements>();
    is_wire_shaped::<SkippedReports>();
    is_wire_shaped::<FeatureType>();
    is_wire_shaped::<PointFeatures>();
    is_wire_shaped::<PointsRequest>();

    // The planner's (#1081), declared in `fieldglass-fetchplan`.
    is_wire_shaped::<PlanItem>();
    is_wire_shaped::<PlanRange>();
    is_wire_shaped::<Address>();
    is_wire_shaped::<Expectation>();
    is_wire_shaped::<ParameterId>();
    is_wire_shaped::<LevelSpec>();
    is_wire_shaped::<Surface>();
    is_wire_shaped::<Query>();
    is_wire_shaped::<SourceSpec>();
    is_wire_shaped::<Candidate>();

    is_engine_shaped::<ResolvedOptions>();
    is_engine_shaped::<ColormapChoice>();
    is_engine_shaped::<CsvFormat>();
    is_engine_shaped::<ReadB>();
    is_engine_shaped::<TargetKind>();
    is_engine_shaped::<WarpTarget>();
    is_engine_shaped::<Projected>();
    is_engine_shaped::<ResolvedVectorPair>();
    is_engine_shaped::<PixelProbe>();
}

/// Every option type a host builds can be built from **outside** this crate,
/// and its fields assigned afterwards.
///
/// `#[non_exhaustive]` blocks struct-literal syntax downstream, so a type with
/// no constructor leaves a caller only `Default::default()` followed by field
/// assignment — the pattern `clippy::field_reassign_with_default` exists to
/// discourage. This test is that rule's proof: it is an integration test, so it
/// *is* a downstream crate, and it does not compile if a constructor is
/// missing.
#[test]
fn every_option_type_is_constructible_from_outside_the_crate() {
    let decode = DecodeOptions::new(Dtype::F32);
    assert_eq!(decode.dtype, Dtype::F32);
    assert_eq!(
        DecodeOptions::default().with_dtype(Dtype::F64).dtype,
        Dtype::F64
    );
    let display = DisplayDecodeOptions::new(1).with_dtype(Dtype::F32);
    assert_eq!((display.reduction, display.dtype), (1, Dtype::F32));
    assert_eq!(
        DisplayDecodeOptions::default().with_reduction(2).reduction,
        2
    );

    let vectors = VectorOptions::new()
        .with_spacing(4)
        .with_component_frame(ComponentFrame::GridRelative)
        .with_reference_speed(30.0);
    assert_eq!(vectors.spacing, Some(4));
    assert!(vectors.component_frame.is_grid_relative());
    assert_eq!(vectors.reference_speed, Some(30.0));
    assert_eq!(
        VectorOptions::new().component_frame,
        ComponentFrame::EarthRelative
    );

    // The pair arrows are drawn from (#2201), built and read from outside.
    let slice = SliceRequest::new(2, 1, 2, Selection::new().with_index("time", 1));
    let pair = VectorPair::new(GridField::message(0), GridField::slice(slice.clone()))
        .with_over(GridField::message(3))
        .with_spacing(4)
        .with_component_frame(ComponentFrame::GridRelative);
    assert_eq!(pair.u(), &GridField::message(0));
    assert_eq!(pair.v(), &GridField::slice(slice));
    assert_eq!(pair.over(), Some(&GridField::message(3)));
    assert_eq!(pair.spacing(), Some(4));
    assert_eq!(pair.component_frame(), Some(ComponentFrame::GridRelative));

    // Create, set, call (#1075): every choice is typed, and every field has a
    // chainable setter, so no option is built from a bool or a string.
    let warp = WarpOptions::new(Resampling::Nearest).with_bounds([-10.0, 10.0, -20.0, 20.0]);
    assert_eq!(warp.resampling, Resampling::Nearest);
    assert_eq!(warp.bounds, Some([-10.0, 10.0, -20.0, 20.0]));
    assert_eq!(WarpOptions::default().resampling, Resampling::Bilinear);

    let palette = PaletteOptions::default()
        .with_colormap(ColormapChoice::Named("viridis".into()))
        .with_scale(ScaleMode::Log10)
        .with_reversed(true)
        .with_min(1.0)
        .with_max(1000.0);
    assert_eq!(palette.scale, ScaleMode::Log10);
    assert!(palette.reversed);
    assert_eq!((palette.min, palette.max), (Some(1.0), Some(1000.0)));

    let subject = PaletteSubject::default()
        .with_units("degree".into())
        .with_standard_name("wind_from_direction".into())
        .with_parameter("Wind direction".into())
        .with_long_name("Wind direction".into())
        .with_valid_range([-180.0, 180.0])
        .with_cell_methods("time: mean".into())
        .with_combine_op("a_minus_b".into());
    assert_eq!(subject.combine_op.as_deref(), Some("a_minus_b"));
    assert_eq!(subject.long_name.as_deref(), Some("Wind direction"));
    assert_eq!(subject.valid_range, Some([-180.0, 180.0]));
    assert_eq!(subject.cell_methods.as_deref(), Some("time: mean"));

    let contours = ContourOptions::default()
        .with_min(1.0)
        .with_scale(ScaleMode::Log10);
    assert_eq!(contours.min, Some(1.0));
    assert_eq!(contours.max, None);

    let render = RenderOptions::new(Projection::PolarStereographic, Resampling::Bilinear)
        .with_colormap(ColormapChoice::Table(vec![0; 768]))
        .with_projection_preset(ProjectionPreset::South)
        .with_orientation(Orientation::Flipped)
        .with_scale_mode(ScaleMode::Log10);
    assert_eq!(render.projection, Projection::PolarStereographic);
    assert_eq!(render.projection_preset, Some(ProjectionPreset::South));
    assert!(render.orientation.is_flipped());

    let at = CandidateOptions::new(1_788_500_000).with_step_hours(6);
    assert_eq!(at.now_unix_secs, 1_788_500_000);
    assert_eq!(at.step_hours, 6);

    let mut window = WindowRequest::new(0, 1, 2, [0.0, 10.0, 350.0, 370.0], Selection::new());
    window.selection = window.selection.with_index("time", 4);
    assert_eq!(window.bounds[3], 370.0);

    // A selection (#1075): built by name, or from one index per axis.
    let at = Selection::new()
        .with_index("time", 4)
        .with(String::from("level"), Pick::Value(500.0));
    assert_eq!(at.get("level"), Some(Pick::Value(500.0)));
    let dims: Vec<DimensionInfo> = serde_json::from_str(
        r#"[{"name":"time","length":5},{"name":"y","length":2},{"name":"x","length":2}]"#,
    )
    .unwrap();
    assert_eq!(
        Selection::from_indices(&dims, &[1, 2], &[4, 0, 0]).unwrap(),
        Selection::new().with_index("time", 4)
    );
    let slice = SliceRequest::new(0, 1, 2, at.clone());
    let line = LineRequest::new(0, 0, at);
    assert_eq!(slice.selection.len(), line.selection.len());

    let mut query = Query::abbreviation("TMP").at_level_text("2 m above ground");
    query.unqualified = true;
    assert_eq!(query.abbreviation.as_deref(), Some("TMP"));

    // A view (#2149): each kind of source and selection has a constructor,
    // and an identity is built from a fingerprint.
    let fingerprint: MessageFingerprint =
        serde_json::from_str(MESSAGE_FINGERPRINT_GRIB2_JSON).unwrap();
    let identity = MessageIdentity::from(&fingerprint);
    assert!(identity.matches(&fingerprint));
    let mut view = ViewSpec::new(
        ViewSource::file("./t.grib2"),
        ViewSelection::message(0, identity),
    );
    assert_eq!(view.source.as_ref().map(ViewSource::uri), Some("./t.grib2"));
    view.compare = None;
    assert_eq!(ViewSource::store("s.zarr").uri(), "s.zarr");
    let slice = ViewSelection::variable("t", "lat", "lon", BTreeMap::new());
    assert!(matches!(slice, ViewSelection::Variable { ref variable, .. } if variable == "t"));
}

/// Every wire type survives a JSON round trip unchanged, from a document
/// written out here rather than from a value built in Rust.
///
/// Two reasons for the direction. The output DTOs are `#[non_exhaustive]` and
/// a host only ever *reads* them, so this test — a downstream crate — cannot
/// construct one, which is the rule working as intended. And starting from the
/// document is what pins the field names: a `rename_all` that moved, or a
/// field renamed in Rust, fails here, where a value built in Rust and compared
/// with itself would not notice.
#[test]
fn every_wire_type_round_trips_through_json() {
    fn round_trip<T>(name: &str, document: &str)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let wanted: serde_json::Value =
            serde_json::from_str(document).expect("the document is JSON");
        let value: T = serde_json::from_str(document)
            .unwrap_or_else(|e| panic!("{name} does not read {document}: {e}"));
        let written = serde_json::to_value(&value).expect("serializes");
        assert_eq!(written, wanted, "{name}: serializing changed the document");
        let back: T = serde_json::from_value(written).expect("re-reads");
        assert_eq!(back, value, "{name}: the round trip changed the value");
    }

    round_trip::<SourceFormat>("SourceFormat", r#""grib2""#);
    round_trip::<Dtype>("Dtype", r#""auto""#);
    round_trip::<AxisUnits>("AxisUnits", r#""metres""#);
    // A Gaussian grid's affine: present, with a row step it cannot state.
    round_trip::<Affine>(
        "Affine",
        r#"{"x0":0.0,"y0":87.8638,"dx":2.8125,"dy":null,"units":"degrees"}"#,
    );
    round_trip::<Placement>("Placement", r#""predefined_unresolved""#);
    round_trip::<GridSupport>(
        "GridSupport",
        r#"{"contours":true,"vectors":true,"longCsv":true,"zonalMean":false,"bilinear":true,"sourceView":true}"#,
    );
    round_trip::<Identification>("Identification", r#"{"edition":"grib1","p1Octet":null}"#);
    round_trip::<Identification>(
        "Identification",
        r#"{"edition":"grib2","discipline":"Meteorological products","productionStatus":"Operational products","dataType":"Analysis and forecast products"}"#,
    );
    round_trip::<MessageFingerprint>("MessageFingerprint", MESSAGE_FINGERPRINT_GRIB1_JSON);
    round_trip::<MessageFingerprint>("MessageFingerprint", MESSAGE_FINGERPRINT_GRIB2_JSON);
    round_trip::<SurfaceCodes>(
        "SurfaceCodes",
        r#"{"surfaceType":100,"scaleFactor":0,"scaledValue":50000}"#,
    );
    round_trip::<LevelCoordinate>("LevelCoordinate", r#"{"kind":"ground"}"#);
    round_trip::<LevelCoordinate>("LevelCoordinate", r#"{"kind":"mean_sea_level"}"#);
    round_trip::<LevelCoordinate>(
        "LevelCoordinate",
        r#"{"kind":"pressure","pascals":85000.0}"#,
    );
    round_trip::<LevelCoordinate>(
        "LevelCoordinate",
        r#"{"kind":"height_above_ground","meters":10.0}"#,
    );
    round_trip::<LevelCoordinate>(
        "LevelCoordinate",
        r#"{"kind":"other","levelType":113,"value":320.0}"#,
    );
    round_trip::<StatisticalStep>(
        "StatisticalStep",
        r#"{"process":0,"lengthUnit":2,"length":30,"incrementType":1,"incrementUnit":1,"increment":6}"#,
    );
    round_trip::<SpectralTruncation>(
        "SpectralTruncation",
        r#"{"declared":7999,"truncatedTo":359}"#,
    );
    round_trip::<Values>("Values", r#"{"dtype":"f32","data":[1.0,2.0]}"#);
    round_trip::<Stats>("Stats", r#"{"min":1.0,"max":2.0,"validCount":2}"#);
    round_trip::<Probe>(
        "Probe",
        r#"{"lat":1.0,"lon":2.0,"i":3.5,"j":4.5,"value":null,"provenance":{"method":"nearest","cell":[4,4],"sources":[{"origin":{"kind":"decoded"},"masked":true}]}}"#,
    );
    round_trip::<ValueOrigin>(
        "ValueOrigin",
        r#"{"kind":"synthesized","truncation":359,"declared":7999}"#,
    );
    round_trip::<ProbeMethod>("ProbeMethod", r#""nearest""#);
    round_trip::<ProbeSource>(
        "ProbeSource",
        r#"{"origin":{"kind":"resampled"},"masked":false}"#,
    );
    round_trip::<ProbeProvenance>(
        "ProbeProvenance",
        r#"{"method":"nearest","cell":null,"sources":[]}"#,
    );
    round_trip::<FullDetail>(
        "FullDetail",
        r#"{"value":318.4,"truncation":{"declared":7999,"truncatedTo":359}}"#,
    );
    round_trip::<MessageProbe>(
        "MessageProbe",
        r#"{"lat":45.5,"lon":120.0,"i":240.0,"j":89.0,"value":325.6,"fullDetail":{"value":318.4,"truncation":{"declared":7999,"truncatedTo":359}},"provenance":{"method":"nearest","cell":[240,89],"sources":[{"origin":{"kind":"combined"},"masked":false},{"origin":{"kind":"decoded"},"masked":false}]}}"#,
    );
    round_trip::<Isoline>("Isoline", r#"{"value":1.0,"segments":[[0.0,1.0,2.0,3.0]]}"#);
    round_trip::<LonLatIsoline>(
        "LonLatIsoline",
        r#"{"value":1.0,"segments":[[179.5,10.0,180.0,10.25]]}"#,
    );
    round_trip::<Warped>(
        "Warped",
        r#"{"values":[1.0],"mask":[1],"width":1,"height":1,"bounds":[-1.0,1.0,-2.0,2.0]}"#,
    );
    round_trip::<Raster>(
        "Raster",
        r#"{"rgba":[1,2,3,4],"width":1,"height":1,"range":{"usedMin":1.5,"usedMax":9.0,"rangeSource":"manual_min","center":null,"outOfRange":"clamp","below":3,"above":0,"present":40,"total":64}}"#,
    );
    round_trip::<ColorRange>(
        "ColorRange",
        r#"{"usedMin":1.5,"usedMax":9.0,"rangeSource":"manual_min","center":null,"outOfRange":"clamp","below":3,"above":0,"present":40,"total":64}"#,
    );
    // An empty field with an automatic range: no range, and not an error.
    round_trip::<ColorRange>(
        "ColorRange",
        r#"{"usedMin":null,"usedMax":null,"rangeSource":"auto","center":null,"outOfRange":"clamp","below":0,"above":0,"present":0,"total":4}"#,
    );
    round_trip::<RangeSource>("RangeSource", r#""manual_max""#);
    round_trip::<OutOfRange>("OutOfRange", r#""clamp""#);
    round_trip::<RangeRefusal>(
        "RangeRefusal",
        r#"{"reason":"inverted","end":"min","given":100000.0,"fieldMin":53502.3,"fieldMax":99919.6}"#,
    );
    round_trip::<RangeRefusalReason>("RangeRefusalReason", r#""log10_not_positive""#);
    round_trip::<RangeEnd>("RangeEnd", r#""both""#);
    round_trip::<Error>("Error", r#"{"code":"no_such_message","index":1,"count":0}"#);
    round_trip::<Error>(
        "Error",
        r#"{"code":"decode","detail":"x","location":{"messageIndex":1,"fieldInMessage":2,"byteOffset":2154,"section":7,"template":"5.0","variable":null},"rule":null}"#,
    );
    round_trip::<Error>(
        "Error",
        r#"{"code":"decode","detail":"x","location":{"messageIndex":0,"fieldInMessage":null,"byteOffset":176,"section":6,"template":null,"variable":null},"rule":"grib2.bitmap.length"}"#,
    );
    round_trip::<Error>(
        "Error",
        r#"{"code":"not_fetched","keys":["t/c/0/0"],"location":{"messageIndex":null,"fieldInMessage":null,"byteOffset":null,"section":null,"template":null,"variable":"t"}}"#,
    );
    round_trip::<ErrorLocation>(
        "ErrorLocation",
        r#"{"messageIndex":null,"fieldInMessage":null,"byteOffset":null,"section":null,"template":null,"variable":null}"#,
    );
    round_trip::<Finding>(
        "Finding",
        r#"{"rule":"tiff.predictor","severity":"repaired","action":"ignored","location":{"messageIndex":2,"fieldInMessage":null,"byteOffset":1234,"section":null,"template":null,"variable":null},"byteLength":12,"object":"tag 317","found":"2","expected":"1","used":"1","unlisted":3,"message":"m"}"#,
    );
    round_trip::<Rule>(
        "Rule",
        r#"{"id":"tiff.ifd.chain","title":"t","references":[]}"#,
    );
    round_trip::<Reference>(
        "Reference",
        r#"{"label":"l","edition":"e","url":"https://example.org/"}"#,
    );
    round_trip::<Error>(
        "Error",
        r#"{"code":"invalid_option","detail":"x","rangeRefusal":{"reason":"inverted","end":"min","given":100000.0,"fieldMin":53502.3,"fieldMax":99919.6}}"#,
    );
    round_trip::<Error>(
        "Error",
        r#"{"code":"invalid_option","detail":"x","rangeRefusal":null}"#,
    );
    round_trip::<Error>(
        "Error",
        r#"{"code":"invalid_view","detail":"x","newerVersion":3,"newerWriter":null}"#,
    );
    round_trip::<Error>(
        "Error",
        r#"{"code":"invalid_view","detail":"x","newerVersion":null,"newerWriter":"0.8.0"}"#,
    );
    // A view (#1528): the two committed documents state every group, and
    // each group and tagged variant is stated alone as well.
    round_trip::<ViewSpec>(
        "ViewSpec",
        include_str!("fixtures/views/message.fgview.json"),
    );
    round_trip::<ViewSpec>(
        "ViewSpec",
        include_str!("fixtures/views/variable.fgview.json"),
    );
    round_trip::<ViewSource>("ViewSource", r#"{"kind":"file","uri":"t.nc"}"#);
    round_trip::<ViewSource>("ViewSource", r#"{"kind":"store","uri":"file:///s.zarr"}"#);
    round_trip::<ViewSelection>(
        "ViewSelection",
        r#"{"kind":"message","index":2,"identity":{"edition":"grib1","parameter":11}}"#,
    );
    round_trip::<ViewSelection>(
        "ViewSelection",
        r#"{"kind":"variable","variable":"t","y":"lat","x":"lon","indices":{"lat":0,"time":2}}"#,
    );
    // An identity keeps the fields a fingerprint of its edition has, each
    // left out field left out, and a whole fingerprint as it is.
    round_trip::<MessageIdentity>("MessageIdentity", r#"{"edition":"grib1","parameter":11}"#);
    round_trip::<MessageIdentity>("MessageIdentity", MESSAGE_FINGERPRINT_GRIB2_JSON);
    round_trip::<ViewColormap>("ViewColormap", r#"{"name":"viridis","reverse":false}"#);
    round_trip::<ViewMode>("ViewMode", r#""auto""#);
    round_trip::<ViewMode>("ViewMode", r#""manual""#);
    round_trip::<ViewRange>("ViewRange", r#"{"mode":"manual","min":1.0,"max":null}"#);
    round_trip::<ViewProjection>(
        "ViewProjection",
        r#"{"target":"orthographic","preset":null,"centerLat":45.0,"centerLon":10.0,"resampling":"nearest","orientation":"north_up"}"#,
    );
    round_trip::<ViewCamera>(
        "ViewCamera",
        r#"{"mode":"manual","latMin":-10.0,"latMax":10.0,"lonMin":170.0,"lonMax":190.0}"#,
    );
    round_trip::<ViewLayer>(
        "ViewLayer",
        r##"{"on":true,"color":"#000000","width":1.0}"##,
    );
    round_trip::<ViewContours>(
        "ViewContours",
        r#"{"on":true,"color":null,"width":0.8,"interval":null,"only":true}"#,
    );
    round_trip::<ViewArrows>(
        "ViewArrows",
        r##"{"on":true,"u":{"kind":"message","index":0,"identity":{"edition":"grib2"}},"v":{"kind":"message","index":1,"identity":{"edition":"grib2"}},"picked":true,"spacing":24.0,"color":"#ffffff","width":1.0}"##,
    );
    round_trip::<ViewOverlays>(
        "ViewOverlays",
        r#"{"layers":{"coastlines":{"on":true,"color":null,"width":null}},"graticuleSpacing":null,"contours":null,"arrows":null}"#,
    );
    round_trip::<ViewCompare>("ViewCompare", r#"{"op":"ratio","fieldB":null}"#);
    round_trip::<ViewAnimation>(
        "ViewAnimation",
        r#"{"dim":"time","speed":0.5,"loop":false}"#,
    );
    round_trip::<ViewPlots>(
        "ViewPlots",
        r#"{"zonal":false,"line":true,"lineAxis":"level"}"#,
    );
    round_trip::<DecodeOptions>("DecodeOptions", r#"{"dtype":"f64"}"#);
    round_trip::<DisplayDecodeOptions>("DisplayDecodeOptions", r#"{"reduction":1,"dtype":"auto"}"#);
    round_trip::<SliceRequest>(
        "SliceRequest",
        r#"{"variable":1,"yDim":2,"xDim":3,"selection":{"time":{"index":4}}}"#,
    );
    round_trip::<LineRequest>(
        "LineRequest",
        r#"{"variable":1,"alongDim":2,"selection":{"level":{"value":500.0},"time":{"index":4}}}"#,
    );
    round_trip::<Selection>(
        "Selection",
        r#"{"level":{"value":500.0},"time":{"index":4}}"#,
    );
    round_trip::<Pick>("Pick", r#"{"index":4}"#);
    round_trip::<MessageFilter>(
        "MessageFilter",
        r#"{"abbreviation":{"oneOf":["2t","10u"]},"typeOfLevel":null,"level":{"noneOf":["850"]},"step":{"oneOf":["6"]}}"#,
    );
    round_trip::<KeyCondition>("KeyCondition", r#"{"noneOf":["missing"]}"#);
    round_trip::<WarpOptions>(
        "WarpOptions",
        r#"{"resampling":"nearest","bounds":null,"width":512,"height":384}"#,
    );
    round_trip::<ContourOptions>(
        "ContourOptions",
        r#"{"min":1.0,"max":null,"center":null,"scale":"log10"}"#,
    );
    round_trip::<PaletteSubject>(
        "PaletteSubject",
        r#"{"units":"degree","standardName":"wind_from_direction","parameter":null,"longName":null,"validRange":[-180.0,180.0],"fingerprint":null,"cellMethods":"time: mean","combineOp":null}"#,
    );
    round_trip::<PaletteDefault>(
        "PaletteDefault",
        r#"{"colormap":"balance","reason":"difference","rangeMin":null,"rangeMax":null,"rangeCenter":0.0,"note":"diverging, centered on 0: difference"}"#,
    );
    round_trip::<PaletteReason>("PaletteReason", r#""direction""#);
    round_trip::<PaletteOptions>(
        "PaletteOptions",
        r#"{"colormap":"viridis","colormapTable":null,"reversed":false,"min":null,"max":null,"center":0.0,"scale":"linear"}"#,
    );
    // The three the extension's declarations are generated from (#574). Their
    // documents are long, which is the point: every field name is pinned here.
    round_trip::<Georef>("Georef", GEOREF_JSON);
    // `GEOREF` stands in for the nested document, so the one `Georef` spelling
    // above is the only place its field names are written out.
    round_trip::<Field>("Field", &FIELD_JSON.replace("GEOREF", GEOREF_JSON));
    round_trip::<DisplayField>(
        "DisplayField",
        &DISPLAY_FIELD_JSON.replace("GEOREF", GEOREF_JSON),
    );
    round_trip::<Line>("Line", LINE_JSON);
    round_trip::<Line>("Line", LINE_WITH_GAPS_JSON);
    round_trip::<MessageInfo>(
        "MessageInfo",
        &MESSAGE_INFO_JSON
            .replace("GEOREF", GEOREF_JSON)
            .replace("UNSTRUCTURED", UNSTRUCTURED_GRID_JSON)
            .replace("FINGERPRINT", MESSAGE_FINGERPRINT_GRIB2_JSON),
    );
    round_trip::<ListedGrid>("ListedGrid", LISTED_GRID_JSON);
    round_trip::<UnstructuredGridInfo>("UnstructuredGridInfo", UNSTRUCTURED_GRID_JSON);
    let skipped_coordinates = format!(
        r#"{{"message":2,"grid":{},"reason":"the coordinates are for grid 47, reference 3"}}"#,
        UNSTRUCTURED_GRID_JSON
    );
    round_trip::<SkippedCoordinates>("SkippedCoordinates", &skipped_coordinates);
    round_trip::<GridAttachment>(
        "GridAttachment",
        &format!(r#"{{"skipped":[{skipped_coordinates}],"skippedCount":1}}"#),
    );
    // The same message as a listing (#811): every `MessageInfo` key, its grid
    // without `geometry` and `pointsPerRow`.
    round_trip::<MessageListing>(
        "MessageListing",
        &MESSAGE_INFO_JSON
            .replace("GEOREF", LISTED_GRID_JSON)
            .replace("UNSTRUCTURED", UNSTRUCTURED_GRID_JSON)
            .replace("FINGERPRINT", MESSAGE_FINGERPRINT_GRIB2_JSON),
    );
    round_trip::<CombineOpInfo>("CombineOpInfo", r#"{"value":"a_minus_b","label":"A − B"}"#);
    round_trip::<Addressing>("Addressing", r#""variables""#);
    round_trip::<DimensionInfo>("DimensionInfo", r#"{"name":"time","length":12}"#);
    round_trip::<VariableInfo>(
        "VariableInfo",
        r#"{"index":0,"name":"/g/sst","dims":[{"name":"lat","length":2}],"dtype":"float","readsAs":"float","wholeNumbers":false,"units":"K","standardName":"sea_surface_temperature","longName":null,"validRange":[-2.0,40.0],"cellMethods":"time: mean","detectedYDim":0,"detectedXDim":1,"defaultYDim":0,"defaultXDim":1,"detectedTimeDim":null,"attributesNotRead":"attribute `long_name` not read: the file's record of the text is damaged","placedByName":null,"notPlaced":null,"coordinatesNotWritten":null,"notesNotRead":null,"unreadable":{"reason":"unsupported: Zarr numcodecs id \"bz2\" is not decoded","cause":{"code":"unsupported_codec","codec":"bz2"},"trackingIssue":null}}"#,
    );
    round_trip::<VectorOptions>(
        "VectorOptions",
        r#"{"spacing":6,"componentFrame":"grid_relative","referenceSpeed":25.0}"#,
    );
    round_trip::<AxisValues>(
        "AxisValues",
        r#"{"dimension":"time","length":3,"coordinates":[0.0,6.0,12.0],"units":"hours since 2020-01-01","calendar":"noleap","vertical":null,"notDated":null,"calendarNotDated":null,"dates":["2020-01-01T00:00:00","2020-01-01T06:00:00","2020-01-01T12:00:00"],"coordinatesWithGaps":null}"#,
    );
    round_trip::<AxisValues>(
        "AxisValues",
        r#"{"dimension":"time","length":3,"coordinates":null,"units":null,"calendar":null,"vertical":null,"notDated":null,"calendarNotDated":null,"dates":null,"coordinatesWithGaps":{"values":[0.0,6.0,0.0],"mask":[1,1,0],"units":"hours since 2000-01-01","calendar":"noleap","vertical":null,"notDated":null,"calendarNotDated":null,"dates":["2000-01-01T00:00:00","2000-01-01T06:00:00",""]}}"#,
    );
    round_trip::<Vertical>(
        "Vertical",
        r#"{"positive":"down","logPressure":true,"pascals":true}"#,
    );
    round_trip::<Positive>("Positive", r#""up""#);
    round_trip::<VectorPairing>("VectorPairing", r#""not_a_pair""#);
    // A field is a message index or a slice (#2201), each in its own form.
    round_trip::<GridField>("GridField", "7");
    round_trip::<GridField>(
        "GridField",
        r#"{"variable":1,"yDim":1,"xDim":2,"selection":{"time":{"index":3}}}"#,
    );
    round_trip::<VectorPair>(
        "VectorPair",
        r#"{"u":0,"v":{"variable":1,"yDim":0,"xDim":1,"selection":{}},"over":2,"spacing":4,"componentFrame":"grid_relative"}"#,
    );
    round_trip::<LonLatVectors>(
        "LonLatVectors",
        r#"{"arrows":[[-97.0,40.0,3.0,-4.0]],"componentFrame":"grid_relative","frameBasis":"convention","frameNote":"WRF writes its winds along the model grid.","pairing":"recognized"}"#,
    );
    round_trip::<VectorMismatch>(
        "VectorMismatch",
        r#"{"level":["10 m above ground","850 hPa"],"time":null,"run":["2012-03-02T06:00:00Z","2012-03-02T12:00:00Z"],"ensemble":["1","7"],"derivedForecast":["the unweighted mean of all members","member 7"]}"#,
    );
    round_trip::<MessageGroup>(
        "MessageGroup",
        r#"{"id":"7355be9cf063d9c0","label":"Temperature · Isobaric surface (Pa)","parameter":"Temperature","abbreviation":"TMP","units":"K","levelType":"Isobaric surface (Pa)","displayLevelType":"Isobaric surface (hPa)","dimensions":[{"kind":"level","values":[{"label":"1000 hPa","number":1000.0,"time":null},{"label":"850 hPa","number":850.0,"time":null}]}],"fixed":[{"kind":"reference_time","values":[{"label":"2026-12-16 00:00 UTC","number":null,"time":"2026-12-16T00:00:00Z"}]},{"kind":"forecast","values":[{"label":"+24h","number":24.0,"time":null}]}],"cells":[{"message":0,"at":[0],"validTime":"2026-12-17T00:00:00Z"},{"message":1,"at":[1],"validTime":"2026-12-17T00:00:00Z"}],"notGrouped":null}"#,
    );
    round_trip::<GroupDimension>(
        "GroupDimension",
        r#"{"kind":"member","values":[{"label":"member 1","number":1.0,"time":null}]}"#,
    );
    // Every variant, because the tag spelling is per variant.
    round_trip::<GroupDimensionKind>("GroupDimensionKind", r#""member""#);
    round_trip::<GroupDimensionKind>("GroupDimensionKind", r#""reference_time""#);
    round_trip::<GroupDimensionKind>("GroupDimensionKind", r#""forecast""#);
    round_trip::<GroupDimensionKind>("GroupDimensionKind", r#""level""#);
    round_trip::<GroupValue>(
        "GroupValue",
        r#"{"label":"18–24h accum","number":24.0,"time":null}"#,
    );
    round_trip::<GroupCell>(
        "GroupCell",
        r#"{"message":7,"at":[1,0,4],"validTime":null}"#,
    );
    round_trip::<LeftOutArray>(
        "LeftOutArray",
        r#"{"name":"PRODUCT/sst","reason":"unsupported: Zarr dtype \"<f2\"","cause":{"code":"unsupported_dtype","dtype":"<f2"},"trackingIssue":null}"#,
    );
    round_trip::<LeftOutArray>(
        "LeftOutArray",
        r#"{"name":"sst","reason":"not read","cause":{"code":"rectilinear_chunks"},"trackingIssue":2074}"#,
    );
    // Every variant, because the tag spelling is per variant (#1129).
    round_trip::<LeftOutCause>(
        "LeftOutCause",
        r#"{"code":"unsupported_dtype","dtype":"compound"}"#,
    );
    round_trip::<LeftOutCause>("LeftOutCause", r#"{"code":"text"}"#);
    round_trip::<LeftOutCause>(
        "LeftOutCause",
        r#"{"code":"dimension_clash","dimension":"x","length":360,"other":"tas","otherLength":720}"#,
    );
    round_trip::<LeftOutCause>("LeftOutCause", r#"{"code":"imagery","kind":"RGB"}"#);
    round_trip::<LeftOutCause>(
        "LeftOutCause",
        r#"{"code":"grid_coordinate","axis":"latitude","of":"tas"}"#,
    );
    round_trip::<LeftOutCause>("LeftOutCause", r#"{"code":"rectilinear_chunks"}"#);
    round_trip::<LeftOutCause>("LeftOutCause", r#"{"code":"virtual_dataset"}"#);
    round_trip::<LeftOutCause>("LeftOutCause", r#"{"code":"external_storage"}"#);
    round_trip::<LeftOutCause>("LeftOutCause", r#"{"code":"unsupported"}"#);
    round_trip::<LeftOutCause>("LeftOutCause", r#"{"code":"unreadable_metadata"}"#);
    round_trip::<LeftOutCause>(
        "LeftOutCause",
        r#"{"code":"unreadable_document","document":"zarr.json"}"#,
    );
    round_trip::<CoordinateAxis>("CoordinateAxis", r#""longitude""#);
    round_trip::<LeftOutCause>("LeftOutCause", r#"{"code":"too_few_dimensions","rank":1}"#);
    round_trip::<LeftOutCause>("LeftOutCause", r#"{"code":"coordinate"}"#);
    round_trip::<LeftOutCause>(
        "LeftOutCause",
        r#"{"code":"unsupported_codec","codec":"bz2"}"#,
    );
    round_trip::<Unreadable>(
        "Unreadable",
        r#"{"reason":"unsupported: HDF5 filter id 6 is not supported","cause":{"code":"unsupported_codec","codec":"scaleoffset"},"trackingIssue":null}"#,
    );
    round_trip::<RenderOptions>("RenderOptions", RENDER_OPTIONS_JSON);
    round_trip::<Projection>("Projection", r#""polar_stereographic""#);
    round_trip::<ProjectionPreset>("ProjectionPreset", r#""south_pole""#);
    round_trip::<Orientation>("Orientation", r#""flipped""#);
    round_trip::<ComponentFrame>("ComponentFrame", r#""grid_relative""#);
    round_trip::<FrameBasis>("FrameBasis", r#""convention""#);
    round_trip::<CandidateOptions>(
        "CandidateOptions",
        r#"{"nowUnixSecs":1788500000,"stepHours":6}"#,
    );
    // The window planner's (#1083): a plan over a store, and one over a file
    // read by range, whose `chunks` is null.
    round_trip::<WindowRequest>(
        "WindowRequest",
        r#"{"variable":0,"yDim":1,"xDim":2,"bounds":[55.0,75.0,-75.0,75.0],"selection":{"time":{"index":2}}}"#,
    );
    round_trip::<ChunkRef>(
        "ChunkRef",
        r#"{"array":"t2m","key":"t2m/c/2/0/2","index":[2,0,2]}"#,
    );
    round_trip::<WindowPlan>(
        "WindowPlan",
        r#"{"rows":[0,2],"columns":[[10,12],[0,3]],"ni":5,"nj":2,"chunks":[{"array":"t2m","key":"t2m/2.0.0","index":[2,0,0]}],"shardIndexes":null,"innerChunks":null}"#,
    );
    round_trip::<WindowPlan>(
        "WindowPlan",
        r#"{"rows":[1,3],"columns":[[1,4]],"ni":3,"nj":2,"chunks":null,"shardIndexes":null,"innerChunks":null}"#,
    );
    // A sharded variable (#1123): the indexes in hand, so the inner chunks
    // too; and before them, the inner chunks `null`.
    round_trip::<WindowPlan>(
        "WindowPlan",
        r#"{"rows":[1,4],"columns":[[4,8]],"ni":4,"nj":3,"chunks":[{"array":"t2m","key":"t2m/c/1/0/0","index":[1,0,0]}],"shardIndexes":[{"array":"t2m","key":"t2m/c/1/0/0","index":[1,0,0],"location":"end","length":100}],"innerChunks":[{"array":"t2m","key":"t2m/c/1/0/0","index":[1,0,0],"inner":[0,0,1],"offset":61,"length":51}]}"#,
    );
    round_trip::<WindowPlan>(
        "WindowPlan",
        r#"{"rows":[1,4],"columns":[[4,8]],"ni":4,"nj":3,"chunks":[{"array":"t2m","key":"t2m/c/1/0/0","index":[1,0,0]}],"shardIndexes":[{"array":"t2m","key":"t2m/c/1/0/0","index":[1,0,0],"location":"start","length":100}],"innerChunks":null}"#,
    );
    round_trip::<ShardIndexRef>(
        "ShardIndexRef",
        r#"{"array":"t2m","key":"t2m/c/0/0/0","index":[0,0,0],"location":"end","length":100}"#,
    );
    round_trip::<InnerChunkRef>(
        "InnerChunkRef",
        r#"{"array":"t2m","key":"t2m/c/0/0/0","index":[0,0,0],"inner":[0,1,0],"offset":0,"length":0}"#,
    );
    round_trip::<IndexLocation>("IndexLocation", r#""start""#);
    round_trip::<IndexLocation>("IndexLocation", r#""end""#);
    // BUFR's (#1997): every variant of each tagged enum, and an edition 3
    // time beside an edition 4 one.
    round_trip::<Addressing>("Addressing", r#""features""#);
    round_trip::<SourceFormat>("SourceFormat", r#""bufr""#);
    round_trip::<ReportTime>(
        "ReportTime",
        r#"{"year":2026,"yearOfCentury":null,"month":12,"day":11,"hour":0,"minute":0,"second":0}"#,
    );
    round_trip::<ReportTime>(
        "ReportTime",
        r#"{"year":null,"yearOfCentury":26,"month":12,"day":11,"hour":6,"minute":30,"second":null}"#,
    );
    let refusal = r#"{"error":{"code":"unsupported","detail":"element 0 63 250 is in no table","location":{"byteOffset":null,"fieldInMessage":null,"messageIndex":0,"section":null,"template":null,"variable":null},"rule":null},"descriptor":63250}"#;
    round_trip::<ReportRefusal>("ReportRefusal", refusal);
    round_trip::<ReportMessage>(
        "ReportMessage",
        &format!(
            r#"{{"index":0,"offsetBytes":233,"lengthBytes":386,"edition":4,"masterTable":0,"centre":78,"subCentre":0,"dataCategory":0,"internationalSubcategory":0,"localSubcategory":255,"masterTableVersion":31,"masterTableVersionUsed":31,"localTableVersion":8,"typicalTime":{{"year":2026,"yearOfCentury":null,"month":12,"day":11,"hour":0,"minute":0,"second":0}},"subsetCount":1,"observed":true,"compressed":false,"refusal":{refusal}}}"#
        ),
    );
    round_trip::<ReportValue>("ReportValue", r#"{"kind":"number","number":285.15}"#);
    round_trip::<ReportValue>("ReportValue", r#"{"kind":"text","text":"Battenberg"}"#);
    round_trip::<ReportValue>("ReportValue", r#"{"kind":"missing"}"#);
    round_trip::<ReportValue>("ReportValue", r#"{"kind":"skipped","bits":12}"#);
    let element = r#"{"kind":"element","descriptor":2001,"rank":1,"name":"Type of station","unit":"Code table","value":{"kind":"number","number":0.0},"meanings":["Automatic"]}"#;
    round_trip::<ReportEntry>("ReportEntry", element);
    let replication = format!(
        r#"{{"kind":"replication","descriptor":101000,"factor":31001,"count":1,"repetitions":[[{element}]]}}"#
    );
    round_trip::<ReportEntry>("ReportEntry", &replication);
    round_trip::<Report>(
        "Report",
        &format!(r#"{{"message":0,"subset":0,"entries":[{replication}]}}"#),
    );
    round_trip::<ElementKey>("ElementKey", r#"{"descriptor":12101,"rank":1}"#);
    for kind in ["numeric", "code_table", "flag_table", "character"] {
        round_trip::<ElementKind>("ElementKind", &format!(r#""{kind}""#));
    }
    round_trip::<ReportElement>(
        "ReportElement",
        r#"{"element":{"descriptor":12101,"rank":1},"name":"Temperature/air temperature","unit":"K","kind":"numeric","reports":7}"#,
    );
    let skipped = format!(r#"{{"message":1,"fromSubset":2,"refusal":{refusal}}}"#);
    round_trip::<SkippedReports>("SkippedReports", &skipped);
    round_trip::<ReportElements>(
        "ReportElements",
        &format!(
            r#"{{"elements":[{{"element":{{"descriptor":1015,"rank":1}},"name":"Station or site name","unit":"CCITT IA5","kind":"character","reports":1}}],"skipped":[{skipped}]}}"#
        ),
    );
    for t in ["point", "time_series", "profile", "trajectory"] {
        round_trip::<FeatureType>("FeatureType", &format!(r#""{t}""#));
    }
    round_trip::<PointsRequest>(
        "PointsRequest",
        r#"{"element":{"descriptor":12101,"rank":1},"message":3}"#,
    );
    round_trip::<PointFeatures>(
        "PointFeatures",
        &format!(
            r#"{{"element":{{"descriptor":12101,"rank":1}},"name":"Temperature/air temperature","unit":"K","lat":[51.06615],"lon":[8.53747],"values":{{"dtype":"f32","data":[275.5]}},"mask":[1],"stats":{{"min":275.5,"max":275.5,"validCount":1}},"message":[0],"subset":[0],"positionless":0,"skipped":[{skipped}]}}"#
        ),
    );

    // The planner's (#1081). Every variant of each tagged enum, because the tag
    // spelling is per variant.
    round_trip::<PlanRange>(
        "PlanRange",
        r#"{"kind":"exact","offset":76032983,"length":210}"#,
    );
    round_trip::<PlanRange>("PlanRange", r#"{"kind":"openEnded","offset":490148925}"#);
    round_trip::<PlanRange>("PlanRange", r#"{"kind":"whole"}"#);
    round_trip::<Address>(
        "Address",
        r#"{"kind":"message","index":106,"subIndex":null}"#,
    );
    round_trip::<Address>(
        "Address",
        r#"{"kind":"chunk","array":"temp","index":[1,0]}"#,
    );
    round_trip::<Address>("Address", r#"{"kind":"key","key":"temp/.zarray"}"#);
    round_trip::<ParameterId>("ParameterId", r#"{"discipline":0,"category":1,"number":1}"#);
    round_trip::<Surface>("Surface", r#""isobaric""#);
    round_trip::<Surface>("Surface", r#"{"named":"cloud ceiling"}"#);
    round_trip::<LevelSpec>("LevelSpec", LEVEL_SPEC_JSON);
    round_trip::<Expectation>(
        "Expectation",
        &EXPECTATION_JSON.replace("LEVEL", LEVEL_SPEC_JSON),
    );
    round_trip::<PlanItem>(
        "PlanItem",
        &PLAN_ITEM_JSON.replace(
            "EXPECTATION",
            &EXPECTATION_JSON.replace("LEVEL", LEVEL_SPEC_JSON),
        ),
    );
    round_trip::<Query>("Query", &QUERY_JSON.replace("LEVEL", LEVEL_SPEC_JSON));
    round_trip::<SourceSpec>("SourceSpec", SOURCE_SPEC_JSON);
    round_trip::<Candidate>(
        "Candidate",
        r#"{"key":"gfs.20260904/00/atmos/gfs.t00z.pgrb2.0p25.f000","cycleUnixSecs":1788480000,"stepHours":0}"#,
    );

    assert_covers_every_wire_type("every_wire_type_round_trips_through_json", ROUND_TRIPPED);
}

/// A level with a value, so `value` is pinned present as well as absent.
const LEVEL_SPEC_JSON: &str = r#"{"surface":"isobaric","value":2.0,"value2":null}"#;
/// An `Expectation` with every field stated; `LEVEL` stands in for the level.
const EXPECTATION_JSON: &str = r#"{"abbreviation":"RH","parameter":{"discipline":0,"category":1,"number":1},"level":"2 mb","levelSpec":LEVEL,"forecast":"anl","referenceTime":"2026090400","totalLength":210,"qualifiers":["ENS=+1"],"dialect":"wgrib2_idx","fieldInMessage":2}"#;
const PLAN_ITEM_JSON: &str = r#"{"key":"gfs.20260904/00/atmos/gfs.t00z.pgrb2.0p25.f000","range":{"kind":"exact","offset":76032983,"length":210},"address":{"kind":"message","index":106,"subIndex":null},"expectation":EXPECTATION}"#;
/// A `Query` with every constraint stated.
const QUERY_JSON: &str = r#"{"abbreviation":"RH","parameter":{"discipline":0,"category":1,"number":1},"levelText":"2 mb","level":LEVEL,"forecast":"anl","qualifiers":["ENS=+1"],"unqualified":false}"#;
const SOURCE_SPEC_JSON: &str = r#"{"keyPattern":"gfs.{yyyy}{mm}{dd}/{HH}/atmos/gfs.t{HH}z.pgrb2.0p25.f{fff}","cycleHours":[0,6,12,18],"latencyMinutes":240,"maxCandidates":3}"#;

/// A `Georef` as it crosses the wire. `geometry` is `core`'s tagged enum and is
/// described loosely to a schema consumer on purpose, so the smallest real
/// variant stands in for it here.
const GEOREF_JSON: &str = r#"{"geometry":{"kind":"unsupported","label":"whatever"},"kind":"latlon","label":"latlon","ni":2,"nj":2,"boundsLonlat":[-1.0,1.0,-2.0,2.0],"corners":[1.0,-1.0,-2.0,2.0],"placement":"placed","reprojectable":true,"supports":{"contours":true,"vectors":true,"longCsv":true,"zonalMean":true,"bilinear":true,"sourceView":true},"pointsPerRow":null,"proj4":"+proj=longlat","affine":{"x0":0.0,"y0":1.0,"dx":1.0,"dy":-1.0,"units":"degrees"},"periodicX":false,"scan":{"iNegative":false,"jPositive":true,"jConsecutive":false}}"#;

/// `GEOREF_JSON`'s grid as a listing carries it: the same keys less `geometry`
/// and `pointsPerRow` (#811).
const LISTED_GRID_JSON: &str = r#"{"kind":"latlon","label":"latlon","ni":2,"nj":2,"boundsLonlat":[-1.0,1.0,-2.0,2.0],"corners":[1.0,-1.0,-2.0,2.0],"placement":"placed","reprojectable":true,"supports":{"contours":true,"vectors":true,"longCsv":true,"zonalMean":true,"bilinear":true,"sourceView":true},"proj4":"+proj=longlat","affine":{"x0":0.0,"y0":1.0,"dx":1.0,"dy":-1.0,"units":"degrees"},"periodicX":false,"scan":{"iNegative":false,"jPositive":true,"jConsecutive":false}}"#;

/// A `Field`, with the smallest raster that still has a mask and statistics.
const LINE_JSON: &str = r#"{"values":{"dtype":"f64","data":[6.0,18.0]},"mask":[1,1],"stats":{"min":6.0,"max":18.0,"validCount":2},"variable":"temperature","units":"K","dimension":"time","coordinates":[0.0,6.0],"coordinateUnits":"hours since 2020-01-01 00:00:00","coordinateCalendar":"360_day","coordinateVertical":null,"coordinateNotDated":null,"coordinateCalendarNotDated":null,"coordinateDates":["2020-01-01T00:00:00","2020-01-01T06:00:00"],"coordinatesWithGaps":null}"#;
/// A `Line` along an axis with gaps (#2559): a pressure in pascals.
const LINE_WITH_GAPS_JSON: &str = r#"{"values":{"dtype":"f64","data":[6.0,18.0]},"mask":[1,1],"stats":{"min":6.0,"max":18.0,"validCount":2},"variable":"temperature","units":"K","dimension":"plev","coordinates":null,"coordinateUnits":null,"coordinateCalendar":null,"coordinateVertical":null,"coordinateNotDated":null,"coordinateCalendarNotDated":null,"coordinateDates":null,"coordinatesWithGaps":{"values":[100000.0,0.0],"mask":[1,0],"units":"Pa","calendar":null,"vertical":{"positive":"down","logPressure":true,"pascals":true},"notDated":null,"calendarNotDated":null,"dates":null}}"#;
const FIELD_JSON: &str = r#"{"values":{"dtype":"f32","data":[1.0,2.0,3.0,4.0]},"mask":[1,1,1,0],"ni":2,"nj":2,"georef":GEOREF,"truncation":{"declared":7999,"truncatedTo":359},"origin":{"kind":"synthesized","truncation":359,"declared":7999},"stats":{"min":1.0,"max":3.0,"validCount":3},"parameter":"Temperature","units":"K"}"#;
/// A `DisplayField`: a `Field`'s layout with a reduction and no statistics.
const DISPLAY_FIELD_JSON: &str = r#"{"values":{"dtype":"f32","data":[1.0,2.0,3.0,4.0]},"mask":[1,1,1,0],"ni":2,"nj":2,"georef":GEOREF,"reduction":1,"truncation":null,"parameter":"Temperature","units":"K"}"#;

/// A GRIB1 `MessageFingerprint` with every optional field present.
const MESSAGE_FINGERPRINT_GRIB1_JSON: &str = r#"{"edition":"grib1","tableVersion":128,"parameter":167,"localCentre":98,"levelType":1,"levelOctets":[0,0],"referenceTime":"2026-01-01T00:00:00Z","timeUnit":1,"p1":6,"p2":0,"timeRange":0,"extensionOctets":"0000000000000000000000000101020401303030310300","gridType":0,"gridNumber":255,"dimensions":[360,181]}"#;

/// A GRIB2 `MessageFingerprint` with every optional field present, a statistical
/// range among them.
const MESSAGE_FINGERPRINT_GRIB2_JSON: &str = r#"{"edition":"grib2","discipline":0,"productTemplate":11,"productOctets":"0d","ensembleType":3,"ensembleMember":7,"derivedForecast":2,"localCentre":7,"parameterCategory":1,"parameterNumber":8,"firstSurface":{"surfaceType":1,"scaleFactor":null,"scaledValue":null},"secondSurface":{"surfaceType":255,"scaleFactor":null,"scaledValue":null},"referenceTime":"2026-01-01T00:00:00Z","forecastTimeUnit":1,"forecastTime":0,"rangeEnd":"2026-01-01T06:00:00Z","statistics":[{"process":1,"lengthUnit":1,"length":6,"incrementType":2,"incrementUnit":1,"increment":0}],"gridTemplate":0,"dimensions":[1440,721],"dataPoints":1038240}"#;

/// The identity of DWD's ICON-D2 grid, as a message on it states it (#420).
const UNSTRUCTURED_GRID_JSON: &str = r#"{"uuid":"c6b12daa-91ad-6404-5b26-c1b6452a2a20","numberOfGridUsed":47,"numberOfGridInReference":1,"points":542040,"model":"ICON-D2","originatingCentreCode":78}"#;

/// A `MessageInfo` with every optional field present, so none of them is pinned
/// only in its absent form.
const MESSAGE_INFO_JSON: &str = r#"{"index":0,"offsetBytes":0,"fieldInMessage":2,"parameter":"Temperature","abbreviation":"2t","units":"K","level":"2 m above ground","levelType":"heightAboveGround","displayLevel":"2 m above ground","displayLevelType":"heightAboveGround","levelCoordinate":{"kind":"height_above_ground","meters":2.0},"referenceTime":"2026-01-01T00:00:00Z","forecast":"+6h","packing":"grid_simple","grid":GEOREF,"placement":"placed","unstructuredGrid":UNSTRUCTURED,"reprojectable":true,"supports":{"contours":true,"vectors":true,"longCsv":true,"zonalMean":true,"bilinear":true,"sourceView":true},"sizeLabel":"T7999","truncation":{"declared":7999,"truncatedTo":359},"countsDisagree":"§5 declares 100 values where truncation T63 holds 4160. The coefficients were read by the truncation.","placementRefusal":null,"gridTurned":"this HEALPix grid states 0° as the longitude of its first rhomboid's center line","ensembleMember":7,"derivedForecast":"Standard deviation with respect to cluster mean","forecastHours":6,"originatingCentre":"Center 98","originatingCentreCode":98,"subCentre":null,"subCentreCode":0,"identification":{"edition":"grib2","discipline":"Meteorological products","productionStatus":"Operational products","dataType":"Analysis and forecast products"},"fingerprint":FINGERPRINT,"totalLengthBytes":1234,"uvRelativeToGrid":null}"#;

/// A `RenderOptions` with every field stated. `width`/`height` carry real
/// numbers rather than `null`, so the document pins them as JSON *integers*: a
/// host reading `512.0` where the schema says `u32` is the drift this catches.
const RENDER_OPTIONS_JSON: &str = r#"{"projection":"equirectangular","projectionPreset":"atlantic","centerLat":0.0,"centerLon":0.0,"resampling":"bilinear","orientation":"north_up","rangeMin":null,"rangeMax":null,"rangeCenter":null,"boundsLatMin":null,"boundsLatMax":null,"boundsLonMin":null,"boundsLonMax":null,"colormap":"viridis","colormapTable":null,"reverseColormap":false,"scaleMode":"linear","width":512,"height":384}"#;

/// The wire types the round-trip test covers, so it can be held to the
/// classification rather than to whoever last edited the list.
const ROUND_TRIPPED: &[&str] = &[
    "ViewSpec",
    "ViewSource",
    "ViewSelection",
    "MessageIdentity",
    "ViewColormap",
    "ViewMode",
    "ViewRange",
    "ViewProjection",
    "ViewCamera",
    "ViewOverlays",
    "ViewLayer",
    "ViewContours",
    "ViewArrows",
    "ViewCompare",
    "ViewAnimation",
    "ViewPlots",
    "SourceFormat",
    "Dtype",
    "AxisUnits",
    "Affine",
    "Placement",
    "GridSupport",
    "Identification",
    "MessageFingerprint",
    "SurfaceCodes",
    "LevelCoordinate",
    "StatisticalStep",
    "SpectralTruncation",
    "Values",
    "Stats",
    "Probe",
    "FullDetail",
    "MessageProbe",
    "ValueOrigin",
    "ProbeMethod",
    "ProbeSource",
    "ProbeProvenance",
    "Isoline",
    "LonLatIsoline",
    "ColorRange",
    "RangeSource",
    "OutOfRange",
    "RangeRefusal",
    "RangeRefusalReason",
    "RangeEnd",
    "Warped",
    "Raster",
    "Error",
    "ErrorLocation",
    "Finding",
    "Rule",
    "Reference",
    "DecodeOptions",
    "DisplayDecodeOptions",
    "SliceRequest",
    "LineRequest",
    "Selection",
    "Pick",
    "MessageFilter",
    "KeyCondition",
    "WarpOptions",
    "PaletteOptions",
    "PaletteSubject",
    "PaletteDefault",
    "PaletteReason",
    "ContourOptions",
    "Projection",
    "ProjectionPreset",
    "Orientation",
    "ComponentFrame",
    "FrameBasis",
    "Georef",
    "Field",
    "DisplayField",
    "Line",
    "MessageInfo",
    "MessageListing",
    "ListedGrid",
    "UnstructuredGridInfo",
    "CombineOpInfo",
    "RenderOptions",
    "Addressing",
    "DimensionInfo",
    "VariableInfo",
    "AxisValues",
    "CoordinatesWithGaps",
    "Vertical",
    "Positive",
    "VectorPairing",
    "VectorMismatch",
    "GridAttachment",
    "SkippedCoordinates",
    "MessageGroup",
    "GroupDimension",
    "GroupDimensionKind",
    "GroupValue",
    "GroupCell",
    "GridField",
    "VectorPair",
    "LonLatVectors",
    "VectorOptions",
    "LeftOutArray",
    "LeftOutCause",
    "CoordinateAxis",
    "Unreadable",
    "CandidateOptions",
    "WindowRequest",
    "WindowPlan",
    "ChunkRef",
    "ShardIndexRef",
    "InnerChunkRef",
    "IndexLocation",
    "ReportMessage",
    "ReportTime",
    "ReportRefusal",
    "Report",
    "ReportEntry",
    "ReportValue",
    "ElementKey",
    "ElementKind",
    "ReportElement",
    "ReportElements",
    "SkippedReports",
    "FeatureType",
    "PointFeatures",
    "PointsRequest",
    "PlanItem",
    "PlanRange",
    "Address",
    "Expectation",
    "ParameterId",
    "LevelSpec",
    "Surface",
    "Query",
    "SourceSpec",
    "Candidate",
];

/// Fail unless `covered` is exactly the `Class::Wire` half of
/// [`CLASSIFICATION`] and [`PLANNER_REEXPORTS`].
///
/// The lists in this file are hand-written, which is the same fail-open the
/// preamble says the source scan exists to close: a wire type added to
/// `CLASSIFICATION` and to neither list would be checked by the scanner and by
/// nothing else.
fn assert_covers_every_wire_type(what: &str, covered: &[&str]) {
    let wanted: BTreeSet<&str> = CLASSIFICATION
        .iter()
        .chain(PLANNER_REEXPORTS)
        .filter(|(_, c, _)| *c == Class::Wire)
        .map(|(n, _, _)| *n)
        .collect();
    let got: BTreeSet<&str> = covered.iter().copied().collect();
    let missing: Vec<&&str> = wanted.difference(&got).collect();
    let extra: Vec<&&str> = got.difference(&wanted).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "{what} covers {got:?}; the Wire class is {wanted:?} (missing {missing:?}, extra {extra:?})"
    );
}

/// `Error::code()` reports exactly the codes the conformance suite pins, and a
/// variant that stopped being reachable, or one added without a code, fails
/// here.
#[test]
fn the_error_codes_are_the_ones_the_suite_pins() {
    let every_variant = [
        Error::UnsupportedFormat {
            detail: String::new(),
        },
        Error::decode(String::new()),
        Error::NoSuchMessage { index: 0, count: 0 },
        Error::unsupported(String::new()),
        Error::wrong_addressing(fieldglass::Addressing::Messages, "", None),
        Error::short_read(0, 0, 0),
        Error::invalid_option(String::new()),
        Error::closed(String::new()),
        Error::not_fetched(Vec::new()),
        Error::no_such_variable(String::new()),
        Error::ambiguous_variable(String::new(), Vec::new()),
        Error::Canceled,
        Error::invalid_view(String::new()),
        Error::busy(String::new()),
    ];
    let mut codes: Vec<String> = every_variant.iter().map(|e| e.code().to_string()).collect();
    codes.sort();
    codes.dedup();
    // The pinned list is behind `conformance`, which is off by default (#927).
    // `cargo test --workspace` has it on, through `fieldglass-napi`'s
    // dev-dependency, and `tests/conformance.rs` refuses to compile in a run
    // without it, so the gate cannot lose this comparison silently.
    #[cfg(feature = "conformance")]
    assert_eq!(
        codes,
        fieldglass::conformance::error_codes(),
        "the pinned code list and this build's `Error` have diverged"
    );

    // The count is the half a list cannot check: a *new* variant would still
    // let the list above match, because nothing forces it into the array —
    // which is how `WrongAddressing` (#662) went unpinned until #679. `Error`
    // is `#[non_exhaustive]`, so from outside the crate the match below can
    // only be written with a wildcard arm that fails rather than passes. The
    // exhaustive version lives in `error.rs`'s own tests, where the compiler
    // refuses a variant nobody listed.
    for e in &every_variant {
        let named = matches!(
            e,
            Error::UnsupportedFormat { .. }
                | Error::Decode { .. }
                | Error::NoSuchMessage { .. }
                | Error::Unsupported { .. }
                | Error::WrongAddressing { .. }
                | Error::ShortRead { .. }
                | Error::InvalidOption { .. }
                | Error::Closed { .. }
                | Error::NotFetched { .. }
                | Error::NoSuchVariable { .. }
                | Error::AmbiguousVariable { .. }
                | Error::Canceled
                | Error::InvalidView { .. }
                | Error::Busy { .. }
        );
        assert!(named, "an Error variant this test does not name: {e:?}");
    }
}

// ---------------------------------------------------------------------------
// The source scan
// ---------------------------------------------------------------------------

/// One `pub struct` / `pub enum` the scanner found.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decl {
    /// The type's name.
    name: String,
    /// Whether the declaration carries generic parameters or a lifetime.
    generic: bool,
    /// The attributes above it, plus any the `api_type!` macro supplies.
    attrs: Vec<String>,
    /// The field and variant types inside the braces, as written.
    field_types: Vec<String>,
    /// The attributes on its fields and variants, as written.
    inner_attrs: Vec<String>,
}

/// The API modules, by name and source.
///
/// `include_str!` rather than `std::fs`: this test also runs on
/// `wasm32-wasip1`, where the sandbox's view of the filesystem is whatever the
/// runner granted, and a scanner that silently found no files would be the
/// fail-open gate this whole file exists to avoid.
const MODULES: &[(&str, &str)] = &[
    ("api.rs", include_str!("../src/api.rs")),
    ("combine.rs", include_str!("../src/combine.rs")),
    ("error.rs", include_str!("../src/error.rs")),
    // A file's findings and the rules they cite (ADR-0022, #2003).
    ("findings.rs", include_str!("../src/findings.rs")),
    ("session.rs", include_str!("../src/session.rs")),
    // The window planner (#1083), a child module of the session's.
    (
        "session/window.rs",
        include_str!("../src/session/window.rs"),
    ),
    // BUFR's reports and points (#1997), a child module of the session's.
    (
        "session/features.rs",
        include_str!("../src/session/features.rs"),
    ),
    // Finding messages and variables by name (#1071).
    (
        "session/lookup.rs",
        include_str!("../src/session/lookup.rs"),
    ),
    // A GRIB file's messages grouped into hypercubes (#2292).
    (
        "session/groups.rs",
        include_str!("../src/session/groups.rs"),
    ),
    // Coordinates for unstructured grids, and what an attach passed over
    // (#2282).
    (
        "session/unstructured.rs",
        include_str!("../src/session/unstructured.rs"),
    ),
    // Arrows from two fields (#2201).
    (
        "session/vectors.rs",
        include_str!("../src/session/vectors.rs"),
    ),
    // The held axes of a slice or a line, by name (#1075).
    (
        "session/selection.rs",
        include_str!("../src/session/selection.rs"),
    ),
    ("render.rs", include_str!("../src/render.rs")),
    // Whether two fields line up, and the component frame a u/v pair is
    // drawn in, which declares `ComponentFrame` (#1075).
    ("align.rs", include_str!("../src/align.rs")),
    // Declares no type: the color-range rule, over `api.rs`'s DTOs (#1155).
    ("color_range.rs", include_str!("../src/color_range.rs")),
    // A `pub mod` under a published feature, so its types are public surface
    // even though no host reads them.
    ("conformance.rs", include_str!("../src/conformance.rs")),
    // Declares no type today, and is here so that one added tomorrow is
    // classified rather than unscanned.
    ("shader.rs", include_str!("../src/shader.rs")),
    // What the umbrella adds to the planner: the resolver, and one option type
    // a host sends (#1081). The planner's own types are scanned from its files,
    // through `PLANNER_MODULES`.
    ("fetchplan.rs", include_str!("../src/fetchplan.rs")),
    // A view as a document (#1528).
    ("view.rs", include_str!("../src/view.rs")),
    // The default palette of a difference or a direction (#1972), which
    // declares the `PaletteSubject` a host sends.
    (
        "palette_default.rs",
        include_str!("../src/palette_default.rs"),
    ),
];

/// Rules a declaration can break, as a message naming the type and the rule.
type Violations = Vec<String>;

/// Everything before the file's first top-level `#[cfg(test)]`.
///
/// Matched on the attribute at column zero rather than on `mod tests {`:
/// `render.rs` has four test modules and none of them is called `tests`, so a
/// name-based cut would have been a silent no-op there. Test modules declare
/// deliberately odd types (this file's own negative cases among them) and are
/// not part of the API.
fn without_tests(source: &str) -> &str {
    match source.find("\n#[cfg(test)]\n") {
        Some(i) => &source[..i],
        None => source,
    }
}

/// The attributes the `api_type!` macro adds to every type inside it, and the
/// line range that macro's invocation spans.
///
/// `api.rs` states the common derives once, in the macro, which is why the
/// declarations inside it look bare. A scanner that did not know this would
/// report all eleven DTOs as missing every derive. The attributes are read
/// from `api.rs` whichever module invokes the macro: the BUFR session's types
/// (`session/features.rs`, #1997) take it too.
fn macro_context(source: &str) -> (Vec<String>, Option<(usize, usize)>) {
    let lines: Vec<&str> = source.lines().collect();
    let mut attrs = Vec::new();
    let mut in_macro_body = false;
    for line in include_str!("../src/api.rs").lines() {
        let t = line.trim();
        if t.starts_with("macro_rules! api_type") {
            in_macro_body = true;
            continue;
        }
        if in_macro_body {
            if t.starts_with("#[") {
                attrs.push(t.to_string());
            } else if t.starts_with("$item") {
                in_macro_body = false;
            }
        }
    }

    let mut span = None;
    for (i, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("api_type! {") {
            // The invocation's closing brace is the next line that is exactly
            // `}` at column zero.
            let end = lines
                .iter()
                .enumerate()
                .skip(i + 1)
                .find(|(_, l)| **l == "}")
                .map_or(lines.len(), |(j, _)| j);
            span = Some((i, end));
            break;
        }
    }
    (attrs, span)
}

/// `source` with every attribute on one line.
///
/// rustfmt breaks a long attribute across lines —
/// `#[serde(\n    skip_serializing_if = "Option::is_none"\n)]` — and a scanner
/// that reads an attribute as the line it starts on would see only
/// `#[serde(` and miss what it says. So an attribute whose brackets do not
/// close on its first line takes the following lines until they do, joined
/// with a space.
fn join_attributes(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut open: Option<(String, i32)> = None;
    for line in source.lines() {
        let depth = |s: &str| {
            s.chars().fold(0i32, |d, c| match c {
                '[' => d + 1,
                ']' => d - 1,
                _ => d,
            })
        };
        if let Some((mut attr, d)) = open.take() {
            attr.push(' ');
            attr.push_str(line.trim());
            let d = d + depth(line);
            if d > 0 {
                open = Some((attr, d));
            } else {
                out.push_str(&attr);
                out.push('\n');
            }
            continue;
        }
        let d = depth(line);
        if line.trim_start().starts_with("#[") && d > 0 {
            open = Some((line.to_string(), d));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if let Some((attr, _)) = open {
        out.push_str(&attr);
    }
    out
}

/// Every `pub struct` / `pub enum` an API module declares.
fn declarations(source: &str) -> Vec<Decl> {
    let joined = join_attributes(without_tests(source));
    let source = joined.as_str();
    let (macro_attrs, macro_span) = macro_context(source);
    let lines: Vec<&str> = source.lines().collect();

    let mut out = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with("#[") {
            pending.push(t.to_string());
            continue;
        }
        if t.starts_with("//") || t.is_empty() {
            continue;
        }
        let Some(rest) = ["pub struct ", "pub enum ", "pub type ", "pub trait "]
            .iter()
            .find_map(|kw| t.strip_prefix(kw))
        else {
            pending.clear();
            continue;
        };
        // `macro_rules!` bodies contain `$item`, never a real declaration, so
        // anything reached here inside `api_type! { … }` is a real type that
        // inherits the macro's attributes.
        let inside_macro = macro_span.is_some_and(|(a, b)| i > a && i < b);
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let generic = rest[name.len()..].starts_with('<');
        let mut attrs = std::mem::take(&mut pending);
        if inside_macro {
            attrs.extend(macro_attrs.iter().cloned());
        }
        out.push(Decl {
            name,
            generic,
            attrs,
            field_types: field_types(&lines, i),
            inner_attrs: inner_attrs(&lines, i),
        });
    }
    out
}

/// The types written inside a declaration, including on its own line.
///
/// Deliberately shallow: it takes everything after the first `:` (a struct
/// field) or inside the first `(` (a tuple variant or a tuple struct) on a
/// line, which is enough for the substring rules below and needs no Rust
/// parser. It **starts at the declaration line**, because a tuple struct
/// carries its whole payload there — `pub struct Cells(pub Vec<Option<f64>>);`
/// is exactly the shape the rules exist to reject — and it stops on brace
/// balance rather than on an indented `}`, so a one-line or a payload-only
/// declaration does not run on into the next item's fields.
fn field_types(lines: &[&str], start: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut opened = false;
    for line in lines.iter().skip(start) {
        let t = line.trim();
        if !t.starts_with("//") && !t.starts_with("#[") && !t.is_empty() {
            if let Some((_, ty)) = t.split_once(": ") {
                out.push(ty.trim_end_matches(&[',', '}'][..]).trim().to_string());
            } else if let Some(open) = t.find('(')
                && let Some(close) = t.rfind(')')
                && close > open
            {
                out.push(t[open + 1..close].to_string());
            }
        }
        for c in line.chars() {
            match c {
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        // A unit or tuple struct never opens a brace and ends at its `;`.
        if (opened && depth <= 0) || (!opened && t.ends_with(';')) {
            break;
        }
    }
    out
}

/// The attributes written on a declaration's fields and variants, read the way
/// [`field_types`] reads their types: from the declaration line to the brace
/// that closes it.
fn inner_attrs(lines: &[&str], start: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut opened = false;
    for line in lines.iter().skip(start) {
        let t = line.trim();
        if opened && t.starts_with("#[") {
            out.push(t.to_string());
        }
        for c in line.chars() {
            match c {
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        if (opened && depth <= 0) || (!opened && t.ends_with(';')) {
            break;
        }
    }
    out
}

/// Check one declaration against the rules its class owes.
fn check(decl: &Decl, class: Class) -> Violations {
    let mut out = Vec::new();
    let name = &decl.name;
    // Anchored at the start of an attribute, not a substring of one: a
    // `#[cfg_attr(feature = "never-on", non_exhaustive)]` or a `#[deprecated]`
    // whose note happens to say "non_exhaustive" would otherwise satisfy the
    // rule in every real build.
    let attr = |name: &str| {
        decl.attrs
            .iter()
            .any(|a| a.trim_start_matches("#[").trim_start().starts_with(name))
    };
    // A derive, in either spelling: `serde::Serialize` and the imported
    // `Serialize` are the same derive and the rule is about the derive.
    let derives = |path: &str| {
        let bare = path.rsplit("::").next().unwrap_or(path);
        decl.attrs.iter().any(|a| {
            a.contains("derive")
                && (a.contains(path)
                    || a.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .any(|word| word == bare))
        })
    };

    // `Class::Borrowed` is the lifetime exemption: it is what such a type is
    // classified as, so there is no second list to keep in step with this one.
    if decl.generic && class != Class::Borrowed {
        out.push(format!(
            "{name}: declares generic parameters or a lifetime (ADR-0006: no generics, lifetimes, or trait objects)"
        ));
    }

    if class == Class::Handle {
        // A handle owns state; none of the plain-data rules apply to it.
        return out;
    }

    if class == Class::Borrowed {
        // The rule that runs the other way: a host has to write the literal.
        if attr("non_exhaustive") {
            out.push(format!(
                "{name}: is #[non_exhaustive], which stops a host writing the \
                 struct literal it has no other way to build"
            ));
        }
    } else if !attr("non_exhaustive") {
        out.push(format!("{name}: is not #[non_exhaustive]"));
    }

    for ty in &decl.field_types {
        if ty.contains("Vec<Option<") {
            out.push(format!(
                "{name}: field type `{ty}` is Vec<Option<…>> (ADR-0006: contiguous values plus a separate u8 mask)"
            ));
        }
        if ty.contains("dyn ") || ty.contains("impl ") {
            out.push(format!("{name}: field type `{ty}` is a trait object"));
        }
        if class == Class::Wire && (ty.contains('&') || ty.contains('\'')) {
            out.push(format!("{name}: field type `{ty}` borrows"));
        }
    }

    if class == Class::Wire {
        for derive in ["serde::Serialize", "serde::Deserialize"] {
            if !derives(derive) {
                out.push(format!("{name}: does not derive {derive}"));
            }
        }
        if !derives("schemars::JsonSchema") {
            out.push(format!(
                "{name}: does not derive schemars::JsonSchema under the `schema` feature"
            ));
        }
        // A serde-transparent type is its one field on the wire, and has no
        // keys of its own to case. Anchored as `attr` is, and read as an
        // argument list: the attribute is `serde(...)` and one of its
        // arguments is exactly `transparent`. A `#[repr(transparent)]`, a
        // `cfg_attr`, a comment, `rename = "transparent"` and a second
        // attribute on the same line are not.
        let serde_transparent = decl.attrs.iter().any(|a| {
            serde_arguments(a).is_some_and(|args| args.iter().any(|arg| arg == "transparent"))
        });
        if !(decl.attrs.iter().any(|a| a.contains("rename_all")) || serde_transparent) {
            out.push(format!(
                "{name}: states no serde rename_all, so its wire casing is accidental"
            ));
        }
        // The wire contract is that every key of a returned object is present,
        // with `null` for a `None` (#574, decided 2026-09-29). A
        // `skip_serializing_if`, on the type or on one field, drops the key
        // instead, so the field reads `undefined` in JavaScript while the
        // declaration generated from the schema still says `T | null`: the
        // #288 shape, where a `!== null` guard fails open. Nothing else in the
        // pipeline would notice, because the schema does not record the skip.
        if decl
            .attrs
            .iter()
            .chain(&decl.inner_attrs)
            .any(|a| a.contains("skip_serializing"))
        {
            out.push(format!(
                "{name}: uses serde skip_serializing, which leaves a key out of the \
                 wire object instead of writing null (#574)"
            ));
        }
    }
    out
}

/// Every public type an API module declares is in [`CLASSIFICATION`], and
/// every entry there is a real declaration.
///
/// This is the check that keeps the rest of this file honest. Without it, a
/// type added to `api.rs` tomorrow is checked by nothing and the suite is still
/// green.
#[test]
fn every_public_api_type_is_classified() {
    let declared: BTreeSet<String> = MODULES
        .iter()
        .flat_map(|(_, src)| declarations(src))
        .map(|d| d.name)
        .collect();
    let classified: BTreeSet<String> = CLASSIFICATION
        .iter()
        .map(|(n, _, _)| (*n).to_string())
        .collect();

    // Tied to the table rather than to a round number: the `stale` assertion
    // below already catches a declaration the scanner loses, and a floor with
    // slack in it would let a *second* one go missing first.
    assert_eq!(
        declared.len(),
        classified.len(),
        "the scanner found {} public types across {} API modules and the table \
         names {} — it stopped parsing, or the table has drifted",
        declared.len(),
        MODULES.len(),
        classified.len()
    );
    let unclassified: Vec<&String> = declared.difference(&classified).collect();
    assert!(
        unclassified.is_empty(),
        "public API types with no entry in CLASSIFICATION: {unclassified:?}"
    );
    let stale: Vec<&String> = classified.difference(&declared).collect();
    assert!(
        stale.is_empty(),
        "CLASSIFICATION names types that no longer exist: {stale:?}"
    );
}

/// Every declaration passes the rules its class owes.
#[test]
fn every_api_type_follows_the_rules() {
    let classes: BTreeMap<&str, Class> = CLASSIFICATION.iter().map(|(n, c, _)| (*n, *c)).collect();
    let mut violations = Violations::new();
    for (module, source) in MODULES {
        for decl in declarations(source) {
            let Some(class) = classes.get(decl.name.as_str()) else {
                continue; // reported by `every_public_api_type_is_classified`
            };
            violations.extend(
                check(&decl, *class)
                    .into_iter()
                    .map(|v| format!("{module}: {v}")),
            );
        }
    }
    assert!(
        violations.is_empty(),
        "{} ADR-0006 rule violation(s):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

/// The `Handle` class exempts a type from every rule, so the set of types in it
/// is pinned rather than left to whoever writes the next entry.
#[test]
fn only_the_session_is_a_handle() {
    let handles: Vec<&str> = CLASSIFICATION
        .iter()
        .filter(|(_, c, _)| *c == Class::Handle)
        .map(|(n, _, _)| *n)
        .collect();
    assert_eq!(
        handles,
        vec!["Session"],
        "`Handle` is checked by nothing, so a second one has to be a decision"
    );
}

/// The re-export table names exactly the foreign types this crate's root
/// re-exports.
///
/// A `pub use` of another crate's type is public API here and invisible to the
/// source scan, so the two are held in step: a re-export added without an entry
/// fails, and an entry left behind after a re-export goes fails too.
#[test]
fn every_foreign_reexport_is_classified() {
    const ROOTS: &[(&str, &str)] = &[
        ("lib.rs", include_str!("../src/lib.rs")),
        ("api.rs", include_str!("../src/api.rs")),
        // `combine.rs` re-exports `CombineOp` and the crate root re-exports it
        // again from there, so the root line names no foreign crate and this is
        // the only file the scan can see it in.
        ("combine.rs", include_str!("../src/combine.rs")),
    ];
    let mut found = BTreeSet::new();
    for (_, source) in ROOTS {
        for line in without_tests(source).lines() {
            let t = line.trim();
            // Only a `pub use` naming another crate: a re-export of this
            // crate's own module is already covered by the source scan.
            if !t.starts_with("pub use ") || !t.contains("fieldglass_core") {
                continue;
            }
            for name in t
                .trim_start_matches("pub use ")
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            {
                // A type, by convention: `UpperCamel`, and not a SCREAMING
                // constant. Values (`colormaps`, `PALETTE_LUT_LEN`) are not
                // types and owe none of these rules.
                let mut chars = name.chars();
                let upper_first = chars.next().is_some_and(char::is_uppercase);
                if upper_first && name.chars().any(char::is_lowercase) {
                    found.insert(name.to_string());
                }
            }
        }
    }
    let classified: BTreeSet<String> = FOREIGN_REEXPORTS
        .iter()
        .map(|(n, _, _)| (*n).to_string())
        .collect();
    assert_eq!(
        found, classified,
        "the foreign re-exports and FOREIGN_REEXPORTS have diverged"
    );
    for (name, _, reason) in FOREIGN_REEXPORTS {
        assert!(!reason.is_empty(), "{name} is re-exported with no reason");
    }
}

/// Every `pub use` statement in `source`, joined onto one line.
///
/// A re-export list long enough for rustfmt to wrap spans several lines, and a
/// line-by-line scan would see only its first, which names no type.
fn pub_use_statements(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut open: Option<String> = None;
    for line in without_tests(source).lines() {
        let t = line.trim();
        let mut statement = match open.take() {
            Some(mut s) => {
                s.push(' ');
                s.push_str(t);
                s
            }
            None if t.starts_with("pub use ") => t.to_string(),
            None => continue,
        };
        if statement.ends_with(';') {
            out.push(std::mem::take(&mut statement));
        } else {
            open = Some(statement);
        }
    }
    out
}

/// The planner re-export table names exactly the types `fieldglass::fetchplan`
/// re-exports from `fieldglass-fetchplan` (#1081), and each one not on the wire
/// says why.
#[test]
fn every_planner_reexport_is_classified() {
    let source = include_str!("../src/fetchplan.rs");
    let mut found = BTreeSet::new();
    for statement in pub_use_statements(source) {
        if !statement.contains("fieldglass_fetchplan") {
            continue;
        }
        for name in statement
            .trim_start_matches("pub use ")
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        {
            // Types only, as in `every_foreign_reexport_is_classified`: the
            // re-exported functions owe none of these rules.
            let upper_first = name.chars().next().is_some_and(char::is_uppercase);
            if upper_first && name.chars().any(char::is_lowercase) {
                found.insert(name.to_string());
            }
        }
    }
    let classified: BTreeSet<String> = PLANNER_REEXPORTS
        .iter()
        .map(|(n, _, _)| (*n).to_string())
        .collect();
    assert!(
        found.len() > 10,
        "the scan found only {found:?}; it stopped reading the re-export list"
    );
    assert_eq!(
        found, classified,
        "the planner re-exports and PLANNER_REEXPORTS have diverged"
    );
}

/// Every planner wire type passes the rules a wire type owes, read from the
/// planner's own source: the derives, a stated casing, no `Vec<Option<…>>`, no
/// skipped key, and `#[non_exhaustive]` unless [`PLANNER_EXHAUSTIVE`] says why
/// not.
#[test]
fn every_planner_wire_type_follows_the_rules() {
    let decls: BTreeMap<String, (&str, Decl)> = PLANNER_MODULES
        .iter()
        .flat_map(|(module, src)| declarations(src).into_iter().map(move |d| (*module, d)))
        .map(|(module, d)| (d.name.clone(), (module, d)))
        .collect();
    let mut violations = Violations::new();
    for (name, class, _) in PLANNER_REEXPORTS {
        if *class != Class::Wire {
            continue;
        }
        let Some((module, decl)) = decls.get(*name) else {
            violations.push(format!("{name}: not declared in any of PLANNER_MODULES"));
            continue;
        };
        let exempt = PLANNER_EXHAUSTIVE.iter().any(|(n, _)| n == name);
        violations.extend(
            check(decl, Class::Wire)
                .into_iter()
                .filter(|v| !(exempt && v.ends_with("is not #[non_exhaustive]")))
                .map(|v| format!("{module}: {v}")),
        );
        if exempt && decl.attrs.iter().any(|a| a.contains("non_exhaustive")) {
            violations.push(format!(
                "{name}: is #[non_exhaustive] and also exempted from it; drop the exemption"
            ));
        }
    }
    for (name, reason) in PLANNER_EXHAUSTIVE {
        assert!(!reason.is_empty(), "{name} is exempted with no reason");
    }
    assert!(
        violations.is_empty(),
        "{} ADR-0006 rule violation(s) on the planner's wire types:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

/// The planner's rule check is connected: a wire type with no schema derive is
/// reported, read from text the way the planner's files are.
#[test]
fn the_planner_scan_rejects_a_type_without_its_derives() {
    let bad = "#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]\n\
               #[serde(rename_all = \"camelCase\")]\n\
               #[non_exhaustive]\n\
               pub struct PlanItem {\n    pub key: String,\n}\n";
    let decl = declarations(bad).pop().expect("one declaration");
    let found = check(&decl, Class::Wire);
    assert!(
        found.iter().any(|v| v.contains("schemars::JsonSchema")),
        "{found:?}"
    );
}

/// The arguments of `attr` when it is a `#[serde(...)]` attribute, each
/// trimmed: the text from `serde(` to its matching `)`, split at the commas
/// outside any nested parentheses or string. `None` for any other
/// attribute, or one whose parentheses do not close.
fn serde_arguments(attr: &str) -> Option<Vec<String>> {
    let body = attr
        .trim_start_matches("#[")
        .trim_start()
        .strip_prefix("serde(")?;
    let (mut args, mut current) = (Vec::new(), String::new());
    let (mut depth, mut in_string, mut escaped) = (1_u32, false, false);
    for c in body.chars() {
        if in_string {
            in_string = !(c == '"' && !escaped);
            escaped = c == '\\' && !escaped;
            current.push(c);
            continue;
        }
        match c {
            '"' => in_string = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    args.push(current.trim().to_string());
                    return Some(args);
                }
            }
            ',' if depth == 1 => {
                args.push(std::mem::take(&mut current).trim().to_string());
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    None
}

/// Only `#[serde(transparent)]` stands in for `rename_all`: a type that is
/// `#[repr(transparent)]`, or says the word in a doc or a `cfg_attr`, still
/// has to state its casing (#2153).
#[test]
fn only_serde_transparent_stands_in_for_rename_all() {
    let wire = |attr: &str| {
        let text = format!(
            "#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]\n\
             #[cfg_attr(feature = \"schema\", derive(schemars::JsonSchema))]\n\
             {attr}\n\
             #[non_exhaustive]\n\
             pub struct Wrapped {{\n    pub fields: String,\n}}\n"
        );
        let decl = declarations(&text).pop().expect("one declaration");
        check(&decl, Class::Wire)
            .iter()
            .any(|v| v.contains("rename_all"))
    };
    assert!(!wire("#[serde(transparent)]"), "serde(transparent)");
    assert!(
        !wire("#[serde(deny_unknown_fields, transparent)]"),
        "one argument of several"
    );
    assert!(!wire("#[serde(rename_all = \"camelCase\")]"), "rename_all");
    for not_serde in [
        "#[repr(transparent)]",
        "/// This type is transparent.",
        "#[cfg_attr(feature = \"x\", serde(transparent))]",
        "#[serde(deny_unknown_fields)] // not transparent_ish",
        "#[serde(rename = \"transparent\")]",
        "#[serde(bound = \"T: transparent\")]",
        "#[serde(deny_unknown_fields)] // transparent",
        "#[serde(deny_unknown_fields)] #[repr(transparent)]",
        "#[serde(rename = \"a, transparent\")]",
        "#[serde(rename = \"a, transparent, b\")]",
        "#[serde(bound(serialize = \"T: Copy\", deserialize = \"T: transparent\"))]",
    ] {
        assert!(
            wire(not_serde),
            "{not_serde} does not stand in for rename_all"
        );
    }
}

/// Every exemption states why.
///
/// An exemption with no reason is how a rule stops being a rule: the next
/// person adds one beside it and nobody can say what either was for.
#[test]
fn every_exemption_carries_a_reason() {
    for (name, class, reason) in CLASSIFICATION
        .iter()
        .chain(FOREIGN_REEXPORTS)
        .chain(PLANNER_REEXPORTS)
    {
        if *class != Class::Wire {
            assert!(
                !reason.is_empty(),
                "{name} is exempt from the wire rules with no reason given"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The negative cases
// ---------------------------------------------------------------------------

/// A module that breaks one rule per type, written as source the scanner reads
/// the same way it reads `api.rs`.
///
/// Kept as text rather than as real Rust so each violation can be checked by
/// name: a compile-fail test would only say "this did not compile", and
/// rustdoc does not enforce *which* error a `compile_fail` doctest produced.
const NON_CONFORMING: &str = r#"
/// Generic, which no host binding can name.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct GenericDto<T> {
    pub payload: T,
}

/// Missing `#[non_exhaustive]`, so adding a field is a breaking change nobody
/// notices until a downstream build fails.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct OpenDto {
    pub width: u32,
}

/// The engine's own shape, which costs a branch per element to cross a seam
/// and is not a typed array on the other side.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct OptionalCellsDto {
    pub values: Vec<Option<f64>>,
}

/// Borrows, so it cannot be handed to a host that outlives the call.
#[derive(Debug, Clone, serde::Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct BorrowingDto {
    pub label: &'static str,
}

/// No derives and no casing: nothing can be generated from it.
#[non_exhaustive]
pub struct BareDto {
    pub width: u32,
}

/// A tuple struct: its whole payload is on the declaration line, which a scan
/// that started one line later would never read.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Cells(pub Vec<Option<f64>>);

/// The same, written on one line, which is where a brace-counting scan can run
/// on into the next item.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct OneLiner { pub values: Vec<Option<f64>> }

/// A conforming type immediately after those two: if either ran on, this one's
/// clean fields would be read as theirs, or theirs as this one's.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct AfterThem {
    pub values: Vec<f64>,
}

/// Leaves a key out of the wire object when it has nothing to say, so the
/// field is `undefined` in JavaScript under a declaration saying `T | null`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct SkippingDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The same skip, broken across lines the way rustfmt writes a long attribute:
/// a scanner that reads an attribute as its first line sees only `#[serde(`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct WrappedSkippingDto {
    #[serde(
        skip_serializing_if = "Option::is_none"
    )]
    pub note: Option<String>,
}

/// And on the type itself, where it would drop every `None` field at once.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(
    rename_all = "camelCase",
    skip_serializing_if = "Option::is_none"
)]
#[non_exhaustive]
pub struct WrappedTypeSkippingDto {
    pub note: Option<String>,
}

/// Borrows, so a host has to write the struct literal — and `#[non_exhaustive]`
/// is exactly what stops it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SealedBorrowingInput<'a> {
    pub geometry: &'a GridGeometry,
}
"#;

/// Each rule, shown rejecting a type that breaks exactly it.
///
/// The assertions name the rule *and* the type, so a scanner that reported
/// every type for every rule — which would also make this pass — fails on the
/// counts.
#[test]
fn the_scanner_rejects_a_non_conforming_type() {
    let decls = declarations(NON_CONFORMING);
    let found: BTreeSet<&str> = decls.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "GenericDto",
            "OpenDto",
            "OptionalCellsDto",
            "BorrowingDto",
            "BareDto",
            "SealedBorrowingInput",
            "Cells",
            "OneLiner",
            "AfterThem",
            "SkippingDto",
            "WrappedSkippingDto",
            "WrappedTypeSkippingDto",
        ]),
        "the scanner did not find every type in the non-conforming module"
    );

    let report = |name: &str| -> Violations {
        let decl = decls
            .iter()
            .find(|d| d.name == name)
            .unwrap_or_else(|| panic!("{name}"));
        check(decl, Class::Wire)
    };

    // The conforming control. Without it, a `check` that returned a violation
    // for everything would pass every assertion below.
    let control = declarations(
        r#"
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct GoodDto {
    pub width: u32,
    pub values: Vec<f64>,
    pub mask: Vec<u8>,
    pub label: String,
}
"#,
    );
    assert_eq!(control.len(), 1);
    assert!(
        check(&control[0], Class::Wire).is_empty(),
        "the control type must pass: {:?}",
        check(&control[0], Class::Wire)
    );

    // The declaration-line payloads, and the clean type after them. All three
    // together: a scanner that read one line too late reports nothing for the
    // first two, and one whose run-on swallowed a neighbor reports something
    // for the third.
    for name in ["Cells", "OneLiner"] {
        let v = report(name);
        assert_eq!(v.len(), 1, "{name}: {v:?}");
        assert!(v[0].contains("Vec<Option<"), "{name}: {v:?}");
    }
    assert!(
        report("AfterThem").is_empty(),
        "a clean type after a payload-on-the-declaration-line one must stay clean: {:?}",
        report("AfterThem")
    );

    let generic = report("GenericDto");
    assert_eq!(generic.len(), 1, "{generic:?}");
    assert!(generic[0].contains("generic parameters or a lifetime"));

    let open = report("OpenDto");
    assert_eq!(open.len(), 1, "{open:?}");
    assert!(open[0].contains("non_exhaustive"));

    let optional = report("OptionalCellsDto");
    assert_eq!(optional.len(), 1, "{optional:?}");
    assert!(optional[0].contains("Vec<Option<"));

    for name in [
        "SkippingDto",
        "WrappedSkippingDto",
        "WrappedTypeSkippingDto",
    ] {
        let skipping = report(name);
        assert_eq!(skipping.len(), 1, "{name}: {skipping:?}");
        assert!(
            skipping[0].contains("skip_serializing"),
            "{name}: {skipping:?}"
        );
    }

    let borrowing = report("BorrowingDto");
    assert_eq!(borrowing.len(), 2, "{borrowing:?}");
    assert!(borrowing.iter().any(|v| v.contains("borrows")));
    assert!(borrowing.iter().any(|v| v.contains("serde::Deserialize")));

    // The rule that runs the other way. `SealedBorrowingInput` is exempt from
    // the lifetime rule the way `Source` is, and is reported for the one thing
    // that would actually stop a host using it.
    let sealed = {
        let decl = decls
            .iter()
            .find(|d| d.name == "SealedBorrowingInput")
            .expect("SealedBorrowingInput");
        check(decl, Class::Borrowed)
    };
    assert_eq!(sealed.len(), 1, "{sealed:?}");
    assert!(sealed[0].contains("#[non_exhaustive]"));

    let bare = report("BareDto");
    assert_eq!(bare.len(), 4, "{bare:?}");
    for rule in [
        "serde::Serialize",
        "serde::Deserialize",
        "schemars::JsonSchema",
        "rename_all",
    ] {
        assert!(bare.iter().any(|v| v.contains(rule)), "{bare:?}");
    }
}

// ---------------------------------------------------------------------------
// The schema half
// ---------------------------------------------------------------------------

/// Whether a generated schema describes an array whose elements may be null —
/// the JSON shape of a `Vec<Option<f64>>`, which is the one thing ADR-0006
/// names outright as not allowed to cross a seam.
///
/// Checked on the schema rather than on the source because a `type` alias, a
/// newtype, or a `serde(with = …)` can hide the Rust spelling while producing
/// exactly this JSON.
fn describes_an_optional_element_array(schema: &serde_json::Value) -> bool {
    fn walk(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Object(o) => {
                let is_array = o.get("type").and_then(|t| t.as_str()) == Some("array");
                if is_array && let Some(items) = o.get("items") {
                    let nullable = match items.get("type") {
                        Some(serde_json::Value::Array(kinds)) => {
                            kinds.iter().any(|k| k.as_str() == Some("null"))
                        }
                        _ => false,
                    };
                    if nullable {
                        return true;
                    }
                }
                o.values().any(walk)
            }
            serde_json::Value::Array(a) => a.iter().any(walk),
            _ => false,
        }
    }
    walk(schema)
}

/// No wire type's schema describes an array of possibly-null numbers, and none
/// carries a generic-mangled definition name.
#[test]
fn no_wire_schema_hides_an_optional_element_array() {
    fn check_schema<T: schemars::JsonSchema>(name: &str) {
        let schema = schemars::schema_for!(T);
        let json = serde_json::to_value(&schema).expect("the schema is JSON");
        assert!(
            !describes_an_optional_element_array(&json),
            "{name}: its schema describes an array of possibly-null elements"
        );
        // `schemars` names a generic instantiation `Foo_for_Bar`. A definition
        // spelled that way means a type parameter reached the wire.
        let text = json.to_string();
        assert!(
            !text.contains("_for_"),
            "{name}: its schema names a generic instantiation"
        );
    }

    check_schema::<Georef>("Georef");
    check_schema::<Field>("Field");
    check_schema::<DisplayField>("DisplayField");
    check_schema::<Line>("Line");
    check_schema::<MessageInfo>("MessageInfo");
    check_schema::<MessageListing>("MessageListing");
    check_schema::<ListedGrid>("ListedGrid");
    check_schema::<UnstructuredGridInfo>("UnstructuredGridInfo");
    check_schema::<CombineOpInfo>("CombineOpInfo");
    check_schema::<Warped>("Warped");
    check_schema::<Probe>("Probe");
    check_schema::<FullDetail>("FullDetail");
    check_schema::<MessageProbe>("MessageProbe");
    check_schema::<ValueOrigin>("ValueOrigin");
    check_schema::<ProbeMethod>("ProbeMethod");
    check_schema::<ProbeSource>("ProbeSource");
    check_schema::<ProbeProvenance>("ProbeProvenance");
    check_schema::<Isoline>("Isoline");
    check_schema::<LonLatIsoline>("LonLatIsoline");
    check_schema::<ColorRange>("ColorRange");
    check_schema::<RangeSource>("RangeSource");
    check_schema::<OutOfRange>("OutOfRange");
    check_schema::<RangeRefusal>("RangeRefusal");
    check_schema::<RangeRefusalReason>("RangeRefusalReason");
    check_schema::<RangeEnd>("RangeEnd");
    check_schema::<ViewSpec>("ViewSpec");
    check_schema::<ViewSource>("ViewSource");
    check_schema::<ViewSelection>("ViewSelection");
    check_schema::<MessageIdentity>("MessageIdentity");
    check_schema::<ViewColormap>("ViewColormap");
    check_schema::<ViewMode>("ViewMode");
    check_schema::<ViewRange>("ViewRange");
    check_schema::<ViewProjection>("ViewProjection");
    check_schema::<ViewCamera>("ViewCamera");
    check_schema::<ViewOverlays>("ViewOverlays");
    check_schema::<ViewLayer>("ViewLayer");
    check_schema::<ViewContours>("ViewContours");
    check_schema::<ViewArrows>("ViewArrows");
    check_schema::<ViewCompare>("ViewCompare");
    check_schema::<ViewAnimation>("ViewAnimation");
    check_schema::<ViewPlots>("ViewPlots");
    check_schema::<Stats>("Stats");
    check_schema::<Values>("Values");
    check_schema::<Raster>("Raster");
    check_schema::<Error>("Error");
    check_schema::<ErrorLocation>("ErrorLocation");
    check_schema::<Finding>("Finding");
    check_schema::<Rule>("Rule");
    check_schema::<Reference>("Reference");
    check_schema::<RenderOptions>("RenderOptions");
    check_schema::<DecodeOptions>("DecodeOptions");
    check_schema::<DisplayDecodeOptions>("DisplayDecodeOptions");
    check_schema::<SliceRequest>("SliceRequest");
    check_schema::<LineRequest>("LineRequest");
    check_schema::<Selection>("Selection");
    check_schema::<Pick>("Pick");
    check_schema::<MessageFilter>("MessageFilter");
    check_schema::<KeyCondition>("KeyCondition");
    check_schema::<WarpOptions>("WarpOptions");
    check_schema::<PaletteOptions>("PaletteOptions");
    check_schema::<PaletteSubject>("PaletteSubject");
    check_schema::<PaletteDefault>("PaletteDefault");
    check_schema::<PaletteReason>("PaletteReason");
    check_schema::<ContourOptions>("ContourOptions");
    check_schema::<Projection>("Projection");
    check_schema::<ProjectionPreset>("ProjectionPreset");
    check_schema::<Orientation>("Orientation");
    check_schema::<ComponentFrame>("ComponentFrame");
    check_schema::<FrameBasis>("FrameBasis");
    check_schema::<SourceFormat>("SourceFormat");
    check_schema::<Dtype>("Dtype");
    check_schema::<AxisUnits>("AxisUnits");
    check_schema::<Affine>("Affine");
    check_schema::<Placement>("Placement");
    check_schema::<GridSupport>("GridSupport");
    check_schema::<Identification>("Identification");
    check_schema::<MessageFingerprint>("MessageFingerprint");
    check_schema::<SurfaceCodes>("SurfaceCodes");
    check_schema::<LevelCoordinate>("LevelCoordinate");
    check_schema::<StatisticalStep>("StatisticalStep");
    check_schema::<SpectralTruncation>("SpectralTruncation");
    check_schema::<Addressing>("Addressing");
    check_schema::<DimensionInfo>("DimensionInfo");
    check_schema::<VariableInfo>("VariableInfo");
    check_schema::<AxisValues>("AxisValues");
    check_schema::<CoordinatesWithGaps>("CoordinatesWithGaps");
    check_schema::<Vertical>("Vertical");
    check_schema::<Positive>("Positive");
    check_schema::<VectorPairing>("VectorPairing");
    check_schema::<VectorMismatch>("VectorMismatch");
    check_schema::<GridAttachment>("GridAttachment");
    check_schema::<SkippedCoordinates>("SkippedCoordinates");
    check_schema::<MessageGroup>("MessageGroup");
    check_schema::<GroupDimension>("GroupDimension");
    check_schema::<GroupDimensionKind>("GroupDimensionKind");
    check_schema::<GroupValue>("GroupValue");
    check_schema::<GroupCell>("GroupCell");
    check_schema::<GridField>("GridField");
    check_schema::<VectorPair>("VectorPair");
    check_schema::<LonLatVectors>("LonLatVectors");
    check_schema::<VectorOptions>("VectorOptions");
    check_schema::<LeftOutArray>("LeftOutArray");
    check_schema::<LeftOutCause>("LeftOutCause");
    check_schema::<CoordinateAxis>("CoordinateAxis");
    check_schema::<Unreadable>("Unreadable");
    check_schema::<CandidateOptions>("CandidateOptions");
    check_schema::<WindowRequest>("WindowRequest");
    check_schema::<WindowPlan>("WindowPlan");
    check_schema::<ChunkRef>("ChunkRef");
    check_schema::<ShardIndexRef>("ShardIndexRef");
    check_schema::<InnerChunkRef>("InnerChunkRef");
    check_schema::<IndexLocation>("IndexLocation");
    check_schema::<ReportMessage>("ReportMessage");
    check_schema::<ReportTime>("ReportTime");
    check_schema::<ReportRefusal>("ReportRefusal");
    check_schema::<Report>("Report");
    check_schema::<ReportEntry>("ReportEntry");
    check_schema::<ReportValue>("ReportValue");
    check_schema::<ElementKey>("ElementKey");
    check_schema::<ElementKind>("ElementKind");
    check_schema::<ReportElement>("ReportElement");
    check_schema::<ReportElements>("ReportElements");
    check_schema::<SkippedReports>("SkippedReports");
    check_schema::<FeatureType>("FeatureType");
    check_schema::<PointFeatures>("PointFeatures");
    check_schema::<PointsRequest>("PointsRequest");
    check_schema::<PlanItem>("PlanItem");
    check_schema::<PlanRange>("PlanRange");
    check_schema::<Address>("Address");
    check_schema::<Expectation>("Expectation");
    check_schema::<ParameterId>("ParameterId");
    check_schema::<LevelSpec>("LevelSpec");
    check_schema::<Surface>("Surface");
    check_schema::<Query>("Query");
    check_schema::<SourceSpec>("SourceSpec");
    check_schema::<Candidate>("Candidate");

    assert_covers_every_wire_type(
        "no_wire_schema_hides_an_optional_element_array",
        SCHEMA_CHECKED,
    );
}

/// The wire types the schema test covers — see [`assert_covers_every_wire_type`].
const SCHEMA_CHECKED: &[&str] = &[
    "ViewSpec",
    "ViewSource",
    "ViewSelection",
    "MessageIdentity",
    "ViewColormap",
    "ViewMode",
    "ViewRange",
    "ViewProjection",
    "ViewCamera",
    "ViewOverlays",
    "ViewLayer",
    "ViewContours",
    "ViewArrows",
    "ViewCompare",
    "ViewAnimation",
    "ViewPlots",
    "Georef",
    "Field",
    "DisplayField",
    "Line",
    "MessageInfo",
    "MessageListing",
    "ListedGrid",
    "UnstructuredGridInfo",
    "CombineOpInfo",
    "Warped",
    "Probe",
    "FullDetail",
    "MessageProbe",
    "ValueOrigin",
    "ProbeMethod",
    "ProbeSource",
    "ProbeProvenance",
    "Isoline",
    "LonLatIsoline",
    "ColorRange",
    "RangeSource",
    "OutOfRange",
    "RangeRefusal",
    "RangeRefusalReason",
    "RangeEnd",
    "Stats",
    "Values",
    "Raster",
    "Error",
    "ErrorLocation",
    "Finding",
    "Rule",
    "Reference",
    "RenderOptions",
    "DecodeOptions",
    "DisplayDecodeOptions",
    "SliceRequest",
    "LineRequest",
    "Selection",
    "Pick",
    "MessageFilter",
    "KeyCondition",
    "WarpOptions",
    "PaletteOptions",
    "PaletteSubject",
    "PaletteDefault",
    "PaletteReason",
    "ContourOptions",
    "Projection",
    "ProjectionPreset",
    "Orientation",
    "ComponentFrame",
    "FrameBasis",
    "SourceFormat",
    "Dtype",
    "AxisUnits",
    "Affine",
    "Placement",
    "GridSupport",
    "Identification",
    "MessageFingerprint",
    "SurfaceCodes",
    "LevelCoordinate",
    "StatisticalStep",
    "SpectralTruncation",
    "Addressing",
    "DimensionInfo",
    "VariableInfo",
    "AxisValues",
    "CoordinatesWithGaps",
    "Vertical",
    "Positive",
    "VectorPairing",
    "VectorMismatch",
    "GridAttachment",
    "SkippedCoordinates",
    "MessageGroup",
    "GroupDimension",
    "GroupDimensionKind",
    "GroupValue",
    "GroupCell",
    "GridField",
    "VectorPair",
    "LonLatVectors",
    "VectorOptions",
    "LeftOutArray",
    "LeftOutCause",
    "CoordinateAxis",
    "Unreadable",
    "CandidateOptions",
    "WindowRequest",
    "WindowPlan",
    "ChunkRef",
    "ShardIndexRef",
    "InnerChunkRef",
    "IndexLocation",
    "ReportMessage",
    "ReportTime",
    "ReportRefusal",
    "Report",
    "ReportEntry",
    "ReportValue",
    "ElementKey",
    "ElementKind",
    "ReportElement",
    "ReportElements",
    "SkippedReports",
    "FeatureType",
    "PointFeatures",
    "PointsRequest",
    "PlanItem",
    "PlanRange",
    "Address",
    "Expectation",
    "ParameterId",
    "LevelSpec",
    "Surface",
    "Query",
    "SourceSpec",
    "Candidate",
];

/// A type that carries the engine's own `Vec<Option<f64>>` across the seam.
/// Exists only to be rejected.
#[derive(schemars::JsonSchema)]
#[allow(dead_code)]
struct NonConformingSchema {
    values: Vec<Option<f64>>,
}

/// The schema rule, shown failing.
#[test]
fn the_schema_rule_rejects_an_optional_element_array() {
    let bad = serde_json::to_value(schemars::schema_for!(NonConformingSchema))
        .expect("the schema is JSON");
    assert!(
        describes_an_optional_element_array(&bad),
        "the rule must reject a Vec<Option<f64>> field, or it checks nothing"
    );

    // The control: the conforming shape the same data takes on the wire.
    let good = serde_json::to_value(schemars::schema_for!(Warped)).expect("the schema is JSON");
    assert!(!describes_an_optional_element_array(&good));
}

/// `Georef::scan` is `fieldglass_core::Scan`, described by hand because `core`
/// cannot derive `JsonSchema`. Its wire casing therefore has to be asserted
/// here rather than derived from an attribute the scanner can read.
#[test]
fn the_core_types_on_the_wire_are_camel_cased() {
    let scan = serde_json::to_value(fieldglass::Scan::new(true, false, true)).expect("serializes");
    let keys: BTreeSet<&str> = scan
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from(["iNegative", "jPositive", "jConsecutive"]),
        "Scan crosses the wire beside camelCase DTOs and must match them"
    );
}

// ---------------------------------------------------------------------------
// The checked-in schema (#574)
// ---------------------------------------------------------------------------

/// The host contract as one JSON Schema document, relative to this crate's
/// manifest directory (which cargo makes the working directory of a test).
///
/// `tools/gen_api_declarations.py` reads this file and writes the TypeScript
/// declarations both hosts ship, and its `--check` is the drift gate for that
/// half. This test is the drift gate for the other half: the file is what the
/// Rust types describe *now*.
const SCHEMA_PATH: &str = "schema/api.schema.json";

/// Set to rewrite [`SCHEMA_PATH`] rather than compare against it.
const UPDATE_SCHEMA_ENV: &str = "FIELDGLASS_UPDATE_SCHEMA";

/// The option types: what a host **sends**. Every other type in the schema is
/// what a host **receives**.
///
/// The direction decides how a field's optionality reads, and the difference is
/// real. A returned DTO always carries every key, with `null` for a Rust `None`
/// (#574, decided 2026-09-29), so it is described by `schemars`' *serialize*
/// contract, in which every field is required and an `Option` is `T | null`. An
/// option object is read with `#[serde(default)]`, so a key a host leaves out
/// is a default rather than an error: the *deserialize* contract, in which
/// those fields are not required.
///
/// The planner's `PlanItem` is the one type a host sends *back*: it hands the
/// item it was given to `verifyEnvelope`. It is registered as returned, because
/// what a host passes back is the object it received, with every key present.
const SENT: &[&str] = &[
    "DecodeOptions",
    "DisplayDecodeOptions",
    "SliceRequest",
    "LineRequest",
    "Selection",
    "Pick",
    "MessageFilter",
    "KeyCondition",
    "WarpOptions",
    "PaletteOptions",
    "PaletteSubject",
    "ContourOptions",
    "RenderOptions",
    "VectorOptions",
    // The pair arrows are drawn from, and the field each side names (#2201).
    "VectorPair",
    "GridField",
    "CandidateOptions",
    "Query",
    "SourceSpec",
    // A view is a document a host writes, saves and hands back (#1528): read
    // with every key but its version optional, so a view a few lines long is
    // one. `read_view` requires the version itself.
    "ViewSpec",
    // BUFR's points (#1997): `message` may be left out for every message.
    "PointsRequest",
];

/// Wire types that are deliberately not in the schema, with the reason.
///
/// Each is `core`'s, and `core` does not derive `JsonSchema` (the reason
/// `Georef::scan` has a hand-written schema). The browser host builds its
/// palette object field by field, with a `Uint8Array` lookup table. The
/// enums are restated by name in `vocabulary`, as definitions the fields
/// that carry them refer to.
const NOT_IN_SCHEMA: &[(&str, &str)] = &[
    (
        "Severity",
        "core's type; restated by name, as a definition `Finding.severity` \
         refers to, in `vocabulary::SeveritySchema`",
    ),
    (
        "ReaderAction",
        "core's type; restated by name, as a definition `Finding.action` \
         refers to, in `vocabulary::ReaderActionSchema`",
    ),
    (
        "Palette",
        "core's type; the wasm host builds its palette object by hand, with typed arrays",
    ),
    (
        "ScaleMode",
        "core's type; restated by name, as a definition the option fields' \
         schemas refer to, in `vocabulary::ScaleModeSchema`, and crosses as the \
         `scale` string of the palette object",
    ),
    (
        "Resampling",
        "core's type; restated by name, as a definition the option fields' \
         schemas refer to, in `vocabulary::ResamplingSchema`",
    ),
];

/// The schema's top-level key that lists the root types by the umbrella feature
/// a host needs to bind them: `{"always": [...], "fetchplan": [...], "zarr":
/// [...]}`, where `always` is every build.
///
/// The browser package ships two entries (#1158): the default one, without the
/// planner and Zarr stores, and `@fieldglass/wasm/full` with both. Each entry's
/// `.d.ts` declares only what it contains, so `tools/gen_api_declarations.py`
/// splits the declarations along this list: the default file holds what the
/// `always` roots reach, and a feature's file what its own roots reach beyond
/// that. Nested definitions such as `Dialect` follow the roots that reach them.
///
/// The list is not taken on trust: each root is held to the module its type is
/// declared in ([`feature_of_module`]).
const FEATURE_ROOTS_KEY: &str = "x-fieldglass-feature-roots";

/// The keyword on a returned type's property that was added in a release after
/// the type itself shipped, with that release: `"0.6.1"` (#1552).
///
/// A returned object carries every key (#574), but a host can also hand one
/// back (`MessageInfo` to `verifyMessage`) that it kept from the earlier
/// release, without the key. So the property is left out of `required`, and
/// `tools/gen_api_declarations.py` declares it `key?: T | null`: still `null`
/// on everything this version returns, and absent from an older object
/// without a type error. The Rust field is an `Option` with
/// `#[serde(default)]`, so the older object also deserializes, as `None`.
/// Recorded on the field with `schemars(extend(...))`; [`api_schema`] drops it
/// from `required`, and [`every_returned_field_is_required_in_the_schema`]
/// excuses it and nothing else. [`added_in_keys`] holds every marked key, at
/// any depth, to the shape the declarations need. Optional is for what a host
/// sends back only: the extension's `api-wire.test.ts` still requires the key
/// on every object the addon returns (#1577).
const ADDED_IN_KEY: &str = "x-fieldglass-added-in";

/// Drop from every `required` list in `v` the properties marked
/// [`ADDED_IN_KEY`], at any depth (a struct variant's object is nested).
fn release_added_keys(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(map) => {
            let added: Vec<String> = map
                .get("properties")
                .and_then(|p| p.as_object())
                .map(|props| {
                    props
                        .iter()
                        .filter(|(_, sub)| sub.get(ADDED_IN_KEY).is_some())
                        .map(|(key, _)| key.clone())
                        .collect()
                })
                .unwrap_or_default();
            if let Some(serde_json::Value::Array(required)) = map.get_mut("required") {
                required.retain(|k| !k.as_str().is_some_and(|k| added.iter().any(|a| a == k)));
            }
            for child in map.values_mut() {
                release_added_keys(child);
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(release_added_keys),
        _ => {}
    }
}

/// The feature whose module declares `T`: `"fetchplan"`, `"zarr"`, or
/// `"always"` for one every build has. Each root's registration is held to it,
/// so a planner or Zarr type registered as one every build binds fails instead
/// of reaching the default package's declarations, and the reverse.
///
/// The planner's types are declared in `fieldglass-fetchplan` or the umbrella's
/// `fetchplan` module, both behind `fetchplan`; Zarr's in `fieldglass-zarr` or
/// the umbrella's `session::window`, behind `zarr`. Every-build types come only
/// from the crates [`ALWAYS_CRATES`] names. A type from any other crate answers
/// `"unknown crate"`, which no registration matches, so a type from a crate the
/// umbrella gates behind a new feature cannot land in the default package's
/// declarations by falling through.
///
/// The path is [`std::any::type_name`]'s, whose exact text Rust does not
/// promise. A toolchain that changed it fails the registration loudly, which is
/// the safe direction.
fn feature_of_module<T: ?Sized>() -> &'static str {
    let path = std::any::type_name::<T>();
    let krate = path.split("::").next().unwrap_or_default();
    match krate {
        "fieldglass_fetchplan" => "fetchplan",
        "fieldglass_zarr" => "zarr",
        "fieldglass" if path.starts_with("fieldglass::fetchplan::") => "fetchplan",
        "fieldglass" if path.starts_with("fieldglass::session::window::") => "zarr",
        "fieldglass_bufr" => "bufr",
        "fieldglass" if path.starts_with("fieldglass::session::features::") => "bufr",
        k if ALWAYS_CRATES.contains(&k) => "always",
        _ => "unknown crate",
    }
}

/// The crates whose wire types every build of a host binds: the umbrella
/// (outside its `fetchplan` and `session::window` modules), core, and the three
/// readers the browser module always links. A crate added here is a claim that
/// no feature of the browser module gates it.
const ALWAYS_CRATES: &[&str] = &[
    "fieldglass",
    "fieldglass_core",
    "fieldglass_grib1",
    "fieldglass_grib2",
    "fieldglass_netcdf",
];

/// [`feature_of_module`] tells the three kinds apart, so the registration check
/// in [`api_schema`] can fail. Without the `zarr` answer a Zarr type registered
/// for every build would pass it.
#[test]
fn the_feature_of_a_root_is_read_off_its_module() {
    assert_eq!(feature_of_module::<PlanItem>(), "fetchplan");
    assert_eq!(feature_of_module::<Candidate>(), "fetchplan");
    assert_eq!(feature_of_module::<CandidateOptions>(), "fetchplan");
    assert_eq!(feature_of_module::<WindowPlan>(), "zarr");
    assert_eq!(feature_of_module::<WindowRequest>(), "zarr");
    assert_eq!(feature_of_module::<ShardIndexRef>(), "zarr");
    assert_eq!(feature_of_module::<PointFeatures>(), "bufr");
    assert_eq!(feature_of_module::<PointsRequest>(), "bufr");
    assert_eq!(feature_of_module::<ReportMessage>(), "bufr");
    assert_eq!(feature_of_module::<MessageInfo>(), "always");
    assert_eq!(feature_of_module::<Error>(), "always");
    // A Zarr crate's own type is Zarr's, and a crate on no list matches no
    // registration rather than defaulting to every build.
    assert_eq!(
        feature_of_module::<fieldglass_zarr::ZarrStore<fieldglass_core::MemoryObjects>>(),
        "zarr"
    );
    assert_eq!(feature_of_module::<serde_json::Value>(), "unknown crate");
}

/// Rebuild every object with its keys in sorted order.
///
/// Not cosmetic. `serde_json`'s map keeps insertion order when any crate in
/// the build turns on its `preserve_order` feature, and sorts by key otherwise,
/// and feature unification means `cargo test -p fieldglass` and `cargo test
/// --workspace` need not agree on which. A file one of them wrote and the other
/// called drift would be a gate that fails at random.
fn canonical(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let sorted: BTreeMap<String, serde_json::Value> =
                map.into_iter().map(|(k, v)| (k, canonical(v))).collect();
            serde_json::Value::Object(sorted.into_iter().collect())
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(canonical).collect())
        }
        other => other,
    }
}

/// The schema of every wire type, as the file on disk should hold it, the
/// names of the types it was built from, and the names of the definitions the
/// returned (serialize-contract) generator produced.
///
/// Two generators, one per direction (see [`SENT`]), feeding one `$defs` table.
/// A type reachable from both directions must describe the same way in both, or
/// one name would mean two shapes. That is asserted rather than resolved,
/// because the fix is a decision about the type, not about the schema.
fn api_schema() -> (serde_json::Value, Vec<&'static str>, BTreeSet<String>) {
    use schemars::generate::SchemaSettings;

    let mut returned = SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator();
    let mut sent = SchemaSettings::draft2020_12()
        .for_deserialize()
        .into_generator();
    let mut roots: Vec<&'static str> = Vec::new();
    // The roots by the feature a host needs to bind them; see
    // [`FEATURE_ROOTS_KEY`].
    let mut by_feature: BTreeMap<&'static str, Vec<&'static str>> = BTreeMap::new();

    macro_rules! register {
        ($generator:ident [$feature:literal]: $($t:ident),* $(,)?) => {$(
            $generator.subschema_for::<$t>();
            roots.push(stringify!($t));
            assert_eq!(
                feature_of_module::<$t>(), $feature,
                "{} ({}) is registered for feature {:?}, but the module that declares \
                 it belongs to another",
                stringify!($t), std::any::type_name::<$t>(), $feature,
            );
            by_feature.entry($feature).or_default().push(stringify!($t));
        )*};
    }
    register!(returned ["always"]:
        SourceFormat, Dtype, AxisUnits, Affine, Placement, GridSupport, Georef, Values, Stats, Field, DisplayField, Line,
        MessageInfo, MessageListing, ListedGrid, UnstructuredGridInfo, Identification, MessageFingerprint, SurfaceCodes, LevelCoordinate, StatisticalStep, Addressing, DimensionInfo, VariableInfo, AxisValues, CoordinatesWithGaps, Vertical, Positive, VectorPairing, VectorMismatch, LeftOutArray, LeftOutCause, CoordinateAxis, Unreadable,
        MessageGroup, GroupDimension, GroupDimensionKind, GroupValue, GroupCell,
        GridAttachment, SkippedCoordinates,
        LonLatVectors, FrameBasis,
        CombineOpInfo, Warped, Probe, MessageProbe, FullDetail, SpectralTruncation, Isoline, LonLatIsoline,
        ValueOrigin, ProbeMethod, ProbeSource, ProbeProvenance,
        Error, ErrorLocation, Finding, Rule, Reference, Raster, ColorRange, RangeSource, OutOfRange, RangeRefusal, RangeRefusalReason, RangeEnd,
        PaletteDefault, PaletteReason,
    );
    register!(returned ["fetchplan"]:
        PlanItem, PlanRange, Address, Expectation, ParameterId, LevelSpec, Surface, Candidate,
    );
    register!(returned ["zarr"]: WindowPlan, ChunkRef, ShardIndexRef, InnerChunkRef, IndexLocation);
    register!(returned ["bufr"]:
        ReportMessage, ReportTime, ReportRefusal, Report, ReportEntry, ReportValue, ElementKey,
        ElementKind, ReportElement, ReportElements, SkippedReports, FeatureType, PointFeatures,
    );
    register!(sent ["always"]:
        DecodeOptions, DisplayDecodeOptions, SliceRequest, LineRequest, Selection, Pick, MessageFilter, KeyCondition, WarpOptions, PaletteOptions, ContourOptions, RenderOptions, VectorOptions, Projection, ProjectionPreset, Orientation, ComponentFrame,
        ViewSpec, ViewSource, ViewSelection, MessageIdentity, ViewColormap, ViewMode, ViewRange, ViewProjection, ViewCamera, ViewOverlays, ViewLayer, ViewContours, ViewArrows, ViewCompare, ViewAnimation, ViewPlots,
        PaletteSubject, VectorPair, GridField,
    );
    register!(sent ["fetchplan"]: CandidateOptions, Query, SourceSpec);
    register!(sent ["zarr"]: WindowRequest);
    register!(sent ["bufr"]: PointsRequest);
    for names in by_feature.values_mut() {
        names.sort_unstable();
    }

    let mut defs = sent.take_definitions(true);
    let returned_defs = returned.take_definitions(true);
    let returned_names: BTreeSet<String> = returned_defs.keys().cloned().collect();
    for (name, schema) in returned_defs {
        if let Some(other) = defs.get(&name) {
            assert_eq!(
                other, &schema,
                "{name} is both sent and returned, and its two contracts describe \
                 different shapes: one name would mean two types in the declarations"
            );
        }
        defs.insert(name, schema);
    }

    let mut document = serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Fieldglass host API",
        "description": "Generated from the wire types of the `fieldglass` crate by \
            `FIELDGLASS_UPDATE_SCHEMA=1 cargo test -p fieldglass --features bufr --test api_rules`; do not \
            edit by hand. `tools/gen_api_declarations.py` turns it into the TypeScript both \
            hosts ship. A returned type is the serialize contract (every key present, null \
            for none); an option type a host sends is the deserialize contract (a key left \
            out takes its default).",
        "$defs": defs,
        FEATURE_ROOTS_KEY: by_feature,
    });
    release_added_keys(&mut document);
    (canonical(document), roots, returned_names)
}

/// The checked-in schema is exactly what the Rust types describe, and it
/// describes every wire type.
///
/// With `FIELDGLASS_UPDATE_SCHEMA` set it rewrites the file and then **fails**,
/// the rule the conformance recording follows: a run that re-recorded has
/// verified nothing, and a variable left set in an environment must not turn
/// the gate into a no-op.
#[test]
fn the_checked_in_schema_is_what_the_types_describe() {
    let (schema, roots, _) = api_schema();
    let text = serde_json::to_string_pretty(&schema).expect("the schema serializes") + "\n";

    assert_covers_every_wire_type("the_checked_in_schema_is_what_the_types_describe", &roots);
    for (name, reason) in NOT_IN_SCHEMA {
        assert!(
            !reason.is_empty(),
            "{name} is left out of the schema with no reason"
        );
        assert!(
            FOREIGN_REEXPORTS
                .iter()
                .any(|(n, c, _)| n == name && *c == Class::Wire),
            "{name} is excused from the schema but is not a foreign wire type"
        );
    }
    let defs = schema["$defs"].as_object().expect("the schema has $defs");
    for root in &roots {
        assert!(
            defs.contains_key(*root),
            "{root} has no definition in the schema"
        );
    }
    for sent in SENT {
        assert!(
            roots.contains(sent),
            "{sent} is listed as sent but is not in the schema"
        );
    }

    if std::env::var_os(UPDATE_SCHEMA_ENV).is_some() {
        std::fs::create_dir_all("schema").expect("the schema directory is creatable");
        std::fs::write(SCHEMA_PATH, &text).expect("the schema is writable");
        panic!(
            "{SCHEMA_PATH} rewritten ({} definitions). Unset {UPDATE_SCHEMA_ENV}, run \
             `python3 tools/gen_api_declarations.py` to regenerate the declarations, and \
             run again to verify.",
            defs.len()
        );
    }

    let on_disk = std::fs::read_to_string(SCHEMA_PATH).unwrap_or_default();
    assert!(
        on_disk == text,
        "{SCHEMA_PATH} is not what the wire types describe. Regenerate it with \
         `{UPDATE_SCHEMA_ENV}=1 cargo test -p fieldglass --features bufr --test api_rules`, then run \
         `python3 tools/gen_api_declarations.py`."
    );
}

/// Calls `visit` with every object `schema` describes, at any depth, and the
/// path that names it: `Type` for the definition itself, `Type.field` for an
/// object nested inline under a property, and `Type[tag=variant]` for a
/// variant of an internally tagged enum (`#[serde(tag = "…")]`, the shape
/// `Error` takes), whose tag property holds a `const`.
///
/// "Object" here is any schema node with `properties`: the definition, a
/// struct variant inside `oneOf` / `anyOf`, an object under `items`, or one
/// nested inline under another property.
fn each_object(
    name: &str,
    schema: &serde_json::Value,
    visit: &mut dyn FnMut(&str, &serde_json::Map<String, serde_json::Value>),
) {
    fn walk(
        path: &str,
        v: &serde_json::Value,
        visit: &mut dyn FnMut(&str, &serde_json::Map<String, serde_json::Value>),
    ) {
        match v {
            serde_json::Value::Object(map) => {
                // An internally tagged variant names itself by its tag's const.
                let tagged = map
                    .get("properties")
                    .and_then(|p| p.as_object())
                    .and_then(|props| {
                        props.iter().find_map(|(key, sub)| {
                            sub.get("const")
                                .and_then(|c| c.as_str())
                                .map(|value| format!("{path}[{key}={value}]"))
                        })
                    });
                let path = tagged.as_deref().unwrap_or(path);
                if map.get("properties").is_some_and(|p| p.is_object()) {
                    visit(path, map);
                }
                for (key, child) in map {
                    // A property's own schema is reached through `properties`,
                    // so name the path after the property rather than the key.
                    if key == "properties" {
                        if let Some(props) = child.as_object() {
                            for (field, sub) in props {
                                walk(&format!("{path}.{field}"), sub, visit);
                            }
                        }
                    } else {
                        walk(path, child, visit);
                    }
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(path, item, visit);
                }
            }
            _ => {}
        }
    }
    walk(name, schema, visit);
}

/// The names in an object schema's `required` list.
fn required_of(map: &serde_json::Map<String, serde_json::Value>) -> BTreeSet<&str> {
    map.get("required")
        .and_then(|r| r.as_array())
        .map(|r| r.iter().filter_map(|k| k.as_str()).collect())
        .unwrap_or_default()
}

/// Every property of every object a returned definition describes, `Type.field`,
/// that the schema does not list as `required`.
///
/// Walks the whole definition ([`each_object`]), so an object nested inline,
/// such as a struct variant of an enum, is held to the same rule as the top
/// level, and a finding inside a tagged variant names it,
/// `Type[code=Variant].field`.
fn optional_returned_fields(name: &str, schema: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    each_object(name, schema, &mut |path, map| {
        let required = required_of(map);
        for (key, sub) in map["properties"].as_object().into_iter().flatten() {
            // A key added after its type shipped is optional on purpose
            // ([`ADDED_IN_KEY`]); [`added_in_keys`] holds it to its own rule.
            if !required.contains(key.as_str()) && sub.get(ADDED_IN_KEY).is_none() {
                out.push(format!("{path}.{key}"));
            }
        }
    });
    out
}

/// Whether a property's schema admits `null`: `"null"` among its `type`s, or
/// a `{"type": "null"}` member of its `anyOf` / `oneOf` (an `Option` of a
/// referenced type). The same test `tools/gen_api_declarations.py` applies to
/// a marked key.
fn admits_null(prop: &serde_json::Value) -> bool {
    let typed = match &prop["type"] {
        serde_json::Value::String(t) => t == "null",
        serde_json::Value::Array(types) => types.iter().any(|t| t == "null"),
        _ => false,
    };
    typed
        || ["anyOf", "oneOf"].iter().any(|k| {
            prop[*k]
                .as_array()
                .is_some_and(|members| members.iter().any(|m| m["type"] == "null"))
        })
}

/// Every property marked [`ADDED_IN_KEY`] in any object `schema` describes, at
/// any depth ([`each_object`]), as `Type.field`, and what is wrong with each
/// one that the declarations could not honor: a mark that names no release
/// (`major.minor.patch`), a key still `required` (an older object would not
/// type-check), or one that does not admit `null` (what this version sends for
/// a `None`).
fn added_in_keys(name: &str, schema: &serde_json::Value) -> (Vec<String>, Vec<String>) {
    let mut marked = Vec::new();
    let mut wrong = Vec::new();
    each_object(name, schema, &mut |path, map| {
        let required = required_of(map);
        for (key, prop) in map["properties"].as_object().into_iter().flatten() {
            let Some(release) = prop.get(ADDED_IN_KEY) else {
                continue;
            };
            let at = format!("{path}.{key}");
            let numbered = release.as_str().is_some_and(|r| {
                let parts: Vec<&str> = r.split('.').collect();
                parts.len() == 3
                    && parts
                        .iter()
                        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            });
            if !numbered {
                wrong.push(format!(
                    "{at}: {ADDED_IN_KEY} names a release, not {release}"
                ));
            }
            if required.contains(key.as_str()) {
                wrong.push(format!("{at} is still required"));
            }
            if !admits_null(prop) {
                wrong.push(format!(
                    "{at} is added after its type shipped but does not admit null"
                ));
            }
            marked.push(at);
        }
    });
    (marked, wrong)
}

/// Every field of a returned type is `required` in the schema (#817).
///
/// A returned DTO carries every key, with `null` for a `None` (#574, decided
/// 2026-09-29), and the TypeScript both hosts ship is generated from this
/// schema, so a field the schema leaves out of `required` becomes an optional
/// property: `undefined` in JavaScript where a `!== null` guard expects `null`,
/// the #288 shape. The source scanner refuses `skip_serializing` by name, but a
/// field can drop out of `required` other ways (a hand-written `JsonSchema`, an
/// attribute the scanner does not know), and the schema is what the
/// declarations are built from, so this checks the schema itself. A type only a
/// host sends ([`SENT`]) never reaches the returned generator and is not walked:
/// it is the deserialize contract. A type both sent and returned is walked,
/// since it is returned, and `api_schema` already holds its two shapes equal.
#[test]
fn every_returned_field_is_required_in_the_schema() {
    let (schema, _, returned_names) = api_schema();
    let defs = schema["$defs"].as_object().expect("the schema has $defs");
    let mut optional = Vec::new();
    for name in &returned_names {
        optional.extend(optional_returned_fields(name, &defs[name.as_str()]));
    }
    assert!(
        optional.is_empty(),
        "returned wire fields the schema makes optional, so the generated TypeScript \
         would read them as `undefined` rather than `null` (#574): {optional:?}"
    );
}

/// A key added after its type shipped ([`ADDED_IN_KEY`]) is the optional,
/// nullable key the declarations need for an older object, and is there:
/// `MessageInfo.originatingCentreCode` (#1552), added in 0.6.1,
/// `StatisticalStep`'s `increment`, `incrementType` and `incrementUnit`
/// (#1636) and `MessageInfo.derivedForecast` (#1850), added in 0.6.2, and
/// `MessageInfo.fieldInMessage` (#1840), `MessageInfo.subCentreCode`
/// (#1684), `MessageInfo.unstructuredGrid` (#420),
/// `MessageInfo.countsDisagree` (#2062), `GridSupport.sourceView` (#2083) and
/// `MessageInfo.placementRefusal` and `MessageInfo.gridTurned` (#2103,
/// #2119), `MessageInfo.displayLevel` and `MessageInfo.displayLevelType`
/// (#2328) and `MessageInfo.levelCoordinate` (#2565), added in 0.7.0. Every
/// marked
/// key, at any depth of any definition (a struct variant's field, an object
/// nested inline), admits `null` (what this version sends for a `None`), names
/// a release, and is out of `required`.
#[test]
fn a_key_added_after_its_type_shipped_is_optional_and_nullable() {
    let (schema, _, _) = api_schema();
    let mut marked = Vec::new();
    let mut wrong = Vec::new();
    for (name, def) in schema["$defs"].as_object().expect("the schema has $defs") {
        let (found, problems) = added_in_keys(name, def);
        marked.extend(found);
        wrong.extend(problems);
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(
        marked,
        [
            "Expectation.fieldInMessage",
            "GridSupport.sourceView",
            "MessageInfo.countsDisagree",
            "MessageInfo.derivedForecast",
            "MessageInfo.displayLevel",
            "MessageInfo.displayLevelType",
            "MessageInfo.fieldInMessage",
            "MessageInfo.gridTurned",
            "MessageInfo.levelCoordinate",
            "MessageInfo.originatingCentreCode",
            "MessageInfo.placementRefusal",
            "MessageInfo.subCentreCode",
            "MessageInfo.unstructuredGrid",
            "StatisticalStep.increment",
            "StatisticalStep.incrementType",
            "StatisticalStep.incrementUnit"
        ],
        "the keys marked {ADDED_IN_KEY} changed. For a new one, add it here and to the pin \
         in extension/src/test/suite/api-wire.test.ts (\"a returned message carries every \
         key added after its type shipped\", or for a `StatisticalStep` key \"a returned \
         statistical step carries the increment added after it shipped\"), and confirm the \
         addon sends it on every object it returns"
    );

    // And an older object without them reads back, as `None`.
    let older = MESSAGE_INFO_JSON
        .replace("\"originatingCentreCode\":98,", "")
        .replace("\"subCentreCode\":0,", "")
        .replace("\"unstructuredGrid\":UNSTRUCTURED,", "")
        .replace("\"fieldInMessage\":2,", "")
        .replace(
            "\"displayLevel\":\"2 m above ground\",\"displayLevelType\":\"heightAboveGround\",",
            "",
        )
        .replace(
            "\"levelCoordinate\":{\"kind\":\"height_above_ground\",\"meters\":2.0},",
            "",
        )
        .replace(
            "\"derivedForecast\":\"Standard deviation with respect to cluster mean\",",
            "",
        )
        .replace("GEOREF", GEOREF_JSON)
        .replace("FINGERPRINT", MESSAGE_FINGERPRINT_GRIB2_JSON)
        .replace(",\"sourceView\":true", "");
    assert!(!older.contains("originatingCentreCode"));
    assert!(!older.contains("sourceView"));
    assert!(!older.contains("subCentreCode"));
    assert!(!older.contains("unstructuredGrid"));
    assert!(!older.contains("fieldInMessage"));
    assert!(!older.contains("displayLevel"));
    assert!(!older.contains("levelCoordinate"));
    assert!(!older.contains("\"derivedForecast\":\""));
    let info: MessageInfo = serde_json::from_str(&older).expect("a pre-0.6.1 MessageInfo reads");
    assert_eq!(info.originating_centre_code, None);
    assert_eq!(info.sub_centre_code, None);
    assert_eq!(info.unstructured_grid, None);
    assert_eq!(info.derived_forecast, None);
    assert_eq!(info.field_in_message, None);
    assert_eq!(info.display_level, None);
    assert_eq!(info.display_level_type, None);
    assert_eq!(info.level_coordinate, None);
    assert_eq!(info.supports.source_view, None);
    assert_eq!(
        info.grid.as_ref().map(|g| g.supports.source_view),
        Some(None)
    );
    assert_eq!(info.forecast_hours, Some(6));
}

/// A `Vertical` kept from 0.6.2 has no `pascals` key (#2422) and still
/// reads, as not stated in pascals.
#[test]
fn a_vertical_without_pascals_still_reads() {
    let older = r#"{"positive":"down","logPressure":true}"#;
    let vertical: Vertical = serde_json::from_str(older).expect("a 0.6.2 Vertical reads");
    assert!(!vertical.pascals);
    assert!(vertical.log_pressure);
}

/// The rule above walks every depth, not only a definition's own properties: a
/// marked key on a struct variant of a tagged enum, on an object nested inline
/// under a property, and on an object under an array's `items` is found and
/// held to the same three checks as a top-level one (#1577).
///
/// Built through the serialize-contract generator [`api_schema`] uses, with the
/// mark recorded the way a real field records it. The generator lists every
/// field of a returned type as `required`, marked or not, so before
/// [`release_added_keys`] runs each marked key is reported still required, and
/// after it, at whatever depth, none is.
#[test]
fn the_added_in_rule_reaches_every_depth() {
    use schemars::generate::SchemaSettings;

    // Inlined, so each use is an object nested in `Outer` rather than a `$ref`
    // to a definition of its own.
    #[derive(serde::Serialize, schemars::JsonSchema)]
    #[serde(rename_all = "camelCase")]
    #[schemars(inline)]
    #[allow(dead_code)]
    struct Inner {
        // Marked well: optional, nullable, a release.
        #[serde(default)]
        #[schemars(extend("x-fieldglass-added-in" = "0.6.1"))]
        fine: Option<u32>,
        // Names no release.
        #[serde(default)]
        #[schemars(extend("x-fieldglass-added-in" = "soon"))]
        unnumbered: Option<u32>,
    }
    #[derive(serde::Serialize, schemars::JsonSchema)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    #[schemars(inline)]
    #[allow(dead_code)]
    enum Tagged {
        Plain {
            kept: u32,
        },
        Marked {
            // Not nullable, and still required.
            #[schemars(extend("x-fieldglass-added-in" = "0.6.1"))]
            late: u32,
        },
    }
    // A definition of its own, so an `Option` of it is `anyOf` a `$ref` and
    // `null` rather than a `type` list.
    #[derive(serde::Serialize, schemars::JsonSchema)]
    #[allow(dead_code)]
    struct Referenced {
        value: u32,
    }
    #[derive(serde::Serialize, schemars::JsonSchema)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code)]
    struct Outer {
        inline: Inner,
        tagged: Tagged,
        listed: Vec<Inner>,
        // Marked well, and nullable through `anyOf`.
        #[serde(default)]
        #[schemars(extend("x-fieldglass-added-in" = "0.6.1"))]
        referenced: Option<Referenced>,
    }

    let mut generator = SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator();
    let mut schema =
        serde_json::to_value(generator.root_schema_for::<Outer>()).expect("the schema serializes");
    assert!(
        schema["properties"]["referenced"]["anyOf"].is_array(),
        "the `anyOf` shape of a nullable reference is exercised"
    );
    // Sorted, since the walk follows the map's order, which serde_json's
    // `preserve_order` feature (unified in from elsewhere or not) decides.
    let sorted_marks = |schema: &serde_json::Value| {
        let (mut marked, mut wrong) = added_in_keys("Outer", schema);
        marked.sort();
        wrong.sort();
        (marked, wrong)
    };
    let every_mark = [
        "Outer.inline.fine",
        "Outer.inline.unnumbered",
        "Outer.listed.fine",
        "Outer.listed.unnumbered",
        "Outer.referenced",
        "Outer.tagged[kind=marked].late",
    ];

    let (marked, wrong) = sorted_marks(&schema);
    assert_eq!(marked, every_mark);
    let still_required: Vec<&str> = wrong
        .iter()
        .filter_map(|w| w.strip_suffix(" is still required"))
        .collect();
    assert_eq!(still_required, every_mark);

    release_added_keys(&mut schema);
    let (marked, wrong) = sorted_marks(&schema);
    assert_eq!(marked, every_mark);
    assert_eq!(
        wrong,
        [
            "Outer.inline.unnumbered: x-fieldglass-added-in names a release, not \"soon\"",
            "Outer.listed.unnumbered: x-fieldglass-added-in names a release, not \"soon\"",
            "Outer.tagged[kind=marked].late is added after its type shipped but does not \
             admit null",
        ],
    );
    // And the required rule, which excuses a marked key, still holds every
    // unmarked one at those depths.
    assert!(optional_returned_fields("Outer", &schema).is_empty());
}

/// The rule above catches what it is for: a returned field that skips
/// serializing its `None`, described by the serialize contract the way
/// [`api_schema`] describes every returned type.
#[test]
fn the_required_rule_rejects_a_skipped_field() {
    use schemars::generate::SchemaSettings;

    #[derive(serde::Serialize, schemars::JsonSchema)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code)]
    struct Returned {
        kept: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        skipped: Option<u32>,
    }
    #[derive(serde::Serialize, schemars::JsonSchema)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code)]
    enum Tagged {
        Variant {
            #[serde(skip_serializing_if = "Option::is_none")]
            inner: Option<u32>,
        },
    }

    let mut generator = SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator();
    let schema = serde_json::to_value(generator.root_schema_for::<Returned>())
        .expect("the schema serializes");
    assert_eq!(
        optional_returned_fields("Returned", &schema),
        ["Returned.skipped"]
    );
    let schema =
        serde_json::to_value(generator.root_schema_for::<Tagged>()).expect("the schema serializes");
    let found = optional_returned_fields("Tagged", &schema);
    assert!(
        found.iter().any(|f| f.ends_with(".inner")),
        "a struct variant's skipped field is found: {found:?}"
    );

    // An internally tagged enum, the shape `Error` takes: the path names the
    // variant through its tag.
    #[derive(serde::Serialize, schemars::JsonSchema)]
    #[serde(tag = "code", rename_all = "camelCase")]
    #[allow(dead_code)]
    enum Coded {
        First {
            kept: u32,
        },
        Second {
            #[serde(skip_serializing_if = "Option::is_none")]
            dropped: Option<u32>,
        },
    }
    let schema =
        serde_json::to_value(generator.root_schema_for::<Coded>()).expect("the schema serializes");
    assert_eq!(
        optional_returned_fields("Coded", &schema),
        ["Coded[code=second].dropped"]
    );
}

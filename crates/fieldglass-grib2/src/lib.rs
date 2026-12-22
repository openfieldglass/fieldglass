//! Reads GRIB edition 2 weather files in pure Rust: every message's metadata,
//! its values for every registered packing, and where its grid sits on the
//! Earth.
//!
//! A GRIB2 message describes itself in nine numbered sections (0 to 8, the
//! last being the end marker), and this crate reads all of them for the
//! metadata. It decodes the values of every packing in WMO's register, with no
//! C libraries and no build flags. The GRIB2 packing modes table shows each
//! one and how it's checked:
//! <https://github.com/openfieldglass/fieldglass#grib2-packing-modes>
//!
//! Most packings store one value per grid point, and they all decode through
//! [`Grib2Reader::decode_message_values`]. The rest have their own entry
//! points. A spherical-harmonic, or spectral, field stores waves around the
//! globe instead of grid values, and decodes to its coefficients through
//! [`Grib2Reader::decode_spectral_message`].
//! [`Grib2Reader::synthesize_spectral_global`] turns it back into the shared
//! latitude and longitude grid of [`fieldglass_core::global_grid`], and
//! [`Grib2Reader::synthesize_spectral_message`] takes a grid of your own. A
//! bi-Fourier field, the limited-area spectral form, decodes through
//! [`Grib2Reader::decode_bifourier_message`], and a field with a small matrix
//! at every point decodes through [`Grib2Reader::decode_matrix_message`].
//!
//! Those entry points all return the field as the message stores it, and two
//! layouts don't store the rectangle you'd expect. A reduced Gaussian or
//! lat/lon grid stores `sum(PL)` values, not the `Ni × Nj` its
//! [`GridDefinitionSection::dimensions`] reports, and a `j`-consecutive grid
//! (§3 Flag Table 3.4 bit 3) stores columns rather than rows.
//! [`Grib2Reader::decode_message_raster`] hands back the rectangle either way,
//! with [`GridDefinitionSection::raster_bounds`] as its extent, so the caller
//! never has to widen or turn the grid.
//!
//! [`Grib2Reader::decode_message_raster_with`] is the third grid-point decode,
//! after `decode_message_values` and `decode_message_raster`, and the one that
//! can answer coarsely. JPEG 2000 stores a field as a stack
//! of levels, each half the size of the one below, so a zoomed-out display can
//! have `ceil(Ni / 2^r) x ceil(Nj / 2^r)` points for a fraction of the work. It
//! hands back a [`ReducedRaster`], whose grid is derived rather than the
//! message's own. Its values are averages no GRIB message contains, so they're
//! for drawing, never for measuring. See [`ReducedRaster`].
//!
//! The error type every `Result` here returns ([`FieldglassError`]) and the
//! grid type [`GridGeometry`] converts into are re-exported from
//! `fieldglass-core`, so this crate can be the only Fieldglass dependency in
//! your manifest. So are the synthesis grid [`GlobalGrid`] and the shared WMO
//! sub-center lookups ([`lookup_centre`], [`lookup_sub_centre`]).
#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]
mod bms;
mod code_table;
mod display;
mod drs;
mod ds;
mod gds;
mod geometry;
mod ids;
/// §0, the Indicator Section: discipline, edition and total length.
mod is;
mod lus;
mod matrix;
mod pds;
/// The message scanner and the decode entry points over a whole file.
mod reader;
mod reduced_resolution;
mod rules;
mod section;
mod spectral;
mod tables;
mod tables_cct;
mod tables_constituent;
mod tables_ecmf;
mod tables_edzw;
mod tables_local;
mod tables_ncep;
/// Generated WMO master code tables (Table 4.2 / 4.4 / 4.5). Private: callers
/// go through [`tables`], which layers the curated entries over these.
mod tables_wmo;
mod tables_wmo_short;
mod template_ranges;

pub use display::{
    RunSeries, StatisticalWindow, TimeWindow, forecast_display, forecast_hours, level_type_str,
    level_value_str, product_forecast_display, scaled_value_text, statistical_window,
};
pub use drs::{
    BiFourierPackingTemplate, CcsdsPackingTemplate, ComplexPackingTemplate,
    ComplexSpatialDiffTemplate, DataRepresentationSection, DataRepresentationTemplate,
    IeeePackingTemplate, Jpeg2000PackingTemplate, LogPreprocessingPackingTemplate,
    MatrixSimplePackingTemplate, PngPackingTemplate, RunLengthPackingTemplate,
    SecondOrderPackingTemplate, SimplePackingTemplate, SpectralComplexPackingTemplate,
    SpectralSimplePackingTemplate,
};
// The `fieldglass_core` types this crate's own signatures name (#537), so a
// consumer needs no direct dependency on `fieldglass-core` — and cannot
// accidentally take one without `default-features = false`, which would
// re-enable `render` and `fs` across the whole dependency graph. The three
// parameter structs are here because three §3 templates hand one back by
// value: `LambertAzimuthalTemplate::projection_params`,
// `TransverseMercatorTemplate::projection_params` and
// `SpaceViewTemplate::scan_grid`. The other families reach a consumer through
// [`GridGeometry`], whose payload types are core's own API rather than this
// crate's, and are not re-exported here.
// `CornerPair` is here because `GridDefinitionSection::bounds` and
// `raster_bounds` hand one back, so reading a grid's declared corners means
// naming it (#553).
// `GlobalGrid` is the grid `synthesize_spectral_global` hands back beside the
// synthesized field, so reading either means naming it (#546);
// `SynthesizedField` is the pair `synthesize_message_global` hands back, for the
// same reason (#580). `SpectralTruncation` is what `synthesis_truncation`
// answers, the label a band-limited map carries (#637). `ByteSource` is what
// `Grib2Reader` reads through and `ByteRange` is how a message records its
// sections, so a caller bringing its own source, or reading a message's ranges,
// names both (#697).
// `GridFingerprint` is what `GridDefinitionSection::fingerprint` holds (#962).
pub use fieldglass_core::sht::SpectralTruncation;
pub use fieldglass_core::{
    ByteRange, ByteSource, CornerPair, FieldglassError, FieldglassErrorLocation, Finding,
    GeostationaryParams, GlobalGrid, GridFingerprint, GridGeometry, LambertAzimuthalParams, Rule,
    SynthesizedField, TransverseMercatorParams,
};
pub use gds::{
    BiFourierTemplate, GaussianTemplate, GridDefinitionSection, GridTemplate, HealpixTemplate,
    LambertAzimuthalTemplate, LambertTemplate, LatLonTemplate, MercatorTemplate,
    PolarStereographicTemplate, RotatedLatLonTemplate, SCAN_ALTERNATE_ROWS, SCAN_J_CONSECUTIVE,
    SpaceViewTemplate, SphericalHarmonicTemplate, TransverseMercatorTemplate, UnstructuredTemplate,
};
pub use ids::IdentificationSection;
pub use is::IndicatorSection;
/// Every rule of GRIB2 this crate's reader can cite in a finding or a
/// refusal, in id order (ADR-0022).
pub use rules::RULES;
// The §0 parser and its length are `pub` for one sibling, hidden from the docs
// and not part of this crate's API (#2085): the `fieldglass` crate's
// `Session::decode_display_prefix` reads §0 to tell a whole message from a
// prefix of one. The umbrella is published, so `pub(crate)` would cut it off;
// it pins this crate's exact version, so it can rely on an item outside the
// API. A caller reads a message's §0 through `Grib2Message::is`.
#[doc(hidden)]
pub use is::{INDICATOR_SECTION_LEN, parse_indicator};
pub use pds::{
    ConstituentTemplate, EnsembleBlock, FixedSurface, HorizontalProductCommon,
    ProductDefinitionSection, ProductTemplate, ScaledLimit, SharedLayoutTemplate,
    StatisticalProcessing, Template40, Template48, Template411, TimeRangeSpec, TypedInterval,
    scaled_value_f64,
};
pub use reader::{
    Grib2Message, Grib2Reader, MatrixField, MessagePrefix, UnstructuredAxis, UnstructuredCoordinate,
};
pub use reduced_resolution::{RasterOptions, ReducedRaster};
pub use spectral::{BiFourierCoefficients, SpectralCoefficients};
pub use tables::{
    Originator, is_named_surface, lookup_data_type, lookup_derived_forecast, lookup_discipline,
    lookup_earth_shape, lookup_ensemble_type, lookup_fixed_surface, lookup_generating_process_type,
    lookup_grid_template, lookup_parameter, lookup_production_status,
    lookup_reference_time_significance, lookup_statistical_process, lookup_time_range_unit,
    time_range_unit_seconds, unresolved_parameter,
};
/// Originating centers come from the generated CCT table (#440), not the
/// hand-written `tables` module. The sub-center lookup is WMO Common Code
/// Table C-12, shared with GRIB1 and kept in `fieldglass-core`; it is
/// re-exported beside the center lookup so a consumer rendering a message
/// header needs no `fieldglass-core` line of its own.
pub use tables_cct::{lookup_centre, lookup_sub_centre};
pub use tables_constituent::{constituent_type_code, lookup_constituent_type};
pub use tables_local::{LOCAL_TABLE_CENTRES, LocalTableCentre};

/// Compiles and runs the README's usage snippet as a doc test, so the crate's
/// crates.io front page cannot drift from the API it describes (#539).
///
/// `#[cfg(doctest)]` is what keeps this out of every other build: rustdoc sets
/// it when it collects doc tests and nothing else does, so the type itself is
/// never compiled into the library.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeSnippet;

/// The API this crate keeps internal stays internal (#1076): each
/// `compile_fail` block below must fail to compile. Stable rustdoc does not
/// check the error code a block names, so a block passes on any failure at
/// all. Each is therefore followed by a twin that takes the public route
/// instead and compiles, which is what makes the failing block evidence
/// about the internal name rather than about a typo beside it.
/// Collected only by `cargo test --doc`, like [`ReadmeSnippet`].
///
/// The reader's message list is read through `messages()`.
///
/// ```compile_fail,E0616
/// fn count(reader: &fieldglass_grib2::Grib2Reader) -> usize {
///     reader.messages.len()
/// }
/// ```
///
/// The public route compiles.
///
/// ```
/// fn count(reader: &fieldglass_grib2::Grib2Reader) -> usize {
///     reader.messages().len()
/// }
/// ```
///
/// A message's sections are read through accessors.
///
/// ```compile_fail,E0616
/// fn offset(message: &fieldglass_grib2::Grib2Message) -> u64 {
///     message.byte_offset
/// }
/// ```
///
/// The public route compiles.
///
/// ```
/// fn offset(message: &fieldglass_grib2::Grib2Message) -> u64 {
///     message.byte_offset()
/// }
/// ```
///
/// The section parsers are internal.
///
/// ```compile_fail,E0432
/// use fieldglass_grib2::parse_data_representation;
/// ```
///
/// The public route compiles.
///
/// ```
/// use fieldglass_grib2::DataRepresentationSection;
/// ```
///
/// So are the modules that used to be public.
///
/// ```compile_fail,E0603
/// use fieldglass_grib2::gds::GridDefinitionSection;
/// ```
///
/// The public route compiles.
///
/// ```
/// use fieldglass_grib2::GridDefinitionSection;
/// ```
#[cfg(doctest)]
struct InternalApi;

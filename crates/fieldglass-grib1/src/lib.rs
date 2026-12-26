//! Reads GRIB edition 1 weather files in pure Rust: every message's metadata,
//! its values, and where its grid sits on the Earth.
//!
//! A GRIB1 file is a list of messages, and each message holds one field: what
//! it is and when it's for, the grid it sits on, which points have a value,
//! and the packed values themselves. `Grib1Reader` finds every message and
//! reads those sections. It decodes the packings in real use: simple, IEEE
//! floating point, ECMWF complex, second-order in both the classic and general
//! extended forms (with spatial differencing and rows that alternate
//! direction), the `matrixOfValues` form, and spherical-harmonic coefficients.
//!
//! A spherical-harmonic, or spectral, field stores waves around the globe
//! instead of grid values. [`Grib1Reader::synthesize_spectral_global`] turns
//! it back into a latitude and longitude grid so it can be drawn rather than
//! only listed. That grid is the shared one in
//! [`fieldglass_core::global_grid`], so a host doesn't have to invent one, and
//! [`Grib1Reader::synthesize_spectral_message`] takes a grid of your own if you
//! want one.
//!
//! [`GridDescription`] covers regular and rotated latitude and longitude,
//! Gaussian, polar stereographic, Lambert conformal, and the reduced
//! (quasi-regular) latitude and longitude and Gaussian grids whose rows have
//! different widths. A message with no grid description at all is matched to
//! the common predefined global grids by their ON388 catalog number. Every
//! grid reports the corners and geometry `fieldglass_core::projection` needs to
//! place it on a map.
//!
//! Two layouts don't store the rectangle you'd expect. A reduced grid stores
//! `sum(PL)` values, not the `Ni × Nj` its [`GridDescription::dimensions`]
//! reports, and a `j`-consecutive grid ([`ScanningMode::j_consecutive`]) stores
//! columns rather than rows. [`Grib1Reader::decode_message_raster`] hands back
//! the rectangle either way, with [`GridDescription::raster_bounds`] as its
//! extent. [`Grib1Reader::decode_message_values`] is the field exactly as the
//! message stores it. `decode_message_raster` does the widening and the
//! transpose for you.
//!
//! A message goes to one of three decode methods, and its packing label alone
//! doesn't say which. [`Grib1Reader::try_message_kind`] does. The grid rules a file
//! only implies (the scan direction behind unsigned `Dx` and `Dy`, the ±60°
//! true-scale latitude GRIB1 never writes down, whether a message has a raster
//! at all) live on [`GridDescription`] and its per-family structs, so each
//! caller doesn't have to work them out.
//!
//! The error type every `Result` here returns ([`FieldglassError`]) and the
//! grid type [`GridGeometry`] converts into are re-exported from
//! `fieldglass-core`, so this crate can be the only Fieldglass dependency in
//! your manifest. So are the synthesis grid [`GlobalGrid`] and the shared WMO
//! sub-center lookups ([`lookup_centre`], [`lookup_sub_centre`]).
//!
//! The decoders are checked against ecCodes: `tests/eccodes_reference.rs`
//! walks every committed test file and compares its metadata and decoded
//! values with a saved snapshot, so a packing bug fails the tests instead of
//! turning up as a plausible-looking picture.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]
/// Section 4, the Binary Data Section: its header and the value decode.
mod bds;
/// Section 3, the Bit Map Section: which grid points carry a value.
mod bms;
/// Section 2, the Grid Description Section: one struct per grid family.
mod gds;
mod geometry;
/// Section 0, the Indicator Section: message length and edition.
mod is;
mod packing;
/// Section 1, the Product Definition Section: what the field is, and when.
mod pds;
mod predefined;
/// The message scanner and the decode entry points over a whole file.
mod reader;
/// WMO ON388 Table 2 parameter lookup, international and center-local.
mod tables;
mod tables_cct;
mod tables_local;

// The BDS header and what `Grib1Reader::bds_header` returns are `pub` only
// for this crate's integration tests: `tests/eccodes_reference.rs` compares
// the §4 keys against eccodes, and the packing tests check that a fixture
// carries the flags they mean to exercise. Integration tests can't see
// `pub(crate)`, so these are hidden from the docs instead, and are not part of
// the crate's API (#2085). A caller wants `Grib1Reader::try_packing_label`.
#[doc(hidden)]
pub use bds::{BdsHeader, ComplexExtendedHeader, SphericalExtendedHeader};
pub use gds::{
    GaussianGrid, GridDescription, LambertGrid, LatLonGrid, PolarStereoGrid, ReducedGaussianGrid,
    ReducedLatLonGrid, ResolutionFlags, RotatedLatLonGrid, ScanningMode, SphericalHarmonicGrid,
};
// The `fieldglass_core` types this crate's own signatures name (#537), so a
// consumer needs no direct dependency on `fieldglass-core` — and cannot
// accidentally take one without `default-features = false`, which would
// re-enable `render` and `fs` across the whole dependency graph.
// `expand_reduced_to_regular` predates the rest: it lives in core because
// GRIB2's reduced-grid decode needs it too (#503), and the path stays here
// because callers of this crate have it.
// `StoredRuns` was public for the packing trait, which is internal since
// #1076; it stays, as removing it would break a caller for no gain.
// `CornerPair` likewise: `GridDescription::bounds` and `raster_bounds` hand one
// back, so reading a grid's declared corners means naming it (#553).
// `GlobalGrid` is the grid `synthesize_spectral_global` hands back beside the
// synthesized field, so reading either means naming it (#546);
// `SynthesizedField` is the pair `synthesize_message_global` hands back, for the
// same reason (#580). `SpectralTruncation` is what `synthesis_truncation`
// answers, the label a band-limited map carries (#637). `ByteSource` is what
// `Grib1Reader` reads through and `ByteRange` is how a message records its
// sections, so a caller bringing its own source, or reading a message's ranges,
// names both (#697).
/// The shared allocation cap this crate's own cap is built from (#707), so a
/// consumer of this crate alone can name the bar every reader is held to
/// without a `fieldglass-core` line of its own.
pub use fieldglass_core::MAX_FIELD_POINTS;
pub use fieldglass_core::sht::SpectralTruncation;
pub use fieldglass_core::{
    ByteRange, ByteSource, CornerPair, FieldglassError, FieldglassErrorLocation, GlobalGrid,
    GridGeometry, StoredRuns, SynthesizedField, expand_reduced_to_regular,
};
pub use is::IndicatorSection;
pub use packing::spherical::SpectralCoefficients;
pub use pds::ProductDefinition;
pub use predefined::predefined_grid;
pub use reader::{
    Grib1Message, Grib1MessageKind, Grib1Reader, MAX_GRID_POINTS, MatrixField, forecast_display,
    forecast_display_with_number_included, forecast_hours, forecast_hours_with_number_included,
    forecast_seconds, forecast_seconds_with_number_included, level_coded_missing, level_numbers,
    level_type_str, level_unit, level_value, level_value_str, reference_time,
    time_range_unit_seconds,
};
pub use tables::{
    ParameterEntry, lookup_level_type, lookup_parameter, lookup_time_unit, unresolved_parameter,
};
/// Originating centers come from the generated CCT table (#440). The
/// sub-center lookup is WMO Common Code Table C-12, shared with GRIB2 and kept
/// in `fieldglass-core`; it is re-exported beside the center lookup so a
/// consumer rendering a message header needs no `fieldglass-core` line of its
/// own.
pub use tables_cct::{lookup_centre, lookup_sub_centre};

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
/// fn count(reader: &fieldglass_grib1::Grib1Reader) -> usize {
///     reader.messages.len()
/// }
/// ```
///
/// The public route compiles.
///
/// ```
/// fn count(reader: &fieldglass_grib1::Grib1Reader) -> usize {
///     reader.messages().len()
/// }
/// ```
///
/// A message's sections are read through accessors.
///
/// ```compile_fail,E0616
/// fn offset(message: &fieldglass_grib1::Grib1Message) -> u64 {
///     message.byte_offset
/// }
/// ```
///
/// The public route compiles.
///
/// ```
/// fn offset(message: &fieldglass_grib1::Grib1Message) -> u64 {
///     message.byte_offset()
/// }
/// ```
///
/// The packing trait is not public, so no caller implements or names it.
///
/// ```compile_fail,E0432
/// use fieldglass_grib1::Grib1Packing;
/// ```
///
/// The public route compiles.
///
/// ```
/// use fieldglass_grib1::Grib1Reader;
/// ```
///
/// Nor are the section parsers.
///
/// ```compile_fail,E0432
/// use fieldglass_grib1::parse_bds_header;
/// ```
///
/// The public route compiles. (`Grib1Reader::bds_header` is reachable too,
/// hidden from the docs, for the crate's own integration tests; it is not
/// API.)
///
/// ```
/// fn label(reader: &fieldglass_grib1::Grib1Reader) -> Option<&'static str> {
///     reader.try_packing_label(0).ok().flatten()
/// }
/// ```
#[cfg(doctest)]
struct InternalApi;

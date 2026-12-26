//! Reads NetCDF files in pure Rust, both the classic format and NetCDF-4
//! (HDF5): dimensions, variables, attributes and values.
//!
//! It covers the classic layout in all three versions (CDF-1, CDF-2, CDF-5)
//! and the NetCDF-4 / HDF5 layout end to end, and decodes each variable's
//! values into `Vec<Option<f64>>`. The per-module docs have the detail for
//! each layout.
//!
//! Decoding happens in two stages, and you can stop after either.
//! [`NetcdfReader::decode_variable_raw`] returns the numbers as stored, with
//! only the fill and missing values masked. The CF `scale_factor`,
//! `add_offset` and `valid_range` are then applied on top, from the variable's
//! own attributes. You'll nearly always want real units, since GOES, MERRA-2
//! and ERA5 all store packed `int16`, so take
//! [`NetcdfReader::decode_variable_physical`], or
//! [`NetcdfReader::decode_plane`] to pick one 2-D plane out of a variable with
//! more dimensions in the same call. [`NetcdfReader::view`] builds the
//! [`DatasetView`] those need, so you never have to name which layout you
//! opened.
//!
//! Beside the view, [`NetcdfReader::groups`] lists a NetCDF-4 file's groups
//! with their own attributes, [`NetcdfReader::variable_storage`] says how a
//! variable is stored (its maximum shape, layout, chunk shape and filters),
//! and [`NetcdfReader::fetch_plan`] and [`NetcdfReader::region_fetch_plan`]
//! give the byte ranges a read fetches, for a host that fetches them over a
//! network first.
//!
//! The error type every `Result` here returns ([`FieldglassError`]) and the
//! two halves of the byte-access seam ([`ByteRange`], [`ByteSource`]) are
//! re-exported from `fieldglass-core`, so this crate can be the only
//! Fieldglass dependency in your manifest.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]
mod array_source;
mod classic;
mod geometry;
mod groups;
mod hdf5;
mod placement;
mod reader;
mod region;
mod rules;
mod storage;

pub use classic::{
    ClassicAttribute, ClassicDimension, ClassicHeader, ClassicVariable, ClassicVersion, NcType,
};
// The geometry every host and the umbrella consume, so a consumer of this
// crate's `slice_geometry` needs no `fieldglass-core` line of its own (#537).
/// The CF rule `ArraySource::unpacking` returns, which this crate's
/// [`NetcdfArrays`] states itself (#2496), so a consumer of this crate alone
/// can read it.
pub use fieldglass_core::CfUnpacking;
/// The shared allocation cap this crate's own cap is built from (#707), so a
/// consumer of this crate alone can name the bar every reader is held to
/// without a `fieldglass-core` line of its own.
pub use fieldglass_core::MAX_VARIABLE_ELEMENTS;
/// What a variable lost of its attributes, by name (#1687), as
/// `AttributesNotRead::names` holds it, so a consumer of this crate alone can
/// read it without a `fieldglass-core` line of its own.
pub use fieldglass_core::UnreadAttributeNames;
pub use fieldglass_core::{GridGeometry, Scan};
/// The shape a container states an array it left out in (#709), and the code
/// it gives for why (#1129), so a consumer of this crate alone can read
/// `ArraySource::left_out` without a `fieldglass-core` line of its own.
pub use fieldglass_core::{LeftOut, LeftOutCause};
// The `fieldglass_core` types this crate's own signatures name (#537), so a
// consumer needs no direct dependency on `fieldglass-core` — and cannot
// accidentally take one without `default-features = false`, which would
// re-enable `render` and `fs` across the whole dependency graph.
// `ByteSource` is what `NetcdfReader::from_source` reads through, and
// `ByteRange` what a caller bringing its own source is asked for.
pub use fieldglass_core::{ByteRange, ByteSource, FieldglassError, FieldglassErrorLocation};
// What `ArraySource::findings` returns and what `RULES` lists (#2413), with
// the names a finding is read through.
pub use fieldglass_core::{Finding, ReaderAction, Reference, Rule, Severity};
// What `ByteSource::identity` returns, so a caller's own source can say which
// file it reads (#936).
pub use fieldglass_core::SourceIdentity;
// The axis and placement types the dataset view and the reader hand back.
// `SOURCE_ONLY` is the label `slice_placement` returns for a grid it
// cannot place, so a caller can tell that answer from the others.
pub use fieldglass_core::cf::placement::{SOURCE_ONLY, SlicePlacement};
pub use fieldglass_core::cf::{AxisKind, SliceGeometry};
pub use geometry::{CurvilinearCoords, DatasetView, RenderableVariable, VarView, detect_axis};

/// `fieldglass-core`'s array model, which a [`DatasetView`] is made of (#684).
///
/// Re-exported as a module rather than name by name at the crate root, so its
/// `Attribute` and `Dimension` read as they do in `fieldglass-core`, apart
/// from the classic header's own [`ClassicAttribute`] and
/// [`ClassicDimension`]. A consumer of this crate alone can still name every
/// type a view hands back.
pub mod array {
    pub use fieldglass_core::array::{
        ArrayDescription, ArraySource, Attribute, AttributeValue, Dimension, ElementType, Group,
    };
}
pub use array_source::{NetcdfArrays, presented_name};
pub use groups::NetcdfGroup;
pub use hdf5::Hdf5Probe;
pub use hdf5::attribute::Hdf5Attribute;
pub use hdf5::dimensions::{
    AttributesNotRead, Hdf5Dimension, Hdf5Metadata, Hdf5Variable, UnsupportedVariable,
};
pub use reader::{NetcdfBacking, NetcdfReader};
pub use rules::RULES;
pub use storage::{FetchPlan, Hdf5Filter, StorageLayout, VariableStorage};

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
/// The backing is read through `backing()`.
///
/// ```compile_fail,E0616
/// fn backing(reader: &fieldglass_netcdf::NetcdfReader) -> &fieldglass_netcdf::NetcdfBacking {
///     &reader.backing
/// }
/// ```
///
/// The public route compiles.
///
/// ```
/// fn backing(reader: &fieldglass_netcdf::NetcdfReader) -> &fieldglass_netcdf::NetcdfBacking {
///     reader.backing()
/// }
/// ```
///
/// The HDF5 walk is internal.
///
/// ```compile_fail,E0432
/// use fieldglass_netcdf::list_root_children;
/// ```
///
/// The public route compiles.
///
/// ```
/// use fieldglass_core::FieldglassError;
/// use fieldglass_netcdf::{Hdf5Metadata, NetcdfReader};
/// fn walk(reader: &NetcdfReader) -> Result<Hdf5Metadata, FieldglassError> {
///     reader.hdf5_metadata()
/// }
/// ```
///
/// So is the classic header parser.
///
/// ```compile_fail,E0603
/// use fieldglass_netcdf::classic::parse_header;
/// ```
///
/// The public route compiles.
///
/// ```
/// use fieldglass_netcdf::ClassicHeader;
/// ```
///
/// An `Hdf5Probe`'s superblock fields are read through getters (#2085).
///
/// ```compile_fail,E0616
/// fn offsets(probe: &fieldglass_netcdf::Hdf5Probe) -> u8 {
///     probe.offset_size
/// }
/// ```
///
/// The public route compiles.
///
/// ```
/// fn offsets(probe: &fieldglass_netcdf::Hdf5Probe) -> u8 {
///     probe.offset_size()
/// }
/// ```
///
/// And a caller can't make one: only a superblock read does.
///
/// ```compile_fail,E0599
/// let probe = fieldglass_netcdf::Hdf5Probe::default();
/// ```
///
/// The public route compiles.
///
/// ```
/// use fieldglass_netcdf::{Hdf5Probe, NetcdfBacking, NetcdfReader};
/// fn probe(reader: &NetcdfReader) -> Option<&Hdf5Probe> {
///     match reader.backing() {
///         NetcdfBacking::Hdf5(probe) => Some(probe),
///         _ => None,
///     }
/// }
/// ```
#[cfg(doctest)]
struct InternalApi;

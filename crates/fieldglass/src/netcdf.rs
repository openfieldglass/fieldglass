//! The NetCDF surface a host needs beyond what [`Session`] answers.
//!
//! **[`Session`] is the way in, and this is not an alternative to it.** A host
//! that wants a variable list, a slice, or a placed raster asks `Session` —
//! [`Session::variables`], [`Session::decode_slice`] — and gets the same answer
//! whatever container it opened, which is the whole point of the umbrella
//! ([ADR-0006]). What is re-exported here is the remainder: the NetCDF-specific
//! metadata a file viewer shows, and the geometry types the extension's own
//! caches are keyed on.
//!
//! It exists so **no host names a format crate in its manifest** (#662). Before
//! this, `fieldglass-napi` depended on `fieldglass-netcdf` *alongside* the
//! umbrella and built its NetCDF path against the reader directly, so the two
//! hosts had diverged: the browser bundle took `fieldglass` and could open a
//! NetCDF file only because the umbrella reached the reader, while the addon
//! reached it twice over by two different routes. One dependency edge means one
//! place where the surface a host may use is decided.
//!
//! # What is still to move
//!
//! This is the first step of a transition, not the end of it. `fieldglass-napi`
//! keeps its own handle types, its memo of the last few slices it read, and its
//! curvilinear lookup cache, because those are keyed on reader internals
//! `Session` does not expose — and the cache is load-bearing rather than
//! incidental: a global ocean mesh costs about two seconds and 400 MB to index,
//! paid once per file instead of once per repaint. Moving them behind `Session`
//! is a design decision about *where a host's memo lives*, which ADR-0011
//! answers.
//!
//! [`Session`]: crate::Session
//! [`Session::variables`]: crate::Session::variables
//! [`Session::decode_slice`]: crate::Session::decode_slice
//! [ADR-0006]: https://github.com/openfieldglass/fieldglass/blob/master/docs/decisions/0006-one-umbrella-crate-and-host-bindings-over-it.md

/// One 2-D plane cut out of a decoded variable. `fieldglass-netcdf` no longer
/// re-exports this core helper (#1076), so it comes from `fieldglass-core`.
pub use fieldglass_core::cf::extract_plane;
/// What the view could not read of the attributes of what it still lists,
/// named with why (#1604): [`NetcdfReader::view_with_unread`] and
/// [`NetcdfArrays::with_unread`] take a host's own reader and view to the
/// notes [`crate::Session`] reports.
pub use fieldglass_netcdf::AttributesNotRead;
/// The file's variables as an `ArraySource`, over a reader and view a host
/// already holds — borrowed, so nothing is rebuilt. What lets a host that keeps
/// its own `NetcdfReader` reach an operation written against the array model,
/// such as `crate::line_through` (#172), without a second implementation of it.
pub use fieldglass_netcdf::NetcdfArrays;
/// A variable or dimension name as [`NetcdfArrays`] and so `Session` spell it:
/// a nested NetCDF-4 group's leading `/` dropped (#704). A host showing the
/// file's own metadata names what it lists with this, so the metadata and the
/// variable list agree (#1231).
pub use fieldglass_netcdf::presented_name;
/// The file's structure as the reader resolved it, and the variables in it.
///
/// A host shows more of a NetCDF file than `Session` describes — the backing's
/// own attributes, which variables are renderable and why the others are not —
/// and this is that surface.
pub use fieldglass_netcdf::{
    DatasetView, Hdf5Attribute, Hdf5Metadata, NetcdfBacking, NetcdfReader, RenderableVariable,
};

/// What [`NetcdfReader::groups`], [`NetcdfReader::variable_storage`] and
/// [`NetcdfReader::fetch_plan`] return (#2059): a NetCDF-4 file's groups with
/// their own attributes, how a variable is stored, and the byte ranges a read
/// fetches, so a host can name them without the format crate.
pub use fieldglass_netcdf::{FetchPlan, Hdf5Filter, NetcdfGroup, StorageLayout, VariableStorage};

/// Which axis a file's own conventions say is latitude or longitude.
///
/// A hint rather than an answer — a WRF or satellite file's horizontal axes are
/// projected and carry no CF axis attribute — which is why a host asks and then
/// lets the caller pick.
pub use fieldglass_netcdf::{AxisKind, detect_axis};

/// The projected grids a file states in its `grid_mapping` attributes.
///
/// A host builds these in its own tests to check that a projected slice is
/// placed where the file says, which is why they are part of the surface rather
/// than an internal of the resolver.
pub use fieldglass_core::cf::resolvers::{GeostationaryGrid, WrfLambertGrid, WrfPolarStereoGrid};

/// Where one slice sits on the Earth.
///
/// The geometry types a host's own lookup cache is keyed on, until that cache
/// moves behind `Session` (#662).
pub use fieldglass_netcdf::SliceGeometry;

/// How a slice's placement was decided, and the `grid_mapping` families that
/// decide it: the core types `NetcdfReader::slice_placement` reports through.
pub mod placement {
    pub use fieldglass_core::cf::placement::{
        CfMapping, SOURCE_ONLY, SlicePlacement, classify_grid_mapping,
    };
}

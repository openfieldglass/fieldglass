//! The plain-data types every host binds (ADR-0006 decision 2).
//!
//! The rules these follow, and the reason each one is a rule:
//!
//! * **No generics, lifetimes, or trait objects.** A host binding is generated
//!   from the shape; a lifetime has no representation on the other side of a
//!   language boundary.
//! * **Bulk data is contiguous, with a separate `u8` mask.** `Vec<Option<f64>>`
//!   is the engine's shape and costs a branch per element to cross a seam; it
//!   is also not a typed array. The mask is a byte per cell rather than `NaN`
//!   because `isnan()` is unreliable on some mobile GPUs and a `NaN` poisons
//!   linear filtering in a texture.
//! * **The element type follows the source.** [`Values`] is `f64` unless the
//!   decoded field is exactly representable in `f32`; see [`Dtype::Auto`].
//!   A host that wants an `R32F` texture regardless asks for it by name and
//!   gets the lossy conversion it chose.
//! * **Strings only for labels.** `kind`, `proj4`, `parameter`, `units`.
//! * **`#[non_exhaustive]`, serde derives, and (under the `schema` feature) a
//!   JSON Schema**, which is what a host's declarations are generated from.

use fieldglass_core::error::counted;
use fieldglass_core::{CornerPair, GridGeometry, LonLatBox, PlaneUnits};

/// Scan order of the decoded values: the order a field's `values` are stored
/// in, which for a column-major message is not the order the message stored
/// (#792). See [`Georef::scan`].
///
/// `core`'s type, re-exported rather than restated: it is what
/// [`GridGeometry::reprojectable`] is asked alongside, so a second copy here
/// would be a host DTO that the engine then had to convert back (#571). The
/// geometry already accounts for the two direction bits — `forward(0, 0)` is
/// the declared first point whichever way the grid runs — which is why this is
/// the one thing beside it: which way *up* a host should draw the rows.
pub use fieldglass_core::Scan;

/// Convenience: every API type derives the same set. Each states its own
/// `rename_all`.
///
/// Structs are **`camelCase` on the wire**, `snake_case` in Rust: every host
/// binding this crate today is JavaScript-shaped, napi-rs renames
/// automatically, and the two hosts would otherwise disagree about the same
/// field's name. Enum *variants* stay `snake_case`, because a variant tag is a
/// wire value a host compares strings against and `"polar_stereo"` is the one
/// `core` already reports.
macro_rules! api_type {
    ($($item:item)*) => {
        $(
            #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
            #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
            #[non_exhaustive]
            $item
        )*
    };
}
// The BUFR session's wire types (#1997) live with the calls that return them,
// in a module behind the `bufr` feature, and take the same derives, as do the
// message groups' (#2292).
pub(crate) use api_type;

api_type! {
    /// The container a session was opened from.
    ///
    /// Named for the source rather than `Format` so it does not collide with
    /// `core`'s detection enum. That one also answers "unknown", and can name
    /// a format no session opens yet; this one enumerates only what a session
    /// can actually be. Zarr is here and not there, because a store is opened
    /// rather than detected.
    ///
    /// **Not gated by the format features (#552).** It is the wire vocabulary a
    /// host compares strings against, and dropping a variant with its decoder
    /// would change the JSON schema for every consumer of the shipped
    /// declarations. A build without `grib1` simply never constructs
    /// [`SourceFormat::Grib1`], because it never opens a session over one.
    #[serde(rename_all = "snake_case")]
    pub enum SourceFormat {
        /// WMO FM 92 GRIB edition 1.
        Grib1,
        /// WMO FM 92 GRIB edition 2.
        Grib2,
        /// NetCDF, either classic (CDF-1/2/5) or NetCDF-4 over HDF5.
        ///
        /// Spelled `netcdf` on the wire, not the `snake_case` derive's
        /// `net_cdf`: the other two variants are `grib1` and `grib2`, and a
        /// host comparing strings should not have to remember that one of the
        /// three grew an underscore from how the Rust identifier is
        /// capitalized. Pinned rather than left to the rename rule because this
        /// is the vocabulary the JSON schema publishes; #662 added the variant
        /// and it has not shipped in a release, so this is the last moment
        /// changing it is free.
        #[serde(rename = "netcdf")]
        NetCdf,
        /// A Zarr store, v2 or v3, opened from its objects with
        /// `Session::open_store` (#704, behind the `zarr` feature), or
        /// zipped into one file and opened from its bytes (#2066).
        Zarr,
        /// A GeoTIFF or plain TIFF file, each image an array on band, y and x
        /// (#1980, behind the `geotiff` feature).
        #[serde(rename = "geotiff")]
        GeoTiff,
        /// A WMO FM 94 BUFR file of observations, editions 3 and 4, read as
        /// reports rather than fields (#1997, behind the `bufr` feature).
        Bufr,
    }

    /// How a container is addressed: what a caller asks for.
    ///
    /// The three shapes are not a detail of the format, they are what the
    /// format *is*. GRIB is a stream of self-describing messages, so a message
    /// index is the whole address. NetCDF and Zarr hold named variables of two
    /// or more dimensions, so a field is a variable plus which axes are the
    /// horizontal pair plus where the caller is standing on the others — four
    /// things, and no ordering of them is more natural than another. BUFR holds
    /// observations, not grids: reports, each a tree of named values, and the
    /// features they describe, such as stations on a map (ADR-0020).
    ///
    /// A host asks this once, on open, and then knows which part of
    /// [`crate::Session`] applies. Everything downstream of a decode —
    /// `render`, `probe`, `contours`, `combine`, `warp`, `palette` — takes a
    /// [`Field`] and is the same for messages and variables. A session
    /// addressed by features has no field.
    #[serde(rename_all = "snake_case")]
    pub enum Addressing {
        /// A flat list of messages: [`crate::Session::count`],
        /// [`crate::Session::message`], [`crate::Session::decode`].
        Messages,
        /// Named variables over shared dimensions:
        /// [`crate::Session::variables`], [`crate::Session::dimensions`],
        /// [`crate::Session::decode_slice`].
        Variables,
        /// Reports and the features they describe (#1997): the session's
        /// `report_messages`, `report`, `report_elements`, `feature_types`
        /// and `points`, which a build has with the `bufr` feature.
        Features,
    }

    /// One dimension of an array dataset, as the file names it.
    ///
    /// Shared: two variables that name the same dimension are on the same axis,
    /// which is what lets a host offer one time slider for a whole file rather
    /// than one per variable.
    #[serde(rename_all = "camelCase")]
    pub struct DimensionInfo {
        /// The dimension's name, path-qualified for a nested group.
        pub name: String,
        /// How many points it has.
        pub length: u64,
    }

    /// One array a container holds that [`crate::Session::variables`] does not
    /// offer, and why.
    ///
    /// Beside [`crate::Session::variables`] rather than inside it: a host shows
    /// these so a user can see *why* a name is absent from the list, instead of
    /// wondering whether the file has it. Not an error. A container reads every
    /// array it can and leaves the rest in [`crate::Session::left_out`] (#709);
    /// the readable arrays no map is drawn from are in
    /// [`crate::Session::undrawable`] (#1129).
    #[serde(rename_all = "camelCase")]
    pub struct LeftOutArray {
        /// The array's name, spelled as a readable one would be, so a host can
        /// match it against the list it did get. Where the container can't
        /// tell what the item would have been called, the name is one no
        /// listed array or dimension has, saying where the item is in the
        /// file: a GeoTIFF IFD the reader could not read is `IFD 1`.
        pub name: String,
        /// Why, as the reader phrased it: the prose a bug report needs, with
        /// the reader's own dtype spellings. It may be reworded.
        pub reason: String,
        /// Why, as a code a host words for itself (#1129). This is what to
        /// branch on, where `reason` is for showing.
        pub cause: LeftOutCause,
        /// The number of the issue on github.com/openfieldglass/fieldglass
        /// that tracks reading or drawing what `cause` names, or `None` when
        /// none does (#2389): [`LeftOutCause::tracking_issue`], or `None`
        /// when the list was not told its container (`left_out_of`,
        /// `undecodable_of`, `variables_of`). A host links it beside its
        /// words for `cause`. Which causes have one changes
        /// between releases, as issues are opened and closed.
        pub tracking_issue: Option<u32>,
    }

    /// Why an array is not one a map can be drawn from, as a code (#1129):
    /// `{"code": "unsupported_dtype", "dtype": "<f2"}` on the wire.
    ///
    /// The first five, `unreadable_document` and `rectilinear_chunks` are
    /// why a container left an array out; `text`, `unsupported_dtype`,
    /// `too_few_dimensions`, `coordinate` and `grid_coordinate` are why a
    /// readable array is no map; `unsupported_codec`, `imagery`,
    /// `virtual_dataset`, `external_storage`, and `unsupported_dtype`,
    /// `unsupported`,
    /// `unreadable_metadata` or `unreadable_document`, are why a listed array
    /// cannot be read in this build. A host should keep a
    /// fallback wording, since a later release may add a code.
    #[derive(Eq)]
    #[serde(tag = "code", rename_all = "snake_case", rename_all_fields = "camelCase")]
    pub enum LeftOutCause {
        /// An element type this build does not decode: a compound or
        /// variable-length HDF5 type, a 16-bit float, a complex number.
        #[non_exhaustive]
        UnsupportedDtype {
            /// The type as the container spells it (`"compound"`, `"<f2"`).
            /// TIFF names no types, so a GeoTIFF's is its samples' size and
            /// format in words (`"12-bit unsigned integer"`), worded for
            /// showing; it may be reworded.
            dtype: String,
        },
        /// Text rather than numbers.
        Text,
        /// The array gives a dimension another array of its group gives a
        /// different length, so the two cannot share one axis.
        #[non_exhaustive]
        DimensionClash {
            /// The dimension, as the array names it.
            dimension: String,
            /// How many values the array gives it.
            length: u64,
            /// The array of the group that gave the dimension its length
            /// first, path-qualified.
            other: String,
            /// The length `other` gives it.
            other_length: u64,
        },
        /// The description is valid but uses something this build does not
        /// read, and none of the other codes names it.
        Unsupported,
        /// The array's description does not parse.
        UnreadableMetadata,
        /// The array's metadata document, named, does not parse (#2389): a
        /// Zarr array's `zarr.json` or `.zarray`, or the consolidated metadata
        /// it was read from (#2469, #2511). `unreadable_metadata` is the same
        /// for a container that names no document.
        #[non_exhaustive]
        UnreadableDocument {
            /// The document the array's metadata was read from, as the
            /// container spells it: the file name `"zarr.json"` or
            /// `".zarray"`, or `".zmetadata"` for a v2 array read from the
            /// store's consolidated metadata, or `"consolidated_metadata"` for
            /// a v3 array read from the `consolidated_metadata` of its root's
            /// `zarr.json`, the member that holds it. More may come; a host
            /// shows one it does not know as it is.
            document: String,
        },
        /// Readable, but with fewer than the two dimensions a map has.
        #[non_exhaustive]
        TooFewDimensions {
            /// How many it has: 0 for a single value, 1 for a line of them.
            rank: u32,
        },
        /// Readable, but a coordinate: the values along a dimension, which
        /// place the other arrays on it. Half of another array's 2-D
        /// latitude and longitude is `grid_coordinate` instead.
        Coordinate,
        /// Listed, but stored through a codec this build does not decode
        /// (#1136): a Zarr codec, an HDF5 filter or a TIFF compression. Given
        /// in [`VariableInfo::unreadable`] and [`crate::Session::undecodable`],
        /// never for an array left out.
        #[non_exhaustive]
        UnsupportedCodec {
            /// The codec's name: a Zarr codec's id or name as the document
            /// spells it (`"bz2"`); an HDF5 filter's name in the library for
            /// a predefined one (`"scaleoffset"`), its short name in The HDF
            /// Group's registry for a registered one (`"BZIP2"`, `"LZ4"`), or
            /// `"filter <id>"`; a TIFF compression's name (`"LZMA"`), or
            /// `"compression <code>"`. For showing; not a key into any table.
            codec: String,
        },
        /// An image rather than a data field, such as an RGB, palette or
        /// JPEG-compressed TIFF (#1975). Its pixels are not decoded.
        #[non_exhaustive]
        Imagery {
            /// What kind of image, for showing: `"RGB"`, `"palette"`,
            /// `"separated color"`, `"YCbCr"`, `"CIE L*a*b*"`, `"JPEG"`,
            /// `"color map"`, or `"photometric interpretation <n>"`.
            kind: String,
        },
        /// Readable, but the latitudes or longitudes of another array's
        /// grid: half of the 2-D pair its `coordinates` attribute names.
        #[non_exhaustive]
        GridCoordinate {
            /// Whether it holds the grid's latitudes or its longitudes.
            axis: CoordinateAxis,
            /// The array it places, path-qualified: the first one, by the
            /// container's order, when several name it.
            of: String,
        },
        /// Stored in a Zarr `rectilinear` chunk grid, whose chunks differ in
        /// size along a dimension, which this build does not read.
        RectilinearChunks,
        /// An HDF5 virtual dataset, whose values the HDF5 library maps from
        /// other datasets, in the same file or in others, and which this
        /// build does not read (#2444). Given in
        /// [`VariableInfo::unreadable`] and [`crate::Session::undecodable`].
        VirtualDataset,
        /// An HDF5 dataset whose values are stored in separate files: the
        /// HDF5 library reads them from those files when they are present,
        /// and this build does not (#2444). Given in
        /// [`VariableInfo::unreadable`] and [`crate::Session::undecodable`].
        ExternalStorage,
    }

    /// Which half of a 2-D latitude and longitude pair a
    /// [`LeftOutCause::GridCoordinate`] is (#2389).
    #[derive(Eq, Copy)]
    #[serde(rename_all = "snake_case")]
    pub enum CoordinateAxis {
        /// The grid's latitudes.
        Latitude,
        /// The grid's longitudes.
        Longitude,
    }

    /// Why a listed variable cannot be read in this build (#1136): the
    /// error a read of it returns, and that as a code.
    ///
    /// The variable is still listed, so its `index` and every other
    /// variable's are as they would be in a build that reads it. A host
    /// shows it and declines to draw it, in its own words from `cause`:
    /// `can't be read in this build: bz2` for
    /// `{"code": "unsupported_codec", "codec": "bz2"}`.
    #[serde(rename_all = "camelCase")]
    pub struct Unreadable {
        /// The error a read of the variable returns, for showing. The
        /// reader's prose; it may be reworded.
        pub reason: String,
        /// Why, as a code a host words for itself. This is what to branch
        /// on, where `reason` is for showing. One of `unsupported_codec`,
        /// `imagery`, `virtual_dataset`, `external_storage`,
        /// `unsupported_dtype`, `unsupported` or `unreadable_metadata` today; a host keeps a fallback wording for a code it does not
        /// know.
        pub cause: LeftOutCause,
        /// As [`LeftOutArray::tracking_issue`]: the issue that tracks
        /// reading what `cause` names, or `None`, also when the list was
        /// not told its container (`left_out_of`, `undecodable_of`,
        /// `variables_of`).
        pub tracking_issue: Option<u32>,
    }

    /// One renderable variable of an array dataset.
    #[serde(rename_all = "camelCase")]
    pub struct VariableInfo {
        /// Position in [`crate::Session::variables`], and the handle
        /// [`crate::Session::decode_slice`] takes.
        pub index: u32,
        /// The variable's name, path-qualified for a nested group.
        pub name: String,
        /// Its axes in declared (C) order — the order `y_dim` and `x_dim`
        /// index into. A slice's `selection` names them by `name`.
        pub dims: Vec<DimensionInfo>,
        /// The element type as the file declares it, named. A GeoTIFF
        /// declares no type names, so one the model has no name for is its
        /// samples' size and format in words (`12-bit unsigned integer`),
        /// worded for showing; it may be reworded.
        pub dtype: String,
        /// The element type the variable's values read as, named as
        /// [`Self::dtype`] is (#2561). The same as `dtype`, unless the
        /// reader reads a signed integer's stored bits as unsigned: then it
        /// is the unsigned type of the same width, `ushort` for a `short`
        /// that states `_Unsigned = "true"` (NetCDF and Zarr), and `ubyte`
        /// for a `byte` the NetCDF reader reads, classic or NetCDF-4, whose
        /// valid range is one of unsigned bytes, such as 0 to 255. A Zarr
        /// store's byte, a Kerchunk reference's included, has no such
        /// reading, and its range leaves it `byte`. Decided by the same rule a slice's values are
        /// read by, so the two agree: a `short` listed as `ushort` has its
        /// stored values read from 0 to 65535, before any `scale_factor`
        /// and `add_offset`.
        pub reads_as: String,
        /// Whether the variable's values are whole numbers as a reader sees
        /// them (#1950): its element type is an integer and any
        /// `scale_factor` and `add_offset` are whole numbers, so a slice's
        /// values are integers carried as numbers. A host writes them without
        /// decimals, `799` and not `799.00`. `false` for a float, and for an
        /// integer with a fractional scale or offset, whose unpacked values
        /// are physical quantities.
        pub whole_numbers: bool,
        /// Units from the variable's own attributes, or `None` when it states
        /// none (#775).
        pub units: Option<String>,
        /// The variable's CF `standard_name`, trimmed, or `None` when it
        /// states none or a blank one. What a host passes as
        /// `PaletteSubject::standard_name` for the variable's default palette
        /// (#1972).
        pub standard_name: Option<String>,
        /// The variable's `long_name`, trimmed, or `None` when it states none
        /// or a blank one: `PaletteSubject::long_name` (#1972).
        pub long_name: Option<String>,
        /// The variable's valid range in physical units, low end first:
        /// `valid_range`, or `valid_min` and `valid_max`, unpacked by
        /// `scale_factor` and `add_offset` as its values are. `None` unless
        /// both ends are stated. `PaletteSubject::valid_range` (#1972).
        pub valid_range: Option<[f64; 2]>,
        /// The variable's CF `cell_methods` (§7.3) as written, trimmed, or
        /// `None` when it states none or a blank one: what was done to make
        /// its values, such as `time: mean`. `PaletteSubject::cell_methods`
        /// (#1972).
        pub cell_methods: Option<String>,
        /// Which axis the file's own conventions say is latitude, when they say
        /// so. `None` for a WRF or satellite file, whose horizontal axes are
        /// projected and carry no CF axis attribute — the caller picks, which is
        /// why this is a hint rather than the answer.
        pub detected_y_dim: Option<u32>,
        /// The longitude half of [`Self::detected_y_dim`], under the same rule.
        pub detected_x_dim: Option<u32>,
        /// The axis a host's image opens on as Y: [`Self::detected_y_dim`]
        /// when the file says, otherwise the second-to-last dimension that is
        /// not time. The fastest-varying dimensions of a C-order or CF array
        /// are its horizontal ones, so this lands on the image rather than on
        /// time × level (#1397). When the file names only one horizontal axis,
        /// that axis keeps its place and its partner is the last other
        /// dimension that is not time. One rule, so every host opens the same
        /// plane.
        pub default_y_dim: u32,
        /// The X half of [`Self::default_y_dim`], under the same rule: the
        /// detected X, otherwise the last dimension that is neither time nor
        /// the default Y.
        pub default_x_dim: u32,
        /// Which axis is time: the one whose coordinate the file's conventions
        /// mark as time (`axis = "T"`, `standard_name = "time"`, or units of the
        /// form `hours since …`), or one named `time`. Never an image axis. What
        /// a host animates along (#170).
        pub detected_time_dim: Option<u32>,
        /// Which of the variable's attributes the reader could not read, and
        /// why, or `None` when it read them all (#1604).
        ///
        /// A NetCDF-4 attribute's text can be lost to a damaged file or to a
        /// listing cap. The variable is still offered, without it, whatever
        /// it lost, and this names what it is shown without:
        /// `attribute "long_name" not read: the file's record of the text is
        /// damaged`. A lost `units`, `_FillValue` or `calendar` changes what
        /// is drawn, so a host should show this beside the variable. The
        /// reader's prose, for showing; it may be reworded.
        pub attributes_not_read: Option<String>,
        /// Which of the coordinates this variable is placed by are read as
        /// latitude or longitude from their names alone, because the reader
        /// lost the attributes that would say, or `None` (#1687).
        ///
        /// A coordinate named `lat`, `lon`, `y`, `x` and a few more is read as
        /// latitude or longitude when its `units`, `standard_name` and `axis`
        /// say nothing, as in 0.6.0. A projected `x` in meters whose `units`
        /// and `standard_name` were lost is then drawn as longitude degrees,
        /// and this says so beside the variable:
        /// `"x" is read as longitude from its name alone: its attributes
        /// "standard_name", "units" were not read`, one such clause per
        /// coordinate, joined by `; `. The coordinates are each axis's 1-D
        /// coordinate array and the 2-D pair the variable's `coordinates`
        /// attribute names. The reader's prose, for showing; it may be
        /// reworded.
        ///
        /// Values no latitude or longitude can hold, such as `x` running
        /// from -2000 to 2000, place nothing, and when they leave the slice
        /// the variable opens on unplaced, a 1-D axis's clause says so
        /// (#1719): `…were not read, and its values run from -2000 to 2000,
        /// more than twice around the globe, so the field is not placed on
        /// the map by it`. A latitude has to lie in -90 to 90, and a 1-D
        /// longitude axis may run at most twice around the globe and stay
        /// inside -720 to 720.
        pub placed_by_name: Option<String>,
        /// Why the slice the variable opens on is not placed on the map,
        /// when a 1-D coordinate's values are the reason and
        /// [`Self::placed_by_name`] does not already say so, or `None`
        /// (#1727).
        ///
        /// A latitude has to lie in -90 to 90, and a 1-D longitude axis may
        /// run at most twice around the globe and stay inside -720 to 720,
        /// however the axis was read: a bare `x` and `y` in meters that never
        /// had attributes, or a `lat` stating `degrees_north` and holding
        /// 2000. One clause per such coordinate, joined by `; `:
        /// `"lat" holds latitudes from -1000 to 1000, past the poles, so the
        /// field is not placed on the map by it`. A coordinate read by its
        /// name because the reader lost its attributes is named in
        /// `placed_by_name` instead, with the same values, so a host showing
        /// both shows each reason once.
        ///
        /// Only the 1-D axes are judged here. A slice a 2-D coordinate pair
        /// spans is placed by the pair, which is read whole, and a listing
        /// does not read it. The reader's prose, for showing; it may be
        /// reworded.
        ///
        /// A `lat` that states `degrees_north` or `standard_name =
        /// "latitude"` and holds 2000 is wrong per CF, and decoding the slice
        /// is refused as well (#1305); this still says why beside the
        /// variable.
        ///
        /// A coordinate a read cannot decode, one
        /// [`crate::Session::undecodable`] names, is placed as if absent, and
        /// each one the slice was placed without has its own clause, `"x"
        /// cannot be decoded, so the field is not placed on the map by it`
        /// (#1855): a 1-D axis, either array of a 2-D pair, WRF's `XLAT` or
        /// `XLONG`, or a geostationary scan angle.
        pub not_placed: Option<String>,
        /// Which chunks of the coordinates of the variable's axes the store
        /// never wrote, and the fill value they read as, or `None` (#1305).
        ///
        /// A Zarr chunk the store holds no object for is the array's
        /// `fill_value`, as the Zarr spec says, and zarr-python leaves a
        /// chunk that is all fill unwritten on purpose. So a coordinate
        /// chunk the store never wrote is placed at its fill value: a
        /// longitude chunk with fill 0 is a column at 0°, which is right when
        /// the coordinate really is 0 there and a stripe at the prime
        /// meridian when it is not. This says so beside the variable,
        /// whichever it is: `the store holds no "lon/c/0", so those values
        /// of "lon" are its fill value, 0`, one clause per coordinate,
        /// joined by `; `. A fill value the coordinate's own `_FillValue` or
        /// `missing_value` calls missing is no position, and the slice is
        /// refused instead.
        ///
        /// The coordinates are the 1-D arrays of the two axes the variable
        /// opens on ([`Self::default_y_dim`] and [`Self::default_x_dim`]),
        /// then of each of its other axes, in order, once each: an axis's
        /// values and the time or level a variable is held at read such a
        /// chunk as its fill too, a time of 0 for a fill of 0 (#2796).
        /// A chunk is named only when the host gave the store its answer: a
        /// whole store on disk, or a browser host's map with the chunk as
        /// `null` (a 404). One not yet fetched is not known to be unwritten
        /// and is not named, so a host that lists again after fetching
        /// `coordinateChunks` sees it. `None` for a NetCDF file, whose reader
        /// does not say which chunks were never written. The reader's prose,
        /// for showing; it may be reworded.
        pub coordinates_not_written: Option<String>,
        /// Which coordinates the notes above are read from could not be
        /// read, and why, or `None` when every one read (#2575).
        ///
        /// [`Self::placed_by_name`], [`Self::not_placed`] and
        /// [`Self::coordinates_not_written`] read the variable's
        /// coordinates. When the source fails such a read, with an I/O
        /// error, a short read or a key it was never given, the note that
        /// read was for may be missing, and this says so beside
        /// the variable: `"lat" was not read, so a note about it may be
        /// missing: 1 key is not fetched: "lat/c/0"`, one clause per
        /// coordinate, joined by `; `. A read that fails while the slice is
        /// placed, which names no one coordinate, is `the field's placement
        /// was not worked out, so a note about it may be missing: …`.
        ///
        /// The listing itself does not fail for these. A Zarr host lists a
        /// store before it fetches the coordinate chunks, so its first
        /// listing names the coordinates here, with the keys not fetched.
        /// Once the host has fetched the chunks of every coordinate named and
        /// lists again, they read. `Session::coordinate_chunks`
        /// (`coordinateChunks`) names each axis's 1-D coordinate only: a 2-D
        /// pair the variable's `coordinates` attribute names, or WRF's
        /// `XLAT` and `XLONG`, which placing the slice can read, are not
        /// among them. A coordinate whose bytes were read but do not decode
        /// is not named here. The reader's prose, for showing; it may be
        /// reworded.
        pub notes_not_read: Option<String>,
        /// Why a read of this variable fails in this build, or `None` when
        /// its storage is one this build decodes (#1136).
        ///
        /// Found when the container is opened, from what it states about
        /// the variable's storage, without reading a chunk: a Zarr array
        /// whose codec chain this build does not decode, such as `bz2`, or
        /// an HDF5 dataset stored through a filter it does not undo, such as
        /// scale-offset. The variable stays in the list at its own index,
        /// and [`crate::Session::undecodable`] names it too. Reading a slice
        /// of it fails with the error `reason` gives. A host shows it in the
        /// picker and does not offer to draw it.
        pub unreadable: Option<Unreadable>,
    }

    /// One axis of a variable, with the coordinate values along it (#171).
    ///
    /// What a host labels a cross-section's axes from: a plot of any two
    /// dimensions needs the numbers down its side and along its foot, and those
    /// are the 1-D coordinate array CF names after the dimension. `coordinates`
    /// is `None` when the container holds no such array — an axis is then its
    /// own index — and `units` is empty when it states none.
    #[serde(rename_all = "camelCase")]
    pub struct AxisValues {
        /// The dimension's name, as the container spells it.
        pub dimension: String,
        /// How many points it has, whether or not it has coordinates.
        pub length: u64,
        /// The coordinate value at each index, in index order.
        pub coordinates: Option<Vec<f64>>,
        /// The coordinate array's own `units`, or `None` when it states none or
        /// the axis has no coordinate array (#775). For a time axis this is the
        /// CF form, `hours since 2020-01-01`.
        ///
        /// A NetCDF-4 `units` stored as a list of several strings is not one
        /// unit, and no element can be chosen for it with certainty, so it
        /// is every element as `ncdump` prints them, each quoted:
        /// `"hours since 2000-01-01", "days since 2000-01-01"`. That is no
        /// time unit, so the time is not dated, and the host shows what the
        /// file states (#1570). A one-element list is the string itself.
        pub units: Option<String>,
        /// The coordinate array's own `calendar`, as the file spells it, or
        /// `None` when it states none or the axis has no coordinate array
        /// (#1033). CF §4.4.1 counts a time on this calendar, and reads none
        /// as `standard`. Passed as stated, not normalized: a host that writes
        /// a time as a date checks it first, since a `noleap` or `360_day`
        /// time is not a Gregorian date.
        ///
        /// A calendar stored as a list of several strings names none of them
        /// for certain, so, as with `units`, it is every element quoted, such
        /// as `"noleap", "360_day"`, a calendar no host recognizes: the time
        /// is not dated on either (#1570).
        pub calendar: Option<String>,
        /// Whether the axis is vertical, and which way its values increase,
        /// from its coordinate array's attributes by CF §4.3; `None` for an
        /// axis CF does not mark vertical, or one with no coordinates. A host
        /// draws a vertical axis the right way up from this (#1043).
        pub vertical: Option<Vertical>,
        /// Why the times along this axis are not shown as dates, when the
        /// file's own attributes are why, or the reader lost them, or `None`
        /// (#1604, #1687).
        ///
        /// Set only for an axis whose coordinates decode (an undecodable
        /// one gets `None`): a time axis whose `calendar` or `units` is a
        /// list of several values that are not all numbers, or a value that
        /// is neither text nor numbers, or one the reader could not read; and
        /// any axis whose `units` the reader could not read. A note starts
        /// `not shown as a date: `, except one for lost `units`, which can
        /// land on an axis that is no time and so leads with the loss.
        ///
        /// **A host does not date an axis this is set on**, whatever `units`
        /// and `calendar` say. With a lost calendar `calendar` is `None`,
        /// which CF reads as `standard`, and an attribute read in part gives
        /// `units` or `calendar` its first element only; dated on either, a
        /// `noleap` day 365 would show as 2000-12-31.
        ///
        /// A time axis is one whose `units`, read as the file's own text (a
        /// list or an object as the container renders it), contain ` since `
        /// in any letter case (CF §4.4), as in `days since 2000-01-01`. A
        /// `units` of `null`, a boolean or a number is no time, so it gets no
        /// note.
        ///
        /// For a time axis, by the kind of value:
        ///
        /// - One string, blank or not, or a list of one string (which every
        ///   reader keeps as that string): no note.
        /// - A number, or a list of numbers: no note on `calendar`. The note
        ///   for it is [`Self::calendar_not_dated`] (#1645).
        /// - A list of two or more values that are not all numbers (#1570):
        ///   `not shown as a date: its calendar holds several values`, or
        ///   `not shown as a date: its units hold several values` on `units`.
        /// - Anything else that is not a string or numbers (#1630): `null`, a
        ///   boolean, an object, an empty list, a list of one thing that is
        ///   not a string such as `[true]`, or a list of one list: `not shown
        ///   as a date: its calendar is not text`. On `units` the same kinds
        ///   give `its units are not text` once their rendering contains
        ///   ` since `, as an object or `[["days since 2000-01-01"]]` does,
        ///   though a bare `null` or boolean cannot.
        /// - Both attributes at fault with the same kind: one note, `not
        ///   shown as a date: its units and calendar hold several values`.
        ///   With different kinds, `not shown as a date: its units hold
        ///   several values and its calendar is not text`.
        /// - Neither at fault, and a `month_lengths` attribute, which
        ///   defines a calendar of the file's own (CF §4.4.5) that no host
        ///   counts, whatever `calendar` says (#1033): `not shown as a date:
        ///   its calendar is one the file defines with month_lengths`.
        ///
        /// What the reader could not read (#1687), from
        /// `ArraySource::unread_attribute_names`:
        ///
        /// - A `calendar` left out: `not shown as a date: its calendar was
        ///   not read`. One kept as its first element only: `its calendar
        ///   was read only in part`.
        /// - A `units` left out: `its units were not read, so it is not
        ///   shown as a date`, on any axis, since nothing then says whether
        ///   it is a time. One read in part: `not shown as a date: its units
        ///   were read only in part`, on a time axis.
        /// - A `units` absent from an array that lost attributes whose names
        ///   were not read: `its units may not have been read, so it is not
        ///   shown as a date`, on any axis. A `calendar` absent from one:
        ///   `not shown as a date: its calendar may not have been read`, on a
        ///   time axis only, since most axes have no calendar.
        /// - A lost `calendar` is noted only on an axis whose `units` are a
        ///   time or were lost too. An axis whose `units` were read and are
        ///   not a time gets no note.
        /// - Both, combined as above: `its units and calendar were not read,
        ///   so it is not shown as a date`, or `not shown as a date: its
        ///   units were read only in part and its calendar was not read`.
        ///
        /// A host that shows such a time as a number puts this beside it, so
        /// the number is not taken for a fault. `None` for every other axis,
        /// including a time a host does not date for reasons of its own, such
        /// as a calendar it does not count (#1033).
        pub not_dated: Option<String>,
        /// Why the times along this axis are not shown as dates, when its
        /// `calendar` is a number or a list of numbers, or `None` (#1645).
        ///
        /// CF §4.4.1 makes `calendar` a string. A number names no calendar for
        /// certain (`360` may mean `360_day`), so the time is dated on none,
        /// the standard one included. [`Self::not_dated`] gives no note for a
        /// number, as in 0.6.1. Today [`Self::calendar`] carries the number
        /// as the file writes it, such as `360` or `1, 2`, which no host
        /// counts as a calendar. This is the note [`Self::not_dated`] would
        /// give if it counted a number as not text, as it counts every other
        /// value that is no string: `not shown as a date: its calendar is not
        /// text`, or that combined with a note on `units` as listed there,
        /// such as `not shown as a date: its units hold several values and its
        /// calendar is not text`.
        ///
        /// Set only where the `calendar` is numbers and that note would be
        /// set; `None` otherwise, including on an axis whose `units` are no
        /// time or whose coordinates do not decode.
        ///
        /// **A host does not date an axis this is set on**, and shows this
        /// beside the number in place of [`Self::not_dated`]. The reader's
        /// prose, for showing; it may be reworded.
        pub calendar_not_dated: Option<String>,
        /// Each coordinate as a date and time on the axis's own calendar, in
        /// index order, or `None` for an axis whose values are not dates
        /// (#1033).
        ///
        /// Set for a time axis whose `units` are `<unit> since <reference>`
        /// and whose `calendar` is one CF defines and Fieldglass counts:
        /// `standard` (or `gregorian`, or none stated), `proleptic_gregorian`,
        /// `julian`, `noleap` (`365_day`), `all_leap` (`366_day`) and
        /// `360_day`, in any letter case. So `360 days since 2000-01-01` on
        /// `360_day` is `2001-01-01T00:00:00`, not the Gregorian 2000-12-26.
        /// `None` for any other calendar, such as `none`, `utc`, `tai` or one
        /// a file defines with `month_lengths`, for a reference that is not a
        /// date of its calendar, and for an axis with [`Self::not_dated`] or
        /// [`Self::calendar_not_dated`] set.
        ///
        /// **The format is stable, and a host may parse it.** Each date is
        /// ISO 8601's `YYYY-MM-DDTHH:MM:SS`, the year in four digits, rounded
        /// to the millisecond: `.mmm` follows the seconds, three digits,
        /// only when the time falls off a whole second; a year below 0 is
        /// written with a `-` before its four digits (`-0001-12-31T00:00:00`,
        /// years counted astronomically, so year 0 is the year before year
        /// 1). No zone is written: a zone offset in the reference is applied,
        /// so every date is at zero offset.
        ///
        /// The list is all or nothing: `None` too when any value has no date,
        /// one past the years -9999 to 9999, or before year 1 on `standard`
        /// or `julian`, where CF makes negative years invalid and year 0
        /// marks a deprecated climatology, so it is not dated. An axis reads
        /// as dates from end to end or as numbers from end to end. The rules
        /// are those of the core crate's `cf::time` module, checked against
        /// cftime.
        ///
        /// `months since` and `years since` are not dated: UDUNITS makes a
        /// month a twelfth of a year of 365.242198781 days, not a calendar
        /// month, so `1 months since 2000-01-01` is 2000-01-31T10:29:03.831 and
        /// would read as a date nobody meant.
        ///
        /// A host that writes the axis as dates can take them from here, so
        /// every host counts a calendar the same way.
        pub dates: Option<Vec<String>>,
        /// The coordinates of an axis that has some of them, and gaps where
        /// the rest are missing, or `None` (#2535).
        ///
        /// [`Self::coordinates`] and [`Self::dates`] are all or nothing, so an
        /// axis with one missing value has neither. That happens when records
        /// were written past a time coordinate's own length: a NetCDF-4
        /// unlimited `time` written for 2 records on a dimension of 5 reads
        /// `[0, 6, _, _, _]`, as netCDF4-python reads it. This keeps the
        /// written values and marks the gaps.
        ///
        /// Set only when the axis has a coordinate array that reads, and at
        /// least one of its values is present and at least one is missing
        /// (masked or not finite). So at most one of [`Self::coordinates`]
        /// and this is set. An axis this is set on gets `None` in
        /// [`Self::units`], [`Self::calendar`], [`Self::vertical`],
        /// [`Self::not_dated`] and [`Self::calendar_not_dated`], as before.
        pub coordinates_with_gaps: Option<CoordinatesWithGaps>,
    }

    /// An axis's coordinates where some are missing (#2535): see
    /// [`AxisValues::coordinates_with_gaps`] and
    /// [`Line::coordinates_with_gaps`].
    ///
    /// The three lists are each one entry per index, in index order, as long
    /// as the axis: [`AxisValues::length`], or the line's points.
    #[serde(rename_all = "camelCase")]
    pub struct CoordinatesWithGaps {
        /// The coordinate value at each index, and `0` at a gap: read
        /// [`Self::mask`] to tell the two apart.
        pub values: Vec<f64>,
        /// `1` where the index has a value, `0` at a gap, as in
        /// [`Field::mask`].
        pub mask: Vec<u8>,
        /// The coordinate array's `units`, read as [`AxisValues::units`] reads
        /// them for an axis with every coordinate. The top-level field stays
        /// `None` on an axis with gaps, so a host labels this one from here.
        pub units: Option<String>,
        /// The coordinate array's `calendar`, read as
        /// [`AxisValues::calendar`] reads it for an axis with every
        /// coordinate.
        pub calendar: Option<String>,
        /// Whether the axis is vertical, and which way its values increase,
        /// read as [`AxisValues::vertical`] reads it for an axis with every
        /// coordinate (#2559). A host shows a pressure in pascals in the
        /// unit it shows the same axis in with every coordinate.
        pub vertical: Option<Vertical>,
        /// Why the times along this axis are not shown as dates, as
        /// [`AxisValues::not_dated`] says it for an axis with every
        /// coordinate, or `None`. A host does not date an axis this is set
        /// on.
        pub not_dated: Option<String>,
        /// Why the times along this axis are not shown as dates when its
        /// `calendar` is a number or a list of numbers, as
        /// [`AxisValues::calendar_not_dated`] says it for an axis with every
        /// coordinate, or `None`. A host does not date an axis this is set
        /// on, and shows this in place of [`Self::not_dated`].
        pub calendar_not_dated: Option<String>,
        /// Each value as a date, in [`AxisValues::dates`]'s format and on its
        /// rules, and an empty string at a gap; or `None` for an axis whose
        /// values are not dates.
        ///
        /// `None` too when any value that is present has no date: the
        /// values read as dates from end to end, skipping only the gaps, or
        /// as numbers from end to end.
        pub dates: Option<Vec<String>>,
    }

    /// A vertical axis, as CF §4.3 identifies one: by a `positive` attribute,
    /// by `units` of pressure, or as `axis = "Z"` (#1043).
    ///
    /// What a host needs to draw it the right way up. One rule covers every
    /// oriented case: a [`Positive::Down`] axis is drawn with its values
    /// increasing down the page, which puts a pressure axis's surface
    /// (1000 hPa) at the bottom and a depth axis's surface (0 m) at the top.
    #[derive(Copy, Eq)]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Vertical {
        /// Which way the values increase: the file's `positive` attribute,
        /// `down` for a pressure that states none, or the direction its CF
        /// standard name fixes. `None` for a Z axis nothing orients, which a
        /// host leaves in storage order rather than guess.
        pub positive: Option<Positive>,
        /// Whether a profile along it is drawn on the logarithm of its values:
        /// an atmospheric pressure. A sea pressure (`dbar`) runs down but is
        /// drawn linear, like the depth it stands for.
        pub log_pressure: bool,
        /// Whether this is an air pressure stated in pascals: the array has no
        /// `standard_name` and its `units` is `Pa`, or its `standard_name` is
        /// `air_pressure` and its `units` is `Pa`, `pascal` or `pascals`.
        /// `false` for any other `standard_name`, whatever the units. A host
        /// may show such a coordinate in hectopascals. The coordinates and
        /// `units` beside it are as the file states them.
        ///
        /// [`crate::Session`] sets it from the array's attributes. Converting a
        /// `fieldglass_core::cf::VerticalAxis`, which carries none, gives
        /// `false`. An object written before 0.7.0 has no such key and reads
        /// as `false`.
        #[serde(default)]
        pub pascals: bool,
    }

    /// Which way a vertical axis's values increase, CF's `positive` (§4.3).
    #[derive(Copy, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum Positive {
        /// Upward: a height.
        Up,
        /// Downward: a depth, or a pressure.
        Down,
    }

    /// Whether the u and the v a caller drew arrows from are the two
    /// components of one vector, read from the parameter each names (#1049):
    /// [`crate::Session::vector_pairing`]'s answer.
    ///
    /// Never a refusal. Arrows are drawn from any two fields on one grid in
    /// one frame, and this is what a host says beside them, so wind speed
    /// paired with wind direction is drawn and labeled rather than refused.
    /// The rule, and every table it covers, is
    /// [`fieldglass_core::vector_pair`]'s.
    #[derive(Copy, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum VectorPairing {
        /// u is the eastward (or along-x) component and v its northward (or
        /// along-y) partner.
        Recognized,
        /// The two are a pair in the wrong order: u is the northward
        /// component and v the eastward one.
        Swapped,
        /// The two are not the components of one vector.
        NotAPair,
        /// Can't tell: a field has no name to read (a GRIB parameter no
        /// table names or one its table names only with a placeholder, or a
        /// variable with no usable `standard_name`), and its partner's name
        /// does not settle it. A host says nothing beside the arrows for it.
        Unknown,
    }

    /// Whether the u and the v a caller drew arrows from are at one level and
    /// one time, from one run and one ensemble member (#1140):
    /// [`crate::Session::vector_mismatch`]'s answer, beside
    /// [`VectorPairing`], which reads the parameters alone.
    ///
    /// Never a refusal, as [`VectorPairing`] is not. Arrows are drawn from any
    /// two fields on one grid in one frame; this is what a host says beside
    /// arrows that mix two levels, times, runs or members, or one member with
    /// an ensemble mean or spread (#1794). Each field is `None` when the
    /// two agree, and also when either one states nothing to compare: a host
    /// says nothing for it.
    ///
    /// The two strings of each pair are u's, then v's, worded for a note
    /// beside the arrows rather than for a caller to parse.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct VectorMismatch {
        /// u's level and v's, when the two are at different levels. For GRIB,
        /// the level type and value (both surfaces of a GRIB2 layer),
        /// compared as the message codes them: one height stated with two
        /// scale factors is one level, and a surface that names a place, such
        /// as the ground, is one level whatever value it states. A level
        /// whose type states its unit reads as the value and that unit, such
        /// as `850 hPa`, `10 m above ground`, `0–0.1 m below ground`, `320 K
        /// isentropic` and `2 PVU` (#2427), or with the value in a sentence,
        /// such as `Lowest level where cloud cover exceeds 50%`. That is
        /// every GRIB1 type that Code Table 3 gives a unit, and every GRIB2
        /// type that Code Table 4.5 gives one but 172 (#2475). Any other
        /// level reads as [`MessageInfo::display_level`] and
        /// [`MessageInfo::display_level_type`] word it. A pressure reads in
        /// hectopascals. When two levels of different types read alike,
        /// such as a GRIB1 isobaric level at 500 hPa and an isobaric
        /// surface at 50000 Pa, each names its level type after it:
        /// `500 hPa, isobaric level` and `500 hPa, isobaric surface`. When
        /// the two types share a name too, as NCEP's isobaric level in
        /// pascals (type 126) shares the one in hectopascals (100), each
        /// also gives its type's code: `500 hPa, isobaric level (type 100)`.
        /// `None` when either
        /// message states no level to compare: a GRIB2 first surface or a
        /// GRIB1 level type coded missing, or a value coded missing on a
        /// GRIB2 first surface, or a GRIB1 level, that takes one, where a
        /// GRIB2 first surface's value counts as coded missing only when its
        /// second surface is absent, coded missing (255) or has its value
        /// coded missing too, and a GRIB1 layer's value
        /// is coded missing when both its bounds are. A GRIB2 first surface
        /// whose value is coded missing beside a second surface that states
        /// one, or names a place, leaves the layer's top unknown: the first
        /// surface's type and the second surface are still compared, and the
        /// label names the missing end, `850 hPa bottom, top missing`
        /// (#2534). A
        /// GRIB2 second surface whose value is coded
        /// missing leaves the layer's bottom unknown, not the level: the
        /// first surfaces and the second's type are still compared, its value
        /// is not, and the label leaves it out unless the two first surfaces
        /// read alike, when it names its type (#2500). A GRIB1 layer with one
        /// bound coded missing still compares its level type and its other
        /// bound, and its label names the missing bound: `500 hPa top, bottom
        /// missing` (#2514). For NetCDF and Zarr, a
        /// vertical coordinate each variable is held at whatever the slice:
        /// a CF scalar coordinate (§5.7) or a vertical axis of length 1,
        /// with its units.
        pub level: Option<[String; 2]>,
        /// u's time and v's, when the two are at different times. For GRIB,
        /// the reference time and the forecast step or window, as
        /// [`MessageInfo::reference_time`] and [`MessageInfo::forecast`]
        /// state them: two messages valid at one instant from two runs are
        /// two times, because the arrows would mix two forecasts. The
        /// reference time is left out of both strings when the two share it.
        /// For NetCDF and Zarr, a time coordinate (one whose units say
        /// `since`) each variable is held at whatever the slice, as for
        /// `level`.
        pub time: Option<[String; 2]>,
        /// u's reference time and v's, when the two are from different runs:
        /// `time` then names each run as well. GRIB only, as
        /// [`MessageInfo::reference_time`] states it. NetCDF and Zarr state
        /// no run that this reads (a variable's time is its time coordinate
        /// alone), so it is `None` for them today.
        pub run: Option<[String; 2]>,
        /// u's ensemble member and v's, as numbers, when both are members of
        /// an ensemble and the members differ: the number
        /// [`MessageInfo::ensemble_member`] reads, GRIB2's perturbation number
        /// or the member GRIB1 writes in ECMWF's or NCEP's PDS extension. For
        /// NetCDF and Zarr, a CF `realization` coordinate each variable is
        /// held at whatever the slice, as for `level`.
        pub ensemble: Option<[String; 2]>,
        /// u's kind of ensemble field and v's, when one is a derived forecast
        /// (the mean, spread or another product of a whole ensemble) and the
        /// other is one member, or the two are derived forecasts of different
        /// kinds (#1794). For GRIB2, the derived forecast of templates 4.2 and
        /// 4.12 (Code Table 4.7), worded with the table's name, such as
        /// `the unweighted mean of all members`, and a member as
        /// `member 7`, from the perturbation number `ensemble` compares.
        /// `None` when either is neither a derived forecast nor a member, or
        /// its derived forecast is coded missing; two members are
        /// `ensemble`'s. GRIB1, NetCDF and Zarr state no derived forecast
        /// that this reads, so it is `None` for them today.
        pub derived_forecast: Option<[String; 2]>,
    }

    /// Which element type a caller wants back from a decode.
    #[derive(Default, Copy)]
    #[serde(rename_all = "snake_case")]
    pub enum Dtype {
        /// Whatever the source supports losslessly — the default, and the only
        /// setting that never discards precision.
        ///
        /// [`Values::F32`] comes back **only if every present value survives the
        /// round trip**, otherwise [`Values::F64`] does. That is stricter than
        /// "the packing used 24 bits or fewer", and deliberately so. A
        /// simple-packed value is `(R + X·2ᴱ)·10⁻ᴰ`: at 24 bits the *ordinals*
        /// fit an `f32` mantissa, but the values need `log2(max|v| / 2ᴱ)` bits
        /// once the reference value sits far from zero relative to the quantum,
        /// and a non-zero decimal scale factor makes the quantum a negative
        /// power of ten, which no binary float represents exactly at all.
        /// Checking the decoded numbers costs one pass and answers the question
        /// the bit count only approximates: does this field fit?
        ///
        /// Masked cells do not participate — their value is not data.
        #[default]
        Auto,
        /// Narrow to `f32` whatever the source was. The caller has decided the
        /// loss is acceptable (an `R32F` texture, say).
        F32,
        /// Widen to `f64` whatever the source was.
        F64,
    }

    /// Units an [`Affine`] origin and spacing are expressed in.
    #[serde(rename_all = "snake_case")]
    pub enum AxisUnits {
        /// Degrees **in the plane [`Georef::proj4`] names**, which for
        /// `latlon` and `gaussian` is geographic — `x0`/`dx` are longitudes,
        /// `y0`/`dy` latitudes.
        ///
        /// `rotated_latlon` also reports degrees, and they are **not**
        /// geographic: its CRS is a PROJ `ob_tran` and its corners are
        /// rotated-frame coordinates, which is the whole reason the frame is
        /// named. A host that read them as longitude and latitude would put a
        /// COSMO domain in the Sahara. The unit is not enough on its own; the
        /// CRS beside it is what says what the degrees measure.
        Degrees,
        /// Projected families: `x0`/`y0` are the grid origin in the projection
        /// plane described by [`Georef::proj4`], with no false easting or
        /// northing, and `dx`/`dy` are metre spacings carrying the scan sign.
        Metres,
    }

    /// Whether a grid can be placed on the Earth, and why not when it cannot
    /// (#776).
    ///
    /// The reason [`Georef::corners`] alone does not give: a `null` corner pair
    /// can mean there is nothing to place, or that there is a raster and the
    /// projection cannot place it, and a host acts differently on the two. The
    /// first has nothing to draw. The second still draws in its own grid
    /// coordinates and only the map is missing.
    ///
    /// A sibling of the value rather than a wrapper around it (#574's decision):
    /// the corners stay a plain `[f64; 4] | null`, and this says which absence
    /// a `null` is.
    #[derive(Copy, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum Placement {
        /// The grid has a raster and its projection places at least part of it:
        /// [`Georef::bounds_lonlat`] is present.
        ///
        /// Not a promise that every cell has a position. A full-disc satellite
        /// image is placed, and its corner pixels look past the Earth, so its
        /// [`Georef::corners`] is `null` while the disc itself is on the map.
        Placed,
        /// There is genuinely nothing to place: the family carries no grid
        /// points of its own (spectral coefficients, HEALPix pixels, bi-Fourier
        /// coefficients), the grid declares zero columns or rows, or the
        /// message states no grid at all (GRIB1 predefined grid 255).
        ///
        /// Not "this build cannot read the grid": a template this build does not
        /// model is [`Unsupported`](Self::Unsupported), and a raster with no
        /// usable projection is [`Unplaceable`](Self::Unplaceable). Those two
        /// have grid points; this one has none.
        ///
        /// On a [`MessageInfo`] this is about where the *values* land, so a
        /// spectral or HEALPix message is [`Placed`](Self::Placed) there: its
        /// values are synthesized onto a global lat/lon raster, even though the
        /// grid it declares is `no_raster`. A HEALPix message whose template
        /// places its pixels some way this build does not is not placed, and
        /// is [`Refused`](Self::Refused) or [`Unsupported`](Self::Unsupported)
        /// there, never this: [`MessageInfo::placement_refusal`] says why
        /// (#2103, #2119).
        NoRaster,
        /// There is a raster, and nothing places any of it on the Earth: a
        /// polar stereographic grid stating a zero grid step, a Lambert cone
        /// whose standard parallels are both on the equator, a first point the
        /// forward map sends to infinity, a §3.90 camera that sees no Earth, a
        /// GRIB2 rotation or scale factor that is not a finite number (#823), or
        /// a NetCDF, HDF5 or Zarr slice with no coordinates to place it by. The
        /// grid still renders in its own grid coordinates; it has no position on
        /// a map.
        Unplaceable,
        /// The message declares a grid in a template this build does not model
        /// (a GRIB2 §3 template such as 3.4, a GRIB1 data representation type
        /// such as 90), so the grid has points and this build knows neither
        /// their shape nor where they are.
        ///
        /// Kept apart from [`NoRaster`](Self::NoRaster) because the reasons
        /// differ and so does what fixes them: nothing makes a spectral field a
        /// raster, and support for the template would make this one placeable.
        /// Nothing decodes it today, so a host offers no render.
        ///
        /// A GRIB2 HEALPix message is reported so on a [`MessageInfo`] and by
        /// `Session::place_message` when its template states a defined value
        /// this build does not place: a grid point position other than the
        /// pixel centers, or a scanning mode other than 0. `fieldglass-grib2`
        /// decodes its values, and `Session::decode` refuses them, since
        /// placing them needs support for that value.
        /// [`MessageInfo::placement_refusal`] says which value (#2103).
        Unsupported,
        /// A GRIB1 message with no grid description, identified only by a
        /// predefined grid number (WMO ON388 Table B) this build does not have
        /// in its catalog. The message names a grid; this build cannot say
        /// which.
        ///
        /// Only [`MessageInfo::placement`] reports this. A [`Georef`] exists
        /// only once a grid is known, so its placement is never this one.
        PredefinedUnresolved,
        /// A grid whose points are positioned by coordinates outside the
        /// message, and this session has none for it: a GRIB2 §3.101 general
        /// unstructured grid, such as DWD's ICON, which names its grid by a
        /// UUID and a grid number and carries no positions (ADR-0019).
        ///
        /// Unlike [`Unsupported`](Self::Unsupported), this build reads the
        /// template, and its values decode: one row of cells, in the order the
        /// grid lists its points, so statistics and the matrix export work.
        /// Nothing that needs a position does, and a host offers no render.
        /// The coordinates are in a file the user can supply: for ICON, the
        /// CLAT and CLON messages DWD publishes beside every field, or the
        /// grid's NetCDF file (#1988). When they are in the same file, or a
        /// host hands them to `Session::attach_grid`, the field is
        /// [`Placed`](Self::Placed) instead (#420), and
        /// [`MessageInfo::unstructured_grid`] names the grid either way.
        GridUnresolved,
        /// The message states where its grid points go, and the statement is
        /// damaged: a value its code table reserves or codes missing. So
        /// nothing places it, nothing draws it, not even in its own grid
        /// coordinates, and `Session::decode` refuses it.
        /// [`MessageInfo::placement_refusal`] says why, in the words of that
        /// refusal, and [`GridSupport::source_view`] is `false` (#2119).
        ///
        /// Unlike [`Unplaceable`](Self::Unplaceable), nothing renders it in
        /// its own grid coordinates either: a HEALPix grid is a list of
        /// pixels, with no rows and columns of its own. Unlike
        /// [`Unsupported`](Self::Unsupported), the statement is not a valid
        /// one this build does not model, so support for more of the format
        /// would not place it; the file is wrong.
        ///
        /// Today only a GRIB2 HEALPix message (§3.150) is reported so, on a
        /// [`MessageInfo`] and by `Session::place_message`: its `Lo` is all
        /// ones, or its grid point position or a scanning-mode bit is one its
        /// table reserves or codes missing. Its declared
        /// [`MessageInfo::grid`] is still the HEALPix one, `no_raster`, and
        /// its `supports` is empty too. A grid point position in code table
        /// 3.8's range for local use (192-254) is a defined value, so it is
        /// [`Unsupported`](Self::Unsupported), not this.
        Refused,
    }

    /// Which of the operations that need a position for each grid point this
    /// grid takes (#945), whether its warp can blend cells (#1225), and
    /// whether its cells as stored are a picture of it (#2083).
    ///
    /// The answers are the umbrella's own gates, asked ahead of time:
    /// `contours` is whether `render::contour_polylines` would draw this grid,
    /// `vectors` whether `render::vector_polylines` would, `long_csv` whether
    /// `render::field_csv` would write its `"long"` layout, and `zonal_mean`
    /// whether `render::zonal_mean` would average it. `bilinear` is the
    /// warp's own rule (`Resampling::from_grid` over the geometry's
    /// `resampling()`) for a geometry that places something, and
    /// `source_view` whether `Session::render` would paint it. So a host can
    /// disable an offer with a reason instead of making the call and showing
    /// the refusal, and it needs no list of grid families to do so.
    ///
    /// **Not derivable from [`Placement`] or
    /// [`Georef::reprojectable`].** A full-disc space view is placed and
    /// reprojects, and none of its point operations is taken, whatever its
    /// extent: a satellite sector wholly on the Earth is refused as well as a
    /// full disc, because a space view has no forward map yet (the operations
    /// are not available for it), not because any of its points lacks a
    /// position. A lat/lon grid
    /// scanned east to west does not reproject and takes all four point
    /// operations. A rotated
    /// or projected grid takes contours, arrows and the long CSV, and no
    /// zonal mean, because its rows are not circles of latitude.
    ///
    /// `contours` and `vectors` also need cells to join: a grid with a single
    /// row or column (a NetCDF slice on an axis of length one, a one-row
    /// lat/lon message, a lookup grid that is a list of cells) has positions
    /// and no neighbors, so both are `false` and `long_csv` is not.
    ///
    /// Each answer is about the grid alone. A call can still be refused for
    /// its other inputs: a u and a v that do not line up, values of the wrong
    /// length.
    #[derive(Copy, Eq)]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct GridSupport {
        /// Contour lines can be traced and placed on a map.
        pub contours: bool,
        /// Wind or current arrows can be drawn, with this grid as the u
        /// component's.
        pub vectors: bool,
        /// The long CSV layout (`lat,lon,value` per point) can be written. The
        /// matrix layout needs no position and is taken by every grid.
        pub long_csv: bool,
        /// A zonal mean can be taken: the grid's rows are circles of latitude,
        /// and each has a latitude to report.
        pub zonal_mean: bool,
        /// Bilinear resampling changes a map of this grid: the warp blends
        /// the cells around each pixel when asked to.
        ///
        /// `false` for a list of cell centers (a NetCDF or Zarr field placed
        /// by 2-D coordinates, such as a satellite swath or a tripolar ocean
        /// grid), which the warp draws nearest whatever is asked, and for a
        /// grid whose geometry places nothing (an unmodeled template,
        /// degenerate constants). Scan direction is not consulted, so a host
        /// checks [`Georef::reprojectable`] too before offering a Resampling
        /// choice.
        pub bilinear: bool,
        /// The grid is a picture as it is stored: `Session::render` and a
        /// render to the `"source"` target paint cell `(i, j)` at pixel
        /// `(i, j)`.
        ///
        /// `false` for a lookup grid with a single row or column, such as an
        /// ICON field placed by its CLAT and CLON: its cells are a list in the
        /// order the grid gives them, so a host draws it on a map instead
        /// (#2083). `false` too for a grid nothing has placed yet
        /// ([`Placement::GridUnresolved`]), which nothing draws, and for a
        /// message with a [`MessageInfo::placement_refusal`], which nothing
        /// draws either (#2103, #2119).
        ///
        /// Always set by this release. `None` only in an object written by
        /// one before 0.7.0, which did not say.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub source_view: Option<bool>,
    }

    /// Where a grid's raster sits in the plane [`Georef::proj4`] names: the
    /// first scanned point's cell center, the step from it along each axis,
    /// and the units all four are measured in.
    ///
    /// One object rather than five sibling fields so that they cannot disagree
    /// (#870). A grid with no plane has no affine at all, and so no units; it
    /// does not report "degrees" beside a missing origin.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Affine {
        /// Plane coordinate of the first grid point's cell center, along the
        /// column axis.
        pub x0: f64,
        /// Plane coordinate of the first grid point's cell center, along the
        /// row axis.
        pub y0: f64,
        /// Signed step between columns. `None` for an axis with no constant
        /// step, such as a single column.
        pub dx: Option<f64>,
        /// Signed step between rows. Negative for the usual north-to-south
        /// scan, so `y0 + j * dy` walks the rows as stored. `None` for a
        /// Gaussian grid, whose rows are not uniformly spaced: inventing a mean
        /// step would misplace every row but the middle.
        pub dy: Option<f64>,
        /// What `x0` / `y0` / `dx` / `dy` are measured in.
        pub units: AxisUnits,
    }

    /// Where a decoded field sits on the Earth, flattened to what a host reads.
    ///
    /// A browser map library needs two things and this carries both: a CRS it
    /// can name ([`proj4`](Self::proj4)) and an [`affine`](Self::affine)
    /// placing the raster in that CRS. Everything is `Option` because a family
    /// that cannot state it says so rather than guessing, and a grid this build
    /// does not model has none of it.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Georef {
        /// The grid itself, as `core` models it.
        ///
        /// The fields below are a flattened *view* of this, which is what a
        /// host reads; this field is what the engine needs back to place a
        /// point — `warp`, `probe`, and `contours` all invert through it, and
        /// the inverse is a projection, not something four scalars reconstruct.
        /// Keeping the two together means a field carries everything an
        /// operation on it needs, which is the whole point of the host owning
        /// the memory. It serializes, so a `Field` still survives a JSON round
        /// trip whole.
        ///
        /// `core` does not derive `JsonSchema` (it is a decode-side crate and
        /// the derive would follow it everywhere), so under the `schema`
        /// feature this field is described as the tagged object it serializes
        /// to. A generated `.d.ts` types it loosely and a host does not read it.
        #[cfg_attr(feature = "schema", schemars(schema_with = "geometry_schema"))]
        pub geometry: GridGeometry,
        /// The family tag `core` reports: `latlon`, `gaussian`, `mercator`,
        /// `rotated_latlon`, `lambert`, `polar_stereo`, `transverse_mercator`,
        /// `lambert_azimuthal`, `space_view`, `lookup`, `unstructured`, or
        /// `unsupported`. `unstructured` is a GRIB2 §3.101 grid whose
        /// coordinates this session does not have; once it has them the same
        /// grid is `lookup`.
        ///
        /// On a placed §3.101 grid this is the one place `kind` is not the tag
        /// of [`geometry`](Self::geometry): `geometry` stays the grid's identity
        /// (`unstructured`), never its coordinates, so a message list stays
        /// small (ADR-0019 D9). Read `kind` and [`placement`](Self::placement)
        /// from this `Georef`, not from `geometry`.
        pub kind: String,
        /// The family name the **file** uses for its own grid — the decoder's
        /// own grid-type string, and what a grid-type column should show.
        ///
        /// Usually [`kind`](Self::kind), and deliberately not always. It is
        /// more specific for a family this build does not place points on
        /// (`spherical_harmonic`, `healpix`, `unsupported(3.99)`, all of kind
        /// `unsupported`) and for the reduced families, whose rows are widened
        /// onto their regular sibling's raster before anything reads them:
        /// a `reduced_gg` message is `kind` `gaussian` and `label`
        /// `reduced_gaussian`, which is what eccodes calls it and what the
        /// other host shows (#645). A slice placed by its 2-D coordinate
        /// arrays is `kind` `lookup` and `label` `curvilinear`, the name a
        /// NetCDF or Zarr user knows it by, in both hosts (#808).
        ///
        /// A field's own georef reports the grid its *values* are on, so a
        /// synthesized raster is `latlon` in both — see
        /// [`MessageInfo::grid`](crate::api::MessageInfo::grid) for the other
        /// half of that split.
        pub label: String,
        /// Grid columns (west-to-east point count of one row). `None` for a
        /// grid with no raster shape — spherical-harmonic or bi-Fourier
        /// coefficients, HEALPix pixels, a template this build does not read
        /// — where it used to be `0` (#775). `Some(0)` is a grid that declares
        /// zero columns.
        pub ni: Option<u32>,
        /// Grid rows, under the same rule as [`ni`](Self::ni).
        pub nj: Option<u32>,
        /// `[lat_min, lat_max, lon_min, lon_max]` in degrees. `lon_min` may
        /// fall below -180 (or `lon_max` above 180) to describe a window
        /// spanning the antimeridian; do not normalize it into range without
        /// collapsing the span.
        ///
        /// This is where the data is, the geometry's `lonlat_bbox`. A map is
        /// framed by the geometry's `render_window`, which can be wider: a periodic grid's
        /// runs the full turn, and a lookup grid whose cells with a position
        /// lie on one meridian, parallel or point is framed over a square
        /// around them (#2614, #2630). The window a draw used is in its own
        /// `bounds`.
        pub bounds_lonlat: Option<[f64; 4]>,
        /// The first and last scanned grid points, as
        /// `[lat_first, lon_first, lat_last, lon_last]` (#726).
        ///
        /// The corner pair a message list shows, and **not** a bounding box:
        /// these are two diagonally opposite grid points in scan order, so
        /// `lat_last` may be less or greater than `lat_first`.
        /// [`bounds_lonlat`](Self::bounds_lonlat) is the extent.
        ///
        /// An array for the reason `bounds_lonlat` is one, and in the order the
        /// name states. `None` when the family has no raster, or when the
        /// projection cannot place its far corner — reported absent rather than
        /// clamped, so a host shows nothing instead of a plausible fiction.
        /// [`placement`](Self::placement) says which of the two it is.
        ///
        /// Where the container states its corners they are reported as stated
        /// (see [`Georef::from_declared_corners`]), so a grid can carry a
        /// corner pair and still be [`Placement::Unplaceable`]: the file wrote
        /// the numbers down, and the projection it describes cannot use them.
        /// A far corner the container only derives (Lambert, polar
        /// stereographic and Lambert azimuthal state their first point alone)
        /// is placed by the same geometry as everything else here, so it is
        /// never reported for a grid that is not placed (#1011).
        pub corners: Option<[f64; 4]>,
        /// Whether this grid can be placed on the Earth, and why not — the
        /// reason a `null` [`corners`](Self::corners) or
        /// [`bounds_lonlat`](Self::bounds_lonlat) is `null` (#776).
        ///
        /// Computed from [`geometry`](Self::geometry), the same geometry that
        /// fills `bounds_lonlat`, and never from the corners a container
        /// reports. Never [`Placement::PredefinedUnresolved`].
        ///
        /// One exception: `Session::place_message` on a message whose
        /// reader refuses to place it reports the
        /// [`MessageInfo::placement`] that message has,
        /// [`Placement::Refused`] or [`Placement::Unsupported`], whatever its
        /// geometry says (#2103, #2119).
        pub placement: Placement,
        /// Whether the grid can be reprojected: a host may offer map targets
        /// other than the grid's own coordinates, and the warp will place it.
        ///
        /// `core`'s `GridGeometry::reprojectable`, asked with
        /// [`scan`](Self::scan). **Its own field because it is not derivable
        /// from [`placement`](Self::placement) and [`kind`](Self::kind)**
        /// (#776). A placed grid can still decline: a lat/lon, Gaussian,
        /// Mercator or rotated grid scanned east to west, because their inverse
        /// maps assume columns run west to east, and a planar grid whose cell is
        /// larger than the Earth radius the message declares. Deriving it in a
        /// host would mean a family list and the scan rule in every host.
        pub reprojectable: bool,
        /// Which operations that need each grid point's position this grid
        /// takes: contours, arrows, the long CSV and the zonal mean (#945).
        /// [`GridSupport::of`] the [`geometry`](Self::geometry).
        pub supports: GridSupport,
        /// Points per row for a **reduced** grid — `PL`, the number of values
        /// each row really holds — and `None` for every other family (#244).
        ///
        /// A reduced grid's [`geometry`](Self::geometry) is its regular
        /// sibling's, widened to the widest row, which is what lets it reproject
        /// like any other grid. The file's own points are fewer: an N32 reduced
        /// Gaussian grid holds 6,114 values that the widened raster spreads over
        /// 8,192 cells by repeating each short row's values. Anything that
        /// reports individual points rather than painting the raster needs this
        /// to report the file's.
        pub points_per_row: Option<Vec<u32>>,
        /// A PROJ string for the grid's own plane, for a map library that
        /// takes one. `None` for a family this build does not name a CRS for.
        pub proj4: Option<String>,
        /// Where the raster sits in the [`proj4`](Self::proj4) plane. `None`
        /// for a family with no plane — a list of cell centers, spectral
        /// coefficients, HEALPix, a template this build does not model — and
        /// for a grid whose plane states no extent to place it in.
        pub affine: Option<Affine>,
        /// The grid closes on itself in the column axis: one column step past
        /// the last column lands back on the first. A renderer wraps rather
        /// than clamping there, or the seam meridian draws as a hole.
        pub periodic_x: bool,
        /// The order `values` are in, so a consumer can walk them without
        /// re-deriving it.
        ///
        /// This is the decoded raster's order, which is not always the order
        /// the message stored: a GRIB message stored column-major is
        /// transposed while decoding, so its `jConsecutive` is `false` here
        /// even though its scanning-mode octet sets the bit (#792). The two
        /// direction flags say which way the rows and columns run, which no
        /// reader changes while decoding.
        ///
        /// A `core` type, like [`geometry`](Self::geometry), so it is described
        /// to a schema consumer the same way — but written out property by
        /// property rather than loosely, because a host reads these three and
        /// #574 generates its declarations from this schema.
        /// `the_scan_schema_names_every_field_scan_serializes` holds the two in
        /// step.
        #[cfg_attr(feature = "schema", schemars(schema_with = "scan_schema"))]
        pub scan: Scan,
    }

    /// Decoded values, in whichever element type the source supports.
    #[serde(rename_all = "snake_case", tag = "dtype", content = "data")]
    pub enum Values {
        /// Single precision — what a source packed to 32 bits or fewer decodes
        /// to, and what [`Dtype::F32`] forces.
        F32(Vec<f32>),
        /// Double precision — an IEEE-64 source, or [`Dtype::F64`].
        F64(Vec<f64>),
    }

    /// That a spectral field's map shows fewer wavenumbers than the file holds
    /// (#637): the truncation the message declares, and the one its values
    /// were synthesized at.
    ///
    /// **A smoothed field is never shown silently.** A spectral message's
    /// values are synthesized onto the 0.5° global grid, which carries
    /// wavenumbers up to T359; a message declaring more is band-limited to
    /// that, which is the correct picture at that resolution and a different,
    /// smoother field from the one the file holds. This is the fact a host
    /// shows beside it — "shown at T359 of T7999" — carried as data so that
    /// every host has it rather than only the one that wrote the caption.
    ///
    /// A value read out of such a field is the smoothed one; the file's own
    /// value at a point is [`crate::Session::probe_message`].
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct SpectralTruncation {
        /// The truncation `T` the message declares — what its coefficients
        /// hold.
        pub declared: u32,
        /// The truncation the values were synthesized at, always below
        /// `declared`.
        pub truncated_to: u32,
    }

    /// Range and count of the present cells. Absent cells are excluded, so an
    /// all-masked field reports no range at all rather than `±inf`.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Stats {
        /// Smallest present value. `None` when no cell is present.
        pub min: Option<f64>,
        /// Largest present value. `None` when no cell is present.
        pub max: Option<f64>,
        /// How many cells are present, i.e. the count of `1`s in the mask.
        pub valid_count: u32,
    }

    /// One line through an array: its values along one axis, every other axis
    /// held at an index (#172).
    ///
    /// A vertical profile or a time series at a grid point — the plot a viewer
    /// draws beside a map when a user clicks a cell. The values are what
    /// [`crate::Session::decode_slice`] would report at that cell on each slice
    /// along the axis, and a test holds the two to that.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Line {
        /// The values along the axis, in index order. Read `mask` before a
        /// value: an absent point still occupies its slot.
        pub values: Values,
        /// One byte per point: `1` present, `0` absent. Same length as `values`.
        pub mask: Vec<u8>,
        /// Range and count over the present points.
        pub stats: Stats,
        /// The array's name, or the parameter's for a zonal mean. `None` for the
        /// zonal mean of a GRIB2 message whose product template carries no
        /// parameter codes (#775).
        pub variable: Option<String>,
        /// The array's units, as its attributes state them, or `None` when they
        /// state none (#775).
        pub units: Option<String>,
        /// The axis the line runs along, named as the array names it.
        pub dimension: String,
        /// The axis's coordinate values, in index order — the times or levels to
        /// label the line against.
        ///
        /// `None` when the axis has no 1-D coordinate array of its own name, or
        /// when one of its values is absent: a coordinate with a hole has no
        /// honest position to plot that point at, so the host falls back to
        /// indices rather than being handed a gap it would have to invent across.
        pub coordinates: Option<Vec<f64>>,
        /// The coordinate array's units, when there are coordinates.
        pub coordinate_units: Option<String>,
        /// The coordinate array's `calendar`, as [`AxisValues::calendar`]
        /// reads it, when there are coordinates (#1033).
        pub coordinate_calendar: Option<String>,
        /// Whether the axis is vertical, and which way its values increase, as
        /// [`AxisValues::vertical`] reads it, when there are coordinates. A
        /// host draws a vertical line as a profile from this (#1043).
        pub coordinate_vertical: Option<Vertical>,
        /// Why the axis's values are not shown as dates, as
        /// [`AxisValues::not_dated`] reads it, when there are coordinates
        /// (#1687). A host does not date a line's axis this is set on.
        pub coordinate_not_dated: Option<String>,
        /// Why the axis's values are not shown as dates when its `calendar` is
        /// a number or a list of numbers, as
        /// [`AxisValues::calendar_not_dated`] reads it, when there are
        /// coordinates (#1645). A host does not date a line's axis this is set
        /// on, and shows this in place of [`Self::coordinate_not_dated`].
        pub coordinate_calendar_not_dated: Option<String>,
        /// Each coordinate as a date and time on the axis's own calendar, as
        /// [`AxisValues::dates`] reads them, when there are coordinates and
        /// they are dates (#1033).
        pub coordinate_dates: Option<Vec<String>>,
        /// The axis's coordinates when it has some of them and gaps where
        /// the rest are missing, read as
        /// [`AxisValues::coordinates_with_gaps`] reads them, or `None`
        /// (#2559).
        ///
        /// Set only when the axis has a coordinate array that reads, and at
        /// least one of its values is present and at least one is missing.
        /// So at most one of [`Self::coordinates`] and this is set. A line
        /// this is set on gets `None` in the other `coordinate_` fields, as
        /// before. `None` for a zonal mean.
        pub coordinates_with_gaps: Option<CoordinatesWithGaps>,
    }

    /// One decoded field: the values, where they sit, and what they are.
    ///
    /// The host owns this. The façade keeps no decode cache — linear memory
    /// never shrinks and an animation holds many fields — so a field is handed
    /// out once and passed back by reference to every operation that consumes
    /// one.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Field {
        /// The cell values in scan order, `ni * nj` of them. Read `mask`
        /// before a value: an absent cell still occupies its slot.
        pub values: Values,
        /// One byte per cell: `1` present, `0` absent. Same length as `values`.
        pub mask: Vec<u8>,
        /// Grid columns.
        pub ni: u32,
        /// Grid rows.
        pub nj: u32,
        /// Where the cells sit on the Earth.
        pub georef: Georef,
        /// Set when the values are a spectral field band-limited to what the
        /// grid can carry, below the truncation the message declares (#637);
        /// `None` for every other field, including a spectral one the grid
        /// carries in full. A host shows it beside the field.
        pub truncation: Option<SpectralTruncation>,
        /// How the values came from the file (#1973): decoded, synthesized
        /// from spectral coefficients, resampled from HEALPix pixels, or
        /// combined from two fields. [`crate::Session::probe`] reports it with
        /// every value it reads.
        pub origin: ValueOrigin,
        /// Range and count over the present cells.
        pub stats: Stats,
        /// The parameter's name, as the table that resolved it states it.
        ///
        /// # The unresolved-parameter contract
        ///
        /// When no table in this build resolves the message's parameter codes,
        /// this is `Parameter <codes>` — the numeric codes that went
        /// unresolved, slash-separated, outermost first:
        ///
        /// | Format | Rendering | Codes |
        /// |---|---|---|
        /// | GRIB2 | `Parameter 209/10/0` | discipline / category / number |
        /// | GRIB1 | `Parameter 98/128/210` | center / table version / id |
        ///
        /// The codes rather than a bare `"Unknown"` because they are the only
        /// thing that tells a user *which* table is missing, and no other field
        /// carries them all: the discipline is a Code Table 0.0 *name*, and
        /// only `Discipline <n>` for a discipline no table defines. This is
        /// the string every host shows — the umbrella, the
        /// wasm binding and the napi binding all render it from the format
        /// crate's own `unresolved_parameter` (#633).
        ///
        /// `None` only when the message has no parameter codes to name at all,
        /// which is a GRIB2 product template carrying no horizontal product
        /// common (#775). [`units`](Self::units) is `None` in both cases — an
        /// unresolved parameter has a name to show but no unit to state.
        pub parameter: Option<String>,
        /// The parameter's units as its table states them. `None` when the
        /// parameter did not resolve, when the table states no units for it
        /// (a dimensionless quantity, in most tables), or when the array's
        /// attributes state none (#775).
        pub units: Option<String>,
    }

    /// A field decoded to **draw**, possibly at a reduced resolution (#1082):
    /// what [`crate::Session::decode_display`] returns.
    ///
    /// Above reduction zero its values are a JPEG 2000 wavelet low-pass, which
    /// no GRIB message holds, on a grid derived from the message's own
    /// (`GridGeometry::subsampled`). They are right to look at and wrong to
    /// measure, so this is a type of its own rather than a [`Field`] with a
    /// flag. `render_display`, `warp_display` and `palette_display` take it;
    /// [`crate::Session::probe`], contours, combine and a CSV export take only a
    /// `Field`, so handing them one of these does not compile (and is a type
    /// error in the hosts' TypeScript). For the numbers, decode the message
    /// again with [`crate::Session::decode`].
    ///
    /// No [`Stats`] either. A wavelet low-pass is not bounded by the field it
    /// came from: it trims some extremes and overshoots others (the RAP
    /// fixture's maximum by 0.69 K at reduction 1), so a range taken from these
    /// values would not be the file's, and would differ between viewers at
    /// different reductions. The drawing calls take the full
    /// field's stats from the caller instead.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct DisplayField {
        /// The values to draw, in scan order, `ni * nj` of them. Read `mask`
        /// before a value. Above reduction zero these are wavelet averages,
        /// not the message's values.
        pub values: Values,
        /// One byte per cell: `1` present, `0` absent. Same length as `values`.
        pub mask: Vec<u8>,
        /// Grid columns: `ceil(ni / 2^reduction)` of the message's.
        pub ni: u32,
        /// Grid rows: `ceil(nj / 2^reduction)` of the message's.
        pub nj: u32,
        /// Where the cells sit. Above reduction zero this is the **derived**
        /// grid, every `2^reduction`-th point of the message's, never the
        /// message's own.
        pub georef: Georef,
        /// How many of the finest wavelet levels were discarded: `0` is the
        /// message's own field, `1` half the size on each axis, `2` a quarter.
        pub reduction: u8,
        /// As [`Field::truncation`]. Only a reduction-zero field can carry one,
        /// since a spectral message has no pyramid.
        pub truncation: Option<SpectralTruncation>,
        /// As [`Field::parameter`].
        pub parameter: Option<String>,
        /// As [`Field::units`].
        pub units: Option<String>,
    }

    /// One message's metadata, built on demand.
    ///
    /// Lazy by design: a thousand-message file should not serialize a thousand
    /// of these to open.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct MessageInfo {
        /// Position in `0..Session::count()`; the handle every other call
        /// takes.
        pub index: u32,
        /// Byte offset of the message's first byte within the container, so a
        /// host can range-fetch this message alone on a later visit.
        ///
        /// For a field of a GRIB2 message that carries several, the message's
        /// offset, which every field of it shares: see
        /// [`field_in_message`](Self::field_in_message).
        pub offset_bytes: u64,
        /// Which field of its message this entry is, counting from 1, as the
        /// `k` of a wgrib2 sidecar's `N.k` counts it (#1840).
        ///
        /// A GRIB2 message may carry several fields, repeating its sections 2
        /// to 7, 3 to 7 or 4 to 7 (WMO FM 92 GRIB code form, Note 4), and each
        /// field is its own entry, with its own [`index`](Self::index). NCEP's RAP
        /// writes the U and V winds at a level this way. The entries of one
        /// message share [`offset_bytes`](Self::offset_bytes) and
        /// [`total_length_bytes`](Self::total_length_bytes), so a host holding
        /// that message's bytes alone (`Session::open_message_at`) decodes
        /// field `k` as its entry `k - 1`. `1` for a message of one field,
        /// which every GRIB1 message is.
        ///
        /// Added in 0.7.0, after `MessageInfo` shipped, and a host passes a
        /// `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional, as with
        /// [`originating_centre_code`](Self::originating_centre_code). Every `MessageInfo` this
        /// version returns carries it.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub field_in_message: Option<u32>,
        /// The parameter's name, under the same contract as
        /// [`Field::parameter`]: the table's name, or `Parameter <codes>`
        /// naming the codes no table in this build resolved. `None` for a GRIB2
        /// product template that carries no parameter codes.
        pub parameter: Option<String>,
        /// The table's short name for the parameter, e.g. `"2t"`. `None` when
        /// the parameter did not resolve, or the table that resolved it gives
        /// no short name (#775).
        pub abbreviation: Option<String>,
        /// Units as the parameter's table states them, under the same rule as
        /// [`Field::units`].
        pub units: Option<String>,
        /// The level's value as the message states it, without a unit, which
        /// `level_type` names: `"85000"` for a GRIB2 isobaric surface,
        /// which GRIB2 states in pascals, `"850"` for a GRIB1 one, which GRIB1
        /// states in hectopascals, and `"10"` for 10 m above ground. `None`
        /// when the message states no level value: a GRIB1 surface or
        /// whole-column type, a GRIB2 surface coded missing, or a GRIB2
        /// product template that carries no surface (#775). A GRIB2 surface
        /// that names a place rather than a coordinate is named here instead
        /// (`"Ground or water surface"`), whether or not the message states a
        /// value for it (#1396), and so is any GRIB2 surface with no scaled
        /// value, because Code Table 4.5's entry is the description. In the
        /// same way a GRIB1 level whose value is coded missing (all bits set:
        /// 0xFFFF, or a layer's bounds, or one bound where Code Table 3 gives
        /// 255 no value it can take, as 101's) reads as
        /// `level_type`, so `"(hPa) Isobaric level"` rather than `"65535"`
        /// (#2364).
        ///
        /// A filter's `level` does not compare this text. It compares
        /// eccodes' `level` (see [`MessageFilter`](crate::MessageFilter)):
        /// hectopascals on an isobaric surface, a layer by its first surface
        /// (by its second for a GRIB2 layer of soil, snow, sea ice or ocean
        /// levels), and a scaled GRIB2 value as the decimal the message
        /// states, so the GRIB1 10-40 cm layer is `10`, ECMWF's GRIB2 soil
        /// layer 2 to 3 is `3`, and sigma 9950 with scale factor 4 is `0.995`.
        pub level: Option<String>,
        /// The level's surface type on its own, for grouping messages that
        /// share a surface at different values. `None` for a GRIB2 product
        /// template that carries no surface.
        pub level_type: Option<String>,
        /// [`level`](Self::level) as a host shows it, in the unit
        /// [`display_level_type`](Self::display_level_type) names (#2328). A
        /// GRIB2 level that Code Table 4.5 states in pascals reads in
        /// hectopascals: a mixed-layer parcel's departure level (type 18), an
        /// isobaric surface (100) and a pressure difference from the ground
        /// (108). So `"850"` for an isobaric surface at 85000 Pa, `"180"` for
        /// a pressure difference of 18000 Pa, and `"0.07"` for 7 Pa, written
        /// out from the message's codes as `level` is, with no binary
        /// rounding. Such a surface with no value is named, as in `level`,
        /// with the unit in its name in hectopascals. A GRIB2 potential
        /// vorticity surface (type 109), which Code Table 4.5 states in
        /// K m² kg⁻¹ s⁻¹, reads in PVU, 10⁻⁶ of that, so `"2"` for
        /// 2 × 10⁻⁶ (#2427). A GRIB1 level that
        /// Code Table 3 states in pascals or kilopascals at the message's
        /// center reads in hectopascals too (#2354), each surface of a
        /// layer converted. For example an isobaric surface in pascals
        /// (type 210 from ECMWF) reads `"0.5"` for 50 Pa, and a layer
        /// between two isobaric levels in kilopascals (type 101) reads
        /// `"500 – 1000"` for 50 to 100 kPa. A GRIB1 level Code Table 3
        /// states in hectometres (a layer between two altitudes above sea
        /// level, type 104, or two heights above the ground, 106) or, at
        /// NCEP, in decametres (a layer between two depths below the ocean
        /// surface, 236) reads in metres, each surface converted, so
        /// `"100 – 300"` for a 106 layer from 1 to 3 hm (#2497). Such a
        /// level coded missing reads as `level` does, as its level type, here
        /// [`display_level_type`](Self::display_level_type) (#2364). Every
        /// other GRIB1 level is `level` with the trailing zeros of each value
        /// dropped, so `"2"` for a 2 PVU surface (type 117) where `level` is
        /// `"2.000"`, and `"0.95 – 1"` for a sigma layer (108) where it is
        /// `"0.95 – 1.00"` (#2475). Every other level is `level` unchanged.
        /// `None` exactly when `level` is.
        ///
        /// Added in 0.7.0, after `MessageInfo` shipped, and a host passes a
        /// `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional, as with
        /// [`originating_centre_code`](Self::originating_centre_code). Every
        /// `MessageInfo` this version returns carries it.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub display_level: Option<String>,
        /// [`level_type`](Self::level_type) in the unit
        /// [`display_level`](Self::display_level) states (#2328): for the
        /// three GRIB2 types stated in pascals, its `(Pa)` reads `(hPa)`, so
        /// `"Isobaric surface (Pa)"` is `"Isobaric surface (hPa)"`; for a
        /// GRIB2 potential vorticity surface its `(K m² kg⁻¹ s⁻¹)` reads
        /// `(PVU)` (#2427); and for
        /// a GRIB1 level Code Table 3 states in pascals or kilopascals at
        /// the message's center its `(Pa)` or `(kPa)` does, so `"(kPa) Layer between two isobaric levels"` is
        /// `"(hPa) Layer between two isobaric levels"`; and for one it
        /// states in hectometres or decametres, its `(hm)` or `(dam)` reads
        /// `(m)`, so `"(hm) Layer between two heights above ground"` is
        /// `"(m) Layer between two heights above ground"` (#2497). Every
        /// other level type is `level_type` unchanged. `None` exactly when `level_type`
        /// is.
        ///
        /// Added in 0.7.0, as [`display_level`](Self::display_level).
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub display_level_type: Option<String>,
        /// The level as one number on a vertical coordinate, or as the
        /// ground or mean sea level, for ordering levels and finding the
        /// nearest one (#2565): see [`LevelCoordinate`]. It reads the level
        /// type from Code Table 3 as it applies at the message's center, or
        /// from Code Table 4.5, so GRIB1 type 210 is a pressure in pascals at ECMWF and a cloud
        /// level with no value at NCEP. `None` for a level with no number
        /// to place: a layer, a level type or value coded missing, a level
        /// type that takes no value other than the ground and mean sea
        /// level, and a GRIB2 product template that carries no surface. A
        /// GRIB2 second surface of the first's type with its value coded
        /// missing makes no layer (#2500), so the level is placed at its
        /// first surface; one of another type still makes a layer.
        ///
        /// Added in 0.7.0, as [`display_level`](Self::display_level).
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub level_coordinate: Option<LevelCoordinate>,
        /// Reference (analysis) time as RFC 3339. Every GRIB message states
        /// one, in its §1 (GRIB2) or PDS (GRIB1).
        pub reference_time: String,
        /// Forecast time relative to `reference_time`, rendered the same way in
        /// both GRIB editions: `"+6h"` for a whole number of hours, `"+30min"`
        /// or `"+90s"` for a shorter step, and `"+6 month"` for a unit with no
        /// fixed length. An average or other statistic says what it covers
        /// instead, in both editions: `"0–24h accum"` and `"analysis"` in
        /// GRIB1, and in GRIB2 the window and statistical process of a
        /// template with a time-range loop (`"0–6h accum"`, `"6–12h min"`),
        /// or every time range as the message states it where one window
        /// does not describe them. `None` for a GRIB2 product template that
        /// carries no forecast time.
        ///
        /// Human-readable text, not a stable format: its wording, the examples
        /// above included, can change in any release. Code that needs the
        /// lead reads [`forecast_hours`](Self::forecast_hours), and the time
        /// fields of [`fingerprint`](Self::fingerprint) hold the message's own
        /// codes.
        pub forecast: Option<String>,
        /// Which packing the data section uses, named — what decodes it, and
        /// the first thing to look at when a decode is wrong. `None` when the
        /// GRIB1 data section's header does not parse (#775). A failure of
        /// the source reading it is the call's error (#2512).
        pub packing: Option<String>,
        /// The grid the message **declares**, not the one its field is decoded
        /// onto.
        ///
        /// The two differ for the families that carry no raster of their own:
        /// a spectral message declares a `"spherical_harmonic"` grid and a
        /// HEALPix one a `"healpix"` grid, both of kind `"unsupported"` —
        /// nothing places a point on either — while
        /// [`crate::Session::decode`] hands back a field on the synthesized
        /// `"latlon"` grid (#580). This is the message list's answer, so it
        /// describes the file; [`Field::georef`] is the field's, so it
        /// describes where the values are. [`size_label`](Self::size_label)
        /// names the native shape beside it.
        ///
        /// `None` only for a GRIB1 message that carries no §2 at all and whose
        /// `pds.grid_number` is not a predefined grid this build's catalog
        /// resolves — either 255, "no predefined grid", or a number outside the
        /// catalog. [`placement`](Self::placement) tells the two apart.
        ///
        /// It never carries a list of cell coordinates. A §3.101 grid this
        /// session has coordinates for reads `kind` `lookup` and `placed`,
        /// with its shape and extent, but its `geometry` is the grid's
        /// identity (`unstructured`), as it is before it is placed: the cell
        /// centers stay behind [`crate::Session::decode`], `probe` and the
        /// render calls (#420).
        pub grid: Option<Georef>,
        /// Whether this message's **values** can be placed on the Earth, and
        /// why not (#776) — the answer a message list reads to decide whether
        /// it can draw the message at all.
        ///
        /// Where the values land rather than what the file declares, which is
        /// the difference from `grid.placement`. The two differ only for the
        /// families whose values are synthesized onto a raster: a spectral or
        /// HEALPix message declares a `no_raster` grid, and its values land on
        /// a global lat/lon one, so this is [`Placement::Placed`]. A HEALPix
        /// message whose template places its pixels some way this build does
        /// not is [`Placement::Refused`] or [`Placement::Unsupported`]
        /// instead, and [`placement_refusal`](Self::placement_refusal) says
        /// why (#2103, #2119).
        /// Always the
        /// [`Georef::placement`] [`crate::Session::place_message`] reports when
        /// that call succeeds; `place_message_agrees_with_decode.rs` holds the
        /// two together over the corpus.
        ///
        /// With no `grid`, this is [`Placement::PredefinedUnresolved`] when the
        /// message names a predefined grid this build cannot resolve, and
        /// [`Placement::NoRaster`] when it names none (grid number 255).
        ///
        /// A GRIB2 §3.101 message is [`Placement::GridUnresolved`] here and in
        /// its `grid` when this session has no coordinates for it: its values
        /// decode, and its positions are in another file. With coordinates
        /// that match it, from the same file or attached, it is placed like any
        /// other grid. [`unstructured_grid`](Self::unstructured_grid) names the
        /// grid in both cases.
        ///
        /// Placed is not decodable: a GRIB1 matrix-of-values or GRIB2
        /// bi-Fourier message is refused by [`crate::Session::decode`]
        /// whatever this says, and the refusal names the call that reads it.
        pub placement: Placement,
        /// The grid's identity when the message is on a GRIB2 §3.101 general
        /// unstructured grid, such as DWD's ICON: the four numbers coordinates
        /// are matched to it by, and the model where this build knows it
        /// (ADR-0019 D3, D8). `None` for every other grid.
        ///
        /// Set whether or not coordinates for the grid are attached, so a host
        /// can name the grid a [`Placement::GridUnresolved`] message needs, and
        /// the grid a placed one was drawn with.
        ///
        /// Added in 0.7.0, after `MessageInfo` shipped, and a host passes a
        /// `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional, as with
        /// [`originating_centre_code`](Self::originating_centre_code).
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub unstructured_grid: Option<UnstructuredGridInfo>,
        /// Whether the grid this message's values land on can be reprojected —
        /// the answer a projection picker reads, and
        /// [`Georef::reprojectable`] of the same grid
        /// [`placement`](Self::placement) describes. `false` when there is no
        /// grid.
        ///
        /// Like `placement`, it is about the values: a spectral message's
        /// declared grid does not reproject and its synthesized lat/lon field
        /// does, so this is `true`.
        pub reprojectable: bool,
        /// Which operations that need each grid point's position the grid
        /// this message's values land on takes (#945): [`Georef::supports`]
        /// of the same grid [`placement`](Self::placement) describes, and none
        /// when there is no grid. About the values, as `reprojectable` is.
        pub supports: GridSupport,
        /// How the file names its own grid where `Ni × Nj` is not how it is
        /// described — `N32`, `O1280`, `T639`.
        pub size_label: Option<String>,
        /// What [`crate::Session::decode`] will set as
        /// [`Field::truncation`] for this message: the map of a spectral
        /// message declaring more wavenumbers than the synthesis grid carries
        /// is band-limited, and says so (#637). Read from the declaration, so a
        /// message list can show it before anything is decoded. `None` for
        /// everything else.
        pub truncation: Option<SpectralTruncation>,
        /// Set when a spectral message disagrees with its own truncation and
        /// is read by the truncation anyway (#2062): which of its counts
        /// differ from what the truncation holds, or how many octets its data
        /// section carries past the last value the truncation reads. A host
        /// shows it beside the message, as the file is damaged and its map is
        /// the reading the truncation gives. `None` for a message whose counts
        /// agree, and for every message that is not spherical-harmonic.
        ///
        /// A GRIB2 message states the count of a truncation `T`,
        /// `(T+1)(T+2)`, as §3's number of data points and §5's number of
        /// values, and template 5.51 states its unpacked subset's count, `TS`.
        /// A GRIB1 message states none, so only its data section's length is
        /// held to the truncation. A message whose data section is too short
        /// for its truncation is not noted here, whatever its counts say:
        /// decoding it is refused, and the refusal says why. Read from the section
        /// headers, so a message list can show it before anything is decoded.
        /// The reader's prose, for showing; it may be reworded.
        ///
        /// Added in 0.7.0, after `MessageInfo` shipped, and a host passes a
        /// `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional, as with
        /// [`originating_centre_code`](Self::originating_centre_code).
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub counts_disagree: Option<String>,
        /// Why this message's values are not placed, set only when
        /// [`crate::Session::decode`] refuses them for that reason, and then
        /// in the words the refusal uses (#2103). A host shows it in place of
        /// a render.
        ///
        /// Set for every message whose [`placement`](Self::placement) is
        /// [`Placement::Refused`]. Not every message that is not placed has
        /// one, nor every message `decode` refuses. A grid whose values
        /// decode and that still renders in its own grid coordinates, such as
        /// a Gaussian band whose rows the reader refuses to place, is
        /// [`Placement::Unplaceable`] with this `None`; a bi-Fourier message,
        /// which `decode` refuses for its packing, has it `None` too.
        ///
        /// Today only a GRIB2 HEALPix grid (§3.150) sets it, when its
        /// template places its pixels some way this build does not: a `Lo`
        /// coded missing, a grid point position other than the pixel
        /// centers, or a scanning mode other than 0.
        /// [`placement`](Self::placement) is then [`Placement::Refused`] when
        /// the value is one its code table reserves or codes missing, so the
        /// file is damaged, and [`Placement::Unsupported`] when it is a
        /// defined value this build does not place (#2119). The reader's
        /// prose, for showing; it may be reworded.
        ///
        /// Added in 0.7.0, after `MessageInfo` shipped, and a host passes a
        /// `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional, as with
        /// [`originating_centre_code`](Self::originating_centre_code).
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub placement_refusal: Option<String>,
        /// Set when the message's values are drawn turned from where the
        /// standard form of its grid would put them, which nothing on a map
        /// shows (#2103). A host shows it beside the map.
        ///
        /// A GRIB2 HEALPix grid (§3.150) states `Lo`, the longitude of its
        /// first rhomboid's center line. The standard grid has it at 45°, and
        /// a grid stating another value is placed turned eastward by
        /// `Lo − 45` (#2061). This names `Lo` and how far and which way the
        /// grid is turned. When `Lo` is 0 it adds that files written from the
        /// eccodes GRIB2 sample often state 0 by mistake, and that such data
        /// belongs on the standard grid. `None` for a grid placed as the
        /// standard one, for one that is not placed
        /// ([`placement_refusal`](Self::placement_refusal) says why), and for
        /// every message that is not HEALPix. The reader's prose, for
        /// showing; it may be reworded.
        ///
        /// Added in 0.7.0, after `MessageInfo` shipped, and a host passes a
        /// `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional, as with
        /// [`originating_centre_code`](Self::originating_centre_code).
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub grid_turned: Option<String>,
        /// Which member of an ensemble the message is: the perturbation number
        /// of GRIB2 templates 4.1 and 4.11 (§4 octet 36) and of the chemistry
        /// and aerosol members 4.41, 4.43, 4.45 and 4.47 (#1395). Two members
        /// of one field can differ in nothing else, so a message list shows it.
        /// For GRIB2, the same number as [`MessageFingerprint`]'s
        /// `ensemble_member`, and `None` for any other template.
        ///
        /// GRIB1 has no octet for the member in FM 92, so it is read from the
        /// two center extensions that carry one (#1793), as
        /// `fieldglass_grib1::Grib1Reader::ensemble_member` reads it.
        ///
        /// ECMWF's local definitions (center 98, or sub-center 98): the
        /// perturbation number (eccodes `number`), where the local definition
        /// carries a perturbation number and an ensemble size above 0, as
        /// eccodes maps it to GRIB2 template 4.1 or 4.11. The control is 0.
        /// The exceptions: definitions 15, 18, 26, 30 and 218 are a member at
        /// any ensemble size; 13 (wave spectra), 19 (the extreme forecast index
        /// and shift of tails, whose number is a quantile) and 192 are `None`;
        /// the ensemble mean or standard deviation (MARS type `em` or `es`) is
        /// `None` in every definition; and a perturbation number above 255 is
        /// `None`, as it does not fit this field.
        ///
        /// NCEP's ensemble extension (octets 41 to 43): a control is 0, a
        /// perturbed forecast its identification number.
        ///
        /// `None` for a GRIB1 message with no such extension, an extension from
        /// another center, or one that names no member, such as an analysis.
        /// Before 0.7.0 it was `None` for every GRIB1 message.
        pub ensemble_member: Option<u8>,
        /// Which product of a whole ensemble the message is, when it is a
        /// derived forecast: GRIB2 templates 4.2 and 4.12 (§4 octet 35), named
        /// from Code Table 4.7, such as `Unweighted mean of all members` or
        /// `Spread of all members`, the names
        /// [`VectorMismatch::derived_forecast`] uses. An ensemble's mean and
        /// spread of one field can differ in nothing else, so a message list
        /// shows it, as it shows [`ensemble_member`](Self::ensemble_member)
        /// (#1850).
        ///
        /// Worded for display. A code the table leaves unassigned or to local
        /// use reads as `Derived forecast 200`, and one coded missing (255) as
        /// `Derived forecast, kind missing`. A host that compares two kinds
        /// reads the code instead, [`MessageFingerprint`]'s
        /// `derived_forecast`.
        ///
        /// `None` for every other GRIB2 template, and for GRIB1, which states
        /// no derived forecast that this reads.
        ///
        /// Added in 0.6.2, after `MessageInfo` shipped, and a host passes a
        /// `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional, as with
        /// [`originating_centre_code`](Self::originating_centre_code). Every `MessageInfo` this
        /// version returns carries it.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.6.2")))]
        pub derived_forecast: Option<String>,

        // The identification a message list shows beside the parameter. These
        // are file facts rather than derived ones, and every one of them needed
        // a WMO or CCT table lookup that a host was doing for itself (#726) —
        // which the conventions put in the Rust tables, not at the binding
        // layer. Resolved here so each host reads a string rather than a code.
        /// The hours from the reference time to the start of what the message
        /// describes, the same contract in both GRIB editions (#1684): the
        /// format crates' `forecast_hours`, which
        /// `fieldglass_core::lead_time` states for both.
        ///
        /// That is a forecast's lead, 0 for an analysis or a statistic over
        /// analyses from the reference time, and the start of the period for
        /// a product over one: P1 for a GRIB1 period from P1 to P2, −P1 for
        /// GRIB1's codes 6 and 7, which start before the reference time, and
        /// the forecast time for a GRIB2 statistic, which is where its window
        /// starts. So a 0–6h accumulation is 0 and a 12–36h one 12;
        /// [`forecast`](Self::forecast) says where a window ends. A lead that
        /// is not a whole number of hours rounds to the nearest hour, a half
        /// hour away from zero, so 30 minutes is 1.
        ///
        /// A lead of 0 is 0 hours in any unit that is not missing. `None` for
        /// a template that states none, for any other lead in a time unit with
        /// no fixed length (a month, a year) or one its table reserves or
        /// leaves to local use, for any lead in a missing time unit, 0
        /// included (a GRIB1 analysis still has its 0), and for a GRIB1
        /// time-range code that its center's Code Table 5 does not name.
        /// `None` too for a GRIB1 statistic over products whose step between
        /// them comes to zero or less, a period that runs backwards, or
        /// ECMWF's 133 in a time unit other than hours, with P2 not after P1
        /// or with a step (P1 mod 24) of 0, each of which
        /// [`forecast`](Self::forecast) shows as its raw P1 and P2; where the
        /// message's N is 1, a statistic over one product whose step is 0 is
        /// that product and has its hours (#1623). A GRIB2 statistic that
        /// [`forecast`](Self::forecast) shows raw keeps its start, since GRIB2
        /// defines its forecast time as the start of the overall interval
        /// whatever its time ranges say.
        ///
        /// Changed in 0.7.0. Before it, GRIB1's was P1 in hours whatever the
        /// time-range indicator said, and GRIB2's truncated a sub-hour lead
        /// and had no hours for a lead of 0 in a unit with no fixed length;
        /// this number was `offset_hours`, which is gone. The PDS's P1 as
        /// written is in [`fingerprint`](Self::fingerprint).
        ///
        /// [`forecast`](Self::forecast) is the same fact rendered for display;
        /// this is the number, for a host that sorts or animates by it.
        pub forecast_hours: Option<i32>,
        /// The originating center, named from the CCT common code table, for
        /// display. A center the table has no entry for reads as `Center <n>`.
        ///
        /// Human-readable text, not a stable format: the table's names and
        /// this wording can change in any release. Code that asks which center
        /// wrote a message reads
        /// [`originating_centre_code`](Self::originating_centre_code).
        pub originating_centre: String,
        /// The originating center's number in WMO Common Code Table C-11, as
        /// the message writes it (GRIB2 §1 octets 6-7, GRIB1 PDS octet 5):
        /// `98` is ECMWF, `7` NCEP.
        ///
        /// What a check that asks which center wrote a message reads, rather
        /// than [`originating_centre`](Self::originating_centre), whose wording
        /// is the table's and can change between versions (#1552). Always set
        /// by [`crate::Session::message`]. `None` only for a `MessageInfo` a
        /// host kept from an earlier version, which has no such key; a check
        /// then falls back to the name.
        ///
        /// Added in 0.6.1, after `MessageInfo` shipped, and a host passes a
        /// `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional (#1552). Every
        /// `MessageInfo` this version returns carries it.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.6.1")))]
        pub originating_centre_code: Option<u16>,
        /// The sub-center, named from WMO Common Code Table C-12 under the
        /// originating center, for display. A sub-center the table has no
        /// entry for reads as `Sub-center <n>`. `None` only for code 0, which
        /// GRIB uses to mean there is no sub-center — the common case.
        ///
        /// Human-readable text, not a stable format, as
        /// [`originating_centre`](Self::originating_centre) is. Code that asks
        /// which sub-center wrote a message reads
        /// [`sub_centre_code`](Self::sub_centre_code).
        pub sub_centre: Option<String>,
        /// The sub-center's number, as the message writes it (GRIB2 §1 octets
        /// 8-9, GRIB1 PDS octet 26), under the originating center: 0 when
        /// there is none, which [`sub_centre`](Self::sub_centre) leaves
        /// `None`.
        ///
        /// What a check that asks which sub-center wrote a message reads,
        /// rather than [`sub_centre`](Self::sub_centre). Always set by
        /// [`crate::Session::message`]. `None` only for a `MessageInfo` a host
        /// kept from an earlier version, which has no such key.
        ///
        /// Added in 0.7.0, after `MessageInfo` shipped, and a host passes a
        /// `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional, as with
        /// [`originating_centre_code`](Self::originating_centre_code). Every
        /// `MessageInfo` this version returns carries it.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.7.0")))]
        pub sub_centre_code: Option<u16>,
        /// The edition, and the identification only that edition carries
        /// (#773). A field one edition does not have is not on the other's
        /// variant, so a host never reads "not applicable" as "absent".
        pub identification: Identification,
        /// What makes this message the same message in another copy of its
        /// file (#959). A host that holds a message from a file that has since
        /// changed finds it again by comparing this: see [`MessageFingerprint`].
        pub fingerprint: MessageFingerprint,
        /// The length the message declares for itself, in bytes.
        ///
        /// Distinct from [`offset_bytes`](Self::offset_bytes), which says where
        /// it starts. Together they are the range a host would re-fetch.
        pub total_length_bytes: u64,
        /// Whether this message's `u`/`v` components are resolved along the
        /// grid's own axes rather than east and north (GRIB1 GDS octet 17 bit 5,
        /// GRIB2 §3 Flag Table 3.3 bit 5).
        ///
        /// What a vector plot must know before it draws an arrow (#241): a
        /// grid-relative pair drawn as east/north points wrong by the grid's
        /// convergence angle, which over a continental Lambert domain is tens of
        /// degrees. HRRR and NAM set it. `None` for a message whose family
        /// states no resolution flags, and for a container that is not GRIB.
        pub uv_relative_to_grid: Option<bool>,
    }

    /// One message as a message list shows it: [`MessageInfo`] without the
    /// grid's per-row point counts and engine geometry (#811).
    ///
    /// What [`crate::Session::message_listing`] returns. A list of a file's
    /// messages reads their names, levels, times, identity and grid summary,
    /// and none of it needs [`Georef::points_per_row`], which for a reduced
    /// grid is one number per row: 2,560 of them on an O1280 grid, about 90% of
    /// the message's JSON. Every field here is the field of the same name on
    /// the [`MessageInfo`] [`crate::Session::message`] returns for the same
    /// message, and `MessageListing::from` builds one from the other.
    ///
    /// Output only. It is not a `MessageInfo` and does not read as one: a call
    /// that takes a `MessageInfo` back, such as the fetch planner's
    /// `verify_message`, needs [`crate::Session::message`]'s answer, and
    /// refuses a listing whose message has a grid, since a [`ListedGrid`]
    /// carries no `geometry`.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct MessageListing {
        /// As [`MessageInfo::index`].
        pub index: u32,
        /// As [`MessageInfo::offset_bytes`].
        pub offset_bytes: u64,
        /// As [`MessageInfo::field_in_message`].
        pub field_in_message: Option<u32>,
        /// As [`MessageInfo::parameter`].
        pub parameter: Option<String>,
        /// As [`MessageInfo::abbreviation`].
        pub abbreviation: Option<String>,
        /// As [`MessageInfo::units`].
        pub units: Option<String>,
        /// As [`MessageInfo::level`].
        pub level: Option<String>,
        /// As [`MessageInfo::level_type`].
        pub level_type: Option<String>,
        /// As [`MessageInfo::display_level`]. Added in 0.7.0.
        pub display_level: Option<String>,
        /// As [`MessageInfo::display_level_type`]. Added in 0.7.0.
        pub display_level_type: Option<String>,
        /// As [`MessageInfo::level_coordinate`]. Added in 0.7.0.
        pub level_coordinate: Option<LevelCoordinate>,
        /// As [`MessageInfo::reference_time`].
        pub reference_time: String,
        /// As [`MessageInfo::forecast`].
        pub forecast: Option<String>,
        /// As [`MessageInfo::packing`].
        pub packing: Option<String>,
        /// The grid the message declares, as [`MessageInfo::grid`], without
        /// its per-row point counts and engine geometry: see [`ListedGrid`].
        pub grid: Option<ListedGrid>,
        /// As [`MessageInfo::placement`].
        pub placement: Placement,
        /// As [`MessageInfo::unstructured_grid`]. Added in 0.7.0.
        pub unstructured_grid: Option<UnstructuredGridInfo>,
        /// As [`MessageInfo::reprojectable`].
        pub reprojectable: bool,
        /// As [`MessageInfo::supports`].
        pub supports: GridSupport,
        /// As [`MessageInfo::size_label`].
        pub size_label: Option<String>,
        /// As [`MessageInfo::truncation`].
        pub truncation: Option<SpectralTruncation>,
        /// As [`MessageInfo::counts_disagree`]. Added in 0.7.0.
        pub counts_disagree: Option<String>,
        /// As [`MessageInfo::placement_refusal`]. Added in 0.7.0.
        pub placement_refusal: Option<String>,
        /// As [`MessageInfo::grid_turned`]. Added in 0.7.0.
        pub grid_turned: Option<String>,
        /// As [`MessageInfo::ensemble_member`].
        pub ensemble_member: Option<u8>,
        /// As [`MessageInfo::derived_forecast`]. Added in 0.6.2.
        pub derived_forecast: Option<String>,
        /// As [`MessageInfo::forecast_hours`].
        pub forecast_hours: Option<i32>,
        /// As [`MessageInfo::originating_centre`].
        pub originating_centre: String,
        /// As [`MessageInfo::originating_centre_code`].
        pub originating_centre_code: Option<u16>,
        /// As [`MessageInfo::sub_centre`].
        pub sub_centre: Option<String>,
        /// As [`MessageInfo::sub_centre_code`]. Added in 0.7.0.
        pub sub_centre_code: Option<u16>,
        /// As [`MessageInfo::identification`].
        pub identification: Identification,
        /// As [`MessageInfo::fingerprint`].
        pub fingerprint: MessageFingerprint,
        /// As [`MessageInfo::total_length_bytes`].
        pub total_length_bytes: u64,
        /// As [`MessageInfo::uv_relative_to_grid`].
        pub uv_relative_to_grid: Option<bool>,
    }

    /// The identity of a GRIB2 §3.101 general unstructured grid, as its
    /// message states it: what [`MessageInfo::unstructured_grid`] reports
    /// (ADR-0019 D3, D8).
    ///
    /// A field and its coordinates match when all four numbers agree.
    /// `model` is a name for display only and is never matched on.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct UnstructuredGridInfo {
        /// The horizontal grid's UUID (`uuidOfHGrid`), in lowercase hex,
        /// hyphenated 8-4-4-4-12.
        pub uuid: String,
        /// The number the originating center gives the grid
        /// (`numberOfGridUsed`).
        pub number_of_grid_used: u32,
        /// Which of the grid's point sets the values are on
        /// (`numberOfGridInReference`). DWD's and MeteoSwiss's cell centers
        /// are 1, and DWD's edge midpoints 3.
        pub number_of_grid_in_reference: u8,
        /// How many points the values are on (`numberOfDataPoints`).
        pub points: u32,
        /// The model the originating center runs on this grid, where this
        /// build knows it, and `None` where it does not. The grids a build
        /// knows may grow in any release, so a grid that is `None` today may
        /// be named later. This one knows the six ICON grids DWD (center 78)
        /// publishes in its open data, each by one model: `ICON` for the
        /// global grid 26, `ICON-EPS` for 39, `ICON-D2` for 47,
        /// `ICON-ART-EU` for 61, `ICON-EU` for 62 and `ICON-EU-EPS` for 63.
        /// DWD's other runs on these grids, such as ICON-ART on 39 and
        /// ICON-D2-EPS on 47, get the same name. It also knows MeteoSwiss's
        /// (center 215) two: `ICON-CH1` for grid 1 and `ICON-CH2` for grid
        /// 2, which its ensembles ICON-CH1-EPS and ICON-CH2-EPS run on. The
        /// name a grid is given is worded for display and may also change in
        /// a later release. On the cell centers (reference 1) it names a grid
        /// only when the point count is that grid's cell count. A center can
        /// renumber its grids, so nothing is matched on it.
        pub model: Option<String>,
        /// The center that sent the message (§1 `centre`), whose numbering
        /// the grid number and the reference number are in: what
        /// [`MessageInfo::originating_centre_code`] reports, here for a host
        /// that reads only the message list. Never matched on: coordinates
        /// from one center place a field from another when the four numbers
        /// agree (#2256).
        pub originating_centre_code: u16,
    }

    /// A declared grid as a message list shows it: the flattened view of a
    /// [`Georef`], without [`Georef::geometry`] and
    /// [`Georef::points_per_row`] (#811).
    ///
    /// Every field is the [`Georef`] field of the same name. The two left out
    /// are the ones a list does not read: the geometry is what the engine
    /// places points through, and a host does not read it, and the per-row
    /// counts of a reduced grid grow with its resolution. A host that needs
    /// either asks [`crate::Session::message`].
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ListedGrid {
        /// As [`Georef::kind`].
        pub kind: String,
        /// As [`Georef::label`].
        pub label: String,
        /// As [`Georef::ni`].
        pub ni: Option<u32>,
        /// As [`Georef::nj`].
        pub nj: Option<u32>,
        /// As [`Georef::bounds_lonlat`].
        pub bounds_lonlat: Option<[f64; 4]>,
        /// As [`Georef::corners`].
        pub corners: Option<[f64; 4]>,
        /// As [`Georef::placement`].
        pub placement: Placement,
        /// As [`Georef::reprojectable`].
        pub reprojectable: bool,
        /// As [`Georef::supports`].
        pub supports: GridSupport,
        /// As [`Georef::proj4`].
        pub proj4: Option<String>,
        /// As [`Georef::affine`].
        pub affine: Option<Affine>,
        /// As [`Georef::periodic_x`].
        pub periodic_x: bool,
        /// As [`Georef::scan`], described to a schema consumer the same way.
        #[cfg_attr(feature = "schema", schemars(schema_with = "scan_schema"))]
        pub scan: Scan,
    }

    /// The identification fields that belong to one GRIB edition, tagged with
    /// it: `{"edition": "grib1", ...}` or `{"edition": "grib2", ...}` on the
    /// wire (#773).
    ///
    /// A field exists only on the edition that has it. GRIB1 has no
    /// discipline, production status or data type (they are §0 and §1 fields
    /// edition 2 introduced), and GRIB2 has no one-octet `P1`.
    #[serde(tag = "edition", rename_all = "snake_case", rename_all_fields = "camelCase")]
    pub enum Identification {
        /// WMO FM 92 GRIB edition 1.
        Grib1 {
            /// The PDS `P1` octet, when the time-range indicator is one that
            /// makes it a lead time rather than the second half of an
            /// interval. `None` for time range 10, where `P1` is a two-octet
            /// value and not this field.
            p1_octet: Option<i32>,
        },
        /// WMO FM 92 GRIB edition 2.
        Grib2 {
            /// The discipline (§0 octet 7), named from Code Table 0.0, or
            /// `Discipline <n>` for a code the table does not name.
            discipline: String,
            /// The production status (§1 octet 20), named from Code Table 1.3,
            /// or `Production status <n>` for a code the table does not name.
            production_status: String,
            /// The data type — analysis, forecast, reanalysis — (§1 octet 21),
            /// named from Code Table 1.4, or `Data type <n>` for a code the
            /// table does not name.
            data_type: String,
        },
    }

    /// The facts that make a GRIB message the same message in another copy of
    /// its file (#959): the parameter, the level, the reference time, the
    /// forecast step or time range, and the grid. This is how wgrib2 and
    /// eccodes tell one field from another.
    ///
    /// Two messages are the same message when their identities are equal. A
    /// host holding message `i` of a file that changed on disk looks for its
    /// identity among the new file's messages: exactly one match is that
    /// message, wherever it now sits; none means it is gone, and more than one
    /// that the new file does not say which. Neither of the last two is
    /// resolved by position, since a position the new file reuses can hold a
    /// different field.
    ///
    /// The codes are as the message writes them, not the names a table gives
    /// them, so two codes a table names alike stay apart. A file that states the
    /// same level or step in other units or another scale factor does not
    /// match; refusing there is safe, and matching a different field is not.
    #[derive(Eq)]
    #[serde(tag = "edition", rename_all = "snake_case", rename_all_fields = "camelCase")]
    pub enum MessageFingerprint {
        /// WMO FM 92 GRIB edition 1.
        Grib1 {
            /// The parameter table version (PDS octet 4).
            table_version: u8,
            /// The parameter (PDS octet 9, Code Table 2 of `table_version`).
            parameter: u8,
            /// The originating center (PDS octet 5), when it defines the
            /// parameter: a table version from 128, or a parameter from 128 in
            /// any table, both of which FM 92 leaves to the center. `None` for a
            /// parameter of a WMO table, which means the same from any center.
            local_centre: Option<u8>,
            /// The level type (PDS octet 10, Code Table 3).
            level_type: u8,
            /// PDS octets 11 and 12 as written: one value or a layer's two,
            /// depending on `level_type`.
            level_octets: [u8; 2],
            /// The reference time as RFC 3339, as `MessageInfo::reference_time`.
            reference_time: String,
            /// The unit of `p1` and `p2` (PDS octet 18, Code Table 4).
            time_unit: u8,
            /// P1 (PDS octet 19).
            p1: u8,
            /// P2 (PDS octet 20).
            p2: u8,
            /// The time range indicator (PDS octet 21, Code Table 5), which
            /// says how `p1` and `p2` make a step or a range.
            time_range: u8,
            /// The PDS octets from 29 to the section's end, as lowercase hex,
            /// or `None` for a 28-octet PDS (#994). That is where a center
            /// extends the PDS with its own definitions: the ensemble member,
            /// or a mean, spread or probability of the ensemble (ECMWF's local
            /// definitions and NCEP's ensemble extension, both from octet 41).
            /// The reader reads only the ensemble member from them (as
            /// [`MessageInfo::ensemble_member`]), so they are compared whole
            /// and as written, as GRIB2's `product_octets` are for a template
            /// it does not parse. That includes what GRIB2's identity leaves out,
            /// such as the ensemble size, and reserved or padding octets: a
            /// rewrite that changes only those no longer matches, which is the
            /// safe direction.
            extension_octets: Option<String>,
            /// The data representation type (GDS octet 6, Code Table 6), or
            /// `None` when the message has no GDS.
            grid_type: Option<u8>,
            /// The predefined grid number (PDS octet 7) when the message has no
            /// GDS, which makes it the message's only grid. `None` otherwise.
            grid_number: Option<u8>,
            /// Columns and rows: `Ni`/`Nj` (the widest row for a reduced grid),
            /// or the pentagonal resolution `J`/`K` for spherical harmonics.
            /// `None` without a GDS, or for a grid type this build does not read.
            dimensions: Option<[u32; 2]>,
        },
        /// WMO FM 92 GRIB edition 2.
        Grib2 {
            /// The discipline (§0 octet 7, Code Table 0.0).
            discipline: u8,
            /// The product definition template (§4 octets 8-9, Code Table
            /// 4.0). The fields below are read from octets 10-34, which every
            /// template the reader parses lays out as 4.0 does, except the
            /// chemistry and aerosol templates 4.40-4.48, which put their
            /// constituent between the parameter and the rest (#1130).
            product_template: u16,
            /// The template's octets the fields here do not read, as lowercase
            /// hex, so that two fields they would tell apart never match:
            /// every octet from 10 on for a template the reader does not
            /// parse, and the probability (4.5, 4.9), percentile (4.6, 4.10)
            /// or spatial-processing (4.15) block of one it does. For the
            /// chemistry and aerosol templates, the constituent type (Code
            /// Table 4.230 or 4.233) followed by the size range (4.44-4.48)
            /// and the wavelength range (4.48), as written. `None` when
            /// nothing is left unread.
            ///
            /// Not the ensemble block of 4.1 and 4.11 or the derived-forecast
            /// block of 4.2 and 4.12, which are the named fields below rather
            /// than octets, so nothing is counted twice. The ensemble size and
            /// member count those blocks also carry are not part of a message's
            /// identity.
            product_octets: Option<String>,
            /// The type of ensemble forecast (Code Table 4.6, §4 octet 35) of a
            /// member forecast, templates 4.1 and 4.11, and of the chemistry
            /// and aerosol members 4.41, 4.43, 4.45 and 4.47. `None` for any
            /// other.
            ensemble_type: Option<u8>,
            /// Which member (the perturbation number, §4 octet 36) of 4.1 and
            /// 4.11, and of 4.41, 4.43, 4.45 and 4.47, so two members of one
            /// field are two messages (decided on #959, 2026-10-11). `None` for
            /// any other template.
            ensemble_member: Option<u8>,
            /// The derived forecast (Code Table 4.7, §4 octet 35) of 4.2 and
            /// 4.12: a mean and a spread of one field are two messages. `None`
            /// for any other template.
            derived_forecast: Option<u8>,
            /// The originating center (§1 octets 6-7), when the parameter is
            /// the center's own: a category or a number from 192 to 254, which
            /// Code Tables 4.1 and 4.2 reserve for local use, so the same codes
            /// mean another parameter at another center. `None` for a WMO
            /// parameter, as GRIB1's `local_centre` is.
            local_centre: Option<u16>,
            /// The parameter category (Code Table 4.1), `None` for a product
            /// template the reader does not parse.
            parameter_category: Option<u8>,
            /// The parameter number (Code Table 4.2), `None` likewise.
            parameter_number: Option<u8>,
            /// The level, or a layer's top. `None` for a product template the
            /// reader does not parse.
            first_surface: Option<SurfaceCodes>,
            /// A layer's bottom: type 255 for a single level. `None` likewise.
            second_surface: Option<SurfaceCodes>,
            /// The reference time as RFC 3339, as `MessageInfo::reference_time`.
            reference_time: String,
            /// The unit of `forecast_time` (Code Table 4.4). `None` for a
            /// product template that carries no forecast time.
            forecast_time_unit: Option<u8>,
            /// The forecast step, or the start of a statistical range.
            forecast_time: Option<i64>,
            /// The end of a statistical range as RFC 3339 (templates 4.8 to
            /// 4.12). `None` for a field at an instant.
            range_end: Option<String>,
            /// What was done over the range, outermost first, and how far
            /// apart the fields it was done over are; empty for a field at an
            /// instant.
            statistics: Vec<StatisticalStep>,
            /// The grid definition template (§3 octets 13-14, Code Table 3.1).
            grid_template: u16,
            /// Columns and rows, the widest row for a reduced grid. `None` for a
            /// template that has none.
            dimensions: Option<[u32; 2]>,
            /// The number of data points §3 states (octets 7-10), which tells
            /// apart two grids `dimensions` cannot.
            data_points: u32,
        },
    }

    /// A GRIB2 fixed surface (Code Table 4.5) as §4 writes it.
    #[derive(Copy, Eq)]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct SurfaceCodes {
        /// The surface type; 255 is missing.
        pub surface_type: u8,
        /// The decimal scale factor, `None` when coded missing.
        pub scale_factor: Option<i8>,
        /// The scaled value, `None` when coded missing.
        pub scaled_value: Option<i64>,
    }

    /// A GRIB message's level as one number on a vertical coordinate that
    /// level types of both editions share, so a host can order levels or find
    /// the nearest without reading Code Table 3 or 4.5 itself (#2565). Read by
    /// [`MessageInfo::level_coordinate`].
    ///
    /// A host should keep a fallback for a `kind` it does not know, since a
    /// later release may add one.
    #[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
    pub enum LevelCoordinate {
        /// The ground or water surface: GRIB1 level type 1 or GRIB2 surface
        /// type 1. It has no value.
        Ground,
        /// Mean sea level: GRIB1 level type 102 or GRIB2 surface type 101. It
        /// has no value.
        MeanSeaLevel,
        /// An isobaric level, in pascals: GRIB1 type 100 (stated in
        /// hectopascals), 126 at NCEP and 210 at every other center (both
        /// stated in pascals), or GRIB2 type 100.
        #[non_exhaustive]
        Pressure {
            /// The pressure in pascals, so 85000 for 850 hPa.
            pascals: f64,
        },
        /// A height above the ground, in meters: GRIB1 type 105, or 125
        /// (stated in centimeters), or GRIB2 type 103.
        #[non_exhaustive]
        HeightAboveGround {
            /// The height in meters.
            meters: f64,
        },
        /// Any other level that states one value. Its value is for ordering
        /// levels of one type and carries no unit of its own. Compare it only
        /// with a level of the same edition, type and originating center,
        /// since a center's local codes mean other levels at another center.
        #[non_exhaustive]
        Other {
            /// The level type: GRIB1 PDS octet 10 (Code Table 3) or GRIB2 §4
            /// octet 23 (Code Table 4.5).
            level_type: u8,
            /// The number [`MessageInfo::level`] writes, in the unit Code
            /// Table 3 or 4.5 states for the type, if it states one: `0.995`
            /// for a GRIB1 sigma level written 9950, and the value as written
            /// for a type no table names.
            value: f64,
        },
    }

    /// One step of a GRIB2 statistical process (one time-range specification of
    /// templates 4.8 to 4.12), as §4 writes it.
    #[derive(Copy, Eq)]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct StatisticalStep {
        /// The process: average, accumulation, maximum… (Code Table 4.10).
        pub process: u8,
        /// The unit of `length` (Code Table 4.4).
        pub length_unit: u8,
        /// How long the process runs over.
        pub length: u32,
        /// What moves from one field the process runs over to the next (Code
        /// Table 4.11): `1` the reference time, successive runs at one forecast
        /// time; `2` the forecast time, within one run. Two statistics that
        /// differ only here are two fields (#1636).
        ///
        /// Added in 0.6.2, after `StatisticalStep` shipped, and a host passes
        /// a `MessageInfo` back to `verifyMessage`: so the key may be absent on
        /// the way in, and the declarations make it optional. Always set by
        /// [`crate::Session::message`], as are `increment_unit` and
        /// `increment`; `None` only for a step a host kept from an earlier
        /// version.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.6.2")))]
        pub increment_type: Option<u8>,
        /// The unit of `increment` (Code Table 4.4). Added in 0.6.2, as
        /// `increment_type` was.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.6.2")))]
        pub increment_unit: Option<u8>,
        /// The time from one field the process runs over to the next, `0` for
        /// a process over a continuous range. Added in 0.6.2, as
        /// `increment_type` was.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(extend("x-fieldglass-added-in" = "0.6.2")))]
        pub increment: Option<u32>,
    }

    /// A resampled raster: [`crate::Session::warp`] without the paint step.
    #[cfg(feature = "render")]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Warped {
        /// Resampled values, row-major from the north-west corner of `bounds`.
        pub values: Vec<f32>,
        /// One byte per output pixel: `1` present, `0` off-grid or masked.
        pub mask: Vec<u8>,
        /// Output columns.
        pub width: u32,
        /// Output rows.
        pub height: u32,
        /// `[lat_min, lat_max, lon_min, lon_max]` of the output window.
        pub bounds: [f64; 4],
    }

    /// One point sampled out of a field.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Probe {
        /// Latitude asked for, echoed back.
        pub lat: f64,
        /// Longitude asked for, echoed back.
        pub lon: f64,
        /// Fractional column / row the point landed on. Like `Isoline`'s
        /// indices, an integer `(i, j)` is the middle of a cell, which a host
        /// marking the point on the `render` raster draws at
        /// `(i + 0.5, j + 0.5)`, with the row mirrored as `Isoline` describes
        /// when `render` flipped it.
        pub i: f64,
        /// Fractional row the point landed on.
        pub j: f64,
        /// `None` when the cell is masked.
        pub value: Option<f64>,
        /// How `value` was obtained: the cell read and the field's origin
        /// (#1973).
        pub provenance: ProbeProvenance,
    }

    /// A spectral message's full-detail value at a probed cell (#637): the sum
    /// over every wavenumber the file holds, where the map shows the field
    /// band-limited to what its grid carries.
    ///
    /// Carried beside the displayed value rather than instead of it, so a
    /// readout can show both — "325.6 K at T359 (shown) · 318.4 K at T7999
    /// (full detail)" — and neither disagrees with the color under the cursor
    /// without saying why.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct FullDetail {
        /// The full sum at the cell's node.
        pub value: f64,
        /// The truncation `value` carries (`declared`) and the one the
        /// displayed value carries (`truncated_to`).
        pub truncation: SpectralTruncation,
    }

    /// How a field's values came from the file (#1973): what a probe readout
    /// says beside a value, so a reader knows whether the number is one the
    /// file holds.
    ///
    /// A host should keep a fallback wording, since a later release may add a
    /// variant.
    #[derive(Eq)]
    #[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
    pub enum ValueOrigin {
        /// Decoded from the file: a present cell's value is one the file
        /// stores, unpacked, and not computed from other values. A NetCDF,
        /// Zarr or GeoTIFF value with a scale and offset applied is decoded
        /// too.
        Decoded,
        /// Synthesized from a spectral message's spherical-harmonic
        /// coefficients onto the global lat/lon grid. No grid point of the
        /// file holds the value: it is the sum of the waves up to
        /// `truncation` at the cell's point.
        ///
        /// A later release may add a field.
        #[non_exhaustive]
        Synthesized {
            /// The truncation `T` the values carry: `declared`, or lower when
            /// the map is band-limited (#637), as [`Field::truncation`] then
            /// says.
            truncation: u32,
            /// The truncation the message declares.
            declared: u32,
        },
        /// Resampled from HEALPix pixels onto the global lat/lon grid: each
        /// cell holds the value of the pixel its point falls in.
        Resampled,
        /// Computed cell by cell from two fields by
        /// `Session::combine`. `Session::probe_combined`
        /// says how each of the two was obtained (both are behind the `analysis`
        /// feature, so these are not links).
        Combined,
    }

    /// How a probe chose the cell it read (#1973).
    ///
    /// A host should keep a fallback wording, since a later release may add a
    /// variant, such as an interpolation, which may carry data.
    #[derive(Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum ProbeMethod {
        /// The one cell nearest the point, its value unchanged. Every probe
        /// reads this way, on a map drawn with bilinear resampling too.
        Nearest,
    }

    /// One field a probe read (#1973): how its values were obtained, and
    /// whether it had a value at the cell.
    #[derive(Eq)]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ProbeSource {
        /// How the field's values came from the file.
        pub origin: ValueOrigin,
        /// The field has no value at the cell read: the cell is masked, or
        /// its value is missing.
        pub masked: bool,
    }

    /// How a probe obtained its value (#1973): the cell it read, how it chose
    /// that cell, and how each field it read came from the file. A readout
    /// shows this beside the value.
    #[derive(Eq)]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ProbeProvenance {
        /// How the cell was chosen.
        pub method: ProbeMethod,
        /// The cell read, as `[column, row]` in the field's stored order.
        /// `None` when the point is outside the grid; no field was read then,
        /// and [`sources`](Self::sources) is empty.
        pub cell: Option<[u32; 2]>,
        /// The fields read at the cell: one for a single field, and for a
        /// combined map read by `Session::probe_combined` or a host's
        /// combined probe, two, field `a` and then field `b`.
        pub sources: Vec<ProbeSource>,
    }

    /// One point probed out of a message by index
    /// ([`crate::Session::probe_message`]): the value the decoded field shows,
    /// and for a band-limited spectral message the file's full-detail value at
    /// the same cell.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct MessageProbe {
        /// Latitude asked for, echoed back.
        pub lat: f64,
        /// Longitude asked for, echoed back.
        pub lon: f64,
        /// Fractional column the point landed on.
        pub i: f64,
        /// Fractional row the point landed on. As `Probe`'s `j`: an integer
        /// index is a cell middle, drawn half a pixel on (row mirrored if
        /// `render` flipped).
        pub j: f64,
        /// The decoded field's value at the cell — what the map shows there.
        /// `None` when the cell is masked.
        pub value: Option<f64>,
        /// Set only when the decoded field is band-limited
        /// ([`Field::truncation`] is set): the full sum at the same cell.
        pub full_detail: Option<FullDetail>,
        /// How `value` was obtained: the cell read, and how each field read
        /// there came from the file, both fields of a combined map (#1973).
        pub provenance: ProbeProvenance,
    }

    /// One entry of the field-combine vocabulary: what a host's Compare picker
    /// shows and what it sends back.
    ///
    /// [`crate::combine_ops`] builds the whole list from
    /// [`CombineOp::ALL`](fieldglass_core::CombineOp::ALL), so both hosts offer
    /// the same operations in the same order and an op added to the enum
    /// reaches each picker without either being edited (#342).
    #[cfg(feature = "analysis")]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct CombineOpInfo {
        /// The stable wire tag, which is what
        /// [`Session::combine`](crate::Session::combine)'s host wrappers parse
        /// back — `"a_minus_b"`, `"ratio"`.
        pub value: String,
        /// The menu label, e.g. `"A − B"`.
        pub label: String,
    }

    /// One level's isoline segments, in grid coordinates.
    ///
    /// These are indices into the field, not pixels. Grid point `(i, j)` is the middle of
    /// the cell that `render` paints as the pixel from `(i, j)` to
    /// `(i + 1, j + 1)`, so a host drawing on that picture strokes a vertex at
    /// `x = i + 0.5` and `y = j + 0.5` (the half pixel core calls `PIXEL_CENTER_OFFSET`). Without
    /// the half pixel a line sits up and left of the cells it separates.
    ///
    /// Rows follow `render`. When `render` flips the rows (the field's
    /// `georef().scan.jPositive` is true and the orientation passed to `render`
    /// is `"north_up"`, or it is false and the orientation `"flipped"`), row
    /// `j` is pixel row `nj - 1 - j`, so the vertex is drawn at
    /// `y = nj - j - 0.5`; `x` is never flipped. `nj` is the field's row count.
    /// On a global west-to-east grid the tracer also crosses the seam, so `i`
    /// runs to `ni` rather than `ni - 1`: a vertex past the last column is the
    /// same point as column `i - ni` and lands up to half a pixel off the right
    /// edge. Draw such a segment a second time with `ni` taken off both `i`s,
    /// so the line also reaches the left edge, as `projectContours` does.
    ///
    /// The Node addon's `projectContours` returns pixels with this already
    /// applied; the browser module returns these indices as they are.
    #[cfg(feature = "analysis")]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Isoline {
        /// The level these segments trace.
        pub value: f64,
        /// `[i0, j0, i1, j1]` per segment, in fractional grid indices. An index
        /// is a cell middle: add half a pixel to draw it on the `render`
        /// raster, and mirror the row if `render` flipped (see the type).
        pub segments: Vec<[f64; 4]>,
    }

    /// One level's isoline segments, placed on the Earth (#1750).
    ///
    /// The same isolines `Isoline` gives in grid indices, traced the same way
    /// at the same levels, with each vertex turned into a longitude and
    /// latitude in degrees. A host that draws its own map projects these with
    /// its own camera, whatever the grid's projection.
    ///
    /// **Longitude first**, as GeoJSON orders a position: each segment is
    /// `[lon0, lat0, lon1, lat1]`.
    ///
    /// A vertex at a whole grid index `(i, j)` is that grid point's own
    /// position: the middle of the cell `render` paints as pixel `(i, j)`, the
    /// point `probe` reads that cell's value at, and the point `warp` samples
    /// it at. Add no half cell. A vertex between grid points (one index
    /// fractional, as on every cell edge) is placed between the two by linear
    /// interpolation of their positions.
    ///
    /// Longitudes are in `[-180, 180]`. A segment that crosses the ±180°
    /// meridian comes back as two segments cut on it at the same latitude, one
    /// ending on its own side (`180` or `-180`) and one starting on the other,
    /// so no segment jumps across the map. On a global west-to-east grid the tracer also crosses the
    /// grid's own seam, as the Node addon's contours do, so a line runs on
    /// round the globe there with no gap.
    ///
    /// Because a cut segment comes back as two, a level can have more
    /// segments here than the same level from `contours`. Don't pair the two
    /// arrays index by index.
    ///
    /// Two rare cases. A segment lying exactly along the ±180° meridian has
    /// both ends at `-180`. A segment in a cell that contains a pole is placed
    /// by its two ends only, and is not cut where the line passes the pole.
    #[cfg(feature = "analysis")]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct LonLatIsoline {
        /// The level these segments trace.
        pub value: f64,
        /// `[lon0, lat0, lon1, lat1]` per segment, in degrees, longitude first
        /// and in `[-180, 180]` (see the type).
        pub segments: Vec<[f64; 4]>,
    }

    /// The color range a render used, and what it did with the cells outside
    /// it (#1155).
    ///
    /// Every host chooses the range by one rule, `fieldglass::color_range`:
    /// a manual end is used as given, and an end left out comes from the
    /// field's present cells, taken over the whole decoded 2-D field before
    /// any warp. A window or a crop is a view of the field, not a new one, so
    /// it does not move the range.
    ///
    /// The counts are taken in the pass that paints, over the painted
    /// raster's cells: `Session::render` counts the source grid's cells, and
    /// the Node addon's render counts the pixels of the raster it warped to
    /// (the source grid's again for its source projection), and
    /// `Session::palette_range` counts the source grid's cells without
    /// painting them, for a host that colors on the GPU (#1156).
    ///
    /// A present cell is counted in [`below`](Self::below) or
    /// [`above`](Self::above) only when it took an end's color. Under a log10
    /// scale a zero or negative value has no logarithm, so it paints like a
    /// missing cell and is counted in neither, though it is still
    /// [`present`](Self::present).
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ColorRange {
        /// Low end of the range the cells were colored over, in data units
        /// (unlogged under a log10 scale). `null` when the range was left to
        /// the data and no cell is present, so there is no range to show and
        /// the raster is transparent.
        pub used_min: Option<f64>,
        /// High end of the range, as [`used_min`](Self::used_min).
        pub used_max: Option<f64>,
        /// Which ends were given and which came from the data.
        pub range_source: RangeSource,
        /// The value the ramp is centered on for a diverging map, as given;
        /// `null` when none was asked for. The range is then symmetric about
        /// it (in `log10` under a log10 scale), so the ramp's middle color
        /// sits on it.
        pub center: Option<f64>,
        /// What a present cell outside the range paints as.
        pub out_of_range: OutOfRange,
        /// Present cells below [`used_min`](Self::used_min). None under a
        /// zero-width range (`used_min == used_max`), where every present cell
        /// paints the ramp's middle color (#2669).
        pub below: u64,
        /// Present cells above [`used_max`](Self::used_max). None under a
        /// zero-width range, as for [`below`](Self::below).
        pub above: u64,
        /// Cells with a finite value the mask says is present.
        pub present: u64,
        /// Every cell of the painted raster, present or not.
        pub total: u64,
    }

    /// Where a [`ColorRange`]'s two ends came from.
    #[derive(Copy, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum RangeSource {
        /// Both from the field's present cells.
        Auto,
        /// Both as the caller gave them.
        Manual,
        /// The minimum as given, the maximum from the data (or mirrored about
        /// the center, when one was given).
        ManualMin,
        /// The maximum as given, the minimum from the data (or mirrored about
        /// the center).
        ManualMax,
    }

    /// What a present cell outside a [`ColorRange`] paints as.
    #[derive(Copy, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum OutOfRange {
        /// The color of the end it is past, as matplotlib and xarray do by
        /// default. [`ColorRange::below`] and [`ColorRange::above`] count
        /// them, so a legend can say how many there are. A value with no place
        /// on the scale at all (zero or negative under log10) is not clamped:
        /// it paints like a missing cell and is in neither count.
        ///
        /// A zero-width range (`used_min == used_max`, a field with one value)
        /// has no end to be past: every present cell paints the ramp's middle
        /// color, where a color bar writes that value, and is in neither
        /// count, even one a rounding error off it (#2669). This departs from
        /// matplotlib, whose `Normalize` maps every value to 0, the low end,
        /// when `vmin == vmax`.
        Clamp,
    }

    /// Why a field has a default palette of its own (#1972).
    ///
    /// A host shows it beside the legend, so a user who sees a map they did
    /// not choose knows why. A later release may add a reason, as the full
    /// classifier of #1063 would; a host keeps a wording for one it does not
    /// know.
    #[cfg(feature = "render")]
    #[derive(Copy, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum PaletteReason {
        /// A difference of two fields, A − B or B − A: signed about zero, so
        /// it is drawn diverging, centered on 0.
        Difference,
        /// A direction, such as the direction a wind blows from: an angle on
        /// a circle, so it is drawn with a cyclic map, on which 359° sits
        /// beside 1°.
        Direction,
    }

    /// The palette a field is drawn with when the user has chosen none, and
    /// why: what [`crate::default_palette`] answers (#1972).
    ///
    /// A host applies it only where the user has not chosen: the colormap
    /// when none is picked, and the range when neither end and no center is
    /// given and the scale is linear. [`PaletteDefault::apply_to_render`] and
    /// [`PaletteDefault::apply_to_palette`] are that rule for each options type.
    #[cfg(feature = "render")]
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct PaletteDefault {
        /// The colormap's name, one of `fieldglass::colormaps()`.
        pub colormap: String,
        /// Why the field has a default of its own.
        pub reason: PaletteReason,
        /// The low end of the range to draw over, or `null` to take it from
        /// the data. `0` for a direction.
        pub range_min: Option<f64>,
        /// The high end, as [`range_min`](Self::range_min). `360` for a
        /// direction.
        pub range_max: Option<f64>,
        /// The value the range is centered on, or `null` for none: `0` for a
        /// difference, so the range is symmetric about it and its middle
        /// color sits on "no change".
        pub range_center: Option<f64>,
        /// Why, worded for the legend beside the map's name: `diverging,
        /// centered on 0: difference` or `cyclic: direction`. Display
        /// wording, which can change in any release; branch on
        /// [`reason`](Self::reason).
        pub note: String,
    }

    /// Why a color range was refused, as fields a host can act on: which
    /// control to point at and what was wrong with it (#1155).
    ///
    /// Carried by [`crate::Error::InvalidOption`]. The error's message says
    /// the same in prose; branch on [`reason`](Self::reason) and
    /// [`end`](Self::end), not on the wording.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct RangeRefusal {
        /// What was wrong.
        pub reason: RangeRefusalReason,
        /// Which option it was wrong about.
        pub end: RangeEnd,
        /// The value given for [`end`](Self::end); `null` when it is not a
        /// finite number (JSON has no spelling for one), when the refusal is
        /// about both ends, or when nothing was given for that end and its
        /// value came from the data (then it is
        /// [`field_min`](Self::field_min) or [`field_max`](Self::field_max)).
        pub given: Option<f64>,
        /// The field's present-cell minimum, which an end left out is taken
        /// from; `null` for a field with no present cell.
        pub field_min: Option<f64>,
        /// The field's present-cell maximum, as [`field_min`](Self::field_min).
        pub field_max: Option<f64>,
    }

    /// The stable code of a [`RangeRefusal`].
    #[derive(Copy, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum RangeRefusalReason {
        /// The value is `NaN` or infinite.
        NotFinite,
        /// The maximum is not above the minimum. When one end was given and the
        /// other came from the data, [`RangeRefusal::end`] is the given one.
        Inverted,
        /// A log10 scale needs a positive minimum (or center), and this one is
        /// zero or negative.
        Log10NotPositive,
        /// The center is not strictly between the given end and the data's
        /// other end, so the range cannot be centered on it.
        CenterOutside,
        /// A center was given with both ends, which already fix the range.
        CenterWithBothEnds,
    }

    /// The option a [`RangeRefusal`] is about.
    #[derive(Copy, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum RangeEnd {
        /// The minimum.
        Min,
        /// The maximum.
        Max,
        /// Both ends together: a manual maximum not above a manual minimum.
        Both,
        /// The center.
        Center,
    }
}

/// The issues on github.com/openfieldglass/fieldglass that track a cause
/// (#2389): the one table every host links from, so none keeps a copy.
///
/// Each row names the container its issue is about: LERC is a TIFF
/// compression that #1983 tracks, and a Zarr codec or HDF5 filter of the same
/// name is another matter. A row goes when its issue closes, in the release
/// that reads what it names.
const TRACKING_ISSUES: &[(SourceFormat, TrackedCause, u32)] = &[
    // A TIFF's LERC compression, with Albers and the other placements.
    (SourceFormat::GeoTiff, TrackedCause::Codec("LERC"), 1983),
    // Zarr's rectilinear (variable-size) chunk grids.
    (SourceFormat::Zarr, TrackedCause::RectilinearChunks, 2074),
];

/// What a [`TRACKING_ISSUES`] row matches.
enum TrackedCause {
    /// An `unsupported_codec` code naming this codec, in any case.
    Codec(&'static str),
    /// The `rectilinear_chunks` code.
    RectilinearChunks,
}

impl LeftOutCause {
    /// [`UnsupportedDtype`](Self::UnsupportedDtype): the element type
    /// `dtype`, as the container spells it, is not decoded.
    pub fn unsupported_dtype(dtype: impl Into<String>) -> Self {
        Self::UnsupportedDtype {
            dtype: dtype.into(),
        }
    }

    /// [`DimensionClash`](Self::DimensionClash): the array gives `dimension`
    /// `length` values, where `other` gave it `other_length` first.
    pub fn dimension_clash(
        dimension: impl Into<String>,
        length: u64,
        other: impl Into<String>,
        other_length: u64,
    ) -> Self {
        Self::DimensionClash {
            dimension: dimension.into(),
            length,
            other: other.into(),
            other_length,
        }
    }

    /// [`UnreadableDocument`](Self::UnreadableDocument): the array's
    /// `document` does not parse.
    pub fn unreadable_document(document: impl Into<String>) -> Self {
        Self::UnreadableDocument {
            document: document.into(),
        }
    }

    /// [`TooFewDimensions`](Self::TooFewDimensions): the array has only
    /// `rank` dimensions.
    pub fn too_few_dimensions(rank: u32) -> Self {
        Self::TooFewDimensions { rank }
    }

    /// [`UnsupportedCodec`](Self::UnsupportedCodec): the array is stored
    /// through `codec`, named as the variant's field says.
    pub fn unsupported_codec(codec: impl Into<String>) -> Self {
        Self::UnsupportedCodec {
            codec: codec.into(),
        }
    }

    /// [`Imagery`](Self::Imagery) of `kind`.
    pub fn imagery(kind: impl Into<String>) -> Self {
        Self::Imagery { kind: kind.into() }
    }

    /// [`GridCoordinate`](Self::GridCoordinate): the `axis` half of `of`'s
    /// 2-D latitude and longitude.
    pub fn grid_coordinate(axis: CoordinateAxis, of: impl Into<String>) -> Self {
        Self::GridCoordinate {
            axis,
            of: of.into(),
        }
    }

    /// The number of the issue on github.com/openfieldglass/fieldglass that
    /// tracks reading or drawing what this code names in a `format`
    /// container, or `None` when none does (#2389). What
    /// [`LeftOutArray::tracking_issue`] and [`Unreadable::tracking_issue`]
    /// carry.
    ///
    /// A code that is no fault, such as `text` or `coordinate`, has none.
    /// Which codes have one changes between releases, as issues are opened
    /// and closed.
    pub fn tracking_issue(&self, format: &SourceFormat) -> Option<u32> {
        TRACKING_ISSUES
            .iter()
            .find_map(|(container, tracked, issue)| {
                let matches = container == format
                    && match (tracked, self) {
                        (TrackedCause::Codec(name), Self::UnsupportedCodec { codec }) => {
                            codec.eq_ignore_ascii_case(name)
                        }
                        (TrackedCause::RectilinearChunks, Self::RectilinearChunks) => true,
                        _ => false,
                    };
                matches.then_some(*issue)
            })
    }
}

impl Values {
    /// Number of elements.
    pub fn len(&self) -> usize {
        match self {
            Self::F32(v) => v.len(),
            Self::F64(v) => v.len(),
        }
    }

    /// Whether there are no elements at all.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Which width this holds.
    ///
    /// A host reads this rather than matching the enum: [`Values`] is
    /// `#[non_exhaustive]`, so a `match` in a downstream crate needs a wildcard
    /// arm, and a wildcard arm is exactly where a future variant would be
    /// silently mishandled.
    pub fn dtype(&self) -> Dtype {
        match self {
            Self::F32(_) => Dtype::F32,
            Self::F64(_) => Dtype::F64,
        }
    }

    /// The `f32` payload, or `None` when this is not `f32`.
    pub fn as_f32(&self) -> Option<&[f32]> {
        match self {
            Self::F32(v) => Some(v),
            _ => None,
        }
    }

    /// The `f64` payload, or `None` when this is not `f64`.
    pub fn as_f64(&self) -> Option<&[f64]> {
        match self {
            Self::F64(v) => Some(v),
            _ => None,
        }
    }

    /// Read one element as `f64`.
    pub fn get(&self, i: usize) -> Option<f64> {
        match self {
            Self::F32(v) => v.get(i).map(|&x| f64::from(x)),
            Self::F64(v) => v.get(i).copied(),
        }
    }

    /// Every element as `f64`, borrowing where it already is.
    pub fn to_f64(&self) -> std::borrow::Cow<'_, [f64]> {
        match self {
            Self::F64(v) => std::borrow::Cow::Borrowed(v),
            Self::F32(v) => std::borrow::Cow::Owned(v.iter().map(|&x| f64::from(x)).collect()),
        }
    }

    /// Narrow to `f32` **only if every present value survives the round trip**,
    /// otherwise keep `f64`.
    ///
    /// The rule and why it is stricter than a bit count are on [`Dtype::Auto`],
    /// which is where a caller meets it: this is private, and a doc a reader
    /// cannot reach is not where the explanation belongs (#582).
    fn narrow(values: Vec<f64>, mask: &[u8]) -> Self {
        let exact = values
            .iter()
            .zip(mask)
            .all(|(&v, &m)| m == 0 || f64::from(v as f32) == v);
        if exact {
            Self::F32(values.into_iter().map(|v| v as f32).collect())
        } else {
            Self::F64(values)
        }
    }

    /// Build from decoded `f64`s under a caller's [`Dtype`] request.
    pub(crate) fn build(values: Vec<f64>, mask: &[u8], dtype: Dtype) -> Self {
        match dtype {
            Dtype::Auto => Self::narrow(values, mask),
            Dtype::F32 => Self::F32(values.into_iter().map(|v| v as f32).collect()),
            Dtype::F64 => Self::F64(values),
        }
    }
}

/// The core label, as the wire type every host binds (#637).
impl ValueOrigin {
    /// Synthesized from spectral coefficients up to `truncation`, from a
    /// message that declares `declared`.
    #[must_use]
    pub const fn synthesized(truncation: u32, declared: u32) -> Self {
        Self::Synthesized {
            truncation,
            declared,
        }
    }
}

impl ProbeSource {
    /// A field of origin `origin`, `masked` or not at the cell read.
    #[must_use]
    pub const fn new(origin: ValueOrigin, masked: bool) -> Self {
        Self { origin, masked }
    }
}

impl ProbeProvenance {
    /// A probe by `method` of `cell`, reading `sources`. With no `cell` no
    /// field was read, so `sources` is dropped.
    #[must_use]
    pub fn new(method: ProbeMethod, cell: Option<[u32; 2]>, sources: Vec<ProbeSource>) -> Self {
        let sources = if cell.is_some() { sources } else { Vec::new() };
        Self {
            method,
            cell,
            sources,
        }
    }
}

impl From<fieldglass_core::sht::SpectralTruncation> for SpectralTruncation {
    fn from(t: fieldglass_core::sht::SpectralTruncation) -> Self {
        Self {
            declared: t.declared,
            truncated_to: t.truncated_to,
        }
    }
}

/// The core reading of a vertical coordinate, as the wire type every host
/// binds (#1043). [`Vertical::pascals`] is `false`: a `VerticalAxis` does not
/// carry the units and `standard_name` it is read from.
impl From<fieldglass_core::cf::VerticalAxis> for Vertical {
    fn from(v: fieldglass_core::cf::VerticalAxis) -> Self {
        Self {
            positive: v.positive.map(|p| match p {
                fieldglass_core::cf::Positive::Up => Positive::Up,
                fieldglass_core::cf::Positive::Down => Positive::Down,
            }),
            log_pressure: v.log_pressure,
            // `VerticalAxis` does not carry it: the session reads the array.
            pascals: false,
        }
    }
}

impl From<fieldglass_core::vector_pair::VectorPairing> for VectorPairing {
    fn from(p: fieldglass_core::vector_pair::VectorPairing) -> Self {
        match p {
            fieldglass_core::vector_pair::VectorPairing::Recognized => Self::Recognized,
            fieldglass_core::vector_pair::VectorPairing::Swapped => Self::Swapped,
            fieldglass_core::vector_pair::VectorPairing::NotAPair => Self::NotAPair,
            fieldglass_core::vector_pair::VectorPairing::Unknown => Self::Unknown,
        }
    }
}

impl VectorPairing {
    /// Every value, in declaration order: the vocabulary the napi binding's
    /// hand-declared field is held to, as [`Placement::ALL`] is.
    pub const ALL: &'static [Self] = &[
        Self::Recognized,
        Self::Swapped,
        Self::NotAPair,
        Self::Unknown,
    ];

    /// The wire spelling, for a host that declares the field as a string
    /// rather than serializing it: `"recognized"`, `"swapped"`,
    /// `"not_a_pair"` or `"unknown"`. A test holds it to the serde tag.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recognized => "recognized",
            Self::Swapped => "swapped",
            Self::NotAPair => "not_a_pair",
            Self::Unknown => "unknown",
        }
    }
}

impl Placement {
    /// Every value, in declaration order: the vocabulary a host that declares
    /// the field by hand (the napi binding's TypeScript union) is held to.
    pub const ALL: &'static [Self] = &[
        Self::Placed,
        Self::NoRaster,
        Self::Unplaceable,
        Self::Unsupported,
        Self::PredefinedUnresolved,
        Self::GridUnresolved,
        Self::Refused,
    ];

    /// Whether `geom` can be placed, and why not — what
    /// [`Georef::placement`] reports for it.
    ///
    /// For a host that holds a geometry without a [`Georef`] around it. Where
    /// there is one, read its field: this walks the grid's perimeter, which
    /// building the `Georef` has already done.
    ///
    /// [`GridUnresolved`](Self::GridUnresolved) for a
    /// [`GridGeometry::Unstructured`] grid, whose coordinates are elsewhere.
    ///
    /// The one exception to matching [`Georef::placement`]: a §3.101 grid
    /// this session has placed keeps the identity arm as its
    /// [`Georef::geometry`], not its coordinates (ADR-0019 D9). For it this
    /// answers `GridUnresolved` while the `Georef` says
    /// [`Placed`](Self::Placed). Read [`Georef::placement`] and
    /// [`Georef::kind`] there.
    pub fn of(geom: &GridGeometry) -> Self {
        if matches!(geom, GridGeometry::Unstructured(_)) {
            return Self::GridUnresolved;
        }
        Self::from_extent(geom.dims(), geom.lonlat_bbox().is_some())
    }

    /// Whether a raster of `ni` × `nj` cells on `geom` can be placed, and why
    /// not: the [`Georef::placement`] that [`Georef::from_slice`] reports for
    /// the same arguments.
    ///
    /// For a host answering a picker about a slice it is not decoding, which
    /// wants this and not a whole [`Georef`]: building one copies the geometry,
    /// and a lookup grid's geometry is every cell center it has (#574).
    pub fn of_raster(geom: &GridGeometry, ni: u32, nj: u32) -> Self {
        match geom.dims() {
            _ if matches!(geom, GridGeometry::Unstructured(_)) => Self::GridUnresolved,
            None => Self::raster_without_geometry(ni, nj),
            dims => Self::from_extent(dims, geom.lonlat_bbox().is_some()),
        }
    }

    /// A raster whose geometry has no grid points: one with cells still
    /// renders in grid coordinates, so it is [`Unplaceable`](Self::Unplaceable)
    /// rather than [`NoRaster`](Self::NoRaster) (#776). The one statement of
    /// that rule, for [`of_raster`](Self::of_raster) and
    /// [`Georef::from_slice`].
    fn raster_without_geometry(ni: u32, nj: u32) -> Self {
        if ni > 0 && nj > 0 {
            Self::Unplaceable
        } else {
            Self::NoRaster
        }
    }

    /// The rule itself, over the two answers it reads — for a caller that
    /// already holds both and should not walk the grid a second time to ask
    /// [`of`](Self::of).
    ///
    /// `placed` is whether `GridGeometry::lonlat_bbox` answered, which is the
    /// projection-can-place-something question: it is `None` exactly when no
    /// part of the grid's perimeter lands on the Earth, and it keeps a full disc
    /// whose perimeter is all limb (the geostationary fallback) placed. The far
    /// corner is deliberately *not* the test: that disc's corners are in space.
    pub fn from_extent(dims: Option<(u32, u32)>, placed: bool) -> Self {
        match dims {
            // A zero-width grid is declared, and it is no raster: nothing to
            // paint, and a corner at index `ni - 1` does not exist.
            // `None` is a geometry with no grid points. Where the container
            // knows better — an unmodeled template, a slice with no
            // coordinates — the caller says so instead of asking this.
            None | Some((0, _) | (_, 0)) => Self::NoRaster,
            Some(_) if placed => Self::Placed,
            Some(_) => Self::Unplaceable,
        }
    }

    /// The wire spelling, for a host that maps this into a DTO of its own
    /// rather than serializing it: `"placed"`, `"no_raster"`, `"unplaceable"`,
    /// `"unsupported"`, `"predefined_unresolved"`, `"grid_unresolved"` or
    /// `"refused"`. A test holds it to the serde tag.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Placed => "placed",
            Self::NoRaster => "no_raster",
            Self::Unplaceable => "unplaceable",
            Self::Unsupported => "unsupported",
            Self::PredefinedUnresolved => "predefined_unresolved",
            Self::GridUnresolved => "grid_unresolved",
            Self::Refused => "refused",
        }
    }
}

impl From<Georef> for ListedGrid {
    /// The grid's flattened view, its geometry and per-row counts dropped.
    fn from(g: Georef) -> Self {
        // Destructured whole, so a field `Georef` gains is a compile error
        // here until it is either listed or left out on purpose.
        let Georef {
            geometry: _,
            kind,
            label,
            ni,
            nj,
            bounds_lonlat,
            corners,
            placement,
            reprojectable,
            supports,
            points_per_row: _,
            proj4,
            affine,
            periodic_x,
            scan,
        } = g;
        Self {
            kind,
            label,
            ni,
            nj,
            bounds_lonlat,
            corners,
            placement,
            reprojectable,
            supports,
            proj4,
            affine,
            periodic_x,
            scan,
        }
    }
}

impl From<MessageInfo> for MessageListing {
    /// The message as a list shows it: every field moved across, the grid
    /// through [`ListedGrid::from`].
    fn from(m: MessageInfo) -> Self {
        // Destructured whole, as for `ListedGrid`, so a field `MessageInfo`
        // gains cannot be missed here.
        let MessageInfo {
            index,
            offset_bytes,
            field_in_message,
            parameter,
            abbreviation,
            units,
            level,
            level_type,
            display_level,
            display_level_type,
            level_coordinate,
            reference_time,
            forecast,
            packing,
            grid,
            placement,
            unstructured_grid,
            reprojectable,
            supports,
            size_label,
            truncation,
            counts_disagree,
            placement_refusal,
            grid_turned,
            ensemble_member,
            derived_forecast,
            forecast_hours,
            originating_centre,
            originating_centre_code,
            sub_centre,
            sub_centre_code,
            identification,
            fingerprint,
            total_length_bytes,
            uv_relative_to_grid,
        } = m;
        Self {
            index,
            offset_bytes,
            field_in_message,
            parameter,
            abbreviation,
            units,
            level,
            level_type,
            display_level,
            display_level_type,
            level_coordinate,
            reference_time,
            forecast,
            packing,
            grid: grid.map(ListedGrid::from),
            placement,
            unstructured_grid,
            reprojectable,
            supports,
            size_label,
            truncation,
            counts_disagree,
            placement_refusal,
            grid_turned,
            ensemble_member,
            derived_forecast,
            forecast_hours,
            originating_centre,
            originating_centre_code,
            sub_centre,
            sub_centre_code,
            identification,
            fingerprint,
            total_length_bytes,
            uv_relative_to_grid,
        }
    }
}

impl Georef {
    /// `Ok` when this build can draw a field placed here, and the refusal
    /// every drawing call gives it otherwise.
    ///
    /// Today the one placement it refuses is [`Placement::GridUnresolved`]
    /// (ADR-0019 D7): such a field's values are real, but they are one row in
    /// the order its grid lists its cells, so a picture, a warp, a probe or an
    /// isoline of that row says nothing about the grid. A later state this
    /// build cannot draw is refused here too, so a caller needs no second
    /// check. The refusal is [`crate::Error::Unsupported`], as for any valid
    /// file this build cannot draw (#1061). Its message is worded for a
    /// person: on an unstructured grid it gives the grid's number, reference,
    /// point count and UUID, so they know which coordinates to attach
    /// (`Session::attach_grid`, #420).
    ///
    /// `Session::render`, `Session::warp` and `Session::contours`, their
    /// display and lon/lat forms, ask it before anything else, and
    /// `Session::probe` answers `None` where it refuses. A host that draws
    /// through a pipeline of its own asks it before drawing or probing, as
    /// the Node addon does.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Unsupported`] for a placement this build cannot draw.
    pub fn check_drawable(&self) -> Result<(), crate::Error> {
        if self.placement != Placement::GridUnresolved {
            return Ok(());
        }
        let grid = match &self.geometry {
            GridGeometry::Unstructured(g) => format!(" ({})", describe_unstructured(g)),
            _ => String::new(),
        };
        Err(crate::Error::unsupported(format!(
            "this field's cell positions are in a separate grid file{grid}, and this \
             session has no coordinates that place it, so nothing is drawn, warped, probed or \
             contoured on it; attach the grid's latitude and longitude (for ICON, its CLAT \
             and CLON) to place it"
        )))
    }

    /// Flatten a [`GridGeometry`] and the scan order of its decoded values
    /// (what [`Georef::scan`] reports, not the flags the message stored; #792)
    /// into the scalar form a host consumes.
    ///
    /// The projected families report their origin and spacing in the
    /// projection plane, which is what [`GridGeometry::proj4`] describes — the
    /// grid origin is applied on top of the CRS, not baked into it, so a host
    /// placing the raster needs both halves and this carries them together.
    ///
    /// [`label`](Georef::label) comes from the geometry, which is right for a
    /// grid that has no declaring message behind it — a synthesized raster, a
    /// combined field. Where there *is* one, use
    /// [`from_declared`](Self::from_declared) so the file's own name for its
    /// grid survives the conversion.
    pub fn from_geometry(geom: &GridGeometry, scan: Scan) -> Self {
        Self::from_declared(geom, scan, geom.label())
    }

    /// This placement with the points per row a **reduced** grid stores (#244).
    ///
    /// Separate from the constructors because only the GRIB reduced families
    /// have one, and every other caller would otherwise pass `None` to say so.
    /// See [`points_per_row`](Self::points_per_row) for what it is for.
    #[must_use]
    pub fn with_points_per_row(mut self, points_per_row: Option<&[u32]>) -> Self {
        self.points_per_row = points_per_row.map(<[u32]>::to_vec);
        self
    }

    /// As [`from_declared`](Self::from_declared), but with the corner pair the
    /// **container** reports rather than one recomputed from the geometry.
    ///
    /// Use this wherever the container states its corners, which is every GRIB
    /// message with a §2 or §3. Recomputing them instead is measurably not the
    /// same answer, and a message table shows the file's:
    ///
    /// - A projected family's far corner comes back in a different longitude
    ///   normalization — a CMC polar-stereographic grid states
    ///   `-31.886937598141174`, and projecting the last grid point through
    ///   `core` gives `328.1130624018588`, the same meridian written the other
    ///   way.
    /// - A global lat/lon grid's far corner accumulates past the antimeridian
    ///   rather than wrapping: `539.75` for a grid whose file says `179.75`.
    ///   Continuous longitude is what the warp wants and not what a caption
    ///   does.
    /// - A **reduced** grid states the corner of the grid it really is, where
    ///   the geometry has already been widened onto its regular sibling:
    ///   `357.188` against a computed `357.1875`.
    ///
    /// [`corners`](Self::corners) therefore means "the corner pair this
    /// container reports", and falls back to the geometry only for a container
    /// that reports none.
    ///
    /// A geometry with no grid points is reported [`Placement::NoRaster`], as
    /// [`from_declared`](Self::from_declared) reports it; `Session`, which
    /// reads the container, says `unsupported` or `unplaceable` where the
    /// container knows which.
    pub fn from_declared_corners(
        geom: &GridGeometry,
        scan: Scan,
        declared: &str,
        corners: Option<CornerPair>,
    ) -> Self {
        Self::from_container(geom, scan, declared, corners, Placement::NoRaster, None)
    }

    /// The placement of a raster whose shape the **caller** states: a slice of
    /// an array, `ni` columns by `nj` rows, on `geom`.
    ///
    /// Where a geometry places nothing — a NetCDF, HDF5 or Zarr slice with no
    /// coordinate arrays, which the resolvers answer with a source-only
    /// geometry — the slice still has cells and still renders in grid
    /// coordinates, so it is [`Placement::Unplaceable`]; only a slice with no
    /// cells at all is [`Placement::NoRaster`] (#776).
    ///
    /// One rule for every caller: [`Session::decode_slice`] puts this on the
    /// field it returns, and a host that places a slice itself, without
    /// decoding it, reports the same answer to its picker (#574).
    ///
    /// [`Session::decode_slice`]: crate::Session::decode_slice
    pub fn from_slice(geom: &GridGeometry, scan: Scan, declared: &str, ni: u32, nj: u32) -> Self {
        Self::from_container(
            geom,
            scan,
            declared,
            None,
            Placement::raster_without_geometry(ni, nj),
            Some((ni, nj)),
        )
    }

    /// [`from_declared_corners`](Self::from_declared_corners) with the
    /// placement to report when the geometry has no grid points, which only
    /// the container can say: [`Placement::Unsupported`] for a template this
    /// build does not model, [`Placement::Unplaceable`] for a raster the
    /// container declares and nothing places, [`Placement::NoRaster`] when
    /// there really are no points.
    ///
    /// `raster` is the columns and rows the container states, read only when
    /// the geometry has none of its own: a raster nothing places still has
    /// that shape, and a host sizes everything it draws from these two fields
    /// (#823).
    pub(crate) fn from_container(
        geom: &GridGeometry,
        scan: Scan,
        declared: &str,
        corners: Option<CornerPair>,
        without_geometry: Placement,
        raster: Option<(u32, u32)>,
    ) -> Self {
        let computed = Self::build(geom, scan, declared, without_geometry, raster);
        Self {
            // `.or`, not a plain assignment: naming the field in a struct
            // update replaces what `from_declared` computed, so a container
            // that reports no corners would lose them entirely rather than
            // fall back. §3.12 transverse Mercator is exactly that container —
            // `bounds()` reports `None` for it by design — and it is how this
            // bug was found.
            corners: corners
                .map(|c| [c.lat_first, c.lon_first, c.lat_last, c.lon_last])
                .or(computed.corners),
            ..computed
        }
    }

    /// As [`from_geometry`](Self::from_geometry), but with the family name the
    /// **message** declares rather than the one the geometry reports.
    ///
    /// The two differ for the reduced families. Both decoders widen a reduced
    /// grid's rows onto a regular raster before anything places a point on it,
    /// so the geometry that arrives here is the regular sibling and
    /// [`GridGeometry::kind`] — which is the serde tag, and must stay the
    /// variant's own name — answers `"gaussian"` for a `reduced_gg`. The file
    /// still says `reduced_gaussian`, that is what eccodes prints and what the
    /// extension's grid-type column shows, and losing it here is what made the
    /// two hosts disagree in public (#645).
    ///
    /// So `declared` is the decoder's own string —
    /// `fieldglass_grib1::GridDescription::grid_type_name`,
    /// `fieldglass_grib2::GridDefinitionSection::template_name` — read
    /// rather than re-derived, the way `raster_bounds` is (#543).
    ///
    /// A geometry with no grid points is reported [`Placement::NoRaster`]; see
    /// [`from_declared_corners`](Self::from_declared_corners).
    pub fn from_declared(geom: &GridGeometry, scan: Scan, declared: &str) -> Self {
        Self::build(geom, scan, declared, Placement::NoRaster, None)
    }

    /// The one constructor body. `without_geometry` is what a geometry with no
    /// grid points reports, and `raster` the shape it has all the same; see
    /// [`from_container`](Self::from_container).
    fn build(
        geom: &GridGeometry,
        scan: Scan,
        declared: &str,
        without_geometry: Placement,
        raster: Option<(u32, u32)>,
    ) -> Self {
        debug_assert!(
            without_geometry != Placement::Placed,
            "a grid with no geometry cannot be placed"
        );
        // No shape is `None`, not a zero a host would have to know means
        // "none" (#775).
        let (ni, nj) = geom
            .dims()
            .or(raster)
            .map_or((None, None), |(i, j)| (Some(i), Some(j)));
        // One question, asked of `core`: a family that has a plane reports its
        // origin and step in that plane's own units, and one that has none (a
        // list of cell centers, an unmodeled grid) reports nothing, units
        // included, rather than a plausible-looking zero (#870). A rotated
        // lat/lon grid has a plane — its own rotated frame, measured in
        // degrees — so it reports one.
        // `PlaneUnits` is `#[non_exhaustive]`, and its doc asks a new unit to
        // bring its `AxisUnits` value in the same change. One that didn't
        // fails every debug build and test that reaches it. A release build
        // reports no plane, like a grid with none, rather than numbers in the
        // wrong units.
        let affine = geom.plane_affine().and_then(|a| {
            Some(Affine {
                x0: a.x0,
                y0: a.y0,
                dx: a.dx,
                dy: a.dy,
                units: match a.units {
                    PlaneUnits::Metres => AxisUnits::Metres,
                    PlaneUnits::Degrees => AxisUnits::Degrees,
                    other => {
                        if cfg!(debug_assertions) {
                            unreachable!("PlaneUnits::{other:?} has no AxisUnits value");
                        }
                        return None;
                    }
                },
            })
        });
        // Walked once and read twice: the extent is what `placement` asks
        // about, and the perimeter walk is the expensive half of this call.
        let bbox = geom.lonlat_bbox();
        Self {
            geometry: geom.clone(),
            kind: geom.kind().to_string(),
            label: declared.to_string(),
            ni,
            nj,
            bounds_lonlat: bbox.map(LonLatBox::to_array),
            corners: geom
                .corner_pair()
                .map(|c| [c.lat_first, c.lon_first, c.lat_last, c.lon_last]),
            placement: match geom.dims() {
                // Its positions are in another file, whatever the container
                // says about its shape (ADR-0019 D9).
                _ if matches!(geom, GridGeometry::Unstructured(_)) => Placement::GridUnresolved,
                None => without_geometry,
                dims => Placement::from_extent(dims, bbox.is_some()),
            },
            reprojectable: geom.reprojectable(scan),
            supports: GridSupport::of(geom),
            points_per_row: None,
            proj4: geom.proj4(),
            affine,
            periodic_x: geom.is_periodic_x(),
            scan,
        }
    }
}

/// How [`Georef::geometry`] is described to a schema consumer: an object
/// discriminated by `kind`, whose per-family payload is `core`'s and not part
/// of the host-facing contract.
#[cfg(feature = "schema")]
fn geometry_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "object",
        "required": ["kind"],
        "properties": { "kind": { "type": "string" } },
        // Stated rather than left to the JSON Schema default, because it is
        // the one object on the surface a declaration generator should type
        // loosely (#574): the per-family fields are `core`'s, not the host's.
        "additionalProperties": true,
        "description": "The grid as the engine models it, tagged by `kind`. A host hands it back unread; the per-family fields beside `kind` are not part of the host contract."
    })
}

/// How [`Georef::scan`] is described to a schema consumer.
///
/// Written out rather than left loose like [`geometry_schema`]: these three
/// booleans are what a host actually reads off a `Georef`, and #574 generates
/// `native.ts` from this document. `core` cannot derive the schema itself —
/// that would follow `schemars` into every format crate — so the property list
/// is restated here and
/// `the_scan_schema_names_every_field_scan_serializes` asserts it against what
/// `Scan` really serializes to.
#[cfg(feature = "schema")]
fn scan_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "object",
        "required": ["iNegative", "jPositive", "jConsecutive"],
        "properties": {
            "iNegative": { "type": "boolean" },
            "jPositive": { "type": "boolean" },
            "jConsecutive": { "type": "boolean" }
        },
        "additionalProperties": false,
        "description": "The scan order of the decoded values, which for a column-major message is not the order the message stored."
    })
}

/// An unstructured grid as a refusal names it: the four parts of its key
/// (ADR-0019 D3).
pub(crate) fn describe_unstructured(g: &fieldglass_core::UnstructuredGrid) -> String {
    format!(
        "grid {}, reference {}, {}, UUID {}",
        g.number_of_grid_used(),
        g.number_of_grid_in_reference(),
        counted(g.points(), "point"),
        g.uuid_text()
    )
}

/// The parts of the key (ADR-0019 D3) on which two unstructured grids
/// differ, by their eccodes names, in the key's order.
#[cfg(any(feature = "grib2", feature = "render", feature = "analysis"))]
pub(crate) fn unstructured_differences(
    a: &fieldglass_core::UnstructuredGrid,
    b: &fieldglass_core::UnstructuredGrid,
) -> Vec<&'static str> {
    let mut out = Vec::new();
    if a.uuid() != b.uuid() {
        out.push("uuidOfHGrid");
    }
    if a.number_of_grid_used() != b.number_of_grid_used() {
        out.push("numberOfGridUsed");
    }
    if a.number_of_grid_in_reference() != b.number_of_grid_in_reference() {
        out.push("numberOfGridInReference");
    }
    if a.points() != b.points() {
        out.push("numberOfDataPoints");
    }
    out
}

#[cfg(test)]
mod tests {
    // `ALL` is a slice: a count in its type would make a new variant a
    // breaking change (#2082). The bound is on the exact type, so an
    // array, which `&[T]` would accept by coercion, fails to compile.
    const _: () = {
        trait Slice {}
        impl<E> Slice for &'static [E] {}
        const fn pin<S: Slice + Copy>(_: S) {}
        pin(Placement::ALL);
    };
    // `ALL` is a slice: a count in its type would make a new variant a
    // breaking change (#2082). The bound is on the exact type, so an
    // array, which `&[T]` would accept by coercion, fails to compile.
    const _: () = {
        trait Slice {}
        impl<E> Slice for &'static [E] {}
        const fn pin<S: Slice + Copy>(_: S) {}
        pin(VectorPairing::ALL);
    };

    use super::*;
    use fieldglass_core::{
        GeostationaryParams, LambertParams, LambertProjector, LatLonParams, PlanarGridProjector,
        RotatedLatLonParams,
    };

    /// [`scan_schema`] restates `Scan`'s three properties by hand, because
    /// `core` cannot derive `JsonSchema` — the derive would follow it into every
    /// format crate. A restatement drifts, so this is what holds the two in
    /// step: the schema's property names must be exactly the keys `Scan`
    /// serializes to, and a field added, renamed or dropped in `core` fails
    /// here rather than in a `.d.ts` #574 generates from the schema.
    #[cfg(feature = "schema")]
    #[test]
    fn the_scan_schema_names_every_field_scan_serializes() {
        let serialized = serde_json::to_value(Scan::new(true, false, true))
            .expect("Scan serializes to an object");
        let mut wire: Vec<String> = serialized
            .as_object()
            .expect("an object")
            .keys()
            .cloned()
            .collect();
        wire.sort();

        let schema = scan_schema(&mut schemars::SchemaGenerator::default());
        let json = serde_json::to_value(&schema).expect("the schema is JSON");
        let mut declared: Vec<String> = json["properties"]
            .as_object()
            .expect("the schema declares properties")
            .keys()
            .cloned()
            .collect();
        declared.sort();
        assert_eq!(declared, wire, "scan_schema must name what Scan serializes");

        let mut required: Vec<String> = json["required"]
            .as_array()
            .expect("the schema lists required properties")
            .iter()
            .map(|v| v.as_str().expect("a name").to_string())
            .collect();
        required.sort();
        assert_eq!(
            required, wire,
            "every property Scan always writes must be required"
        );
    }

    fn scan() -> Scan {
        Scan::north_down()
    }

    /// A field packed at a negative power of two round-trips through `f32`
    /// and narrows; the same field scaled by a power of ten does not, and
    /// stays `f64` rather than losing digits silently.
    #[test]
    fn auto_narrows_only_what_survives_the_round_trip() {
        let binary: Vec<f64> = (0..64).map(|k| 273.0 + f64::from(k) / 16.0).collect();
        let mask = vec![1u8; binary.len()];
        assert!(
            matches!(Values::build(binary, &mask, Dtype::Auto), Values::F32(_)),
            "a binary-quantized field fits f32"
        );

        let decimal: Vec<f64> = (0..64).map(|k| 273.0 + f64::from(k) / 10.0).collect();
        assert!(
            matches!(Values::build(decimal, &mask, Dtype::Auto), Values::F64(_)),
            "a decimal-scaled field does not, and must not be narrowed by default"
        );
    }

    /// A masked cell's value is not data, so it must not decide the width of
    /// the whole field.
    #[test]
    fn masked_cells_do_not_veto_narrowing() {
        let values = vec![1.0, 0.1, 2.0];
        let mask = vec![1, 0, 1];
        assert!(matches!(
            Values::build(values, &mask, Dtype::Auto),
            Values::F32(_)
        ));
    }

    #[test]
    fn an_explicit_dtype_overrides_the_source() {
        let values = vec![0.1, 0.2];
        let mask = vec![1, 1];
        assert!(matches!(
            Values::build(values.clone(), &mask, Dtype::F32),
            Values::F32(_)
        ));
        assert!(matches!(
            Values::build(values, &mask, Dtype::F64),
            Values::F64(_)
        ));
    }

    /// A global 1° grid wraps; a regional window does not.
    #[test]
    fn periodic_x_follows_the_columns_not_the_span() {
        let global = GridGeometry::LatLon(LatLonParams {
            ni: 360,
            nj: 181,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 359.0,
        });
        assert!(Georef::from_geometry(&global, scan()).periodic_x);

        let regional = GridGeometry::LatLon(LatLonParams {
            ni: 100,
            nj: 50,
            lat_first: 50.0,
            lon_first: -120.0,
            lat_last: 25.0,
            lon_last: -70.0,
        });
        assert!(!Georef::from_geometry(&regional, scan()).periodic_x);
    }

    /// The affine a host places the raster with must reproduce the grid's own
    /// forward map: `x0 + i·dx` inverted through the CRS is grid point `i`.
    #[test]
    fn the_lambert_affine_matches_the_grids_own_forward_map() {
        let p = LambertParams {
            earth_radius_m: 6_371_229.0,
            ni: 100,
            nj: 80,
            lat_first: 20.0,
            lon_first: -120.0,
            lad: 25.0,
            lov: -95.0,
            dx_metres: 12_000.0,
            dy_metres: 12_000.0,
            latin1: 25.0,
            latin2: 25.0,
        };
        let geom = GridGeometry::Lambert(p);
        let g = Georef::from_geometry(&geom, scan());
        let a = g.affine.expect("a Lambert grid has a plane");
        assert!(matches!(a.units, AxisUnits::Metres));
        let proj = LambertProjector::new(p);
        for (i, j) in [(0u32, 0u32), (7, 3), (99, 79)] {
            let (lat, lon) = geom.forward(i, j).expect("grid point");
            let (x, y) = proj.forward_xy(lat, lon);
            let want_x = a.x0 + f64::from(i) * a.dx.unwrap();
            let want_y = a.y0 + f64::from(j) * a.dy.unwrap();
            assert!((x - want_x).abs() < 1e-3, "x at ({i},{j}): {x} != {want_x}");
            assert!((y - want_y).abs() < 1e-3, "y at ({i},{j}): {y} != {want_y}");
        }
    }

    /// A rotated grid's plane is its own rotated frame, so the units a host
    /// reads are degrees and the origin is the corner the message states —
    /// *not* a geographic one. A host that read these as geographic would put
    /// a COSMO domain in the Sahara, which is why the pair is asserted here
    /// beside the CRS that measures them. `grid_geometry_proj.rs` is where the
    /// numbers are checked against PROJ.
    #[test]
    fn a_rotated_grid_reports_its_rotated_frame_in_degrees() {
        let p = RotatedLatLonParams {
            ni: 40,
            nj: 42,
            lat_first: -20.0,
            lon_first: -18.0,
            lat_last: 21.0,
            lon_last: 21.0,
            south_pole_lat: -40.0,
            south_pole_lon: 10.0,
            angle_of_rotation: 0.0,
        };
        let g = Georef::from_geometry(&GridGeometry::RotatedLatLon(p), scan());
        let a = g.affine.expect("a rotated grid has a plane");
        assert!(matches!(a.units, AxisUnits::Degrees));
        assert!(
            g.proj4
                .as_deref()
                .is_some_and(|s| s.starts_with("+proj=ob_tran ")),
            "{:?}",
            g.proj4
        );
        assert_eq!((a.x0, a.y0), (-18.0, -20.0));
        assert_eq!((a.dx, a.dy), (Some(1.0), Some(1.0)));
        // And it is not the geographic corner: the first point is over the
        // Atlantic off Morocco, nowhere near (-20, -18).
        let (lat, lon) = GridGeometry::RotatedLatLon(p)
            .forward(0, 0)
            .expect("placed");
        assert!((lat - 27.695_222_279).abs() < 1e-6, "{lat}");
        assert!((lon - -9.144_631_530).abs() < 1e-6, "{lon}");
    }

    /// Gaussian rows are not uniformly spaced, so the affine must not claim
    /// one. A host reading `dy = Some(..)` would misplace every row but the
    /// middle.
    #[test]
    fn a_gaussian_grid_reports_no_row_spacing() {
        let geom = GridGeometry::Gaussian(fieldglass_core::GaussianParams {
            ni: 128,
            nj: 64,
            lat_first: 87.863_799,
            lon_first: 0.0,
            lat_last: -87.863_799,
            lon_last: 357.1875,
            n_parallels: 32,
        });
        let g = Georef::from_geometry(&geom, scan());
        let a = g.affine.expect("a Gaussian grid has a plane");
        assert!(a.dx.is_some());
        assert_eq!(a.dy, None);
        assert!(matches!(a.units, AxisUnits::Degrees));
    }

    /// A grid with no plane states no units for one (#870). Before, it
    /// reported `"degrees"` beside a null origin, which read as if the units
    /// described something. On the wire the whole affine is a present `null`,
    /// so a strict `=== null` guard sees it.
    #[test]
    fn a_grid_with_no_plane_states_no_affine_and_no_units() {
        let geom = GridGeometry::Unsupported {
            label: "spherical harmonics".to_string(),
            declared: None,
        };
        let g = Georef::from_geometry(&geom, scan());
        assert_eq!(g.affine, None);
        let wire = serde_json::to_value(&g).expect("serializes");
        assert_eq!(wire.get("affine"), Some(&serde_json::Value::Null));
        for gone in ["axisUnits", "x0", "y0", "dx", "dy"] {
            assert!(wire.get(gone).is_none(), "{gone} is not a Georef key");
        }
    }

    /// [`VectorPairing::as_str`] is the serde tag, for every variant.
    #[test]
    fn vector_pairing_as_str_is_the_serde_tag() {
        for p in VectorPairing::ALL.iter().copied() {
            match p {
                VectorPairing::Recognized
                | VectorPairing::Swapped
                | VectorPairing::NotAPair
                | VectorPairing::Unknown => {}
            }
            assert_eq!(
                serde_json::to_value(p).expect("serializes"),
                serde_json::Value::String(p.as_str().to_string()),
            );
        }
    }

    /// The wire spelling a napi host maps through [`Placement::as_str`] is the
    /// serde tag every other host reads, for every variant.
    #[test]
    fn placement_as_str_is_the_serde_tag() {
        // Exhaustive, so a new variant must be given its place in declaration
        // order here, and `ALL` must then hold it there or the assertion below
        // fails, rather than the variant going missing from a host's union.
        let rank = |p: Placement| match p {
            Placement::Placed => 0,
            Placement::NoRaster => 1,
            Placement::Unplaceable => 2,
            Placement::Unsupported => 3,
            Placement::PredefinedUnresolved => 4,
            Placement::GridUnresolved => 5,
            Placement::Refused => 6,
        };
        // How many arms the match above has. Bump it with any new arm.
        const VARIANTS: usize = 7;
        let ranks: Vec<usize> = Placement::ALL.iter().map(|&p| rank(p)).collect();
        assert_eq!(ranks, (0..VARIANTS).collect::<Vec<_>>());
        for p in Placement::ALL.iter().copied() {
            assert_eq!(
                serde_json::to_value(p).expect("serializes"),
                serde_json::Value::String(p.as_str().to_string()),
            );
        }
    }

    /// A GOES-East-like full disc: the raster's corner pixels look past the
    /// Earth, so there is no corner pair to report, and the disc is still on
    /// the map. That is the case the rule keys on the extent rather than on the
    /// far corner for: a `null` corner is not by itself "unplaceable".
    #[test]
    fn a_full_disc_is_placed_although_its_corners_are_space() {
        let p = GeostationaryParams {
            ni: 21,
            nj: 21,
            h_metres: 42_164_160.0,
            r_eq: 6_378_137.0,
            r_pol: 6_356_752.314_14,
            sub_lon_deg: -75.0,
            sweep_x: true,
            x0: -0.151844,
            dx_rad: 0.0151844,
            y0: 0.151844,
            dy_rad: -0.0151844,
        };
        let g = Georef::from_geometry(&GridGeometry::Geostationary(p), scan());
        assert_eq!(g.corners, None, "the corner pixels are off the disc");
        assert!(g.bounds_lonlat.is_some());
        assert_eq!(g.placement, Placement::Placed);
        assert!(g.reprojectable);

        // The same grid seen from inside the Earth has no line of sight to it,
        // so nothing of it can be placed: a raster, and no position for it.
        let blind = GridGeometry::Geostationary(GeostationaryParams {
            h_metres: p.r_eq / 2.0,
            ..p
        });
        let g = Georef::from_geometry(&blind, scan());
        assert_eq!(g.placement, Placement::Unplaceable);
        assert_eq!(Placement::of(&blind), Placement::Unplaceable);
        assert!(!g.reprojectable);
    }

    /// A family with no grid points, and a grid declaring none, are both
    /// "nothing to place" rather than "cannot place".
    #[test]
    fn no_grid_points_is_no_raster() {
        let unmodeled = GridGeometry::Unsupported {
            label: "spherical_harmonic".to_string(),
            declared: None,
        };
        assert_eq!(
            Georef::from_geometry(&unmodeled, scan()).placement,
            Placement::NoRaster
        );
        let empty = GridGeometry::LatLon(LatLonParams {
            ni: 0,
            nj: 181,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 359.0,
        });
        assert_eq!(Placement::of(&empty), Placement::NoRaster);
    }

    /// A §3.101 grid on its own, without the coordinates a session attaches,
    /// is `grid_unresolved` (ADR-0019 D7), not "nothing to place": its cells
    /// exist, their positions are elsewhere. It neither reprojects nor offers
    /// anything that needs a position, and drawing it is refused naming the
    /// grid.
    #[test]
    fn an_unstructured_grid_alone_is_grid_unresolved() {
        let geom = GridGeometry::Unstructured(fieldglass_core::UnstructuredGrid::new(
            [0xab; 16], 47, 1, 542_040,
        ));
        assert_eq!(Placement::of(&geom), Placement::GridUnresolved);
        let g = Georef::from_geometry(&geom, scan());
        assert_eq!(g.placement, Placement::GridUnresolved);
        assert_eq!(g.kind, "unstructured");
        assert!(!g.reprojectable);
        assert_eq!(g.supports, GridSupport::default());
        let e = g.check_drawable().expect_err("not drawable");
        assert!(
            e.to_string().contains(
                "grid 47, reference 1, 542040 points, UUID \
                 abababab-abab-abab-abab-abababababab"
            ),
            "{e}"
        );
    }

    /// A placed grid that still declines to reproject: the reason
    /// `reprojectable` is a field of its own rather than derived from
    /// `placement` and `kind` (#776).
    #[test]
    fn a_placed_grid_scanned_east_to_west_does_not_reproject() {
        let geom = GridGeometry::LatLon(LatLonParams {
            ni: 360,
            nj: 181,
            lat_first: 90.0,
            lon_first: 359.0,
            lat_last: -90.0,
            lon_last: 0.0,
        });
        let east_to_west = Scan::new(true, false, false);
        let g = Georef::from_geometry(&geom, east_to_west);
        assert_eq!(g.placement, Placement::Placed);
        assert!(!g.reprojectable);
        assert!(Georef::from_geometry(&geom, scan()).reprojectable);
    }
}
